//! Port of the sqlc queries in `server/internal/store/queries/playgrounds.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

// @port:learning

// @port:media

// @port:chatmisc

use sqlx::PgExecutor;
use uuid::Uuid;

/// `GetChatPlayground` (`playgrounds.sql`).
pub async fn get_chat_playground<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at FROM playgrounds WHERE chat_id = $1 AND workspace_id = $2"#,
    )
        .bind(chat_id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// `StartChatPlaygroundParams`: the parameters of [`start_chat_playground`].
#[derive(Debug, Clone, PartialEq)]
pub struct StartChatPlaygroundParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub run_id: Option<Uuid>,
    pub spec: serde_json::Value,
}

/// `StartChatPlayground` (`playgrounds.sql`).
pub async fn start_chat_playground<'e>(
    db: impl PgExecutor<'e>,
    p: &StartChatPlaygroundParams,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"INSERT INTO playgrounds (workspace_id, user_id, chat_id, run_id, spec)
VALUES ($1, $2, $3, $4, $5)
ON CONFLICT (chat_id) DO UPDATE SET
  spec = excluded.spec,
  user_id = excluded.user_id,
  run_id = CASE WHEN playgrounds.state IN ('starting', 'running') THEN playgrounds.run_id ELSE excluded.run_id END,
  action = CASE WHEN playgrounds.state IN ('starting', 'running') THEN 'restart' ELSE NULL END,
  state = CASE WHEN playgrounds.state IN ('starting', 'running') THEN playgrounds.state ELSE 'starting' END,
  error = NULL, error_log = '', stop_reason = '', step = '',
  updated_at = now()
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.chat_id)
        .bind(p.run_id)
        .bind(&p.spec)
        .fetch_optional(db)
        .await
}

/// `SavePlaygroundSpec` (`playgrounds.sql`).
pub async fn save_playground_spec<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
    spec: &serde_json::Value,
    chat_id: Option<Uuid>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO playground_specs (workspace_id, repo, spec, saved_from_chat_id)
VALUES ($1, $2, $3, $4)
ON CONFLICT (workspace_id, repo) DO UPDATE SET spec = excluded.spec, saved_from_chat_id = excluded.saved_from_chat_id, updated_at = now()"#,
    )
        .bind(workspace_id)
        .bind(repo)
        .bind(spec)
        .bind(chat_id)
        .execute(db)
        .await?;
    Ok(())
}

/// `GetPlaygroundSpec` (`playgrounds.sql`).
pub async fn get_playground_spec<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    repo: &str,
) -> sqlx::Result<Option<super::models::PlaygroundSpec>> {
    sqlx::query_as(
        r#"SELECT workspace_id, repo, spec, saved_from_chat_id, updated_at FROM playground_specs WHERE workspace_id = $1 AND repo = $2"#,
    )
        .bind(workspace_id)
        .bind(repo)
        .fetch_optional(db)
        .await
}

/// `SetPlaygroundSpec` (`playgrounds.sql`).
pub async fn set_playground_spec<'e>(
    db: impl PgExecutor<'e>,
    spec: &serde_json::Value,
    id: Uuid,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET spec = $1, updated_at = now()
WHERE id = $2
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
        .bind(spec)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// `RequestPlaygroundAction` (`playgrounds.sql`).
pub async fn request_playground_action<'e>(
    db: impl PgExecutor<'e>,
    action: Option<&str>,
    chat_id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET action = $1, updated_at = now()
WHERE chat_id = $2 AND workspace_id = $3
  AND CASE $1::text
    WHEN 'stop' THEN state IN ('starting', 'running')
    WHEN 'reset' THEN state = 'running' AND action IS NULL
    ELSE false END
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
        .bind(action)
        .bind(chat_id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

/// `RestartStoppedPlayground` (`playgrounds.sql`).
pub async fn restart_stopped_playground<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
    chat_id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET state = 'starting', run_id = $1, error = NULL, error_log = '', stop_reason = '', step = '', updated_at = now()
WHERE chat_id = $2 AND workspace_id = $3 AND state IN ('stopped', 'failed')
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
        .bind(run_id)
        .bind(chat_id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}
