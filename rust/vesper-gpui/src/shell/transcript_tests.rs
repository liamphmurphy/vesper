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
