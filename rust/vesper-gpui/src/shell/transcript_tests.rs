use super::*;
use serde_json::json;

#[test]
fn turn_details_formats_recorded_and_missing_fields() {
    let meta = json!({
        "harness": "claude-code",
        "model": "claude-opus-4-7",
        "effort": "high",
        "execution_backend": "microvm",
        "context_tokens": 71014,
        "input_tokens": 1200,
        "output_tokens": 340,
        "cached_input_tokens": 500,
        "cost_usd": 0.0125,
    });
    assert_eq!(
        row::turn_summary(&meta),
        "Execution microvm · Context 71014 tokens"
    );
    assert_eq!(
        row::turn_details(&meta),
        "claude-code · claude-opus-4-7 · high · Input 1200 tokens · Output 340 tokens · Cached 500 tokens · $0.0125"
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn turn_details_lives_in_message_header_and_toggles_on_click(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(760.), px(1200.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.pages[0].meta[1]["execution_backend"] = json!("microvm");
            ws.pages[0].meta[1]["context_tokens"] = json!(71014);
            ws.pages[0].meta[1]["harness"] = json!("claude-code");
            ws.pages[0].meta[1]["model"] = json!("claude-opus-4-7");
            ws.hub.appearance.still = true;
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();

    // Hidden by default and absent on user messages.
    assert!(visual.debug_bounds("turn-details-btn-0").is_none());
    assert!(visual.debug_bounds("turn-details-panel-1").is_none());

    let body = visual.debug_bounds("body-1").expect("missing body-1");
    let button = visual
        .debug_bounds("turn-details-btn-1")
        .expect("missing turn-details-btn-1");
    assert!(
        button.bottom() <= body.top(),
        "turn details button should sit in the byline above the message body"
    );

    // Clicking the byline button reveals the turn details panel below it.
    visual.simulate_click(button.center(), Default::default());
    visual.run_until_parked();
    let panel = visual
        .debug_bounds("turn-details-panel-1")
        .expect("missing turn-details-panel-1 after click");
    assert!(panel.top() >= button.bottom());

    // Clicking again hides the turn details panel.
    let button = visual
        .debug_bounds("turn-details-btn-1")
        .expect("missing turn-details-btn-1");
    visual.simulate_click(button.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("turn-details-panel-1").is_none());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn copy_and_bookmark_recovery_are_local_to_the_reply(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(1080.)), |w, cx| {
        let mut first = true;
        let client = crate::live::documents_fixture_result(
            cx,
            move |_, path, body| {
                if path.ends_with("reply/bookmark") {
                    assert_eq!(body, json!({"bookmarked":true}));
                    if std::mem::take(&mut first) {
                        return Err("offline");
                    }
                    return Ok(json!({"message_id":"reply","bookmarked":true}));
                }
                Ok(json!({}))
            },
            |_| vec![],
        );
        let v = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            ws.hub.appearance.contrast = true;
            ws.hub.appearance.reading_scale = 1.75;
            ws
        });
        view = Some(v.clone());
        gpui_component::Root::new(v, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for key in ["reply-copy-1", "reply-bookmark-1", "bookmark-retry-1"] {
        let b = ui
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("missing {key}"));
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    }
    ui.update(|_, cx| {
        let d = &view.read(cx).pages[0];
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            d.page.messages[1].body
        );
        assert_eq!(d.meta[1]["bookmarked"], true);
        assert!(d.meta[0]["bookmarked"].is_null());
    });
    assert!(ui.debug_bounds("bookmark-retry-1").is_none());
}

#[test]
fn runner_chip_and_wait_notice_respect_visibility_gate() {
    // Hidden on single-node / Mac two-class profiles.
    let single = json!({
        "backend": "microvm",
        "show_runner_chip": false,
        "alternatives": [],
        "waiting_for_runner": false,
        "waiting_for_host": false,
        "stranded": false,
    });
    assert_eq!(actions::runner_chip_info(&single), None);
    assert_eq!(actions::runner_wait_notice(&single), None);

    // Chip visible when show_runner_chip is true.
    let multi = json!({
        "backend": "microvm",
        "show_runner_chip": true,
        "assigned_node": { "id": "mac-m5", "name": "Mac M5", "sandbox_kind": "vm", "online": true },
        "alternatives": [{ "id": "gke-0", "name": "GKE 0", "online": true }],
    });
    let (label, tip) = actions::runner_chip_info(&multi).expect("chip visible");
    assert_eq!(label, "Mac M5");
    assert!(tip.contains("vm") && tip.contains("1 other runner online"));

    // Stranded chat shows Run on Y instead.
    let stranded = json!({
        "backend": "microvm",
        "current_backend": "microvm",
        "show_runner_chip": true,
        "stranded": true,
        "waiting_node_name": "Mac M5",
        "alternatives": [{ "id": "gke-0", "name": "GKE 0", "online": true }],
    });
    assert_eq!(
        actions::runner_wait_notice(&stranded),
        Some(actions::RunnerWaitNotice::Stranded {
            waiting_name: "Mac M5".into(),
            alt_id: "gke-0".into(),
            alt_name: "GKE 0".into(),
            is_host_class: false,
        })
    );

    // Single-runner offline shows passive Waiting for a runner line.
    let passive = json!({
        "backend": "microvm",
        "show_runner_chip": false,
        "stranded": false,
        "waiting_for_runner": true,
        "unplaced_reason": "all_offline",
        "alternatives": [],
    });
    assert_eq!(
        actions::runner_wait_notice(&passive),
        Some(actions::RunnerWaitNotice::Passive {
            text: "Waiting for a runner · offline".into(),
        })
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn runner_chip_and_waiting_banner_render_only_when_gated_on(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(1080.), px(900.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.pages[0].execution = json!({
                "backend": "microvm",
                "show_runner_chip": false,
                "waiting_for_runner": false,
                "stranded": false,
                "alternatives": [],
            });
            ws.hub.appearance.still = true;
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(ui.debug_bounds("runner-chip").is_none());
    assert!(ui.debug_bounds("runner-wait-banner").is_none());

    // Stranded multi-runner state shows chip and banner.
    let handle2 = cx.open_window(size(px(1080.), px(900.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.pages[0].execution = json!({
                "backend": "microvm",
                "current_backend": "microvm",
                "show_runner_chip": true,
                "stranded": true,
                "waiting_node_name": "Mac M5",
                "assigned_node": { "id": "mac-m5", "name": "Mac M5", "sandbox_kind": "vm", "online": false },
                "alternatives": [{ "id": "gke-0", "name": "GKE 0", "online": true }],
            });
            ws.hub.appearance.still = true;
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui2 = VisualTestContext::from_window(handle2.into(), cx);
    ui2.run_until_parked();
    assert!(ui2.debug_bounds("runner-chip").is_some());
    assert!(ui2.debug_bounds("runner-wait-banner").is_some());
    assert!(ui2.debug_bounds("run-on-alternative").is_some());

    // Passive waiting line renders with no action button.
    let handle3 = cx.open_window(size(px(1080.), px(900.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.pages[0].execution = json!({
                "backend": "microvm",
                "show_runner_chip": false,
                "stranded": false,
                "waiting_for_runner": true,
                "unplaced_reason": "all_offline",
                "alternatives": [],
            });
            ws.hub.appearance.still = true;
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui3 = VisualTestContext::from_window(handle3.into(), cx);
    ui3.run_until_parked();
    assert!(ui3.debug_bounds("runner-chip").is_none());
    assert!(ui3.debug_bounds("runner-wait-banner").is_some());
    assert!(ui3.debug_bounds("run-on-alternative").is_none());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn personal_reply_reveals_completed_work_on_demand_and_keeps_failures_visible(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(1060.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.area = sidebar::Area::Chats;
            ws.hub.appearance.still = true;
            let doc = &mut ws.pages[0];
            doc.space_id = None;
            doc.pushes.clear();
            doc.meta[1]["run_id"] = json!("test");
            doc.meta[1]["turn_seq"] = json!(1);
            doc.meta[1]["execution_backend"] = json!("microvm");
            doc.meta[1]["context_tokens"] = json!(38_000);
            doc.activity.sample_log(false);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let body = ui.debug_bounds("body-1").unwrap();
    let composer = ui.debug_bounds("composer").unwrap();
    assert_eq!(composer.size.width, px(680.));
    assert_eq!(body.left(), composer.left());
    // The persona's notes stay; finished steps wait behind the details.
    assert!(ui.debug_bounds("note-1-0").is_some());
    assert!(ui.debug_bounds("burst-1-0").is_none());
    assert!(ui.debug_bounds("turn-details-panel-1").is_none());
    for open in [true, false] {
        let trigger = ui.debug_bounds("turn-details-btn-1").unwrap();
        ui.simulate_click(trigger.center(), Default::default());
        ui.run_until_parked();
        assert_eq!(ui.debug_bounds("turn-details-panel-1").is_some(), open);
        assert_eq!(ui.debug_bounds("burst-1-0").is_some(), open);
    }
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            d.activity = Default::default();
            d.activity.sample_turn();
            d.scroll.invalidate();
            cx.notify();
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("step-2").is_some());
    assert!(ui.debug_bounds("step-error-2").is_some());
    assert!(ui.debug_bounds("turn-details-panel-1").is_none());
}
