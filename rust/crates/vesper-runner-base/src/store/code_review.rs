//! Queries on the code review tables, called by the runs and runner modules.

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
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, base_branch, base_sha, head_sha, staging_ref, commits, files, title, body, draft, state, auto, pr_url, pr_number, error, created_at, decided_at, turn_id, message_id, pr_state, pr_synced_at, gate_report, lfs_objects FROM push_requests WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#,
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
RETURNING workspace_id, user_id, repo_url, auto_push, updated_at, gate_config, gate_storage, allow_host_mac_sandbox"#,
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
        "SELECT id, workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, base_branch, base_sha, head_sha, staging_ref, commits, files, title, body, draft, state, auto, pr_url, pr_number, error, created_at, decided_at, turn_id, message_id, pr_state, pr_synced_at, gate_report, lfs_objects FROM (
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

const PUSH_REQUEST_COLUMNS: &str = "id, workspace_id, user_id, chat_id, run_id, persona_id, agent_id, repo_url, branch, base_branch, base_sha, head_sha, staging_ref, commits, files, title, body, draft, state, auto, pr_url, pr_number, error, created_at, decided_at, turn_id, message_id, pr_state, pr_synced_at, gate_report, lfs_objects";

/// `SetChatCodeReviewsSettled` (`code_review.sql`).
pub async fn set_chat_code_reviews_settled<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE chat_code_reviews SET live = false WHERE chat_id = $1 AND live")
        .bind(chat_id)
        .execute(db)
        .await
        .map(|_| ())
}

/// `StagingPushRequests` (`code_review.sql`).
pub async fn staging_push_requests<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<PushRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PUSH_REQUEST_COLUMNS} FROM push_requests WHERE chat_id = $1 AND state = 'staging' ORDER BY created_at, id"
    )))
    .bind(chat_id)
    .fetch_all(db)
    .await
}

/// Parameters of [`finish_push_request`].
#[derive(Debug, Clone, Default)]
pub struct FinishPushRequestParams<'a> {
    pub id: Uuid,
    pub state: &'a str,
    pub error: Option<&'a str>,
    pub pr_url: Option<&'a str>,
    pub pr_number: Option<i32>,
    pub pr_state: Option<&'a str>,
}

/// `FinishPushRequest` (`code_review.sql`).
pub async fn finish_push_request<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishPushRequestParams<'_>,
) -> sqlx::Result<Option<PushRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE push_requests SET state = $2, error = $3, pr_url = $4, pr_number = $5, pr_state = $6, decided_at = coalesce(decided_at, now())
WHERE id = $1 RETURNING {PUSH_REQUEST_COLUMNS}"
    )))
    .bind(p.id)
    .bind(p.state)
    .bind(p.error)
    .bind(p.pr_url)
    .bind(p.pr_number)
    .bind(p.pr_state)
    .fetch_optional(db)
    .await
}

/// Parameters of [`set_push_request_staged`].
#[derive(Debug, Clone, Default)]
pub struct SetPushRequestStagedParams<'a> {
    pub id: Uuid,
    pub base_branch: Option<&'a str>,
    pub base_sha: Option<&'a str>,
    pub head_sha: Option<&'a str>,
    pub staging_ref: Option<&'a str>,
    pub commits: serde_json::Value,
    pub files: serde_json::Value,
    /// `None` keeps the stored report.
    pub gate_report: Option<serde_json::Value>,
    /// `None` keeps the stored `lfs_objects` manifest (`[]` on new rows).
    pub lfs_objects: Option<serde_json::Value>,
}

/// `SetPushRequestStaged` (`code_review.sql`): `None` when the request is no
/// longer staging.
pub async fn set_push_request_staged<'e>(
    db: impl PgExecutor<'e>,
    p: &SetPushRequestStagedParams<'_>,
) -> sqlx::Result<Option<PushRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE push_requests SET state = 'pending', base_branch = $2, base_sha = $3, head_sha = $4, staging_ref = $5, commits = $6, files = $7, gate_report = COALESCE($8::jsonb, gate_report), lfs_objects = COALESCE($9::jsonb, lfs_objects)
WHERE id = $1 AND state = 'staging' RETURNING {PUSH_REQUEST_COLUMNS}"
    )))
    .bind(p.id)
    .bind(p.base_branch)
    .bind(p.base_sha)
    .bind(p.head_sha)
    .bind(p.staging_ref)
    .bind(&p.commits)
    .bind(&p.files)
    .bind(&p.gate_report)
    .bind(&p.lfs_objects)
    .fetch_optional(db)
    .await
}

/// `GetRepositoryPushPolicy` (`code_review.sql`).
pub async fn get_repository_push_policy<'e>(
    db: impl PgExecutor<'e>,
    user_id: Uuid,
    repo_url: &str,
) -> sqlx::Result<Option<super::models::RepositoryPushPolicy>> {
    sqlx::query_as(
        "SELECT workspace_id, user_id, repo_url, auto_push, updated_at, gate_config, gate_storage, allow_host_mac_sandbox FROM repository_push_policies WHERE user_id = $1 AND repo_url = $2",
    )
    .bind(user_id)
    .bind(repo_url)
    .fetch_optional(db)
    .await
}

/// `ClaimStagedPushRequest` (`code_review.sql`): `None` when the request is
/// no longer pending.
pub async fn claim_staged_push_request<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<PushRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE push_requests SET state = 'pushing', auto = true, decided_at = now()
WHERE id = $1 AND state = 'pending' RETURNING {PUSH_REQUEST_COLUMNS}"
    )))
    .bind(id)
    .fetch_optional(db)
    .await
}

/// Returns push requests that are no longer active (`declined`, `failed`,
/// `pushed`, or older than 7 days and not currently `pushing`) while still
/// referencing staged Git LFS objects in `lfs_objects`.
pub async fn stale_lfs_staged_push_requests<'e>(
    db: impl PgExecutor<'e>,
    limit: i64,
) -> sqlx::Result<Vec<(Uuid, serde_json::Value)>> {
    sqlx::query_as(
        "SELECT id, lfs_objects FROM push_requests \
         WHERE jsonb_typeof(lfs_objects) = 'array' \
           AND jsonb_array_length(lfs_objects) > 0 \
           AND (state IN ('declined', 'failed', 'pushed') \
                OR (state != 'pushing' AND created_at < now() - interval '7 days')) \
         ORDER BY created_at ASC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// Clears `push_requests.lfs_objects` after staged blobs have been deleted from
/// the `lfs-staging` bucket.
pub async fn clear_push_request_lfs_objects<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE push_requests SET lfs_objects = '[]'::jsonb WHERE id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// `PushedChatPRsForRepo` (`code_review.sql`).
pub async fn pushed_chat_prs_for_repo<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    repo_url: &str,
) -> sqlx::Result<Vec<PushRequest>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PUSH_REQUEST_COLUMNS} FROM push_requests
WHERE chat_id = $1 AND repo_url = $2 AND state = 'pushed' AND pr_url IS NOT NULL
  AND coalesce(pr_state, 'open') IN ('draft', 'open', 'merged')
ORDER BY decided_at DESC NULLS LAST, created_at DESC
LIMIT 10"
    )))
    .bind(chat_id)
    .bind(repo_url)
    .fetch_all(db)
    .await
}

/// `UpdatePushRequestGateReport` (`code_review.sql`).
pub async fn update_push_request_gate_report<'e>(
    db: impl PgExecutor<'e>,
    gate_report: &serde_json::Value,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE push_requests SET gate_report = $1::jsonb
WHERE id = $2 AND state = 'staging'"#,
    )
    .bind(gate_report)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `SetPushRequestDraftPR` (`code_review.sql`): records a protective draft
/// PR opened before slow Tier 2 PR gates run.
pub async fn set_push_request_draft_pr<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    pr_url: Option<&str>,
    pr_number: Option<i32>,
    pr_state: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE push_requests SET pr_url = $2, pr_number = $3, pr_state = $4
WHERE id = $1 AND state = 'staging'"#,
    )
    .bind(id)
    .bind(pr_url)
    .bind(pr_number)
    .bind(pr_state)
    .execute(db)
    .await?;
    Ok(())
}
