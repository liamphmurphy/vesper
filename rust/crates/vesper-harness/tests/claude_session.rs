//! Claude Code's stdio sessions against a scripted in-memory CLI: the
//! initialize handshake, policy control requests, recorded stream lines,
//! warm multi-turn sessions, steering, interrupts and cancellation.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio_util::sync::CancellationToken;

use vesper_harness::claude::ClaudeCode;
use vesper_harness::core::{Event, HarnessError, Turn, Usage, Workspace};
use vesper_harness::session::{
    PersistentSessionHarness, PolicyDecision, PolicyFn, SessionCallbacks, SessionControl,
    SessionHarness, SessionIo,
};

const TURN: &str = include_str!("../testdata/claude-turn.jsonl");

#[test]
fn tool_free_session_requests_prose_deltas_without_enabling_tools() {
    let mut turn = Turn::default();
    turn.spec.harness_options.insert(
        vesper_harness::agentdef::OPTION_NO_TOOLS.into(),
        "true".into(),
    );
    let inv = ClaudeCode::default()
        .session_invocation(&Workspace::default(), &turn)
        .unwrap();
    assert!(inv.argv.windows(2).any(|args| args == ["--tools", ""]));
    assert_eq!(
        inv.argv
            .iter()
            .filter(|s| *s == "--include-partial-messages")
            .count(),
        1
    );
}

/// The CLI's side of the pipes.
struct FakeCli {
    stdin: Lines<BufReader<DuplexStream>>,
    stdout: DuplexStream,
}

impl FakeCli {
    async fn recv(&mut self) -> Option<Value> {
        let line = self.stdin.next_line().await.unwrap()?;
        Some(serde_json::from_str(&line).unwrap())
    }

    async fn send(&mut self, v: &Value) {
        self.send_raw(&serde_json::to_string(v).unwrap()).await;
    }

    async fn send_raw(&mut self, line: &str) {
        self.stdout.write_all(line.as_bytes()).await.unwrap();
        self.stdout.write_all(b"\n").await.unwrap();
    }

    /// Answers the initialize request and returns it.
    async fn handshake(&mut self) -> Value {
        let init = self.recv().await.unwrap();
        self.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": init["request_id"]}}))
            .await;
        init
    }
}

fn pipes() -> (SessionIo, FakeCli) {
    let (stdin_w, stdin_r) = tokio::io::duplex(1 << 20);
    let (stdout_w, stdout_r) = tokio::io::duplex(1 << 20);
    (
        SessionIo {
            stdin: Box::new(stdin_w),
            stdout: Box::new(stdout_r),
        },
        FakeCli {
            stdin: BufReader::new(stdin_r).lines(),
            stdout: stdout_w,
        },
    )
}

#[derive(Default)]
struct Seen {
    events: Vec<Event>,
    sessions: Vec<String>,
    contexts: Vec<i64>,
    deltas: String,
    raw: usize,
    controls: Vec<Arc<dyn SessionControl>>,
    asked: Vec<(String, serde_json::Map<String, Value>)>,
}

fn callbacks(seen: &Arc<Mutex<Seen>>) -> SessionCallbacks {
    let s = seen.clone();
    let on_event = Arc::new(move |e: Event| s.lock().unwrap().events.push(e));
    let s = seen.clone();
    let on_session = Arc::new(move |id: &str| s.lock().unwrap().sessions.push(id.into()));
    let s = seen.clone();
    let on_ctx = Arc::new(move |n: i64| s.lock().unwrap().contexts.push(n));
    let s = seen.clone();
    let on_delta = Arc::new(move |d: &str| s.lock().unwrap().deltas.push_str(d));
    let s = seen.clone();
    let on_raw = Arc::new(move |_: &[u8]| s.lock().unwrap().raw += 1);
    let s = seen.clone();
    let on_control = Arc::new(move |c: Arc<dyn SessionControl>| s.lock().unwrap().controls.push(c));
    let s = seen.clone();
    // Allows Bash, denies everything else with a reason.
    let check: PolicyFn = Arc::new(move |tool: String, input| {
        s.lock().unwrap().asked.push((tool.clone(), input));
        Box::pin(async move {
            if tool == "Bash" {
                PolicyDecision::Allow
            } else {
                PolicyDecision::Deny(format!("{tool} needs approval"))
            }
        })
    });
    SessionCallbacks {
        on_event: Some(on_event),
        on_text_delta: Some(on_delta),
        on_session: Some(on_session),
        on_context_tokens: Some(on_ctx),
        on_raw: Some(on_raw),
        on_control: Some(on_control),
        check_tool: Some(check),
    }
}

fn turn(prompt: &str) -> Turn {
    Turn {
        prompt: prompt.into(),
        ..Turn::default()
    }
}

fn golden_turn_events() -> Vec<Value> {
    let g: Value =
        serde_json::from_str(include_str!("../testdata/claude_parse_turn.json")).unwrap();
    g["lines"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|l| l.as_array().unwrap().clone())
        .collect()
}

fn with_timeout<F: std::future::Future>(f: F) -> tokio::time::Timeout<F> {
    tokio::time::timeout(Duration::from_secs(10), f)
}

#[tokio::test]
async fn run_session_speaks_the_stdio_protocol() {
    let (io, mut cli) = pipes();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let cli_task = tokio::spawn(async move {
        let init = cli.handshake().await;
        assert_eq!(
            init,
            json!({"type": "control_request", "request_id": "init-1", "request": {
                "subtype": "initialize",
                "hooks": {"PreToolUse": [{"matcher": "*", "hookCallbackIds": ["vesper_policy"]}]},
            }})
        );
        let prompt = cli.recv().await.unwrap();
        assert_eq!(
            prompt,
            json!({"type": "user", "message": {"role": "user", "content": "claim PAY-214"}})
        );
        // Policy requests in both forms, plus malformed ones.
        cli.send(&json!({"type": "control_request", "request_id": "h1", "request": {"subtype": "hook_callback", "callback_id": "vesper_policy", "input": {"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "make test"}}}})).await;
        cli.send(&json!({"type": "control_request", "request_id": "c1", "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": {"file_path": "x"}}})).await;
        cli.send(&json!({"type": "control_request", "request_id": "c2", "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": null}})).await;
        cli.send(&json!({"type": "control_request", "request_id": "b1", "request": {"subtype": "can_use_tool", "input": [1]}})).await;
        cli.send(&json!({"type": "control_request", "request_id": "b2", "request": {"subtype": "mystery"}})).await;
        cli.send(&json!({"type": "control_request", "request_id": "b3"}))
            .await;
        let mut replies = std::collections::BTreeMap::new();
        for _ in 0..6 {
            let r = cli.recv().await.unwrap();
            replies.insert(r["response"]["request_id"].as_str().unwrap().to_string(), r);
        }
        let body = |id: &str| replies[id]["response"]["response"].clone();
        let err = |id: &str| replies[id]["response"]["error"].clone();
        assert_eq!(
            body("h1"),
            json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "allow"}})
        );
        assert_eq!(
            body("c1"),
            json!({"behavior": "deny", "message": "Write needs approval"})
        );
        assert_eq!(body("c2"), json!({"behavior": "allow", "updatedInput": {}}));
        assert_eq!(err("b1"), json!("invalid can_use_tool input"));
        assert_eq!(err("b2"), json!("unsupported control request: mystery"));
        assert_eq!(err("b3"), json!("invalid control request payload"));
        // An interrupt ack is a control_response the parser never sees.
        cli.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": "interrupt-1"}})).await;
        cli.send(&json!({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Claiming "}}})).await;
        for line in TURN.lines() {
            cli.send_raw(line).await;
        }
        // stdin closes on the result; the CLI may still print before exiting.
        assert!(cli.recv().await.is_none());
        cli.send_raw("trailing stderr noise").await;
    });
    let res = with_timeout(ClaudeCode::default().run_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &turn("claim PAY-214"),
        callbacks(&seen),
    ))
    .await
    .unwrap()
    .unwrap();
    cli_task.await.unwrap();

    assert_eq!(res.session_id, "5d1f0c2a-8b3e-4f6a-9c7d-1e2f3a4b5c6d");
    assert_eq!(res.usage.tool_calls, 2);
    assert_eq!(res.usage.cost_source, "harness");
    let seen = seen.lock().unwrap();
    let got: Vec<Value> = seen
        .events
        .iter()
        .map(|e| json!({"type": e.kind.as_str(), "payload": e.payload}))
        .collect();
    assert_eq!(got, golden_turn_events());
    assert_eq!(seen.sessions, vec!["5d1f0c2a-8b3e-4f6a-9c7d-1e2f3a4b5c6d"]);
    assert_eq!(seen.deltas, "Claiming ");
    assert_eq!(seen.controls.len(), 1);
    assert_eq!(seen.raw, 1 + 6 + 2 + TURN.lines().count() + 1);
    let asked: Vec<&str> = seen.asked.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(asked.len(), 3);
    assert!(
        seen.asked
            .iter()
            .any(|(t, i)| t == "Bash" && i["command"] == "make test")
    );
}

#[tokio::test]
async fn run_session_reports_initialize_errors() {
    let (io, mut cli) = pipes();
    let cli_task = tokio::spawn(async move {
        cli.recv().await.unwrap();
        cli.send(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": "init-1", "error": "bad hooks"}})).await;
        assert!(
            cli.recv().await.is_none(),
            "no prompt after a failed initialize"
        );
    });
    let err = with_timeout(ClaudeCode::default().run_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &turn("hi"),
        SessionCallbacks::default(),
    ))
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(err.to_string(), "harness: claude initialize: bad hooks");
    cli_task.await.unwrap();
}

#[tokio::test]
async fn no_tools_turns_deny_without_asking_and_missing_policy_fails_closed() {
    for (no_tools, want) in [
        (true, "This turn has no tools"),
        (false, vesper_harness::session::POLICY_UNAVAILABLE),
    ] {
        let (io, mut cli) = pipes();
        let mut t = turn("hi");
        if no_tools {
            t.spec
                .harness_options
                .insert("no_tools".into(), "true".into());
        }
        let cli_task = tokio::spawn(async move {
            cli.handshake().await;
            cli.recv().await.unwrap();
            cli.send(&json!({"type": "control_request", "request_id": "c1", "request": {"subtype": "can_use_tool", "tool_name": "Read", "input": {}}})).await;
            let r = cli.recv().await.unwrap();
            cli.send(
                &json!({"type": "result", "is_error": false, "result": "ok", "session_id": "s"}),
            )
            .await;
            r
        });
        let res = with_timeout(ClaudeCode::default().run_session(
            CancellationToken::new(),
            io,
            &Workspace::default(),
            &t,
            SessionCallbacks::default(),
        ))
        .await
        .unwrap()
        .unwrap();
        assert_eq!(res.final_text, "ok");
        let r = cli_task.await.unwrap();
        assert_eq!(
            r["response"]["response"],
            json!({"behavior": "deny", "message": want})
        );
    }
}

#[tokio::test]
async fn run_session_stops_on_cancel() {
    let (io, mut cli) = pipes();
    let cancel = CancellationToken::new();
    let c = cancel.clone();
    let cli_task = tokio::spawn(async move {
        cli.handshake().await;
        cli.recv().await.unwrap();
        c.cancel();
        // The harness closes stdin when it gives up.
        assert!(cli.recv().await.is_none());
    });
    let err = with_timeout(ClaudeCode::default().run_session(
        cancel,
        io,
        &Workspace::default(),
        &turn("hi"),
        SessionCallbacks::default(),
    ))
    .await
    .unwrap()
    .unwrap_err();
    assert!(matches!(err, HarnessError::Cancelled), "{err}");
    cli_task.await.unwrap();
}

#[tokio::test]
async fn steer_and_interrupt_write_control_frames() {
    let (io, mut cli) = pipes();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let cb = callbacks(&seen);
    let (prompted, wait_prompt) = tokio::sync::oneshot::channel();
    let cli_task = tokio::spawn(async move {
        cli.handshake().await;
        cli.recv().await.unwrap();
        prompted.send(()).unwrap();
        let mut got = Vec::new();
        for _ in 0..3 {
            got.push(cli.recv().await.unwrap());
        }
        cli.send(&json!({"type": "result", "is_error": false, "result": "ok"}))
            .await;
        got
    });
    let s = seen.clone();
    let steerer = tokio::spawn(async move {
        // Steer once the turn is underway, as the runner does.
        wait_prompt.await.unwrap();
        let ctrl = loop {
            if let Some(c) = s.lock().unwrap().controls.first().cloned() {
                break c;
            }
            tokio::task::yield_now().await;
        };
        assert!(ctrl.steer("   ").await.is_err(), "blank steer");
        ctrl.steer("pivot to tests").await.unwrap();
        ctrl.interrupt().await.unwrap();
        ctrl.interrupt().await.unwrap();
    });
    with_timeout(ClaudeCode::default().run_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &turn("hi"),
        cb,
    ))
    .await
    .unwrap()
    .unwrap();
    steerer.await.unwrap();
    let got = cli_task.await.unwrap();
    assert_eq!(
        got[0],
        json!({"type": "user", "message": {"role": "user", "content": "pivot to tests"}})
    );
    assert_eq!(
        got[1],
        json!({"type": "control_request", "request_id": "interrupt-1", "request": {"subtype": "interrupt"}})
    );
    assert_eq!(got[2]["request_id"], "interrupt-2");
}

/// Claude reports per-turn tokens but a cumulative session total_cost_usd:
/// each warm turn's cost is the delta from the previous turn's.
#[tokio::test]
async fn persistent_sessions_advance_the_usage_baseline() {
    let (io, mut cli) = pipes();
    // (total cost, input, cache read, cache creation, output)
    let fixtures = [
        (0.65, 100, 200, 50, 40),
        (0.90, 120, 500, 30, 60),
        (1.35, 150, 900, 20, 80),
    ];
    let cli_task = tokio::spawn(async move {
        // Noise and an unrelated control_request before the handshake are
        // ignored while opening.
        cli.recv().await.unwrap();
        cli.send_raw("booting").await;
        cli.send(&json!({"type": "control_response", "response": {"subtype": "success", "request_id": "init-1"}})).await;
        for (i, (cost, input, read, create, output)) in fixtures.into_iter().enumerate() {
            let msg = cli.recv().await.unwrap();
            assert_eq!(msg["message"]["content"], format!("turn {}", i + 1));
            let reply = format!("reply {}", i + 1);
            cli.send(&json!({"type": "assistant", "session_id": "s-warm", "message": {"content": [{"type": "text", "text": reply}]}})).await;
            cli.send(&json!({"type": "result", "session_id": "s-warm", "result": reply, "total_cost_usd": cost,
                "usage": {"input_tokens": input, "cache_read_input_tokens": read, "cache_creation_input_tokens": create, "output_tokens": output}})).await;
        }
        // A fourth turn dies mid-stream.
        cli.recv().await.unwrap();
        cli.send(&json!({"type": "assistant", "session_id": "s-warm", "message": {"content": "partial"}})).await;
    });
    let h = ClaudeCode {
        baseline: Usage {
            session_id: "s-warm".into(),
            session_cost_usd: 0.50,
            ..Usage::default()
        },
    };
    let mut sess = with_timeout(h.open_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &Turn {
            session_id: "s-warm".into(),
            ..Turn::default()
        },
        SessionCallbacks::default(),
    ))
    .await
    .unwrap()
    .unwrap();
    assert!(sess.alive());
    let want = [
        (0.15, 350, 200, 40),
        (0.25, 650, 500, 60),
        (0.45, 1070, 900, 80),
    ];
    for (i, (cost, input, cached, output)) in want.into_iter().enumerate() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let res = with_timeout(sess.run_turn(
            CancellationToken::new(),
            &turn(&format!("turn {}", i + 1)),
            callbacks(&seen),
        ))
        .await
        .unwrap()
        .unwrap();
        assert!(
            (res.usage.cost_usd - cost).abs() < 1e-9,
            "turn {i}: {:?}",
            res.usage
        );
        assert_eq!(res.usage.input_tokens, input);
        assert_eq!(res.usage.cached_tokens, cached);
        assert_eq!(res.usage.output_tokens, output);
        assert_eq!(res.final_text, format!("reply {}", i + 1));
        let usage_events = seen
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|e| e.kind.as_str() == "usage")
            .count();
        assert_eq!(usage_events, 1);
        assert_eq!(seen.lock().unwrap().controls.len(), 1, "control per turn");
    }
    let err = with_timeout(sess.run_turn(
        CancellationToken::new(),
        &turn("turn 4"),
        SessionCallbacks::default(),
    ))
    .await
    .unwrap()
    .unwrap_err();
    assert!(matches!(err, HarnessError::Io(_)), "{err}");
    assert!(!sess.alive());
    assert!(matches!(
        sess.run_turn(
            CancellationToken::new(),
            &turn("x"),
            SessionCallbacks::default()
        )
        .await,
        Err(HarnessError::ClosedPipe)
    ));
    sess.close().await.unwrap();
    cli_task.await.unwrap();
}

#[tokio::test]
async fn open_session_fails_on_eof_or_initialize_error() {
    let (io, mut cli) = pipes();
    tokio::spawn(async move {
        cli.recv().await.unwrap();
        cli.send_raw("{\"type\":\"system\"}").await;
        // Dropping the CLI ends stdout before the handshake.
    });
    let r = with_timeout(ClaudeCode::default().open_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &Turn::default(),
        SessionCallbacks::default(),
    ))
    .await
    .unwrap();
    assert!(matches!(r, Err(HarnessError::Io(_))));

    let (io, mut cli) = pipes();
    tokio::spawn(async move {
        cli.recv().await.unwrap();
        cli.send(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": "init-1", "error": "nope"}})).await;
        assert!(
            cli.recv().await.is_none(),
            "stdin closed after a failed open"
        );
    });
    let r = with_timeout(ClaudeCode::default().open_session(
        CancellationToken::new(),
        io,
        &Workspace::default(),
        &Turn::default(),
        SessionCallbacks::default(),
    ))
    .await
    .unwrap();
    match r {
        Err(e) => assert_eq!(e.to_string(), "harness: claude initialize: nope"),
        Ok(_) => panic!("opened"),
    }
}
