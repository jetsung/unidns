//! 内置 MCP 服务：基于 rmcp 的 Streamable HTTP 端点与工具实现。

pub mod tools;

use std::{borrow::Cow, sync::Arc};

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    handler::server::router::tool::ToolRouter,
    model::{
        DiscoverResult, ErrorCode, Implementation, ProtocolVersion, ServerCapabilities,
        ServerConfig,
    },
    service::RequestContext,
    tool_handler,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};

use crate::web::SharedState;

/// 内置 MCP 服务端：每个 MCP 会话由工厂创建一个实例，共享同一个 `AppState`。
#[derive(Clone)]
pub struct UnidnsMcp {
    pub(crate) state: SharedState,
    tool_router: ToolRouter<Self>,
}

impl UnidnsMcp {
    pub fn new(state: SharedState) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for UnidnsMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("unidns", env!("CARGO_PKG_VERSION")))
    }

    /// 仅支持 2025-era 经典协议（2024-11-05 至 2025-11-25，均带 `initialize` 握手）。
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(ProtocolVersion::known_up_to(&ProtocolVersion::V_2025_11_25))
    }

    /// 不提供 2026-07-28 无会话协议的 `server/discover` 方法。
    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        Err(ErrorData::new(
            ErrorCode::METHOD_NOT_FOUND,
            "Method not found: server/discover",
            None,
        ))
    }
}

/// 构建 Streamable HTTP MCP 服务（挂载于 `/mcp`）。
pub fn streamable_http_service(
    state: SharedState,
) -> StreamableHttpService<UnidnsMcp, LocalSessionManager> {
    let config = StreamableHttpServerConfig::default()
        // unidns 默认监听 0.0.0.0 且常部署在反向代理后，Host 校验交由部署层控制；
        // 访问控制依赖 Bearer 令牌认证。
        .disable_allowed_hosts();
    StreamableHttpService::new(
        move || Ok(UnidnsMcp::new(state.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    async fn test_app() -> axum::Router {
        // 仅测试协议层，使用独立 Router 避免依赖 /mcp 的 Bearer 认证挂载
        let state = crate::web::test_state().await;
        axum::Router::new().route_service("/mcp", streamable_http_service(state))
    }

    async fn post_mcp(
        app: &axum::Router,
        body: Value,
        extra_headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1:18686")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder
            .body(Body::from(body.to_string()))
            .expect("构造请求失败");
        let res = app.clone().oneshot(req).await.expect("请求失败");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res
            .into_body()
            .collect()
            .await
            .expect("读取响应失败")
            .to_bytes();
        let text = String::from_utf8_lossy(&bytes).to_string();
        (status, headers, text)
    }

    /// 解析 SSE 响应中的 JSON 事件（过滤 priming 等非 JSON-RPC 事件）。
    fn sse_json_events(body: &str) -> Vec<Value> {
        body.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
            .filter(|data| !data.is_empty())
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .filter(|v| v.get("jsonrpc").is_some())
            .collect()
    }

    fn initialize_body(version: &str) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": "test-client", "version": "1.0.0"}
            }
        })
    }

    #[tokio::test]
    async fn initialize_negotiates_2025_era_version_and_returns_session_id() {
        let app = test_app().await;
        let (status, headers, body) = post_mcp(&app, initialize_body("2025-11-25"), &[]).await;
        assert_eq!(status, StatusCode::OK, "initialize 应返回 200: {body}");
        assert!(
            headers.get("mcp-session-id").is_some(),
            "initialize 响应应带 Mcp-Session-Id: {headers:?}"
        );
        let events = sse_json_events(&body);
        let result = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(1)))
            .and_then(|v| v.get("result"))
            .unwrap_or_else(|| panic!("未找到 initialize 响应: {body}"));
        assert_eq!(result["protocolVersion"], "2025-11-25");
        assert_eq!(result["serverInfo"]["name"], "unidns");
        assert!(result["capabilities"].get("tools").is_some());
    }

    #[tokio::test]
    async fn initialize_downgrades_2026_version_to_2025_11_25() {
        let app = test_app().await;
        let (status, headers, body) = post_mcp(&app, initialize_body("2026-07-28"), &[]).await;
        assert_eq!(status, StatusCode::OK, "initialize 应返回 200: {body}");
        assert!(headers.get("mcp-session-id").is_some());
        let events = sse_json_events(&body);
        let result = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(1)))
            .and_then(|v| v.get("result"))
            .unwrap_or_else(|| panic!("未找到 initialize 响应: {body}"));
        assert_eq!(
            result["protocolVersion"], "2025-11-25",
            "2026-07-28 应降级为服务器最新支持的 2025-11-25"
        );
    }

    #[tokio::test]
    async fn server_discover_is_not_supported() {
        let app = test_app().await;
        let body = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "server/discover",
            "params": {
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2025-11-25",
                    "io.modelcontextprotocol/clientCapabilities": {}
                }
            }
        });
        let (status, _headers, text) = post_mcp(
            &app,
            body,
            &[
                ("MCP-Protocol-Version", "2025-11-25"),
                ("Mcp-Method", "server/discover"),
            ],
        )
        .await;
        let json: Value = serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!("discover 响应应为 JSON（{e}）: status={status}, body={text}")
        });
        assert_eq!(
            json["error"]["code"], -32601,
            "server/discover 应返回 -32601: {json}"
        );
    }

    async fn init_session(app: &axum::Router) -> String {
        let (status, headers, body) = post_mcp(app, initialize_body("2025-11-25"), &[]).await;
        assert_eq!(status, StatusCode::OK, "initialize 失败: {body}");
        headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .expect("initialize 应返回 Mcp-Session-Id")
            .to_string()
    }

    #[tokio::test]
    async fn session_methods_and_error_semantics() {
        let app = test_app().await;
        let sid = init_session(&app).await;
        let session_headers = [
            ("mcp-session-id", sid.as_str()),
            ("MCP-Protocol-Version", "2025-11-25"),
        ];

        // notifications/initialized：通知无响应，返回 202
        let (status, _, body) = post_mcp(
            &app,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            &session_headers,
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "通知应返回 202: {body}");

        // ping：返回空结果
        let (status, _, body) = post_mcp(
            &app,
            json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
            &session_headers,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let events = sse_json_events(&body);
        let ping = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(2)))
            .unwrap_or_else(|| panic!("未找到 ping 响应: {body}"));
        assert_eq!(ping["result"], json!({}));

        // tools/list：返回工具数组（工具在后续任务注册）
        let (status, _, body) = post_mcp(
            &app,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
            &session_headers,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let events = sse_json_events(&body);
        let list = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(3)))
            .unwrap_or_else(|| panic!("未找到 tools/list 响应: {body}"));
        assert!(list["result"]["tools"].is_array(), "tools 应为数组: {list}");

        // tools/call 未知工具 → -32602
        let (status, _, body) = post_mcp(
            &app,
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "no_such_tool", "arguments": {}}
            }),
            &session_headers,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let events = sse_json_events(&body);
        let err = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(4)))
            .unwrap_or_else(|| panic!("未找到 tools/call 响应: {body}"));
        assert_eq!(err["error"]["code"], -32602, "未知工具应返回 -32602: {err}");

        // 未知方法 → -32601
        let (status, _, body) = post_mcp(
            &app,
            json!({"jsonrpc": "2.0", "id": 5, "method": "no/such/method"}),
            &session_headers,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let events = sse_json_events(&body);
        let err = events
            .iter()
            .find(|v| v.get("id") == Some(&json!(5)))
            .unwrap_or_else(|| panic!("未找到未知方法响应: {body}"));
        assert_eq!(err["error"]["code"], -32601, "未知方法应返回 -32601: {err}");

        // DELETE /mcp 结束会话 → 202；之后同一会话请求返回 404
        let req = axum::http::Request::builder()
            .method("DELETE")
            .uri("/mcp")
            .header("host", "127.0.0.1:18686")
            .header("mcp-session-id", sid.as_str())
            .header("MCP-Protocol-Version", "2025-11-25")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::ACCEPTED, "DELETE /mcp 应返回 202");

        let (status, _, _) = post_mcp(
            &app,
            json!({"jsonrpc": "2.0", "id": 6, "method": "ping"}),
            &session_headers,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "已结束的会话应返回 404 Session not found"
        );
    }
}
