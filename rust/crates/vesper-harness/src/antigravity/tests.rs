//! Unit tests that need the adapter's private state (the session-state
//! tests and the ACP golden vectors); the public API's parity tests live in
//! tests/antigravity_*.rs.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::session::{RpcError, SessionState, UpdateParams};
use super::*;
use crate::agentdef::{Mode, ResolvedScope, Source};
use crate::core::{Event, PriceTable};
use crate::session::SessionCallbacks;

#[derive(Default)]
struct Captured {
    events: Mutex<Vec<Event>>,
    deltas: Mutex<Vec<String>>,
    contexts: Mutex<Vec<i64>>,
}

fn capture() -> (Arc<Captured>, SessionCallbacks) {
    let c = Arc::new(Captured::default());
    let (e, d, x) = (c.clone(), c.clone(), c.clone());
    let cb = SessionCallbacks {
        on_event: Some(Arc::new(move |ev| e.events.lock().unwrap().push(ev))),
        on_text_delta: Some(Arc::new(move |s: &str| {
            d.deltas.lock().unwrap().push(s.into())
        })),
        on_context_tokens: Some(Arc::new(move |n| x.contexts.lock().unwrap().push(n))),
        ..SessionCallbacks::default()
    };
    (c, cb)
}

fn event_json(evs: &[Event]) -> Value {
    Value::Array(
        evs.iter()
            .map(|e| json!({"type": e.kind.as_str(), "payload": Value::Object(e.payload.clone())}))
            .collect(),
    )
}

pub(super) fn result_json(r: &crate::core::TurnResult) -> Value {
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

/// Values as a JSON round trip reads them back, so integers and floats
/// compare by value.
fn norm(v: Value) -> Value {
    serde_json::from_str(&v.to_string()).unwrap()
}

fn updates(params: &[&str]) -> Vec<Option<UpdateParams>> {
    params
        .iter()
        .map(|p| serde_json::from_str::<UpdateParams>(p).ok())
        .collect()
}

#[test]
fn acp_updates_match_go() {
    let golden: Vec<Value> =
        serde_json::from_str(include_str!("../../testdata/agy_acp.json")).unwrap();
    assert_eq!(golden.len(), 5);
    for g in golden {
        let name = g["name"].as_str().unwrap();
        let prices: PriceTable = serde_json::from_value(g["prices"].clone()).unwrap_or_default();
        let (c, cb) = capture();
        let mut st = SessionState::new(g["model"].as_str().unwrap(), prices, "sess-1", cb);
        for u in g["updates"].as_array().unwrap() {
            let raw = u.as_str().unwrap();
            st.handle_update(updates(&[raw]).pop().flatten());
        }
        let finish: Value = serde_json::from_str(g["finish"].as_str().unwrap()).unwrap_or_default();
        let rpc_err = (!g["rpc_error"].is_null()).then(|| RpcError {
            code: g["rpc_error"]["code"].as_i64().unwrap(),
            message: g["rpc_error"]["message"].as_str().unwrap().into(),
            data: g["rpc_error"]["data"].clone(),
        });
        st.finish_prompt(&finish, rpc_err.as_ref());
        let evs = c.events.lock().unwrap().clone();
        assert_eq!(norm(event_json(&evs)), g["events"], "{name}: events");
        assert_eq!(
            json!(*c.deltas.lock().unwrap()),
            g["deltas"],
            "{name}: text deltas"
        );
        assert_eq!(
            json!(*c.contexts.lock().unwrap()),
            g["contexts"],
            "{name}: context tokens"
        );
        assert_eq!(norm(result_json(&st.res)), g["result"], "{name}: result");
    }
}

#[test]
fn tool_names_in_events() {
    for (name, want) in [
        ("run_command", "Bash"),
        ("read_file", "Read"),
        ("write_file", "Write"),
        ("edit_file", "Edit"),
        ("invoke_subagent", "Agent"),
        ("run_workflow", "Agent"),
        ("view_file", "Read"),
        ("write_to_file", "Write"),
        ("replace_file_content", "Edit"),
        ("call_mcp_tool", "call_mcp_tool"),
        (
            "mcp_vesper_search_knowledge",
            "mcp__vesper_search_knowledge",
        ),
        ("browser_subagent", "browser_subagent"),
    ] {
        assert_eq!(antigravity_tool(name, None).0, want, "{name}");
    }
    // Every MCP tool arrives through call_mcp_tool; the policy must see it as
    // that server's tool, or a read-only chat is refused its own tools.
    let args = json!({"ServerName": "vesper", "ToolName": "list_tickets", "Arguments": {"q": "x"}});
    let (tool, input) = antigravity_tool("call_mcp_tool", args.as_object());
    assert_eq!(tool, "mcp__vesper__list_tickets");
    assert_eq!(input.unwrap().get("q"), Some(&Value::from("x")));
    // Unknown tools without arguments keep a nil input.
    assert_eq!(antigravity_tool("browser_subagent", None).1, None);
}

fn spec(scopes: &[(&str, Mode)], opts: &[(&str, &str)]) -> Resolved {
    Resolved {
        harness: HARNESS_ANTIGRAVITY.into(),
        model: "gemini-3.8-flash".into(),
        scopes: scopes
            .iter()
            .map(|(s, m)| ResolvedScope {
                scope: s.to_string(),
                mode: m.clone(),
                source: Source::Agent,
            })
            .collect(),
        harness_options: opts
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..Resolved::default()
    }
}

#[test]
fn deny_rules_follow_the_spec() {
    use Mode::{Allowed, Denied, RequiresApproval};
    let cases: Vec<(&str, Resolved, Vec<&str>, Vec<&str>)> = vec![
        (
            "read-only chat",
            spec(&[("repo:read", Allowed)], &[("readonly", "true")]),
            vec!["command(*)", "write_file(*)", "read_url(*)"],
            vec![],
        ),
        (
            "explorer with repo:read gates commands through the hook",
            spec(
                &[("repo:read", Allowed)],
                &[
                    ("readonly", "true"),
                    (OPTION_NO_MCP, "true"),
                    (OPTION_SUBAGENTS, "false"),
                ],
            ),
            vec!["write_file(*)", "read_url(*)", "mcp(*)"],
            vec!["command(*)"],
        ),
        (
            "explorer without repo:read",
            spec(
                &[],
                &[
                    ("readonly", "true"),
                    (OPTION_NO_MCP, "true"),
                    (OPTION_SUBAGENTS, "false"),
                ],
            ),
            vec!["command(*)", "write_file(*)", "mcp(*)"],
            vec![],
        ),
        (
            "coding run",
            spec(
                &[
                    ("repo:read", Allowed),
                    ("repo:write", Allowed),
                    ("tests:run", Allowed),
                    ("web:read", Allowed),
                ],
                &[],
            ),
            vec![],
            vec!["command(*)", "write_file(*)", "read_url(*)"],
        ),
        (
            // Plan mode reaches agy as `readonly` on a coding chat's segment.
            "coding chat in Plan mode",
            spec(
                &[
                    ("repo:read", Allowed),
                    ("repo:write", Allowed),
                    ("tests:run", Allowed),
                ],
                &[("readonly", "true"), ("sandbox", "read-only")],
            ),
            vec!["command(*)", "write_file(*)"],
            vec![],
        ),
        (
            // The node holds this Plan turn's writes: commands run (the hook
            // judges each one), file writes stay denied.
            "coding chat in Plan mode on a guarded node",
            spec(
                &[
                    ("repo:read", Allowed),
                    ("repo:write", Allowed),
                    ("tests:run", Allowed),
                ],
                &[
                    ("readonly", "true"),
                    ("sandbox", "read-only"),
                    (OPTION_PLAN_SHELL, "true"),
                ],
            ),
            vec!["write_file(*)"],
            vec!["command(*)"],
        ),
        (
            "a guarded read-only chat without a shell scope",
            spec(
                &[("repo:read", Allowed)],
                &[("readonly", "true"), (OPTION_PLAN_SHELL, "true")],
            ),
            vec!["command(*)", "write_file(*)"],
            vec![],
        ),
        (
            "approval-gated writes stay denied",
            spec(
                &[
                    ("repo:read", Allowed),
                    ("repo:write", RequiresApproval),
                    ("tests:run", Allowed),
                ],
                &[],
            ),
            vec!["write_file(*)"],
            vec!["command(*)"],
        ),
        (
            "image step writes elsewhere",
            spec(
                &[],
                &[("readonly", "true"), (OPTION_IMAGE_GENERATION, "true")],
            ),
            vec!["command(*)"],
            vec!["write_file(*)"],
        ),
        (
            "no tools",
            spec(&[("repo:read", Denied)], &[(OPTION_NO_TOOLS, "true")]),
            vec!["command(*)", "read_file(*)", "write_file(*)", "mcp(*)"],
            vec![],
        ),
    ];
    for (name, s, want, not_want) in cases {
        let deny = deny_rules(&s);
        for w in want {
            assert!(deny.contains(&w), "{name}: {deny:?} lacks {w}");
        }
        for w in not_want {
            assert!(!deny.contains(&w), "{name}: {deny:?} has {w}");
        }
    }
}

/// An aside's read dir is trusted next to its own working dir, while the
/// read-only deny rules keep refusing writes and commands.
#[test]
fn read_dirs_are_trusted_but_not_writable() {
    use Mode::Denied;
    let ws = Workspace {
        dir: "/parent/.vesper-run/asides/run-2".into(),
        read_dirs: vec!["/parent".into()],
        mcp_url: "http://api:8000/mcp".into(),
        token: "la_tok".into(),
        token_env: "VESPER_TOKEN".into(),
        ..Workspace::default()
    };
    let turn = Turn {
        spec: spec(
            &[
                ("repo:read", Denied),
                ("repo:write", Denied),
                ("tests:run", Denied),
            ],
            &[("readonly", "true"), ("sandbox", "read-only")],
        ),
        prompt: "hi".into(),
        ..Turn::default()
    };
    let built = build_config(&ws, &turn).unwrap();
    let body: Value = serde_json::from_slice(&built.files[&built.config_rel]).unwrap();
    assert_eq!(
        body["settings"]["trustedWorkspaces"],
        json!(["/parent/.vesper-run/asides/run-2", "/parent"])
    );
    let deny = &body["settings"]["permissions"]["deny"];
    for rule in ["command(*)", "write_file(*)"] {
        assert!(
            deny.as_array().unwrap().contains(&Value::from(rule)),
            "{deny} lacks {rule}"
        );
    }
    // Without read dirs only the working dir is trusted, as before.
    let plain = build_config(
        &Workspace {
            read_dirs: Vec::new(),
            ..ws
        },
        &turn,
    )
    .unwrap();
    let body: Value = serde_json::from_slice(&plain.files[&plain.config_rel]).unwrap();
    assert_eq!(
        body["settings"]["trustedWorkspaces"],
        json!(["/parent/.vesper-run/asides/run-2"])
    );
}

#[test]
fn images_the_tool_saved() {
    let mut images = Vec::new();
    note_images(
        &mut images,
        "Saved /home/agent/.gemini/antigravity-cli/artifacts/c/fox.png and /etc/cron.d/x.sh, again /home/agent/.gemini/antigravity-cli/artifacts/c/fox.png\u{a0}/x/y.webp",
    );
    // Only image files count (the runner decides where they may come from);
    // `\s` is ASCII, so a no-break space stays part of the path.
    assert_eq!(
        images,
        [
            "/home/agent/.gemini/antigravity-cli/artifacts/c/fox.png",
            "/home/agent/.gemini/antigravity-cli/artifacts/c/fox.png\u{a0}/x/y.webp"
        ]
    );
    let mut many = Vec::new();
    let text: Vec<String> = (0..12).map(|i| format!("/a/{i}.png")).collect();
    note_images(&mut many, &text.join(" "));
    assert_eq!(many.len(), 8);
}

#[test]
fn control_interrupts_and_defers_steers() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use tokio::io::AsyncReadExt;
        let (client, mut server) = tokio::io::duplex(4096);
        let writer: crate::session::BoxedWriter = Box::new(client);
        let ctrl = AgyControl::new(Arc::new(crate::session::LineWriter::new(writer)));
        use crate::session::SessionControl;
        assert!(ctrl.external_steer_delivery());
        assert!(matches!(
            ctrl.steer("focus").await,
            Err(crate::core::HarnessError::SteerDeferred)
        ));
        // No session yet: nothing to cancel.
        ctrl.interrupt().await.unwrap();
        ctrl.set_session("s-1");
        ctrl.interrupt().await.unwrap();
        drop(ctrl);
        let mut got = String::new();
        server.read_to_string(&mut got).await.unwrap();
        let v: Value = serde_json::from_str(got.trim()).unwrap();
        assert_eq!(
            v,
            json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "s-1"}})
        );
    });
}
