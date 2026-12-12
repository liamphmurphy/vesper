//! Ports of Go's `execution_test.go` lease tests
//! (TestLeaseLossStopsProcessBeforeReclaim,
//! TestExecutionLeaseRenewsWhileWorkerRuns), and reconcile releasing an
//! abandoned chat.

use std::time::Instant;

use vesper_db::testdb;

use super::*;
use crate::engine::backend::{Backend, ExecSpec, Fake};
use crate::engine::runner_lifecycle::Config;
use crate::engine::test_support::setup;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::RunTurn;

/// Go's `completionTest`, without the chat: a running managed run whose
/// turn this test has claimed.
async fn claimed_turn() -> Option<(Arc<Runner>, RunTurn, testdb::TestDb)> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    let ws: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces(name,slug) VALUES('W','w') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents(workspace_id,name,handle) VALUES($1,'A','assistant') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    let run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
         VALUES ($1,$2,'managed','running','{}','claude-code','test','chat') RETURNING id",
    )
    .bind(ws)
    .bind(agent)
    .fetch_one(&pool)
    .await
    .unwrap();
    qs::start_turn(&pool, run, "comment", "Answer", None)
        .await
        .unwrap()
        .unwrap();
    let token = Uuid::new_v4();
    let expires = Utc::now() + chrono::Duration::from_std(EXECUTION_TTL).unwrap();
    let turn = qr::claim_pending_turn(&pool, None, Some(token), Some(expires))
        .await
        .unwrap()
        .unwrap();
    let r = Runner::new(Config::default(), pool, Arc::new(Fake::default()));
    Some((Arc::new(r), turn, db))
}

#[tokio::test]
async fn lease_loss_stops_process_before_reclaim() {
    let Some((r, turn, db)) = claimed_turn().await else {
        return;
    };
    let expires = Utc::now() + chrono::Duration::milliseconds(15_100);
    sqlx::query("UPDATE run_turns SET execution_expires_at=$2 WHERE id=$1")
        .bind(turn.id)
        .bind(expires)
        .execute(&r.pool)
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let b = Fake {
        dir: dir.path().to_path_buf(),
        ..Fake::default()
    };
    let run_id = turn.run_id.to_string();
    b.ensure_workspace(&CancellationToken::new(), &run_id)
        .await
        .unwrap();
    let start = Instant::now();
    r.execute(
        &Ctx::default(),
        turn.id,
        true,
        turn.execution_token,
        Some(expires),
        |ctx| {
            let b = &b;
            let run_id = &run_id;
            async move {
                let spec = ExecSpec {
                    argv: vec!["sleep".into(), "30".into()],
                    ..Default::default()
                };
                let p = b.start(&ctx.cancel, run_id, spec).await.unwrap();
                let _ = p.wait().await;
                p.close();
                assert!(
                    ctx.is_cancelled(),
                    "lease safety deadline did not cancel process"
                );
            }
        },
    )
    .await;
    assert!(
        start.elapsed() <= Duration::from_secs(2),
        "lost lease did not stop process promptly"
    );
    let got = qr::get_turn(&r.pool, turn.id).await.unwrap().unwrap();
    assert!(
        got.execution_expires_at.is_some_and(|t| t <= Utc::now()),
        "worker exit did not release lease: {got:?}"
    );
    let until = Utc::now() + chrono::Duration::from_std(EXECUTION_TTL).unwrap();
    let renewed = qr::renew_turn_execution(&r.pool, Some(until), turn.id, turn.execution_token)
        .await
        .unwrap();
    assert!(renewed.is_none(), "expired lease renewed: {renewed:?}");
    db.close().await;
}

#[tokio::test]
async fn execution_lease_renews_while_worker_runs() {
    let Some((r, turn, db)) = claimed_turn().await else {
        return;
    };
    let first = turn.execution_expires_at.unwrap();
    r.execute(&Ctx::default(), turn.id, true, turn.execution_token, turn.execution_expires_at, |ctx| {
        let pool = r.pool.clone();
        async move {
            let deadline = tokio::time::sleep(Duration::from_secs(12));
            tokio::pin!(deadline);
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            loop {
                tokio::select! {
                    () = &mut deadline => panic!("worker did not renew its execution lease"),
                    () = ctx.cancel.cancelled() => panic!("worker lost a renewable execution lease"),
                    _ = tick.tick() => {
                        let got = qr::get_turn(&pool, turn.id).await.unwrap().unwrap();
                        if got.execution_expires_at.is_some_and(|t| t > first) {
                            return;
                        }
                    }
                }
            }
        }
    })
    .await;
    db.close().await;
}

// A paused chat whose stopped turn's lease lapsed goes back to waiting on
// its person, with the chat idle (Go covers this through the runner in
// TestRecoveryDeliversMessageThatInterruptedDeadTurn, which needs turns to
// run).
#[tokio::test]
async fn reconcile_releases_an_abandoned_chat() {
    let Some(e) = setup().await else { return };
    let input = ChatInput {
        title: "Abandoned".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let run = chat.current_run_id.expect("chat run");
    sqlx::query("UPDATE runs SET state='paused', runner_id=NULL WHERE id=$1")
        .bind(run)
        .execute(&e.pool)
        .await
        .unwrap();
    e.runner.reconcile(&e.ctx).await.unwrap();
    let got = qs::get_run(&e.pool, run, e.ws).await.unwrap().unwrap();
    assert_eq!(
        (got.state.as_str(), got.wait_reason.as_deref()),
        ("waiting", Some("human_reply")),
        "abandoned run"
    );
    let chat = qc::get_chat_session(&e.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chat.state, "idle", "abandoned chat");
    let open: i64 =
        sqlx::query_scalar("SELECT count(*) FROM run_turns WHERE run_id=$1 AND status <> 'done'")
            .bind(run)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    assert_eq!(open, 0, "unfinished turns of the abandoned chat");
    e.finish().await;
}
