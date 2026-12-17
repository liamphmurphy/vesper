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
fn turn_details_lives_in_action_bar_and_toggles_on_click(cx: &mut TestAppContext) {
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
        button.top() >= body.bottom(),
        "turn details button should sit below the message body in the action bar"
    );

    // Clicking the action-bar button reveals the turn details panel below it.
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
