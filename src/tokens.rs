//! MCP 访问令牌领域逻辑：令牌生成、哈希、掩码、数据库持久化与认证校验。

use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::models::now_utc;

/// 令牌前缀：便于识别与密钥扫描工具匹配。
pub const TOKEN_PREFIX: &str = "unidns_";

/// 令牌随机部分字节数（32 字节 → 64 位 hex）。
const TOKEN_RANDOM_BYTES: usize = 32;

/// 令牌名称最大字符数。
pub const TOKEN_NAME_MAX_CHARS: usize = 100;

/// 访问令牌记录（不含明文，仅哈希与掩码）。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ApiTokenRow {
    pub id: i64,
    pub name: String,
    pub token_hash: String,
    pub token_mask: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// 生成新令牌明文：`unidns_` + 32 字节 CSPRNG 的 hex 编码（总长 71）。
pub fn generate_token() -> String {
    use rand::Rng;
    let mut bytes = [0u8; TOKEN_RANDOM_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    format!("{TOKEN_PREFIX}{}", hex::encode(bytes))
}

/// 计算令牌的 SHA-256 哈希（小写 hex），用于数据库存储与认证查询。
pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// 生成展示用掩码：保留前缀与末 4 位（形如 `unidns_****abcd`）。
pub fn mask_token(token: &str) -> String {
    let body = token.strip_prefix(TOKEN_PREFIX).unwrap_or(token);
    let tail: String = body
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{TOKEN_PREFIX}****{tail}")
}

/// 创建访问令牌：生成明文、哈希与掩码并入库，返回记录与仅此一次返回的明文。
pub async fn create_token(pool: &SqlitePool, name: &str) -> sqlx::Result<(ApiTokenRow, String)> {
    let token = generate_token();
    let token_hash = hash_token(&token);
    let token_mask = mask_token(&token);
    let created_at = now_utc();
    let result = sqlx::query(
        "INSERT INTO api_tokens (name, token_hash, token_mask, created_at) VALUES (?, ?, ?, ?)",
    )
    .bind(name)
    .bind(&token_hash)
    .bind(&token_mask)
    .bind(&created_at)
    .execute(pool)
    .await?;
    let row = ApiTokenRow {
        id: result.last_insert_rowid(),
        name: name.to_string(),
        token_hash,
        token_mask,
        created_at,
        last_used_at: None,
    };
    Ok((row, token))
}

/// 分页列出访问令牌（按 id 倒序），返回 (总数, 当前页记录)。
pub async fn list_tokens(
    pool: &SqlitePool,
    page: i64,
    page_size: i64,
) -> sqlx::Result<(i64, Vec<ApiTokenRow>)> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 200);
    let offset = (page - 1) * page_size;
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM api_tokens")
        .fetch_one(pool)
        .await?;
    let rows = sqlx::query_as::<_, ApiTokenRow>(
        "SELECT id, name, token_hash, token_mask, created_at, last_used_at \
         FROM api_tokens ORDER BY id DESC LIMIT ? OFFSET ?",
    )
    .bind(page_size)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    Ok((total, rows))
}

/// 撤销（物理删除）访问令牌，返回是否确有记录被删除。
pub async fn revoke_token(pool: &SqlitePool, id: i64) -> sqlx::Result<bool> {
    let result = sqlx::query("DELETE FROM api_tokens WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// 校验 Bearer 令牌：哈希精确匹配则更新 `last_used_at` 并返回令牌 id。
pub async fn authenticate_token(pool: &SqlitePool, token: &str) -> sqlx::Result<Option<i64>> {
    let token_hash = hash_token(token);
    let row: Option<(i64,)> = sqlx::query_as("SELECT id FROM api_tokens WHERE token_hash = ?")
        .bind(&token_hash)
        .fetch_optional(pool)
        .await?;
    let Some((id,)) = row else {
        return Ok(None);
    };
    sqlx::query("UPDATE api_tokens SET last_used_at = ? WHERE id = ?")
        .bind(now_utc())
        .bind(id)
        .execute(pool)
        .await?;
    Ok(Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_format_length_and_mask() {
        let token = generate_token();
        assert!(token.starts_with(TOKEN_PREFIX), "缺少前缀: {token}");
        assert_eq!(token.len(), 71, "总长度应为 71");
        let body = token.strip_prefix(TOKEN_PREFIX).unwrap();
        assert_eq!(body.len(), 64);
        assert!(
            body.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "随机部分应为小写 hex: {body}"
        );

        // 掩码保留前缀与末 4 位，不包含其余明文
        let mask = mask_token(&token);
        let tail = &token[token.len() - 4..];
        assert_eq!(mask, format!("{TOKEN_PREFIX}****{tail}"));
        assert!(!mask.contains(body));

        // 两次生成应不同（高熵随机）
        assert_ne!(generate_token(), generate_token());
    }

    #[test]
    fn token_hash_is_deterministic_and_distinct() {
        let a = "unidns_0000000000000000000000000000000000000000000000000000000000000000";
        let b = "unidns_1111111111111111111111111111111111111111111111111111111111111111";
        assert_eq!(hash_token(a), hash_token(a));
        assert_ne!(hash_token(a), hash_token(b));
        assert_eq!(hash_token(a).len(), 64);
        assert!(
            hash_token(a)
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    #[tokio::test]
    async fn token_lifecycle_and_no_plaintext_storage() {
        let pool = crate::db::init_pool("sqlite::memory:").await.unwrap();

        let (row, token) = create_token(&pool, "测试令牌").await.unwrap();
        assert_eq!(row.name, "测试令牌");
        assert_eq!(row.token_hash, hash_token(&token));
        assert_eq!(row.token_mask, mask_token(&token));
        assert!(row.last_used_at.is_none());

        // 数据库中不保存明文
        let (name, hash, mask, created, last_used): (String, String, String, String, Option<String>) =
            sqlx::query_as(
                "SELECT name, token_hash, token_mask, created_at, last_used_at FROM api_tokens WHERE id = ?",
            )
            .bind(row.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(name, "测试令牌");
        assert_eq!(hash, hash_token(&token));
        assert_eq!(mask, mask_token(&token));
        assert!(!created.is_empty());
        assert!(last_used.is_none());
        assert!(!hash.contains(&token));
        assert!(!mask.contains(&token));

        // 认证成功并更新 last_used_at
        let id = authenticate_token(&pool, &token).await.unwrap();
        assert_eq!(id, Some(row.id));
        let last_used: Option<String> =
            sqlx::query_scalar("SELECT last_used_at FROM api_tokens WHERE id = ?")
                .bind(row.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(last_used.is_some(), "认证成功后应更新 last_used_at");

        // 错误令牌认证失败
        assert_eq!(
            authenticate_token(&pool, "unidns_wrong").await.unwrap(),
            None
        );

        // 分页列表按 id 倒序
        let (_, token2) = create_token(&pool, "第二个").await.unwrap();
        let (total, rows) = list_tokens(&pool, 1, 10).await.unwrap();
        assert_eq!(total, 2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "第二个");
        assert_eq!(rows[1].id, row.id);
        let (_, page2) = list_tokens(&pool, 2, 1).await.unwrap();
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].id, row.id);

        // 撤销后校验失败，且重复撤销返回 false
        assert!(revoke_token(&pool, row.id).await.unwrap());
        assert!(!revoke_token(&pool, row.id).await.unwrap());
        assert_eq!(authenticate_token(&pool, &token).await.unwrap(), None);
        // 其他令牌不受影响
        assert!(authenticate_token(&pool, &token2).await.unwrap().is_some());
    }
}
