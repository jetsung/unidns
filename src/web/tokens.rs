//! 访问令牌管理 API：`GET/POST /api/v1/tokens`、`DELETE /api/v1/tokens/{id}`。

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    error::{ApiResult, AppError},
    tokens::{self, ApiTokenRow, TOKEN_NAME_MAX_CHARS},
};

use super::{ApiJson, SharedState};

#[derive(Deserialize)]
pub struct CreateTokenRequest {
    pub name: String,
}

#[derive(Deserialize)]
pub struct TokenQuery {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

fn token_json(row: &ApiTokenRow) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "token_mask": row.token_mask,
        "created_at": row.created_at,
        "last_used_at": row.last_used_at,
    })
}

/// GET /api/v1/tokens —— 令牌列表（仅掩码，不含明文与哈希，分页）。
pub async fn list(
    State(state): State<SharedState>,
    Query(q): Query<TokenQuery>,
) -> ApiResult<Json<Value>> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.page_size.unwrap_or(10).clamp(1, 200);
    let (total, rows) = tokens::list_tokens(&state.pool, page, page_size).await?;
    Ok(Json(json!({
        "total": total,
        "page": page,
        "page_size": page_size,
        "items": rows.iter().map(token_json).collect::<Vec<_>>(),
    })))
}

/// POST /api/v1/tokens —— 创建访问令牌，明文仅此响应返回一次。
pub async fn create(
    State(state): State<SharedState>,
    ApiJson(req): ApiJson<CreateTokenRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("令牌名称不能为空".into()));
    }
    if name.chars().count() > TOKEN_NAME_MAX_CHARS {
        return Err(AppError::BadRequest(format!(
            "令牌名称不能超过 {TOKEN_NAME_MAX_CHARS} 个字符"
        )));
    }
    let (row, token) = tokens::create_token(&state.pool, name).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": row.id,
            "name": row.name,
            "token": token,
            "token_mask": row.token_mask,
            "created_at": row.created_at,
        })),
    ))
}

/// DELETE /api/v1/tokens/{id} —— 撤销（物理删除）访问令牌。
pub async fn delete(
    State(state): State<SharedState>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    if !tokens::revoke_token(&state.pool, id).await? {
        return Err(AppError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::{login_for_test, router, test_state};
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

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
    async fn token_api_requires_session() {
        let state = test_state().await;
        let app = router(state);

        for (method, uri, body) in [
            ("GET", "/api/v1/tokens", None),
            ("POST", "/api/v1/tokens", Some(r#"{"name":"x"}"#)),
            ("DELETE", "/api/v1/tokens/1", None),
        ] {
            let res = req(&app, method, uri, body, None).await;
            assert_eq!(res.status(), 401, "{method} {uri} 未登录应返回 401");
        }
    }

    #[tokio::test]
    async fn token_crud_and_masking() {
        let state = test_state().await;
        let app = router(state.clone());
        let cookie = login_for_test(&app).await;

        // 空名称 / 超长名称 → 400
        for bad in [r#"{"name":"   "}"#, r#"{"name":""}"#] {
            let res = req(&app, "POST", "/api/v1/tokens", Some(bad), Some(&cookie)).await;
            assert_eq!(res.status(), 400);
            assert_eq!(body_json(res).await["error"]["code"], "invalid_request");
        }
        let too_long = format!(r#"{{"name":"{}"}}"#, "a".repeat(101));
        let res = req(
            &app,
            "POST",
            "/api/v1/tokens",
            Some(&too_long),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 400);

        // 创建成功：201，仅此响应返回明文
        let res = req(
            &app,
            "POST",
            "/api/v1/tokens",
            Some(r#"{"name":"  MCP 客户端  "}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201);
        let created = body_json(res).await;
        let id = created["id"].as_i64().unwrap();
        let token = created["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("unidns_"));
        assert_eq!(token.len(), 71);
        assert_eq!(created["name"], "MCP 客户端");
        assert_eq!(
            created["token_mask"].as_str().unwrap(),
            format!("unidns_****{}", &token[token.len() - 4..])
        );
        assert!(!created["created_at"].as_str().unwrap().is_empty());
        assert!(created.get("last_used_at").is_none());

        // 列表：不含明文与哈希，仅掩码
        let res = req(&app, "GET", "/api/v1/tokens", None, Some(&cookie)).await;
        assert_eq!(res.status(), 200);
        let body = body_json(res).await;
        assert_eq!(body["total"], 1);
        assert_eq!(body["page"], 1);
        assert_eq!(body["page_size"], 10);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], id);
        assert_eq!(items[0]["name"], "MCP 客户端");
        assert_eq!(items[0]["token_mask"], created["token_mask"]);
        assert!(items[0]["last_used_at"].is_null());
        let raw = body.to_string();
        assert!(!raw.contains(&token), "列表响应泄漏令牌明文: {raw}");
        assert!(
            !raw.contains(&tokens::hash_token(&token)),
            "列表响应泄漏令牌哈希: {raw}"
        );

        // 数据库不保存明文
        let dump = sqlx::query_as::<_, (i64, String, String, String, String, Option<String>)>(
            "SELECT id, name, token_hash, token_mask, created_at, last_used_at FROM api_tokens",
        )
        .fetch_all(&state.pool)
        .await
        .unwrap();
        assert_eq!(dump.len(), 1);
        assert!(
            !format!("{dump:?}").contains(&token),
            "数据库保存了令牌明文"
        );

        // 再创建一个用于分页校验
        let res = req(
            &app,
            "POST",
            "/api/v1/tokens",
            Some(r#"{"name":"第二个令牌"}"#),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 201);
        let res = req(
            &app,
            "GET",
            "/api/v1/tokens?page=1&page_size=1",
            None,
            Some(&cookie),
        )
        .await;
        let body = body_json(res).await;
        assert_eq!(body["total"], 2);
        assert_eq!(body["page"], 1);
        assert_eq!(body["page_size"], 1);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["name"], "第二个令牌"); // id DESC

        // 撤销：204；再次撤销或不存在 → 404；撤销后认证失败
        let res = req(
            &app,
            "DELETE",
            &format!("/api/v1/tokens/{id}"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 204);
        let res = req(
            &app,
            "DELETE",
            &format!("/api/v1/tokens/{id}"),
            None,
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status(), 404);
        assert_eq!(
            tokens::authenticate_token(&state.pool, &token)
                .await
                .unwrap(),
            None
        );

        // 列表仅剩一个
        let res = req(&app, "GET", "/api/v1/tokens", None, Some(&cookie)).await;
        assert_eq!(body_json(res).await["total"], 1);
    }
}
