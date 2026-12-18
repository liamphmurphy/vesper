//! Exercise every registered adapter against the shared harness contract.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, HARNESSES, Mode,
    OPTION_NO_TOOLS, Resolved, ResolvedScope, Source,
};
use vesper_harness::core::{
    Event, EventBody, HarnessError, ImageAttachment, ImageInputSupport, InlineImage, SteerMode,
    Turn, Workspace,
};
use vesper_harness::registry::for_name;
use vesper_harness::session::{
    PolicyDecision, PolicyFn, SessionCallbacks, SessionIo, check_policy,
};

fn sample_workspace() -> Workspace {
    Workspace {
        dependency_cache_dir: "/cache".into(),
        dir: "/workspace".into(),
        mcp_url: "http://127.0.0.1:8000/mcp".into(),
        token: "vsp_test_token".into(),
        token_env: "VESPER_TOKEN".into(),
        policy_token: "vsp_policy_token".into(),
        container_sandbox: true,
        policy_hook_command: vec!["/opt/vesper/bin/vesper-harness".into()],
        ..Workspace::default()
    }
}

fn sample_spec(harness: &str, opts: &[(&str, &str)]) -> Resolved {
    Resolved {
        harness: harness.to_string(),
        model: match harness {
            HARNESS_CLAUDE_CODE => "sonnet-4.6".into(),
            HARNESS_CODEX => "gpt-5.4".into(),
            HARNESS_ANTIGRAVITY => "gemini-4-neon".into(),
            HARNESS_LOCAL => "qwen2.5".into(),
            _ => "test-model".into(),
        },
        scopes: vec![ResolvedScope {
            scope: "repo:read".into(),
            mode: Mode::Allowed,
            source: Source::Agent,
        }],
        harness_options: opts
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        ..Resolved::default()
    }
}

fn sample_turn(harness: &str, opts: &[(&str, &str)]) -> Turn {
    Turn {
        spec: sample_spec(harness, opts),
        prompt: "Inspect the repo and summarize.".into(),
        session_id: String::new(),
        images: Vec::new(),
        system_append: String::new(),
        config_tag: String::new(),
    }
}

#[test]
fn all_harnesses_capabilities_match_trait_objects() {
    let declared = vesper_harness::agentdef::capabilities();
    assert_eq!(
        declared.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from(HARNESSES)
    );
    for name in HARNESSES {
        let h = for_name(name).unwrap();
        assert_eq!(h.name(), name);
        let caps = h.capabilities();
        assert_eq!(
            caps.sessions,
            h.as_session().is_some(),
            "{name}: capabilities.sessions must match as_session()"
        );
        assert_eq!(
            caps.persistent_sessions,
            h.as_persistent().is_some(),
            "{name}: capabilities.persistent_sessions must match as_persistent()"
        );
        assert!(
            !caps.persistent_sessions || caps.sessions,
            "{name}: persistent_sessions implies sessions"
        );
        assert!(caps.sessions, "{name}: all adapters support sessions");
        assert!(
            caps.persistent_sessions,
            "{name}: all adapters support persistent sessions"
        );
        assert_ne!(
            caps.steer_mode,
            SteerMode::None,
            "{name}: all adapters declare a steering mechanism"
        );
        assert_eq!(
            caps.reports_context_tokens, declared[name].reports_context_tokens,
            "{name}: HarnessCapabilities::reports_context_tokens must match agentdef::caps_of"
        );
        assert!(
            caps.reports_context_tokens,
            "{name}: every registered harness must report context_tokens"
        );
    }
}

#[test]
fn all_harnesses_produce_valid_headless_and_session_invocations() {
    let ws = sample_workspace();
    for name in HARNESSES {
        let h = for_name(name).unwrap();
        let turn = sample_turn(name, &[]);

        let inv = h.invocation(&ws, &turn).unwrap();
        assert!(!inv.argv.is_empty(), "{name}: headless argv non-empty");
        for path in inv.files.keys() {
            assert!(
                !path.starts_with('/') && !path.split('/').any(|p| p == ".."),
                "{name}: unsafe generated file path {path}"
            );
        }

        let sinv = h
            .as_session()
            .unwrap()
            .session_invocation(&ws, &turn)
            .unwrap();
        assert!(!sinv.argv.is_empty(), "{name}: session argv non-empty");
        for path in sinv.files.keys() {
            assert!(
                !path.starts_with('/') && !path.split('/').any(|p| p == ".."),
                "{name}: unsafe session file path {path}"
            );
        }
    }
}

#[test]
fn config_tag_isolates_generated_files_across_all_harnesses() {
    let ws = sample_workspace();
    for name in HARNESSES {
        let h = for_name(name).unwrap();
        let mut t1 = sample_turn(name, &[]);
        t1.config_tag = "turn-a".into();
        let mut t2 = sample_turn(name, &[]);
        t2.config_tag = "turn-b".into();

        let f1: BTreeSet<String> = h.invocation(&ws, &t1).unwrap().files.into_keys().collect();
        let f2: BTreeSet<String> = h.invocation(&ws, &t2).unwrap().files.into_keys().collect();

        // Any `.vesper-run/` temp config file must be tagged so concurrent turns
        // sharing a workspace don't overwrite each other.
        let shared_temp: Vec<&String> = f1
            .intersection(&f2)
            .filter(|p| p.starts_with(".vesper-run/") && !p.ends_with(".py"))
            .collect();
        assert!(
            shared_temp.is_empty(),
            "{name}: config_tag collision on {shared_temp:?}"
        );
    }
}

#[test]
fn no_tools_invocations_build_cleanly_for_all_harnesses() {
    let ws = sample_workspace();
    for name in HARNESSES {
        let h = for_name(name).unwrap();
        let turn = sample_turn(name, &[(OPTION_NO_TOOLS, "true")]);
        let inv = h.invocation(&ws, &turn).unwrap();
        assert!(!inv.argv.is_empty(), "{name}: no_tools headless argv");
        let sinv = h
            .as_session()
            .unwrap()
            .session_invocation(&ws, &turn)
            .unwrap();
        assert!(!sinv.argv.is_empty(), "{name}: no_tools session argv");
    }
}

#[tokio::test]
async fn in_process_policy_fails_closed() {
    // no_tools denies without consulting policy.
    let allow_all: PolicyFn = Arc::new(|_, _| Box::pin(async { PolicyDecision::Allow }));
    assert!(matches!(
        check_policy(Some(&allow_all), true, "Read", None).await,
        PolicyDecision::Deny(_)
    ));
    // Missing policy denies (fail closed).
    assert!(matches!(
        check_policy(None, false, "Read", Some(Map::new())).await,
        PolicyDecision::Deny(msg) if msg.contains("unavailable")
    ));
    // Empty deny reason receives default message.
    let empty_deny: PolicyFn =
        Arc::new(|_, _| Box::pin(async { PolicyDecision::Deny(String::new()) }));
    assert_eq!(
        check_policy(Some(&empty_deny), false, "Bash", None).await,
        PolicyDecision::Deny("Vesper denied the tool".into())
    );
}

#[test]
fn image_attachments_respect_declared_capabilities() {
    let ws = sample_workspace();
    let img = ImageAttachment::with_inline(
        ".vesper-run/ref.png",
        InlineImage {
            media_type: "image/png".into(),
            data: vec![0x89, b'P', b'N', b'G'],
        },
    );

    for name in HARNESSES {
        let h = for_name(name).unwrap();
        let mut turn = sample_turn(name, &[]);
        turn.images = vec![img.clone()];
        let inv = h.invocation(&ws, &turn).unwrap();

        match h.capabilities().images {
            ImageInputSupport::FilePath => {
                assert!(
                    inv.argv.iter().any(|a| a.contains(".vesper-run/ref.png")),
                    "{name}: expected image path in argv: {:?}",
                    inv.argv
                );
            }
            ImageInputSupport::InlineBytes => {
                let has_base64 = inv
                    .files
                    .values()
                    .any(|b| String::from_utf8_lossy(b).contains("iVBORw=="));
                assert!(has_base64, "{name}: expected inline base64 image in files");
            }
            ImageInputSupport::Both => {
                assert!(
                    inv.argv.iter().any(|a| a.contains(".vesper-run/ref.png")),
                    "{name}: expected reference image path in prompt argv: {:?}",
                    inv.argv
                );
            }
            ImageInputSupport::None => {
                // Gracefully ignores attachments without error.
                assert!(!inv.argv.is_empty());
            }
        }
    }
}

#[test]
fn parsers_emit_canonical_event_bodies_and_detect_rate_limits() {
    let cases: [(&str, &[&str]); HARNESSES.len()] = [
        (
            HARNESS_CLAUDE_CODE,
            &[
                r#"{"type":"system","subtype":"init","model":"claude-sonnet-4-6","session_id":"c-1"}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Working on it"}]}}"#,
                r#"{"type":"result","is_error":true,"result":"429 rate limit exceeded","num_turns":1,"duration_ms":10}"#,
            ],
        ),
        (
            HARNESS_CODEX,
            &[
                r#"{"type":"thread.started","thread_id":"x-1"}"#,
                r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Working on it"}}"#,
                r#"{"type":"turn.failed","error":{"message":"429 rate limit exceeded"}}"#,
            ],
        ),
        (
            HARNESS_ANTIGRAVITY,
            &[
                r#"{"event":"init","session_id":"a-1","model":"gemini-4-neon"}"#,
                r#"{"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED: quota exceeded (429)"}}"#,
            ],
        ),
        (
            HARNESS_LOCAL,
            &[
                r#"{"type":"init","model":"qwen2.5","session_id":"l-1"}"#,
                r#"{"type":"text_delta","text":"Working on it"}"#,
                r#"{"type":"error","error":"429 rate limit exceeded"}"#,
            ],
        ),
    ];

    assert_eq!(
        BTreeSet::from(cases.map(|(name, _)| name)),
        BTreeSet::from(HARNESSES)
    );
    for (name, lines) in cases {
        let h = for_name(name).unwrap();
        let mut parser = h.new_parser("test-model");
        let mut all_events = Vec::new();
        for line in lines {
            all_events.extend(parser.line(line.as_bytes()));
        }
        assert!(!all_events.is_empty(), "{name}: expected parsed events");
        for ev in &all_events {
            let body = ev
                .as_body()
                .unwrap_or_else(|| panic!("{name}: non-canonical event {ev:?}"));
            let round_tripped = Event::from(body);
            assert_eq!(round_tripped, *ev, "{name}: EventBody round-trip mismatch");
        }
        assert!(
            all_events
                .iter()
                .any(|e| matches!(e.as_body(), Some(EventBody::HarnessStarted { .. }))),
            "{name}: missing HarnessStarted event"
        );
        assert!(
            all_events
                .iter()
                .any(|e| matches!(e.as_body(), Some(EventBody::Error { .. }))),
            "{name}: missing Error event"
        );
        let res = parser.result();
        assert!(res.is_error, "{name}: expected is_error on rate limit");
        assert!(
            res.usage_limited,
            "{name}: expected usage_limited on rate limit ({:?})",
            res.error
        );
    }
}

#[tokio::test]
async fn all_session_harnesses_observe_immediate_cancellation() {
    let ws = sample_workspace();
    for name in HARNESSES {
        let h = for_name(name).unwrap();
        let sh = h.as_session().unwrap();
        let turn = sample_turn(name, &[]);

        // Duplex pipes that stay open and never respond.
        let (stdin_w, _stdin_r) = tokio::io::duplex(4096);
        let (_stdout_w, stdout_r) = tokio::io::duplex(4096);
        let io = SessionIo {
            stdin: Box::new(stdin_w),
            stdout: Box::new(stdout_r),
        };
        let cancel = CancellationToken::new();
        cancel.cancel();

        let res = tokio::time::timeout(
            Duration::from_secs(2),
            sh.run_session(cancel, io, &ws, &turn, SessionCallbacks::default()),
        )
        .await
        .unwrap_or_else(|_| panic!("{name}: run_session hung on cancelled token"));
        assert!(
            matches!(res, Err(HarnessError::Cancelled)),
            "{name}: expected Cancelled, got {res:?}"
        );
    }
}

#[test]
fn typed_event_body_covers_plan_and_activity_shapes() {
    let ev = Event::from(EventBody::ToolCall(vesper_harness::core::ToolCallEvent {
        id: "call-1".into(),
        tool: "Read".into(),
        input: json!({"file_path": "README.md"}),
        status: None,
        subagent: false,
        context_tokens: None,
        denied_by_harness: false,
    }));
    assert_eq!(ev.kind.as_str(), "tool_call");
    assert_eq!(ev.payload["tool"], Value::from("Read"));
    assert!(matches!(ev.as_body(), Some(EventBody::ToolCall(_))));
}

#[test]
fn resumed_antigravity_turn_does_not_reinject_vesper_rules_into_prompt() {
    let ws = sample_workspace();
    let h = for_name(HARNESS_ANTIGRAVITY).unwrap();
    let mut turn = sample_turn(HARNESS_ANTIGRAVITY, &[]);
    turn.session_id = "conv-existing".into();
    turn.prompt = "Why is flake.nix needed?".into();
    turn.system_append = format!(
        "{}\n# Vesper chat\nHuge instructions\n{}",
        vesper_harness::instructions::SECTION_START,
        vesper_harness::instructions::SECTION_END
    );

    let inv = h.invocation(&ws, &turn).unwrap();
    let p_idx = inv
        .argv
        .iter()
        .position(|a| a == "-p")
        .expect("-p flag present");
    assert_eq!(
        inv.argv[p_idx + 1],
        "Why is flake.nix needed?",
        "resumed Antigravity turns must not re-prepend generated Vesper instructions into the prompt"
    );
}

#[test]
fn loads_workspace_rules_matches_harness_contracts() {
    for name in HARNESSES {
        let caps = for_name(name).unwrap().capabilities();
        let expected = matches!(name, HARNESS_ANTIGRAVITY | HARNESS_CODEX);
        assert_eq!(
            caps.loads_workspace_rules, expected,
            "{name}: unexpected loads_workspace_rules"
        );
    }
}

#[test]
fn all_harnesses_report_context_tokens_in_parser() {
    // 1. Codex: single-step turn reports exact input_tokens.
    let codex = for_name(HARNESS_CODEX).unwrap();
    let mut p = codex.new_parser("gpt-5.4");
    p.line(br#"{"type":"thread.started","thread_id":"th-1"}"#);
    p.line(br#"{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"ok"}}"#);
    p.line(br#"{"type":"turn.completed","usage":{"input_tokens":42000,"cached_input_tokens":30000,"output_tokens":500}}"#);
    assert_eq!(p.context_tokens(), 42000);
    assert_eq!(p.result().usage.context_tokens, 42000);

    // 2. Codex: multi-step turn with 2 parallel tools in step 1 + reply in step 2
    // divides turn-cumulative input_tokens by 2 distinct model steps (not 3 tool calls).
    let mut p = codex.new_parser("gpt-5.4");
    p.line(br#"{"type":"thread.started","thread_id":"th-2"}"#);
    p.line(
        br#"{"type":"item.started","item":{"id":"c1","type":"command_execution","command":"ls"}}"#,
    );
    p.line(
        br#"{"type":"item.started","item":{"id":"c2","type":"command_execution","command":"pwd"}}"#,
    );
    p.line(br#"{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"ls","exit_code":0,"aggregated_output":"a"}}"#);
    p.line(br#"{"type":"item.completed","item":{"id":"c2","type":"command_execution","command":"pwd","exit_code":0,"aggregated_output":"/w"}}"#);
    p.line(br#"{"type":"item.completed","item":{"id":"m2","type":"agent_message","text":"done"}}"#);
    p.line(br#"{"type":"turn.completed","usage":{"input_tokens":120000,"cached_input_tokens":80000,"output_tokens":400}}"#);
    assert_eq!(p.context_tokens(), 60000);

    // 3. Codex: explicit token_count event overrides the heuristic with exact last_token_usage.
    let mut p = codex.new_parser("gpt-5.4");
    p.line(br#"{"type":"thread.started","thread_id":"th-3"}"#);
    p.line(br#"{"type":"token_count","info":{"last_token_usage":{"input_tokens":73500,"output_tokens":200}}}"#);
    assert_eq!(p.context_tokens(), 73500);
    p.line(br#"{"type":"turn.completed","usage":{"input_tokens":140000,"cached_input_tokens":90000,"output_tokens":400}}"#);
    assert_eq!(p.context_tokens(), 73500);

    // 4. Local: per-request "usage" updates context_tokens to the latest prompt_tokens
    // (not the cumulative sum across requests).
    let local = for_name(HARNESS_LOCAL).unwrap();
    let mut p = local.new_parser("qwen2.5");
    p.line(br#"{"type":"usage","usage":{"prompt_tokens":12000,"completion_tokens":100}}"#);
    assert_eq!(p.context_tokens(), 12000);
    p.line(br#"{"type":"usage","usage":{"prompt_tokens":18500,"completion_tokens":200}}"#);
    assert_eq!(p.context_tokens(), 18500);
    assert_eq!(p.result().usage.input_tokens, 30500);

    // 5. Antigravity: step_update updates context_tokens live before result arrives.
    let agy = for_name(HARNESS_ANTIGRAVITY).unwrap();
    let mut p = agy.new_parser("gemini-4-neon");
    p.line(br#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"hi","usage":{"input_tokens":5000,"output_tokens":100,"cache_read_tokens":40000}}}"#);
    assert_eq!(p.context_tokens(), 45000);
}

#[test]
fn all_harnesses_cap_tool_output_and_track_shell_output_bytes() {
    let ws = sample_workspace();
    let turn_for = |harness: &str| Turn {
        spec: sample_spec(harness, &[]),
        prompt: "hi".into(),
        ..Turn::default()
    };
    // 1. Claude Code sets BASH_MAX_OUTPUT_LENGTH to the shared cap.
    let claude = for_name(HARNESS_CLAUDE_CODE).unwrap();
    let claude_inv = claude
        .invocation(&ws, &turn_for(HARNESS_CLAUDE_CODE))
        .unwrap();
    assert_eq!(
        claude_inv
            .env
            .get("BASH_MAX_OUTPUT_LENGTH")
            .map(String::as_str),
        Some("16000")
    );

    // 2. Codex sets tool_output_token_limit=4000 in its -c overrides.
    let codex = for_name(HARNESS_CODEX).unwrap();
    let codex_inv = codex.invocation(&ws, &turn_for(HARNESS_CODEX)).unwrap();
    assert!(
        codex_inv
            .argv
            .iter()
            .any(|a| a == "tool_output_token_limit=4000"),
        "expected tool_output_token_limit=4000 in codex argv: {:?}",
        codex_inv.argv
    );

    // 3. Every registered harness parser records shell_output_bytes on Bash results.
    let mut p = claude.new_parser("sonnet-5.6");
    p.line(br#"{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"tu1","name":"Bash","input":{"command":"echo hi"}}]}}"#);
    p.line(br#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu1","content":"hello world"}]}}"#);
    assert_eq!(p.result().usage.shell_output_bytes, 11);

    let mut p = codex.new_parser("gpt-5.4");
    p.line(br#"{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"echo hi","exit_code":0,"aggregated_output":"hello world"}}"#);
    assert_eq!(p.result().usage.shell_output_bytes, 11);

    let agy = for_name(HARNESS_ANTIGRAVITY).unwrap();
    let mut p = agy.new_parser("gemini-4-neon");
    p.line(br#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_info":{"name":"run_command","parameters":{"CommandLine":"echo hi"},"output":"hello world"}}}"#);
    assert_eq!(p.result().usage.shell_output_bytes, 11);

    let local = for_name(HARNESS_LOCAL).unwrap();
    let mut p = local.new_parser("qwen2.5");
    p.line(br#"{"type":"tool_call","tool_call_id":"tc1","tool_name":"Bash","tool_args":"{}"}"#);
    p.line(br#"{"type":"tool_result","tool_call_id":"tc1","tool_name":"Bash","tool_output":"hello world"}"#);
    assert_eq!(p.result().usage.shell_output_bytes, 11);
}
