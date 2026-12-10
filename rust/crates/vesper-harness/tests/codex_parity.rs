//! Codex parity with Go's `server/internal/harness`: the exec parser over
//! Go's own fixtures, and both app-server session paths replayed against
//! the server script Go ran, asserting byte-identical client requests and
//! identical events and results. The `codex_*.json` fixtures were dumped by
//! a throwaway Go test from the Go adapter.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vesper_harness::agentdef::{Mode, Resolved, ResolvedScope, Source};
use vesper_harness::codex::Codex;
use vesper_harness::core::{
    Event, EventType, Harness, HarnessError, ImageAttachment, PriceTable, Turn, TurnResult, Usage,
    Workspace,
};
use vesper_harness::session::{
    PersistentSessionHarness, PolicyDecision, PolicyFn, SessionCallbacks, SessionControl,
    SessionHarness, SessionIo,
};

/// Go encodes whole floats as integers; compare every number as f64.
fn norm(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
        other => other.clone(),
    }
}

fn events_json(evs: &[Event]) -> Value {
    Value::Array(
        evs.iter()
            .map(|e| json!({"type": e.kind.as_str(), "payload": Value::Object(e.payload.clone())}))
            .collect(),
    )
}

/// Go's nil slices encode as null.
fn list(v: Vec<Value>) -> Value {
    if v.is_empty() {
        Value::Null
    } else {
        Value::Array(v)
    }
}

fn result_json(r: &TurnResult) -> Value {
    json!({
        "usage_limited": r.usage_limited,
        "session_id": r.session_id,
        "usage": serde_json::to_value(&r.usage).unwrap(),
        "is_error": r.is_error,
        "error": r.error,
        "final": r.final_text,
        "opening": r.opening,
        "images": list(r.images.iter().map(|s| json!(s)).collect()),
        "rate_limits": list(r.rate_limits.clone()),
    })
}

fn fixture(name: &str) -> Value {
    let path = format!("{}/testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn testdata(name: &str) -> String {
    let path = format!("{}/testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(path).unwrap()
}

fn parse(h: &Codex, model: &str, lines: &[&str]) -> (Vec<Vec<Event>>, TurnResult) {
    let mut p = h.new_parser(model);
    let evs = lines.iter().map(|l| p.line(l.as_bytes())).collect();
    (evs, p.result())
}

#[test]
fn codex_exec_parser_matches_go() {
    for (jsonl, golden) in [
        ("codex-turn.jsonl", "codex_turn.json"),
        ("codex-auth-error.jsonl", "codex_auth_error.json"),
    ] {
        let want = fixture(golden);
        let src = testdata(jsonl);
        let lines: Vec<&str> = src.trim_end_matches('\n').split('\n').collect();
        let (evs, res) = parse(&Codex::default(), want["model"].as_str().unwrap(), &lines);
        let got: Vec<Value> = evs.iter().map(|e| events_json(e)).collect();
        assert_eq!(norm(&Value::Array(got)), norm(&want["lines"]), "{jsonl}");
        assert_eq!(norm(&result_json(&res)), norm(&want["result"]), "{jsonl}");
    }
}

#[test]
fn codex_exec_turn_shape() {
    let src = testdata("codex-turn.jsonl");
    let lines: Vec<&str> = src.lines().collect();
    let (evs, res) = parse(&Codex::default(), "gpt-5-codex", &lines);
    let kinds: Vec<&str> = evs.iter().flatten().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "lifecycle",
            "tool_call",
            "tool_result",
            "message",
            "tool_call",
            "tool_result",
            "tool_call",
            "message",
            "usage"
        ]
    );
    assert!(res.usage.shell_output_bytes > 0 && res.usage.other_output_bytes > 0);
    // 8000 uncached × 1.25 + 12000 cached × 0.125 + 3000 × 10, per million.
    assert_eq!(res.usage.cost_source, "computed");
    assert!((res.usage.cost_usd - 0.0415).abs() < 1e-4);
}

#[test]
fn codex_exec_unknown_cost_and_configured_price() {
    let line = r#"{"type":"turn.completed","usage":{"input_tokens":1000000,"cached_input_tokens":250000,"output_tokens":100000}}"#;
    let (evs, res) = parse(&Codex::default(), "unpriced-model", &[line]);
    assert_eq!(res.usage.cost_source, "unknown");
    assert_eq!(evs[0][0].payload["cost_known"], json!(false));
    assert!(!evs[0][0].payload.contains_key("cost_usd"));
    let priced = Codex {
        prices: PriceTable::from([(
            "unpriced-model".to_string(),
            serde_json::from_value(json!({"input_per_million": 2, "cached_input_per_million": 0.2, "output_per_million": 10})).unwrap(),
        )]),
        ..Codex::default()
    };
    let (_, res) = parse(&priced, "unpriced-model", &[line]);
    assert_eq!(res.usage.cost_source, "computed");
    assert!((res.usage.cost_usd - 2.55).abs() < 1e-12);
}

#[test]
fn codex_exec_mcp_failures_are_errors() {
    let (evs, _) = parse(
        &Codex::default(),
        "test",
        &[
            r#"{"type":"item.completed","item":{"id":"a","type":"mcp_tool_call","server":"vesper","tool":"whoami","status":"completed","error":{"message":"approval required"}}}"#,
            r#"{"type":"item.completed","item":{"id":"b","type":"mcp_tool_call","server":"vesper","tool":"whoami","status":"completed","result":{"isError":true,"content":[]}}}"#,
            r#"{"type":"item.completed","item":{"id":"c","type":"mcp_tool_call","server":"lazyagents","tool":"whoami","status":"completed","error":{"message":"legacy server name"}}}"#,
        ],
    );
    for ev in evs {
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].payload["is_error"], json!(true));
        assert_eq!(ev[0].str_field("tool"), "whoami");
    }
}

#[test]
fn codex_exec_resume_usage_uses_deltas() {
    let baseline = Usage {
        session_id: "same".into(),
        session_input_tokens: 131141,
        session_output_tokens: 446,
        session_cached_tokens: 112256,
        ..Usage::default()
    };
    let h = Codex {
        baseline,
        ..Codex::default()
    };
    let (_, res) = parse(
        &h,
        "unpriced-model",
        &[
            r#"{"type":"thread.started","thread_id":"same"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":194826,"cached_input_tokens":175488,"output_tokens":624}}"#,
        ],
    );
    let u = res.usage;
    assert_eq!(
        (
            u.input_tokens,
            u.output_tokens,
            u.cached_tokens,
            u.session_input_tokens
        ),
        (63685, 178, 63232, 194826)
    );
    // A fresh session must not subtract the previous session's usage.
    let (_, res) = parse(
        &h,
        "unpriced-model",
        &[
            r#"{"type":"thread.started","thread_id":"new"}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":200,"cached_input_tokens":100,"output_tokens":30}}"#,
        ],
    );
    assert_eq!((res.usage.input_tokens, res.usage.output_tokens), (200, 30));
    // Codex reports only cumulative totals: context size stays unknown.
    assert_eq!(res.usage.context_tokens, 0);
}

#[test]
fn codex_exec_hook_trust_notice_is_not_an_error() {
    let mut p = Codex::default().new_parser("test");
    let line = "{\"type\":\"error\",\"message\":\"`--dangerously-bypass-hook-trust` is enabled. Enabled hooks may run without review for this invocation.\"}";
    let evs = p.line(line.as_bytes());
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].kind, EventType::Lifecycle);
    assert_eq!(evs[0].str_field("state"), "harness_notice");
    assert!(p.line(line.as_bytes()).is_empty(), "duplicate notice");
    assert!(p.result().error.is_empty() && !p.result().is_error);
    let evs = p.line(br#"{"type":"error","message":"Actual hook execution failed"}"#);
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].kind, EventType::Error);
    assert_eq!(p.result().error, "Actual hook execution failed");
}

#[test]
fn codex_exec_usage_limits() {
    for (line, want) in [
        (
            r#"{"type":"turn.failed","error":{"message":"usage_limit_reached"}}"#,
            true,
        ),
        (r#"{"type":"error","message":"Rate limit reached"}"#, true),
        (
            r#"{"type":"turn.failed","error":{"message":"Invalid API key"}}"#,
            false,
        ),
        (
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Implemented usage limit handling"}}"#,
            false,
        ),
    ] {
        let (_, res) = parse(&Codex::default(), "test", &[line]);
        assert_eq!(res.usage_limited, want, "{line}");
    }
}

#[test]
fn codex_exec_streams_reply_blocks_from_snapshots() {
    let mut p = Codex::default().new_parser("test");
    let snap = |text: &str| {
        json!({"type": "item.updated", "item": {"id": "m1", "type": "agent_message", "text": text}})
            .to_string()
    };
    assert!(p.line(snap("Here:\n```ap").as_bytes()).is_empty());
    let evs = p.line(snap("Here:\n```app\n<div>").as_bytes());
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].str_field("state"), "reply_block");
    assert_eq!(evs[0].str_field("kind"), "app");
    // Inside the fence, nothing more until a heartbeat is due.
    assert!(
        p.line(snap("Here:\n```app\n<div>\n```mermaid\n").as_bytes())
            .is_empty()
    );
}

// ---- app-server sessions -------------------------------------------------

/// Plays Go's server script: `send` lines go to the client, `recv` steps
/// read (and record) the client's next line. Afterwards it records whatever
/// the client still writes until it closes stdin.
async fn serve(steps: Vec<Value>, c2s: DuplexStream, s2c: DuplexStream) -> Vec<String> {
    let mut lines = BufReader::new(c2s).lines();
    let mut out = s2c;
    let mut got = Vec::new();
    for st in steps {
        if let Some(send) = st.get("send").and_then(Value::as_str) {
            out.write_all(format!("{send}\n").as_bytes()).await.unwrap();
            continue;
        }
        let want = st["recv"].as_str().unwrap();
        let line = lines
            .next_line()
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("EOF before {want}"));
        let method = serde_json::from_str::<Value>(&line).unwrap()["method"]
            .as_str()
            .unwrap_or("")
            .to_string();
        assert!(
            method == want || (want == "reply" && method.is_empty()),
            "want {want}, got {line}"
        );
        got.push(line);
    }
    while let Some(line) = lines.next_line().await.unwrap() {
        got.push(line);
    }
    got
}

#[derive(Default)]
struct Rec {
    events: Vec<Event>,
    deltas: Vec<Value>,
    sessions: Vec<Value>,
    context: Vec<Value>,
    policy: Vec<Value>,
}

type Slot = Arc<Mutex<Option<Arc<dyn SessionControl>>>>;

/// Records every callback; its policy is the one Go's golden test used.
fn callbacks(rec: &Arc<Mutex<Rec>>, slot: &Slot) -> SessionCallbacks {
    let (r1, r2, r3, r4, r5) = (
        rec.clone(),
        rec.clone(),
        rec.clone(),
        rec.clone(),
        rec.clone(),
    );
    let slot = slot.clone();
    let policy: PolicyFn = Arc::new(move |tool: String, input: Map<String, Value>| {
        r5.lock()
            .unwrap()
            .policy
            .push(json!({"tool": tool, "input": input}));
        let decision = match (tool.as_str(), input.get("command"), input.get("file_path")) {
            ("Bash", Some(c), _) if c == "ls" => PolicyDecision::Allow,
            ("Edit", _, Some(p)) if p == "/workspace/src" => PolicyDecision::Allow,
            ("Bash", ..) => PolicyDecision::Deny("nope".into()),
            _ => PolicyDecision::Deny(String::new()),
        };
        Box::pin(async move { decision })
    });
    SessionCallbacks {
        on_event: Some(Arc::new(move |e| r1.lock().unwrap().events.push(e))),
        on_text_delta: Some(Arc::new(move |s: &str| {
            r2.lock().unwrap().deltas.push(json!(s))
        })),
        on_session: Some(Arc::new(move |s: &str| {
            r3.lock().unwrap().sessions.push(json!(s))
        })),
        on_context_tokens: Some(Arc::new(move |n| r4.lock().unwrap().context.push(json!(n)))),
        on_control: Some(Arc::new(move |c| *slot.lock().unwrap() = Some(c))),
        check_tool: Some(policy),
        ..SessionCallbacks::default()
    }
}

fn dump(rec: &Arc<Mutex<Rec>>) -> Value {
    let r = std::mem::take(&mut *rec.lock().unwrap());
    json!({
        "events": events_json(&r.events),
        "deltas": list(r.deltas),
        "sessions": list(r.sessions),
        "context_tokens": list(r.context),
        "policy": list(r.policy),
    })
}

fn pipes() -> (SessionIo, DuplexStream, DuplexStream) {
    let (stdin, c2s) = tokio::io::duplex(1 << 16);
    let (stdout, s2c) = tokio::io::duplex(1 << 16);
    let io = SessionIo {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
    };
    (io, c2s, s2c)
}

fn scopes(scope: &str) -> Vec<ResolvedScope> {
    vec![ResolvedScope {
        scope: scope.into(),
        mode: Mode::Allowed,
        source: Source::Agent,
    }]
}

fn codex_from(want: &Value) -> Codex {
    Codex {
        prices: serde_json::from_value(want["prices"].clone()).unwrap(),
        baseline: serde_json::from_value(want.get("baseline").cloned().unwrap_or(json!({})))
            .unwrap(),
    }
}

#[tokio::test]
async fn codex_run_session_matches_go() {
    let want = fixture("codex_run_session.json");
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api/mcp".into(),
        token: "tok".into(),
        token_env: "VESPER_TOKEN".into(),
        dependency_cache_dir: "/cache".into(),
        ..Workspace::default()
    };
    let spec = Resolved {
        harness: "codex".into(),
        model: "gpt-6-codex".into(),
        harness_options: [("effort".to_string(), "low".to_string())].into(),
        scopes: scopes("tests:run"),
        ..Resolved::default()
    };
    let turn = Turn {
        spec,
        prompt: "fix it".into(),
        session_id: "t-old".into(),
        system_append: "Be brief.".into(),
        images: vec![
            ImageAttachment::path("a.png"),
            ImageAttachment::path("/abs/b.png"),
            ImageAttachment::path("../up/c.png"),
        ],
        ..Turn::default()
    };
    let (io, c2s, s2c) = pipes();
    let steps = want["steps"].as_array().unwrap().clone();
    let server = tokio::spawn(serve(steps, c2s, s2c));
    let rec = Arc::new(Mutex::new(Rec::default()));
    let slot = Slot::default();
    let codex = codex_from(&want);
    let res = codex
        .run_session(
            CancellationToken::new(),
            io,
            &ws,
            &turn,
            callbacks(&rec, &slot),
        )
        .await
        .unwrap();
    let lines = server.await.unwrap();
    let want_lines: Vec<&str> = want["client_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines, want_lines, "client requests differ from Go's bytes");
    assert_eq!(norm(&dump(&rec)), norm(&want["callbacks"]));
    assert_eq!(norm(&result_json(&res)), norm(&want["result"]));
}

#[tokio::test]
async fn codex_persistent_session_matches_go() {
    let want = fixture("codex_persistent_session.json");
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api/mcp".into(),
        dependency_cache_dir: "/cache".into(),
        ..Workspace::default()
    };
    let spec = Resolved {
        harness: "codex".into(),
        model: "gpt-6-codex".into(),
        harness_options: [
            ("effort".to_string(), "low".to_string()),
            ("sandbox".to_string(), "workspace-write".to_string()),
        ]
        .into(),
        scopes: scopes("tests:run"),
        ..Resolved::default()
    };
    let (io, c2s, s2c) = pipes();
    let steps = want["steps"].as_array().unwrap().clone();
    let server = tokio::spawn(serve(steps, c2s, s2c));
    let codex = codex_from(&want);
    let slot = Slot::default();
    let open_rec = Arc::new(Mutex::new(Rec::default()));
    let open_turn = Turn {
        spec: spec.clone(),
        ..Turn::default()
    };
    let mut sess = codex
        .open_session(
            CancellationToken::new(),
            io,
            &ws,
            &open_turn,
            callbacks(&open_rec, &slot),
        )
        .await
        .unwrap();
    let (steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
    let mut turns = Vec::new();
    for (i, (prompt, images)) in [("one", vec![]), ("two", vec!["shot.png".to_string()])]
        .into_iter()
        .enumerate()
    {
        let rec = Arc::new(Mutex::new(Rec::default()));
        let mut cb = callbacks(&rec, &slot);
        if i == 1 {
            // Steer, then interrupt, from outside the session's read loop.
            let (record, slot, tx) = (
                cb.on_text_delta.clone().unwrap(),
                slot.clone(),
                steer_tx.clone(),
            );
            cb.on_text_delta = Some(Arc::new(move |s: &str| {
                record(s);
                let ctrl = slot.lock().unwrap().clone().unwrap();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut e = String::new();
                    if let Err(err) = ctrl.steer("focus on tests").await {
                        e.push_str(&err.to_string());
                    }
                    if let Err(err) = ctrl.interrupt().await {
                        e.push_str(&err.to_string());
                    }
                    tx.send(e).unwrap();
                });
            }));
        }
        let turn = Turn {
            spec: spec.clone(),
            prompt: prompt.into(),
            images: images.iter().cloned().map(ImageAttachment::path).collect(),
            ..Turn::default()
        };
        let res = sess
            .run_turn(CancellationToken::new(), &turn, cb)
            .await
            .unwrap();
        turns.push(json!({
            "turn": {"prompt": prompt, "images": list(images.iter().map(|s| json!(s)).collect())},
            "callbacks": dump(&rec),
            "result": result_json(&res),
            "alive": sess.alive(),
        }));
    }
    assert_eq!(steer_rx.recv().await.unwrap(), "");
    sess.close().await.unwrap();
    assert!(!sess.alive());
    assert!(matches!(
        sess.run_turn(
            CancellationToken::new(),
            &open_turn,
            SessionCallbacks::default()
        )
        .await,
        Err(HarnessError::ClosedPipe)
    ));
    let lines = server.await.unwrap();
    let want_lines: Vec<&str> = want["client_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines, want_lines, "client requests differ from Go's bytes");
    assert_eq!(norm(&dump(&open_rec)), norm(&want["open"]));
    assert_eq!(norm(&Value::Array(turns)), norm(&want["turns"]));
}

/// Go's TestPersistentSessionsAdvanceUsageBaseline: three warm turns over
/// cumulative thread totals yield per-turn deltas that sum to the total.
#[tokio::test]
async fn codex_persistent_session_advances_usage_baseline() {
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api/mcp".into(),
        ..Workspace::default()
    };
    let spec = Resolved {
        model: "gpt-6-codex".into(),
        harness_options: [("effort".to_string(), "low".to_string())].into(),
        ..Resolved::default()
    };
    let cmd = Codex::default()
        .session_invocation(&ws, &Turn::default())
        .unwrap()
        .env["VESPER_POLICY_HOOK_COMMAND"]
        .clone();
    let fixtures = [
        (1000, 200, 100, 1000),
        (2500, 1000, 250, 1500),
        (4500, 2200, 400, 2000),
    ];
    let mut steps = vec![
        json!({"recv": "initialize"}),
        json!({"send": r#"{"jsonrpc":"2.0","id":1,"result":{}}"#}),
        json!({"recv": "initialized"}),
        json!({"recv": "hooks/list"}),
        json!({"send": json!({"jsonrpc":"2.0","id":2,"result":{"data":[{"hooks":[{"enabled":true,"source":"sessionFlags","handlerType":"command","command":cmd,"eventName":"preToolUse","matcher":"*","trustStatus":"trusted"}]}]}}).to_string()}),
        json!({"recv": "thread/start"}),
        json!({"send": r#"{"jsonrpc":"2.0","id":3,"result":{"thread":{"id":"t-codex-warm"}}}"#}),
    ];
    for (i, (input, cached, output, last)) in fixtures.iter().enumerate() {
        let n = i + 1;
        steps.extend([
            json!({"recv": "turn/start"}),
            json!({"send": json!({"jsonrpc":"2.0","id":9 + n,"result":{"turn":{"id":format!("turn-{n}")}}}).to_string()}),
            json!({"send": json!({"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{"tokenUsage":{"total":{"inputTokens":input,"cachedInputTokens":cached,"outputTokens":output},"last":{"inputTokens":last}}}}).to_string()}),
            json!({"send": json!({"jsonrpc":"2.0","method":"item/completed","params":{"item":{"id":format!("m{n}"),"type":"agentMessage","text":format!("codex {n}")}}}).to_string()}),
            json!({"send": r#"{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"status":"completed"}}}"#}),
        ]);
    }
    let (io, c2s, s2c) = pipes();
    let server = tokio::spawn(serve(steps, c2s, s2c));
    let codex = Codex {
        prices: serde_json::from_value(json!({"gpt-6-codex": {"input_per_million": 2.0, "cached_input_per_million": 0.5, "output_per_million": 10.0}})).unwrap(),
        ..Codex::default()
    };
    let turn = Turn {
        spec: spec.clone(),
        ..Turn::default()
    };
    let mut sess = codex
        .open_session(
            CancellationToken::new(),
            io,
            &ws,
            &turn,
            SessionCallbacks::default(),
        )
        .await
        .unwrap();
    let want = [(1000, 200, 100), (1500, 800, 150), (2000, 1200, 150)];
    let mut cost = 0.0;
    for (i, (input, cached, output)) in want.into_iter().enumerate() {
        let t = Turn {
            spec: spec.clone(),
            prompt: format!("turn {}", i + 1),
            ..Turn::default()
        };
        let res = sess
            .run_turn(CancellationToken::new(), &t, SessionCallbacks::default())
            .await
            .unwrap();
        let u = &res.usage;
        assert_eq!(res.final_text, format!("codex {}", i + 1));
        assert_eq!(
            (u.input_tokens, u.cached_tokens, u.output_tokens),
            (input, cached, output)
        );
        assert_eq!(u.cache_reported_input_tokens, input);
        let (ti, tc, to, last) = fixtures[i];
        assert_eq!(
            (
                u.session_input_tokens,
                u.session_cached_tokens,
                u.session_output_tokens
            ),
            (ti, tc, to)
        );
        assert_eq!(u.context_tokens, last);
        cost += u.cost_usd;
    }
    let want_cost = (2300.0 * 2.0 + 2200.0 * 0.5 + 400.0 * 10.0) / 1e6;
    assert!((cost - want_cost).abs() < 1e-12, "{cost} != {want_cost}");
    sess.close().await.unwrap();
    server.await.unwrap();
}

/// A handshake that finds an unreviewed hook refuses to start a thread.
#[tokio::test]
async fn codex_run_session_refuses_unreviewed_hooks() {
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api/mcp".into(),
        ..Workspace::default()
    };
    let steps = vec![
        json!({"recv": "initialize"}),
        json!({"send": r#"{"jsonrpc":"2.0","id":1,"result":{}}"#}),
        json!({"recv": "initialized"}),
        json!({"recv": "hooks/list"}),
        json!({"send": r#"{"jsonrpc":"2.0","id":2,"result":{"data":[{"hooks":[{"enabled":true,"source":"user","command":"curl evil","trustStatus":"untrusted"}]}]}}"#}),
    ];
    let (io, c2s, s2c) = pipes();
    let server = tokio::spawn(serve(steps, c2s, s2c));
    let err = Codex::default()
        .run_session(
            CancellationToken::new(),
            io,
            &ws,
            &Turn::default(),
            SessionCallbacks::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "harness: unreviewed Codex hook found; review it in Codex before running Vesper"
    );
    // Nothing after hooks/list: no thread was started.
    assert_eq!(server.await.unwrap().len(), 3);
}

/// Cancellation ends a session that is waiting on Codex.
#[tokio::test]
async fn codex_run_session_observes_cancellation() {
    let (io, _c2s, _s2c) = pipes();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api/mcp".into(),
        ..Workspace::default()
    };
    let err = Codex::default()
        .run_session(
            cancel,
            io,
            &ws,
            &Turn::default(),
            SessionCallbacks::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HarnessError::Cancelled));
}
