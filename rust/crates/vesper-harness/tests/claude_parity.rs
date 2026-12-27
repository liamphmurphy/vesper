//! Byte and event parity of the Claude Code adapter with golden files under
//! testdata/claude_*.json (parser, invocation and session invocation) for the
//! same inputs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use base64::Engine;
use serde_json::{Value, json};

use vesper_harness::agentdef::Resolved;
use vesper_harness::claude::ClaudeCode;
use vesper_harness::core::{
    Event, Harness, ImageAttachment, TOOL_HOOK_PATH, Turn, TurnResult, Usage, Workspace,
};
use vesper_harness::session::SessionHarness;

const CRATE: &str = env!("CARGO_MANIFEST_DIR");

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{CRATE}/{path}")).unwrap()
}

fn golden(name: &str) -> Value {
    serde_json::from_str(&read(&format!("testdata/{name}"))).unwrap()
}

/// The golden JSON carries every number as float64 (whole floats without a
/// fraction); compare numbers by value.
fn norm(v: Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(xs) => Value::Array(xs.into_iter().map(norm).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, norm(v))).collect()),
        v => v,
    }
}

fn events_json(evs: Vec<Event>) -> Value {
    Value::Array(
        evs.into_iter()
            .map(|e| json!({"type": e.kind.as_str(), "payload": e.payload}))
            .collect(),
    )
}

fn result_json(r: &TurnResult) -> Value {
    json!({
        "usage_limited": r.usage_limited,
        "session_id": r.session_id,
        "usage": r.usage,
        "is_error": r.is_error,
        "error": r.error,
        "final_text": r.final_text,
        "opening": r.opening,
        "images": r.images,
        "rate_limits": r.rate_limits,
    })
}

fn check_parse(stream: &str, golden_name: &str) {
    let g = golden(golden_name);
    let baseline: Usage = serde_json::from_value(g["baseline"].clone()).unwrap();
    let h = ClaudeCode { baseline };
    let mut p = h.new_parser("");
    let want_lines = g["lines"].as_array().unwrap();
    let got_lines: Vec<&str> = stream.lines().collect();
    assert_eq!(
        got_lines.len(),
        want_lines.len(),
        "{golden_name}: line count"
    );
    for (i, (line, want)) in got_lines.iter().zip(want_lines).enumerate() {
        let got = events_json(p.line(line.as_bytes()));
        assert_eq!(
            norm(got),
            norm(want.clone()),
            "{golden_name}: line {} events differ",
            i + 1
        );
    }
    assert_eq!(
        norm(result_json(&p.result())),
        norm(g["result"].clone()),
        "{golden_name}: result"
    );
}

#[test]
fn parses_the_recorded_turn_like_go() {
    check_parse(
        &read("testdata/claude-turn.jsonl"),
        "claude_parse_turn.json",
    );
}

#[test]
fn parses_the_auth_error_like_go() {
    check_parse(
        &read("testdata/claude-auth-error.jsonl"),
        "claude_parse_auth_error.json",
    );
}

/// Streaming activity, rich blocks, sub agents, rate limits, WebSearch links
/// (clipped output, a swapped query, an error result), cache usage,
/// resumed-session cost, harness denials, and malformed lines.
#[test]
fn parses_the_rich_stream_like_go() {
    check_parse(
        &read("testdata/claude_rich.jsonl"),
        "claude_parse_rich.json",
    );
}

#[test]
fn parses_a_usage_limit_like_go() {
    check_parse(
        &read("testdata/claude_limit.jsonl"),
        "claude_parse_limit.json",
    );
}

struct Case {
    name: String,
    ws: Workspace,
    turn: Turn,
    invocation: Value,
    session_invocation: Value,
}

fn cases() -> Vec<Case> {
    let s = |v: &Value| v.as_str().unwrap().to_string();
    golden("claude_invocations.json")
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let w = &c["workspace"];
            let t = &c["turn"];
            let spec: Resolved = serde_json::from_value(t["spec"].clone()).unwrap();
            Case {
                name: s(&c["name"]),
                ws: Workspace {
                    dir: s(&w["dir"]),
                    mcp_url: s(&w["mcp_url"]),
                    token: s(&w["token"]),
                    token_env: s(&w["token_env"]),
                    policy_token: s(&w["policy_token"]),
                    ..Workspace::default()
                },
                turn: Turn {
                    spec,
                    prompt: s(&t["prompt"]),
                    session_id: s(&t["session_id"]),
                    system_append: s(&t["system_append"]),
                    config_tag: s(&t["config_tag"]),
                    images: t["inline_images"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|im| {
                            ImageAttachment::inline(
                                s(&im["media_type"]),
                                base64::engine::general_purpose::STANDARD
                                    .decode(s(&im["data"]))
                                    .unwrap(),
                            )
                        })
                        .collect(),
                },
                invocation: c["invocation"].clone(),
                session_invocation: c["session_invocation"].clone(),
            }
        })
        .collect()
}

fn normalize_file_body(path: &str, bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if path.ends_with(".json") {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            return v.to_string();
        }
    } else if path.ends_with(".jsonl") {
        let lines: Result<Vec<String>, _> = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).map(|v| v.to_string()))
            .collect();
        if let Ok(lines) = lines {
            return lines.join("\n");
        }
    } else if path.ends_with("/SKILL.md") {
        return text
            .replace(r"\u003c", "<")
            .replace(r"\u003e", ">")
            .replace(r"\u0026", "&")
            .replace(r"\u2028", "\u{2028}")
            .replace(r"\u2029", "\u{2029}");
    }
    text.into_owned()
}

fn check_invocation(name: &str, got: &vesper_harness::core::Invocation, want: &Value) {
    let argv: Vec<String> = serde_json::from_value(want["argv"].clone()).unwrap();
    assert_eq!(got.argv, argv, "{name}: argv");
    let env: BTreeMap<String, String> = serde_json::from_value(want["env"].clone()).unwrap();
    assert_eq!(got.env, env, "{name}: env");
    let files: BTreeMap<String, String> = serde_json::from_value(want["files"].clone()).unwrap();
    let files: BTreeMap<String, Vec<u8>> = files
        .into_iter()
        .map(|(k, v)| (k, v.into_bytes()))
        .collect();
    assert_eq!(
        got.files.keys().collect::<Vec<_>>(),
        files.keys().collect::<Vec<_>>(),
        "{name}: file names"
    );
    for (path, body) in &files {
        assert_eq!(
            normalize_file_body(path, &got.files[path]),
            normalize_file_body(path, body),
            "{name}: {path} differs"
        );
    }
}

/// Python-hook mode (no native hook command) writes exactly the golden argv, env
/// and files, byte for byte.
#[test]
fn invocations_match_go() {
    let cases = cases();
    assert_eq!(cases.len(), 5);
    for c in &cases {
        let inv = ClaudeCode::default().invocation(&c.ws, &c.turn).unwrap();
        check_invocation(&c.name, &inv, &c.invocation);
        let sinv = ClaudeCode::default()
            .session_invocation(&c.ws, &c.turn)
            .unwrap();
        check_invocation(
            &format!("{} (session)", c.name),
            &sinv,
            &c.session_invocation,
        );
    }
}

/// `policy_wait_secs` sets the policy env and the hook timeout (wait + 15)
/// only when positive; the default stays 20.
#[test]
fn policy_wait_extends_the_hook_timeout() {
    let mut hooked = 0;
    for c in cases() {
        let timeout = |ws: &Workspace| {
            let inv = ClaudeCode::default().invocation(ws, &c.turn).unwrap();
            let settings = inv
                .files
                .iter()
                .find(|(k, _)| k.ends_with("claude-settings.json"))
                .map(|(_, v)| serde_json::from_slice::<Value>(v).unwrap())
                .unwrap();
            (
                settings["hooks"]["PreToolUse"][0]["hooks"][0]["timeout"].clone(),
                inv.env.get("VESPER_POLICY_TIMEOUT_SECS").cloned(),
            )
        };
        let (base, base_env) = timeout(&c.ws);
        let ws = Workspace {
            policy_wait_secs: 600,
            ..c.ws.clone()
        };
        let (waiting, waiting_env) = timeout(&ws);
        assert_eq!(base_env, None, "{}", c.name);
        if base.is_null() {
            assert!(waiting.is_null(), "{}", c.name);
            continue;
        }
        hooked += 1;
        assert_eq!(base, json!(20), "{}", c.name);
        assert_eq!(waiting, json!(615), "{}", c.name);
        assert_eq!(waiting_env.as_deref(), Some("600"), "{}", c.name);
    }
    assert!(hooked > 0);
}

/// The documented difference (core::tool_hook): with the guest's native
/// `vesper-harness` binary the hook command runs `policy-check` and no
/// python script is written; everything else stays as golden.
#[test]
fn native_hook_replaces_only_the_python_bridge() {
    let bin = "/opt/vesper/bin/vesper-harness";
    let native = "'/opt/vesper/bin/vesper-harness' policy-check";
    let python = "python3 '/workspace/.vesper-run/tool-policy.py'";
    for c in cases() {
        let ws = Workspace {
            policy_hook_command: vec![bin.into()],
            ..c.ws.clone()
        };
        let inv = ClaudeCode::default().invocation(&ws, &c.turn).unwrap();
        let mut want = c.invocation.clone();
        want["env"]["VESPER_POLICY_HOOK_COMMAND"] = json!(native);
        want["env"]["VESPER_POLICY_HOOK_PATH"] = json!(bin);
        let files = want["files"].as_object_mut().unwrap();
        assert!(files.remove(TOOL_HOOK_PATH).is_some(), "{}", c.name);
        for (path, body) in files.iter_mut() {
            if path.ends_with("claude-settings.json") {
                // The command is a JSON string inside the settings file.
                let quoted = |s: &str| serde_json::to_string(s).unwrap();
                *body = json!(
                    body.as_str()
                        .unwrap()
                        .replace(&quoted(python), &quoted(native))
                );
            }
        }
        check_invocation(&format!("{} (native)", c.name), &inv, &want);
        // Sessions answer hooks in-process: no command either way.
        let sinv = ClaudeCode::default()
            .session_invocation(&ws, &c.turn)
            .unwrap();
        check_invocation(
            &format!("{} (native session)", c.name),
            &sinv,
            &c.session_invocation,
        );
    }
}

#[test]
fn harness_surface() {
    let h = ClaudeCode::default();
    assert_eq!(h.name(), "claude-code");
    assert!(h.as_session().is_some());
    assert!(h.as_persistent().is_some());
}

/// A read dir (an aside's view of its parent's checkout) adds exactly one
/// `--add-dir=<dir>` to both invocations and a deny rule for its private
/// `.vesper-run` (where its run's MCP token lives) when the turn has tools,
/// and changes nothing else, so a read-only turn keeps denying every edit.
#[test]
fn read_dirs_add_one_add_dir_flag_each() {
    let private = "Read(//parent/checkout/.vesper-run/**)";
    // The argv with the read dir's additions taken out again.
    let without_read_dir = |argv: &[String]| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for a in argv.iter().filter(|a| *a != "--add-dir=/parent/checkout/") {
            if out.last().is_some_and(|f| f == "--disallowedTools") {
                let rules: Vec<&str> = a.split(',').filter(|r| *r != private).collect();
                if rules.is_empty() {
                    out.pop();
                } else {
                    out.push(rules.join(","));
                }
            } else {
                out.push(a.clone());
            }
        }
        out
    };
    for c in cases() {
        let ws = Workspace {
            read_dirs: vec!["/parent/checkout/".into()],
            ..c.ws.clone()
        };
        let h = ClaudeCode::default();
        for (label, base, with) in [
            (
                "invocation",
                h.invocation(&c.ws, &c.turn).unwrap(),
                h.invocation(&ws, &c.turn).unwrap(),
            ),
            (
                "session",
                h.session_invocation(&c.ws, &c.turn).unwrap(),
                h.session_invocation(&ws, &c.turn).unwrap(),
            ),
        ] {
            assert!(
                !base.argv.iter().any(|a| a.starts_with("--add-dir")),
                "{} {label}",
                c.name
            );
            assert_eq!(
                with.argv
                    .iter()
                    .filter(|a| a.starts_with("--add-dir"))
                    .collect::<Vec<_>>(),
                ["--add-dir=/parent/checkout/"],
                "{} {label}: {:?}",
                c.name,
                with.argv
            );
            let denied = with
                .argv
                .windows(2)
                .any(|w| w[0] == "--disallowedTools" && w[1].split(',').any(|r| r == private));
            let has_tools = with.argv.iter().any(|a| a == "--allowedTools");
            assert_eq!(denied, has_tools, "{} {label}: {:?}", c.name, with.argv);
            assert_eq!(
                without_read_dir(&with.argv),
                base.argv,
                "{} {label}",
                c.name
            );
            assert_eq!(with.files, base.files, "{} {label}", c.name);
        }
    }
}
