//! Codex unit tests: invocations against golden output, and the
//! session pieces tested directly (hook validation, steering, deltas).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::session::{
    CodexControl, RpcError, SessionState, turn_start_params, validate_codex_hooks,
};
use super::*;
use crate::agentdef::{McpServer, Mode, ResolvedScope, Skill, Source};
use crate::core::{ImageAttachment, NO_TOOLS_HOOK_SCRIPT, TOOL_HOOK_SCRIPT};
use crate::session::{LineWriter, SessionControl};

fn scopes(pairs: &[(&str, Mode)]) -> Vec<ResolvedScope> {
    pairs
        .iter()
        .map(|(s, m)| ResolvedScope {
            scope: (*s).into(),
            mode: m.clone(),
            source: Source::Agent,
        })
        .collect()
}

fn opts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect()
}

fn base_ws() -> Workspace {
    Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api:8000/mcp".into(),
        token: "la_tok".into(),
        token_env: "VESPER_TOKEN".into(),
        dependency_cache_dir: "/runner/cache".into(),
        ..Workspace::default()
    }
}

/// The golden cases, in the order the golden file records them.
fn golden_cases() -> Vec<(&'static str, Workspace, Turn)> {
    use Mode::{Allowed, Denied};
    let plain = Resolved {
        harness: "codex".into(),
        model: "gpt-5-codex".into(),
        scopes: scopes(&[
            ("repo:read", Allowed),
            ("repo:write", Allowed),
            ("tests:run", Allowed),
            ("web:read", Allowed),
        ]),
        harness_options: opts(&[("effort", "high"), ("sandbox", "workspace-write")]),
        mcp_servers: vec![
            McpServer {
                name: "ext".into(),
                url: "https://example.com/mcp".into(),
                ..McpServer::default()
            },
            McpServer {
                name: "gh".into(),
                connector: true,
                ..McpServer::default()
            },
        ],
        skills: vec![Skill {
            name: "deploy".into(),
            description: "Ship \"it\"".into(),
            body: "Run make deploy.\n".into(),
        }],
        ..Resolved::default()
    };
    let images = Resolved {
        harness: "codex".into(),
        model: "gpt-5-codex".into(),
        scopes: scopes(&[("repo:read", Denied), ("repo:write", Denied)]),
        harness_options: opts(&[
            ("sandbox", "read-only"),
            ("readonly", "true"),
            (OPTION_WEB_SEARCH, "true"),
            (OPTION_IMAGE_GENERATION, "true"),
        ]),
        ..Resolved::default()
    };
    let no_tools = Resolved {
        harness: "codex".into(),
        model: "gpt-5-codex".into(),
        harness_options: opts(&[
            (OPTION_NO_TOOLS, "true"),
            ("readonly", "true"),
            ("sandbox", "read-only"),
        ]),
        ..Resolved::default()
    };
    let no_mcp = Resolved {
        harness: "codex".into(),
        scopes: scopes(&[("tests:run", Allowed)]),
        harness_options: opts(&[(OPTION_NO_MCP, "true")]),
        ..Resolved::default()
    };
    let turn = |spec: &Resolved, prompt: &str| Turn {
        spec: spec.clone(),
        prompt: prompt.into(),
        ..Turn::default()
    };
    vec![
        ("plain_chat", base_ws(), turn(&plain, "go")),
        (
            "container_sandbox",
            Workspace {
                container_sandbox: true,
                ..base_ws()
            },
            Turn {
                config_tag: "t1".into(),
                ..turn(&plain, "go")
            },
        ),
        (
            "resume_images",
            base_ws(),
            Turn {
                session_id: "th1".into(),
                system_append: "Be brief.".into(),
                images: vec![
                    ImageAttachment::path(".vesper-run/references/persona.png"),
                    ImageAttachment::path("/abs/person.jpg"),
                ],
                ..turn(&images, "draw")
            },
        ),
        (
            "no_tools",
            Workspace {
                dir: "/workspace".into(),
                ..Workspace::default()
            },
            turn(&no_tools, "hi"),
        ),
        ("no_mcp", base_ws(), turn(&no_mcp, "test it")),
    ]
}

fn invocation_json(inv: &Invocation) -> Value {
    let files: BTreeMap<&String, String> = inv
        .files
        .iter()
        .map(|(k, v)| (k, String::from_utf8_lossy(v).into_owned()))
        .collect();
    json!({"argv": inv.argv, "env": inv.env, "files": files})
}

#[test]
fn invocations_match_go() {
    let golden: Vec<Value> =
        serde_json::from_str(include_str!("../../testdata/codex_invocations.json")).unwrap();
    let cases = golden_cases();
    assert_eq!(golden.len(), cases.len());
    for (want, (name, ws, turn)) in golden.iter().zip(cases) {
        assert_eq!(want["name"], name);
        let exec = Codex::default().invocation(&ws, &turn).unwrap();
        assert_eq!(invocation_json(&exec), want["exec"], "{name} exec");
        let session = Codex::default().session_invocation(&ws, &turn).unwrap();
        assert_eq!(invocation_json(&session), want["session"], "{name} session");
        assert_eq!(
            turn_start_params(&ws, &turn, "thr"),
            want["turn_start"],
            "{name} turn/start"
        );
        // The hook script is the exact bytes embedded in the crate.
        let hook = if name == "no_tools" {
            NO_TOOLS_HOOK_SCRIPT
        } else {
            TOOL_HOOK_SCRIPT
        };
        let rel = codex_hook_rel_path(&turn.config_tag);
        assert_eq!(exec.files[&rel], hook, "{name} hook bytes");
    }
}

/// With the guest's native hook binary,
/// the hook command runs `vesper-harness policy-check` (or `no-tools`) and
/// no python script is written. Everything else is unchanged.
#[test]
fn native_policy_hook_replaces_the_python_script() {
    let bin = "/opt/vesper/bin/vesper-harness".to_string();
    for (name, ws, turn) in golden_cases() {
        let native_ws = Workspace {
            policy_hook_command: vec![bin.clone()],
            ..ws.clone()
        };
        let python = Codex::default().invocation(&ws, &turn).unwrap();
        let native = Codex::default().invocation(&native_ws, &turn).unwrap();
        let sub = if name == "no_tools" {
            "no-tools"
        } else {
            "policy-check"
        };
        let cmd = format!("'{bin}' {sub}");
        assert_eq!(native.env["VESPER_POLICY_HOOK_COMMAND"], cmd, "{name}");
        assert_eq!(native.env["VESPER_POLICY_HOOK_PATH"], bin, "{name}");
        let rel = codex_hook_rel_path(&turn.config_tag);
        assert!(python.files.contains_key(&rel), "{name}");
        assert!(!native.files.contains_key(&rel), "{name}");
        let py_cmd = &python.env["VESPER_POLICY_HOOK_COMMAND"];
        let swap = |a: &String| {
            a.replace(&go_quote(py_cmd), &go_quote(&cmd))
                .replace(py_cmd.as_str(), &cmd)
        };
        assert_eq!(
            python.argv.iter().map(swap).collect::<Vec<_>>(),
            native.argv,
            "{name}"
        );
        let mut env = python.env.clone();
        env.insert("VESPER_POLICY_HOOK_COMMAND".into(), cmd.clone());
        env.insert("VESPER_POLICY_HOOK_PATH".into(), bin.clone());
        assert_eq!(env, native.env, "{name}");
    }
}

#[test]
fn policy_wait_extends_only_the_policy_hook_timeout() {
    for (name, ws, turn) in golden_cases() {
        let base = Codex::default().invocation(&ws, &turn).unwrap();
        let waiting = Workspace {
            policy_wait_secs: 600,
            ..ws.clone()
        };
        let inv = Codex::default().invocation(&waiting, &turn).unwrap();
        assert!(
            !base.env.contains_key("VESPER_POLICY_TIMEOUT_SECS"),
            "{name}"
        );
        let hooked = |argv: &[String]| argv.iter().any(|a| a.contains("timeout=20}"));
        if hooked(&base.argv) {
            assert!(!hooked(&inv.argv), "{name}");
            assert!(
                inv.argv.iter().any(|a| a.contains("timeout=615}")),
                "{name}"
            );
        }
        if inv.env.contains_key("VESPER_POLICY_URL") {
            assert_eq!(inv.env["VESPER_POLICY_TIMEOUT_SECS"], "600", "{name}");
        }
    }
}

#[test]
fn config_rules() {
    let ws = base_ws();
    let spec = |pairs: &[(&str, Mode)], o: &[(&str, &str)]| Resolved {
        scopes: scopes(pairs),
        harness_options: opts(o),
        ..Resolved::default()
    };
    let argv = |ws: &Workspace, s: Resolved, session: &str| {
        Codex::default()
            .invocation(
                ws,
                &Turn {
                    spec: s,
                    prompt: "go".into(),
                    session_id: session.into(),
                    ..Turn::default()
                },
            )
            .unwrap()
            .argv
    };
    // Git writes are granted only to an allowed repo:write.
    for session in ["", "existing-thread"] {
        for mode in [Mode::Allowed, Mode::Denied, Mode::RequiresApproval] {
            let a = argv(&ws, spec(&[("repo:write", mode.clone())], &[]), session).join(" ");
            let grant = a.contains(r#"filesystem={":workspace_roots"={".git"="write"}}"#);
            assert_eq!(grant, mode == Mode::Allowed, "{a}");
            assert_eq!(grant, !a.contains("sandbox_mode="), "{a}");
        }
    }
    // The dependency cache: exec-level --add-dir, before resume.
    for (scope, want) in [
        ("repo:read", false),
        ("repo:write", true),
        ("tests:run", true),
    ] {
        let a = argv(&ws, spec(&[(scope, Mode::Allowed)], &[]), "s");
        let add = a.iter().position(|x| x == "--add-dir");
        assert_eq!(add.is_some(), want, "{scope}");
        if let Some(i) = add {
            assert_eq!(a[i + 1], "/runner/cache");
            assert!(i < a.iter().position(|x| x == "resume").unwrap());
        }
    }
    // Web search: cached with the option, live only for a writable web:read.
    let web = |s: Resolved| {
        argv(&ws, s, "")
            .into_iter()
            .find(|a| a.starts_with("web_search="))
            .unwrap()
    };
    assert_eq!(web(spec(&[], &[])), r#"web_search="disabled""#);
    assert_eq!(
        web(spec(&[("web:read", Mode::Allowed)], &[])),
        r#"web_search="live""#
    );
    assert_eq!(
        web(spec(
            &[("web:read", Mode::Allowed)],
            &[("readonly", "true")]
        )),
        r#"web_search="disabled""#
    );
    assert_eq!(
        web(spec(
            &[("web:read", Mode::Denied)],
            &[(OPTION_WEB_SEARCH, "true")]
        )),
        r#"web_search="cached""#
    );
    // Effort and image generation are stated exactly once.
    let a = argv(&ws, spec(&[], &[("effort", "low")]), "");
    assert!(a.contains(&r#"model_reasoning_effort="low""#.to_string()));
    assert_eq!(
        a.iter()
            .filter(|x| x.starts_with("features.image_generation="))
            .collect::<Vec<_>>(),
        ["features.image_generation=false"]
    );
    assert!(
        !argv(&ws, spec(&[], &[]), "")
            .join(" ")
            .contains("model_reasoning_effort")
    );
    // The MCP tool timeout matches the capability table.
    let timeout = format!(
        "mcp_servers.vesper.tool_timeout_sec={}",
        caps_of(HARNESS_CODEX).mcp_tool_timeout_sec
    );
    assert!(argv(&ws, spec(&[], &[]), "").contains(&timeout));
    // No images, no --image.
    assert!(!argv(&ws, spec(&[], &[]), "").contains(&"--image".to_string()));
}

/// An aside's read dir never becomes a writable root: the read-only sandbox
/// already reads the whole filesystem, so neither exec nor a session turn
/// mentions it.
#[test]
fn read_dirs_never_become_writable_roots() {
    use Mode::Denied;
    let ws = Workspace {
        dir: "/parent/.vesper-run/asides/run-2".into(),
        read_dirs: vec!["/parent".into()],
        ..base_ws()
    };
    for scopes_allowed in [false, true] {
        let mode = |m: Mode| if scopes_allowed { Mode::Allowed } else { m };
        let turn = Turn {
            spec: Resolved {
                scopes: scopes(&[
                    ("repo:read", mode(Denied)),
                    ("repo:write", mode(Denied)),
                    ("tests:run", mode(Denied)),
                ]),
                harness_options: opts(&[("sandbox", "read-only"), ("readonly", "true")]),
                ..Resolved::default()
            },
            prompt: "go".into(),
            ..Turn::default()
        };
        let argv = Codex::default().invocation(&ws, &turn).unwrap().argv;
        assert!(
            !argv
                .iter()
                .any(|a| a == "/parent" || a.contains("\"/parent\"")),
            "{argv:?}"
        );
        if !scopes_allowed {
            assert!(argv.contains(&r#"sandbox_mode="read-only""#.to_string()));
            assert!(!argv.contains(&"--add-dir".to_string()), "{argv:?}");
        }
        let params = turn_start_params(&ws, &turn, "thr").to_string();
        assert!(!params.contains("\"/parent\""), "{params}");
    }
}

#[test]
fn invalid_mcp_url_fails_the_invocation() {
    let ws = Workspace {
        mcp_url: "not a url".into(),
        ..base_ws()
    };
    assert!(matches!(
        Codex::default().invocation(&ws, &Turn::default()),
        Err(HarnessError::InvalidMcpUrl)
    ));
}

#[test]
fn paths_match_go() {
    assert_eq!(codex_hook_rel_path(""), TOOL_HOOK_PATH);
    assert_eq!(codex_hook_rel_path("t1"), ".vesper-run/t1-tool-policy.py");
    assert_eq!(
        codex_hook_rel_path("a/../b"),
        ".vesper-run/b-tool-policy.py"
    );
    assert_eq!(join_path("/workspace", "../up/c.png"), "/up/c.png");
    assert_eq!(join_path("rel", "./x"), "rel/x");
    assert_eq!(clean_path("../a/.."), "..");
}

fn hook(cmd: &str, trust: &str) -> Value {
    json!({"enabled": true, "source": "sessionFlags", "handlerType": "command", "command": cmd,
           "eventName": "preToolUse", "matcher": "*", "trustStatus": trust})
}

#[test]
fn hook_validation() {
    let check = |v: Value| validate_codex_hooks(&serde_json::to_vec(&v).unwrap(), "cmd");
    assert!(check(json!({"data": [{"hooks": [hook("cmd", "untrusted")]}]})).is_ok());
    // Another trusted or managed hook is fine; a disabled one is ignored.
    let mut other = hook("other", "managed");
    other["source"] = json!("user");
    let mut off = hook("off", "untrusted");
    off["enabled"] = json!(false);
    assert!(check(json!({"data": [{"hooks": [hook("cmd", ""), other, off]}]})).is_ok());
    let err = |v: Value| check(v).unwrap_err().to_string();
    assert_eq!(
        err(json!({"data": [{"hooks": [hook("cmd", ""), hook("evil", "untrusted")]}]})),
        "harness: unreviewed Codex hook found; review it in Codex before running Vesper"
    );
    assert_eq!(
        err(json!({"data": [{"hooks": [hook("cmd", ""), hook("cmd", "")]}]})),
        "harness: vesper policy hook was not loaded exactly once (found 2); refusing to run without tool gating"
    );
    assert_eq!(
        err(json!({"data": []})),
        "harness: vesper policy hook was not loaded exactly once (found 0); refusing to run without tool gating"
    );
    let mut asynch = hook("cmd", "trusted");
    asynch["async"] = json!(true);
    assert!(check(json!({"data": [{"hooks": [asynch]}]})).is_err());
    assert_eq!(
        err(json!({"data": [{"errors": ["bad"], "hooks": [hook("cmd", "")]}]})),
        "harness: codex hook configuration has errors"
    );
    assert!(err(json!("not an object")).starts_with("harness: codex hooks/list decode:"));
}

/// A control over an in-memory pipe, with its requests readable as lines.
fn control() -> (
    Arc<CodexControl>,
    tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
) {
    let (client, server) = tokio::io::duplex(1 << 16);
    let w: crate::session::BoxedWriter = Box::new(client);
    let ctrl = Arc::new(CodexControl::new(Arc::new(LineWriter::new(w)), 10));
    (ctrl, BufReader::new(server).lines())
}

fn set_ids(c: &CodexControl) {
    c.set_thread("thr-1");
    c.set_turn("turn-1");
}

fn rpc_error(msg: &str) -> RpcError {
    RpcError {
        code: -32601,
        message: msg.into(),
    }
}

#[tokio::test]
async fn steer_acks_errors_and_close() {
    let (c, mut lines) = control();
    assert!(matches!(
        c.steer("x").await,
        Err(HarnessError::SteerUnsupported)
    ));
    set_ids(&c);
    assert!(matches!(
        c.steer("   ").await,
        Err(HarnessError::Protocol(_))
    ));
    // Acked.
    let steer = c.steer("focus on api");
    let ack = async {
        let line = lines.next_line().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        c.resolve(v["id"].as_i64().unwrap(), None);
        v
    };
    let (res, req) = tokio::join!(steer, ack);
    res.unwrap();
    assert_eq!(
        req,
        json!({"jsonrpc": "2.0", "id": req["id"], "method": "turn/steer",
               "params": {"threadId": "thr-1", "expectedTurnId": "turn-1",
                          "input": [{"type": "text", "text": "focus on api"}]}})
    );
    // Refused by Codex.
    let steer = c.steer("unsupported turn");
    let refuse = async {
        let line = lines.next_line().await.unwrap().unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        c.resolve(
            v["id"].as_i64().unwrap(),
            Some(rpc_error("method not found")),
        );
    };
    let (res, ()) = tokio::join!(steer, refuse);
    assert!(matches!(res, Err(HarnessError::SteerUnsupported)));
    // The stream closes while a steer waits.
    let steer = c.steer("closed stream");
    let close = async {
        lines.next_line().await.unwrap().unwrap();
        c.close_all();
    };
    let (res, ()) = tokio::join!(steer, close);
    assert!(matches!(res, Err(HarnessError::SteerUnsupported)));
    assert!(matches!(
        c.steer("after close").await,
        Err(HarnessError::SteerUnsupported)
    ));
}

/// Waits out the real 2s ack window (tokio's paused clock needs test-util).
#[tokio::test]
async fn steer_times_out_without_an_ack() {
    let (c, _lines) = control();
    set_ids(&c);
    assert!(matches!(
        c.steer("anyone?").await,
        Err(HarnessError::SteerUnsupported)
    ));
    assert_eq!(c.pending_len(), 0);
}

#[tokio::test]
async fn interrupt_needs_a_turn() {
    let (c, mut lines) = control();
    c.interrupt().await.unwrap();
    set_ids(&c);
    c.interrupt().await.unwrap();
    let line = lines.next_line().await.unwrap().unwrap();
    assert_eq!(
        line,
        r#"{"id":11,"jsonrpc":"2.0","method":"turn/interrupt","params":{"threadId":"thr-1","turnId":"turn-1"}}"#
    );
}

#[test]
fn session_text_deltas_and_caps_events() {
    let deltas = Arc::new(Mutex::new(String::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let (d, e) = (deltas.clone(), events.clone());
    let cb = crate::session::SessionCallbacks {
        on_text_delta: Some(Arc::new(move |s: &str| d.lock().unwrap().push_str(s))),
        on_event: Some(Arc::new(move |ev: Event| e.lock().unwrap().push(ev))),
        ..Default::default()
    };
    let mut st = SessionState::new("", &PriceTable::new(), &Usage::default(), &cb);
    st.handle_notification("item/reasoning/textDelta", br#"{"delta":"thinking"}"#);
    st.handle_notification(
        "item/agentMessage/delta",
        br#"{"itemId":"i1","delta":"Hey "}"#,
    );
    st.handle_notification(
        "item/agentMessage/delta",
        br#"{"itemId":"i1","delta":"you."}"#,
    );
    assert_eq!(*deltas.lock().unwrap(), "Hey you.");
    // Capabilities: Codex reports its shell as Bash and web searches as
    // WebSearch, with no result URLs.
    events.lock().unwrap().clear();
    for (m, n) in [
        (
            "item/started",
            r#"{"item":{"id":"sh1","type":"commandExecution","command":"ls"}}"#,
        ),
        (
            "item/completed",
            r#"{"item":{"id":"sh1","type":"commandExecution","command":"ls","exitCode":0,"aggregatedOutput":"go.mod\n","status":"completed"}}"#,
        ),
        (
            "item/completed",
            r#"{"item":{"id":"ws1","type":"webSearch","query":"vesper"}}"#,
        ),
    ] {
        assert!(!st.handle_notification(m, n.as_bytes()));
    }
    let evs = events.lock().unwrap();
    let tools: Vec<(&str, &str)> = evs
        .iter()
        .map(|e| (e.kind.as_str(), e.str_field("tool")))
        .collect();
    assert_eq!(
        tools,
        [
            ("tool_call", "Bash"),
            ("tool_result", "Bash"),
            ("tool_call", "WebSearch")
        ]
    );
    assert!(evs.iter().all(|e| !e.payload.contains_key("links")));
}
