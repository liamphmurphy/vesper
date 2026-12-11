//! Port of the sqlc queries in `server/internal/store/queries/chat_dev_sessions.sql` the
//! runs and runner packages call.

use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::ChatDevSession;

/// The columns of a `chat_dev_sessions` row, in table order.
const COLUMNS: &str = "chat_id, workspace_id, user_id, run_id, runner_id, stack, repo_url, repo_dir, branch, state, action, action_payload, port, base_sha, checkpoint_seq, edited_files, last_handoff_diff, last_handoff_at, step, error, updated_at";

/// The columns of a `chat_dev_sessions` row qualified with alias `s`.
const COLUMNS_S: &str = "s.chat_id, s.workspace_id, s.user_id, s.run_id, s.runner_id, s.stack, s.repo_url, s.repo_dir, s.branch, s.state, s.action, s.action_payload, s.port, s.base_sha, s.checkpoint_seq, s.edited_files, s.last_handoff_diff, s.last_handoff_at, s.step, s.error, s.updated_at";

/// `GetChatDevSession` (`chat_dev_sessions.sql`).
pub async fn get_chat_dev_session<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Option<ChatDevSession>> {
    sqlx::query_as(
        r#"SELECT chat_id, workspace_id, user_id, run_id, runner_id, stack, repo_url, repo_dir, branch, state, action, action_payload, port, base_sha, checkpoint_seq, edited_files, last_handoff_diff, last_handoff_at, step, error, updated_at FROM chat_dev_sessions WHERE chat_id = $1"#,
    )
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// `UpsertChatDevSessionAction`'s parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct UpsertChatDevSessionActionParams {
    pub chat_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub run_id: Option<Uuid>,
    pub repo_url: String,
    pub repo_dir: String,
    pub branch: String,
    pub state: String,
    pub action: Option<String>,
    pub action_payload: serde_json::Value,
    pub step: Option<String>,
}

/// `UpsertChatDevSessionAction` (`chat_dev_sessions.sql`).
pub async fn upsert_chat_dev_session_action<'e>(
    db: impl PgExecutor<'e>,
    p: &UpsertChatDevSessionActionParams,
) -> sqlx::Result<Option<ChatDevSession>> {
    sqlx::query_as(
        r#"INSERT INTO chat_dev_sessions (
  chat_id, workspace_id, user_id, run_id, repo_url, repo_dir, branch,
  state, action, action_payload, step, error, updated_at
)
VALUES (
  $1, $2, $3, $4, $5, $6, $7,
  $8, $9, $10, $11, NULL, now()
)
ON CONFLICT (chat_id) DO UPDATE SET
  run_id = COALESCE(EXCLUDED.run_id, chat_dev_sessions.run_id),
  repo_url = CASE WHEN EXCLUDED.repo_url <> '' THEN EXCLUDED.repo_url ELSE chat_dev_sessions.repo_url END,
  repo_dir = CASE WHEN EXCLUDED.repo_dir <> '' THEN EXCLUDED.repo_dir ELSE chat_dev_sessions.repo_dir END,
  branch = CASE WHEN EXCLUDED.branch <> '' THEN EXCLUDED.branch ELSE chat_dev_sessions.branch END,
  state = EXCLUDED.state,
  action = EXCLUDED.action,
  action_payload = EXCLUDED.action_payload,
  step = EXCLUDED.step,
  error = NULL,
  updated_at = now()
RETURNING chat_id, workspace_id, user_id, run_id, runner_id, stack, repo_url, repo_dir, branch, state, action, action_payload, port, base_sha, checkpoint_seq, edited_files, last_handoff_diff, last_handoff_at, step, error, updated_at"#,
    )
    .bind(p.chat_id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.run_id)
    .bind(&p.repo_url)
    .bind(&p.repo_dir)
    .bind(&p.branch)
    .bind(&p.state)
    .bind(&p.action)
    .bind(&p.action_payload)
    .bind(&p.step)
    .fetch_optional(db)
    .await
}

/// Result row of [`claim_chat_dev_session_action`] (Go `store.ClaimChatDevSessionActionRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ClaimChatDevSessionActionRow {
    pub chat_id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub run_id: Option<Uuid>,
    pub runner_id: Option<String>,
    pub stack: Option<String>,
    pub repo_url: String,
    pub repo_dir: String,
    pub branch: String,
    pub state: String,
    pub action: Option<String>,
    pub action_payload: serde_json::Value,
    pub port: Option<i32>,
    pub base_sha: String,
    pub checkpoint_seq: i32,
    pub edited_files: serde_json::Value,
    pub last_handoff_diff: String,
    pub last_handoff_at: Option<DateTime<Utc>>,
    pub step: Option<String>,
    pub error: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub claimed_action: Option<String>,
}

/// `ClaimChatDevSessionAction` (`chat_dev_sessions.sql`).
pub async fn claim_chat_dev_session_action<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
    stack: Option<&str>,
) -> sqlx::Result<Option<ClaimChatDevSessionActionRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"WITH claimed AS (
  SELECT chat_id, action AS claimed_action
  FROM chat_dev_sessions
  WHERE action IS NOT NULL
  ORDER BY updated_at
  LIMIT 1
  FOR UPDATE SKIP LOCKED
)
UPDATE chat_dev_sessions s
SET action = NULL,
    runner_id = $1,
    stack = COALESCE($2, s.stack),
    updated_at = now()
FROM claimed
WHERE s.chat_id = claimed.chat_id
RETURNING {COLUMNS_S}, claimed.claimed_action"#
    )))
    .bind(runner_id)
    .bind(stack)
    .fetch_optional(db)
    .await
}

/// `UpdateChatDevSessionState`'s parameters.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UpdateChatDevSessionStateParams {
    pub chat_id: Uuid,
    pub state: String,
    pub port: Option<i32>,
    pub base_sha: String,
    pub branch: String,
    pub inc_checkpoint: bool,
    pub edited_files: Option<serde_json::Value>,
    pub last_handoff_diff: Option<String>,
    pub mark_handoff: bool,
    pub step: Option<String>,
    pub error: Option<String>,
}

/// `UpdateChatDevSessionState` (`chat_dev_sessions.sql`).
pub async fn update_chat_dev_session_state<'e>(
    db: impl PgExecutor<'e>,
    p: &UpdateChatDevSessionStateParams,
) -> sqlx::Result<Option<ChatDevSession>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"UPDATE chat_dev_sessions
SET state = $2,
    port = $3,
    base_sha = COALESCE(NULLIF($4::text, ''), base_sha),
    branch = COALESCE(NULLIF($5::text, ''), branch),
    checkpoint_seq = CASE WHEN $6::boolean THEN checkpoint_seq + 1 ELSE checkpoint_seq END,
    edited_files = COALESCE($7::jsonb, edited_files),
    last_handoff_diff = COALESCE($8::text, last_handoff_diff),
    last_handoff_at = CASE WHEN $9::boolean THEN now() ELSE last_handoff_at END,
    step = $10,
    error = $11,
    updated_at = now()
WHERE chat_id = $1
RETURNING {COLUMNS}"#
    )))
    .bind(p.chat_id)
    .bind(&p.state)
    .bind(p.port)
    .bind(&p.base_sha)
    .bind(&p.branch)
    .bind(p.inc_checkpoint)
    .bind(&p.edited_files)
    .bind(&p.last_handoff_diff)
    .bind(p.mark_handoff)
    .bind(&p.step)
    .bind(&p.error)
    .fetch_optional(db)
    .await
}

/// `UpdateChatDevSessionEdits` (`chat_dev_sessions.sql`).
pub async fn update_chat_dev_session_edits<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    edited_files: &serde_json::Value,
    branch: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_dev_sessions
SET edited_files = $2,
    branch = COALESCE(NULLIF($3::text, ''), branch),
    updated_at = now()
WHERE chat_id = $1 AND state = 'attached'"#,
    )
    .bind(chat_id)
    .bind(edited_files)
    .bind(branch)
    .execute(db)
    .await?;
    Ok(())
}

/// `ListAttachedChatDevSessions` (`chat_dev_sessions.sql`).
pub async fn list_attached_chat_dev_sessions<'e>(
    db: impl PgExecutor<'e>,
    stack: Option<&str>,
) -> sqlx::Result<Vec<ChatDevSession>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT {COLUMNS} FROM chat_dev_sessions
WHERE state = 'attached' AND ($1::text IS NULL OR stack = $1::text)
ORDER BY updated_at"#
    )))
    .bind(stack)
    .fetch_all(db)
    .await
}

/// `StopStackChatDevSessions` (`chat_dev_sessions.sql`).
pub async fn stop_stack_chat_dev_sessions<'e>(
    db: impl PgExecutor<'e>,
    stack: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE chat_dev_sessions
SET state = 'stopped', port = NULL, action = NULL, step = NULL, updated_at = now()
WHERE stack = $1 AND state IN ('attaching', 'attached', 'handing_back')"#,
    )
    .bind(stack)
    .execute(db)
    .await?;
    Ok(())
}
