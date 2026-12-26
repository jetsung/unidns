# REST API

!!! info "机器可读契约"

    本页以人工阅读为主；完整的机器可读 OpenAPI 3.0 契约见 [`openapi.yaml`](./openapi.yaml)，
    可直接导入 Swagger UI / Postman 等工具链消费。接口行为以源码为准，OpenAPI 供参考。

所有接口挂在 `/api/v1` 前缀下，除登录与初始化引导外均需会话 Cookie 鉴权
（未登录返回 401）。响应错误体统一为：

```json
{"error": {"code": "not_found", "message": "资源不存在"}}
```

错误码与 HTTP 状态码映射：`invalid_request` 400、`unauthorized` 401、
`not_found` 404、`provider_auth` 400（凭据无效）、`provider_not_found` 404
（平台侧资源不存在）、`provider_unsupported` 409、`provider_rate_limited` 429、
`provider_network` / `provider_api` 502、`internal` 500。平台错误（
`provider_*`）会透传平台原始消息，限流时附带建议重试秒数。

## 认证（/auth）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/auth/status` | 初始化状态：是否已设置管理员口令 |
| POST | `/auth/setup` | 首次设置管理员口令（仅口令未设置时可用） |
| POST | `/auth/login` | 登录，设置会话 Cookie |
| GET | `/auth/me` | 当前登录信息 |
| POST | `/auth/logout` | 退出登录 |
| POST | `/auth/password` | 修改口令（需验证旧口令） |

```bash
# 登录并保持会话
curl -c cookie.txt -X POST http://127.0.0.1:18686/api/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"password": "your-password"}'
```

## 账户（/accounts）

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/accounts` | 账户列表（含最近同步结果） |
| POST | `/accounts` | 新建账户，需校验凭据后入库（加密存储） |
| GET | `/accounts/{id}` | 账户详情 |
| PATCH | `/accounts/{id}` | 更新名称/状态/凭据（换凭据后原验证结果作废） |
| DELETE | `/accounts/{id}` | 删除账户（级联删除其域名与记录） |
| POST | `/accounts/{id}/verify` | 调平台 API 验证凭据连通性 |
| POST | `/accounts/{id}/sync` | 单账户同步 |

```bash
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/v1/accounts \
  -H 'Content-Type: application/json' \
  -d '{"name": "主账户", "provider_type": "aliyun",
       "credentials": {"access_key_id": "LTAI...", "access_key_secret": "..."}}'
```

`provider_type` 取值：`aliyun` / `dnspod` / `dnspod_intl` / `edgeone` /
`edgeone_intl` / `cloudflare` / `volcengine`。状态仅 `enabled` / `disabled`。

## 域名与记录

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/domains?page=&page_size=&search=&account_id=` | 分页域名列表（含账户名与平台名） |
| GET | `/domains/{id}` | 域名详情 |
| PATCH | `/domains/{id}` | 更新域名备注（`remark`；阿里云、DNSPod、火山引擎回写平台，其余平台仅本地保存） |
| GET | `/domains/{id}/records?...` | 记录列表（支持搜索/筛选，分页同上） |
| POST | `/domains/{id}/records` | 新建记录（回写上游平台，TTL/线路受平台约束） |
| PATCH | `/records/{id}` | 更新记录（host/rtype/value/ttl/line/remark/proxied/weight/priority） |
| POST | `/records/{id}/status` | 启用/停用（回写平台） |
| DELETE | `/records/{id}` | 删除记录（回写平台） |

## 同步（/sync）

| 方法 | 路径 | 说明 |
|---|---|---|
| POST | `/sync` | 触发全量同步（所有启用账户，异步启动） |
| POST | `/accounts/{id}/sync` | 触发单账户同步 |
| GET | `/sync/runs?page=` | 运行历史（分页，倒序） |
| GET | `/sync/runs/{id}` | 单次运行详情（状态/统计/错误） |
| GET | `/sync/settings` | 同步设置（间隔/开关） |
| PUT | `/sync/settings` | 更新同步设置 |

!!! note "幂等与互斥"

    同一账户同步进行中时重复触发会被拦截；全量同步期间部分账户失败不影响
    其余，结果按账户聚合在运行记录的统计里。

## 访问令牌（/tokens）

用于外部客户端（如 MCP）的 Bearer 认证。令牌明文仅在创建时返回一次，列表仅展示掩码。

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/tokens` | 令牌列表（仅掩码，按 id 倒序分页） |
| POST | `/tokens` | 创建令牌，201 返回一次性明文 `token` |
| DELETE | `/tokens/{id}` | 撤销令牌（物理删除，立即失效） |

```bash
# 创建访问令牌（仅此响应返回明文）
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/v1/tokens \
  -H 'Content-Type: application/json' \
  -d '{"name": "MCP 客户端"}'
```

令牌格式为 `unidns_` + 64 位 hex；名称去除首尾空白后非空且不超过 100 字符（否则 400）。

## MCP 服务（/mcp）

内置 MCP（Model Context Protocol）服务端，挂载于根路径 `/mcp`（不在 `/api/v1`
前缀下），与 Web/API 共用监听地址。传输形态为 Streamable HTTP（POST JSON-RPC /
GET SSE / DELETE 结束会话），不做 stdio。

### 认证

- 使用访问令牌（见上节 `/tokens`）：请求头 `Authorization: Bearer <token>`。
- 缺失、格式错误、未知或已撤销令牌返回 HTTP 401，响应头
  `WWW-Authenticate: Bearer realm="unidns"`，响应体为统一错误 JSON
  `{"error":{"code":"unauthorized","message":"未认证或访问令牌无效"}}`；
  认证失败不进入 MCP 服务。
- 认证成功更新令牌的 `last_used_at`。

### 客户端配置

各 MCP 客户端配置格式（`mcpServers`、`servers`、`context_servers`、`mcp`、Codex
TOML 等）与令牌占位符示例见 [MCP 服务](07-mcp.md)。

### 协议版本与会话

- 仅支持 2025-era 经典协议（`initialize` 握手），可协商版本范围：
  `2024-11-05`、`2025-03-26`、`2025-06-18`、`2025-11-25`；客户端请求
  `2026-07-28` 等更高版本时降级为 `2025-11-25`。
- 不支持 2026-07-28 无会话协议（`server/discover` 返回 JSON-RPC `-32601`）。
- `initialize` 成功响应头带 `Mcp-Session-Id`，后续请求需携带该头与
  `MCP-Protocol-Version`；`DELETE /mcp` 结束会话。会话存内存，服务重启后
  客户端需重新 `initialize`（未知会话返回 404）。

### 基础方法

| 方法 | 说明 |
|---|---|
| `initialize` | 握手并协商协议版本，返回 `serverInfo`（`unidns`）与 tools 能力 |
| `notifications/initialized` | 初始化完成通知（202 Accepted） |
| `ping` | 连通性探测，返回空结果 |
| `tools/list` | 列出可用工具（schema 与注解） |
| `tools/call` | 调用工具；成功返回 text JSON 内容块，业务失败返回 `isError: true` |

未知 JSON-RPC 方法返回 `-32601`；未知工具返回 `-32602`。

### 工具清单

工具调用成功返回 text 内容块（JSON 字符串）；业务失败（参数校验、账户停用、
平台错误、资源不存在等）返回 `isError: true`，内容为
`{"error":{"code":"...","message":"..."}}`（如 `invalid_request`、`not_found`、
`provider_auth`、`provider_network`、`provider_api`、`internal`）。

**查询（只读，`readOnlyHint=true`、`openWorldHint=false`）**

| 工具 | 参数 | 说明 |
|---|---|---|
| `list_accounts` | `page?`、`page_size?` | 账户列表（凭据脱敏） |
| `get_account` | `account_id` | 账户详情（凭据仅掩码） |
| `list_domains` | `keyword?`、`provider?`、`page?`、`page_size?` | 域名列表（含所属账户与记录数） |
| `get_domain` | `domain_id` | 域名详情 |
| `list_records` | `domain_id`、`rtype?`、`keyword?`、`status?`、`page?`、`page_size?` | 解析记录列表 |
| `list_sync_runs` | `account_id?`、`limit?` | 同步历史 |
| `get_sync_run` | `run_id` | 单次同步任务状态与统计 |
| `get_sync_settings` | 无 | 定时同步设置 |

**记录与域名写操作（回写平台）**

| 工具 | 参数 | 说明 |
|---|---|---|
| `create_record` | `domain_id`、`host`、`rtype`、`value`、`ttl?`、`line?`、`proxied?`、`remark?`、`weight?`、`priority?` | 创建记录（`destructiveHint=false`） |
| `update_record` | `record_id` + 可选修改字段（同 `create_record`） | 修改记录（至少提供一个字段，`destructiveHint=false`） |
| `delete_record` | `record_id` | 删除记录（`destructiveHint=true`；平台侧已不存在按幂等成功） |
| `set_record_status` | `record_id`、`enabled` | 启用/停用记录（幂等） |
| `update_domain_remark` | `domain_id`、`remark` | 更新域名备注（空字符串清除，幂等） |
| `batch_records` | `op`、`domain_ids`、`host?`、`rtype?`、`value?`、`from_value?`、`to_value?`、`ttl?`、`on_conflict?` | 跨域名批量操作，`op` 为 `create`/`delete`/`set`/`replace`/`query`（`destructiveHint=true`） |

**同步触发**

| 工具 | 参数 | 说明 |
|---|---|---|
| `trigger_sync` | 无 | 异步触发所有已启用账户的全量同步，返回 `started`（含 `account_id`、`account_name`、`run_id`） |
| `sync_account` | `account_id` | 异步触发单个已启用账户的同步，返回 `run_id`；停用账户返回 `isError` |

写操作与同步工具均为 `readOnlyHint=false`、`openWorldHint=true`。
被排除的能力不会出现在 `tools/list` 中，直接调用返回 `-32602`：账户创建/修改/
删除/验证、同步设置修改、访问令牌管理等。
