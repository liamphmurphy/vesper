use super::*;
use serde_json::json;

#[test]
fn pending_turn_without_process_start_is_marked_queued_until_claimed() {
    let mut run = Run::default();

    // Pending turn waiting for an open runner slot (process_started_at absent/null).
    run.ingest(&json!({
        "run": {"state": "queued"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "status": "pending",
            "process_started_at": null
        }],
        "events": []
    }));
    assert_eq!(run.active, Some(1));
    assert!(run.queued);

    // Once claimed by a node, process_started_at is set and status transitions to running.
    run.ingest(&json!({
        "run": {"state": "running"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "status": "running",
            "process_started_at": "2026-12-17T04:06:25Z"
        }],
        "events": []
    }));
    assert_eq!(run.active, Some(1));
    assert!(!run.queued);

    // Settled turn clears both active and queued.
    run.ingest(&json!({
        "run": {"state": "waiting"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-17T04:06:01Z",
            "ended_at": "2026-12-17T04:07:00Z",
            "status": "done",
            "process_started_at": "2026-12-17T04:06:25Z"
        }],
        "events": []
    }));
    assert_eq!(run.active, None);
    assert!(!run.queued);
}

#[test]
fn pending_turn_within_grace_window_stays_thinking_until_elapsed() {
    let mut run = Run::default();
    let started: jiff::Timestamp = "2026-12-17T04:06:01Z".parse().unwrap();
    run.ingest(&json!({
        "run": {"state": "queued", "started_at": started.to_string()},
        "turns": [{
            "seq": 1,
            "started_at": started.to_string(),
            "status": "pending",
            "process_started_at": null
        }],
        "events": []
    }));
    // Raw queued flag remains true so live polling stays attached.
    assert!(run.queued);
    // Within the grace window, the activity strip stays "Thinking" instead of flashing "Queued".
    let just_after = started + jiff::SignedDuration::from_millis(250);
    let before_boundary = started + jiff::SignedDuration::from_millis(steps::QUEUED_GRACE_MS - 1);
    let at_boundary = started + jiff::SignedDuration::from_millis(steps::QUEUED_GRACE_MS);
    assert!(!run.show_queued(started));
    assert!(!run.show_queued(just_after));
    assert!(!run.show_queued(before_boundary));
    assert!(run.show_queued(at_boundary));

    // Once claimed by a node, both raw and displayed queued states clear.
    run.ingest(&json!({
        "run": {"state": "running", "started_at": started.to_string()},
        "turns": [{
            "seq": 1,
            "started_at": started.to_string(),
            "status": "running",
            "process_started_at": "2026-12-17T04:06:05Z"
        }],
        "events": []
    }));
    assert!(!run.queued);
    assert!(!run.show_queued(at_boundary));
}

#[test]
fn queued_run_without_turns_yet_stays_queued() {
    let mut run = Run::default();
    run.ingest(&json!({"run": {"state": "queued"}, "turns": [], "events": []}));
    assert_eq!(run.active, None);
    assert!(run.queued);
    assert!(run.show_queued(jiff::Timestamp::now()));

    let started: jiff::Timestamp = "2026-12-17T04:06:01Z".parse().unwrap();
    run.ingest(&json!({
        "run": {"state": "queued", "started_at": started.to_string()},
        "turns": [],
        "events": []
    }));
    assert!(run.queued);
    assert!(!run.show_queued(started + jiff::SignedDuration::from_millis(500)));
    assert!(run.show_queued(started + jiff::SignedDuration::from_millis(steps::QUEUED_GRACE_MS)));
}

#[test]
fn waiting_status_distinguishes_queued_backend_from_thinking() {
    assert_eq!(
        waiting_status(false, Some("host"), true),
        ("thinking", "Thinking", None)
    );
    assert_eq!(
        waiting_status(false, Some("host"), false),
        ("thinking", "Thinking", None)
    );
    assert_eq!(
        waiting_status(true, Some("host"), true),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open slot on This Mac")
        )
    );
    // Remote clients must never attribute a queued host turn to "This Mac".
    assert_eq!(
        waiting_status(true, Some("host"), false),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open runner slot")
        )
    );
    assert_eq!(
        waiting_status(true, Some("contained"), true),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open contained host slot")
        )
    );
    assert_eq!(
        waiting_status(true, Some("contained"), false),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open contained host slot")
        )
    );
    assert_eq!(
        waiting_status(true, Some("microvm"), true),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open microVM slot")
        )
    );
    assert_eq!(
        waiting_status(true, Some("microvm"), false),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open microVM slot")
        )
    );
    assert_eq!(
        waiting_status(true, None, true),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open runner slot")
        )
    );
    assert_eq!(
        waiting_status(true, None, false),
        (
            "thinking",
            "Queued",
            Some("Waiting for an open runner slot")
        )
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn activity_strip_hides_slot_wait_detail_during_dispatch_grace_window(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle = cx.open_window(size(px(900.), px(720.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.desktop.embedded = false;
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("chat".into());
            d.extra["execution_backend"] = json!("host");
            let mut session = session::Session::fixture();
            session.busy = true;
            d.session = Some(session);
            let mut run = Run::default();
            let fresh = jiff::Timestamp::now();
            run.ingest(&json!({
                "run": {"state": "queued", "started_at": fresh.to_string()},
                "turns": [{
                    "seq": 1,
                    "started_at": fresh.to_string(),
                    "status": "pending",
                    "process_started_at": null
                }],
                "events": []
            }));
            d.activity.live = Some("run-1".into());
            d.activity.runs.insert("run-1".into(), run);
            ws
        });
        workspace = Some(view.clone());
        gpui_component::Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    // Newly pending turn stays in "Thinking" (no slot-wait detail subtitle).
    assert!(ui.debug_bounds("activity-strip-detail").is_none());
    let portrait = ui
        .debug_bounds("orbit-portrait")
        .expect("thinking portrait");

    // Once the pending turn ages past the grace window, the slot-wait detail renders.
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let aged = jiff::Timestamp::now()
                - jiff::SignedDuration::from_millis(steps::QUEUED_GRACE_MS + 1_000);
            ws.pages[0]
                .activity
                .runs
                .get_mut("run-1")
                .unwrap()
                .ingest(&json!({
                    "run": {"state": "queued", "started_at": aged.to_string()},
                    "turns": [{
                        "seq": 1,
                        "started_at": aged.to_string(),
                        "status": "pending",
                        "process_started_at": null
                    }],
                    "events": []
                }));
            cx.notify();
        });
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("activity-strip-detail").is_some());
    assert_eq!(ui.debug_bounds("orbit-portrait"), Some(portrait));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn mid_turn_refresh_keeps_persona_character_portraits(cx: &mut TestAppContext) {
    const SVG: &str = "<svg viewBox='0 0 64 64'><circle cx='32' cy='32' r='20'/></svg>";
    // Chat and message payloads only flag has_character; the SVG comes from /personas.
    let summary = json!({"id": "p1", "name": "Judy", "color": "#8888ff", "has_character": true});
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle = cx.open_window(size(px(900.), px(720.)), |w, cx| {
        let server = summary.clone();
        let (client, _) = crate::live::review_fixture_with(cx, move |path| match path {
            "/api/v1/personas" => json!({"personas": [{"id": "p1", "character_svg": SVG}]}),
            "/api/v1/chats/chat" => json!({"id": "chat", "persona": server.clone()}),
            _ => json!({}),
        });
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.client = Some(client);
            let d = &mut ws.pages[0];
            d.existing = Some("chat".into());
            let mut session = session::Session::fixture();
            session.busy = true;
            d.session = Some(session);
            // The turn is already running, so sync_activity takes its busy early return.
            d.activity.busy = true;
            ws
        });
        workspace = Some(view.clone());
        gpui_component::Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    // What a mid-turn Settled (permission allowed, interruption queued) does:
    // replace message rows and the chat object with fresh server copies.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            assert!(
                d.meta.iter().any(|m| m["role"] == "assistant"),
                "fixture needs assistant rows"
            );
            for m in d.meta.iter_mut().filter(|m| m["role"] == "assistant") {
                m["persona"] = summary.clone();
            }
            ws.sync_activity(0, w, cx);
            ws.refresh_context(0, w, cx);
        });
    });
    ui.run_until_parked();
    ui.update(|_, cx| {
        let d = &view.read(cx).pages[0];
        assert_eq!(d.extra["persona"]["character_svg"], SVG);
        for m in d.meta.iter().filter(|m| m["role"] == "assistant") {
            assert_eq!(m["persona"]["character_svg"], SVG);
        }
    });
}

#[test]
fn sticky_quiet_follows_three_turn_tiers() {
    use vesper_client_store::turn_activity::TaTurnTier;
    let tier = |act: &Activity| {
        let (_, seq, run) = act.active().expect("a live turn");
        orbit::classify_run_turn_tier(run, seq)
    };

    let run_with_tools = |tools: &[&str]| {
        let mut run = Run::default();
        let mut events = Vec::new();
        for (idx, tool) in tools.iter().enumerate() {
            let seq = (idx + 1) as u64;
            events.push(json!({
                "seq": seq,
                "turn_seq": 1,
                "type": "tool_call",
                "at": "2026-12-19T08:00:00Z",
                "payload": {
                    "id": format!("call-{seq}"),
                    "tool": tool,
                    "input": {}
                }
            }));
        }
        run.ingest(&json!({
            "run": {"state": "running"},
            "turns": [{
                "seq": 1,
                "started_at": "2026-12-19T08:00:00Z",
                "status": "running",
                "process_started_at": "2026-12-19T08:00:01Z"
            }],
            "events": events
        }));
        run
    };

    // Tier 0: Pure Chat with housekeeping only (set_chat_title + read_memory).
    let mut act = Activity {
        live: Some("run-t0".into()),
        ..Default::default()
    };
    act.runs.insert(
        "run-t0".into(),
        run_with_tools(&["set_chat_title", "read_memory"]),
    );
    assert_eq!(tier(&act), TaTurnTier::PureChat);
    assert!(!act.thread_has_real_work());

    // Tier 1: Grounded Chat with 2 quick read-only Knowledge lookups.
    act.live = Some("run-t1".into());
    act.runs.insert(
        "run-t1".into(),
        run_with_tools(&["set_chat_title", "search_knowledge", "read_page"]),
    );
    assert_eq!(tier(&act), TaTurnTier::GroundedChat);
    assert!(!act.thread_has_real_work());

    // Tier 2: Real Work latches Sticky Quiet for the thread.
    act.live = Some("run-t2".into());
    act.runs
        .insert("run-t2".into(), run_with_tools(&["read_file", "Bash"]));
    assert_eq!(tier(&act), TaTurnTier::RealWork);
    assert!(act.thread_has_real_work());

    // A Tier 0 follow-up after real work keeps Sticky Quiet latched.
    act.live = Some("run-t3".into());
    act.runs.insert("run-t3".into(), run_with_tools(&[]));
    assert_eq!(tier(&act), TaTurnTier::PureChat);
    assert!(act.thread_has_real_work());
}

#[test]
fn auto_approval_lifecycle_updates_checking_state_and_attaches_step_audit() {
    let mut run = Run::default();
    run.ingest(&json!({
        "run": {"state": "running"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-27T08:00:00Z",
            "status": "running",
            "process_started_at": "2026-12-27T08:00:01Z"
        }],
        "events": [
            {
                "seq": 1,
                "turn_seq": 1,
                "type": "lifecycle",
                "at": "2026-12-27T08:00:02Z",
                "payload": {"state": "checking_tool", "tool": "Bash"}
            }
        ]
    }));
    assert_eq!(run.checking_tool, Some((1, "Bash".to_string())));

    // Case 1: `tool_auto_approved` arrives before `tool_call` (pre-tool hook path).
    run.ingest(&json!({
        "run": {"state": "running"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-27T08:00:00Z",
            "status": "running",
            "process_started_at": "2026-12-27T08:00:01Z"
        }],
        "events": [
            {
                "seq": 2,
                "turn_seq": 1,
                "type": "lifecycle",
                "at": "2026-12-27T08:00:03Z",
                "payload": {
                    "state": "tool_auto_approved",
                    "tool": "Bash",
                    "stage": "classifier",
                    "reason": "Runs cargo test inside the repo.",
                    "model": "claude-haiku-4-5"
                }
            },
            {
                "seq": 3,
                "turn_seq": 1,
                "type": "tool_call",
                "at": "2026-12-27T08:00:04Z",
                "payload": {"id": "call-1", "tool": "Bash", "input": {"command": "cargo test"}}
            }
        ]
    }));
    assert_eq!(run.checking_tool, None);
    let step1 = &run.turns[&1][0];
    assert_eq!(
        step1.auto_approval,
        Some(steps::AutoApproval {
            stage: "classifier".into(),
            reason: "Runs cargo test inside the repo.".into(),
            model: Some("claude-haiku-4-5".into()),
        })
    );

    // Case 2: `tool_auto_approved` arrives after `tool_call` (in-flight approval path).
    run.ingest(&json!({
        "run": {"state": "running"},
        "turns": [{
            "seq": 1,
            "started_at": "2026-12-27T08:00:00Z",
            "status": "running",
            "process_started_at": "2026-12-27T08:00:01Z"
        }],
        "events": [
            {
                "seq": 4,
                "turn_seq": 1,
                "type": "tool_call",
                "at": "2026-12-27T08:00:05Z",
                "payload": {"id": "call-2", "tool": "Edit", "input": {"file_path": "src/lib.rs"}}
            },
            {
                "seq": 5,
                "turn_seq": 1,
                "type": "lifecycle",
                "at": "2026-12-27T08:00:06Z",
                "payload": {
                    "state": "tool_auto_approved",
                    "tool": "Edit",
                    "stage": "deterministic",
                    "reason": "In-project edit inside project_dir."
                }
            }
        ]
    }));
    let step2 = &run.turns[&1][1];
    assert_eq!(
        step2.auto_approval,
        Some(steps::AutoApproval {
            stage: "deterministic".into(),
            reason: "In-project edit inside project_dir.".into(),
            model: None,
        })
    );
}
