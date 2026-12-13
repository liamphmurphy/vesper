//! A turn's environment at the runner boundary: services started from the
//! repository's recipe, the gate, and stopping. Go's
//! `services_turn_test.go` drives whole coding-chat turns, which need the
//! unported chat repository setup (`chat_repositories.go`); these tests
//! cover the same behaviors one level down.

use std::collections::HashMap;
use std::io;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;
use vesper_harness::agentdef::Service;

use super::*;
use crate::engine::backend::Fake;
use crate::engine::microvm_docker::ServiceBackend;
use crate::engine::sandbox_shared::StopFn as BackendStop;
use crate::engine::test_support::{Env, setup};
use crate::microvm::driver::BoxFuture as DriverFuture;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::RunTurn;
use crate::store::{runs as qs, test_environments as qt};

const REPO: &str = "https://github.com/acme/app";

#[derive(Default)]
struct Recorded {
    started: Vec<String>,
    stopped: usize,
}

/// Starts services instantly (or fails, or waits until cancelled),
/// announcing one notice first.
#[derive(Default)]
struct SvcBackend {
    fail: Option<String>,
    hang: bool,
    rec: Arc<Mutex<Recorded>>,
}

impl ServiceBackend for SvcBackend {
    fn start_services<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        _run_id: &'a str,
        key: &'a str,
        _services: &'a [Service],
        notify: Option<&'a ServiceNoticeFn>,
    ) -> DriverFuture<'a, io::Result<(String, BackendStop)>> {
        Box::pin(async move {
            if let Some(n) = notify {
                n(ServiceNotice {
                    kind: "service_pulling".into(),
                    service: "postgres".into(),
                    detail: String::new(),
                });
            }
            if self.hang {
                ctx.cancelled().await;
                return Err(io::Error::other("context canceled"));
            }
            if let Some(f) = &self.fail {
                return Err(io::Error::other(f.clone()));
            }
            self.rec.lock().unwrap().started.push(key.to_string());
            let rec = Arc::clone(&self.rec);
            let stop: BackendStop = Arc::new(move || {
                let rec = Arc::clone(&rec);
                Box::pin(async move { rec.lock().unwrap().stopped += 1 })
            });
            Ok((format!("net-{key}"), stop))
        })
    }
}

/// A coding chat on [`REPO`] whose recipe (one Postgres service) is known,
/// and its first turn.
async fn coding_chat(e: &Env) -> (RunCtx, RunTurn) {
    let input = ChatInput {
        title: "Code".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let mut c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    c.chat_repo_at_start = Some(REPO.into());
    let recipe = json!({"services": [{"name": "postgres", "image": "postgres:17-alpine",
        "expose": {"TEST_DATABASE_URL": "postgres://postgres@postgres:5432/postgres"}}]});
    qt::create_inferred_test_environment(
        &e.pool,
        e.ws,
        "github.com/acme/app",
        &recipe,
        &[".github/workflows/ci.yml".into()],
    )
    .await
    .unwrap();
    let turn = qs::list_turns(&e.pool, c.run.id).await.unwrap().remove(0);
    (c, turn)
}

fn with_caps(e: &mut Env, svc: SvcBackend, gate: Option<Fake>) {
    let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
    r.caps.services = Some(Arc::new(svc));
    r.caps.turn_gate =
        gate.map(|g| Arc::new(g) as Arc<dyn super::super::turngate::TurnGateBackend>);
}

async fn lifecycle(e: &Env, c: &RunCtx) -> Vec<serde_json::Value> {
    qs::list_run_events(&e.pool, c.run.id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.r#type == "lifecycle")
        .map(|mut ev| {
            if let Some(o) = ev.payload.as_object_mut() {
                o.remove("ms");
            }
            ev.payload
        })
        .collect()
}

// The fake backend can't start services: the turn goes on without them and
// says so, and a chat with default coding capabilities keeps macOS allowed.
#[tokio::test]
async fn services_are_skipped_without_a_service_backend() {
    let Some(e) = setup().await else { return };
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    let mut env = HashMap::new();
    assert_eq!(te.wait(&mut env).await, (Vec::new(), String::new()));
    assert!(env.is_empty(), "unexpected env: {env:?}");
    te.stop().await;
    assert!(
        lifecycle(&e, &c)
            .await
            .contains(&json!({"state": "services_skipped",
        "services": ["postgres"], "reason": "the fake runner can't start services"}))
    );
    e.finish().await;
}

// A recipe's services start for the turn: the turn joins their network and
// gets what they expose; notices and readiness reach the timeline in order,
// and stopping (twice) removes them once.
#[tokio::test]
async fn services_start_for_the_turn() {
    let Some(mut e) = setup().await else { return };
    let rec = Arc::new(Mutex::new(Recorded::default()));
    with_caps(
        &mut e,
        SvcBackend {
            rec: Arc::clone(&rec),
            ..Default::default()
        },
        None,
    );
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    let key = format!("{}-{}", c.run.id, turn.seq);
    let mut env = HashMap::new();
    let (nets, failure) = te.wait(&mut env).await;
    assert_eq!(
        (nets.clone(), failure),
        (vec![format!("net-{key}")], String::new())
    );
    assert_eq!(
        env["TEST_DATABASE_URL"],
        "postgres://postgres@postgres:5432/postgres"
    );
    let ctx = Ctx::new(CancellationToken::new());
    let (exposed, networks) = te.service_env(&ctx).await.unwrap();
    assert_eq!(
        (exposed["TEST_DATABASE_URL"].as_str(), networks),
        (env["TEST_DATABASE_URL"].as_str(), nets)
    );
    te.stop().await;
    te.stop().await;
    assert_eq!(rec.lock().unwrap().started, [key]);
    assert_eq!(rec.lock().unwrap().stopped, 1);
    let events = lifecycle(&e, &c).await;
    let pulled = events.iter().position(|p| {
        *p == json!({"state": "service_pulling", "service": "postgres", "services": ["postgres"]})
    });
    let ready = events
        .iter()
        .position(|p| *p == json!({"state": "services_ready", "services": ["postgres"]}));
    assert!(pulled.is_some() && pulled < ready, "{events:?}");
    e.finish().await;
}

// Services that fail to start are the turn's failure, and expose nothing.
#[tokio::test]
async fn failed_services_are_the_turns_failure() {
    let Some(mut e) = setup().await else { return };
    with_caps(
        &mut e,
        SvcBackend {
            fail: Some("pull failed".into()),
            ..Default::default()
        },
        None,
    );
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    let mut env = HashMap::new();
    let (nets, failure) = te.wait(&mut env).await;
    assert!(nets.is_empty() && env.is_empty());
    assert_eq!(failure, "Couldn't start the run's services: pull failed");
    let ctx = Ctx::new(CancellationToken::new());
    assert!(te.service_env(&ctx).await.is_none());
    te.stop().await;
    e.finish().await;
}

// A turn that ends before its environment is up abandons the start rather
// than waiting for it.
#[tokio::test]
async fn stopping_abandons_a_start_in_progress() {
    let Some(mut e) = setup().await else { return };
    with_caps(
        &mut e,
        SvcBackend {
            hang: true,
            ..Default::default()
        },
        None,
    );
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    tokio::time::timeout(Duration::from_secs(10), te.stop())
        .await
        .expect("stop waits only for the abandoned start");
    assert!(te.abandoned.load(Ordering::SeqCst));
    e.finish().await;
}

// A chat turn starts behind the gate; failed services reach its shell
// commands and the timeline instead of failing it, and closing the gate
// removes it.
#[tokio::test]
async fn gated_chat_turn_survives_failed_services() {
    let Some(mut e) = setup().await else { return };
    let gate_dir = tempfile::tempdir().unwrap();
    with_caps(
        &mut e,
        SvcBackend {
            fail: Some("no image".into()),
            ..Default::default()
        },
        Some(Fake {
            dir: gate_dir.path().to_path_buf(),
            ..Default::default()
        }),
    );
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    let (env, close) = e
        .runner
        .gate_turn(&e.ctx, &c, &turn, &te)
        .await
        .expect("a chat turn is gated");
    let script = std::path::PathBuf::from(&env["BASH_ENV"]);
    let dir = script.parent().unwrap().to_path_buf();
    let failed = dir.join(super::super::turngate::GATE_FAILED_FILE);
    for _ in 0..100 {
        if failed.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let msg = std::fs::read_to_string(&failed).unwrap();
    assert!(
        msg.contains("Couldn't start the run's services: no image"),
        "{msg}"
    );
    close.stop().await;
    assert!(!dir.exists());
    assert!(
        lifecycle(&e, &c)
            .await
            .contains(&json!({"state": "services_failed",
        "reason": "Couldn't start the run's services: no image"}))
    );
    e.finish().await;
}

// Without a backend that starts anything there is nothing to gate on.
#[tokio::test]
async fn no_gate_without_an_environment_to_wait_for() {
    let Some(mut e) = setup().await else { return };
    let gate_dir = tempfile::tempdir().unwrap();
    {
        let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
        r.caps.turn_gate = Some(Arc::new(Fake {
            dir: gate_dir.path().to_path_buf(),
            ..Default::default()
        }));
    }
    let (c, turn) = coding_chat(&e).await;
    let te = e
        .runner
        .start_turn_environment(&e.ctx, &c, &format!("{}-{}", c.run.id, turn.seq));
    assert!(e.runner.gate_turn(&e.ctx, &c, &turn, &te).await.is_none());
    te.stop().await;
    e.finish().await;
}
