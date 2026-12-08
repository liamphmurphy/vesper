//! Database tests for the `runner.sql` port: every query runs at least once
//! against a migrated database.

use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    ws: Uuid,
    me: Uuid,
    agent: Uuid,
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
    let ws = me.workspace_id;
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Runner Agent', 'runner-agent') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    Some(Env {
        _db: db,
        pool,
        ws,
        me: me.id,
        agent,
    })
}

impl Env {
    async fn run(&self, state: &str, purpose: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
             VALUES ($1, $2, 'managed', $3, '{}'::jsonb, 'codex', 'test', $4) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.agent)
        .bind(state)
        .bind(purpose)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn turn(&self, run: Uuid, seq: i32, status: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status)
             VALUES ($1, $2, 'comment', 'hi', $3) RETURNING id",
        )
        .bind(run)
        .bind(seq)
        .bind(status)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn chat(&self, space: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, space_id)
             VALUES ($1, 'Chat', $2, $3, 'codex', 'test', $4) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(self.agent)
        .bind(space)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn runners_heartbeat_and_workspace_settings() {
    let Some(e) = env().await else { return };
    let db = &e.pool;

    let mut hb = HeartbeatParams {
        id: "r1".into(),
        backend: "fake".into(),
        max_concurrent: 4,
        running: 0,
        version: "v1".into(),
        host_workspaces_dir: "/tmp/ws".into(),
        cache_stats: None,
    };
    heartbeat(db, &hb).await.unwrap();
    let live = live_runners(db).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].cache_stats, json!({}));
    hb.cache_stats = Some(json!({"hits": 2}));
    hb.running = 1;
    heartbeat(db, &hb).await.unwrap();
    hb.cache_stats = None;
    heartbeat(db, &hb).await.unwrap();
    let live = live_runners(db).await.unwrap();
    assert_eq!(live[0].running, 1);
    assert_eq!(live[0].cache_stats, json!({"hits": 2}));

    assert_eq!(runner_slot_limit(db, "r1").await.unwrap(), Some(None));
    set_runner_slot_limit(db, Some(3)).await.unwrap();
    assert_eq!(runner_slot_limit(db, "r1").await.unwrap(), Some(Some(3)));
    assert_eq!(runner_slot_limit(db, "nope").await.unwrap(), None);
    delete_runner(db, "r1").await.unwrap();
    assert!(live_runners(db).await.unwrap().is_empty());

    assert_eq!(host_folder_workspaces(db, e.ws).await.unwrap(), Some(false));
    set_host_folder_workspaces(db, e.ws, true).await.unwrap();
    assert_eq!(host_folder_workspaces(db, e.ws).await.unwrap(), Some(true));
    assert_eq!(host_folder_workspaces(db, Uuid::nil()).await.unwrap(), None);

    assert_eq!(
        workspace_image_engine(db, e.ws).await.unwrap().as_deref(),
        Some("auto")
    );
    set_workspace_image_engine(db, e.ws, "codex").await.unwrap();
    assert_eq!(
        workspace_image_engine(db, e.ws).await.unwrap().as_deref(),
        Some("codex")
    );

    assert_eq!(
        workspace_default_auto_rollover(db, e.ws).await.unwrap(),
        Some(None)
    );
    set_workspace_default_auto_rollover(db, e.ws, Some(150_000))
        .await
        .unwrap();
    assert_eq!(
        workspace_default_auto_rollover(db, e.ws).await.unwrap(),
        Some(Some(150_000))
    );

    set_workspace_runner_settings(
        db,
        &SetWorkspaceRunnerSettingsParams {
            id: e.ws,
            host_folder_workspaces: None,
            max_concurrent_subagents: Some(5),
            subagent_tier_routing: Some(true),
            subagent_tier_models: Some(json!({"fast": "haiku"})),
        },
    )
    .await
    .unwrap();
    let s = workspace_runner_settings(db, e.ws).await.unwrap().unwrap();
    assert_eq!(
        s,
        WorkspaceRunnerSettingsRow {
            host_folder_workspaces: true,
            max_concurrent_subagents: 5,
            subagent_tier_routing: true,
            subagent_tier_models: json!({"fast": "haiku"}),
            default_auto_rollover_tokens: Some(150_000),
        }
    );

    sqlx::query(
        "INSERT INTO secrets (workspace_id, name, grants_scope, nonce, ciphertext)
         VALUES ($1, 'env:b', NULL, '\\x00', '\\x00'), ($1, 'env:a', 'repo', '\\x00', '\\x00')",
    )
    .bind(e.ws)
    .execute(db)
    .await
    .unwrap();
    let secrets = secrets_for_run(db, e.ws).await.unwrap();
    let names: Vec<_> = secrets
        .iter()
        .map(|s| (s.name.as_str(), s.grants_scope.as_deref()))
        .collect();
    assert_eq!(names, [("env:a", Some("repo")), ("env:b", None)]);
}

#[tokio::test]
async fn queue_turns_and_leases() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    let now = Utc::now();
    let later = now + Duration::minutes(5);

    let run = e.run("queued", "workflow").await;
    assert_eq!(queued_runs_count(db).await.unwrap(), 1);
    let token = Uuid::now_v7();
    let claimed = claim_queued_run(db, Some("r1"), Some(token), Some(later))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, run);
    assert_eq!(claimed.state, "starting");
    assert_eq!(claimed.runner_id.as_deref(), Some("r1"));
    assert!(
        claim_queued_run(db, Some("r1"), Some(token), Some(later))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(queued_runs_count(db).await.unwrap(), 0);
    // Every purpose the schema allows is excluded from the Runs nav count.
    assert_eq!(live_work_runs_count(db).await.unwrap(), 0);

    assert!(owns_run_execution(db, run, Some(token)).await.unwrap());
    let renewed = renew_setup_execution(db, Some(later), run, Some(token))
        .await
        .unwrap();
    assert!(matches!(renewed, Some(Some(_))));
    assert_eq!(
        renew_setup_execution(db, Some(later), run, Some(Uuid::now_v7()))
            .await
            .unwrap(),
        None
    );
    release_setup_execution(db, run, Some(token)).await.unwrap();
    assert!(!owns_run_execution(db, run, Some(token)).await.unwrap());

    // The released lease has expired, so the run goes back to the queue.
    requeue_starting(db, Some("r2")).await.unwrap();
    let r = lock_run_no_wait(db, run).await.unwrap().unwrap();
    assert_eq!(r.state, "queued");
    assert_eq!(r.execution_token, None);
    assert!(lock_run_no_wait(db, Uuid::nil()).await.unwrap().is_none());

    sqlx::query("UPDATE runs SET state = 'running' WHERE id = $1")
        .bind(run)
        .execute(db)
        .await
        .unwrap();
    let t1 = e.turn(run, 1, "pending").await;
    assert!(has_pending_turn(db, run).await.unwrap());
    let tt = Uuid::now_v7();
    let turn = claim_pending_turn(db, Some(tt), Some(later))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(turn.id, t1);
    assert_eq!(turn.status, "running");
    assert!(!has_pending_turn(db, run).await.unwrap());
    assert!(
        claim_pending_turn(db, Some(tt), Some(later))
            .await
            .unwrap()
            .is_none()
    );
    assert!(owns_run_execution(db, run, Some(tt)).await.unwrap());
    assert!(matches!(
        renew_turn_execution(db, Some(later), t1, Some(tt))
            .await
            .unwrap(),
        Some(Some(_))
    ));
    assert_eq!(lock_turn(db, t1).await.unwrap().unwrap().id, t1);
    release_turn_execution(db, t1, Some(tt)).await.unwrap();
    assert!(
        renew_turn_execution(db, Some(later), t1, Some(tt))
            .await
            .unwrap()
            .is_none()
    );

    // An expired turn lease runs again.
    requeue_interrupted(db, Some("r1")).await.unwrap();
    let t = get_turn(db, t1).await.unwrap().unwrap();
    assert_eq!(t.status, "pending");
    assert_eq!(t.execution_token, None);
    assert!(get_turn(db, Uuid::nil()).await.unwrap().is_none());

    claim_pending_turn(db, Some(tt), Some(later))
        .await
        .unwrap()
        .unwrap();
    finish_turn(
        db,
        t1,
        Some(0),
        Some("logs/t1"),
        &json!({"explore_output_bytes": 10, "shell_output_bytes": 20}),
    )
    .await
    .unwrap();
    let t = get_turn(db, t1).await.unwrap().unwrap();
    assert_eq!(
        (t.status.as_str(), t.exit_code, t.log_key.as_deref()),
        ("done", Some(0), Some("logs/t1"))
    );
    assert_eq!(
        run_tool_output_bytes(db, run).await.unwrap(),
        RunToolOutputBytesRow {
            explore_output_bytes: 10,
            shell_output_bytes: 20,
            other_output_bytes: 0,
        }
    );
    let active = run_active_seconds(db, run).await.unwrap();
    assert_eq!(active.turns, 1);
    assert!(active.seconds >= 0.0);

    let t2 = e.turn(run, 2, "pending").await;
    drop_pending_turns(db, run).await.unwrap();
    assert_eq!(get_turn(db, t2).await.unwrap().unwrap().status, "done");

    // Still leased: not stranded until the turn's lease is released.
    assert!(stranded_runs(db, Some("r1")).await.unwrap().is_empty());
    release_turn_execution(db, t1, Some(tt)).await.unwrap();
    assert_eq!(stranded_runs(db, Some("r1")).await.unwrap(), [run]);
}

#[tokio::test]
async fn holds_and_run_bookkeeping() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    let run = e.run("running", "research").await;

    let held = hold_run(db, Some(Utc::now() + Duration::hours(1)), true, run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.state, "waiting_for_quota");
    assert_eq!(held.hold_attempts, 1);
    assert!(held.hold_started_at.is_some());
    let cutoff = Utc::now() - Duration::hours(1);
    assert!(due_held_runs(db, cutoff).await.unwrap().is_empty());
    request_hold_resume(db, run).await.unwrap();
    assert_eq!(due_held_runs(db, cutoff).await.unwrap(), [run]);
    clear_run_hold(db, run).await.unwrap();
    let r = lock_run_no_wait(db, run).await.unwrap().unwrap();
    assert_eq!((r.hold_attempts, r.hold_started_at), (0, None));
    assert!(
        hold_run(db, None, false, Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );

    set_idle_turns(db, run, 2).await.unwrap();
    set_run_checkpoint_error(db, Some("push failed"), run)
        .await
        .unwrap();
    assert_eq!(
        lock_run_no_wait(db, run)
            .await
            .unwrap()
            .unwrap()
            .checkpoint_error
            .as_deref(),
        Some("push failed")
    );
    set_run_checkpoint(db, Some("vesper/ckpt"), run)
        .await
        .unwrap();
    set_run_context_tokens(db, run, 42_000).await.unwrap();
    set_run_cost(db, run, Some("harness")).await.unwrap();
    set_run_dispatcher(db, run, Some(e.me)).await.unwrap();
    set_run_report(db, run, Some("all done")).await.unwrap();
    set_run_rollover_requested(db, run, true).await.unwrap();
    set_run_session(db, run, Some("sess-1")).await.unwrap();
    set_run_workspace(db, run, Some("vol-1")).await.unwrap();
    set_run_workspace_host_path(db, run, Some("/host/run"))
        .await
        .unwrap();
    let r = lock_run_no_wait(db, run).await.unwrap().unwrap();
    assert_eq!(r.idle_turns, 2);
    assert_eq!(r.checkpoint_branch.as_deref(), Some("vesper/ckpt"));
    assert!(r.checkpoint_at.is_some());
    assert_eq!(r.checkpoint_error, None);
    assert_eq!(r.cost_source.as_deref(), Some("harness"));
    assert_eq!(r.dispatched_by_user_id, Some(e.me));
    assert_eq!(r.report.as_deref(), Some("all done"));
    assert!(r.rollover_requested);
    assert_eq!(r.harness_session_id.as_deref(), Some("sess-1"));

    assert_eq!(
        run_context_tokens(db, &[run, Uuid::nil()]).await.unwrap(),
        [RunContextTokensRow {
            id: run,
            context_tokens: 42_000
        }]
    );
    assert_eq!(
        run_workspace_host_paths(db, &[run]).await.unwrap(),
        [RunWorkspaceHostPathsRow {
            id: run,
            path: "/host/run".into()
        }]
    );

    assert!(ended_runs_with_workspace(db, &[]).await.unwrap().is_empty());
    sqlx::query("UPDATE runs SET state = 'completed' WHERE id = $1")
        .bind(run)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(ended_runs_with_workspace(db, &[]).await.unwrap(), [run]);
    assert!(
        ended_runs_with_workspace(db, &[run])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn chats_push_requests_and_environments() {
    let Some(e) = env().await else { return };
    let db = &e.pool;

    // A paused chat run with no lease and no owner is abandoned.
    let paused = e.run("paused", "chat").await;
    let chat = e.chat(None).await;
    sqlx::query("UPDATE chat_sessions SET current_run_id = $2 WHERE id = $1")
        .bind(chat)
        .bind(paused)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        abandoned_chat_cancellations(db, Some("r1")).await.unwrap(),
        [RunWorkspaceRow {
            id: paused,
            workspace_id: e.ws
        }]
    );

    let waiting = e.run("waiting", "chat").await;
    let cutoff = Utc::now() + Duration::minutes(1);
    assert_eq!(
        idle_chat_runs(db, cutoff).await.unwrap(),
        [RunWorkspaceRow {
            id: waiting,
            workspace_id: e.ws
        }]
    );
    assert!(
        idle_chat_runs(db, Utc::now() - Duration::hours(1))
            .await
            .unwrap()
            .is_empty()
    );

    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Space') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(db)
    .await
    .unwrap();
    let space_chat = e.chat(Some(space)).await;
    let pr: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url, pr_number)
         VALUES ($1, $2, $3, $4, 'https://example.com/r.git', 'feat', 'Feat', 'pushed', 'https://example.com/pr/7', 7)
         RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(space_chat)
    .bind(e.agent)
    .fetch_one(db)
    .await
    .unwrap();
    let open = push_requests_with_open_prs(db, 60).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].id, open[0].chat_id, open[0].pr_number),
        (pr, space_chat, Some(7))
    );
    touch_push_request_pr_sync(db, pr).await.unwrap();
    assert!(
        push_requests_with_open_prs(db, 60)
            .await
            .unwrap()
            .is_empty()
    );
    let in_space = space_push_requests_with_open_prs(db, Some(space), e.ws, e.me)
        .await
        .unwrap();
    assert_eq!(in_space.len(), 1);
    assert_eq!(in_space[0].id, pr);
    update_push_request_pr_sync(db, pr, Some("merged"))
        .await
        .unwrap();
    assert!(
        space_push_requests_with_open_prs(db, Some(space), e.ws, e.me)
            .await
            .unwrap()
            .is_empty()
    );

    let other = e.run("completed", "workflow").await;
    for (run, runner) in [(paused, "r1"), (other, "r2"), (other, "r2")] {
        sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'lifecycle', $2)")
            .bind(run)
            .bind(json!({"state": "environment_snapshot", "runner_id": runner}))
            .execute(db)
            .await
            .unwrap();
    }
    let envs = runner_environments(db, e.ws, None).await.unwrap();
    let mut runners: Vec<_> = envs.iter().map(|r| r.runner_id.as_str()).collect();
    runners.sort_unstable();
    assert_eq!(runners, ["r1", "r2"]);
    let one = runner_environments(db, e.ws, Some(paused)).await.unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!((one[0].run_id, one[0].runner_id.as_str()), (paused, "r1"));
}
