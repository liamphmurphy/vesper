use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;
use crate::store::runs::CreateApprovalParams;

#[test]
fn mentions_match_whole_words_only() {
    let cases = [
        ("@atlas go ahead", true),
        ("thanks @Atlas.", true),
        ("email me@atlas.dev", false),
        ("@atlasx should not", false),
        ("(cc @atlas)", true),
        ("no mention of atlas", false),
    ];
    for (text, want) in cases {
        assert_eq!(mentions(text, "atlas"), want, "mentions({text:?})");
    }
}

#[tokio::test]
async fn poll_interval_defaults_when_unset_or_zero() {
    let pool = PgPool::connect_lazy("postgres://localhost/none").unwrap();
    let mut svc = Service::new(pool);
    assert_eq!(svc.poll_interval(), DEFAULT_POLL);
    svc.poll = Some(Duration::ZERO);
    assert_eq!(svc.poll_interval(), DEFAULT_POLL);
    svc.poll = Some(Duration::from_millis(5));
    assert_eq!(svc.poll_interval(), Duration::from_millis(5));
}

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    agent: Uuid,
    _db: testdb::TestDb,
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
    let mut conn = pool.acquire().await.unwrap();
    let agent = crate::agents::assistant::ensure_assistant(&mut conn, me.workspace_id)
        .await
        .unwrap()
        .id;
    drop(conn);
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        agent,
        _db: db,
    })
}

async fn add_run(e: &Env, state: &str, purpose: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
         VALUES ($1, $2, 'managed', $3, '{}', 'claude-code', 'm', $4) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.agent)
    .bind(state)
    .bind(purpose)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap()
}

async fn add_chat(e: &Env) -> Uuid {
    chat::create_chat_session(
        &e.svc.pool,
        &chat::CreateChatSessionParams {
            workspace_id: e.ws,
            title: "t".into(),
            created_by: e.user,
            agent_id: e.agent,
            harness: "claude-code".into(),
            model: "m".into(),
            ..chat::CreateChatSessionParams::default()
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

async fn add_approval(e: &Env, run: Uuid) -> Uuid {
    let chat_id = add_chat(e).await;
    q::create_approval(
        &e.svc.pool,
        &CreateApprovalParams {
            workspace_id: e.ws,
            run_id: run,
            agent_id: e.agent,
            scope: "tests:run".into(),
            action_summary: "Allow Bash".into(),
            action_detail: serde_json::json!({}),
            risk_summary: "test".into(),
            chat_id: Some(chat_id),
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

#[tokio::test]
async fn decide_records_the_decision_once() {
    let Some(e) = env().await else { return };
    let run = add_run(&e, "running", "workflow").await;
    let id = add_approval(&e, run).await;

    let ap = e
        .svc
        .decide(e.ws, e.user, id, true, "  go on \n", false)
        .await
        .unwrap();
    assert_eq!(ap.state, "approved");
    assert_eq!(ap.decision_note, "go on");
    assert_eq!(ap.decided_by_user_id, Some(e.user));

    let err = e
        .svc
        .decide(e.ws, e.user, id, false, "", false)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "this request was already approved");

    let denied = add_approval(&e, run).await;
    let ap = e
        .svc
        .decide(e.ws, e.user, denied, false, "", false)
        .await
        .unwrap();
    assert_eq!(ap.state, "denied");

    // Only the chat's owner decides, and the chat's revision moves.
    let other = add_approval(&e, run).await;
    let err = e
        .svc
        .decide(e.ws, Uuid::new_v4(), other, true, "", false)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err}");
    let chat_id = q::list_approvals_for_run(&e.svc.pool, run)
        .await
        .unwrap()
        .into_iter()
        .find(|a| a.id == id)
        .unwrap()
        .chat_id
        .unwrap();
    let chat = chat::get_chat_session(&e.svc.pool, chat_id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chat.revision, 2, "created at 1, bumped once");

    let err = e
        .svc
        .decide(e.ws, e.user, Uuid::new_v4(), true, "", false)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err}");
}

#[tokio::test]
async fn pause_resume_and_cancel_follow_the_state_machine() {
    let Some(e) = env().await else { return };
    let run = add_run(&e, "running", "workflow").await;

    let r = e
        .svc
        .set_run_control(e.ws, e.user, run, "pause")
        .await
        .unwrap();
    assert_eq!(
        (r.state.as_str(), r.wait_reason.as_deref()),
        ("paused", Some("pause"))
    );
    let err = e
        .svc
        .set_run_control(e.ws, e.user, run, "pause")
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "only a running or waiting run can be paused"
    );

    let r = e
        .svc
        .set_run_control(e.ws, e.user, run, "resume")
        .await
        .unwrap();
    assert_eq!(r.state, "running");
    let turns: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_turns WHERE run_id = $1 AND trigger = 'resume'",
    )
    .bind(run)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    assert_eq!(turns, 1);
    let err = e
        .svc
        .set_run_control(e.ws, e.user, run, "resume")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "only a paused run can be resumed");

    let approval = add_approval(&e, run).await;
    let r = e
        .svc
        .set_run_control(e.ws, e.user, run, "cancel")
        .await
        .unwrap();
    assert_eq!(r.state, "cancelled");
    assert!(
        r.outcome
            .as_deref()
            .is_some_and(|o| o.starts_with("Cancelled by ")),
        "{:?}",
        r.outcome
    );
    let state: String = sqlx::query_scalar("SELECT state FROM approval_requests WHERE id = $1")
        .bind(approval)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
    assert_eq!(state, "expired");
    let err = e
        .svc
        .set_run_control(e.ws, e.user, run, "cancel")
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "the run already ended");

    let queued = add_run(&e, "queued", "workflow").await;
    let r = e
        .svc
        .set_run_control(e.ws, e.user, queued, "cancel")
        .await
        .unwrap();
    assert!(
        r.outcome
            .as_deref()
            .is_some_and(|o| o.ends_with(" before it started.")),
        "{:?}",
        r.outcome
    );
}

#[tokio::test]
async fn run_control_rejects_unknown_actions_runs_and_chat_resume() {
    let Some(e) = env().await else { return };
    let run = add_run(&e, "running", "workflow").await;
    let err = e
        .svc
        .set_run_control(e.ws, e.user, run, "explode")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Invalid { .. }), "{err}");

    let err = e
        .svc
        .set_run_control(e.ws, e.user, Uuid::new_v4(), "pause")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err}");
    let err = e
        .svc
        .set_run_control(Uuid::new_v4(), e.user, run, "pause")
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err}");

    let chat = add_run(&e, "waiting", "chat").await;
    let err = e
        .svc
        .set_run_control(e.ws, e.user, chat, "resume")
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "chat runs resume through messages; only cancel is supported"
    );
}

#[tokio::test]
async fn waiting_for_quota_resume_requests_a_hold_release() {
    let Some(e) = env().await else { return };
    let run = add_run(&e, "waiting_for_quota", "workflow").await;
    let r = e
        .svc
        .set_run_control(e.ws, e.user, run, "resume")
        .await
        .unwrap();
    assert_eq!(r.state, "waiting_for_quota");
    assert!(r.hold_until.is_some());
}
