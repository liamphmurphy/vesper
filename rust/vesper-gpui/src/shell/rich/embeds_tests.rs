use super::*;

#[test]
fn pins_and_times_follow_the_shown_version() {
    use serde_json::json;
    let png = |w: u32, h: u32| {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        b.extend(w.to_be_bytes());
        b.extend(h.to_be_bytes());
        b
    };
    assert_eq!(png_aspect(&png(1520, 760)), Some(2.));
    assert_eq!(png_aspect(&png(0, 760)), None);
    assert_eq!(png_aspect(b"<svg/>"), None);

    let now: jiff::Timestamp = "2026-12-17T20:00:00Z".parse().unwrap();
    assert_eq!(
        when("2026-12-17T19:59:30Z", now).as_deref(),
        Some("just now")
    );
    assert_eq!(
        when("2026-12-17T19:48:00Z", now).as_deref(),
        Some("12m ago")
    );
    assert_eq!(when("not a time", now), None);

    let data = json!({"versions":[
        {"id":"two","seq":2,"label":"v2","note":"Spaces get color dots","review":{
            "state":"approved","reviewed_by":{"name":"Liam"},"reviewed_at":"2026-12-17T19:59:30Z",
            "pins":[{"x":0.25,"y":0.5,"text":"Bigger"},{"x":3.0,"y":0.5,"text":"Off the drawing"}]}},
        {"id":"one","seq":1,"label":"v1","note":"First pass","review":{"state":"changes_requested","pins":[]}}
    ]});
    let two = shown(&data, "two", "Liam", now).unwrap();
    assert_eq!(two.reviewer.as_deref(), Some("you"));
    assert_eq!(two.pins, 1, "pins off the drawing are dropped");
    assert!(!two.is_first);
    assert_eq!(
        em_mockup_card_text(two).status.label,
        "Approved by you · just now"
    );
    let one = shown(&data, "one", "Liam", now).unwrap();
    assert!(one.is_first);
    assert_eq!(em_mockup_card_text(one).change, None);
    assert_eq!(
        shown(&data, "two", "Someone else", now)
            .unwrap()
            .reviewer
            .as_deref(),
        Some("Liam")
    );
    assert!(shown(&data, "three", "Liam", now).is_none());
}

#[cfg(all(test, feature = "snapshots"))]
fn decided_card(
    cx: &mut TestAppContext,
    width: f32,
) -> (VisualTestContext, async_channel::Receiver<(String, Value)>) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let id = "12345678-1234-4012-8111-123456789012";
    let one = "11111111-1234-4012-8111-123456789012";
    let two = "22222222-1234-4012-8111-123456789012";
    let mut requests = None;
    // Tall enough that the enlarged card clears the composer.
    let handle = cx.open_window(size(px(width), px(1500.)), |w, cx| {
        let (client, rx) = crate::live::review_fixture(
            cx,
            json!({
                "type":"mockup","id":id,"title":"Release review","current_version":{"id":two},
                "versions":[
                    {"id":one,"seq":1,"label":"v1","note":"","review":{"state":"changes_requested","pins":[]}},
                    {"id":two,"seq":2,"label":"v2","note":"Bigger buttons","review":{
                        "state":"approved","reviewed_by":{"name":"Liam"},
                        "pins":[{"x":0.25,"y":0.5,"text":"Nice"},{"x":0.75,"y":0.25,"text":"Tighter"}]}}
                ]
            }),
        );
        requests = Some(rx);
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            let card = json!({"artifact_id":id,"version_id":two});
            ws.pages[0].page.messages[1].body = format!("Review this\n\n~~~mockup\n{card}\n~~~");
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    (visual, requests.unwrap())
}

#[cfg(all(test, feature = "snapshots"))]
fn bounds(visual: &mut VisualTestContext, id: &'static str) -> Bounds<Pixels> {
    visual
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

/// The fixture's drawing is square, so the frame must be too, with each pin
/// where the reviewer dropped it.
#[cfg(all(test, feature = "snapshots"))]
fn assert_pins_on_drawing(visual: &mut VisualTestContext) -> Bounds<Pixels> {
    let frame = bounds(visual, "mockup-preview");
    let (w, h) = (f32::from(frame.size.width), f32::from(frame.size.height));
    assert!((w - h).abs() < 1.5, "{w}x{h} is not square");
    for (pin, (x, y)) in [
        ("mockup-pin-1", (0.25, 0.5)),
        ("mockup-pin-2", (0.75, 0.25)),
    ] {
        let center = bounds(visual, pin).center();
        let fx = f32::from(center.x - frame.origin.x) / w;
        let fy = f32::from(center.y - frame.origin.y) / h;
        assert!(
            (fx - x).abs() < 0.01 && (fy - y).abs() < 0.01,
            "{pin} at {fx},{fy}"
        );
    }
    frame
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn decided_card_keeps_pins_on_the_drawing_and_browses_versions(cx: &mut TestAppContext) {
    let (mut visual, requests) = decided_card(cx, 1120.);
    // Approved: only the quiet opposite call stays.
    assert!(visual.debug_bounds("mockup-approve").is_none());
    bounds(&mut visual, "mockup-changes");

    let fit = assert_pins_on_drawing(&mut visual);
    visual.simulate_click(fit.center(), Default::default());
    visual.run_until_parked();
    let large = assert_pins_on_drawing(&mut visual);
    assert!(large.size.height > fit.size.height);

    // Browsing v1 is read-only: no review buttons, and no pins from v2.
    let v1 = bounds(&mut visual, "mockup-version-0");
    visual.simulate_click(v1.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("mockup-changes").is_none());
    assert!(visual.debug_bounds("mockup-pin-1").is_none());
    let back = bounds(&mut visual, "mockup-back");
    visual.simulate_click(back.center(), Default::default());
    visual.run_until_parked();
    bounds(&mut visual, "mockup-pin-1");
    assert!(requests.is_empty(), "browsing must not post a review");
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn narrow_column_clamps_the_preview_without_moving_pins(cx: &mut TestAppContext) {
    let (mut visual, _) = decided_card(cx, 640.);
    let frame = assert_pins_on_drawing(&mut visual);
    assert!(
        frame.size.width < px(FIT_HEIGHT),
        "the column should clamp the frame"
    );
}
