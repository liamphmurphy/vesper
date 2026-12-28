use serde_json::{Value, json};

use super::session::{control_error, control_success};
use super::*;

fn golden_messages() -> Value {
    serde_json::from_str(include_str!("../../testdata/claude_messages.json")).unwrap()
}

#[test]
fn user_messages_and_control_responses_match_go() {
    let g = golden_messages();
    let images = [
        InlineImage {
            media_type: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G', 0, 1, 2],
        },
        InlineImage {
            media_type: "image/jpeg".into(),
            data: b"jpegdata".to_vec(),
        },
    ];
    let image_refs: Vec<&InlineImage> = images.iter().collect();
    assert_eq!(user_message("hello <b>", &[]), g["user_plain"]);
    assert_eq!(user_message("look", &image_refs), g["user_images"]);
    assert_eq!(
        control_success("r1", json!({"behavior": "allow", "updatedInput": {"a": 1}})),
        g["ok"]
    );
    assert_eq!(
        control_error("r2", "unsupported control request: foo"),
        g["err"]
    );
}

#[test]
fn block_text_flattens_like_go() {
    assert_eq!(block_text(None), "");
    assert_eq!(block_text(Some(&Value::Null)), "");
    assert_eq!(block_text(Some(&json!("hi"))), "hi");
    assert_eq!(
        block_text(Some(
            &json!([{"type": "text", "text": "a"}, null, {"type": "image"}, {"type": "text", "text": "b"}])
        )),
        "a\nb"
    );
    // Not text blocks: kept as JSON.
    assert_eq!(block_text(Some(&json!([1]))), "[1]");
    assert_eq!(block_text(Some(&json!(42))), "42");
}

#[test]
fn config_paths_take_the_tag() {
    assert_eq!(config_path("", "mcp.json"), ".vesper-run/mcp.json");
    assert_eq!(config_path("t1", "mcp.json"), ".vesper-run/t1-mcp.json");
}

/// The CLI's own report of a failed API call (`is_api_error_message`) ends
/// the turn as one error, never also as the reply. A rejected login
/// (`authentication_failed`, as an expired plan login whose refresh token is
/// spent reports it) says how to sign in again; other failures keep the
/// CLI's words.
#[test]
fn a_failed_api_call_is_one_error_and_a_rejected_login_says_how_to_sign_in() {
    let stream = |error: &str, text: &str| {
        [
            json!({"type": "assistant", "session_id": "s", "error": error,
                "is_api_error_message": true, "parent_tool_use_id": null,
                "message": {"model": "<synthetic>", "role": "assistant",
                    "content": [{"type": "text", "text": text}]}}),
            json!({"type": "result", "subtype": "success", "is_error": true,
                "session_id": "s", "result": text, "terminal_reason": "api_error"}),
        ]
    };
    let run = |lines: &[Value]| {
        let mut p = ClaudeParser::new(Usage::default());
        let events: Vec<Event> = lines
            .iter()
            .flat_map(|l| p.line(l.to_string().as_bytes()))
            .collect();
        (events, p.result())
    };
    let kinds = |events: &[Event]| {
        events
            .iter()
            .filter_map(|e| match e.as_body() {
                Some(EventBody::AssistantMessage { text, .. }) => Some(format!("reply: {text}")),
                Some(EventBody::Error { message }) => Some(format!("error: {message}")),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    let expired = "Failed to authenticate: OAuth session expired and could not be refreshed";
    let (events, res) = run(&stream("authentication_failed", expired));
    let errors = kinds(&events);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].starts_with("error: Claude Code is signed out ("),
        "{errors:?}"
    );
    assert!(res.error.contains(expired), "{}", res.error);
    assert!(res.error.contains("Settings → Credentials & API Secrets"));
    assert!(res.is_error && res.final_text.is_empty());

    let overloaded = "API Error: 529 Overloaded";
    let (events, res) = run(&stream("server_error", overloaded));
    assert_eq!(kinds(&events), vec![format!("error: {overloaded}")]);
    assert_eq!(res.error, overloaded);

    // With no result line (the CLI died), the error still settles the turn.
    let (events, res) = run(&stream("authentication_failed", expired)[..1]);
    assert!(kinds(&events).is_empty());
    assert!(res.is_error && res.error.starts_with("Claude Code is signed out ("));
}

// A read-only turn loses Bash with the file-editing tools, unless the node
// holds the turn's writes (`plan_shell`): then Bash stays, and only for a
// segment whose scopes give it a shell at all.
#[test]
fn read_only_turn_keeps_bash_only_when_its_writes_are_held() {
    use crate::agentdef::{Mode, OPTION_PLAN_SHELL, Resolved, ResolvedScope, Source};
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api:8000/mcp".into(),
        token: "tok".into(),
        token_env: "VESPER_TOKEN".into(),
        ..Workspace::default()
    };
    let turn = |scopes: &[&str], plan_shell: bool| {
        let mut options = BTreeMap::from([("readonly".to_owned(), "true".to_owned())]);
        if plan_shell {
            options.insert(OPTION_PLAN_SHELL.to_owned(), "true".to_owned());
        }
        let mut spec = Resolved {
            harness: HARNESS_CLAUDE_CODE.into(),
            harness_options: options,
            ..Resolved::default()
        };
        spec.scopes = ["repo:read", "repo:write", "tests:run"]
            .iter()
            .map(|s| ResolvedScope {
                scope: (*s).into(),
                mode: if scopes.contains(s) {
                    Mode::Allowed
                } else {
                    Mode::Denied
                },
                source: Source::Persona,
            })
            .collect();
        Turn {
            spec,
            prompt: "hi".into(),
            ..Turn::default()
        }
    };
    let coding = ["repo:read", "repo:write", "tests:run"];
    let held = build_config(&ws, &turn(&coding, true), true).unwrap();
    assert!(held.allow.iter().any(|t| t == "Bash"), "{:?}", held.allow);
    assert!(!held.deny.iter().any(|t| t == "Bash"), "{:?}", held.deny);
    for edit in ["Edit", "Write", "NotebookEdit"] {
        assert!(
            held.deny.iter().any(|t| t == edit),
            "{edit}: {:?}",
            held.deny
        );
    }
    let plain = build_config(&ws, &turn(&coding, false), true).unwrap();
    assert!(plain.deny.iter().any(|t| t == "Bash"), "{:?}", plain.deny);
    assert!(
        !plain.allow.iter().any(|t| t == "Bash"),
        "{:?}",
        plain.allow
    );
    // No shell scope: holding writes doesn't hand out a shell.
    let no_shell = build_config(&ws, &turn(&[], true), true).unwrap();
    assert!(
        no_shell.deny.iter().any(|t| t == "Bash"),
        "{:?}",
        no_shell.deny
    );
}
