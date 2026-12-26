# MCP 服务

UniDNS 内置 MCP（Model Context Protocol）服务端，挂载于根路径 `/mcp`，与 Web
控制台和 REST API 共用监听地址。传输形态为 Streamable HTTP，仅支持 2025-era
经典协议（`initialize` 握手，可协商 `2024-11-05`、`2025-03-26`、`2025-06-18`、
`2025-11-25`）。

- 端点：`http://<监听地址>/mcp`（本地默认 `http://127.0.0.1:18686/mcp`）
- 认证：请求头 `Authorization: Bearer <访问令牌>`
- 协议方法、工具清单与错误约定见 [REST API](05-api.md)

!!! note "没有 stdio 入口"

    UniDNS 只提供 HTTP 端点，没有 `stdio` 可执行入口。各客户端配置中的 `type`
    应为 `http`、`streamableHttp`、`remote` 等 HTTP 类型，不需要 `command`、
    `args`、`env` 字段；`stdio` 类型的客户端配置不适用于本服务。

## 创建访问令牌

访问令牌在控制台「访问令牌」页面创建，或调用 API 创建（明文仅在创建响应中返回
一次，请妥善保存）：

```bash
curl -b cookie.txt -X POST http://127.0.0.1:18686/api/v1/tokens \
  -H 'Content-Type: application/json' \
  -d '{"name": "MCP 客户端"}'
# 响应中的 "token" 即 Bearer 令牌（形如 unidns_<64位hex>，总长 71）
```

令牌列表中仅展示掩码（`unidns_****` + 末 4 位）；撤销后立即失效，后续请求返回
HTTP 401。

## 配置格式概览

不同 MCP 客户端的配置文件结构、`type` 值与令牌占位符语法各不相同，核心都是
Streamable HTTP 的 URL 与 `Authorization` 请求头：

| 格式 | 典型客户端 | 顶层键 | 远程写法 |
| --- | --- | --- | --- |
| 通用 `mcpServers` | Claude Code、Cursor、Trae 等 | `mcpServers` | `type: "http"` + `url` |
| Cline / Cherry 风格 | Cline、Cherry Studio、Roo Code | `mcpServers` | `type: "streamableHttp"` + `url`（Roo Code 用 `streamable-http`） |
| VS Code 风格 | VS Code Copilot | `servers` | `type: "http"` + `url`，配合 `inputs` |
| Windsurf 风格 | Windsurf | `mcpServers` | `serverUrl`（无 `type`） |
| Zed 风格 | Zed | `context_servers` | `url` + `headers` |
| OpenCode 风格 | OpenCode | `mcp` | `type: "remote"` + `url` |
| Gemini 风格 | Gemini CLI / Code Assist | `mcpServers` | `httpUrl` + `headers` |
| Codex TOML | OpenAI Codex CLI | `[mcp_servers.<name>]` | `url` + `bearer_token_env_var` |

## 各客户端配置示例

### 通用 `mcpServers`（`type: "http"`）

适用于 Claude Code（项目级 `.mcp.json`）、Cursor、Trae 等客户端。Claude Code 的
`.mcp.json` 支持环境变量展开，可写 `"Authorization": "Bearer ${UNIDNS_TOKEN}"`。

```json
{
  "mcpServers": {
    "unidns": {
      "type": "http",
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

### Cline / Cherry Studio 风格（`type: "streamableHttp"`）

适用于 Cline（`cline_mcp_settings.json`）、Cherry Studio、Roo Code 等客户端。
Roo Code 的 `type` 需写作带连字符的 `streamable-http`。

```json
{
  "mcpServers": {
    "unidns": {
      "type": "streamableHttp",
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

### VS Code 风格（`.vscode/mcp.json`，`servers` + `inputs`）

令牌通过 `${input:...}` 在启动时交互输入，避免明文写入配置文件；也可用
`${env:UNIDNS_TOKEN}` 引用环境变量。

```json
{
  "servers": {
    "unidns": {
      "type": "http",
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer ${input:unidns-token}"
      }
    }
  },
  "inputs": [
    {
      "type": "promptString",
      "id": "unidns-token",
      "description": "unidns 访问令牌（unidns_...）",
      "password": true
    }
  ]
}
```

### Windsurf 风格（`serverUrl`）

Windsurf 使用 `serverUrl` 字段识别 Streamable HTTP 服务器，不需要 `type`。

```json
{
  "mcpServers": {
    "unidns": {
      "serverUrl": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

### Zed 风格（`context_servers`）

配置写入 Zed 的 `settings.json`。

```json
{
  "context_servers": {
    "unidns": {
      "url": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

### OpenCode 风格（`mcp` + `type: "remote"`）

配置写入 `opencode.json`。注意 OpenCode 的环境变量语法是 `{env:VAR}`，不是
`${VAR}`。

```json
{
  "mcp": {
    "unidns": {
      "type": "remote",
      "url": "http://127.0.0.1:18686/mcp",
      "enabled": true,
      "headers": {
        "Authorization": "Bearer {env:UNIDNS_TOKEN}"
      }
    }
  }
}
```

### Gemini CLI / Code Assist 风格（`httpUrl`）

远程 MCP 服务器的 URL 字段为 `httpUrl`（与通用格式的 `url` 不同）。

```json
{
  "mcpServers": {
    "unidns": {
      "httpUrl": "http://127.0.0.1:18686/mcp",
      "headers": {
        "Authorization": "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
      }
    }
  }
}
```

### OpenAI Codex CLI（TOML）

配置写入 `~/.codex/config.toml`，推荐用环境变量提供令牌：

```toml
[mcp_servers.unidns]
url = "http://127.0.0.1:18686/mcp"
bearer_token_env_var = "UNIDNS_TOKEN"
```

也可直接指定请求头：

```toml
[mcp_servers.unidns]
url = "http://127.0.0.1:18686/mcp"
http_headers = { "Authorization" = "Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx" }
```

### 命令行注册（Claude Code）

不手写配置文件时，可用命令行注册：

```bash
claude mcp add --transport http unidns http://127.0.0.1:18686/mcp \
  --header "Authorization: Bearer unidns_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"
```

## 使用 MCP Inspector 调试

```bash
npx @modelcontextprotocol/inspector
# Transport 选择 Streamable HTTP
# URL 填 http://127.0.0.1:18686/mcp
# 在请求头中添加 Authorization: Bearer unidns_...
```

也可用 curl 手工验证握手与工具调用（详见 [REST API](05-api.md) 的 MCP 章节）：

```bash
TOKEN='unidns_...'
# 初始化并记录响应头中的 Mcp-Session-Id
curl -i -X POST http://127.0.0.1:18686/mcp \
  -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"curl","version":"1.0"}}}'

# 后续请求携带会话头与协议版本头
SID='<initialize 响应头中的 Mcp-Session-Id>'
curl -s -X POST http://127.0.0.1:18686/mcp \
  -H "Authorization: Bearer $TOKEN" \
  -H "Mcp-Session-Id: $SID" \
  -H 'MCP-Protocol-Version: 2025-11-25' \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
```

## 排查

- **HTTP 401**：令牌缺失、格式错误、未知或已撤销。响应头带
  `WWW-Authenticate: Bearer realm="unidns"`，确认使用的是创建时返回的完整令牌
  （`unidns_` 前缀，共 71 字符）。
- **HTTP 404**：会话不存在或已过期（会话保存在内存中，服务重启后失效），在客户端
  重新连接/初始化即可。
- **客户端不支持或连不上**：确认客户端支持 Streamable HTTP，且配置中的传输类型
  与 URL 字段名符合该客户端要求（见上方格式概览）。
- **工具调用业务失败**：返回 `isError: true` 与错误 JSON（如 `invalid_request`、
  `not_found`、`provider_auth`、`provider_network`、`provider_api`、`internal`），
  具体工具参数与错误约定见 [REST API](05-api.md)。

各客户端字段名可能随版本略有变化，以客户端官方文档为准；核心始终是
`http://<监听地址>/mcp` 加 `Authorization: Bearer unidns_...` 请求头。
