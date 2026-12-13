//! The Antigravity adapter against golden vectors
//! (testdata/agy_*.json): stream-json events and results line by line, and
//! the invocations (argv, env, files) of representative turns, in python
//! mode and in native mode.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use serde_json::{Value, json};

use vesper_harness::agentdef::Resolved;
use vesper_harness::antigravity::{AGY_LAUNCH_PATH, Antigravity};
use vesper_harness::core::{
    Event, Harness, ImageAttachment, Invocation, Turn, TurnResult, Workspace, limit_reset,
};
use vesper_harness::session::SessionHarness;

fn event_json(evs: &[Event]) -> Value {
    Value::Array(
        evs.iter()
            .map(|e| json!({"type": e.kind.as_str(), "payload": Value::Object(e.payload.clone())}))
            .collect(),
    )
}

fn result_json(r: &TurnResult) -> Value {
    json!({
        "session_id": r.session_id,
        "final": r.final_text,
        "is_error": r.is_error,
        "error": r.error,
        "usage_limited": r.usage_limited,
        "images": r.images,
        "usage": serde_json::to_value(&r.usage).unwrap(),
    })
}

/// As a JSON round trip reads it back, so numbers compare by value.
fn norm(v: Value) -> Value {
    serde_json::from_str(&v.to_string()).unwrap()
}

fn parse(stream: &str) -> (Vec<Vec<Event>>, TurnResult) {
    let h = Antigravity::default();
    let mut p = h.new_parser("gemini-3.8-flash");
    let lines = stream.lines().map(|l| p.line(l.as_bytes())).collect();
    (lines, p.result())
}

fn check_parse(stream: &str, golden: &str) -> (Vec<Vec<Event>>, TurnResult) {
    let golden: Value = serde_json::from_str(golden).unwrap();
    let (lines, res) = parse(stream);
    let want = golden["lines"].as_array().unwrap();
    assert_eq!(lines.len(), want.len());
    for (i, (got, want)) in lines.iter().zip(want).enumerate() {
        assert_eq!(&norm(event_json(got)), want, "line {i}");
    }
    assert_eq!(norm(result_json(&res)), golden["result"]);
    (lines, res)
}

/// antigravity-turn.jsonl is a real agy 1.5.8 read-only chat turn: an MCP
/// call, a read, a command and a subagent the policy denied, and a write the
/// static deny rule stopped.
#[test]
fn recorded_turn_matches_go() {
    let (_, res) = check_parse(
        include_str!("../testdata/antigravity-turn.jsonl"),
        include_str!("../testdata/agy_parse_turn.json"),
    );
    // Six requests of 200 uncached + 1000 cached input and 37 output each.
    let u = &res.usage;
    assert_eq!(
        (
            u.tool_calls,
            u.input_tokens,
            u.cached_tokens,
            u.output_tokens,
            u.context_tokens
        ),
        (5, 7200, 6000, 222, 1200)
    );
}

/// A quota failure is a usage limit, with its RetryInfo delay as the reset.
#[test]
fn quota_failure_matches_go() {
    let (_, res) = check_parse(
        include_str!("../testdata/antigravity-error.jsonl"),
        include_str!("../testdata/agy_parse_error.json"),
    );
    assert!(res.is_error && res.usage_limited);
    let now = chrono::Utc::now();
    assert_eq!(
        limit_reset(&res.error, &now),
        Some((now + chrono::Duration::seconds(41)).fixed_offset())
    );
}

/// Thinking and reply activity, rich blocks, every tool shape, unfinished
/// steps, a second result and AGY_ERROR lines.
#[test]
fn synthetic_stream_matches_go() {
    check_parse(
        include_str!("../testdata/agy_stream_extra.jsonl"),
        include_str!("../testdata/agy_parse_extra.json"),
    );
}

#[test]
fn resumed_turn_counts_only_its_own_requests() {
    let (_, res) = parse(concat!(
        r#"{"event":"init","conversation_id":"c","init":{"cwd":"/workspace"}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"conversation_id":"c","step_index":4,"state":"DONE","step_type":"agent_response","text_delta":"resumed\n","usage":{"input_tokens":200,"output_tokens":37,"thinking_tokens":7,"cache_read_tokens":1000,"total_tokens":237}}}"#,
        "\n",
        r#"{"event":"result","result":{"conversation_id":"c","status":"SUCCESS","response":"resumed\n","num_turns":2,"usage":{"input_tokens":400,"output_tokens":74,"thinking_tokens":14,"cache_read_tokens":2000,"total_tokens":474}}}"#,
    ));
    assert_eq!(
        (
            res.usage.input_tokens,
            res.usage.output_tokens,
            res.usage.cached_tokens
        ),
        (1200, 37, 1000)
    );
    // A failure before any request reports no usage.
    let (lines, res) = parse(
        r#"{"event":"result","result":{"conversation_id":"c","status":"ERROR","error":"Error 503","usage":{"input_tokens":400,"output_tokens":74}}}"#,
    );
    assert_eq!(res.usage.input_tokens, 0);
    assert_eq!(lines[0].len(), 1);
    assert_eq!(lines[0][0].kind.as_str(), "error");
}

#[test]
fn agy_error_lines() {
    let (lines, res) = parse(
        r#"AGY_ERROR: {"short_error":"agent executor error: model overloaded","status":"UNAVAILABLE","error_code":503}"#,
    );
    assert_eq!(lines[0].len(), 1);
    assert_eq!(res.error, "agent executor error: model overloaded");
}

struct Case {
    name: String,
    ws: Workspace,
    turn: Turn,
    invocation: Value,
    session_invocation: Value,
}

fn cases() -> Vec<Case> {
    let golden: Vec<Value> =
        serde_json::from_str(include_str!("../testdata/agy_invocations.json")).unwrap();
    golden
        .into_iter()
        .map(|g| {
            let w = &g["ws"];
            let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
            let mut spec = g["turn"]["spec"].clone();
            // The golden specs leave a scope's source empty, which the spec
            // decoder rejects; agy never reads it.
            for sc in spec["scopes"].as_array_mut().into_iter().flatten() {
                sc["source"] = json!("agent");
            }
            let spec: Resolved = serde_json::from_value(spec).unwrap();
            let t = &g["turn"];
            Case {
                name: s(&g["name"]),
                ws: Workspace {
                    dir: s(&w["dir"]),
                    mcp_url: s(&w["mcp_url"]),
                    token: s(&w["token"]),
                    token_env: s(&w["token_env"]),
                    policy_token: s(&w["policy_token"]),
                    container_sandbox: w["container_sandbox"].as_bool().unwrap(),
                    ..Workspace::default()
                },
                turn: Turn {
                    spec,
                    prompt: s(&t["prompt"]),
                    session_id: s(&t["session_id"]),
                    images: t["images"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|v| ImageAttachment::path(s(v)))
                        .collect(),
                    system_append: s(&t["system_append"]),
                    config_tag: s(&t["config_tag"]),
                },
                invocation: g["invocation"].clone(),
                session_invocation: g["session_invocation"].clone(),
            }
        })
        .collect()
}

fn normalize_file(path: &str, body: &str) -> String {
    if path.ends_with(".json") {
        if let Ok(v) = serde_json::from_str::<Value>(body) {
            return v.to_string();
        }
    } else if path.ends_with("/SKILL.md") {
        return body
            .replace(r"\u003c", "<")
            .replace(r"\u003e", ">")
            .replace(r"\u0026", "&")
            .replace(r"\u2028", "\u{2028}")
            .replace(r"\u2029", "\u{2029}");
    }
    body.to_string()
}

fn normalize_inv_json(mut v: Value) -> Value {
    if let Some(files) = v.get_mut("files").and_then(Value::as_object_mut) {
        for (k, body) in files.iter_mut() {
            if let Some(s) = body.as_str() {
                *body = Value::String(normalize_file(k, s));
            }
        }
    }
    v
}

fn as_json(inv: &Invocation) -> Value {
    let files: BTreeMap<&String, String> = inv
        .files
        .iter()
        .map(|(k, v)| {
            let s = String::from_utf8(v.clone()).unwrap();
            (k, normalize_file(k, &s))
        })
        .collect();
    json!({"argv": inv.argv, "env": inv.env, "files": files})
}

/// Python-mode invocation semantics match the golden vectors (with standard JSON).
#[test]
fn invocations_match_go() {
    let h = Antigravity::default();
    let cases = cases();
    assert_eq!(cases.len(), 5);
    for c in cases {
        let inv = h.invocation(&c.ws, &c.turn).unwrap();
        assert_eq!(
            as_json(&inv),
            normalize_inv_json(c.invocation),
            "{}: invocation",
            c.name
        );
        let sinv = h.session_invocation(&c.ws, &c.turn).unwrap();
        assert_eq!(
            as_json(&sinv),
            normalize_inv_json(c.session_invocation),
            "{}: session invocation",
            c.name
        );
    }
}

/// The policy timeout env appears only with a positive `policy_wait_secs`
/// (the launcher turns it into the hook timeout).
#[test]
fn policy_wait_sets_the_timeout_env_only_when_positive() {
    let h = Antigravity::default();
    let mut with_urls = 0;
    for mut c in cases() {
        let base = h.invocation(&c.ws, &c.turn).unwrap();
        assert!(!base.env.contains_key("VESPER_POLICY_TIMEOUT_SECS"));
        c.ws.policy_wait_secs = 600;
        let inv = h.invocation(&c.ws, &c.turn).unwrap();
        if base.env.contains_key("VESPER_POLICY_URL") {
            with_urls += 1;
            assert_eq!(inv.env["VESPER_POLICY_TIMEOUT_SECS"], "600");
        }
    }
    assert!(with_urls > 0);
}

const BIN: &str = "/opt/vesper/bin/vesper-harness";

/// Native mode is the python-mode invocation with the documented substitutions only:
/// the launcher and hook are `vesper-harness` subcommands and no `.py` file
/// is written.
#[test]
fn native_invocations_differ_only_by_the_hook_binary() {
    let h = Antigravity::default();
    for mut c in cases() {
        c.ws.policy_hook_command = vec![BIN.into()];
        for (got, mut want) in [
            (h.invocation(&c.ws, &c.turn).unwrap(), c.invocation.clone()),
            (
                h.session_invocation(&c.ws, &c.turn).unwrap(),
                c.session_invocation.clone(),
            ),
        ] {
            let name = &c.name;
            // argv: [python3, .vesper-run/agy-launch.py, …] → [BIN, agy-launch, …].
            let argv = want["argv"].as_array_mut().unwrap();
            assert_eq!(argv[..2], [json!("python3"), json!(AGY_LAUNCH_PATH)]);
            argv[0] = json!(BIN);
            argv[1] = json!("agy-launch");
            // The hook command and path name the binary.
            let python_cmd = want["env"]["VESPER_POLICY_HOOK_COMMAND"]
                .as_str()
                .unwrap()
                .to_string();
            assert!(python_cmd.starts_with("python3 '/workspace/.vesper-run/"));
            let native_cmd = format!("'{BIN}' agy-policy");
            want["env"]["VESPER_POLICY_HOOK_COMMAND"] = json!(native_cmd);
            want["env"]["VESPER_POLICY_HOOK_PATH"] = json!(BIN);
            // No python scripts; the config's hook_command is the binary.
            let files = want["files"].as_object_mut().unwrap();
            files.retain(|k, _| !k.ends_with(".py"));
            for (k, v) in files.iter_mut() {
                if k.ends_with("agy-config.json") {
                    let body = v.as_str().unwrap().replace(
                        &serde_json::to_string(&python_cmd).unwrap(),
                        &serde_json::to_string(&native_cmd).unwrap(),
                    );
                    *v = json!(body);
                }
            }
            assert_eq!(as_json(&got), normalize_inv_json(want), "{name}");
            assert!(got.files.keys().all(|k| !k.ends_with(".py")), "{name}");
        }
    }
}

#[test]
fn image_turns_never_use_acp() {
    let h = Antigravity::default();
    let c = cases()
        .into_iter()
        .find(|c| c.name == "image-generation")
        .unwrap();
    let sinv = h.session_invocation(&c.ws, &c.turn).unwrap();
    assert!(!sinv.argv.iter().any(|a| a == "acp"));
    assert!(!sinv.env.contains_key("VESPER_AGY_ACP"));
    let acp = cases().into_iter().find(|c| c.name == "explorer").unwrap();
    let sinv = h.session_invocation(&acp.ws, &acp.turn).unwrap();
    assert_eq!(sinv.env["VESPER_AGY_ACP"], "1");
    assert!(
        sinv.argv
            .ends_with(&["agy", "acp", "--stdio", "--disable-telemetry"].map(String::from))
    );
}
