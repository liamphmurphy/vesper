//! Queries on the playgrounds tables, called by the runs and runner modules.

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
  error = NULL, error_log = '', stop_reason = '',
  -- A control-plane dispatch in flight keeps its claim: exactly one per playground.
  step = CASE WHEN playgrounds.step LIKE 'Dispatching:%' THEN playgrounds.step ELSE '' END,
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

/// Prefix of the `step` a control-plane dispatch holds while its Node Link request is in
/// flight (`Dispatching:<claim id>`). Nothing but the dispatch's own completion clears it, so a
/// newer action or spec change can never start a second concurrent dispatch.
const DISPATCH_STEP_LIKE: &str = "Dispatching:%";

/// Claims the next playground that needs a control-plane dispatch and returns it with its
/// claim in `step` and `updated_at`. A claim abandoned for 11 minutes is taken over.
pub async fn claim_dispatch<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Option<super::models::Playground>> {
    sqlx::query_as(
        r#"UPDATE playgrounds SET step = 'Dispatching:' || gen_random_uuid()::text, updated_at = now()
WHERE id = (SELECT id FROM playgrounds WHERE
    (step NOT LIKE $1 OR updated_at < now() - interval '11 minutes')
    AND (state = 'starting' OR action IS NOT NULL OR
      (state = 'running' AND last_used_at + idle_ttl_s * interval '1 second' < now()))
  ORDER BY updated_at, id LIMIT 1 FOR UPDATE SKIP LOCKED)
RETURNING id, workspace_id, user_id, chat_id, run_id, spec, state, action, stack, runner_id, port, idle_ttl_s, branch, step, error, error_log, stop_reason, started_at, data_reset_at, last_used_at, created_at, updated_at"#,
    )
    .bind(DISPATCH_STEP_LIKE)
    .fetch_optional(db)
    .await
}

/// What a finished dispatch wrote back (see [`complete_dispatch`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DispatchOutcome<'a> {
    /// `running`, `stopped` or `failed`.
    pub state: &'a str,
    pub node: Option<&'a str>,
    pub port: Option<i32>,
    pub error: Option<&'a str>,
    /// Empty keeps the row's branch.
    pub branch: &'a str,
    /// Used only when the row has no idle TTL of its own.
    pub default_idle_ttl_s: i32,
}

/// Stores a dispatch's result when nothing changed the row since `claimed` was returned by
/// [`claim_dispatch`]. When a Stop, restart or spec change landed meanwhile the result is
/// stale: it is dropped, only the claim is released so the newer request is picked up on the
/// next tick, and `false` is returned.
pub async fn complete_dispatch(
    db: &sqlx::PgPool,
    claimed: &super::models::Playground,
    o: &DispatchOutcome<'_>,
) -> sqlx::Result<bool> {
    let applied = sqlx::query(
        r#"UPDATE playgrounds SET state = $4, runner_id = $5, stack = $5, port = $6, error = $7,
  step = '', action = NULL, idle_ttl_s = COALESCE(idle_ttl_s, $8), updated_at = now(), error_log = '',
  stop_reason = CASE WHEN $4 = 'stopped' THEN CASE WHEN action = 'stop' THEN 'Stopped' ELSE 'Idle' END ELSE '' END,
  started_at = CASE WHEN $4 = 'running' AND action IS DISTINCT FROM 'reset' THEN now() ELSE started_at END,
  branch = CASE WHEN $9 <> '' THEN $9 ELSE branch END,
  data_reset_at = CASE WHEN $4 = 'running' THEN now() ELSE data_reset_at END,
  last_used_at = CASE WHEN $4 = 'running' THEN now() ELSE last_used_at END
WHERE id = $1 AND updated_at = $2 AND step = $3 AND workspace_id = $10"#,
    )
    .bind(claimed.id)
    .bind(claimed.updated_at)
    .bind(&claimed.step)
    .bind(o.state)
    .bind(o.node)
    .bind(o.port)
    .bind(o.error)
    .bind(o.default_idle_ttl_s)
    .bind(o.branch)
    .bind(claimed.workspace_id)
    .execute(db)
    .await?
    .rows_affected()
        > 0;
    if !applied {
        sqlx::query("UPDATE playgrounds SET step = '' WHERE id = $1 AND step = $2")
            .bind(claimed.id)
            .bind(&claimed.step)
            .execute(db)
            .await?;
    }
    Ok(applied)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::PgPool;
    use vesper_db::testdb;

    struct Env {
        _db: testdb::TestDb,
        pool: PgPool,
        ws: Uuid,
        me: Uuid,
        chat: Uuid,
    }

    async fn env() -> Option<Env> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };
        let pool = db.pool.clone();
        vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let me = vesper_db::identity::get_local_user(&pool)
            .await
            .unwrap()
            .unwrap();
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Agent', 'pg-agent') RETURNING id",
        )
        .bind(me.workspace_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Chat', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(me.workspace_id)
        .bind(me.id)
        .bind(agent)
        .fetch_one(&pool)
        .await
        .unwrap();
        Some(Env {
            _db: db,
            pool,
            ws: me.workspace_id,
            me: me.id,
            chat,
        })
    }

    impl Env {
        async fn start(&self) -> super::super::models::Playground {
            start_chat_playground(
                &self.pool,
                &StartChatPlaygroundParams {
                    workspace_id: self.ws,
                    user_id: self.me,
                    chat_id: self.chat,
                    run_id: None,
                    spec: json!({}),
                },
            )
            .await
            .unwrap()
            .unwrap()
        }

        async fn row(&self) -> super::super::models::Playground {
            get_chat_playground(&self.pool, self.chat, self.ws)
                .await
                .unwrap()
                .unwrap()
        }
    }

    fn running<'a>(ttl: i32) -> DispatchOutcome<'a> {
        DispatchOutcome {
            state: "running",
            node: Some("node-a"),
            port: Some(4000),
            error: None,
            branch: "",
            default_idle_ttl_s: ttl,
        }
    }

    #[tokio::test]
    async fn stop_during_a_dispatch_frees_the_claim_and_runs_next_without_a_second_dispatch() {
        let Some(e) = env().await else { return };
        e.start().await;
        let claimed = claim_dispatch(&e.pool).await.unwrap().unwrap();
        assert!(claimed.step.starts_with("Dispatching:"));
        // Exactly one dispatch in flight, even across an explicit restart or spec change.
        assert!(claim_dispatch(&e.pool).await.unwrap().is_none());
        e.start().await;
        assert!(e.row().await.step.starts_with("Dispatching:"));
        assert!(claim_dispatch(&e.pool).await.unwrap().is_none());

        // A Stop lands while the Start is still in flight (it needs a running row to apply).
        sqlx::query("UPDATE playgrounds SET state = 'running', runner_id = 'node-a' WHERE id = $1")
            .bind(claimed.id)
            .execute(&e.pool)
            .await
            .unwrap();
        request_playground_action(&e.pool, Some("stop"), e.chat, e.ws)
            .await
            .unwrap()
            .unwrap();
        assert!(claim_dispatch(&e.pool).await.unwrap().is_none());

        // The in-flight reply is stale: it is dropped but releases the claim at once.
        assert!(
            !complete_dispatch(&e.pool, &claimed, &running(900))
                .await
                .unwrap()
        );
        let row = e.row().await;
        assert_eq!(row.step, "");
        assert_eq!(row.action.as_deref(), Some("stop"));
        let next = claim_dispatch(&e.pool).await.unwrap().unwrap();
        assert_eq!(next.action.as_deref(), Some("stop"));
    }

    #[tokio::test]
    async fn completion_keeps_the_rows_own_idle_ttl() {
        let Some(e) = env().await else { return };
        e.start().await;
        sqlx::query("UPDATE playgrounds SET idle_ttl_s = 77 WHERE chat_id = $1")
            .bind(e.chat)
            .execute(&e.pool)
            .await
            .unwrap();
        let claimed = claim_dispatch(&e.pool).await.unwrap().unwrap();
        assert!(
            complete_dispatch(&e.pool, &claimed, &running(900))
                .await
                .unwrap()
        );
        let row = e.row().await;
        assert_eq!(row.state, "running");
        assert_eq!(row.step, "");
        assert_eq!(row.idle_ttl_s, Some(77));
    }

    #[tokio::test]
    async fn completion_sets_the_default_idle_ttl_only_when_the_row_has_none() {
        let Some(e) = env().await else { return };
        e.start().await;
        let claimed = claim_dispatch(&e.pool).await.unwrap().unwrap();
        assert!(
            complete_dispatch(&e.pool, &claimed, &running(900))
                .await
                .unwrap()
        );
        assert_eq!(e.row().await.idle_ttl_s, Some(900));
    }
}
