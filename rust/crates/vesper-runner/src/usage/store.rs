//! The sqlc queries usage readings and queued checks use, copied from
//! `server/internal/store/queries/provider_usage.sql`,
//! `harness_usage_checks.sql` and `credentials.sql` (`SecretVersion`).
//! sqlc's `:one` "no rows" is `Ok(None)` here.

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `provider_usage` row (Go's `store.ProviderUsage`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ProviderUsage {
    pub workspace_id: Uuid,
    pub harness: String,
    pub plan: String,
    pub available: bool,
    pub windows: Value,
    pub observed_at: DateTime<Utc>,
}

/// A `harness_usage_checks` row (Go's `store.HarnessUsageCheck`).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HarnessUsageCheck {
    pub workspace_id: Uuid,
    pub harness: String,
    pub login_version: String,
    pub status: String,
    pub runner_id: Option<String>,
    pub claim_id: Option<Uuid>,
    pub requested_at: DateTime<Utc>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub retry_after: DateTime<Utc>,
}

/// ProviderUsage: every saved reading of a workspace.
pub async fn provider_usage<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<ProviderUsage>> {
    sqlx::query_as("SELECT * FROM provider_usage WHERE workspace_id = $1 ORDER BY harness")
        .bind(workspace_id)
        .fetch_all(db)
        .await
}

/// ProviderUsageFor: one harness's saved reading.
pub async fn provider_usage_for<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
) -> sqlx::Result<Option<ProviderUsage>> {
    sqlx::query_as("SELECT * FROM provider_usage WHERE workspace_id = $1 AND harness = $2")
        .bind(workspace_id)
        .bind(harness)
        .fetch_optional(db)
        .await
}

/// SaveProviderUsage: replaces a harness's reading.
pub async fn save_provider_usage<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
    plan: &str,
    available: bool,
    windows: &Value,
    observed_at: DateTime<Utc>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO provider_usage (workspace_id, harness, plan, available, windows, observed_at)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (workspace_id, harness)
         DO UPDATE SET plan = EXCLUDED.plan, available = EXCLUDED.available, windows = EXCLUDED.windows, observed_at = EXCLUDED.observed_at",
    )
    .bind(workspace_id)
    .bind(harness)
    .bind(plan)
    .bind(available)
    .bind(windows)
    .bind(observed_at)
    .execute(db)
    .await
    .map(|_| ())
}

/// SecretVersion: an opaque version of the workspace-level secret's stored
/// value. The AES-GCM nonce is fresh on every write and untouched by reads,
/// unlike `updated_at`, which `last_used_at` bumps on every reveal. Not
/// secret.
pub async fn secret_version<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    name: &str,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "SELECT encode(nonce, 'hex') FROM secrets WHERE workspace_id = $1 AND name = $2",
    )
    .bind(workspace_id)
    .bind(name)
    .fetch_optional(db)
    .await
}

/// RequestUsageCheck: queues a check unless one is in flight or backing off.
/// A changed login always queues: the person just signed in and expects to
/// see it.
pub async fn request_usage_check<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
    login_version: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO harness_usage_checks (workspace_id, harness, login_version, status)
         VALUES ($1, $2, $3, 'pending')
         ON CONFLICT (workspace_id, harness) DO UPDATE
         SET login_version = EXCLUDED.login_version, status = 'pending', requested_at = now(),
             claimed_at = NULL, finished_at = NULL, runner_id = NULL, claim_id = NULL, retry_after = now()
         WHERE harness_usage_checks.login_version <> EXCLUDED.login_version
            OR (harness_usage_checks.status = 'done' AND harness_usage_checks.retry_after <= now())",
    )
    .bind(workspace_id)
    .bind(harness)
    .bind(login_version)
    .execute(db)
    .await
    .map(|_| ())
}

/// UsageChecksInFlight: harnesses with a check queued or running, recently
/// enough that a runner should still answer (the orb shows them as
/// checking).
pub async fn usage_checks_in_flight<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT harness FROM harness_usage_checks
         WHERE workspace_id = $1 AND status IN ('pending', 'running')
           AND requested_at > now() - interval '2 minutes'",
    )
    .bind(workspace_id)
    .fetch_all(db)
    .await
}

/// ClaimUsageCheck: the oldest pending request, or one a runner claimed and
/// then went quiet on.
pub async fn claim_usage_check<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<Option<HarnessUsageCheck>> {
    sqlx::query_as(
        "UPDATE harness_usage_checks SET status = 'running', runner_id = $1, claimed_at = now(), claim_id = uuid_v7()
         WHERE (workspace_id, harness) = (
           SELECT c.workspace_id, c.harness FROM harness_usage_checks c
           WHERE c.status = 'pending' OR (c.status = 'running' AND c.claimed_at < now() - interval '2 minutes')
           ORDER BY c.requested_at LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING *",
    )
    .bind(runner_id)
    .fetch_optional(db)
    .await
}

/// FinishUsageCheck: only the holder of the current claim may finish it.
/// Returns the rows affected (0 for a stale claim).
pub async fn finish_usage_check<'e>(
    db: impl PgExecutor<'e>,
    claim_id: Option<Uuid>,
    retry_after: DateTime<Utc>,
) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE harness_usage_checks SET status = 'done', finished_at = now(), retry_after = $1
         WHERE claim_id = $2 AND status = 'running'",
    )
    .bind(retry_after)
    .bind(claim_id)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}
