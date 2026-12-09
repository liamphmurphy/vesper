//! Extension token minting and lookup, ported from
//! `server/internal/browserext/tokens.go`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore as _;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use super::policy::BrowserExtError;

/// Prefix marking browser extension tokens.
pub const TOKEN_PREFIX: &str = "vbx_";

fn hash_token(t: &str) -> Vec<u8> {
    Sha256::digest(t.as_bytes()).to_vec()
}

/// Errors returned by token operations.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    #[error(transparent)]
    Policy(#[from] BrowserExtError),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// Mints the person's extension token, replacing the last one. The plaintext is
/// returned once; only its SHA-256 hash is stored.
pub async fn mint_token(pool: &PgPool, user_id: Uuid) -> Result<String, TokenError> {
    let mut buf = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(buf));
    sqlx::query(
        r#"
        INSERT INTO browser_extension_tokens (user_id, token_hash) VALUES ($1, $2)
        ON CONFLICT (user_id) DO UPDATE SET token_hash = EXCLUDED.token_hash, created_at = now()
        "#,
    )
    .bind(user_id)
    .bind(hash_token(&token))
    .execute(pool)
    .await?;
    Ok(token)
}

/// Returns the user ID that an `Authorization` header's Bearer token belongs to.
pub async fn token_user(pool: &PgPool, header: &str) -> Result<Uuid, TokenError> {
    let Some(token) = header.strip_prefix("Bearer ") else {
        return Err(TokenError::Policy(BrowserExtError::BadToken));
    };
    if !token.starts_with(TOKEN_PREFIX) || token.len() > 128 {
        return Err(TokenError::Policy(BrowserExtError::BadToken));
    }
    let user_id: Option<Uuid> =
        sqlx::query_scalar("SELECT user_id FROM browser_extension_tokens WHERE token_hash = $1")
            .bind(hash_token(token))
            .fetch_optional(pool)
            .await?;
    user_id.ok_or(TokenError::Policy(BrowserExtError::BadToken))
}
