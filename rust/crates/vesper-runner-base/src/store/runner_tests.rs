//! Database tests for the `runner.sql` port: every query runs at least once
//! against a migrated database.

use super::*;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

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

    assert_eq!(host_folder_workspaces(db, e.ws).await.unwrap(), Some(false));
    sqlx::query("UPDATE workspaces SET host_folder_workspaces = true WHERE id = $1")
        .bind(e.ws)
        .execute(db)
        .await
        .unwrap();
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
    // Every purpose the schema allows is excluded from the Runs nav count.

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
    let turn = claim_pending_turn(db, Some("r1"), Some(tt), Some(later))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(turn.id, t1);
    assert_eq!(turn.status, "running");
    assert!(!has_pending_turn(db, run).await.unwrap());
    assert!(
        claim_pending_turn(db, Some("r1"), Some(tt), Some(later))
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

    claim_pending_turn(db, Some("r1"), Some(tt), Some(later))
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
    set_run_dispatcher(db, run, Some(e.me)).await.unwrap();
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
    assert_eq!(r.dispatched_by_user_id, Some(e.me));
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

    // Node Link runs never set `workspace_volume`; `run_workspace_host_paths`
    // must still return `workspace_host_path` until cleanup clears it.
    set_run_workspace(db, run, None).await.unwrap();
    assert_eq!(
        run_workspace_host_paths(db, &[run]).await.unwrap(),
        [RunWorkspaceHostPathsRow {
            id: run,
            path: "/host/run".into()
        }]
    );
    set_run_workspace_host_path(db, run, None).await.unwrap();
    assert!(
        run_workspace_host_paths(db, &[run])
            .await
            .unwrap()
            .is_empty()
    );
    // Restore for the ended_runs_with_workspace assertions below.
    set_run_workspace(db, run, Some("vol-1")).await.unwrap();
    set_run_workspace_host_path(db, run, Some("/host/run"))
        .await
        .unwrap();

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

    // A checkpoint too large to save isn't retried until the chat has another
    // turn: the same work would fail the same way every sweep.
    set_run_checkpoint_error(
        db,
        Some("checkpoint too large: the unsaved work is over 256 MiB"),
        run,
    )
    .await
    .unwrap();
    crate::store::runs::add_run_event(
        db,
        run,
        "lifecycle",
        &json!({"state": "checkpoint_failed", "reason": "checkpoint too large: …"}),
    )
    .await
    .unwrap();
    assert!(ended_runs_with_workspace(db, &[]).await.unwrap().is_empty());
    crate::store::runs::start_turn(db, run, "comment", "carry on", None)
        .await
        .unwrap();
    assert_eq!(ended_runs_with_workspace(db, &[]).await.unwrap(), [run]);
    // Other checkpoint failures keep being retried.
    set_run_checkpoint_error(db, Some("push failed"), run)
        .await
        .unwrap();
    assert_eq!(ended_runs_with_workspace(db, &[]).await.unwrap(), [run]);

    // A workspace kept for files no checkpoint can save waits for a turn, but
    // one kept only for an ext4 disk's `lost+found` is swept again.
    let kept = |files: serde_json::Value| async move {
        crate::store::runs::add_run_event(
            db,
            run,
            "lifecycle",
            &json!({"state": "workspace_kept", "files": files, "path": "/workspace"}),
        )
        .await
        .unwrap();
    };
    kept(json!(["lost+found"])).await;
    assert_eq!(ended_runs_with_workspace(db, &[]).await.unwrap(), [run]);
    kept(json!(["lost+found", "notes.txt"])).await;
    assert!(ended_runs_with_workspace(db, &[]).await.unwrap().is_empty());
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

// Runner core (Phase 1c).

#[tokio::test]
async fn runner_core_reads() {
    let Some(e) = env().await else { return };
    let db = &e.pool;

    let agent = get_agent(db, e.agent, e.ws).await.unwrap().unwrap();
    assert_eq!(agent.handle, "runner-agent");
    assert!(
        get_agent(db, e.agent, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );

    sqlx::query(
        "INSERT INTO harness_model_listings (workspace_id, harness, login_version, status, listed_at)
         VALUES ($1, 'codex', 'v1', 'done', now()), ($1, 'claude-code', 'v1', 'pending', NULL)",
    )
    .bind(e.ws)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(expire_model_listings(db).await.unwrap(), 1);
    assert_eq!(expire_model_listings(db).await.unwrap(), 0);

    sqlx::query(
        "INSERT INTO provider_limits (workspace_id, harness, until) VALUES ($1, 'codex', now() + interval '1 hour'), ($1, 'claude-code', now() + interval '1 hour')",
    )
    .bind(e.ws)
    .execute(db)
    .await
    .unwrap();
    // Only unexpired limits are active; marking again moves the deadline.
    mark_provider_limited(
        db,
        e.ws,
        "antigravity",
        Utc::now() - Duration::hours(1),
        "old",
    )
    .await
    .unwrap();
    let mut active: Vec<String> = active_provider_limits(db, e.ws)
        .await
        .unwrap()
        .into_iter()
        .map(|l| l.harness)
        .collect();
    active.sort();
    assert_eq!(active, ["claude-code", "codex"]);
    mark_provider_limited(
        db,
        e.ws,
        "antigravity",
        Utc::now() + Duration::hours(2),
        "new",
    )
    .await
    .unwrap();
    mark_provider_limited(
        db,
        e.ws,
        "antigravity",
        Utc::now() + Duration::hours(3),
        "newer",
    )
    .await
    .unwrap();
    let reason: String = sqlx::query_scalar(
        "SELECT reason FROM provider_limits WHERE workspace_id = $1 AND harness = 'antigravity'",
    )
    .bind(e.ws)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(reason, "newer");
    clear_provider_limit(db, e.ws, "antigravity").await.unwrap();
    clear_provider_limit(db, e.ws, "codex").await.unwrap();
    let left: Vec<String> =
        sqlx::query_scalar("SELECT harness FROM provider_limits WHERE workspace_id = $1")
            .bind(e.ws)
            .fetch_all(db)
            .await
            .unwrap();
    assert_eq!(left, ["claude-code"]);

    // A learning course's authoring run finds its course.
    let chat = e.chat(None).await;
    let course: Uuid = sqlx::query_scalar(
        "INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, level, minutes_budget)
         VALUES ($1, $2, $3, 'Rust', 'new', 30) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .fetch_one(db)
    .await
    .unwrap();
    let author = e.run("running", "learning").await;
    sqlx::query("INSERT INTO learning_runs (run_id, course_id, role) VALUES ($1, $2, 'author')")
        .bind(author)
        .bind(course)
        .execute(db)
        .await
        .unwrap();
    let got = learning_course_for_run(db, author).await.unwrap().unwrap();
    assert_eq!((got.id, got.topic.as_str()), (course, "Rust"));
    assert!(
        learning_course_for_run(db, e.run("running", "learning").await)
            .await
            .unwrap()
            .is_none()
    );

    // Earlier segments of the chat with an unsaved workspace, oldest first.
    let _current = e.run("running", "chat").await;
    let mut older = Vec::new();
    for (state, volume, checkpointed) in [
        ("completed", Some("v1"), false),
        ("failed", Some("v2"), false),
        ("completed", None, false),
        ("completed", Some("v3"), true),
        ("running", Some("v4"), false),
    ] {
        let run = e.run(state, "chat").await;
        sqlx::query(
            "UPDATE runs SET workspace_volume = $2, checkpoint_at = CASE WHEN $3 THEN now() END,
             ended_at = now() + make_interval(secs => $4) WHERE id = $1",
        )
        .bind(run)
        .bind(volume)
        .bind(checkpointed)
        .bind(older.len() as f64)
        .execute(db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id)
             VALUES ($1, $2, 'assistant', 'hi', $3)",
        )
        .bind(chat)
        .bind(older.len() as i64 + 1)
        .bind(run)
        .execute(db)
        .await
        .unwrap();
        older.push(run);
    }

    // Detached jobs go with the objects only they hold; the Library's copy
    // and a running job's stay.
    sqlx::query(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key)
         VALUES ($1, $2, 'video', 'Kept', 'kept.mp4', 'video/mp4', 1, 'kept.mp4'),
                ($1, $2, 'document', 'Kept', 'kept.mp3', 'audio/mpeg', 1, 'kept.mp3')",
    )
    .bind(e.ws)
    .bind(e.me)
    .execute(db)
    .await
    .unwrap();
    for (state, output, attached) in [
        ("done", "gone.mp4", false),
        ("done", "kept.mp4", false),
        ("running", "", false),
        ("done", "attached.mp4", true),
    ] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_video_jobs (workspace_id, user_id, chat_id, title, width, height, fps, duration_ms, state, output_blob_key)
             VALUES ($1, $2, CASE WHEN $3 THEN $4::uuid END, 'Clip', 640, 480, 30, 1000, $5, NULLIF($6, '')) RETURNING id",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(attached)
        .bind(chat)
        .bind(state)
        .bind(output)
        .fetch_one(db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO chat_video_frames (job_id, kind, idx, blob_key, content_type, size_bytes, source_stamp)
             VALUES ($1, 'poster', 0, $2, 'image/png', 1, 's')",
        )
        .bind(id)
        .bind(format!("{output}.png"))
        .execute(db)
        .await
        .unwrap();
    }
    let mut keys = delete_detached_chat_video_jobs(db, 10).await.unwrap();
    keys.sort();
    assert_eq!(keys, ["gone.mp4", "gone.mp4.png", "kept.mp4.png"]);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_video_jobs")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(left, 2);

    for (state, output) in [("done", "gone.mp3"), ("done", "kept.mp3"), ("running", "")] {
        sqlx::query(
            "INSERT INTO chat_audio_jobs (workspace_id, user_id, title, duration_ms, state, output_blob_key)
             VALUES ($1, $2, 'Song', 1000, $3, NULLIF($4, ''))",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(state)
        .bind(output)
        .execute(db)
        .await
        .unwrap();
    }
    assert_eq!(
        delete_detached_chat_audio_jobs(db, 10).await.unwrap(),
        ["gone.mp3"]
    );
    assert!(
        delete_detached_chat_audio_jobs(db, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Old previews go, oldest first, within the limit.
    for (url, age_days, key) in [
        ("https://a", 100, "a.png"),
        ("https://b", 95, ""),
        ("https://c", 1, "c.png"),
    ] {
        sqlx::query(
            "INSERT INTO link_previews (workspace_id, url, kind, blob_key, fetched_at)
             VALUES ($1, $2, 'site', $3, now() - make_interval(days => $4))",
        )
        .bind(e.ws)
        .bind(url)
        .bind(key)
        .bind(age_days)
        .execute(db)
        .await
        .unwrap();
    }
    let before = Utc::now() - Duration::days(90);
    assert_eq!(
        delete_stale_link_previews(db, before, 1).await.unwrap(),
        ["a.png"]
    );
    assert_eq!(
        delete_stale_link_previews(db, before, 10).await.unwrap(),
        [""]
    );
    assert!(
        delete_stale_link_previews(db, before, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn sign_in_queries_follow_one_sign_in_to_its_end() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    // Nothing is pending yet.
    assert!(claim_sign_in(db, "r1").await.unwrap().is_none());
    sqlx::query(
        "INSERT INTO sign_ins (workspace_id, provider, requested_by, expires_at)
         VALUES ($1, 'claude', $2, now() + interval '5 minutes')",
    )
    .bind(e.ws)
    .bind(e.me)
    .execute(db)
    .await
    .unwrap();
    let s = claim_sign_in(db, "r1").await.unwrap().unwrap();
    assert_eq!(
        (s.status.as_str(), s.runner_id.as_deref()),
        ("running", Some("r1"))
    );
    // Claimed once.
    assert!(claim_sign_in(db, "r2").await.unwrap().is_none());

    // No code to take until the person pastes one.
    assert!(take_sign_in_code(db, s.id).await.unwrap().is_none());
    set_sign_in_prompt(db, s.id, "https://claude.ai/x", "")
        .await
        .unwrap();
    sqlx::query("UPDATE sign_ins SET pasted_code = 'abc#def' WHERE id = $1")
        .bind(s.id)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        take_sign_in_code(db, s.id).await.unwrap().as_deref(),
        Some("abc#def")
    );
    // Handed over once, then forgotten; the sign-in is now verifying.
    assert!(take_sign_in_code(db, s.id).await.unwrap().is_none());
    assert_eq!(
        sign_in_status(db, s.id).await.unwrap().as_deref(),
        Some("verifying")
    );

    finish_sign_in(db, s.id, "done", "").await.unwrap();
    assert_eq!(
        sign_in_status(db, s.id).await.unwrap().as_deref(),
        Some("done")
    );
    // A finished sign-in can't be finished again.
    finish_sign_in(db, s.id, "failed", "late").await.unwrap();
    let (status, error): (String, String) =
        sqlx::query_as("SELECT status, error FROM sign_ins WHERE id = $1")
            .bind(s.id)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!((status.as_str(), error.as_str()), ("done", ""));
    // An expired pending sign-in isn't claimed.
    sqlx::query(
        "INSERT INTO sign_ins (workspace_id, provider, requested_by, expires_at)
         VALUES ($1, 'codex', $2, now() - interval '1 minute')",
    )
    .bind(e.ws)
    .bind(e.me)
    .execute(db)
    .await
    .unwrap();
    assert!(claim_sign_in(db, "r1").await.unwrap().is_none());
}

#[tokio::test]
async fn claim_pending_turn_enforces_sticky_node_affinity_and_failover() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    let later = Utc::now() + Duration::minutes(5);

    // Enroll two healthy compute nodes: node-a and node-b.
    for (id, name, hash_seed) in [
        ("node-a", "Node A", "tok_node_a"),
        ("node-b", "Node B", "tok_node_b"),
    ] {
        sqlx::query(
            "INSERT INTO runner_nodes (
                id, workspace_id, name, os, arch, slot_limit, active_slots,
                power_state, ac_only, state, token_hash, last_heartbeat_at
             ) VALUES ($1, $2, $3, 'macos', 'aarch64', 4, 0, 'ac', false, 'active', $4, now())",
        )
        .bind(id)
        .bind(e.ws)
        .bind(name)
        .bind(&vesper_db::runner_nodes::hash_runner_token(hash_seed)[..])
        .execute(db)
        .await
        .unwrap();
    }

    // Create a running warm chat owned by healthy node-a with Turn 1 done and Turn 2 pending.
    let run = e.run("running", "chat").await;
    sqlx::query("UPDATE runs SET runner_id = 'node-a', assigned_node_id = 'node-a' WHERE id = $1")
        .bind(run)
        .execute(db)
        .await
        .unwrap();
    let _t1 = e.turn(run, 1, "done").await;
    let t2 = e.turn(run, 2, "pending").await;

    // (a) node-b (and anonymous None) CANNOT steal Turn 2 while node-a is healthy.
    assert!(
        claim_pending_turn(db, Some("node-b"), Some(Uuid::now_v7()), Some(later))
            .await
            .unwrap()
            .is_none(),
        "node-b must not steal Turn 2 from healthy node-a"
    );
    assert!(
        claim_pending_turn(db, None, Some(Uuid::now_v7()), Some(later))
            .await
            .unwrap()
            .is_none(),
        "unidentified caller must not steal Turn 2 from healthy node-a"
    );

    // (b) node-a CAN claim Turn 2.
    let tok_a = Uuid::now_v7();
    let claimed_by_a = claim_pending_turn(db, Some("node-a"), Some(tok_a), Some(later))
        .await
        .unwrap()
        .expect("healthy owning node-a must claim Turn 2");
    assert_eq!(claimed_by_a.id, t2);
    release_turn_execution(db, t2, Some(tok_a)).await.unwrap();
    finish_turn(db, t2, Some(0), None, &json!({}))
        .await
        .unwrap();

    // (c1) Stale heartbeat (>45s): Turn 3 fails over cleanly to node-b and rebinds ownership.
    let t3 = e.turn(run, 3, "pending").await;
    sqlx::query(
        "UPDATE runner_nodes SET last_heartbeat_at = now() - interval '46 seconds' WHERE id = 'node-a'",
    )
    .execute(db)
    .await
    .unwrap();
    let tok_b3 = Uuid::now_v7();
    let claimed_by_b = claim_pending_turn(db, Some("node-b"), Some(tok_b3), Some(later))
        .await
        .unwrap()
        .expect("node-b must fail over Turn 3 once node-a heartbeat is >45s stale");
    assert_eq!(claimed_by_b.id, t3);
    let rebound = lock_run_no_wait(db, run).await.unwrap().unwrap();
    assert_eq!(rebound.assigned_node_id.as_deref(), Some("node-b"));
    assert_eq!(rebound.runner_id.as_deref(), Some("node-b"));
    release_turn_execution(db, t3, Some(tok_b3)).await.unwrap();
    finish_turn(db, t3, Some(0), None, &json!({}))
        .await
        .unwrap();

    // Restore node-a heartbeat; while node-b is healthy owner, node-a cannot steal Turn 4.
    sqlx::query("UPDATE runner_nodes SET last_heartbeat_at = now() WHERE id = 'node-a'")
        .execute(db)
        .await
        .unwrap();
    let t4 = e.turn(run, 4, "pending").await;
    assert!(
        claim_pending_turn(db, Some("node-a"), Some(Uuid::now_v7()), Some(later))
            .await
            .unwrap()
            .is_none()
    );

    // (c2) Draining owner: once node-b enters 'draining', node-b cannot claim Turn 4 and node-a fails over.
    sqlx::query("UPDATE runner_nodes SET state = 'draining' WHERE id = 'node-b'")
        .execute(db)
        .await
        .unwrap();
    assert!(
        claim_pending_turn(db, Some("node-b"), Some(Uuid::now_v7()), Some(later))
            .await
            .unwrap()
            .is_none(),
        "draining node-b must not claim new pending turns"
    );
    let tok_a4 = Uuid::now_v7();
    let claimed_t4 = claim_pending_turn(db, Some("node-a"), Some(tok_a4), Some(later))
        .await
        .unwrap()
        .expect("node-a must claim Turn 4 when owning node-b is draining");
    assert_eq!(claimed_t4.id, t4);
    release_turn_execution(db, t4, Some(tok_a4)).await.unwrap();
    finish_turn(db, t4, Some(0), None, &json!({}))
        .await
        .unwrap();

    // (c3) Battery-paused owner (ac_only = true AND power_state = 'battery'): fails over to active node-b.
    sqlx::query(
        "UPDATE runner_nodes SET state = 'active', last_heartbeat_at = now() WHERE id = 'node-b'",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE runner_nodes SET ac_only = true, power_state = 'battery' WHERE id = 'node-a'",
    )
    .execute(db)
    .await
    .unwrap();
    let t5 = e.turn(run, 5, "pending").await;
    assert!(
        claim_pending_turn(db, Some("node-a"), Some(Uuid::now_v7()), Some(later))
            .await
            .unwrap()
            .is_none(),
        "battery-paused node-a must not claim pending turns"
    );
    let tok_b5 = Uuid::now_v7();
    let claimed_t5 = claim_pending_turn(db, Some("node-b"), Some(tok_b5), Some(later))
        .await
        .unwrap()
        .expect("node-b must claim Turn 5 when owning node-a is ac_only on battery");
    assert_eq!(claimed_t5.id, t5);
}

#[tokio::test]
async fn ended_node_runs_for_workspace_cleanup_guards_checkpoints_failover_and_storage_prune() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    let connected = vec!["node-a".to_string(), "node-b".to_string()];

    // 1. A completed chat run that failed over from node-a to node-b and
    // saved its final checkpoint yields cleanup targets for BOTH nodes.
    let failover_run = e.run("completed", "chat").await;
    sqlx::query("UPDATE runs SET assigned_node_id = 'node-b' WHERE id = $1")
        .bind(failover_run)
        .execute(db)
        .await
        .unwrap();
    let t1 = e.turn(failover_run, 1, "done").await;
    sqlx::query("UPDATE run_turns SET leased_node_id = 'node-a', exit_code = 0 WHERE id = $1")
        .bind(t1)
        .execute(db)
        .await
        .unwrap();
    let t2 = e.turn(failover_run, 2, "done").await;
    sqlx::query("UPDATE run_turns SET leased_node_id = 'node-b', exit_code = 0 WHERE id = $1")
        .bind(t2)
        .execute(db)
        .await
        .unwrap();
    set_run_checkpoint(db, Some("vesper-cp/chat/failover"), failover_run)
        .await
        .unwrap();

    // 2. A completed repo run with `checkpoint_error` set must NOT be cleaned.
    let unsaved_run = e.run("completed", "chat").await;
    sqlx::query(
        "UPDATE runs SET assigned_node_id = 'node-a', checkpoint_branch = 'vesper-cp/chat/err' WHERE id = $1",
    )
    .bind(unsaved_run)
    .execute(db)
    .await
    .unwrap();
    set_run_checkpoint_error(db, Some("remote rejected push"), unsaved_run)
        .await
        .unwrap();

    // 3. A completed repo run whose turn was cancelled mid-flight (no checkpoint_at) must NOT be cleaned.
    let uncheckpointed_repo_run = e.run("cancelled", "chat").await;
    sqlx::query(
        "UPDATE runs SET assigned_node_id = 'node-a', resolved_spec = '{\"repository\":{\"url\":\"https://github.com/acme/x.git\"}}'::jsonb WHERE id = $1",
    )
    .bind(uncheckpointed_repo_run)
    .execute(db)
    .await
    .unwrap();
    let tc = e.turn(uncheckpointed_repo_run, 1, "done").await;
    sqlx::query("UPDATE run_turns SET leased_node_id = 'node-a', exit_code = 130 WHERE id = $1")
        .bind(tc)
        .execute(db)
        .await
        .unwrap();

    let mut targets = ended_node_runs_for_workspace_cleanup(db, &connected, None)
        .await
        .unwrap();
    targets.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    assert_eq!(
        targets,
        vec![
            EndedNodeRunCleanup {
                run_id: failover_run,
                workspace_id: e.ws,
                node_id: "node-a".into(),
            },
            EndedNodeRunCleanup {
                run_id: failover_run,
                workspace_id: e.ws,
                node_id: "node-b".into(),
            },
        ]
    );

    // Before workspace_cleaned is recorded, all three runs stay protected from StoragePrune.
    let protected = non_orphan_run_ids_for_workspace(db, e.ws).await.unwrap();
    assert!(protected.contains(&failover_run.to_string()));
    assert!(protected.contains(&unsaved_run.to_string()));
    assert!(protected.contains(&uncheckpointed_repo_run.to_string()));

    // Recording workspace_cleaned for node-b leaves node-a pending AND must keep
    // failover_run protected from workspace-wide StoragePrune until node-a is cleaned too.
    crate::store::runs::add_run_event(
        db,
        failover_run,
        "lifecycle",
        &json!({"state": "workspace_cleaned", "node_id": "node-b"}),
    )
    .await
    .unwrap();
    let remaining = ended_node_runs_for_workspace_cleanup(db, &connected, None)
        .await
        .unwrap();
    assert_eq!(
        remaining,
        vec![EndedNodeRunCleanup {
            run_id: failover_run,
            workspace_id: e.ws,
            node_id: "node-a".into(),
        }]
    );
    let still_protected = non_orphan_run_ids_for_workspace(db, e.ws).await.unwrap();
    assert!(
        still_protected.contains(&failover_run.to_string()),
        "failover_run must stay protected while node-a has not been cleaned yet"
    );

    // Once node-a is also cleaned, failover_run is retired on all nodes and drops out.
    crate::store::runs::add_run_event(
        db,
        failover_run,
        "lifecycle",
        &json!({"state": "workspace_cleaned", "node_id": "node-a"}),
    )
    .await
    .unwrap();
    let after_both = non_orphan_run_ids_for_workspace(db, e.ws).await.unwrap();
    assert!(!after_both.contains(&failover_run.to_string()));

    // 4. A follow-up turn queued while Turn 1 was still finishing (started_at < checkpoint_at < process_started_at)
    // that later exited without pushing its own checkpoint must NOT be treated as safely checkpointed.
    let queued_overlap_run = e.run("cancelled", "chat").await;
    sqlx::query(
        "UPDATE runs SET assigned_node_id = 'node-a', \
         resolved_spec = '{\"repository\":{\"url\":\"https://github.com/acme/x.git\"}}'::jsonb, \
         checkpoint_at = now() WHERE id = $1",
    )
    .bind(queued_overlap_run)
    .execute(db)
    .await
    .unwrap();
    let t_overlap = e.turn(queued_overlap_run, 2, "done").await;
    sqlx::query(
        "UPDATE run_turns SET leased_node_id = 'node-a', exit_code = 130, \
         started_at = now() - interval '30 seconds', \
         process_started_at = now() + interval '5 seconds' WHERE id = $1",
    )
    .bind(t_overlap)
    .execute(db)
    .await
    .unwrap();
    let overlap_targets = ended_node_runs_for_workspace_cleanup(db, &connected, None)
        .await
        .unwrap();
    assert!(
        !overlap_targets
            .iter()
            .any(|t| t.run_id == queued_overlap_run),
        "turn 2 started executing after turn 1's checkpoint_at and must not be cleaned"
    );
}

#[tokio::test]
async fn ended_node_runs_for_workspace_release_takes_what_cleanup_cannot_vouch_for() {
    let Some(e) = env().await else { return };
    let db = &e.pool;
    let nodes = vec!["node-a".to_string()];
    let recheck = Utc::now() - Duration::hours(12);
    let with_repo = |run: Uuid| {
        sqlx::query(
            "UPDATE runs SET assigned_node_id = 'node-a', resolved_spec = '{\"repository\":{\"url\":\"https://github.com/acme/x.git\"}}'::jsonb WHERE id = $1",
        )
        .bind(run)
        .execute(db)
    };

    // A checkpointed run is `WorkspaceCleanup`'s, not the release pass's.
    let checkpointed = e.run("completed", "chat").await;
    with_repo(checkpointed).await.unwrap();
    set_run_checkpoint(db, Some("vesper-cp/ok"), checkpointed)
        .await
        .unwrap();
    // A failed checkpoint push, and a run that never checkpointed.
    let failed_push = e.run("completed", "chat").await;
    with_repo(failed_push).await.unwrap();
    set_run_checkpoint_error(db, Some("remote rejected push"), failed_push)
        .await
        .unwrap();
    let never = e.run("cancelled", "chat").await;
    with_repo(never).await.unwrap();
    // Still running: never released.
    let live = e.run("waiting", "chat").await;
    with_repo(live).await.unwrap();
    // On a node that isn't connected.
    let elsewhere = e.run("completed", "chat").await;
    with_repo(elsewhere).await.unwrap();
    sqlx::query("UPDATE runs SET assigned_node_id = 'node-gone' WHERE id = $1")
        .bind(elsewhere)
        .execute(db)
        .await
        .unwrap();

    let ids = |rows: Vec<EndedNodeRunCleanup>| {
        let mut ids: Vec<Uuid> = rows.into_iter().map(|r| r.run_id).collect();
        ids.sort();
        ids
    };
    let mut want = vec![failed_push, never];
    want.sort();
    let got = ended_node_runs_for_workspace_release(db, &nodes, None, recheck, 50)
        .await
        .unwrap();
    assert!(
        got.iter()
            .all(|r| r.node_id == "node-a" && r.workspace_id == e.ws)
    );
    assert_eq!(ids(got), want);
    assert!(
        ended_node_runs_for_workspace_cleanup(db, &nodes, None)
            .await
            .unwrap()
            .iter()
            .all(|r| r.run_id == checkpointed),
        "the two passes never take the same run"
    );

    // A push in flight holds the run back.
    let chat = e.chat(None).await;
    sqlx::query(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, run_id, agent_id, repo_url, branch, title, state, head_sha)
         VALUES ($1, $2, $3, $4, $5, 'https://github.com/acme/x.git', 'feat/x', 'X', 'pending', $6)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .bind(never)
    .bind(e.agent)
    .bind("a".repeat(40))
    .execute(db)
    .await
    .unwrap();
    assert_eq!(
        ids(
            ended_node_runs_for_workspace_release(db, &nodes, None, recheck, 50)
                .await
                .unwrap()
        ),
        vec![failed_push]
    );
    // Once pushed, its head counts as saved for the run.
    sqlx::query("UPDATE push_requests SET state = 'pushed' WHERE run_id = $1")
        .bind(never)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        chat_pushed_commits(db, never).await.unwrap(),
        vec!["a".repeat(40)]
    );
    assert!(
        chat_pushed_commits(db, failed_push)
            .await
            .unwrap()
            .is_empty()
    );

    // Kept recently: skipped until the recheck; cleaned: gone for good.
    crate::store::runs::add_run_event(
        db,
        failed_push,
        "lifecycle",
        &json!({"state": "workspace_kept", "node_id": "node-a", "files": ["."]}),
    )
    .await
    .unwrap();
    crate::store::runs::add_run_event(
        db,
        never,
        "lifecycle",
        &json!({"state": "workspace_cleaned", "node_id": "node-a"}),
    )
    .await
    .unwrap();
    assert!(
        ended_node_runs_for_workspace_release(db, &nodes, None, recheck, 50)
            .await
            .unwrap()
            .is_empty()
    );
    let after_recheck = Utc::now() + Duration::minutes(1);
    assert_eq!(
        ids(
            ended_node_runs_for_workspace_release(db, &nodes, None, after_recheck, 50)
                .await
                .unwrap()
        ),
        vec![failed_push]
    );
}
