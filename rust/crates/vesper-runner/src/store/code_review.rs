//! Port of the sqlc queries in `server/internal/store/queries/code_review.sql` the
//! runs and runner packages call.

use super::models::{ChatCodeReview, PushRequest};
use sqlx::PgExecutor;
use uuid::Uuid;

/// `ChatCodeReviews` (`code_review.sql`).
pub async fn chat_code_reviews<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ChatCodeReview>> {
    sqlx::query_as(
        "SELECT chat_id, repo_url, branch, base_sha, head_sha, commits, files, dirty, live, updated_at, tree, tree_truncated FROM chat_code_reviews WHERE chat_id = $1 ORDER BY repo_url",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// Parameters of [`upsert_chat_code_review`].
#[derive(Debug, Clone, Default)]
pub struct UpsertChatCodeReviewParams {
    pub chat_id: Uuid,
    pub repo_url: String,
    pub branch: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub commits: serde_json::Value,
    pub files: serde_json::Value,
    pub dirty: bool,
    pub live: bool,
    pub tree_truncated: bool,
    /// `None` keeps the stored tree (a new row gets `[]`).
    pub tree: Option<serde_json::Value>,
}

/// `UpsertChatCodeReview` (`code_review.sql`).
pub async fn upsert_chat_code_review<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertChatCodeReviewParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO chat_code_reviews (chat_id, repo_url, branch, base_sha, head_sha, commits, files, dirty, live, tree, tree_truncated, updated_at)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, coalesce($11::jsonb, '[]'::jsonb), $10, now())
ON CONFLICT (chat_id, repo_url) DO UPDATE SET
  branch = EXCLUDED.branch, base_sha = EXCLUDED.base_sha, head_sha = EXCLUDED.head_sha,
  commits = EXCLUDED.commits, files = EXCLUDED.files, dirty = EXCLUDED.dirty,
  live = EXCLUDED.live, tree = coalesce($11::jsonb, chat_code_reviews.tree),
  tree_truncated = EXCLUDED.tree_truncated, updated_at = now()"#,
    )
    .bind(p.chat_id)
    .bind(&p.repo_url)
    .bind(&p.branch)
    .bind(&p.base_sha)
    .bind(&p.head_sha)
    .bind(&p.commits)
    .bind(&p.files)
    .bind(p.dirty)
    .bind(p.live)
    .bind(p.tree_truncated)
    .bind(&p.tree)
    .execute(db)
    .await
    .map(|_| ())
}

/// `AddChatWorkBranch` (`code_review.sql`).
pub async fn add_chat_work_branch<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    repo_url: &str,
    branch: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_repositories SET work_branches = array_append(work_branches, $3::text)
WHERE chat_id = $1 AND repo_url = $2 AND NOT ($3::text = ANY(work_branches))"#,
    )
    .bind(chat_id)
    .bind(repo_url)
    .bind(branch)
    .execute(db)
    .await?;
    Ok(())
}

/// `GetPushRequest` (`code_review.sql`).
pub async fn get_push_request<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<super::models::PushRequest>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, base_branch, base_sha, head_sha, staging_ref, commits, files, title, body, draft, state, auto, pr_url, pr_number, error, created_at, decided_at, turn_id, message_id, pr_state, pr_synced_at, gate_report FROM push_requests WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#,
    )
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// `SetRepositoryGateConfigParams`: the parameters of [`set_repository_gate_config`].
#[derive(Debug, Clone, PartialEq)]
pub struct SetRepositoryGateConfigParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub repo_url: String,
    pub gate_config: Option<serde_json::Value>,
    pub gate_storage: Option<String>,
}

/// `SetRepositoryGateConfig` (`code_review.sql`).
pub async fn set_repository_gate_config<'e>(
    db: impl PgExecutor<'e>,
    p: &SetRepositoryGateConfigParams,
) -> sqlx::Result<Option<super::models::RepositoryPushPolicy>> {
    sqlx::query_as(
        r#"INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, auto_push, gate_config, gate_storage, updated_at)
VALUES ($1, $2, $3, false, COALESCE($4::jsonb, '{}'::jsonb), COALESCE($5::text, 'unset'), now())
ON CONFLICT (user_id, repo_url) DO UPDATE SET
  gate_config = COALESCE($4::jsonb, repository_push_policies.gate_config),
  gate_storage = COALESCE($5::text, repository_push_policies.gate_storage),
  updated_at = now()
RETURNING workspace_id, user_id, repo_url, auto_push, updated_at, gate_config, gate_storage"#,
    )
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.repo_url)
        .bind(&p.gate_config)
        .bind(&p.gate_storage)
        .fetch_optional(db)
        .await
}

/// `ChatPushRequests` (`code_review.sql`): the cards a chat shows: every
/// request still open, and the latest decided ones.
pub async fn chat_push_requests<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<PushRequest>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, base_branch, base_sha, head_sha, staging_ref, commits, files, title, body, draft, state, auto, pr_url, pr_number, error, created_at, decided_at, turn_id, message_id, pr_state, pr_synced_at, gate_report FROM (
  SELECT * FROM push_requests WHERE chat_id = $1
  ORDER BY (state IN ('staging', 'pending', 'pushing')) DESC, created_at DESC LIMIT 20
) r ORDER BY created_at, id",
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// `LinkPushRequestsToMessage` (`code_review.sql`).
pub async fn link_push_requests_to_message<'e>(
    db: impl PgExecutor<'e>,
    message_id: Option<Uuid>,
    run_id: Option<Uuid>,
    turn_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE push_requests SET message_id = $1
WHERE run_id = $2 AND (turn_id = $3 OR turn_id IS NULL) AND message_id IS NULL"#,
    )
    .bind(message_id)
    .bind(run_id)
    .bind(turn_id)
    .execute(db)
    .await
    .map(|_| ())
}
