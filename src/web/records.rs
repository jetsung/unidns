use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    error::{ApiResult, AppError},
    models::{AccountRow, DomainRow, RecordRow, now_utc},
    providers::{ProviderRecord, ProviderZone, RecordInput},
    sync::build_provider_for_account,
};

use super::{ApiJson, SharedState};

const ALLOWED_TYPES: [&str; 8] = ["A", "AAAA", "CNAME", "MX", "TXT", "NS", "SRV", "CAA"];

// ---------- 校验 ----------

fn validate_record_input(input: &RecordInput) -> Result<(), AppError> {
    if input.host.trim().is_empty() {
        return Err(AppError::BadRequest(
            "主机记录（host）不能为空，根记录请使用 @".into(),
        ));
    }
    if !ALLOWED_TYPES.contains(&input.rtype.as_str()) {
        return Err(AppError::BadRequest(format!(
            "不支持的记录类型 {}，允许: {}",
            input.rtype,
            ALLOWED_TYPES.join("/")
        )));
    }
    if input.value.trim().is_empty() {
        return Err(AppError::BadRequest("记录值（value）不能为空".into()));
    }
    if input.ttl == 0 || input.ttl > 86400 {
        return Err(AppError::BadRequest("TTL 需在 1-86400 秒之间".into()));
    }
    if let Some(w) = input.weight
        && !(-1..=100).contains(&w)
    {
        return Err(AppError::BadRequest(
            "权重（weight）需在 -1~100 之间，留空表示平台默认".into(),
        ));
    }
    if let Some(p) = input.priority
        && !(0..=50).contains(&p)
    {
        return Err(AppError::BadRequest(
            "优先级（priority）需在 0~50 之间，留空表示平台默认".into(),
        ));
    }
    Ok(())
}

/// 火山引擎记录备注限制 ≤16 UTF-8 字符（按官方中文文档保守校验；超长拒绝、不调平台）。
fn check_volcengine_remark(
    ptype: Option<crate::providers::ProviderType>,
    remark: Option<&str>,
) -> Result<(), AppError> {
    if ptype != Some(crate::providers::ProviderType::Volcengine) {
        return Ok(());
    }
    let r = remark.unwrap_or("");
    if r.chars().count() > 16 {
        return Err(AppError::BadRequest(
            "火山引擎记录备注不能超过 16 个字符".into(),
        ));
    }
    Ok(())
}

// ---------- 数据加载 ----------

async fn load_domain(state: &SharedState, id: i64) -> ApiResult<(DomainRow, AccountRow)> {
    let domain = sqlx::query_as::<_, DomainRow>(
        "SELECT d.* FROM domains d JOIN accounts a ON a.id = d.account_id WHERE d.id = ?",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    let account = sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE id = ?")
        .bind(domain.account_id)
        .fetch_one(&state.pool)
        .await?;
    Ok((domain, account))
}

async fn load_record(
    state: &SharedState,
    id: i64,
) -> ApiResult<(RecordRow, DomainRow, AccountRow)> {
    let record = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::NotFound)?;
    let (domain, account) = load_domain(state, record.domain_id).await?;
    Ok((record, domain, account))
}

fn zone_of(domain: &DomainRow) -> ProviderZone {
    ProviderZone {
        name: domain.name.clone(),
        provider_domain_id: domain.provider_domain_id.clone(),
    }
}

fn provider_record_of(record: &RecordRow, updated: &RecordUpdate) -> ProviderRecord {
    ProviderRecord {
        provider_record_id: record.provider_record_id.clone(),
        host: updated.host.clone().unwrap_or_else(|| record.host.clone()),
        rtype: updated
            .rtype
            .clone()
            .unwrap_or_else(|| record.rtype.clone()),
        value: updated
            .value
            .clone()
            .unwrap_or_else(|| record.value.clone()),
        ttl: updated.ttl.unwrap_or(record.ttl as u64),
        line: updated.line.clone().or_else(|| {
            if record.line.is_empty() {
                None
            } else {
                Some(record.line.clone())
            }
        }),
        proxied: updated.proxied.or(record.proxied_bool()),
        enabled: record.enabled(),
        remark: updated.remark.clone().or_else(|| {
            if record.remark.is_empty() {
                None
            } else {
                Some(record.remark.clone())
            }
        }),
        weight: updated.weight.or(record.weight),
        priority: updated.priority.or(record.priority),
    }
}

async fn insert_local_record(
    state: &SharedState,
    domain: &DomainRow,
    r: &ProviderRecord,
) -> Result<i64, AppError> {
    let now = now_utc();
    let result = sqlx::query(
        "INSERT INTO records (domain_id, account_id, provider_record_id, host, rtype, value, ttl, line, proxied, status, pending_sync, remark, synced_at, weight, priority) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'enabled', 0, ?, ?, ?, ?)",
    )
    .bind(domain.id)
    .bind(domain.account_id)
    .bind(&r.provider_record_id)
    .bind(&r.host)
    .bind(&r.rtype)
    .bind(&r.value)
    .bind(r.ttl as i64)
    .bind(r.line.clone().unwrap_or_default())
    .bind(r.proxied.map(|p| p as i64))
    .bind(r.remark.clone().unwrap_or_default())
    .bind(&now)
    .bind(r.weight)
    .bind(r.priority)
    .execute(&state.pool)
    .await
    .map_err(AppError::Db)?;
    Ok(result.last_insert_rowid())
}

fn record_json(record: &RecordRow, domain: &DomainRow, account: &AccountRow) -> Value {
    json!({
        "id": record.id,
        "domain_id": record.domain_id,
        "domain_name": domain.name,
        "account_id": account.id,
        "provider_type": account.provider_type,
        "provider_name": account.provider_type().map(|p| p.display_name()).unwrap_or("未知"),
        "provider_record_id": record.provider_record_id,
        "host": record.host,
        "rtype": record.rtype,
        "value": record.value,
        "ttl": record.ttl,
        "line": record.line,
        "proxied": record.proxied_bool(),
        "status": record.status,
        "remark": record.remark,
        "pending_sync": record.pending_sync == 1,
        "synced_at": record.synced_at,
        "weight": record.weight,
        "priority": record.priority,
    })
}

// ---------- 查询 ----------

#[derive(Deserialize)]
pub struct DomainQuery {
    pub keyword: Option<String>,
    pub provider: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

/// 域名统一视图（平台/账户标注 + 记录数）—— REST 与 MCP 共享。
pub(crate) async fn query_domains(
    state: &SharedState,
    keyword: Option<&str>,
    provider: Option<&str>,
    page: i64,
    page_size: i64,
) -> ApiResult<Value> {
    #[derive(sqlx::FromRow)]
    struct Row {
        id: i64,
        account_id: i64,
        name: String,
        status: String,
        synced_at: String,
        remark: String,
        account_name: String,
        provider_type: String,
        record_count: i64,
    }
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let offset = (page - 1) * page_size;

    let where_clause = "(? IS NULL OR d.name LIKE '%' || ? || '%') \
                        AND (? IS NULL OR a.provider_type = ?)";
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM domains d JOIN accounts a ON a.id = d.account_id WHERE {where_clause}"
    )))
    .bind(keyword)
    .bind(keyword)
    .bind(provider)
    .bind(provider)
    .fetch_one(&state.pool)
    .await?;

    let rows = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(format!(
        "SELECT d.id, d.account_id, d.name, d.status, d.synced_at, d.remark, \
                a.name AS account_name, a.provider_type, \
                (SELECT COUNT(*) FROM records r WHERE r.domain_id = d.id) AS record_count \
         FROM domains d JOIN accounts a ON a.id = d.account_id \
         WHERE {where_clause} \
         ORDER BY d.name LIMIT ? OFFSET ?"
    )))
    .bind(keyword)
    .bind(keyword)
    .bind(provider)
    .bind(provider)
    .bind(page_size)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "name": r.name,
                "status": r.status,
                "synced_at": r.synced_at,
                "remark": r.remark,
                "account_id": r.account_id,
                "account_name": r.account_name,
                "provider_type": r.provider_type,
                "record_count": r.record_count,
            })
        })
        .collect();
    Ok(json!({"total": total, "page": page, "page_size": page_size, "items": items}))
}

/// GET /api/v1/domains —— 域名统一视图（平台/账户标注 + 记录数）。
pub async fn list_domains(
    State(state): State<SharedState>,
    Query(q): Query<DomainQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        query_domains(
            &state,
            q.keyword.as_deref(),
            q.provider.as_deref(),
            q.page.unwrap_or(1),
            q.page_size.unwrap_or(10),
        )
        .await?,
    ))
}

/// 域名详情 —— REST 与 MCP 共享。
pub(crate) async fn query_domain(state: &SharedState, id: i64) -> ApiResult<Value> {
    let (domain, account) = load_domain(state, id).await?;
    Ok(json!({
        "id": domain.id,
        "name": domain.name,
        "status": domain.status,
        "synced_at": domain.synced_at,
        "remark": domain.remark,
        "account_id": account.id,
        "account_name": account.name,
        "provider_type": account.provider_type,
        "provider_name": account.provider_type().map(|p| p.display_name()).unwrap_or("未知"),
    }))
}

/// GET /api/v1/domains/{id}
pub async fn get_domain(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    Ok(Json(query_domain(&state, id).await?))
}

#[derive(Deserialize)]
pub struct UpdateDomainRemark {
    pub remark: String,
}

/// 更新域名备注：先回写上游平台，再存本地 —— REST 与 MCP 共享。
/// DNSPod 与阿里云支持域名备注（空字符串清除上游备注）；CloudFlare/EdgeOne 域名无备注概念，仅本地保存。
/// 上游回写失败（非 Unsupported）则不写本地，保证本地与上游一致。
pub(crate) async fn set_domain_remark(
    state: &SharedState,
    id: i64,
    remark: &str,
) -> ApiResult<Value> {
    let (domain, account) = load_domain(state, id).await?;
    if remark.chars().count() > 500 {
        return Err(crate::error::AppError::BadRequest(
            "备注长度不能超过 500 字符".into(),
        ));
    }
    let provider = crate::sync::build_provider_for_account(state, &account)?;
    match provider.set_domain_remark(&domain.name, remark).await {
        Ok(_) => {}
        Err(crate::providers::ProviderError::Unsupported(_)) => {
            // 平台无域名备注能力，仅本地保存
        }
        Err(e) => return Err(e.into()),
    }
    sqlx::query("UPDATE domains SET remark = ? WHERE id = ?")
        .bind(remark)
        .bind(id)
        .execute(&state.pool)
        .await?;
    Ok(json!({ "id": id, "remark": remark }))
}

/// PATCH /api/v1/domains/{id} —— 更新域名备注。
pub async fn update_domain(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    ApiJson(body): ApiJson<UpdateDomainRemark>,
) -> ApiResult<Json<Value>> {
    Ok(Json(set_domain_remark(&state, id, &body.remark).await?))
}

#[derive(Deserialize)]
pub struct RecordQuery {
    /// 查询参数名为 type
    #[serde(rename = "type")]
    pub rtype: Option<String>,
    pub keyword: Option<String>,
    pub status: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

/// 域名下记录（类型/关键字/状态过滤 + 分页）—— REST 与 MCP 共享。
pub(crate) async fn query_records(
    state: &SharedState,
    domain_id: i64,
    rtype: Option<&str>,
    keyword: Option<&str>,
    status: Option<&str>,
    page: i64,
    page_size: i64,
) -> ApiResult<Value> {
    let (domain, account) = load_domain(state, domain_id).await?;
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let offset = (page - 1) * page_size;

    let where_clause = "(? IS NULL OR rtype = ?) AND (? IS NULL OR host LIKE '%' || ? || '%') \
                        AND (? IS NULL OR status = ?)";
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COUNT(*) FROM records WHERE domain_id = ? AND {where_clause}"
    )))
    .bind(domain_id)
    .bind(rtype)
    .bind(rtype)
    .bind(keyword)
    .bind(keyword)
    .bind(status)
    .bind(status)
    .fetch_one(&state.pool)
    .await?;

    let records = sqlx::query_as::<_, RecordRow>(sqlx::AssertSqlSafe(format!(
        "SELECT * FROM records WHERE domain_id = ? AND {where_clause} \
             ORDER BY host, id LIMIT ? OFFSET ?"
    )))
    .bind(domain_id)
    .bind(rtype)
    .bind(rtype)
    .bind(keyword)
    .bind(keyword)
    .bind(status)
    .bind(status)
    .bind(page_size)
    .bind(offset)
    .fetch_all(&state.pool)
    .await?;

    Ok(json!({
        "total": total,
        "page": page,
        "page_size": page_size,
        "items": records.iter().map(|r| record_json(r, &domain, &account)).collect::<Vec<_>>(),
    }))
}

/// GET /api/v1/domains/{id}/records —— 域名下记录（类型/关键字/状态过滤 + 分页）。
pub async fn list_records(
    State(state): State<SharedState>,
    Path(domain_id): Path<i64>,
    Query(q): Query<RecordQuery>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        query_records(
            &state,
            domain_id,
            q.rtype.as_deref(),
            q.keyword.as_deref(),
            q.status.as_deref(),
            q.page.unwrap_or(1),
            q.page_size.unwrap_or(10),
        )
        .await?,
    ))
}

// ---------- 写操作 ----------

/// 创建记录并实时回写平台 —— REST 与 MCP 共享；返回 `{id, provider_record_id}`。
pub(crate) async fn create_record_in(
    state: &SharedState,
    domain_id: i64,
    input: &RecordInput,
) -> ApiResult<Value> {
    validate_record_input(input)?;
    let (domain, account) = load_domain(state, domain_id).await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    check_volcengine_remark(account.provider_type(), input.remark.as_deref())?;
    let provider = build_provider_for_account(state, &account)?;
    let mut created = provider.create_record(&zone_of(&domain), input).await?;
    if !provider.supports_record_remark() {
        // 上游无记录备注字段：备注仅本地保存，以提交值为准
        created.remark = input.remark.clone();
    }
    let record_id = insert_local_record(state, &domain, &created).await?;
    tracing::info!(record_id, domain = %domain.name, account_id = account.id, "创建解析记录并回写平台");
    Ok(json!({"id": record_id, "provider_record_id": created.provider_record_id}))
}

/// POST /api/v1/domains/{id}/records —— 创建记录并实时回写平台。
pub async fn create_record(
    State(state): State<SharedState>,
    Path(domain_id): Path<i64>,
    ApiJson(input): ApiJson<RecordInput>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let value = create_record_in(&state, domain_id, &input).await?;
    Ok((StatusCode::CREATED, Json(value)))
}

#[derive(Deserialize, Default)]
pub struct RecordUpdate {
    pub host: Option<String>,
    pub rtype: Option<String>,
    pub value: Option<String>,
    pub ttl: Option<u64>,
    pub line: Option<String>,
    pub proxied: Option<bool>,
    pub remark: Option<String>,
    pub weight: Option<i64>,
    pub priority: Option<i64>,
}

/// 修改记录并回写平台（至少提供一个要修改的字段）—— REST 与 MCP 共享。
pub(crate) async fn update_record_by_id(
    state: &SharedState,
    id: i64,
    update: RecordUpdate,
) -> ApiResult<()> {
    if update.host.is_none()
        && update.rtype.is_none()
        && update.value.is_none()
        && update.ttl.is_none()
        && update.line.is_none()
        && update.proxied.is_none()
        && update.remark.is_none()
        && update.weight.is_none()
        && update.priority.is_none()
    {
        return Err(AppError::BadRequest("至少提供一个要修改的字段".into()));
    }
    do_update_record(state, id, update).await
}

/// PATCH /api/v1/records/{id} —— 修改记录并回写平台。
pub async fn update_record(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    ApiJson(update): ApiJson<RecordUpdate>,
) -> ApiResult<StatusCode> {
    update_record_by_id(&state, id, update).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 修改单条记录并回写平台（update_record 与批量操作共用）。
async fn do_update_record(state: &SharedState, id: i64, update: RecordUpdate) -> ApiResult<()> {
    let (record, domain, account) = load_record(state, id).await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    let merged = provider_record_of(&record, &update);
    validate_record_input(&RecordInput {
        host: merged.host.clone(),
        rtype: merged.rtype.clone(),
        value: merged.value.clone(),
        ttl: merged.ttl,
        line: merged.line.clone(),
        proxied: merged.proxied,
        remark: merged.remark.clone(),
        weight: merged.weight,
        priority: merged.priority,
    })?;
    check_volcengine_remark(account.provider_type(), merged.remark.as_deref())?;
    let provider = build_provider_for_account(state, &account)?;
    let supports_remark = provider.supports_record_remark();
    match provider.update_record(&zone_of(&domain), &merged).await {
        // 以适配器返回值写库，确保 EdgeOne 的归一结果（line 为空等）落盘
        Ok(updated) => {
            let local_remark = if supports_remark {
                updated.remark.clone()
            } else {
                // 上游无记录备注字段：保留提交的备注，避免适配器返回空值覆盖本地
                merged.remark.clone()
            };
            sqlx::query(
                "UPDATE records SET host = ?, rtype = ?, value = ?, ttl = ?, line = ?, proxied = ?, remark = ?, weight = ?, priority = ?, pending_sync = 0, synced_at = ? WHERE id = ?",
            )
            .bind(&updated.host)
            .bind(&updated.rtype)
            .bind(&updated.value)
            .bind(updated.ttl as i64)
            .bind(updated.line.clone().unwrap_or_default())
            .bind(updated.proxied.map(|p| p as i64))
            .bind(local_remark.unwrap_or_default())
            .bind(updated.weight)
            .bind(updated.priority)
            .bind(now_utc())
            .bind(id)
            .execute(&state.pool)
            .await?;
            tracing::info!(record_id = id, "修改解析记录并回写平台");
            Ok(())
        }
        // 平台侧记录已不存在：返回失败并标记待同步，等待下次同步修复
        Err(crate::providers::ProviderError::NotFound(m)) => {
            mark_pending_sync(state, id).await;
            Err(AppError::BadRequest(format!(
                "记录在平台侧不存在（{m}），已标记待同步，下次同步将自动对齐"
            )))
        }
        Err(e) => Err(e.into()),
    }
}

async fn mark_pending_sync(state: &SharedState, record_id: i64) {
    let _ = sqlx::query("UPDATE records SET pending_sync = 1 WHERE id = ?")
        .bind(record_id)
        .execute(&state.pool)
        .await;
}

#[derive(Deserialize)]
pub struct StatusRequest {
    pub enabled: bool,
}

/// 启用/停用记录（回写平台）—— REST 与 MCP 共享。
pub(crate) async fn set_record_status_by_id(
    state: &SharedState,
    id: i64,
    enabled: bool,
) -> ApiResult<()> {
    let (record, domain, account) = load_record(state, id).await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    let provider = build_provider_for_account(state, &account)?;
    provider
        .set_record_status(&zone_of(&domain), &record.provider_record_id, enabled)
        .await?;
    // 平台侧已生效后更新本地；NotFound/Unsupported 由 ProviderError 映射向上返回
    sqlx::query("UPDATE records SET status = ?, pending_sync = 0 WHERE id = ?")
        .bind(if enabled { "enabled" } else { "disabled" })
        .bind(id)
        .execute(&state.pool)
        .await?;
    tracing::info!(record_id = id, enabled, "解析记录启停已回写平台");
    Ok(())
}

/// POST /api/v1/records/{id}/status —— 启用/停用记录。
pub async fn set_status(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
    ApiJson(req): ApiJson<StatusRequest>,
) -> ApiResult<StatusCode> {
    set_record_status_by_id(&state, id, req.enabled).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// 删除记录并回写平台（平台侧已不存在时按幂等成功处理）—— REST 与 MCP 共享。
pub(crate) async fn delete_record_by_id(state: &SharedState, id: i64) -> ApiResult<()> {
    let (record, domain, account) = load_record(state, id).await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    let provider = build_provider_for_account(state, &account)?;
    match provider
        .delete_record(&zone_of(&domain), &record.provider_record_id)
        .await
    {
        Ok(()) | Err(crate::providers::ProviderError::NotFound(_)) => {
            sqlx::query("DELETE FROM records WHERE id = ?")
                .bind(id)
                .execute(&state.pool)
                .await?;
            tracing::info!(record_id = id, "删除解析记录并回写平台");
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// DELETE /api/v1/records/{id} —— 删除记录并回写平台；平台侧已不存在时按幂等成功处理。
pub async fn delete_record(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    delete_record_by_id(&state, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------- 批量操作 ----------

/// 批量记录操作类型。
#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BulkOp {
    /// 增：按冲突策略新增
    Create,
    /// 删：精确匹配删除
    Delete,
    /// 改：upsert（存在即更新、不存在即新增）
    Set,
    /// 替换：按记录类型 + 旧值精确匹配，更新全部命中记录的值
    Replace,
    /// 查：主机记录和/或记录值精确匹配查询
    Query,
}

#[derive(Deserialize)]
pub struct BulkRecordRequest {
    pub op: BulkOp,
    pub domain_ids: Vec<i64>,
    /// 查询与替换操作可省略；其余操作必填
    #[serde(default)]
    pub host: String,
    /// 查询操作可选；其余操作必填
    pub rtype: Option<String>,
    pub value: Option<String>,
    /// 仅 replace 使用：旧记录值（精确匹配）
    pub from_value: Option<String>,
    /// 仅 replace 使用：新记录值
    pub to_value: Option<String>,
    pub ttl: Option<u64>,
    /// 仅 create 使用：skip（默认）| update
    pub on_conflict: Option<String>,
}

/// 批量操作单域名结果。
fn bulk_result(
    domain: &DomainRow,
    status: &str,
    reason: Option<String>,
    records: Vec<Value>,
) -> Value {
    json!({
        "domain_id": domain.id,
        "domain": domain.name,
        "status": status,
        "reason": reason,
        "records": records,
    })
}

/// 替换操作单域名结果：附带命中/成功/失败条数。
fn bulk_replace_result(
    domain: &DomainRow,
    status: &str,
    matched: usize,
    replaced: usize,
    failed: usize,
    reason: Option<String>,
) -> Value {
    json!({
        "domain_id": domain.id,
        "domain": domain.name,
        "status": status,
        "reason": reason,
        "records": [],
        "matched": matched,
        "replaced": replaced,
        "failed_records": failed,
    })
}

/// 跨域名批量解析记录操作（增/删/改/替换/查）—— REST 与 MCP 共享。
pub(crate) async fn bulk_apply(state: &SharedState, req: &BulkRecordRequest) -> ApiResult<Value> {
    // 请求级校验：任一非法即整体拒绝，不执行任何域名操作
    if req.domain_ids.is_empty() {
        return Err(AppError::BadRequest("domain_ids 不能为空".into()));
    }
    if req.domain_ids.len() > 200 {
        return Err(AppError::BadRequest(
            "domain_ids 单次最多 200 个域名".into(),
        ));
    }
    let is_query = matches!(req.op, BulkOp::Query);
    let is_replace = matches!(req.op, BulkOp::Replace);
    let is_write = matches!(req.op, BulkOp::Create | BulkOp::Set | BulkOp::Delete);
    let host = req.host.trim();
    let value = req.value.as_deref().unwrap_or("").trim();
    let from_value = req.from_value.as_deref().unwrap_or("").trim();
    let to_value = req.to_value.as_deref().unwrap_or("").trim();
    if !is_query && !is_replace && host.is_empty() {
        return Err(AppError::BadRequest(
            "主机记录（host）不能为空，根记录请使用 @".into(),
        ));
    }
    if is_query && host.is_empty() && value.is_empty() {
        return Err(AppError::BadRequest(
            "查询至少需要主机记录（host）或记录值（value）之一".into(),
        ));
    }
    let rtype = req.rtype.as_deref().unwrap_or("").trim();
    if !rtype.is_empty() && !ALLOWED_TYPES.contains(&rtype) {
        return Err(AppError::BadRequest(format!(
            "不支持的记录类型 {rtype}，允许: {}",
            ALLOWED_TYPES.join("/")
        )));
    }
    if !is_query && rtype.is_empty() {
        return Err(AppError::BadRequest("记录类型（rtype）不能为空".into()));
    }
    if is_write && value.is_empty() {
        return Err(AppError::BadRequest("记录值（value）不能为空".into()));
    }
    if is_replace {
        if from_value.is_empty() {
            return Err(AppError::BadRequest(
                "旧记录值（from_value）不能为空".into(),
            ));
        }
        if to_value.is_empty() {
            return Err(AppError::BadRequest("新记录值（to_value）不能为空".into()));
        }
    }
    let on_conflict = match req.on_conflict.as_deref() {
        None | Some("skip") => "skip",
        Some("update") => "update",
        Some(other) => {
            return Err(AppError::BadRequest(format!(
                "不支持的冲突策略 {other}，允许: skip/update"
            )));
        }
    };

    let mut results = Vec::with_capacity(req.domain_ids.len());
    for domain_id in &req.domain_ids {
        let result = bulk_apply_to_domain(state, req, rtype, on_conflict, *domain_id).await;
        match result {
            Ok(v) => results.push(v),
            // 域名级硬错误（加载失败等）：记录失败，继续处理其余域名
            Err(e) => {
                // 域名级硬错误（加载失败等）：记录失败，继续处理其余域名
                results.push(json!({
                    "domain_id": domain_id,
                    "domain": null,
                    "status": "failed",
                    "reason": e.to_string(),
                    "records": [],
                }));
            }
        }
    }
    let count = |s: &str| results.iter().filter(|r| r["status"] == s).count();
    let summary = json!({
        "total": results.len(),
        "created": count("created"),
        "updated": count("updated"),
        "deleted": count("deleted"),
        "skipped": count("skipped"),
        "not_found": count("not_found"),
        "partial": count("partial"),
        "failed": count("failed"),
    });
    Ok(json!({"op": req.op, "summary": summary, "results": results}))
}

/// POST /api/v1/records/batch —— 跨域名批量解析记录操作（增/删/改/替换/查）。
pub async fn bulk_records(
    State(state): State<SharedState>,
    ApiJson(req): ApiJson<BulkRecordRequest>,
) -> ApiResult<Json<Value>> {
    Ok(Json(bulk_apply(&state, &req).await?))
}

/// 对单个域名执行批量操作；Err 仅表示该域名无法处理（如域名不存在）。
async fn bulk_apply_to_domain(
    state: &SharedState,
    req: &BulkRecordRequest,
    rtype: &str,
    on_conflict: &str,
    domain_id: i64,
) -> ApiResult<Value> {
    let (domain, account) = load_domain(state, domain_id).await?;
    let host = req.host.trim();
    let value = req.value.as_deref().unwrap_or("").trim().to_string();
    let ttl = req.ttl.unwrap_or(600);

    match req.op {
        BulkOp::Replace => {
            let from_value = req.from_value.as_deref().unwrap_or("").trim();
            let to_value = req.to_value.as_deref().unwrap_or("").trim();
            let records = query_matching_records(state, domain_id, host, from_value, rtype).await?;
            if records.is_empty() {
                return Ok(bulk_replace_result(&domain, "not_found", 0, 0, 0, None));
            }
            let matched = records.len();
            let mut replaced = 0;
            let mut errors = Vec::new();
            for record in &records {
                match do_update_record(
                    state,
                    record.id,
                    RecordUpdate {
                        value: Some(to_value.to_string()),
                        ..Default::default()
                    },
                )
                .await
                {
                    Ok(()) => replaced += 1,
                    Err(e) => errors.push(e.to_string()),
                }
            }
            let failed = matched - replaced;
            let (status, reason) = if failed == 0 {
                ("updated", Some(format!("已替换 {replaced} 条记录")))
            } else if replaced == 0 {
                (
                    "failed",
                    Some(format!("替换失败 {failed} 条：{}", errors.join("；"))),
                )
            } else {
                (
                    "partial",
                    Some(format!(
                        "成功替换 {replaced} 条，失败 {failed} 条：{}",
                        errors.join("；")
                    )),
                )
            };
            Ok(bulk_replace_result(
                &domain, status, matched, replaced, failed, reason,
            ))
        }
        BulkOp::Query => {
            let records = query_matching_records(state, domain_id, host, &value, rtype).await?;
            let items = records
                .iter()
                .map(|r| record_json(r, &domain, &account))
                .collect::<Vec<_>>();
            Ok(bulk_result(&domain, "ok", None, items))
        }
        BulkOp::Delete => {
            let records = find_exact_records(state, domain_id, host, rtype).await?;
            let Some(record) = records.first() else {
                return Ok(bulk_result(&domain, "not_found", None, vec![]));
            };
            delete_record_row(state, &domain, record).await?;
            Ok(bulk_result(&domain, "deleted", None, vec![]))
        }
        BulkOp::Create | BulkOp::Set => {
            let records = find_exact_records(state, domain_id, host, rtype).await?;
            if let Some(existing) = records.first() {
                if matches!(req.op, BulkOp::Create) && on_conflict == "skip" {
                    return Ok(bulk_result(&domain, "skipped", None, vec![]));
                }
                if records.len() > 1 {
                    // 多值记录：仅更新第一条，原因中标注
                }
                let reason = (records.len() > 1).then(|| {
                    format!(
                        "该域名下存在 {} 条同主机同类型记录，仅更新了第一条",
                        records.len()
                    )
                });
                do_update_record(
                    state,
                    existing.id,
                    RecordUpdate {
                        value: Some(value),
                        ttl: Some(ttl),
                        ..Default::default()
                    },
                )
                .await?;
                return Ok(bulk_result(&domain, "updated", reason, vec![]));
            }
            // 不存在：创建（set 与 create 均直接新增）
            create_record_in_domain(state, &domain, host, rtype, &value, ttl).await?;
            Ok(bulk_result(&domain, "created", None, vec![]))
        }
    }
}

/// 查找同域名、同主机记录与同类型的本地记录，按 id 排序（写操作用）。
async fn find_exact_records(
    state: &SharedState,
    domain_id: i64,
    host: &str,
    rtype: &str,
) -> Result<Vec<RecordRow>, sqlx::Error> {
    sqlx::query_as::<_, RecordRow>(
        "SELECT * FROM records WHERE domain_id = ? AND host = ? AND rtype = ? ORDER BY id",
    )
    .bind(domain_id)
    .bind(host)
    .bind(rtype)
    .fetch_all(&state.pool)
    .await
}

/// 按可选条件查询本地记录（查询用）：host/value 精确匹配，rtype 非空时参与过滤。
async fn query_matching_records(
    state: &SharedState,
    domain_id: i64,
    host: &str,
    value: &str,
    rtype: &str,
) -> Result<Vec<RecordRow>, sqlx::Error> {
    let mut qb =
        sqlx::QueryBuilder::<sqlx::Sqlite>::new("SELECT * FROM records WHERE domain_id = ");
    qb.push_bind(domain_id);
    if !host.is_empty() {
        qb.push(" AND host = ").push_bind(host);
    }
    if !value.is_empty() {
        qb.push(" AND value = ").push_bind(value);
    }
    if !rtype.is_empty() {
        qb.push(" AND rtype = ").push_bind(rtype);
    }
    qb.push(" ORDER BY id");
    qb.build_query_as::<RecordRow>()
        .fetch_all(&state.pool)
        .await
}

/// 删除单条记录并回写平台（平台侧不存在时按幂等成功处理）。
async fn delete_record_row(
    state: &SharedState,
    domain: &DomainRow,
    record: &RecordRow,
) -> ApiResult<()> {
    let account = sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE id = ?")
        .bind(domain.account_id)
        .fetch_one(&state.pool)
        .await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    let provider = build_provider_for_account(state, &account)?;
    match provider
        .delete_record(&zone_of(domain), &record.provider_record_id)
        .await
    {
        Ok(()) | Err(crate::providers::ProviderError::NotFound(_)) => {
            sqlx::query("DELETE FROM records WHERE id = ?")
                .bind(record.id)
                .execute(&state.pool)
                .await?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// 在指定域名下创建记录并回写平台。
async fn create_record_in_domain(
    state: &SharedState,
    domain: &DomainRow,
    host: &str,
    rtype: &str,
    value: &str,
    ttl: u64,
) -> ApiResult<()> {
    let account = sqlx::query_as::<_, AccountRow>("SELECT * FROM accounts WHERE id = ?")
        .bind(domain.account_id)
        .fetch_one(&state.pool)
        .await?;
    if !account.enabled() {
        return Err(AppError::BadRequest(
            "所属账户已停用，无法操作解析记录".into(),
        ));
    }
    let input = RecordInput {
        host: host.to_string(),
        rtype: rtype.to_string(),
        value: value.to_string(),
        ttl,
        line: None,
        proxied: None,
        remark: None,
        weight: None,
        priority: None,
    };
    validate_record_input(&input)?;
    let provider = build_provider_for_account(state, &account)?;
    let created = provider.create_record(&zone_of(domain), &input).await?;
    insert_local_record(state, domain, &created).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ProviderError, mock::MockState};
    use crate::web::{login_for_test, router, test_app_with_multi_mock};
    use axum::body::Body;
    use http_body_util::BodyExt;
    use std::time::Duration;
    use tower::ServiceExt;

    /// 等待某账户最近一次同步任务完成（异步同步启动后用）。
    async fn wait_sync_done(pool: &sqlx::SqlitePool, account_id: i64) {
        for _ in 0..100 {
            let (status,): (String,) = sqlx::query_as(
                "SELECT status FROM sync_runs WHERE account_id = ? ORDER BY id DESC LIMIT 1",
            )
            .bind(account_id)
            .fetch_one(pool)
            .await
            .unwrap();
            if status != "running" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("同步任务等待超时");
    }

    async fn req(
        app: &axum::Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
        cookie: Option<&str>,
    ) -> axum::response::Response {
        let mut b = axum::http::Request::builder().method(method).uri(uri);
        if let Some(c) = cookie {
            b = b.header("cookie", c);
        }
        let r = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        };
        app.clone().oneshot(r).await.unwrap()
    }

    async fn body_json(res: axum::response::Response) -> Value {
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn create_record_writeback_and_validation() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"测试","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"a"}}"#),
            Some(&cookie)).await;
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 参数校验拒绝：类型不支持 / 值为空 / TTL 越界，且不触发平台调用
        for bad in [
            r#"{"host":"www","rtype":"PTR","value":"1.2.3.4","ttl":600}"#,
            r#"{"host":"www","rtype":"A","value":"  ","ttl":600}"#,
            r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":99999}"#,
        ] {
            let res = req(
                &app,
                "POST",
                &format!("/api/v1/domains/{domain_id}/records"),
                Some(bad),
                Some(&cookie),
            )
            .await;
            assert_eq!(res.status(), 400, "{bad}");
            let msg = body_json(res).await["error"]["message"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(!msg.is_empty());
        }
        assert!(
            !mock
                .take_calls()
                .await
                .contains(&"create_record".to_string()),
            "参数校验失败不应调用平台"
        );

        // 创建成功：平台回写 + 本地入库
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(r#"{"host":"api","rtype":"CNAME","value":"cdn.example.net","ttl":300}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201);
        let body = body_json(res).await;
        assert!(
            body["provider_record_id"]
                .as_str()
                .unwrap()
                .starts_with("mock-")
        );
        let new_id = body["id"].as_i64().unwrap();
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(new_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.host, "api");
        assert_eq!(row.value, "cdn.example.net");

        // 平台报错透传（Auth）→ 本地不产生记录
        mock.state.lock().await.fail_create = Some(ProviderError::Auth("权限不足".into()));
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(r#"{"host":"api2","rtype":"A","value":"2.2.2.2","ttl":600}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 400);
        assert!(
            body_json(res).await["error"]["message"]
                .as_str()
                .unwrap()
                .contains("权限不足")
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE host = 'api2'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "平台失败时本地不应产生记录");
    }

    #[tokio::test]
    async fn record_weight_priority_validation_and_update() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"测试","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"a"}}"#),
            Some(&cookie)).await;
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 创建时越界拒绝：weight 需在 -1~100，priority 需在 0~50
        for bad in [
            r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"weight":101}"#,
            r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"weight":-2}"#,
            r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"priority":51}"#,
            r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"priority":-1}"#,
        ] {
            let res = req(
                &app,
                "POST",
                &format!("/api/v1/domains/{domain_id}/records"),
                Some(bad),
                Some(&cookie),
            )
            .await;
            assert_eq!(res.status(), 400, "{bad}");
        }

        // 创建成功后再验证修改时越界同样拒绝，且不调用平台
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(r#"{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201);
        let new_id = body_json(res).await["id"].as_i64().unwrap();
        mock.take_calls().await;

        for bad in [
            r#"{"weight":101}"#,
            r#"{"weight":-2}"#,
            r#"{"priority":51}"#,
            r#"{"priority":-1}"#,
        ] {
            let res = req(
                &app,
                "PATCH",
                &format!("/api/v1/records/{new_id}"),
                Some(bad),
                Some(&cookie),
            )
            .await;
            assert_eq!(res.status(), 400, "{bad}");
        }
        assert!(
            mock.take_calls().await.is_empty(),
            "越界校验失败不应调用平台"
        );

        // 清空权重（提交 -1）与设置优先级可写库（EdgeOne 适配器会把 -1/0 归一为空，
        // 由 providers::edgeone::tests::clear_weight_priority_via_api_is_normalized 覆盖）
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{new_id}"),
            Some(r#"{"weight":-1,"priority":10}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(new_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.weight, Some(-1));
        assert_eq!(row.priority, Some(10));
    }

    /// 火山引擎记录备注限制 ≤16 UTF-8 字符：创建与修改均拒绝，且不调用平台。
    #[tokio::test]
    async fn volcengine_remark_length_rejected() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"火山测试","provider_type":"volcengine","credentials":{"access_key_id":"ak-aaaa-1111","access_key_secret":"sk-aaaa-2222","mock_id":"a"}}"#),
            Some(&cookie)).await;
        assert_eq!(res.status(), 201);
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 创建时：17 字符（含中文按字符计）超长拒绝；16 字符以内放行
        mock.take_calls().await; // 清空账户创建/同步产生的历史平台调用
        let too_long = format!(
            r#"{{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"remark":"{}"}}"#,
            "备".repeat(17)
        );
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(&too_long),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 400, "17 字符备注应被拒绝");
        assert!(
            body_json(res).await["error"]["message"]
                .as_str()
                .unwrap()
                .contains("16")
        );
        assert!(mock.take_calls().await.is_empty(), "超长备注不应调用平台");

        // 创建成功（16 字符），再验证修改时超长同样拒绝且不调用平台
        let ok16 = format!(
            r#"{{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"remark":"{}"}}"#,
            "注".repeat(16)
        );
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(&ok16),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201, "16 字符备注应放行");
        let record_id = body_json(res).await["id"].as_i64().unwrap();
        mock.take_calls().await;

        let patch = format!(r#"{{"remark":"{}"}}"#, "长".repeat(17));
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{record_id}"),
            Some(&patch),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 400, "修改时 17 字符备注应被拒绝");
        assert!(mock.take_calls().await.is_empty(), "超长备注不应调用平台");

        // 非 volcengine 平台不受 16 字符限制（对照：cloudflare 长备注正常走平台）
        let mock_b = mocks.get("b").unwrap().clone();
        {
            let mut guard = mock_b.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"CF对照","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"b"}}"#),
            Some(&cookie)).await;
        let cf_account = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{cf_account}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, cf_account).await;
        let cf_domain: i64 = sqlx::query_scalar(
            "SELECT d.id FROM domains d JOIN accounts a ON a.id = d.account_id \
             WHERE a.provider_type = 'cloudflare' LIMIT 1",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let long = format!(
            r#"{{"host":"www","rtype":"A","value":"1.2.3.4","ttl":600,"remark":"{}"}}"#,
            "长".repeat(30)
        );
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{cf_domain}/records"),
            Some(&long),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201, "非火山引擎平台不受 16 字符备注限制");
    }

    #[tokio::test]
    async fn update_status_delete_scenarios() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"测试","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"a"}}"#),
            Some(&cookie)).await;
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let (rec1_id, rec1_pid): (i64, String) =
            sqlx::query_as("SELECT id, provider_record_id FROM records WHERE host = 'www'")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        let (rec2_id, _): (i64, String) =
            sqlx::query_as("SELECT id, provider_record_id FROM records WHERE host = '@'")
                .fetch_one(&state.pool)
                .await
                .unwrap();

        // 修改值并回写
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{rec1_id}"),
            Some(r#"{"value":"9.9.9.9"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(rec1_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.value, "9.9.9.9");
        {
            let guard = mock.state.lock().await;
            assert_eq!(
                guard.records["example.com"][0].value, "9.9.9.9",
                "平台侧应已回写"
            );
        }

        // 平台侧记录不存在：修改失败 + pending 标记 + 明确提示
        mock.state.lock().await.update_not_found = true;
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{rec2_id}"),
            Some(r#"{"value":"::2"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 400);
        assert!(
            body_json(res).await["error"]["message"]
                .as_str()
                .unwrap()
                .contains("平台侧不存在")
        );
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(rec2_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.pending_sync, 1, "应标记待同步");
        mock.state.lock().await.update_not_found = false;

        // 启停：成功 / 不支持
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/records/{rec1_id}/status"),
            Some(r#"{"enabled":false}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(rec1_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.status, "disabled");
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/records/{rec1_id}/status"),
            Some(r#"{"enabled":true}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);

        mock.state.lock().await.unsupported_set_status = true;
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/records/{rec1_id}/status"),
            Some(r#"{"enabled":false}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 409);
        assert!(
            body_json(res).await["error"]["message"]
                .as_str()
                .unwrap()
                .contains("不支持")
        );
        mock.state.lock().await.unsupported_set_status = false;

        // 删除：平台 NotFound 时幂等成功
        mock.state.lock().await.delete_not_found = true;
        let res = req(
            &app,
            "DELETE",
            &format!("/api/v1/records/{rec2_id}"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE id = ?")
            .bind(rec2_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        mock.state.lock().await.delete_not_found = false;

        // 正常删除
        let res = req(
            &app,
            "DELETE",
            &format!("/api/v1/records/{rec1_id}"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        {
            let guard = mock.state.lock().await;
            assert!(
                !guard.records["example.com"]
                    .iter()
                    .any(|r| r.provider_record_id == rec1_pid)
            );
        }

        // 不存在的记录 → 404
        let res = req(&app, "DELETE", "/api/v1/records/9999", None, Some(&cookie)).await;
        assert_eq!(res.status(), 404);
    }

    #[tokio::test]
    async fn domain_and_record_queries() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"测试","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"a"}}"#),
            Some(&cookie)).await;
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 域名列表：标注平台与记录数；keyword / provider 过滤；分页字段
        let res = req(&app, "GET", "/api/v1/domains", None, Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["page"], 1);
        assert_eq!(body["page_size"], 10);
        let items = body["items"].as_array().unwrap().clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["provider_type"], "cloudflare");
        assert_eq!(items[0]["record_count"], 2);

        let res = req(
            &app,
            "GET",
            "/api/v1/domains?keyword=nothing",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 0);
        assert_eq!(body["items"].as_array().unwrap().len(), 0);
        let res = req(
            &app,
            "GET",
            "/api/v1/domains?provider=aliyun",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 0);
        assert_eq!(body["items"].as_array().unwrap().len(), 0);

        // 域名列表分页：指定页与每页条数；page 超出范围返回空 items
        let res = req(
            &app,
            "GET",
            "/api/v1/domains?page=1&page_size=1",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["page"], 1);
        assert_eq!(body["page_size"], 1);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);

        let res = req(
            &app,
            "GET",
            "/api/v1/domains?page=2&page_size=1",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"].as_array().unwrap().len(), 0);

        // page_size 超限截断为 200
        let res = req(
            &app,
            "GET",
            "/api/v1/domains?page_size=999",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["page_size"], 200);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);

        // 分页与过滤同时生效
        let res = req(
            &app,
            "GET",
            "/api/v1/domains?keyword=example&page=1&page_size=20",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);

        // 记录过滤与分页
        let res = req(
            &app,
            "GET",
            &format!("/api/v1/domains/{domain_id}/records?type=A"),
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"].as_array().unwrap()[0]["rtype"], "A");

        let res = req(
            &app,
            "GET",
            &format!("/api/v1/domains/{domain_id}/records?keyword=www"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(body_json(res).await["total"], 1);

        let res = req(
            &app,
            "GET",
            &format!("/api/v1/domains/{domain_id}/records?page=1&page_size=1"),
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 2);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        let res = req(
            &app,
            "GET",
            &format!("/api/v1/domains/{domain_id}/records?page=2&page_size=1"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(body_json(res).await["items"].as_array().unwrap().len(), 1);

        // 详情
        let res = req(
            &app,
            "GET",
            &format!("/api/v1/domains/{domain_id}"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(body_json(res).await["name"], "example.com");
    }

    /// 上游无记录备注字段的平台：创建/修改后本地备注保留，不被适配器返回值清空。
    #[tokio::test]
    async fn record_remark_kept_locally_when_provider_unsupported() {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        mock.disable_record_remark();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(&app, "POST", "/api/v1/accounts",
            Some(r#"{"name":"EdgeOne 测试","provider_type":"edgeone_intl","credentials":{"secret_id":"id-aaaa-1111","secret_key":"key-aaaa-2222","mock_id":"a"}}"#),
            Some(&cookie)).await;
        assert_eq!(res.status(), 201);
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 创建带备注：平台侧无备注字段，本地保留提交值
        let res = req(
            &app,
            "POST",
            &format!("/api/v1/domains/{domain_id}/records"),
            Some(r#"{"host":"api","rtype":"A","value":"1.2.3.4","ttl":600,"remark":"仅本地备注"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201);
        let record_id = body_json(res).await["id"].as_i64().unwrap();
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(record_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.remark, "仅本地备注");
        {
            let guard = mock.state.lock().await;
            let platform = guard.records["example.com"]
                .iter()
                .find(|r| r.provider_record_id == row.provider_record_id)
                .unwrap();
            assert_eq!(platform.remark, None, "上游无备注字段");
        }

        // 修改其他字段：本地备注不被适配器返回的空值覆盖
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{record_id}"),
            Some(r#"{"value":"5.6.7.8"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(record_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.value, "5.6.7.8");
        assert_eq!(row.remark, "仅本地备注");

        // 修改备注：仅本地更新
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{record_id}"),
            Some(r#"{"remark":"新备注"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let row = sqlx::query_as::<_, RecordRow>("SELECT * FROM records WHERE id = ?")
            .bind(record_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(row.remark, "新备注");

        // 清空备注：本地置空
        let res = req(
            &app,
            "PATCH",
            &format!("/api/v1/records/{record_id}"),
            Some(r#"{"remark":""}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let remark: String = sqlx::query_scalar("SELECT remark FROM records WHERE id = ?")
            .bind(record_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert!(remark.is_empty());
    }

    /// 批量操作测试的公共准备：mock + 账户 + 同步出域名，返回 (app, cookie, mock, state, domain_id)。
    async fn bulk_test_setup() -> (
        axum::Router,
        String,
        crate::providers::mock::MockProvider,
        super::super::SharedState,
        i64,
    ) {
        let (state, mocks) = test_app_with_multi_mock().await;
        let mock = mocks.get("a").unwrap().clone();
        {
            let mut guard = mock.state.lock().await;
            *guard = MockState::default()
                .with_zone("example.com")
                .with_zone("example.net");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let res = req(
            &app,
            "POST",
            "/api/v1/accounts",
            Some(
                r#"{"name":"测试","provider_type":"cloudflare","credentials":{"api_token":"token-aaaa-1111","mock_id":"a"}}"#,
            ),
            Some(&cookie),
        )
        .await;
        let account_id = body_json(res).await["id"].as_i64().unwrap();
        req(
            &app,
            "POST",
            &format!("/api/v1/accounts/{account_id}/sync"),
            None,
            Some(&cookie),
        )
        .await;
        wait_sync_done(&state.pool, account_id).await;
        let domain_id: i64 = sqlx::query_scalar("SELECT id FROM domains LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        (app, cookie, mock, state, domain_id)
    }

    #[tokio::test]
    async fn bulk_records_create_set_delete_query() {
        let (app, cookie, mock, state, _domain_id) = bulk_test_setup().await;
        let url = "/api/v1/records/batch";

        // 无冲突创建
        let res = req(&app, "POST", url,
            Some(r#"{"op":"create","domain_ids":[1],"host":"site","rtype":"A","value":"1.2.3.4","ttl":600}"#),
            Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "created");
        assert_eq!(body["summary"]["created"], 1);

        // 冲突策略 skip：已存在则跳过，值不变
        let res = req(&app, "POST", url,
            Some(r#"{"op":"create","domain_ids":[1],"host":"site","rtype":"A","value":"9.9.9.9","on_conflict":"skip"}"#),
            Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "skipped");
        let v: String = sqlx::query_scalar("SELECT value FROM records WHERE host = 'site'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(v, "1.2.3.4");

        // 冲突策略 update：已存在则更新
        let res = req(&app, "POST", url,
            Some(r#"{"op":"create","domain_ids":[1],"host":"site","rtype":"A","value":"5.5.5.5","on_conflict":"update"}"#),
            Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "updated");
        let v: String = sqlx::query_scalar("SELECT value FROM records WHERE host = 'site'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(v, "5.5.5.5");

        // set：不存在则自动新增
        let res = req(&app, "POST", url,
            Some(r#"{"op":"set","domain_ids":[1],"host":"app","rtype":"CNAME","value":"cdn.example.net"}"#),
            Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "created");

        // set：已存在则更新
        let res = req(&app, "POST", url,
            Some(r#"{"op":"set","domain_ids":[1],"host":"app","rtype":"CNAME","value":"cdn2.example.net"}"#),
            Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "updated");

        // query：精确匹配（www2 不应命中 www）
        req(
            &app,
            "POST",
            url,
            Some(r#"{"op":"set","domain_ids":[1],"host":"site2","rtype":"A","value":"2.2.2.2"}"#),
            Some(&cookie),
        )
        .await;
        let res = req(
            &app,
            "POST",
            url,
            Some(r#"{"op":"query","domain_ids":[1],"host":"site"}"#),
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        let records = body["results"][0]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1, "site2 不应匹配 site");
        assert_eq!(records[0]["host"], "site");
        assert_eq!(records[0]["value"], "5.5.5.5");

        // delete：不存在 → not_found
        let res = req(
            &app,
            "POST",
            url,
            Some(r#"{"op":"delete","domain_ids":[1],"host":"test","rtype":"A","value":"1.1.1.1"}"#),
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "not_found");

        // delete：存在 → deleted 并回写平台
        let res = req(
            &app,
            "POST",
            url,
            Some(r#"{"op":"delete","domain_ids":[1],"host":"site","rtype":"A","value":"1.1.1.1"}"#),
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "deleted");
        assert_eq!(body["summary"]["deleted"], 1);
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE host = 'site' AND rtype = 'A'")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(n, 0);
        assert!(
            mock.take_calls()
                .await
                .contains(&"delete_record".to_string())
        );

        // 部分失败不中断：域名 999 不存在 → failed，其余域名继续
        let res = req(
            &app,
            "POST",
            url,
            Some(
                r#"{"op":"set","domain_ids":[999,1],"host":"app2","rtype":"A","value":"3.3.3.3"}"#,
            ),
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "failed");
        assert_eq!(body["results"][1]["status"], "created");
    }

    #[tokio::test]
    async fn bulk_records_query_by_value_and_combined_conditions() {
        let (app, cookie, _mock, _state, domain_id) = bulk_test_setup().await;
        let url = "/api/v1/records/batch";

        for (host, rtype, value) in [
            ("www", "A", "192.0.2.10"),
            ("api", "A", "192.0.2.10"),
            ("www", "AAAA", "2001:db8::1"),
        ] {
            let body = format!(
                r#"{{"op":"set","domain_ids":[{domain_id}],"host":"{host}","rtype":"{rtype}","value":"{value}"}}"#
            );
            let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
            assert_eq!(res.status(), 200, "{body}");
        }

        // 仅按记录值查询（提交值含首尾空白）：命中两条 A 记录
        let body = format!(r#"{{"op":"query","domain_ids":[{domain_id}],"value":" 192.0.2.10 "}}"#);
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "ok");
        let records = body["results"][0]["records"].as_array().unwrap();
        assert_eq!(records.len(), 2);
        let mut hosts: Vec<&str> = records.iter().filter_map(|r| r["host"].as_str()).collect();
        hosts.sort_unstable();
        assert_eq!(hosts, vec!["api", "www"]);

        // 主机记录 + 记录值组合：仅命中同时满足两者的记录
        let body = format!(
            r#"{{"op":"query","domain_ids":[{domain_id}],"host":"www","value":"192.0.2.10"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        let records = body["results"][0]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["host"], "www");
        assert_eq!(records[0]["rtype"], "A");
        assert_eq!(records[0]["value"], "192.0.2.10");

        // 主机记录 + 类型：rtype 可选且提供时参与过滤
        let body =
            format!(r#"{{"op":"query","domain_ids":[{domain_id}],"host":"www","rtype":"AAAA"}}"#);
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        let records = body["results"][0]["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["rtype"], "AAAA");

        // 记录值 + 类型
        let body = format!(
            r#"{{"op":"query","domain_ids":[{domain_id}],"value":"192.0.2.10","rtype":"A"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["records"].as_array().unwrap().len(), 2);

        // 查询条件全空（host 缺省或全为空白）→ 400
        for bad in [
            format!(r#"{{"op":"query","domain_ids":[{domain_id}]}}"#),
            format!(r#"{{"op":"query","domain_ids":[{domain_id}],"host":"  ","value":"  "}}"#),
            // 非查询操作仍要求 host
            format!(
                r#"{{"op":"create","domain_ids":[{domain_id}],"rtype":"A","value":"1.2.3.4"}}"#
            ),
            // 查询提供的类型也必须受支持
            format!(r#"{{"op":"query","domain_ids":[{domain_id}],"host":"www","rtype":"PTR"}}"#),
        ] {
            let res = req(&app, "POST", url, Some(&bad), Some(&cookie)).await;
            assert_eq!(res.status(), 400, "{bad}");
        }
    }

    #[tokio::test]
    async fn bulk_records_replace_by_value() {
        let (app, cookie, _mock, state, _domain_id) = bulk_test_setup().await;
        let url = "/api/v1/records/batch";
        let domain_ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM domains ORDER BY id")
            .fetch_all(&state.pool)
            .await
            .unwrap();
        assert_eq!(domain_ids.len(), 2);
        let (d1, d2) = (domain_ids[0], domain_ids[1]);

        // 两个域名预置：d1 两条 MX = a.com + 一条 MX = x.com；d2 一条 MX = a.com
        for (domain, host, rtype, value) in [
            (d1, "@", "MX", "a.com"),
            (d1, "mail", "MX", "a.com"),
            (d1, "other", "MX", "x.com"),
            (d2, "@", "MX", "a.com"),
            (d2, "other", "MX", "x.com"),
        ] {
            let body = format!(
                r#"{{"op":"create","domain_ids":[{domain}],"host":"{host}","rtype":"{rtype}","value":"{value}"}}"#
            );
            let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
            assert_eq!(res.status(), 200, "{body}");
            assert_eq!(body_json(res).await["results"][0]["status"], "created");
        }

        // 跨域名替换：rtype + 旧值精确匹配，命中多条全部更新
        let body = format!(
            r#"{{"op":"replace","domain_ids":[{d1},{d2}],"rtype":"MX","from_value":"a.com","to_value":"b.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        let body = body_json(res).await;
        assert_eq!(body["summary"]["updated"], 2);
        assert_eq!(body["summary"]["partial"], 0);
        assert_eq!(body["results"][0]["status"], "updated");
        assert_eq!(body["results"][0]["matched"], 2);
        assert_eq!(body["results"][0]["replaced"], 2);
        assert_eq!(body["results"][1]["status"], "updated");
        assert_eq!(body["results"][1]["matched"], 1);
        assert_eq!(body["results"][1]["replaced"], 1);

        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM records WHERE domain_id = ? AND rtype = 'MX' AND value = 'b.com'",
        )
        .bind(d1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(n, 2, "d1 两条命中记录都应替换");
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM records WHERE domain_id = ? AND rtype = 'MX' AND value = 'x.com'",
        )
        .bind(d1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(n, 1, "未命中的记录值不应改变");
        let hosts: Vec<String> = sqlx::query_scalar(
            "SELECT host FROM records WHERE domain_id = ? AND rtype = 'MX' AND value = 'b.com' ORDER BY host",
        )
        .bind(d1)
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(hosts, vec!["@", "mail"], "替换不应改动主机记录");
        let (ttl, rtype): (i64, String) = sqlx::query_as(
            "SELECT ttl, rtype FROM records WHERE domain_id = ? AND host = 'www' AND rtype = 'A'",
        )
        .bind(d1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!((ttl, rtype.as_str()), (600, "A"), "其他类型记录不应改变");

        // 可选 host 过滤：仅 host=filter 的 c.com 被替换
        for (host, value) in [("filter", "c.com"), ("filter2", "c.com")] {
            let body = format!(
                r#"{{"op":"create","domain_ids":[{d1}],"host":"{host}","rtype":"MX","value":"{value}"}}"#
            );
            let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
            assert_eq!(res.status(), 200);
        }
        let body = format!(
            r#"{{"op":"replace","domain_ids":[{d1}],"host":"filter","rtype":"MX","from_value":"c.com","to_value":"d.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "updated");
        assert_eq!(body["results"][0]["replaced"], 1);
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM records WHERE domain_id = ? AND host = 'filter2' AND value = 'c.com'",
        )
        .bind(d1)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(n, 1, "host 过滤外的记录不应改变");

        // 无命中：not_found，不创建记录
        let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        let body = format!(
            r#"{{"op":"replace","domain_ids":[{d1}],"rtype":"MX","from_value":"missing.com","to_value":"new.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "not_found");
        assert_eq!(body["results"][0]["matched"], 0);
        assert_eq!(body["results"][0]["replaced"], 0);
        let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(before, after, "无命中替换不应创建记录");
    }

    #[tokio::test]
    async fn bulk_records_replace_partial_and_failed() {
        let (app, cookie, mock, state, domain_id) = bulk_test_setup().await;
        let url = "/api/v1/records/batch";

        for host in ["@", "mail"] {
            let body = format!(
                r#"{{"op":"create","domain_ids":[{domain_id}],"host":"{host}","rtype":"MX","value":"a.com"}}"#
            );
            let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
            assert_eq!(res.status(), 200);
        }

        // 第一次更新失败、第二次成功 → partial，并返回成功/失败条数
        mock.state.lock().await.fail_update = Some(ProviderError::Api {
            code: "boom".into(),
            message: "模拟更新失败".into(),
        });
        let body = format!(
            r#"{{"op":"replace","domain_ids":[{domain_id}],"rtype":"MX","from_value":"a.com","to_value":"b.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        let body = body_json(res).await;
        let result = &body["results"][0];
        assert_eq!(result["status"], "partial");
        assert_eq!(result["matched"], 2);
        assert_eq!(result["replaced"], 1);
        assert_eq!(result["failed_records"], 1);
        assert!(result["reason"].as_str().unwrap().contains("成功替换 1 条"));
        assert_eq!(body["summary"]["partial"], 1);
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM records WHERE domain_id = ? AND rtype = 'MX' AND value = 'b.com'",
        )
        .bind(domain_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(n, 1);
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM records WHERE domain_id = ? AND rtype = 'MX' AND value = 'a.com'",
        )
        .bind(domain_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(n, 1, "失败的记录应保持旧值");

        // 全部失败 → failed
        let body = format!(
            r#"{{"op":"create","domain_ids":[{domain_id}],"host":"fail","rtype":"MX","value":"c.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        mock.state.lock().await.fail_update = Some(ProviderError::Api {
            code: "boom".into(),
            message: "模拟更新失败".into(),
        });
        let body = format!(
            r#"{{"op":"replace","domain_ids":[{domain_id}],"rtype":"MX","from_value":"c.com","to_value":"d.com"}}"#
        );
        let res = req(&app, "POST", url, Some(&body), Some(&cookie)).await;
        let body = body_json(res).await;
        assert_eq!(body["results"][0]["status"], "failed");
        assert_eq!(body["results"][0]["matched"], 1);
        assert_eq!(body["results"][0]["replaced"], 0);
        assert_eq!(body["results"][0]["failed_records"], 1);
        assert_eq!(body["summary"]["failed"], 1);
    }

    #[tokio::test]
    async fn bulk_records_validation_and_auth() {
        let (app, cookie, _mock, state, domain_id) = bulk_test_setup().await;
        let url = "/api/v1/records/batch";
        let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records")
            .fetch_one(&state.pool)
            .await
            .unwrap();

        // 空域名集合 / 超限 / 非法类型 / 非法冲突策略 / 替换缺少必填项 → 400 且不执行
        for bad in [
            r#"{"op":"create","domain_ids":[],"host":"a","rtype":"A","value":"1.1.1.1"}"#
                .to_string(),
            format!(
                r#"{{"op":"create","domain_ids":[{}],"host":"a","rtype":"A","value":"1.1.1.1"}}"#,
                (0..201)
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            format!(
                r#"{{"op":"create","domain_ids":[{domain_id}],"host":"a","rtype":"PTR","value":"1.1.1.1"}}"#
            ),
            format!(
                r#"{{"op":"create","domain_ids":[{domain_id}],"host":"a","rtype":"A","value":"1.1.1.1","on_conflict":"boom"}}"#
            ),
            // 替换缺少旧值 / 新值 / 类型，或值为空白
            format!(
                r#"{{"op":"replace","domain_ids":[{domain_id}],"rtype":"MX","to_value":"b.com"}}"#
            ),
            format!(
                r#"{{"op":"replace","domain_ids":[{domain_id}],"rtype":"MX","from_value":"a.com"}}"#
            ),
            format!(
                r#"{{"op":"replace","domain_ids":[{domain_id}],"from_value":"a.com","to_value":"b.com"}}"#
            ),
            format!(
                r#"{{"op":"replace","domain_ids":[{domain_id}],"rtype":"MX","from_value":"  ","to_value":"b.com"}}"#
            ),
        ] {
            let res = req(&app, "POST", url, Some(&bad), Some(&cookie)).await;
            assert_eq!(res.status(), 400, "{bad}");
        }
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        // 校验失败不应产生任何记录（mock 同步预置记录数保持不变）
        assert_eq!(n, before, "校验失败不应产生记录");

        // 未登录 → 401
        let res = req(
            &app,
            "POST",
            url,
            Some(r#"{"op":"query","domain_ids":[1],"host":"site"}"#),
            None,
        )
        .await;
        assert_eq!(res.status(), 401);
    }
}
