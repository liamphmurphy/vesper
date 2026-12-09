//! Port of the sqlc queries in `server/internal/store/queries/playgrounds.sql` the
//! runs and runner packages call.

use chrono::{DateTime, Utc};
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

/// `StartingPlaygrounds` (`playgrounds.sql`): playgrounds waiting for a runner, oldest first.
pub async fn starting_playgrounds<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<super::models::Playground>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at FROM playgrounds WHERE state = 'starting' AND runner_id IS NULL ORDER BY updated_at, id LIMIT 20"#,
    )
    .fetch_all(db)
    .await
}

/// `ClaimPlaygroundParams`: the parameters of [`claim_playground`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimPlaygroundParams {
    pub runner_id: Option<String>,
    pub stack: Option<String>,
    pub port: Option<i32>,
    pub idle_ttl_s: Option<i32>,
    pub id: Uuid,
}

/// `ClaimPlayground` (`playgrounds.sql`): a runner takes a waiting playground and its port.
pub async fn claim_playground<'e>(
    db: impl PgExecutor<'e>,
    p: &ClaimPlaygroundParams,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET runner_id = $1, stack = $2, port = $3, idle_ttl_s = $4, action = NULL, step = 'Starting', updated_at = now()
WHERE id = $5 AND state = 'starting' AND runner_id IS NULL
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
    .bind(p.runner_id.as_deref())
    .bind(p.stack.as_deref())
    .bind(p.port)
    .bind(p.idle_ttl_s)
    .bind(p.id)
    .fetch_optional(db)
    .await
}

/// `HeldPlaygrounds` (`playgrounds.sql`): what a runner process holds.
pub async fn held_playgrounds<'e>(
    db: impl PgExecutor<'e>,
    runner_id: Option<&str>,
) -> sqlx::Result<Vec<super::models::Playground>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at FROM playgrounds WHERE runner_id = $1 AND state IN ('starting', 'running') ORDER BY id"#,
    )
    .bind(runner_id)
    .fetch_all(db)
    .await
}

/// `SetPlaygroundStep` (`playgrounds.sql`).
pub async fn set_playground_step<'e>(
    db: impl PgExecutor<'e>,
    step: &str,
    id: Uuid,
    runner_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET step = $1, updated_at = now()
WHERE id = $2 AND runner_id = $3 AND state IN ('starting', 'running')"#,
    )
    .bind(step)
    .bind(id)
    .bind(runner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `SetPlaygroundRunning` (`playgrounds.sql`).
pub async fn set_playground_running<'e>(
    db: impl PgExecutor<'e>,
    branch: &str,
    id: Uuid,
    runner_id: Option<&str>,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET state = 'running', step = '', branch = $1, started_at = now(), data_reset_at = now(), last_used_at = now(), updated_at = now()
WHERE id = $2 AND runner_id = $3 AND state IN ('starting', 'running')
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
    .bind(branch)
    .bind(id)
    .bind(runner_id)
    .fetch_optional(db)
    .await
}

/// `SetPlaygroundDataReset` (`playgrounds.sql`).
pub async fn set_playground_data_reset<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    runner_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET step = '', data_reset_at = now(), updated_at = now()
WHERE id = $1 AND runner_id = $2 AND state = 'running'"#,
    )
    .bind(id)
    .bind(runner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `ClearPlaygroundAction` (`playgrounds.sql`).
pub async fn clear_playground_action<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    runner_id: Option<&str>,
    action: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET action = NULL, updated_at = now()
WHERE id = $1 AND runner_id = $2 AND action = $3"#,
    )
    .bind(id)
    .bind(runner_id)
    .bind(action)
    .execute(db)
    .await?;
    Ok(())
}

/// `FailPlaygroundParams`: the parameters of [`fail_playground`].
#[derive(Debug, Clone, PartialEq)]
pub struct FailPlaygroundParams {
    pub error: Option<String>,
    pub error_log: String,
    pub id: Uuid,
    pub runner_id: Option<String>,
}

/// `FailPlayground` (`playgrounds.sql`).
pub async fn fail_playground<'e>(
    db: impl PgExecutor<'e>,
    p: &FailPlaygroundParams,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET state = 'failed', error = $1, error_log = $2, step = '',
  runner_id = NULL, port = NULL, action = NULL, updated_at = now()
WHERE id = $3 AND runner_id = $4 AND state IN ('starting', 'running')"#,
    )
    .bind(p.error.as_deref())
    .bind(&p.error_log)
    .bind(p.id)
    .bind(p.runner_id.as_deref())
    .execute(db)
    .await?;
    Ok(())
}

/// `StopPlayground` (`playgrounds.sql`).
pub async fn stop_playground<'e>(
    db: impl PgExecutor<'e>,
    reason: &str,
    id: Uuid,
    runner_id: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET state = 'stopped', stop_reason = $1, step = '',
  runner_id = NULL, port = NULL, action = NULL, updated_at = now()
WHERE id = $2 AND runner_id = $3 AND state IN ('starting', 'running')"#,
    )
    .bind(reason)
    .bind(id)
    .bind(runner_id)
    .execute(db)
    .await?;
    Ok(())
}

/// `StopStackPlaygrounds` (`playgrounds.sql`).
pub async fn stop_stack_playgrounds<'e>(
    db: impl PgExecutor<'e>,
    reason: &str,
    stack: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET state = 'stopped', stop_reason = $1, step = '',
  runner_id = NULL, port = NULL, action = NULL, updated_at = now()
WHERE stack = $2 AND state IN ('starting', 'running')"#,
    )
    .bind(reason)
    .bind(stack)
    .execute(db)
    .await?;
    Ok(())
}

/// `TouchPlaygrounds` (`playgrounds.sql`).
pub async fn touch_playgrounds<'e>(
    db: impl PgExecutor<'e>,
    used_at: Option<DateTime<Utc>>,
    ids: &[Uuid],
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET last_used_at = $1
WHERE id = ANY($2::uuid[]) AND (last_used_at IS NULL OR last_used_at < $1)"#,
    )
    .bind(used_at)
    .bind(ids)
    .execute(db)
    .await?;
    Ok(())
}

/// `PlaygroundsForRun` (`playgrounds.sql`).
pub async fn playgrounds_for_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Option<Uuid>,
) -> sqlx::Result<Vec<super::models::Playground>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at FROM playgrounds WHERE run_id = $1 AND state IN ('starting', 'running')"#,
    )
    .bind(run_id)
    .fetch_all(db)
    .await
}

/// `RefusePlayground` (`playgrounds.sql`).
pub async fn refuse_playground<'e>(
    db: impl PgExecutor<'e>,
    error: Option<&str>,
    id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"UPDATE playgrounds SET state = 'failed', error = $1, step = '', updated_at = now()
WHERE id = $2 AND state = 'starting' AND runner_id IS NULL"#,
    )
    .bind(error)
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// `RecentPlaygroundImages` (`playgrounds.sql`).
pub async fn recent_playground_images<'e>(
    db: impl PgExecutor<'e>,
    stack: &str,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT (s ->> 'image')::text AS image
FROM playgrounds p,
  jsonb_array_elements(CASE WHEN jsonb_typeof(p.spec -> 'services') = 'array' THEN p.spec -> 'services' ELSE '[]'::jsonb END) s
WHERE p.stack = $1::text AND p.updated_at > now() - interval '30 days' AND coalesce(s ->> 'image', '') <> ''
ORDER BY image
LIMIT 20"#,
    )
    .bind(stack)
    .fetch_all(db)
    .await
}
