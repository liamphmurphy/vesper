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
}
