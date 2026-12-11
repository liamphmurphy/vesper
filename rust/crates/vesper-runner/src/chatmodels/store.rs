//! The sqlc queries chatmodels uses: secret metadata from
//! `server/internal/store/queries/credentials.sql` and the plan-login model
//! listing queue from `model_listings.sql`. Each takes any Postgres executor;
//! sqlc's `:one` "no rows" is `Ok(None)` here.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A `harness_model_listings` row (Go's `store.HarnessModelListing`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct HarnessModelListing {
    pub workspace_id: Uuid,
    pub harness: String,
    pub login_version: String,
    pub status: String,
    pub error: String,
    pub models: serde_json::Value,
    pub models_version: Option<String>,
    pub listed_at: Option<DateTime<Utc>>,
    pub runner_id: Option<String>,
    pub claim_id: Option<Uuid>,
    pub requested_at: DateTime<Utc>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

const LISTING_COLUMNS: &str = "workspace_id, harness, login_version, status, error, models, \
     models_version, listed_at, runner_id, claim_id, requested_at, claimed_at, finished_at";

/// SecretExists: whether a secret of this name is stored; never reads the value.
pub async fn secret_exists<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    name: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM secrets WHERE workspace_id = $1 AND name = $2)::bool",
    )
    .bind(workspace_id)
    .bind(name)
    .fetch_one(db)
    .await
}

/// SecretVersion: an opaque version of the stored value. The AES-GCM nonce
/// is fresh on every write and untouched by reads, unlike `updated_at`,
/// which every reveal bumps. Not secret.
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

/// GetModelListing.
pub async fn get_model_listing<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
) -> sqlx::Result<Option<HarnessModelListing>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {LISTING_COLUMNS} FROM harness_model_listings WHERE workspace_id = $1 AND harness = $2"
    )))
    .bind(workspace_id)
    .bind(harness)
    .fetch_optional(db)
    .await
}

/// RequestModelListing: queues a listing for the current login; the last
/// good models stay readable. A request already in flight for the same
/// login is left alone.
pub async fn request_model_listing<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    harness: &str,
    login_version: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO harness_model_listings (workspace_id, harness, login_version, status)
         VALUES ($1, $2, $3, 'pending')
         ON CONFLICT (workspace_id, harness) DO UPDATE
         SET login_version = EXCLUDED.login_version, status = 'pending', error = '',
             requested_at = now(), claimed_at = NULL, finished_at = NULL, runner_id = NULL, claim_id = NULL
         WHERE harness_model_listings.login_version <> EXCLUDED.login_version
            OR harness_model_listings.status IN ('done', 'failed')",
    )
    .bind(workspace_id)
    .bind(harness)
    .bind(login_version)
    .execute(db)
    .await
    .map(|_| ())
}

/// ClaimModelListing: the oldest pending request, or one a runner claimed
/// and then went quiet on.
pub async fn claim_model_listing<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<Option<HarnessModelListing>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE harness_model_listings SET status = 'running', runner_id = $1, claimed_at = now(), claim_id = uuid_v7()
         WHERE (workspace_id, harness) = (
           SELECT l.workspace_id, l.harness FROM harness_model_listings l
           WHERE l.status = 'pending' OR (l.status = 'running' AND l.claimed_at < now() - interval '2 minutes')
           ORDER BY l.requested_at LIMIT 1 FOR UPDATE SKIP LOCKED)
         RETURNING {LISTING_COLUMNS}"
    )))
    .bind(runner_id)
    .fetch_optional(db)
    .await
}

/// FinishModelListing: only the holder of the current claim may finish it.
pub async fn finish_model_listing<'e>(
    db: impl PgExecutor<'e>,
    claim_id: Option<Uuid>,
    models: &serde_json::Value,
) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE harness_model_listings
         SET status = 'done', models = $2, models_version = login_version, listed_at = now(), finished_at = now(), error = ''
         WHERE claim_id = $1 AND status = 'running'",
    )
    .bind(claim_id)
    .bind(models)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}

/// FailModelListing.
pub async fn fail_model_listing<'e>(
    db: impl PgExecutor<'e>,
    claim_id: Option<Uuid>,
    error: &str,
) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE harness_model_listings
         SET status = 'failed', error = $2, finished_at = now()
         WHERE claim_id = $1 AND status = 'running'",
    )
    .bind(claim_id)
    .bind(error)
    .execute(db)
    .await
    .map(|r| r.rows_affected())
}
