//! Ports of Go's `warm_session_test.go`, `warm_session_open_test.go` and
//! `warm_session_integration_test.go`.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::{HARNESS_CLAUDE_CODE, Resolved, Skill};
use vesper_harness::core::{HarnessError, Turn, TurnResult};
use vesper_harness::session::{PersistentSession, SessionCallbacks};

use super::*;
use crate::engine::backend::{Fake, ProcessWriter};
use crate::engine::runner_lifecycle::Config;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::RunTurn;

struct StubSession {
    alive: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    proc_done: CancellationToken,
}

impl PersistentSession for StubSession {
    fn run_turn<'a>(
        &'a mut self,
        _cancel: CancellationToken,
        _turn: &'a Turn,
        _cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async { Ok(TurnResult::default()) })
    }
    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
    fn close(&mut self) -> BoxFuture<'_, Result<(), HarnessError>> {
        self.alive.store(false, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
        // Closing stdin ends the process (Go's stubStdinCloser).
        self.proc_done.cancel();
        Box::pin(async { Ok(()) })
    }
}

/// A process that exits once its session closes (Go `stubWarmProc`).
struct StubProc {
    done: CancellationToken,
}

impl Process for StubProc {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        Some(Box::new(tokio::io::sink()))
    }
    fn take_stdout(&self) -> Option<ProcessReader> {
        Some(Box::new(tokio::io::empty()))
    }
    fn take_stderr(&self) -> Option<ProcessReader> {
        Some(Box::new(tokio::io::empty()))
    }
    fn interrupt(&self) -> io::Result<()> {
        Ok(())
    }
    fn kill(&self) -> io::Result<()> {
        self.done.cancel();
        Ok(())
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async {
            self.done.cancelled().await;
            Ok(0)
        })
    }
}

fn stub_session(
    run_id: Uuid,
    fp: &str,
    agent: Uuid,
    tok: Uuid,
    revoked: Arc<AtomicI32>,
) -> (Arc<WarmSession>, Arc<AtomicBool>) {
    let done = CancellationToken::new();
    let alive = Arc::new(AtomicBool::new(true));
    let closed = Arc::new(AtomicBool::new(false));
    let sess = StubSession {
        alive,
        closed: Arc::clone(&closed),
        proc_done: done.clone(),
    };
    let revoke: RevokeFn = Arc::new(move |a, t| {
        let revoked = Arc::clone(&revoked);
        Box::pin(async move {
            if a == agent && t == tok {
                revoked.fetch_add(1, Ordering::SeqCst);
            }
        })
    });
    let ws = WarmSession::new(
        run_id,
        fp.into(),
        Arc::new(StubProc { done }),
        None,
        Box::new(sess),
        None,
        agent,
        tok,
        HashMap::new(),
        Some(revoke),
    );
    (ws, closed)
}

async fn until(what: &str, d: Duration, cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + d;
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn fingerprint_is_order_independent_and_tracks_what_the_process_booted_with() {
    let spec = Resolved {
        harness: HARNESS_CLAUDE_CODE.into(),
        model: "claude-sonnet-4-6".into(),
        skills: vec![
            Skill {
                name: "b".into(),
                body: "B".into(),
                ..Skill::default()
            },
            Skill {
                name: "a".into(),
                body: "A".into(),
                ..Skill::default()
            },
        ],
        harness_options: [("effort", "low"), ("readonly", "true")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..Resolved::default()
    };
    let files = HashMap::from([
        ("a.txt".to_string(), b"one".to_vec()),
        ("b.txt".to_string(), b"two".to_vec()),
    ]);
    let env = HashMap::from([
        ("K1".to_string(), "V1".to_string()),
        ("K2".to_string(), "V2".to_string()),
    ]);
    let fp1 = warm_session_fingerprint(&spec, "/ws", b"instructions", &files, &env);
    let mut spec2 = spec.clone();
    spec2.skills.reverse();
    assert_eq!(
        fp1,
        warm_session_fingerprint(&spec2, "/ws", b"instructions", &files, &env),
        "fingerprint should be order-independent"
    );
    let mut spec3 = spec.clone();
    spec3
        .harness_options
        .insert("effort".to_string(), "high".to_string());
    assert_ne!(
        fp1,
        warm_session_fingerprint(&spec3, "/ws", b"instructions", &files, &env),
        "changing effort must invalidate the fingerprint"
    );
    assert_ne!(
        fp1,
        warm_session_fingerprint(&spec, "/ws", b"updated memory index", &files, &env),
        "changing the instructions section must invalidate the fingerprint"
    );
}

#[test]
fn start_failure_reports_the_last_stderr_lines() {
    let env = HashMap::from([("K".to_string(), "secret-value".to_string())]);
    let got = harness_start_failure(
        "claude-code",
        b"[stderr] one\n[stderr] two\r\n[stderr] progress\rthree\n[stderr] four secret-value\n",
        &env,
    );
    assert_eq!(
        got,
        "claude-code stopped before it was ready: two; three; four [redacted]"
    );
    assert_eq!(harness_start_failure("x", b"\n\n", &env), "");
    // Blank stderr lines are skipped, not reported as "[stderr]".
    assert_eq!(
        harness_start_failure("x", b"[stderr] \n[stderr] \n", &env),
        ""
    );
    assert_eq!(
        harness_start_failure(
            "x",
            b"[stderr] boom\n[stderr] \n[stderr] \n[stderr] \n",
            &env
        ),
        "x stopped before it was ready: boom"
    );
    assert_eq!(
        harness_start_failure(
            "x",
            b"[stderr] No conversation found with session ID: a\n",
            &env
        ),
        ""
    );
    let long = format!("[stderr] {}\n", "é".repeat(700));
    let got = harness_start_failure("x", long.as_bytes(), &env);
    assert!(got.ends_with(&format!("…{}", "é".repeat(600))), "{got}");
}

#[tokio::test]
async fn pool_hands_back_matches_and_closes_idle_or_stale_sessions() {
    let pool = Arc::new(WarmSessionPool::default());
    let (run, agent, tok) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let revoked = Arc::new(AtomicI32::new(0));

    let (ws, closed) = stub_session(run, "fp-1", agent, tok, Arc::clone(&revoked));
    pool.put(Arc::clone(&ws), Duration::from_secs(2));
    // A matching fingerprint hands back the live session without revoking.
    let got = pool.take(run, "fp-1").expect("warm hit");
    assert!(Arc::ptr_eq(&got, &ws));
    assert_eq!(revoked.load(Ordering::SeqCst), 0);

    // Re-parked with a short TTL, idling closes it and revokes its token.
    pool.put(got, Duration::from_millis(60));
    until("idle expiry", Duration::from_secs(2), || {
        revoked.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(pool.len(), 0);

    // A changed fingerprint misses and closes the parked session.
    let (ws2, closed2) = stub_session(run, "fp-1", agent, tok, Arc::clone(&revoked));
    pool.put(ws2, Duration::from_secs(5));
    assert!(pool.take(run, "fp-2").is_none());
    until("mismatch eviction", Duration::from_secs(2), || {
        revoked.load(Ordering::SeqCst) == 2
    })
    .await;
    assert!(closed2.load(Ordering::SeqCst));

    // Evicting and shutting down close what's parked.
    let (ws3, closed3) = stub_session(run, "fp-3", agent, tok, Arc::clone(&revoked));
    pool.put(ws3, Duration::from_secs(60));
    pool.evict(run).await;
    assert!(closed3.load(Ordering::SeqCst));
    let (ws4, closed4) = stub_session(Uuid::new_v4(), "fp-4", agent, tok, Arc::clone(&revoked));
    pool.put(ws4, Duration::from_secs(60));
    pool.close_all().await;
    assert!(closed4.load(Ordering::SeqCst));
    assert_eq!(revoked.load(Ordering::SeqCst), 4);
    assert_eq!(pool.len(), 0);
}

#[tokio::test]
async fn a_dead_session_is_not_parked() {
    let pool = Arc::new(WarmSessionPool::default());
    let revoked = Arc::new(AtomicI32::new(0));
    let (ws, closed) = stub_session(
        Uuid::new_v4(),
        "fp",
        Uuid::new_v4(),
        Uuid::new_v4(),
        Arc::clone(&revoked),
    );
    pool.put(Arc::clone(&ws), Duration::ZERO);
    pool.close_all().await; // joins the background close
    assert!(closed.load(Ordering::SeqCst));
    assert_eq!(revoked.load(Ordering::SeqCst), 1);
}

/// A runner on the test's database with warm sessions on, whose `claude` is
/// the Python stream-json stand-in at `script`.
fn warm_runner(e: &Env, script: &std::path::Path) -> Arc<Runner> {
    let cfg = Config {
        id: "warm-runner".into(),
        max_concurrent: 2,
        mcp_url: "http://127.0.0.1:9/mcp".into(),
        grace: Duration::from_secs(3),
        version: "test".into(),
        warm_session_ttl: Duration::from_secs(60),
        ..Config::default()
    };
    let backend = Fake {
        dir: e.dir.path().join("warm-work"),
        bins: HashMap::from([("claude".to_string(), script.to_string_lossy().into_owned())]),
        env: None,
    };
    Arc::new(Runner::new(cfg, e.pool.clone(), Arc::new(backend)))
}

/// A Python stand-in for Claude Code's stream-json mode: `before_init`
/// (Python, indented 8 spaces) runs before it answers `initialize`; then it
/// answers each turn with "Warm reply number N." and logs each boot to
/// `boots`.
fn warm_claude(e: &Env, before_init: &str, boots: &std::path::Path) -> std::path::PathBuf {
    let before = if before_init.trim().is_empty() {
        "        pass".to_string()
    } else {
        before_init
            .trim()
            .lines()
            .map(|l| format!("        {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys, time

with open({boots:?}, "a") as f:
    f.write("boot\n")

turn = 0
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    t = msg.get("type")
    if t == "control_request":
{before}
        print(json.dumps({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": msg.get("request_id", "")}},
        }}), flush=True)
    elif t == "user":
        turn += 1
        reply = f"Warm reply number {{turn}}."
        print(json.dumps({{
            "type": "stream_event",
            "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": reply}}}},
        }}), flush=True)
        print(json.dumps({{"type": "assistant", "session_id": "warm-sess-1",
            "message": {{"content": [{{"type": "text", "text": reply}}]}}}}), flush=True)
        print(json.dumps({{"type": "result", "session_id": "warm-sess-1", "result": reply}}), flush=True)
"#,
        boots = boots.to_string_lossy()
    );
    let path = e.dir.path().join(format!("warm-claude-{}", Uuid::new_v4()));
    std::fs::write(&path, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

pub(crate) async fn chat_state(e: &Env, chat: Uuid) -> String {
    sqlx::query_scalar("SELECT state FROM chat_sessions WHERE id = $1")
        .bind(chat)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

pub(crate) async fn messages(e: &Env, chat: Uuid, role: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT body_md FROM chat_messages WHERE session_id = $1 AND role = $2 ORDER BY seq",
    )
    .bind(chat)
    .bind(role)
    .fetch_all(&e.pool)
    .await
    .unwrap()
}

/// Runs `f` on a thread with a 16 MiB stack. Unoptimized, the poll frames
/// of `Runner::run_turn` (about 1.1 MiB) and `Runner::turn` (about 460 KiB)
/// don't share slots between awaits, so a full turn overflows a 2 MiB thread
/// stack (measured from the debug test binary's prologues; boxing the
/// sub-futures at the call sites doesn't shrink them). Splitting those two
/// functions is what would let a turn run on a default tokio worker in a
/// debug build.
pub(crate) fn big_stack<F>(f: impl FnOnce() -> F + Send + 'static)
where
    F: std::future::Future<Output = ()>,
{
    let t = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(f());
        })
        .unwrap();
    if let Err(p) = t.join() {
        std::panic::resume_unwind(p);
    }
}

/// Runs the chat's pending turn on `r` directly, as a claimed turn (the
/// chat's start, which needs the unported `chat_setup_credentials_done`, is
/// skipped: the workspace is just created).
pub(crate) async fn claim_turn(r: &Arc<Runner>, e: &Env, chat: Uuid) -> RunTurn {
    let run: Uuid = sqlx::query_scalar("SELECT current_run_id FROM chat_sessions WHERE id = $1")
        .bind(chat)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET state = 'running', wait_reason = NULL WHERE id = $1")
        .bind(run)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE chat_sessions SET state = 'running' WHERE id = $1")
        .bind(chat)
        .execute(&e.pool)
        .await
        .unwrap();
    let turn: Uuid = sqlx::query_scalar(
        "UPDATE run_turns SET status = 'running' WHERE run_id = $1 AND status <> 'done' RETURNING id",
    )
    .bind(run)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    r.backend
        .ensure_workspace(&e.ctx.cancel, &run.to_string())
        .await
        .unwrap();
    crate::store::runner::lock_turn(&e.pool, turn)
        .await
        .unwrap()
        .unwrap()
}

pub(crate) async fn run_turn(r: &Arc<Runner>, e: &Env, chat: Uuid) {
    let turn = claim_turn(r, e, chat).await;
    tokio::time::timeout(Duration::from_secs(30), Box::pin(r.turn(&e.ctx, turn)))
        .await
        .expect("turn timed out");
}

/// A default persona that can't code: a coding chat's push credentials and
/// code review aren't ported yet.
pub(crate) async fn talker(e: &Env) -> crate::personas::store::Persona {
    let ps = crate::personas::service::Service {
        pool: e.pool.clone(),
    };
    let owner = crate::personas::service::Owner {
        workspace_id: e.ws,
        user_id: e.me,
    };
    ps.create(
        owner,
        &crate::personas::service::NewInput {
            name: "Talker".to_owned(),
            is_default: true,
            code: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn start_chat(e: &Env, body: &str) -> Uuid {
    let input = ChatInput {
        title: "Warm".into(),
        no_repo: true,
        message: Some(ChatMessageInput {
            body: body.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let p = talker(e).await;
    let input = ChatInput {
        persona_id: Some(p.id),
        ..input
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let harness: String = sqlx::query_scalar("SELECT harness FROM runs WHERE id = $1")
        .bind(chat.current_run_id.expect("chat run"))
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(harness, HARNESS_CLAUDE_CODE);
    chat.id
}

async fn turn_timing_warm_flags(e: &Env, chat: Uuid) -> Vec<bool> {
    let payloads: Vec<Value> = sqlx::query_scalar(
        "SELECT e.payload FROM run_events e JOIN chat_sessions s ON s.id = $1
         WHERE e.run_id = s.current_run_id AND e.type = 'lifecycle'
           AND e.payload->>'state' = 'turn_timing' ORDER BY e.seq",
    )
    .bind(chat)
    .fetch_all(&e.pool)
    .await
    .unwrap();
    payloads
        .iter()
        .map(|p| p["warm_session"].as_bool().unwrap_or(false))
        .collect()
}

// Two back-to-back chat turns run on one harness process, and the second
// says it was warm.
#[test]
fn a_warm_chat_session_reuses_its_process_across_turns() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let boots = e.dir.path().join("boots.log");
        let r = warm_runner(&e, &warm_claude(&e, "", &boots));
        let chat = start_chat(&e, "first spoken question").await;
        let run_of = |chat: Uuid| {
            let pool = e.pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT current_run_id FROM chat_sessions WHERE id = $1",
                )
                .bind(chat)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let first_run = run_of(chat).await;
        run_turn(&r, &e, chat).await;
        assert_eq!(
            chat_state(&e, chat).await,
            "idle",
            "{:?}",
            messages(&e, chat, "system").await
        );
        assert_eq!(r.warm_sessions.len(), 1, "the session is parked");

        e.runs
            .post_chat_message(
                e.ws,
                e.me,
                chat,
                ChatMessageInput {
                    body: "second spoken question".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(run_of(chat).await, first_run, "the chat continues its run");
        run_turn(&r, &e, chat).await;
        assert_eq!(
            chat_state(&e, chat).await,
            "idle",
            "{:?}",
            messages(&e, chat, "system").await
        );

        assert_eq!(
            messages(&e, chat, "assistant").await,
            vec!["Warm reply number 1.", "Warm reply number 2."]
        );
        assert_eq!(std::fs::read_to_string(&boots).unwrap(), "boot\n");
        assert_eq!(turn_timing_warm_flags(&e, chat).await, vec![false, true]);

        r.close_warm_sessions().await;
        assert_eq!(r.warm_sessions.len(), 0);
        // Closing revoked the turn token the parked session kept.
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_tokens WHERE kind = 'run' AND revoked_at IS NULL",
        )
        .fetch_one(&e.pool)
        .await
        .unwrap();
        assert_eq!(live, 0, "unrevoked turn tokens");
        e.finish().await;
    });
}

// A harness that writes a lot to stderr before answering `initialize` must
// not deadlock the turn.
#[test]
fn opening_a_session_drains_stderr() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let boots = e.dir.path().join("boots.log");
        let script = warm_claude(
            &e,
            "sys.stderr.write(\"warning: noisy startup\\n\" * 50000)\nsys.stderr.flush()",
            &boots,
        );
        let r = warm_runner(&e, &script);
        let chat = start_chat(&e, "hello").await;
        run_turn(&r, &e, chat).await;
        assert_eq!(
            messages(&e, chat, "assistant").await,
            vec!["Warm reply number 1."]
        );
        r.close_warm_sessions().await;
        e.finish().await;
    });
}

// A harness that exits before answering `initialize` fails the turn with
// what it printed, rather than a bare exit code.
#[test]
fn a_session_that_fails_to_open_reports_its_stderr() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let boots = e.dir.path().join("boots.log");
        let script = warm_claude(
            &e,
            "sys.stderr.write(\"Error: unable to get local issuer certificate\\n\")\nsys.stderr.flush()\nsys.exit(1)",
            &boots,
        );
        let r = warm_runner(&e, &script);
        let chat = start_chat(&e, "hello").await;
        run_turn(&r, &e, chat).await;
        assert_eq!(chat_state(&e, chat).await, "failed");
        let system = messages(&e, chat, "system").await;
        assert!(
            system
                .last()
                .is_some_and(|m| m.contains("unable to get local issuer certificate")),
            "failure message = {system:?}, want the harness's stderr"
        );
        assert_eq!(r.warm_sessions.len(), 0);
        e.finish().await;
    });
}

// Stopping a chat whose harness never finishes starting stops it, rather
// than waiting out the turn's runtime budget.
#[test]
fn stopping_a_chat_stops_a_session_that_never_opens() {
    big_stack(|| async {
        let Some(e) = setup().await else { return };
        let boots = e.dir.path().join("boots.log");
        let r = warm_runner(&e, &warm_claude(&e, "time.sleep(3600)", &boots));
        let chat = start_chat(&e, "hello").await;
        let turn = claim_turn(&r, &e, chat).await;
        let running = {
            let r = Arc::clone(&r);
            let ctx = e.ctx.clone();
            tokio::spawn(async move { Box::pin(r.turn(&ctx, turn)).await })
        };
        until("the harness to start", Duration::from_secs(15), || {
            boots.exists()
        })
        .await;
        e.runs.cancel_chat(e.ws, e.me, chat).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("the stopped turn is still running")
            .unwrap();
        assert_eq!(chat_state(&e, chat).await, "idle");
        assert_eq!(r.warm_sessions.len(), 0);
        e.finish().await;
    });
}

// A stderr line longer than Go's 4 MiB scanner buffer ends the tail, as
// Go's scanner does, and the rest of the stream is drained.
#[tokio::test]
async fn an_overlong_stderr_line_ends_the_tail() {
    let mut input = b"[early]\n".to_vec();
    input.extend(std::iter::repeat_n(b'a', STDERR_MAX_LINE + 1));
    input.extend_from_slice(b"\nlate\n");
    let tail = StderrTail {
        buf: Mutex::new(Vec::new()),
        done: CancellationToken::new(),
        task: Mutex::new(None),
    };
    let rd: ProcessReader = Box::new(std::io::Cursor::new(input));
    read_tail(Some(rd), &tail).await;
    assert_eq!(tail.take(), b"[stderr] [early]\n");
}
