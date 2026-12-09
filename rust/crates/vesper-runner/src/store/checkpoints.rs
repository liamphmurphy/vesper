//! Port of the sqlc queries in `server/internal/store/queries/checkpoints.sql`
//! the runner calls.

use sqlx::PgExecutor;
use uuid::Uuid;

/// `RecordRunCheckpoint`'s parameters.
#[derive(Debug, Clone, Default)]
pub struct RecordRunCheckpointParams<'a> {
    pub workspace_id: Uuid,
    pub run_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub repo_url: &'a str,
    pub branch: &'a str,
    pub commit_sha: Option<&'a str>,
    pub tree_sha: Option<&'a str>,
    pub source_branch: &'a str,
    pub has_uncommitted: bool,
}

/// `RecordRunCheckpoint` (`checkpoints.sql`).
pub async fn record_run_checkpoint<'e>(
    db: impl PgExecutor<'e>,
    p: &RecordRunCheckpointParams<'_>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO run_checkpoints (workspace_id, run_id, chat_id, repo_url, branch, commit_sha, tree_sha, source_branch, has_uncommitted)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
ON CONFLICT (repo_url, branch) DO UPDATE SET
  run_id = coalesce(EXCLUDED.run_id, run_checkpoints.run_id),
  commit_sha = coalesce(EXCLUDED.commit_sha, run_checkpoints.commit_sha),
  tree_sha = coalesce(EXCLUDED.tree_sha, run_checkpoints.tree_sha),
  source_branch = CASE WHEN EXCLUDED.source_branch <> '' THEN EXCLUDED.source_branch ELSE run_checkpoints.source_branch END,
  has_uncommitted = EXCLUDED.has_uncommitted,
  deleted_at = NULL,
  last_checked_pr_sha = NULL"#,
    )
    .bind(p.workspace_id)
    .bind(p.run_id)
    .bind(p.chat_id)
    .bind(p.repo_url)
    .bind(p.branch)
    .bind(p.commit_sha)
    .bind(p.tree_sha)
    .bind(p.source_branch)
    .bind(p.has_uncommitted)
    .execute(db)
    .await
    .map(|_| ())
}

/// `MarkCheckpointRecovered` (`checkpoints.sql`).
pub async fn mark_checkpoint_recovered<'e>(
    db: impl PgExecutor<'e>,
    recovered_by_run_id: Uuid,
    repo_url: &str,
    branch: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE run_checkpoints
SET recovered_by_run_id = $1::uuid
WHERE repo_url = $2 AND branch = $3 AND deleted_at IS NULL"#,
    )
    .bind(recovered_by_run_id)
    .bind(repo_url)
    .bind(branch)
    .execute(db)
    .await
    .map(|_| ())
}

/// `OpenChatCheckpoints` (`checkpoints.sql`), reading only each row's id:
/// the runner only asks whether there are any.
pub async fn open_chat_checkpoint_ids<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    repo_url: &str,
) -> sqlx::Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT id, workspace_id, run_id, chat_id, repo_url, branch, commit_sha, tree_sha, source_branch, has_uncommitted, recovered_by_run_id, last_checked_pr_sha, created_at, deleted_at FROM run_checkpoints
WHERE chat_id = $1::uuid AND repo_url = $2 AND deleted_at IS NULL
ORDER BY created_at, id",
    )
    .bind(chat_id)
    .bind(repo_url)
    .fetch_all(db)
    .await
}
