//! The Antigravity session protocols against an in-process fake agy:
//! stream-json image turns, ACP turns (handshake, config options, prompt,
//! permission requests through the policy, failures, cancellation) and a
//! warm session across turns.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio_util::sync::CancellationToken;

use vesper_harness::agentdef::Resolved;
use vesper_harness::antigravity::Antigravity;
use vesper_harness::core::{Event, HarnessError, ImageAttachment, InlineImage, Turn, Workspace};
use vesper_harness::session::{
    PersistentSessionHarness, PolicyDecision, PolicyFn, SessionCallbacks, SessionHarness, SessionIo,
};

fn spec(opts: &[(&str, &str)]) -> Resolved {
    Resolved {
        harness: "antigravity".into(),
        model: "gemini-4-neon".into(),
        harness_options: opts
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        ..Resolved::default()
    }
}

fn ws() -> Workspace {
    Workspace {
        dir: "/workspace".into(),
        ..Workspace::default()
    }
}

#[derive(Default)]
struct Seen {
    events: Mutex<Vec<Event>>,
    sessions: Mutex<Vec<String>>,
    contexts: Mutex<Vec<i64>>,
}

fn callbacks(seen: &Arc<Seen>) -> SessionCallbacks {
    let (a, b, c) = (seen.clone(), seen.clone(), seen.clone());
    SessionCallbacks {
        on_event: Some(Arc::new(move |e| a.events.lock().unwrap().push(e))),
        on_session: Some(Arc::new(move |s: &str| {
            b.sessions.lock().unwrap().push(s.into())
        })),
        on_context_tokens: Some(Arc::new(move |n| c.contexts.lock().unwrap().push(n))),
        ..SessionCallbacks::default()
    }
}

/// Image-generation sessions run `agy -p` stream-json: stdin is closed and
/// the saved image path is reported.
#[tokio::test]
async fn image_session_reads_stream_json() {
    let saved = "/home/node/.gemini/antigravity-cli/brain/sub-1/portrait.png";
    let stream = [
        r#"{"event":"init","conversation_id":"conv-img-1","init":{"model":"gemini-4-carbon"}}"#.to_string(),
        r#"{"event":"step_update","step_update":{"conversation_id":"conv-img-1","step_index":1,"state":"DONE","step_type":"subagent","tool_name":"invoke_subagent","subagent_info":{"subagents":[{"type_name":"image-generator","role":"Image Generator"}]}}}"#.to_string(),
        format!(r#"{{"event":"step_update","step_update":{{"conversation_id":"conv-img-1","step_index":3,"state":"DONE","step_type":"agent_response","text_delta":"Saved {saved}","usage":{{"input_tokens":500,"output_tokens":40,"cache_read_tokens":200}}}}}}"#),
        format!(r#"{{"event":"result","result":{{"status":"SUCCESS","conversation_id":"conv-img-1","response":"Saved {saved}"}}}}"#),
    ]
    .join("\n");
    let (stdin, mut stdin_peer) = tokio::io::duplex(64);
    let seen = Arc::new(Seen::default());
    let turn = Turn {
        spec: spec(&[("image_generation", "true"), ("readonly", "true")]),
        ..Turn::default()
    };
    let w = ws();
    let res = Antigravity::default()
        .run_session(
            CancellationToken::new(),
            SessionIo {
                stdin: Box::new(stdin),
                stdout: Box::new(std::io::Cursor::new(stream.into_bytes())),
            },
            &w,
            &turn,
            callbacks(&seen),
        )
        .await
        .unwrap();
    let mut rest = Vec::new();
    stdin_peer.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "stdin is closed without input");
    assert_eq!(*seen.sessions.lock().unwrap(), ["conv-img-1"]);
    assert_eq!(res.final_text, format!("Saved {saved}"));
    assert_eq!(res.images, [saved]);
    assert_eq!(*seen.contexts.lock().unwrap(), [700]);
    assert_eq!((res.usage.input_tokens, res.usage.output_tokens), (700, 40));
    assert!(!seen.events.lock().unwrap().is_empty());
    // A warm session can't run stream-json.
    let (a, _b) = tokio::io::duplex(64);
    let (_c, d) = tokio::io::duplex(64);
    let err = Antigravity::default()
        .open_session(
            CancellationToken::new(),
            SessionIo {
                stdin: Box::new(a),
                stdout: Box::new(d),
            },
            &w,
            &turn,
            SessionCallbacks::default(),
        )
        .await
        .err()
        .unwrap();
    assert!(
        err.to_string()
            .contains("does not support persistent sessions")
    );
}

/// A scripted agy: answers each request with what `reply` returns and
/// records everything Vesper sent.
struct FakeAgy {
    sent: Arc<Mutex<Vec<Value>>>,
}

type Reply = Box<dyn FnMut(&Value, &mut Vec<Value>) + Send>;

fn fake_agy(mut reply: Reply) -> (FakeAgy, SessionIo) {
    let (client_stdin, server_in) = tokio::io::duplex(1 << 16);
    let (server_out, client_stdout) = tokio::io::duplex(1 << 16);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let record = sent.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(server_in).lines();
        let mut out: DuplexStream = server_out;
        while let Ok(Some(line)) = lines.next_line().await {
            let msg: Value = serde_json::from_str(&line).unwrap();
            record.lock().unwrap().push(msg.clone());
            let mut replies = Vec::new();
            reply(&msg, &mut replies);
            for r in replies {
                let text = match r {
                    Value::String(raw) => raw,
                    v => v.to_string(),
                };
                if out.write_all(format!("{text}\n").as_bytes()).await.is_err() {
                    return;
                }
            }
        }
    });
    (
        FakeAgy { sent },
        SessionIo {
            stdin: Box::new(client_stdin),
            stdout: Box::new(client_stdout),
        },
    )
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn deny_bash() -> PolicyFn {
    Arc::new(|tool, _input| {
        Box::pin(async move {
            if tool == "Bash" {
                PolicyDecision::Deny("no shell".into())
            } else {
                PolicyDecision::Allow
            }
        })
    })
}

/// One ACP turn: handshake, config options (an old agy's -32602 is fine),
/// the prompt with per-turn instructions and an inline image, permission
/// requests answered through the policy, and the usage.
#[tokio::test]
async fn acp_turn_asks_the_policy() {
    let mut prompt_id = Value::Null;
    let (fake, io) = fake_agy(Box::new(move |m, out| {
        let id = &m["id"];
        match m["method"].as_str().unwrap_or("") {
            "initialize" => out.push(ok(id, json!({}))),
            "session/new" => {
                out.push(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "replayed"}}}}));
                out.push(ok(id, json!({"sessionId": "s-1"})));
            }
            "session/set_config_option" if m["params"]["configId"] == "thought_level" => {
                out.push(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "unknown option"}}));
            }
            "session/set_config_option" => out.push(ok(id, json!({}))),
            "session/prompt" => {
                prompt_id = id.clone();
                let opts = json!([{"optionId": "yes", "kind": "allow_once"}, {"optionId": "no", "kind": "reject_once"}]);
                out.push(json!({"jsonrpc": "2.0", "id": 100, "method": "session/request_permission", "params": {"toolCall": {"name": "run_command", "args": {"CommandLine": "rm -rf /"}}, "options": opts}}));
                out.push(json!({"jsonrpc": "2.0", "id": 101, "method": "session/request_permission", "params": {"toolCall": {"title": "view_file", "rawInput": {"AbsolutePath": "/workspace/a"}}, "options": opts}}));
                out.push(json!({"jsonrpc": "2.0", "id": 102, "method": "session/request_permission", "params": {"toolCall": {"name": "view_file"}, "options": []}}));
                out.push(json!({"jsonrpc": "2.0", "id": 103, "method": "fs/read_text_file", "params": {}}));
                out.push(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}}}}));
                out.push(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": "usage_update", "used": 900}}}));
                // Not JSON: ignored.
                out.push(Value::String("noise".into()));
            }
            _ => {}
        }
        // Answer the prompt once every permission request was answered.
        if m.get("method").is_none() && m["id"] == 103 {
            out.push(ok(&prompt_id, json!({"stopReason": "end_turn", "usage": {"inputTokens": 10, "outputTokens": 2, "cachedReadTokens": 5}})));
        }
    }));
    let seen = Arc::new(Seen::default());
    let mut cb = callbacks(&seen);
    cb.check_tool = Some(deny_bash());
    let turn = Turn {
        spec: spec(&[("effort", "high")]),
        prompt: "hi".into(),
        system_append: "Be brief.".into(),
        images: vec![ImageAttachment::with_inline(
            "ref.png",
            InlineImage {
                media_type: "image/png".into(),
                data: vec![1, 2, 3],
            },
        )],
        ..Turn::default()
    };
    let w = ws();
    let res = Antigravity::default()
        .run_session(CancellationToken::new(), io, &w, &turn, cb)
        .await
        .unwrap();
    assert_eq!(res.session_id, "s-1");
    assert_eq!(res.final_text, "done");
    assert_eq!(res.usage.input_tokens, 15);
    assert_eq!(res.usage.context_tokens, 900);
    assert_eq!(*seen.sessions.lock().unwrap(), ["s-1"]);
    let sent = fake.sent.lock().unwrap().clone();
    let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "session/new",
            "session/set_config_option",
            "session/set_config_option",
            "session/prompt"
        ]
    );
    assert_eq!(
        sent[2]["params"],
        json!({"sessionId": "s-1", "configId": "model", "value": "gemini-4-neon"})
    );
    assert_eq!(
        sent[4]["params"]["prompt"],
        json!([
            {"type": "text", "text": "Be brief.\n\nhi\n\nReference images (open each with your file viewer): ref.png"},
            {"type": "image", "mimeType": "image/png", "data": "AQID"},
        ])
    );
    let answer = |id: i64| {
        sent.iter()
            .find(|m| m["id"] == id && m.get("method").is_none())
            .unwrap()
            .clone()
    };
    assert_eq!(
        answer(100)["result"],
        json!({"outcome": {"outcome": "selected", "optionId": "no"}})
    );
    assert_eq!(
        answer(101)["result"],
        json!({"outcome": {"outcome": "selected", "optionId": "yes"}})
    );
    assert_eq!(
        answer(102)["result"],
        json!({"outcome": {"outcome": "cancelled"}})
    );
    assert_eq!(
        answer(103)["error"],
        json!({"code": -32601, "message": "unsupported ACP request: fs/read_text_file"})
    );
    let events = seen.events.lock().unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["lifecycle", "message", "usage"]);
}

#[tokio::test]
async fn failures_before_the_prompt() {
    let w = ws();
    let turn = Turn {
        spec: spec(&[]),
        prompt: "x".into(),
        ..Turn::default()
    };
    // The launcher's setup failure surfaces as the error.
    let (_fake, io) = fake_agy(Box::new(|_, out| {
        out.push(json!({"event": "result", "result": {"status": "ERROR", "error": "Vesper Antigravity setup: agy isn't installed in the agent image; rebuild agent-base"}}));
    }));
    let err = Antigravity::default()
        .run_session(
            CancellationToken::new(),
            io,
            &w,
            &turn,
            SessionCallbacks::default(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("agy isn't installed"), "{err}");

    // A refused session is a failed turn, a quota refusal a usage limit.
    let (_fake, io) = fake_agy(Box::new(|m, out| {
        match m["method"].as_str() {
        Some("initialize") => out.push(ok(&m["id"], json!({}))),
        Some("session/new") => out.push(json!({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32603, "message": "RESOURCE_EXHAUSTED: quota exceeded"}})),
        _ => {}
    }
    }));
    let res = Antigravity::default()
        .run_session(
            CancellationToken::new(),
            io,
            &w,
            &turn,
            SessionCallbacks::default(),
        )
        .await
        .unwrap();
    assert!(res.is_error && res.usage_limited, "{res:?}");

    // agy exits mid-handshake.
    let (_fake, io) = fake_agy(Box::new(|_, _| {}));
    let (io_in, io_out) = (io.stdin, io.stdout);
    drop(io_out);
    let (a, b) = tokio::io::duplex(8);
    drop(a);
    let err = Antigravity::default()
        .run_session(
            CancellationToken::new(),
            SessionIo {
                stdin: io_in,
                stdout: Box::new(b),
            },
            &w,
            &turn,
            SessionCallbacks::default(),
        )
        .await;
    assert!(
        err.unwrap_err()
            .to_string()
            .contains("agy exited before responding to initialize")
    );
}

#[tokio::test]
async fn cancellation_ends_the_turn() {
    let (_fake, io) = fake_agy(Box::new(|m, out| match m["method"].as_str() {
        Some("initialize") | Some("session/set_config_option") => out.push(ok(&m["id"], json!({}))),
        Some("session/new") => out.push(ok(&m["id"], json!({"sessionId": "s"}))),
        _ => {}
    }));
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        stop.cancel();
    });
    let w = ws();
    let turn = Turn {
        spec: spec(&[]),
        ..Turn::default()
    };
    let res = tokio::time::timeout(
        Duration::from_secs(5),
        Antigravity::default().run_session(cancel, io, &w, &turn, SessionCallbacks::default()),
    )
    .await
    .unwrap();
    assert!(matches!(res, Err(HarnessError::Cancelled)));
}

/// A warm session sends each turn's prompt without a new handshake, and
/// sets the model and effort only when they change.
#[tokio::test]
async fn warm_session_runs_consecutive_turns() {
    let turns = Arc::new(Mutex::new(0));
    let count = turns.clone();
    let (fake, io) = fake_agy(Box::new(move |m, out| {
        let id = &m["id"];
        match m["method"].as_str().unwrap_or("") {
            "initialize" | "session/set_config_option" => out.push(ok(id, json!({}))),
            "session/new" => out.push(ok(id, json!({"sessionId": "s-agy"}))),
            "session/prompt" => {
                let mut n = count.lock().unwrap();
                *n += 1;
                let reply = if *n == 1 { "agy one" } else { "agy two" };
                out.push(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}}));
                out.push(ok(id, json!({"stopReason": "end_turn"})));
            }
            _ => {}
        }
    }));
    let s = spec(&[("effort", "low")]);
    let w = ws();
    let open_turn = Turn {
        spec: s.clone(),
        ..Turn::default()
    };
    let seen = Arc::new(Seen::default());
    let mut sess = Antigravity::default()
        .open_session(
            CancellationToken::new(),
            io,
            &w,
            &open_turn,
            callbacks(&seen),
        )
        .await
        .unwrap();
    assert_eq!(*seen.sessions.lock().unwrap(), ["s-agy"]);
    for want in ["agy one", "agy two"] {
        let t = Turn {
            spec: s.clone(),
            prompt: "hi".into(),
            ..Turn::default()
        };
        let r = sess
            .run_turn(CancellationToken::new(), &t, SessionCallbacks::default())
            .await
            .unwrap();
        assert_eq!(r.final_text, want);
        assert_eq!(r.session_id, "s-agy");
        assert!(sess.alive());
    }
    let configs = fake
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|m| m["method"] == "session/set_config_option")
        .count();
    assert_eq!(configs, 2, "model and effort are set once");
    sess.close().await.unwrap();
    assert!(!sess.alive());
    let t = Turn::default();
    assert!(matches!(
        sess.run_turn(CancellationToken::new(), &t, SessionCallbacks::default())
            .await,
        Err(HarnessError::ClosedPipe)
    ));
}

/// Explicit prewarming must fail on an unsupported option. Retrying a
/// rejected choice must send it again, without sending a synthetic turn.
#[tokio::test]
async fn preconfigure_before_send_and_recover_from_rejected_effort() {
    let mut rejected = false;
    let (fake, io) = fake_agy(Box::new(move |m, out| {
        let id = &m["id"];
        match m["method"].as_str().unwrap_or("") {
            "session/new" => out.push(ok(id, json!({"sessionId": "test"}))),
            "session/set_config_option"
                if m["params"]["configId"] == "thought_level" && !rejected =>
            {
                rejected = true;
                out.push(json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32602, "message":"unsupported"}}));
            }
            "session/prompt" => out.push(ok(id, json!({"stopReason":"end_turn"}))),
            _ => out.push(ok(id, json!({}))),
        }
    }));
    let cancel = CancellationToken::new();
    let mut t = Turn {
        spec: spec(&[("effort", "low")]),
        ..Default::default()
    };
    let mut session = Antigravity::default()
        .open_session(cancel.clone(), io, &ws(), &t, SessionCallbacks::default())
        .await
        .unwrap();
    let err = session
        .prepare_model(cancel.clone(), &t.spec)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unsupported"));
    session
        .prepare_model(cancel.clone(), &t.spec)
        .await
        .unwrap();
    {
        let sent = fake.sent.lock().unwrap();
        assert_eq!(sent.len(), 5);
        assert_eq!(sent[2]["params"]["configId"], "model");
        assert_eq!(sent[3]["params"]["configId"], "thought_level");
        assert_eq!(sent[3]["params"], sent[4]["params"]);
        assert!(sent.iter().all(|m| m["method"] != "session/prompt"));
    }
    t.prompt = "a new question".into();
    session
        .run_turn(cancel.clone(), &t, SessionCallbacks::default())
        .await
        .unwrap();
    assert_eq!(fake.sent.lock().unwrap().len(), 6);
    assert_eq!(fake.sent.lock().unwrap()[5]["method"], "session/prompt");
    session.close().await.unwrap();
    assert!(matches!(
        session.prepare_model(cancel, &t.spec).await,
        Err(HarnessError::ClosedPipe)
    ));
}
