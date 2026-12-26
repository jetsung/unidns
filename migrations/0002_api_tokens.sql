-- 访问令牌表：用于 MCP 等外部客户端的 Bearer 认证（仅保存哈希与掩码，不保存明文）

CREATE TABLE IF NOT EXISTS api_tokens (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    token_mask TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT
);
