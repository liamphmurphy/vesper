//! Compute runner node enrollment codes (`vre_…`), revocable SHA-256 node
//! credentials (`vrn_…`), authentication, heartbeats, and admin state updates.

use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;

use crate::models::{RunnerEnrollmentToken, RunnerNode};

/// Prefix for single-use runner node enrollment codes (`vre_…`).
pub const RUNNER_ENROLL_PREFIX: &str = "vre_";

/// Prefix for long-lived revocable runner node bearer credentials (`vrn_…`).
pub const RUNNER_TOKEN_PREFIX: &str = "vrn_";

/// Default validity window for a one-time `vre_…` enrollment code.
pub const DEFAULT_ENROLLMENT_TTL: Duration = Duration::from_secs(15 * 60);

/// Seconds without a heartbeat after which a compute node is considered stale.
pub const NODE_HEARTBEAT_STALE_SECS: i64 = 45;

const ENROLLMENT_TOKEN_COLUMNS: &str = "id, workspace_id, created_by_user_id, label, token_hash, \
     expires_at, redeemed_at, redeemed_node_id, created_at";

const RUNNER_NODE_COLUMNS: &str = "id, labels, workspace_id, name, hostname, os, arch, backends, \
     capabilities, slot_limit, active_slots, power_state, ac_only, state, tailscale_addrs, \
     disk_stats, sandbox_kind, resource_stats, version, token_hash, enrolled_at, last_heartbeat_at, revoked_at";

/// Errors returned by runner enrollment and node credential operations.
#[derive(Debug, thiserror::Error)]
pub enum RunnerNodeError {
    #[error("runner_nodes: invalid, expired, or already redeemed enrollment token")]
    InvalidEnrollmentToken,
    #[error("runner_nodes: invalid node id: {0}")]
    InvalidNodeId(String),
    #[error(
        "runner_nodes: node id {0:?} was revoked and cannot be re-enrolled; enroll under a new node id"
    )]
    NodeRevoked(String),
    #[error("runner_nodes: invalid field {field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
    #[error(transparent)]
    Auth(#[from] vesper_core::auth::AuthError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Computes the 32-byte SHA-256 digest stored in `token_hash` columns.
pub fn hash_runner_token(token: &str) -> [u8; 32] {
    vesper_core::auth::hash_secret(token)
}

/// Generates a fresh plaintext `vre_…` enrollment token.
pub fn generate_enrollment_token() -> Result<String, RunnerNodeError> {
    Ok(format!(
        "{RUNNER_ENROLL_PREFIX}{}",
        vesper_core::auth::random_secret()?
    ))
}

/// Generates a fresh plaintext `vrn_…` node bearer credential.
pub fn generate_node_token() -> Result<String, RunnerNodeError> {
    Ok(format!(
        "{RUNNER_TOKEN_PREFIX}{}",
        vesper_core::auth::random_secret()?
    ))
}

fn validate_power_state(power_state: &str) -> Result<&str, RunnerNodeError> {
    let s = power_state.trim();
    if matches!(s, "ac" | "battery" | "unknown") {
        Ok(s)
    } else {
        Err(RunnerNodeError::InvalidField {
            field: "power_state",
            reason: format!("expected 'ac', 'battery', or 'unknown', got {s:?}"),
        })
    }
}

fn validate_sandbox_kind(kind: &str) -> Result<&str, RunnerNodeError> {
    let s = kind.trim();
    if s.is_empty() {
        return Ok("unknown");
    }
    if matches!(s, "vm" | "bwrap" | "seatbelt" | "none" | "unknown") {
        Ok(s)
    } else {
        Err(RunnerNodeError::InvalidField {
            field: "sandbox_kind",
            reason: format!("expected 'vm', 'bwrap', 'seatbelt', 'none', or 'unknown', got {s:?}"),
        })
    }
}

fn validate_admin_state(state: &str) -> Result<&str, RunnerNodeError> {
    let s = state.trim();
    if matches!(s, "active" | "cordoned" | "draining") {
        Ok(s)
    } else {
        Err(RunnerNodeError::InvalidField {
            field: "state",
            reason: format!("expected 'active', 'cordoned', or 'draining', got {s:?}"),
        })
    }
}

/// Parameters for minting a one-time `vre_…` enrollment code.
#[derive(Debug, Clone)]
pub struct MintEnrollmentTokenParams {
    pub workspace_id: Uuid,
    pub created_by_user_id: Option<Uuid>,
    pub label: String,
    pub ttl: Option<Duration>,
}

/// Result of minting an enrollment code: the stored row and one-time plaintext `vre_…` token.
#[derive(Debug, Clone)]
pub struct MintedEnrollmentToken {
    pub record: RunnerEnrollmentToken,
    pub plaintext_token: String,
}

/// Mints a single-use `vre_…` enrollment token for `params.workspace_id`, storing only its SHA-256 hash.
pub async fn mint_enrollment_token(
    pool: &PgPool,
    params: &MintEnrollmentTokenParams,
) -> Result<MintedEnrollmentToken, RunnerNodeError> {
    sqlx::query(
        "DELETE FROM runner_enrollment_tokens WHERE redeemed_at IS NULL AND expires_at <= now()",
    )
    .execute(pool)
    .await?;

    let plaintext_token = generate_enrollment_token()?;
    let token_hash = hash_runner_token(&plaintext_token);
    let ttl = params.ttl.unwrap_or(DEFAULT_ENROLLMENT_TTL);
    let chrono_ttl =
        chrono::Duration::from_std(ttl).unwrap_or_else(|_| chrono::Duration::minutes(15));
    let expires_at: DateTime<Utc> = Utc::now() + chrono_ttl;

    let record: RunnerEnrollmentToken = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO runner_enrollment_tokens (workspace_id, created_by_user_id, label, token_hash, expires_at) \
         VALUES ($1, $2, $3, $4, $5) \
         RETURNING {ENROLLMENT_TOKEN_COLUMNS}"
    )))
    .bind(params.workspace_id)
    .bind(params.created_by_user_id)
    .bind(params.label.trim())
    .bind(&token_hash[..])
    .bind(expires_at)
    .fetch_one(pool)
    .await?;

    Ok(MintedEnrollmentToken {
        record,
        plaintext_token,
    })
}

/// Host metadata supplied when redeeming a `vre_…` enrollment code.
#[derive(Debug, Clone)]
pub struct RedeemEnrollmentParams {
    pub node_id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub backends: Vec<String>,
    pub capabilities: Vec<String>,
    pub slot_limit: i32,
    pub power_state: String,
    pub ac_only: bool,
    pub tailscale_addrs: Vec<String>,
    pub disk_stats: serde_json::Value,
    pub sandbox_kind: String,
    pub resource_stats: serde_json::Value,
    pub version: String,
}

/// Enrolled compute node row and its newly issued plaintext `vrn_…` credential.
#[derive(Debug, Clone)]
pub struct RedeemedRunnerNode {
    pub node: RunnerNode,
    pub node_token: String,
    pub enrollment_token_id: Uuid,
    /// `true` when the enrollment re-keyed an already enrolled (live) node id:
    /// its previous `vrn_…` credential stopped working and any session it
    /// holds should be closed.
    pub rotated_existing: bool,
}

/// Atomically consumes an unexpired, unspent `vre_…` enrollment code and issues a SHA-256
/// hashed `vrn_…` credential for the enrolled compute node.
pub async fn redeem_enrollment_token(
    pool: &PgPool,
    enrollment_token: &str,
    params: &RedeemEnrollmentParams,
) -> Result<RedeemedRunnerNode, RunnerNodeError> {
    let trimmed_code = enrollment_token.trim();
    if !trimmed_code.starts_with(RUNNER_ENROLL_PREFIX) {
        return Err(RunnerNodeError::InvalidEnrollmentToken);
    }

    let node_id = params.node_id.trim();
    if node_id.is_empty() {
        return Err(RunnerNodeError::InvalidNodeId(
            "node_id must not be empty".into(),
        ));
    }
    if params.slot_limit < 0 {
        return Err(RunnerNodeError::InvalidField {
            field: "slot_limit",
            reason: "slot_limit must be >= 0".into(),
        });
    }
    let power_state = if params.power_state.trim().is_empty() {
        "unknown"
    } else {
        validate_power_state(&params.power_state)?
    };
    let os = params.os.trim();
    let arch = params.arch.trim();
    if os.is_empty() {
        return Err(RunnerNodeError::InvalidField {
            field: "os",
            reason: "os must not be empty".into(),
        });
    }
    if arch.is_empty() {
        return Err(RunnerNodeError::InvalidField {
            field: "arch",
            reason: "arch must not be empty".into(),
        });
    }
    let name = {
        let trimmed = params.name.trim();
        if trimmed.is_empty() { node_id } else { trimmed }
    };

    let code_hash = hash_runner_token(trimmed_code);
    let mut tx = pool.begin().await?;

    let spent: Option<RunnerEnrollmentToken> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_enrollment_tokens \
         SET redeemed_at = now(), redeemed_node_id = $2 \
         WHERE token_hash = $1 AND redeemed_at IS NULL AND expires_at > now() \
         RETURNING {ENROLLMENT_TOKEN_COLUMNS}"
    )))
    .bind(&code_hash[..])
    .bind(node_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(spent) = spent else {
        return Err(RunnerNodeError::InvalidEnrollmentToken);
    };

    // A revoked node stays revoked: re-enrolling its id must not resurrect it
    // (the transaction rolls back, leaving the enrollment code unspent).
    let existing: Option<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT workspace_id, revoked_at FROM runner_nodes WHERE id = $1 FOR UPDATE",
    )
    .bind(node_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((existing_ws, revoked_at)) = existing
        && existing_ws == spent.workspace_id
        && revoked_at.is_some()
    {
        return Err(RunnerNodeError::NodeRevoked(node_id.to_owned()));
    }
    let rotated_existing = existing.is_some_and(|(ws, _)| ws == spent.workspace_id);

    let node_token = generate_node_token()?;
    let node_token_hash = hash_runner_token(&node_token);
    let disk_stats = if params.disk_stats.is_object() {
        params.disk_stats.clone()
    } else {
        serde_json::json!({})
    };
    let sandbox_kind = validate_sandbox_kind(&params.sandbox_kind)?;
    let resource_stats = if params.resource_stats.is_object() {
        params.resource_stats.clone()
    } else {
        serde_json::json!({})
    };

    let node: Option<RunnerNode> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO runner_nodes ( \
            id, workspace_id, name, hostname, os, arch, backends, capabilities, \
            slot_limit, active_slots, power_state, ac_only, state, tailscale_addrs, \
            disk_stats, sandbox_kind, resource_stats, version, token_hash, enrolled_at, last_heartbeat_at, revoked_at \
         ) VALUES ( \
            $1, $2, $3, $4, $5, $6, $7, $8, \
            $9, 0, $10, $11, 'active', $12, \
            $13, $14, $15, $16, $17, now(), now(), NULL \
         ) \
         ON CONFLICT (id) DO UPDATE SET \
            name = EXCLUDED.name, \
            hostname = EXCLUDED.hostname, \
            os = EXCLUDED.os, \
            arch = EXCLUDED.arch, \
            backends = EXCLUDED.backends, \
            capabilities = EXCLUDED.capabilities, \
            slot_limit = EXCLUDED.slot_limit, \
            power_state = EXCLUDED.power_state, \
            ac_only = EXCLUDED.ac_only, \
            tailscale_addrs = EXCLUDED.tailscale_addrs, \
            disk_stats = EXCLUDED.disk_stats, \
            sandbox_kind = EXCLUDED.sandbox_kind, \
            resource_stats = EXCLUDED.resource_stats, \
            version = EXCLUDED.version, \
            token_hash = EXCLUDED.token_hash, \
            enrolled_at = now(), \
            last_heartbeat_at = now() \
         WHERE runner_nodes.workspace_id = EXCLUDED.workspace_id \
           AND runner_nodes.revoked_at IS NULL \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(spent.workspace_id)
    .bind(name)
    .bind(params.hostname.trim())
    .bind(os)
    .bind(arch)
    .bind(&params.backends)
    .bind(&params.capabilities)
    .bind(params.slot_limit)
    .bind(power_state)
    .bind(params.ac_only)
    .bind(&params.tailscale_addrs)
    .bind(&disk_stats)
    .bind(sandbox_kind)
    .bind(&resource_stats)
    .bind(params.version.trim())
    .bind(&node_token_hash[..])
    .fetch_optional(&mut *tx)
    .await?;

    let Some(node) = node else {
        return Err(RunnerNodeError::InvalidNodeId(format!(
            "node_id {node_id:?} is already registered to another workspace"
        )));
    };

    tx.commit().await?;

    Ok(RedeemedRunnerNode {
        node,
        node_token,
        enrollment_token_id: spent.id,
        rotated_existing,
    })
}

/// Authenticates a `vrn_…` bearer credential against active (non-revoked) `runner_nodes`.
pub async fn authenticate_node_token<'e>(
    db: impl PgExecutor<'e>,
    token: &str,
) -> sqlx::Result<Option<RunnerNode>> {
    let trimmed = token.trim();
    if !trimmed.starts_with(RUNNER_TOKEN_PREFIX) {
        return Ok(None);
    }
    let token_hash = hash_runner_token(trimmed);
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
         WHERE token_hash = $1 AND revoked_at IS NULL"
    )))
    .bind(&token_hash[..])
    .fetch_optional(db)
    .await
}

/// Telemetry payload recorded on a compute node heartbeat.
#[derive(Debug, Clone, Default)]
pub struct NodeHeartbeatUpdate {
    pub active_slots: i32,
    pub slot_limit: Option<i32>,
    pub power_state: Option<String>,
    pub ac_only: Option<bool>,
    pub backends: Option<Vec<String>>,
    pub capabilities: Option<Vec<String>>,
    pub tailscale_addrs: Option<Vec<String>>,
    pub disk_stats: Option<serde_json::Value>,
    pub sandbox_kind: Option<String>,
    pub resource_stats: Option<serde_json::Value>,
    pub version: Option<String>,
}

/// Updates `last_heartbeat_at = now()` and mutable telemetry on an active compute node.
pub async fn record_node_heartbeat<'e>(
    db: impl PgExecutor<'e>,
    node_id: &str,
    update: &NodeHeartbeatUpdate,
) -> Result<Option<RunnerNode>, RunnerNodeError> {
    record_heartbeat(db, node_id, None, update).await
}

/// [`record_node_heartbeat`] for a live WebSocket session authenticated with the
/// credential whose SHA-256 is `token_hash`: returns `None` (the session must
/// close) once the node is revoked **or** re-enrolled with a new credential.
pub async fn record_node_session_heartbeat<'e>(
    db: impl PgExecutor<'e>,
    node_id: &str,
    token_hash: &[u8],
    update: &NodeHeartbeatUpdate,
) -> Result<Option<RunnerNode>, RunnerNodeError> {
    record_heartbeat(db, node_id, Some(token_hash), update).await
}

async fn record_heartbeat<'e>(
    db: impl PgExecutor<'e>,
    node_id: &str,
    token_hash: Option<&[u8]>,
    update: &NodeHeartbeatUpdate,
) -> Result<Option<RunnerNode>, RunnerNodeError> {
    if update.active_slots < 0 {
        return Err(RunnerNodeError::InvalidField {
            field: "active_slots",
            reason: "active_slots must be >= 0".into(),
        });
    }
    if let Some(limit) = update.slot_limit
        && limit < 0
    {
        return Err(RunnerNodeError::InvalidField {
            field: "slot_limit",
            reason: "slot_limit must be >= 0".into(),
        });
    }
    let power_state = match update.power_state.as_deref() {
        Some(ps) => Some(validate_power_state(ps)?.to_owned()),
        None => None,
    };
    let sandbox_kind = match update.sandbox_kind.as_deref() {
        Some(sk) => Some(validate_sandbox_kind(sk)?.to_owned()),
        None => None,
    };

    let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_nodes SET \
            last_heartbeat_at = now(), \
            active_slots = $2, \
            slot_limit = COALESCE($3, slot_limit), \
            power_state = COALESCE($4, power_state), \
            ac_only = COALESCE($5, ac_only), \
            backends = COALESCE($6, backends), \
            capabilities = COALESCE($7, capabilities), \
            tailscale_addrs = COALESCE($8, tailscale_addrs), \
            disk_stats = COALESCE($9, disk_stats), \
            version = COALESCE($10, version), \
            sandbox_kind = COALESCE($12, sandbox_kind), \
            resource_stats = COALESCE($13, resource_stats) \
         WHERE id = $1 AND revoked_at IS NULL \
           AND ($11::bytea IS NULL OR token_hash = $11) \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(update.active_slots)
    .bind(update.slot_limit)
    .bind(power_state.as_deref())
    .bind(update.ac_only)
    .bind(update.backends.as_ref())
    .bind(update.capabilities.as_ref())
    .bind(update.tailscale_addrs.as_ref())
    .bind(update.disk_stats.as_ref())
    .bind(update.version.as_deref())
    .bind(token_hash)
    .bind(sandbox_kind.as_deref())
    .bind(update.resource_stats.as_ref())
    .fetch_optional(db)
    .await?;

    Ok(row)
}

/// Updates the administrative scheduling state (`active`, `cordoned`, or `draining`) of a node.
pub async fn set_node_admin_state<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    node_id: &str,
    state: &str,
) -> Result<Option<RunnerNode>, RunnerNodeError> {
    let state = validate_admin_state(state)?;
    let row = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_nodes SET state = $3 \
         WHERE id = $1 AND workspace_id = $2 AND revoked_at IS NULL \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(workspace_id)
    .bind(state)
    .fetch_optional(db)
    .await?;
    Ok(row)
}

/// Atomically transitions a node from `draining` back to `active` when a fresh
/// runner process boots with the same persisted credential (e.g. after a
/// StatefulSet rollout or systemd restart whose `preStop`/`ExecStop` drained
/// the previous process). Leaves `cordoned` and revoked/rotated nodes untouched.
pub async fn clear_node_draining_on_boot<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    node_id: &str,
    token_hash: &[u8],
) -> sqlx::Result<Option<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_nodes SET state = 'active' \
         WHERE id = $1 AND workspace_id = $2 AND revoked_at IS NULL \
           AND token_hash = $3 AND state = 'draining' \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(workspace_id)
    .bind(token_hash)
    .fetch_optional(db)
    .await
}

/// Updates a compute node's `ac_only` battery-pause policy.
pub async fn set_node_power_policy<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    node_id: &str,
    ac_only: bool,
) -> sqlx::Result<Option<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_nodes SET ac_only = $3 \
         WHERE id = $1 AND workspace_id = $2 AND revoked_at IS NULL \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(workspace_id)
    .bind(ac_only)
    .fetch_optional(db)
    .await
}

/// Revokes a compute node's credential (`revoked_at = now()`, `state = 'draining'`).
pub async fn revoke_runner_node<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    node_id: &str,
) -> sqlx::Result<Option<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE runner_nodes SET revoked_at = now(), state = 'draining' \
         WHERE id = $1 AND workspace_id = $2 AND revoked_at IS NULL \
         RETURNING {RUNNER_NODE_COLUMNS}"
    )))
    .bind(node_id)
    .bind(workspace_id)
    .fetch_optional(db)
    .await
}

/// Lists active (non-revoked) compute nodes in `workspace_id`, ordered by enrollment time.
pub async fn list_workspace_runner_nodes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<RunnerNode>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
         WHERE workspace_id = $1 AND revoked_at IS NULL \
         ORDER BY enrolled_at, id"
    )))
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdb;

    fn sample_redeem_params(node_id: &str) -> RedeemEnrollmentParams {
        RedeemEnrollmentParams {
            node_id: node_id.into(),
            name: "Mac Studio".into(),
            hostname: "studio.local".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["microvm".into(), "local".into()],
            capabilities: vec!["apple_hv".into()],
            slot_limit: 4,
            power_state: "ac".into(),
            ac_only: true,
            tailscale_addrs: vec!["100.64.0.1".into()],
            disk_stats: serde_json::json!({"total_bytes": 1000, "available_bytes": 800}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
        }
    }

    #[tokio::test]
    async fn enrollment_redeem_authenticate_heartbeat_and_revocation() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;

        let ws_a: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('A', 'ws-a') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let ws_b: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('B', 'ws-b') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();

        // 1. Mint one-time vre_ enrollment code; only SHA-256 digest is stored.
        let minted = mint_enrollment_token(
            pool,
            &MintEnrollmentTokenParams {
                workspace_id: ws_a,
                created_by_user_id: None,
                label: "Office Mac Studio".into(),
                ttl: Some(Duration::from_secs(300)),
            },
        )
        .await
        .unwrap();
        assert!(minted.plaintext_token.starts_with(RUNNER_ENROLL_PREFIX));
        assert_eq!(
            minted.record.token_hash.as_slice(),
            &hash_runner_token(&minted.plaintext_token)[..]
        );
        assert!(minted.record.redeemed_at.is_none());

        // Wrong prefix is rejected immediately.
        assert!(matches!(
            redeem_enrollment_token(
                pool,
                "vrn_not_an_enroll_code",
                &sample_redeem_params("node-a")
            )
            .await,
            Err(RunnerNodeError::InvalidEnrollmentToken)
        ));

        // 2. Redeem vre_ into vrn_ node credential.
        let redeemed = redeem_enrollment_token(
            pool,
            &minted.plaintext_token,
            &sample_redeem_params("node-a"),
        )
        .await
        .unwrap();
        assert!(redeemed.node_token.starts_with(RUNNER_TOKEN_PREFIX));
        assert_eq!(redeemed.node.id, "node-a");
        assert_eq!(redeemed.node.workspace_id, ws_a);
        assert_eq!(redeemed.node.state, "active");
        assert_eq!(redeemed.node.power_state, "ac");
        assert!(redeemed.node.ac_only);
        assert_eq!(
            redeemed.node.token_hash.as_slice(),
            &hash_runner_token(&redeemed.node_token)[..]
        );

        // 3. Replaying the same one-time vre_ token fails.
        assert!(matches!(
            redeem_enrollment_token(
                pool,
                &minted.plaintext_token,
                &sample_redeem_params("node-a-replay"),
            )
            .await,
            Err(RunnerNodeError::InvalidEnrollmentToken)
        ));

        // 4. Expired vre_ token cannot be redeemed.
        let expired_mint = mint_enrollment_token(
            pool,
            &MintEnrollmentTokenParams {
                workspace_id: ws_a,
                created_by_user_id: None,
                label: "Expired".into(),
                ttl: Some(Duration::from_secs(60)),
            },
        )
        .await
        .unwrap();
        sqlx::query(
            "UPDATE runner_enrollment_tokens SET expires_at = now() - interval '1 second' WHERE id = $1",
        )
        .bind(expired_mint.record.id)
        .execute(pool)
        .await
        .unwrap();
        assert!(matches!(
            redeem_enrollment_token(
                pool,
                &expired_mint.plaintext_token,
                &sample_redeem_params("node-expired"),
            )
            .await,
            Err(RunnerNodeError::InvalidEnrollmentToken)
        ));

        // 5. Cross-workspace collision on an existing node_id is rejected and leaves token unredeemed?
        // (Transaction rolls back so neither workspace_id nor token state is corrupted.)
        let ws_b_mint = mint_enrollment_token(
            pool,
            &MintEnrollmentTokenParams {
                workspace_id: ws_b,
                created_by_user_id: None,
                label: "WS B".into(),
                ttl: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            redeem_enrollment_token(
                pool,
                &ws_b_mint.plaintext_token,
                &sample_redeem_params("node-a"),
            )
            .await,
            Err(RunnerNodeError::InvalidNodeId(_))
        ));

        // 6. Authenticate vrn_ token.
        assert!(
            authenticate_node_token(pool, &minted.plaintext_token)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            authenticate_node_token(pool, "vrn_unknown_token")
                .await
                .unwrap()
                .is_none()
        );
        let authed = authenticate_node_token(pool, &redeemed.node_token)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(authed.id, "node-a");

        // 7. Heartbeat & admin state transitions.
        let hb = record_node_heartbeat(
            pool,
            "node-a",
            &NodeHeartbeatUpdate {
                active_slots: 2,
                power_state: Some("battery".into()),
                disk_stats: Some(serde_json::json!({"available_bytes": 500})),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(hb.active_slots, 2);
        assert_eq!(hb.power_state, "battery");
        assert_eq!(hb.disk_stats["available_bytes"], 500);

        let cordoned = set_node_admin_state(pool, ws_a, "node-a", "cordoned")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cordoned.state, "cordoned");

        // Fresh boot must NOT clear `cordoned` (explicit operator hold).
        assert!(
            clear_node_draining_on_boot(pool, ws_a, "node-a", &cordoned.token_hash)
                .await
                .unwrap()
                .is_none()
        );

        // Fresh boot DOES clear `draining` when token_hash matches, and ignores wrong tokens.
        let draining = set_node_admin_state(pool, ws_a, "node-a", "draining")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(draining.state, "draining");
        assert!(
            clear_node_draining_on_boot(pool, ws_a, "node-a", &[0u8; 32])
                .await
                .unwrap()
                .is_none()
        );
        let cleared = clear_node_draining_on_boot(pool, ws_a, "node-a", &draining.token_hash)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared.state, "active");

        let nodes = list_workspace_runner_nodes(pool, ws_a).await.unwrap();
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].id, "node-a");

        // 8. Revoking invalidates vrn_ authentication and removes from active workspace listing.
        let revoked = revoke_runner_node(pool, ws_a, "node-a")
            .await
            .unwrap()
            .unwrap();
        assert!(revoked.revoked_at.is_some());
        assert_eq!(revoked.state, "draining");
        assert!(
            authenticate_node_token(pool, &redeemed.node_token)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            list_workspace_runner_nodes(pool, ws_a)
                .await
                .unwrap()
                .is_empty()
        );

        // 9. A revoked node id cannot be re-enrolled (and the code stays unspent).
        let again = mint_enrollment_token(
            pool,
            &MintEnrollmentTokenParams {
                workspace_id: ws_a,
                created_by_user_id: None,
                label: "Again".into(),
                ttl: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            redeem_enrollment_token(pool, &again.plaintext_token, &sample_redeem_params("node-a"))
                .await,
            Err(RunnerNodeError::NodeRevoked(ref id)) if id == "node-a"
        ));
        assert!(
            authenticate_node_token(pool, &redeemed.node_token)
                .await
                .unwrap()
                .is_none(),
            "a failed re-enrollment must not un-revoke the node"
        );
        let fresh = redeem_enrollment_token(
            pool,
            &again.plaintext_token,
            &sample_redeem_params("node-a2"),
        )
        .await
        .expect("the unspent code still enrolls another id");
        assert!(!fresh.rotated_existing);

        db.close().await;
    }

    #[tokio::test]
    async fn re_enrolling_a_live_node_rotates_its_credential_and_ends_old_sessions() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('R', 'ws-r') RETURNING id",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let mint = || async {
            mint_enrollment_token(
                pool,
                &MintEnrollmentTokenParams {
                    workspace_id: ws,
                    created_by_user_id: None,
                    label: "R".into(),
                    ttl: None,
                },
            )
            .await
            .unwrap()
            .plaintext_token
        };
        let first = redeem_enrollment_token(pool, &mint().await, &sample_redeem_params("node-r"))
            .await
            .unwrap();
        assert!(!first.rotated_existing);
        let first_hash = first.node.token_hash.clone();
        assert!(
            record_node_session_heartbeat(
                pool,
                "node-r",
                &first_hash,
                &NodeHeartbeatUpdate::default()
            )
            .await
            .unwrap()
            .is_some()
        );

        let second = redeem_enrollment_token(pool, &mint().await, &sample_redeem_params("node-r"))
            .await
            .unwrap();
        assert!(second.rotated_existing);
        assert!(
            authenticate_node_token(pool, &first.node_token)
                .await
                .unwrap()
                .is_none()
        );
        // The first session's token-bound check now fails, the new one passes.
        assert!(
            record_node_session_heartbeat(
                pool,
                "node-r",
                &first_hash,
                &NodeHeartbeatUpdate::default()
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            record_node_session_heartbeat(
                pool,
                "node-r",
                &second.node.token_hash,
                &NodeHeartbeatUpdate::default()
            )
            .await
            .unwrap()
            .is_some()
        );
        db.close().await;
    }
}
