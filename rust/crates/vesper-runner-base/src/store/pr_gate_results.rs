//! Persistent content-addressed cache of passing hermetic PR quality gate
//! check verdicts (`migrations/00264_pr_gate_results.sql`).

use chrono::{DateTime, Utc};

/// One cached passing check row from `pr_gate_results`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct StoredPrGateResult {
    pub repo_key: String,
    pub check_hash: String,
    pub toolchain_hash: String,
    pub tree_hash: String,
    pub check_id: String,
    pub outcome: String,
    pub summary: String,
    pub duration_ms: i64,
    pub runner_commit: String,
    pub finished_at: DateTime<Utc>,
}

/// Parameters for upserting a passing hermetic check verdict into `pr_gate_results`.
#[derive(Debug, Clone, Copy)]
pub struct NewPrGateResult<'a> {
    pub repo_key: &'a str,
    pub check_hash: &'a str,
    pub toolchain_hash: &'a str,
    pub tree_hash: &'a str,
    pub check_id: &'a str,
    pub summary: &'a str,
    pub duration_ms: i64,
    pub runner_commit: &'a str,
}

/// Looks up a cached passing check verdict by `(repo_key, check_hash, toolchain_hash, tree_hash)`.
pub async fn get_pr_gate_result<'e, E>(
    exec: E,
    repo_key: &str,
    check_hash: &str,
    toolchain_hash: &str,
    tree_hash: &str,
) -> Result<Option<StoredPrGateResult>, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query_as::<_, StoredPrGateResult>(
        "SELECT repo_key, check_hash, toolchain_hash, tree_hash, check_id, outcome, summary, duration_ms, runner_commit, finished_at
         FROM pr_gate_results
         WHERE repo_key = $1 AND check_hash = $2 AND toolchain_hash = $3 AND tree_hash = $4",
    )
    .bind(repo_key)
    .bind(check_hash)
    .bind(toolchain_hash)
    .bind(tree_hash)
    .fetch_optional(exec)
    .await
}

/// Records or refreshes a passing hermetic check verdict in `pr_gate_results`.
pub async fn upsert_pr_gate_result<'e, E>(
    exec: E,
    row: &NewPrGateResult<'_>,
) -> Result<(), sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "INSERT INTO pr_gate_results (
            repo_key, check_hash, toolchain_hash, tree_hash, check_id,
            outcome, summary, duration_ms, runner_commit, finished_at
         ) VALUES ($1, $2, $3, $4, $5, 'pass', $6, $7, $8, now())
         ON CONFLICT (repo_key, check_hash, toolchain_hash, tree_hash) DO UPDATE SET
            check_id = EXCLUDED.check_id,
            summary = EXCLUDED.summary,
            duration_ms = EXCLUDED.duration_ms,
            runner_commit = EXCLUDED.runner_commit,
            finished_at = now()",
    )
    .bind(row.repo_key)
    .bind(row.check_hash)
    .bind(row.toolchain_hash)
    .bind(row.tree_hash)
    .bind(row.check_id)
    .bind(row.summary)
    .bind(row.duration_ms)
    .bind(row.runner_commit)
    .execute(exec)
    .await?;
    Ok(())
}
