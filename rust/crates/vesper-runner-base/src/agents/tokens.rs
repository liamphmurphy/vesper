//! Agent bearer tokens.
//! Only a token's SHA-256 is stored; the plaintext is returned once.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use rand::TryRng as _;
use rand::rngs::SysRng;
use sha2::{Digest as _, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::store::{self, Agent, AgentToken};

/// Marks Vesper agent tokens so secret scanners can find them.
pub const TOKEN_PREFIX: &str = "vsp_";

/// Marks tokens minted before the rename from LazyAgents. They still resolve
/// until they expire or are revoked; new ones use [`TOKEN_PREFIX`].
pub const LEGACY_TOKEN_PREFIX: &str = "la_";

pub const TOKEN_KIND_PREPARATION: &str = "preparation";
pub const TOKEN_KIND_RUN: &str = "run";
pub const TOKEN_KIND_UNMANAGED: &str = "unmanaged";
/// A narrowly scoped token accepted only by the tool-policy check endpoint
/// for subagent hooks, never by `/mcp` or agent tool execution endpoints.
pub const TOKEN_KIND_POLICY: &str = "policy";

fn hash_token(t: &str) -> Vec<u8> {
    Sha256::digest(t.as_bytes()).to_vec()
}

/// Why a token didn't authenticate.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// Unknown, revoked and expired tokens alike.
    #[error("agents: invalid or revoked token")]
    BadToken,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Mints an agent bearer token. The plaintext is returned once and never
/// stored. `run_id` and `expires` are set for managed-run tokens.
pub async fn issue_token(
    conn: &mut PgConnection,
    agent_id: Uuid,
    kind: &str,
    label: &str,
    run_id: Option<Uuid>,
    by: Option<Uuid>,
    expires: Option<DateTime<Utc>>,
) -> Result<(String, AgentToken), AppError> {
    let mut buf = [0u8; 32];
    SysRng
        .try_fill_bytes(&mut buf)
        .map_err(AppError::internal)?;
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(buf));
    let row = store::create_agent_token(
        conn,
        &store::CreateAgentTokenParams {
            agent_id,
            token_hash: hash_token(&token),
            prefix: token[..TOKEN_PREFIX.len() + 4].to_owned(),
            kind: kind.to_owned(),
            label: label.trim().to_owned(),
            run_id,
            created_by_user_id: by,
            expires_at: expires,
        },
    )
    .await
    .map_err(AppError::internal)?;
    Ok((token, row))
}

/// An authenticated agent request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub agent: Agent,
    pub token_id: Uuid,
    /// run | unmanaged | policy | preparation
    pub kind: String,
    /// Set for managed-run and policy tokens.
    pub run_id: Option<Uuid>,
}

async fn resolve_any(conn: &mut PgConnection, token: &str) -> Result<Caller, TokenError> {
    if !token.starts_with(TOKEN_PREFIX) && !token.starts_with(LEGACY_TOKEN_PREFIX) {
        return Err(TokenError::BadToken);
    }
    let row = store::resolve_agent_token(&mut *conn, &hash_token(token))
        .await?
        .ok_or(TokenError::BadToken)?;
    // Recording use is best-effort and throttled to once a minute.
    if row
        .token_last_used_at
        .is_none_or(|t| Utc::now() - t > chrono::Duration::minutes(1))
    {
        let _ = store::touch_agent_token(&mut *conn, row.token_id).await;
    }
    Ok(Caller {
        agent: row.agent,
        token_id: row.token_id,
        kind: row.token_kind,
        run_id: row.token_run_id,
    })
}

/// Authenticates a bearer token for MCP and agent tool endpoints.
/// Policy-only tokens are rejected so subagent hooks can never invoke
/// parent MCP or agentapi tools.
pub async fn resolve_token(conn: &mut PgConnection, token: &str) -> Result<Caller, TokenError> {
    let c = resolve_any(conn, token).await?;
    if c.kind == TOKEN_KIND_POLICY || c.kind == TOKEN_KIND_PREPARATION {
        return Err(TokenError::BadToken);
    }
    Ok(c)
}

/// Authenticates a bearer token for the tool-policy check endpoint,
/// accepting both full agent tokens and policy-only subagent tokens.
pub async fn resolve_policy_token(
    conn: &mut PgConnection,
    token: &str,
) -> Result<Caller, TokenError> {
    let c = resolve_any(conn, token).await?;
    if c.kind == TOKEN_KIND_PREPARATION {
        return Err(TokenError::BadToken);
    }
    Ok(c)
}

/// For MCP discovery only. Never authorize tool execution with this result.
pub async fn resolve_discovery_token(
    conn: &mut PgConnection,
    token: &str,
) -> Result<Caller, TokenError> {
    let c = resolve_any(conn, token).await?;
    if c.kind == TOKEN_KIND_POLICY {
        return Err(TokenError::BadToken);
    }
    Ok(c)
}

/// Stops a token from working immediately.
pub async fn revoke_token(
    conn: &mut PgConnection,
    agent_id: Uuid,
    token_id: Uuid,
) -> Result<(), AppError> {
    let n = store::revoke_agent_token(conn, token_id, agent_id)
        .await
        .map_err(AppError::internal)?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}
