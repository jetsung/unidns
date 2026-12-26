//! MCP 工具定义与实现：查询、记录写操作与同步触发。
//!
//! 工具处理器只负责参数反序列化、调用 `crate::web` 中的共享业务函数，
//! 并把 `ApiResult` 转换为 MCP 工具结果（成功 text JSON / 业务失败 isError）。

use rmcp::{
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    error::{ApiResult, AppError},
    mcp::UnidnsMcp,
};

// ---------- 结果与错误辅助 ----------

fn error_code(e: &AppError) -> &'static str {
    match e {
        AppError::BadRequest(_) => "invalid_request",
        AppError::Unauthorized | AppError::UnauthorizedMsg(_) => "unauthorized",
        AppError::NotFound => "not_found",
        AppError::Provider(pe) => match pe {
            crate::providers::ProviderError::Auth(_) => "provider_auth",
            crate::providers::ProviderError::NotFound(_) => "provider_not_found",
            crate::providers::ProviderError::Unsupported(_) => "provider_unsupported",
            crate::providers::ProviderError::RateLimited { .. } => "provider_rate_limited",
            crate::providers::ProviderError::Network(_) => "provider_network",
            crate::providers::ProviderError::Api { .. } => "provider_api",
        },
        AppError::Internal(_) | AppError::Db(_) => "internal",
    }
}

/// 将共享业务函数结果转换为 MCP 工具结果：成功为 text JSON，业务失败为 `isError: true`。
fn to_tool_result(result: ApiResult<Value>) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::success(vec![ContentBlock::text(value.to_string())]),
        Err(e) => {
            let payload = serde_json::json!({
                "error": {"code": error_code(&e), "message": e.to_string()}
            });
            CallToolResult::error(vec![ContentBlock::text(payload.to_string())])
        }
    }
}

// ---------- 查询类工具参数 ----------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListAccountsParams {
    /// 页码（从 1 起，默认 1）
    pub page: Option<i64>,
    /// 每页条数（默认 10，最大 200）
    pub page_size: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetAccountParams {
    /// 平台账户 ID
    pub account_id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDomainsParams {
    /// 域名关键字（模糊匹配）
    pub keyword: Option<String>,
    /// 平台类型过滤（aliyun/dnspod/dnspod_intl/edgeone/edgeone_intl/cloudflare/volcengine）
    pub provider: Option<String>,
    /// 页码（从 1 起，默认 1）
    pub page: Option<i64>,
    /// 每页条数（默认 10，最大 200）
    pub page_size: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetDomainParams {
    /// 域名 ID
    pub domain_id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListRecordsParams {
    /// 域名 ID
    pub domain_id: i64,
    /// 记录类型过滤：A/AAAA/CNAME/MX/TXT/NS/SRV/CAA
    pub rtype: Option<String>,
    /// 主机记录关键字（模糊匹配）
    pub keyword: Option<String>,
    /// 状态过滤：enabled/disabled
    pub status: Option<String>,
    /// 页码（从 1 起，默认 1）
    pub page: Option<i64>,
    /// 每页条数（默认 10，最大 200）
    pub page_size: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSyncRunsParams {
    /// 按平台账户 ID 过滤
    pub account_id: Option<i64>,
    /// 返回条数（默认 50，最大 500）
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetSyncRunParams {
    /// 同步运行记录 ID
    pub run_id: i64,
}

// ---------- 记录写操作工具参数 ----------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateRecordParams {
    /// 域名 ID
    pub domain_id: i64,
    /// 主机记录（根记录使用 @）
    pub host: String,
    /// 记录类型：A/AAAA/CNAME/MX/TXT/NS/SRV/CAA
    pub rtype: String,
    /// 记录值
    pub value: String,
    /// TTL（秒，1-86400，默认 600）
    pub ttl: Option<u64>,
    /// 解析线路（默认 default）
    pub line: Option<String>,
    /// 代理状态（CloudFlare 语义）
    pub proxied: Option<bool>,
    /// 备注（EdgeOne 仅本地保存；火山引擎最多 16 字符）
    pub remark: Option<String>,
    /// 权重（EdgeOne 适用，-1~100）
    pub weight: Option<i64>,
    /// 优先级（EdgeOne MX 适用，0~50）
    pub priority: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateRecordParams {
    /// 解析记录 ID
    pub record_id: i64,
    /// 主机记录（根记录使用 @）
    pub host: Option<String>,
    /// 记录类型：A/AAAA/CNAME/MX/TXT/NS/SRV/CAA
    pub rtype: Option<String>,
    /// 记录值
    pub value: Option<String>,
    /// TTL（秒，1-86400）
    pub ttl: Option<u64>,
    /// 解析线路
    pub line: Option<String>,
    /// 代理状态（CloudFlare 语义）
    pub proxied: Option<bool>,
    /// 备注（空字符串表示清除）
    pub remark: Option<String>,
    /// 权重（EdgeOne 适用，-1~100）
    pub weight: Option<i64>,
    /// 优先级（EdgeOne MX 适用，0~50）
    pub priority: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteRecordParams {
    /// 解析记录 ID
    pub record_id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetRecordStatusParams {
    /// 解析记录 ID
    pub record_id: i64,
    /// true 启用 / false 停用
    pub enabled: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateDomainRemarkParams {
    /// 域名 ID
    pub domain_id: i64,
    /// 域名备注（空字符串表示清除，最长 500 字符）
    pub remark: String,
}

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(rename_all = "lowercase")]
pub enum BatchOpParam {
    /// 增：按冲突策略新增
    Create,
    /// 删：精确匹配删除
    Delete,
    /// 改：upsert（存在即更新、不存在即新增）
    Set,
    /// 替换：按记录类型 + 旧值精确匹配替换为新值
    Replace,
    /// 查：按主机记录和/或记录值精确匹配查询
    Query,
}

impl From<BatchOpParam> for crate::web::records::BulkOp {
    fn from(op: BatchOpParam) -> Self {
        match op {
            BatchOpParam::Create => Self::Create,
            BatchOpParam::Delete => Self::Delete,
            BatchOpParam::Set => Self::Set,
            BatchOpParam::Replace => Self::Replace,
            BatchOpParam::Query => Self::Query,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BatchRecordsParams {
    /// 操作类型：create/delete/set/replace/query
    pub op: BatchOpParam,
    /// 域名 ID 列表（1-200 个）
    pub domain_ids: Vec<i64>,
    /// 主机记录（查询与替换操作可省略；根记录使用 @）
    pub host: Option<String>,
    /// 记录类型：A/AAAA/CNAME/MX/TXT/NS/SRV/CAA
    pub rtype: Option<String>,
    /// 记录值（create/set/delete 必填；query 与 host 至少提供一项）
    pub value: Option<String>,
    /// 仅 replace 使用：旧记录值（精确匹配）
    pub from_value: Option<String>,
    /// 仅 replace 使用：新记录值
    pub to_value: Option<String>,
    /// TTL（秒，1-86400）
    pub ttl: Option<u64>,
    /// 仅 create 使用：冲突策略 skip（默认）| update
    pub on_conflict: Option<String>,
}

// ---------- 同步工具参数 ----------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SyncAccountParams {
    /// 平台账户 ID
    pub account_id: i64,
}

#[tool_router(vis = "pub(crate)")]
impl UnidnsMcp {
    // ----- 查询工具（只读） -----

    #[tool(
        name = "list_accounts",
        description = "列出平台账户（凭据脱敏，含最近一次同步结果），支持分页。账户只读，不返回凭据明文。",
        annotations(
            title = "列出平台账户",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_accounts(&self, Parameters(p): Parameters<ListAccountsParams>) -> CallToolResult {
        to_tool_result(
            crate::web::accounts::query_accounts(
                &self.state,
                p.page.unwrap_or(1),
                p.page_size.unwrap_or(10),
            )
            .await,
        )
    }

    #[tool(
        name = "get_account",
        description = "按 account_id 获取平台账户详情（凭据仅返回脱敏掩码，不返回明文）。",
        annotations(
            title = "获取平台账户详情",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_account(&self, Parameters(p): Parameters<GetAccountParams>) -> CallToolResult {
        to_tool_result(crate::web::accounts::query_account(&self.state, p.account_id).await)
    }

    #[tool(
        name = "list_domains",
        description = "分页列出已同步域名，可按域名关键字（keyword）与平台类型（provider）过滤；返回所属账户、平台类型与记录数。",
        annotations(
            title = "列出域名",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_domains(&self, Parameters(p): Parameters<ListDomainsParams>) -> CallToolResult {
        to_tool_result(
            crate::web::records::query_domains(
                &self.state,
                p.keyword.as_deref(),
                p.provider.as_deref(),
                p.page.unwrap_or(1),
                p.page_size.unwrap_or(10),
            )
            .await,
        )
    }

    #[tool(
        name = "get_domain",
        description = "按 domain_id 获取域名详情（所属账户、平台类型与本地备注）。",
        annotations(
            title = "获取域名详情",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_domain(&self, Parameters(p): Parameters<GetDomainParams>) -> CallToolResult {
        to_tool_result(crate::web::records::query_domain(&self.state, p.domain_id).await)
    }

    #[tool(
        name = "list_records",
        description = "分页列出域名下的解析记录，可按记录类型（rtype：A/AAAA/CNAME/MX/TXT/NS/SRV/CAA）、主机记录关键字（keyword）与状态（status：enabled/disabled）过滤。",
        annotations(
            title = "列出解析记录",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_records(&self, Parameters(p): Parameters<ListRecordsParams>) -> CallToolResult {
        to_tool_result(
            crate::web::records::query_records(
                &self.state,
                p.domain_id,
                p.rtype.as_deref(),
                p.keyword.as_deref(),
                p.status.as_deref(),
                p.page.unwrap_or(1),
                p.page_size.unwrap_or(10),
            )
            .await,
        )
    }

    #[tool(
        name = "list_sync_runs",
        description = "列出同步运行历史（按 id 倒序），可按 account_id 过滤，limit 默认 50（最大 500）。",
        annotations(
            title = "列出同步运行历史",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_sync_runs(
        &self,
        Parameters(p): Parameters<ListSyncRunsParams>,
    ) -> CallToolResult {
        to_tool_result(
            crate::web::sync_api::query_runs(&self.state, p.account_id, p.limit.unwrap_or(50))
                .await,
        )
    }

    #[tool(
        name = "get_sync_run",
        description = "按 run_id 查询单次同步运行的状态、统计与错误信息。",
        annotations(
            title = "获取同步运行详情",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_sync_run(&self, Parameters(p): Parameters<GetSyncRunParams>) -> CallToolResult {
        to_tool_result(crate::web::sync_api::query_run(&self.state, p.run_id).await)
    }

    #[tool(
        name = "get_sync_settings",
        description = "读取当前同步设置（自动同步间隔 interval_minutes，0 表示停用自动同步）。",
        annotations(
            title = "获取同步设置",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_sync_settings(&self) -> CallToolResult {
        to_tool_result(crate::web::sync_api::query_settings(&self.state).await)
    }

    // ----- 记录写操作工具（回写平台） -----

    #[tool(
        name = "create_record",
        description = "在指定域名下创建解析记录并实时回写平台。rtype 仅支持 A/AAAA/CNAME/MX/TXT/NS/SRV/CAA；TTL 1–86400（默认 600）；weight -1~100（仅 EdgeOne 适用）、priority 0~50（仅 EdgeOne MX 适用）；备注对所有平台可提交，EdgeOne 仅本地保存，火山引擎备注最多 16 字符；停用账户不可操作。",
        annotations(
            title = "创建解析记录",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn create_record(&self, Parameters(p): Parameters<CreateRecordParams>) -> CallToolResult {
        let input = crate::providers::RecordInput {
            host: p.host,
            rtype: p.rtype,
            value: p.value,
            ttl: p.ttl.unwrap_or(600),
            line: p.line,
            proxied: p.proxied,
            remark: p.remark,
            weight: p.weight,
            priority: p.priority,
        };
        to_tool_result(
            crate::web::records::create_record_in(&self.state, p.domain_id, &input).await,
        )
    }

    #[tool(
        name = "update_record",
        description = "修改解析记录并实时回写平台（至少提供一个要修改的字段）。字段含义与 create_record 相同；平台侧记录不存在时返回失败；停用账户不可操作。",
        annotations(
            title = "修改解析记录",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn update_record(&self, Parameters(p): Parameters<UpdateRecordParams>) -> CallToolResult {
        let record_id = p.record_id;
        let update = crate::web::records::RecordUpdate {
            host: p.host,
            rtype: p.rtype,
            value: p.value,
            ttl: p.ttl,
            line: p.line,
            proxied: p.proxied,
            remark: p.remark,
            weight: p.weight,
            priority: p.priority,
        };
        to_tool_result(
            crate::web::records::update_record_by_id(&self.state, record_id, update)
                .await
                .map(|()| serde_json::json!({"ok": true, "record_id": record_id})),
        )
    }

    #[tool(
        name = "delete_record",
        description = "删除解析记录并回写平台（破坏性操作，不可恢复）。平台侧已不存在时按幂等成功处理；停用账户不可操作。",
        annotations(
            title = "删除解析记录",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn delete_record(&self, Parameters(p): Parameters<DeleteRecordParams>) -> CallToolResult {
        let record_id = p.record_id;
        to_tool_result(
            crate::web::records::delete_record_by_id(&self.state, record_id)
                .await
                .map(|()| serde_json::json!({"ok": true, "record_id": record_id})),
        )
    }

    #[tool(
        name = "set_record_status",
        description = "启用或停用解析记录并回写平台（enabled=true 启用、false 停用）。平台不支持启停时返回错误；停用账户不可操作。",
        annotations(
            title = "启用或停用解析记录",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn set_record_status(
        &self,
        Parameters(p): Parameters<SetRecordStatusParams>,
    ) -> CallToolResult {
        let record_id = p.record_id;
        to_tool_result(
            crate::web::records::set_record_status_by_id(&self.state, record_id, p.enabled)
                .await
                .map(|()| {
                    serde_json::json!({"ok": true, "record_id": record_id, "enabled": p.enabled})
                }),
        )
    }

    #[tool(
        name = "update_domain_remark",
        description = "更新域名备注：阿里云、DNSPod（国内/国际站）、火山引擎回写平台，其余平台仅本地保存；空字符串表示清除备注，最长 500 字符。",
        annotations(
            title = "更新域名备注",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn update_domain_remark(
        &self,
        Parameters(p): Parameters<UpdateDomainRemarkParams>,
    ) -> CallToolResult {
        to_tool_result(
            crate::web::records::set_domain_remark(&self.state, p.domain_id, &p.remark).await,
        )
    }

    #[tool(
        name = "batch_records",
        description = "跨域名批量解析记录操作（单次 1–200 个域名）。op：create（新增，on_conflict=skip/update）、delete（按 host+rtype 精确匹配删除，value 作确认输入）、set（upsert）、replace（按 rtype+from_value 精确替换为 to_value，不修改其他字段）、query（按 host 和/或 value 精确查询，不修改数据）。单域名失败不中断整批；写操作实时回写平台。",
        annotations(
            title = "跨域名批量记录操作",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn batch_records(&self, Parameters(p): Parameters<BatchRecordsParams>) -> CallToolResult {
        let req = crate::web::records::BulkRecordRequest {
            op: p.op.into(),
            domain_ids: p.domain_ids,
            host: p.host.unwrap_or_default(),
            rtype: p.rtype,
            value: p.value,
            from_value: p.from_value,
            to_value: p.to_value,
            ttl: p.ttl,
            on_conflict: p.on_conflict,
        };
        to_tool_result(crate::web::records::bulk_apply(&self.state, &req).await)
    }

    // ----- 同步工具（触发后台同步） -----

    #[tool(
        name = "trigger_sync",
        description = "异步触发所有已启用账户的全量同步，立即返回各账户启动结果（started 含 account_id、account_name、run_id）；可用 get_sync_run 或 list_sync_runs 查询进度与结果。没有可同步的已启用账户或所有账户均有任务在执行时返回错误。",
        annotations(
            title = "触发全量同步",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn trigger_sync(&self) -> CallToolResult {
        to_tool_result(crate::web::sync_api::start_sync_all(&self.state).await)
    }

    #[tool(
        name = "sync_account",
        description = "异步触发指定已启用账户的同步，立即返回 run_id；账户不存在或已停用返回错误。可用 get_sync_run 或 list_sync_runs 查询进度与结果。",
        annotations(
            title = "同步单个账户",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn sync_account(&self, Parameters(p): Parameters<SyncAccountParams>) -> CallToolResult {
        to_tool_result(crate::web::sync_api::start_sync_one(&self.state, p.account_id).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::{SharedState, login_for_test, router, test_app_with_multi_mock};
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    async fn mcp_post(
        app: &axum::Router,
        auth: &str,
        sid: Option<&str>,
        body: Value,
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1:18686")
            .header("authorization", auth)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(sid) = sid {
            builder = builder
                .header("mcp-session-id", sid)
                .header("MCP-Protocol-Version", "2025-11-25");
        }
        let req = builder.body(Body::from(body.to_string())).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8_lossy(&bytes).to_string())
    }

    fn parse_rpc_response(body: &str, id: i64) -> Value {
        if let Ok(v) = serde_json::from_str::<Value>(body)
            && v.get("jsonrpc").is_some()
        {
            return v;
        }
        for line in body.lines() {
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(v) = serde_json::from_str::<Value>(data.trim())
                && v.get("id") == Some(&json!(id))
            {
                return v;
            }
        }
        panic!("未找到 id={id} 的 JSON-RPC 响应: {body}");
    }

    /// 带 Bearer 认证与已初始化会话的 MCP 测试客户端。
    struct McpClient {
        app: axum::Router,
        auth: String,
        sid: String,
        next_id: i64,
    }

    impl McpClient {
        async fn new(state: &SharedState) -> Self {
            let app = router(state.clone());
            let (_, token) = crate::tokens::create_token(&state.pool, "测试客户端")
                .await
                .unwrap();
            let auth = format!("Bearer {token}");
            let (status, headers, body) = mcp_post(
                &app,
                &auth,
                None,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {},
                        "clientInfo": {"name": "test-client", "version": "1.0.0"}
                    }
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "initialize 失败: {body}");
            let sid = headers
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .expect("initialize 应返回 Mcp-Session-Id")
                .to_string();
            let (status, _, body) = mcp_post(
                &app,
                &auth,
                Some(&sid),
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            )
            .await;
            assert_eq!(status, StatusCode::ACCEPTED, "initialized 通知失败: {body}");
            Self {
                app,
                auth,
                sid,
                next_id: 2,
            }
        }

        async fn request(&mut self, method: &str, params: Value) -> Value {
            let id = self.next_id;
            self.next_id += 1;
            let mut body = json!({"jsonrpc": "2.0", "id": id, "method": method});
            if !params.is_null() {
                body["params"] = params;
            }
            let (status, _, text) = mcp_post(&self.app, &self.auth, Some(&self.sid), body).await;
            assert_eq!(status, StatusCode::OK, "{method} 应返回 200: {text}");
            parse_rpc_response(&text, id)
        }

        async fn list_tools(&mut self) -> Vec<Value> {
            let rpc = self.request("tools/list", Value::Null).await;
            rpc["result"]["tools"]
                .as_array()
                .unwrap_or_else(|| panic!("tools 应为数组: {rpc}"))
                .clone()
        }

        async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
            let rpc = self
                .request("tools/call", json!({"name": name, "arguments": arguments}))
                .await;
            assert!(
                rpc.get("error").is_none(),
                "tools/call 返回 JSON-RPC 错误: {rpc}"
            );
            rpc["result"].clone()
        }
    }

    fn tool_text(result: &Value) -> String {
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("工具结果缺少 text 内容块: {result}"))
            .to_string()
    }

    fn tool_json(result: &Value) -> Value {
        assert_ne!(result["isError"], json!(true), "工具返回业务错误: {result}");
        serde_json::from_str(&tool_text(result))
            .unwrap_or_else(|e| panic!("工具结果不是 JSON（{e}）: {result}"))
    }

    async fn create_account(app: &axum::Router, cookie: &str, body: &str) -> i64 {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/api/v1/accounts")
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice::<Value>(&bytes).unwrap()["id"]
            .as_i64()
            .unwrap()
    }

    /// 准备两个账户、两个域名、两条记录与一条同步运行记录；返回 (账户1, 域名1, 运行1)。
    async fn setup_query_data(state: &SharedState) -> (i64, i64, i64) {
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let acct1 = create_account(
            &app,
            &cookie,
            r#"{"name":"主账户","provider_type":"aliyun","credentials":{"access_key_id":"LTAIabcdef123456","access_key_secret":"top-secret-value-987654","mock_id":"a"}}"#,
        )
        .await;
        let acct2 = create_account(
            &app,
            &cookie,
            r#"{"name":"备用账户","provider_type":"cloudflare","credentials":{"api_token":"cf-token-secret-9999","mock_id":"b"}}"#,
        )
        .await;
        let now = crate::models::now_utc();
        sqlx::query("INSERT INTO domains (account_id, name, provider_domain_id, status, synced_at, remark) VALUES (?, 'example.com', 'z1', 'active', ?, '示例域名')")
            .bind(acct1)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        let domain1: i64 = sqlx::query_scalar("SELECT id FROM domains WHERE name = 'example.com'")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO domains (account_id, name, provider_domain_id, status, synced_at) VALUES (?, 'other.org', 'z2', 'active', ?)")
            .bind(acct2)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO records (domain_id, account_id, provider_record_id, host, rtype, value, ttl, line, status, synced_at) VALUES (?, ?, 'r1', 'www', 'A', '1.1.1.1', 600, 'default', 'enabled', ?)")
            .bind(domain1)
            .bind(acct1)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO records (domain_id, account_id, provider_record_id, host, rtype, value, ttl, line, status, synced_at) VALUES (?, ?, 'r2', 'api', 'AAAA', '::1', 600, 'default', 'disabled', ?)")
            .bind(domain1)
            .bind(acct1)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO sync_runs (account_id, scope, started_at, finished_at, status, stats_json) VALUES (?, 'account', ?, ?, 'success', '{\"domains\":1}')")
            .bind(acct1)
            .bind(&now)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        let run_id: i64 = sqlx::query_scalar("SELECT id FROM sync_runs ORDER BY id DESC LIMIT 1")
            .fetch_one(&state.pool)
            .await
            .unwrap();
        (acct1, domain1, run_id)
    }

    const QUERY_TOOLS: [&str; 8] = [
        "list_accounts",
        "get_account",
        "list_domains",
        "get_domain",
        "list_records",
        "list_sync_runs",
        "get_sync_run",
        "get_sync_settings",
    ];

    #[tokio::test]
    async fn tools_list_exposes_read_only_query_tools() {
        let (state, _mocks) = test_app_with_multi_mock().await;
        let mut client = McpClient::new(&state).await;
        let tools = client.list_tools().await;
        for name in QUERY_TOOLS {
            let tool = tools
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("tools/list 缺少工具 {name}: {tools:?}"));
            let annotations = &tool["annotations"];
            assert_eq!(annotations["readOnlyHint"], true, "{name} 应为只读");
            assert_eq!(annotations["destructiveHint"], false, "{name} 不应破坏数据");
            assert_eq!(annotations["idempotentHint"], true, "{name} 应幂等");
            assert_eq!(annotations["openWorldHint"], false, "{name} 不访问外部平台");
            assert!(
                tool["description"].as_str().is_some_and(|d| !d.is_empty()),
                "{name} 应有中文描述"
            );
            let schema = &tool["inputSchema"];
            assert_eq!(
                schema["type"], "object",
                "{name} schema 应为 object: {schema}"
            );
            assert!(
                schema.get("properties").is_some(),
                "{name} schema 应包含 properties: {schema}"
            );
        }
    }

    #[tokio::test]
    async fn query_tools_paginate_filter_and_mask_credentials() {
        let (state, _mocks) = test_app_with_multi_mock().await;
        let (acct1, domain1, run_id) = setup_query_data(&state).await;
        let mut client = McpClient::new(&state).await;

        // list_accounts：分页 + 凭据脱敏
        let result = client
            .call_tool("list_accounts", json!({"page": 1, "page_size": 1}))
            .await;
        assert_eq!(result["isError"], false);
        let text = tool_text(&result);
        assert!(
            !text.contains("top-secret-value-987654"),
            "凭据明文泄漏: {text}"
        );
        assert!(
            !text.contains("LTAIabcdef123456"),
            "AccessKey 明文泄漏: {text}"
        );
        assert!(text.contains("****3456"), "应包含凭据掩码: {text}");
        let body = tool_json(&result);
        assert_eq!(body["total"], 2);
        assert_eq!(body["page"], 1);
        assert_eq!(body["page_size"], 1);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);

        // get_account：详情脱敏
        let result = client
            .call_tool("get_account", json!({"account_id": acct1}))
            .await;
        let text = tool_text(&result);
        assert!(
            !text.contains("top-secret-value-987654"),
            "凭据明文泄漏: {text}"
        );
        let account = tool_json(&result);
        assert_eq!(account["name"], "主账户");
        assert_eq!(account["credentials_mask"], "****3456");

        // list_domains：关键字与平台过滤、分页上限钳制
        let body = tool_json(
            &client
                .call_tool("list_domains", json!({"keyword": "example"}))
                .await,
        );
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"][0]["name"], "example.com");
        assert_eq!(body["items"][0]["record_count"], 2);
        let body = tool_json(
            &client
                .call_tool("list_domains", json!({"provider": "cloudflare"}))
                .await,
        );
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"][0]["name"], "other.org");
        let body = tool_json(
            &client
                .call_tool("list_domains", json!({"page_size": 500}))
                .await,
        );
        assert_eq!(body["page_size"], 200, "page_size 应钳制到上限 200");

        // get_domain
        let domain = tool_json(
            &client
                .call_tool("get_domain", json!({"domain_id": domain1}))
                .await,
        );
        assert_eq!(domain["name"], "example.com");
        assert_eq!(domain["account_name"], "主账户");
        assert_eq!(domain["remark"], "示例域名");

        // list_records：分页与过滤
        let body = tool_json(
            &client
                .call_tool("list_records", json!({"domain_id": domain1}))
                .await,
        );
        assert_eq!(body["total"], 2);
        assert_eq!(body["items"].as_array().unwrap().len(), 2);
        let body = tool_json(
            &client
                .call_tool("list_records", json!({"domain_id": domain1, "rtype": "A"}))
                .await,
        );
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"][0]["host"], "www");
        let body = tool_json(
            &client
                .call_tool(
                    "list_records",
                    json!({"domain_id": domain1, "status": "disabled"}),
                )
                .await,
        );
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"][0]["host"], "api");
        let body = tool_json(
            &client
                .call_tool(
                    "list_records",
                    json!({"domain_id": domain1, "keyword": "api", "page": 1, "page_size": 1}),
                )
                .await,
        );
        assert_eq!(body["total"], 1);
        assert_eq!(body["items"].as_array().unwrap().len(), 1);

        // list_sync_runs：账户过滤与 limit
        let body = tool_json(
            &client
                .call_tool("list_sync_runs", json!({"account_id": acct1, "limit": 1}))
                .await,
        );
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["account_name"], "主账户");
        assert_eq!(items[0]["status"], "success");

        // get_sync_run
        let run = tool_json(
            &client
                .call_tool("get_sync_run", json!({"run_id": run_id}))
                .await,
        );
        assert_eq!(run["status"], "success");
        assert_eq!(run["stats"]["domains"], 1);
        assert_eq!(run["account_id"], acct1);

        // get_sync_settings
        let settings = tool_json(&client.call_tool("get_sync_settings", json!({})).await);
        assert_eq!(settings["interval_minutes"], 0);
    }

    #[tokio::test]
    async fn query_tool_business_errors_are_is_error() {
        let (state, _mocks) = test_app_with_multi_mock().await;
        let mut client = McpClient::new(&state).await;

        for (name, args) in [
            ("get_account", json!({"account_id": 999})),
            ("get_domain", json!({"domain_id": 999})),
            ("get_sync_run", json!({"run_id": 999})),
            ("list_records", json!({"domain_id": 999})),
        ] {
            let result = client.call_tool(name, args).await;
            assert_eq!(
                result["isError"], true,
                "{name} 应返回 isError: true: {result}"
            );
            let text = tool_text(&result);
            assert!(
                text.contains("not_found") && text.contains("资源不存在"),
                "{name} 错误文本应含错误码与原因: {text}"
            );
        }
    }

    /// 准备写操作测试数据：启用账户 + 与 MockState::with_zone 一致的域名与两条记录。
    async fn setup_write_data(
        state: &SharedState,
        mock: &crate::providers::mock::MockProvider,
    ) -> (i64, i64) {
        {
            let mut guard = mock.state.lock().await;
            *guard = crate::providers::mock::MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let acct = create_account(
            &app,
            &cookie,
            r#"{"name":"主账户","provider_type":"aliyun","credentials":{"access_key_id":"LTAIabcdef123456","access_key_secret":"top-secret-value-987654","mock_id":"a"}}"#,
        )
        .await;
        let now = crate::models::now_utc();
        sqlx::query("INSERT INTO domains (account_id, name, provider_domain_id, status, synced_at) VALUES (?, 'example.com', 'zone-example.com', 'active', ?)")
            .bind(acct)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        let domain_id: i64 =
            sqlx::query_scalar("SELECT id FROM domains WHERE name = 'example.com'")
                .fetch_one(&state.pool)
                .await
                .unwrap();
        sqlx::query("INSERT INTO records (domain_id, account_id, provider_record_id, host, rtype, value, ttl, line, status, synced_at) VALUES (?, ?, 'rec-example.com-1', 'www', 'A', '1.2.3.4', 600, 'default', 'enabled', ?)")
            .bind(domain_id)
            .bind(acct)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO records (domain_id, account_id, provider_record_id, host, rtype, value, ttl, line, status, synced_at) VALUES (?, ?, 'rec-example.com-2', '@', 'AAAA', '::1', 300, 'default', 'enabled', ?)")
            .bind(domain_id)
            .bind(acct)
            .bind(&now)
            .execute(&state.pool)
            .await
            .unwrap();
        (acct, domain_id)
    }

    #[tokio::test]
    async fn write_tools_annotations_and_schema() {
        let (state, _mocks) = test_app_with_multi_mock().await;
        let mut client = McpClient::new(&state).await;
        let tools = client.list_tools().await;
        let expected = [
            ("create_record", false, false, false, true),
            ("update_record", false, false, false, true),
            ("delete_record", false, true, false, true),
            ("set_record_status", false, false, true, true),
            ("update_domain_remark", false, false, true, true),
            ("batch_records", false, true, false, true),
        ];
        for (name, read_only, destructive, idempotent, open_world) in expected {
            let tool = tools
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("tools/list 缺少工具 {name}"));
            let a = &tool["annotations"];
            assert_eq!(a["readOnlyHint"], read_only, "{name} readOnlyHint");
            assert_eq!(a["destructiveHint"], destructive, "{name} destructiveHint");
            assert_eq!(a["idempotentHint"], idempotent, "{name} idempotentHint");
            assert_eq!(a["openWorldHint"], open_world, "{name} openWorldHint");
        }
        let batch = tools.iter().find(|t| t["name"] == "batch_records").unwrap();
        let op_schema = &batch["inputSchema"]["properties"]["op"];
        let op_values: Vec<String> = if let Some(enum_values) = op_schema["enum"].as_array() {
            enum_values
                .iter()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect()
        } else {
            batch["inputSchema"]["$defs"]["BatchOpParam"]["oneOf"]
                .as_array()
                .unwrap_or_else(|| {
                    panic!(
                        "batch_records.op 应有 enum 或 $defs: {}",
                        batch["inputSchema"]
                    )
                })
                .iter()
                .filter_map(|e| e["const"].as_str().map(str::to_owned))
                .collect()
        };
        for value in ["create", "delete", "set", "replace", "query"] {
            assert!(
                op_values.iter().any(|e| e == value),
                "op enum 缺少 {value}: {op_values:?}"
            );
        }
    }

    #[tokio::test]
    async fn write_tools_writeback_validation_and_platform_errors() {
        let (state, mock) = crate::web::test_app_with_mock().await;
        let (acct, domain_id) = setup_write_data(&state, &mock).await;
        let mut client = McpClient::new(&state).await;
        let _ = mock.take_calls().await;

        // create_record 成功回写平台与本地
        let created = tool_json(
            &client
                .call_tool(
                    "create_record",
                    json!({
                        "domain_id": domain_id,
                        "host": "new",
                        "rtype": "A",
                        "value": "5.6.7.8",
                        "ttl": 600,
                        "remark": "新记录"
                    }),
                )
                .await,
        );
        let new_id = created["id"].as_i64().unwrap();
        assert!(
            created["provider_record_id"]
                .as_str()
                .unwrap()
                .starts_with("mock-")
        );
        let calls = mock.take_calls().await;
        assert!(calls.iter().any(|c| c == "create_record"), "{calls:?}");
        let local: (String, String) =
            sqlx::query_as("SELECT value, remark FROM records WHERE id = ?")
                .bind(new_id)
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(local, ("5.6.7.8".into(), "新记录".into()));
        assert!(
            mock.state.lock().await.records["example.com"]
                .iter()
                .any(|r| r.host == "new" && r.value == "5.6.7.8")
        );

        // 参数无效：返回 isError 且不调用平台
        let bad = client
            .call_tool(
                "create_record",
                json!({"domain_id": domain_id, "host": "x", "rtype": "BAD", "value": "1.1.1.1"}),
            )
            .await;
        assert_eq!(bad["isError"], true);
        assert!(tool_text(&bad).contains("invalid_request"));
        assert!(mock.take_calls().await.is_empty(), "参数无效不应调用平台");

        // 平台错误：透传错误码与消息
        mock.state.lock().await.fail_create = Some(crate::providers::ProviderError::Api {
            code: "Err".into(),
            message: "平台拒绝".into(),
        });
        let failed = client
            .call_tool(
                "create_record",
                json!({"domain_id": domain_id, "host": "bad", "rtype": "A", "value": "1.2.3.4"}),
            )
            .await;
        assert_eq!(failed["isError"], true);
        let text = tool_text(&failed);
        assert!(
            text.contains("provider_api") && text.contains("平台拒绝"),
            "{text}"
        );
        let _ = mock.take_calls().await;

        // update_record 成功回写
        let record1: i64 = sqlx::query_scalar(
            "SELECT id FROM records WHERE provider_record_id = 'rec-example.com-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let updated = client
            .call_tool(
                "update_record",
                json!({"record_id": record1, "value": "8.8.8.8", "remark": "改备注"}),
            )
            .await;
        assert_eq!(updated["isError"], false);
        assert_eq!(tool_json(&updated)["ok"], true);
        let local: (String, String) =
            sqlx::query_as("SELECT value, remark FROM records WHERE id = ?")
                .bind(record1)
                .fetch_one(&state.pool)
                .await
                .unwrap();
        assert_eq!(local, ("8.8.8.8".into(), "改备注".into()));
        assert!(mock.take_calls().await.iter().any(|c| c == "update_record"));

        // 空更新 → isError
        let empty = client
            .call_tool("update_record", json!({"record_id": record1}))
            .await;
        assert_eq!(empty["isError"], true);
        assert!(tool_text(&empty).contains("至少提供一个"));

        // set_record_status 停用回写
        let status_result = client
            .call_tool(
                "set_record_status",
                json!({"record_id": record1, "enabled": false}),
            )
            .await;
        assert_eq!(status_result["isError"], false);
        let status: String = sqlx::query_scalar("SELECT status FROM records WHERE id = ?")
            .bind(record1)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(status, "disabled");
        assert!(
            mock.state.lock().await.records["example.com"]
                .iter()
                .any(|r| r.provider_record_id == "rec-example.com-1" && !r.enabled)
        );

        // update_domain_remark 回写平台与本地
        let remark_result = client
            .call_tool(
                "update_domain_remark",
                json!({"domain_id": domain_id, "remark": "域名备注"}),
            )
            .await;
        let remark_json = tool_json(&remark_result);
        assert_eq!(remark_json["remark"], "域名备注");
        assert_eq!(
            mock.state
                .lock()
                .await
                .domain_remarks
                .get("example.com")
                .map(String::as_str),
            Some("域名备注")
        );
        let local_remark: String = sqlx::query_scalar("SELECT remark FROM domains WHERE id = ?")
            .bind(domain_id)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(local_remark, "域名备注");

        // 停用账户拒绝所有写操作
        sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = ?")
            .bind(acct)
            .execute(&state.pool)
            .await
            .unwrap();
        for (name, args) in [
            (
                "create_record",
                json!({"domain_id": domain_id, "host": "d", "rtype": "A", "value": "1.1.1.1"}),
            ),
            (
                "update_record",
                json!({"record_id": record1, "value": "9.9.9.9"}),
            ),
            (
                "set_record_status",
                json!({"record_id": record1, "enabled": true}),
            ),
            ("delete_record", json!({"record_id": record1})),
        ] {
            let r = client.call_tool(name, args).await;
            assert_eq!(r["isError"], true, "{name} 停用账户应拒绝: {r}");
            assert!(
                tool_text(&r).contains("所属账户已停用"),
                "{name}: {}",
                tool_text(&r)
            );
        }
        sqlx::query("UPDATE accounts SET status = 'enabled' WHERE id = ?")
            .bind(acct)
            .execute(&state.pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn delete_and_batch_records_tools() {
        let (state, mock) = crate::web::test_app_with_mock().await;
        let (_acct, domain_id) = setup_write_data(&state, &mock).await;
        let mut client = McpClient::new(&state).await;
        let _ = mock.take_calls().await;

        // delete_record 成功回写并移除本地记录
        let record2: i64 = sqlx::query_scalar(
            "SELECT id FROM records WHERE provider_record_id = 'rec-example.com-2'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        let deleted = client
            .call_tool("delete_record", json!({"record_id": record2}))
            .await;
        assert_eq!(deleted["isError"], false);
        assert_eq!(tool_json(&deleted)["ok"], true);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE id = ?")
            .bind(record2)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(
            !mock.state.lock().await.records["example.com"]
                .iter()
                .any(|r| r.provider_record_id == "rec-example.com-2")
        );

        // 平台删除失败：记录保留本地，返回 isError
        let record1: i64 = sqlx::query_scalar(
            "SELECT id FROM records WHERE provider_record_id = 'rec-example.com-1'",
        )
        .fetch_one(&state.pool)
        .await
        .unwrap();
        mock.state.lock().await.fail_delete =
            Some(crate::providers::ProviderError::Network("连接失败".into()));
        let failed = client
            .call_tool("delete_record", json!({"record_id": record1}))
            .await;
        assert_eq!(failed["isError"], true);
        let text = tool_text(&failed);
        assert!(
            text.contains("provider_network") && text.contains("连接失败"),
            "{text}"
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE id = ?")
            .bind(record1)
            .fetch_one(&state.pool)
            .await
            .unwrap();
        assert_eq!(count, 1, "平台失败不应删除本地记录");
        let _ = mock.take_calls().await;

        // batch_records query：精确查询且不修改数据
        let query = tool_json(
            &client
                .call_tool(
                    "batch_records",
                    json!({"op": "query", "domain_ids": [domain_id], "value": "1.2.3.4"}),
                )
                .await,
        );
        assert_eq!(query["summary"]["total"], 1);
        assert_eq!(query["results"][0]["status"], "ok");
        assert!(
            query["results"][0]["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["value"] == "1.2.3.4"),
            "{query}"
        );

        // batch_records create：首次创建，第二次默认 skip，on_conflict=update 则更新
        let args = json!({
            "op": "create",
            "domain_ids": [domain_id],
            "host": "batch",
            "rtype": "A",
            "value": "9.9.9.9"
        });
        let created = tool_json(&client.call_tool("batch_records", args.clone()).await);
        assert_eq!(created["results"][0]["status"], "created");
        let skipped = tool_json(&client.call_tool("batch_records", args.clone()).await);
        assert_eq!(skipped["results"][0]["status"], "skipped");
        let mut update_args = args;
        update_args["value"] = json!("9.9.9.8");
        update_args["on_conflict"] = json!("update");
        let updated = tool_json(&client.call_tool("batch_records", update_args).await);
        assert_eq!(updated["results"][0]["status"], "updated");

        // batch_records set：upsert 更新既有记录
        let set = tool_json(
            &client
                .call_tool(
                    "batch_records",
                    json!({
                        "op": "set",
                        "domain_ids": [domain_id],
                        "host": "batch",
                        "rtype": "A",
                        "value": "9.9.9.7"
                    }),
                )
                .await,
        );
        assert_eq!(set["results"][0]["status"], "updated");

        // batch_records replace：按 rtype + from_value 精确替换
        let replaced = tool_json(
            &client
                .call_tool(
                    "batch_records",
                    json!({
                        "op": "replace",
                        "domain_ids": [domain_id],
                        "rtype": "A",
                        "from_value": "9.9.9.7",
                        "to_value": "10.0.0.1"
                    }),
                )
                .await,
        );
        assert_eq!(replaced["results"][0]["status"], "updated");
        assert_eq!(replaced["results"][0]["matched"], 1);
        assert_eq!(replaced["results"][0]["replaced"], 1);
        let replaced_value: String = sqlx::query_scalar(
            "SELECT value FROM records WHERE domain_id = ? AND host = 'batch' AND rtype = 'A'",
        )
        .bind(domain_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        assert_eq!(replaced_value, "10.0.0.1");

        // batch_records delete：按 host + rtype 精确匹配删除（value 为确认输入）
        let batch_deleted = tool_json(
            &client
                .call_tool(
                    "batch_records",
                    json!({
                        "op": "delete",
                        "domain_ids": [domain_id],
                        "host": "batch",
                        "rtype": "A",
                        "value": "10.0.0.1"
                    }),
                )
                .await,
        );
        assert_eq!(batch_deleted["results"][0]["status"], "deleted");

        // 请求级校验失败 → isError
        let invalid = client
            .call_tool(
                "batch_records",
                json!({"op": "create", "domain_ids": [], "host": "x", "rtype": "A", "value": "1.1.1.1"}),
            )
            .await;
        assert_eq!(invalid["isError"], true);
        assert!(tool_text(&invalid).contains("invalid_request"));
    }

    async fn wait_sync_run(state: &SharedState, run_id: i64) -> String {
        for _ in 0..100 {
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM sync_runs WHERE id = ?")
                    .bind(run_id)
                    .fetch_optional(&state.pool)
                    .await
                    .unwrap();
            if let Some(status) = status
                && status != "running"
            {
                return status;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("同步任务等待超时");
    }

    #[tokio::test]
    async fn sync_tools_trigger_and_disabled_account_errors() {
        let (state, mocks) = test_app_with_multi_mock().await;
        {
            let mut guard = mocks["a"].state.lock().await;
            *guard = crate::providers::mock::MockState::default().with_zone("example.com");
        }
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;
        let acct_enabled = create_account(
            &app,
            &cookie,
            r#"{"name":"启用账户","provider_type":"cloudflare","credentials":{"api_token":"cf-token-aaaa","mock_id":"a"}}"#,
        )
        .await;
        let acct_disabled = create_account(
            &app,
            &cookie,
            r#"{"name":"停用账户","provider_type":"dnspod","credentials":{"secret_id":"id-bbbb","secret_key":"sk-bbbb","mock_id":"b"}}"#,
        )
        .await;
        sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = ?")
            .bind(acct_disabled)
            .execute(&state.pool)
            .await
            .unwrap();
        let mut client = McpClient::new(&state).await;

        // 同步工具注解
        let tools = client.list_tools().await;
        for (name, read_only, destructive, idempotent, open_world) in [
            ("trigger_sync", false, false, false, true),
            ("sync_account", false, false, false, true),
        ] {
            let tool = tools
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("tools/list 缺少工具 {name}"));
            let a = &tool["annotations"];
            assert_eq!(a["readOnlyHint"], read_only, "{name} readOnlyHint");
            assert_eq!(a["destructiveHint"], destructive, "{name} destructiveHint");
            assert_eq!(a["idempotentHint"], idempotent, "{name} idempotentHint");
            assert_eq!(a["openWorldHint"], open_world, "{name} openWorldHint");
        }

        // 单账户同步：返回 run_id 并成功完成
        let one = tool_json(
            &client
                .call_tool("sync_account", json!({"account_id": acct_enabled}))
                .await,
        );
        assert_eq!(one["account_id"], acct_enabled);
        let run_id = one["run_id"].as_i64().unwrap();
        assert_eq!(wait_sync_run(&state, run_id).await, "success");
        let run = tool_json(
            &client
                .call_tool("get_sync_run", json!({"run_id": run_id}))
                .await,
        );
        assert_eq!(run["status"], "success");

        // 停用账户 → isError（invalid_request）
        let disabled = client
            .call_tool("sync_account", json!({"account_id": acct_disabled}))
            .await;
        assert_eq!(disabled["isError"], true);
        let text = tool_text(&disabled);
        assert!(
            text.contains("invalid_request") && text.contains("停用"),
            "{text}"
        );

        // 不存在的账户 → not_found
        let missing = client
            .call_tool("sync_account", json!({"account_id": 999_999}))
            .await;
        assert_eq!(missing["isError"], true);
        assert!(tool_text(&missing).contains("not_found"));

        // 全量同步：仅包含启用账户，返回 started 列表
        let all = tool_json(&client.call_tool("trigger_sync", json!({})).await);
        let started = all["started"].as_array().unwrap();
        assert_eq!(started.len(), 1, "仅启用账户参与全量同步: {all}");
        assert_eq!(started[0]["account_id"], acct_enabled);
        assert_eq!(started[0]["account_name"], "启用账户");
        let all_run_id = started[0]["run_id"].as_i64().unwrap();
        assert_eq!(wait_sync_run(&state, all_run_id).await, "success");
    }

    #[tokio::test]
    async fn tools_list_excludes_privileged_capabilities_and_unknown_tool_is_invalid_params() {
        let (state, _mocks) = test_app_with_multi_mock().await;
        let mut client = McpClient::new(&state).await;
        let tools = client.list_tools().await;
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        let expected = [
            "list_accounts",
            "get_account",
            "list_domains",
            "get_domain",
            "list_records",
            "list_sync_runs",
            "get_sync_run",
            "get_sync_settings",
            "create_record",
            "update_record",
            "delete_record",
            "set_record_status",
            "update_domain_remark",
            "batch_records",
            "trigger_sync",
            "sync_account",
        ];
        assert_eq!(
            names.len(),
            expected.len(),
            "工具清单应精确为 16 个: {names:?}"
        );
        for name in expected {
            assert!(names.contains(&name), "tools/list 缺少 {name}: {names:?}");
        }
        for excluded in [
            "create_account",
            "update_account",
            "delete_account",
            "verify_account",
            "update_sync_settings",
            "list_tokens",
            "create_token",
            "delete_token",
        ] {
            assert!(!names.contains(&excluded), "不应暴露被排除工具 {excluded}");
        }
        for name in ["create_account", "update_sync_settings", "create_token"] {
            let rpc = client
                .request("tools/call", json!({"name": name, "arguments": {}}))
                .await;
            assert_eq!(
                rpc["error"]["code"], -32602,
                "调用未暴露工具 {name} 应返回 -32602: {rpc}"
            );
        }
    }
}
