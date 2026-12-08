//! Port of the sqlc queries in `server/internal/store/queries/chat_dev_sessions.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

use super::models::ChatDevSession;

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
