use super::*;
use serde_json::json;

fn dock() -> Value {
    json!({"harnesses":[
        {"harness":"claude-code","label":"Claude","connected":false,"running":0,
            "usage_available":false,"usage_checking":false,"windows":[]},
        {"harness":"codex","label":"Codex","connected":true,"running":2,"plan":"pro",
            "usage_available":true,"usage_checking":false,"windows":[
                {"id":"codex_300","kind":"session","label":"Session","used_percent":82.4,
                    "resets_at":"2026-12-16T01:00:00Z"},
                {"id":"codex_10080","kind":"weekly","label":"Weekly","used_percent":19}
            ]},
        {"harness":"antigravity","label":"Antigravity","connected":true,"running":0,
            "usage_available":false,"usage_checking":true,"windows":[]}
    ]})
}

#[test]
fn dock_preserves_allowance_windows_and_connected_fallbacks() {
    let mut usage = Usage::default();
    let checking = usage.receive(Ok(dock()));
    let active = usage.active(None).unwrap();
    assert_eq!(active.harness, "codex");
    assert_eq!(compact_badge(active.clone()), "82%");
    let now = "2026-12-16T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
    let rows = usage_rows(active.clone(), now.as_second() as f64);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].tone, Tone::Warn);
    assert_eq!(rows[0].meta.as_ref().unwrap()[1], "Resets in 1h");
    assert_eq!(rows[1].fraction, Some(0.19));
    assert_eq!(usage.displayed().count(), 2);
    assert_eq!(
        usage.initial_expansion(Some("claude-code")).as_deref(),
        Some("codex")
    );
    assert_eq!(
        usage.initial_expansion(Some("antigravity")).as_deref(),
        Some("antigravity")
    );
    let badge = |id| compact_badge(usage.active(Some(id)).unwrap().clone());
    assert_eq!(badge("claude-code"), "Offline");
    assert_eq!(badge("antigravity"), "Checking…");
    let mut data = dock();
    for item in data["harnesses"].as_array_mut().unwrap() {
        item["connected"] = json!(false);
        item["usage_checking"] = json!(false);
        item["running"] = json!(0);
    }
    assert!(usage.receive(Ok(data)) > checking);
    assert_eq!(usage.displayed().count(), 3);
    assert_eq!(usage.active(None).unwrap().harness, "claude-code");
}

#[test]
fn invalid_dock_cannot_leave_an_old_percentage_on_screen() {
    let mut usage = Usage::default();
    usage.receive(Ok(dock()));
    usage.receive(Ok(json!({"harnesses":[{}]})));
    assert!(usage.failed && usage.active(None).is_none());
    usage.receive(Ok(json!({"harnesses":[]})));
    assert!(!usage.failed && usage.active(None).is_none());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn usage_opens_beside_needs_you_and_tracks_the_picker(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.client = Some(
                crate::live::review_fixture_with(cx, |path| {
                    assert_eq!(path, "/api/v1/persona-dock");
                    dock()
                })
                .0,
            );
            ws.refresh_usage(w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let trigger = ui.debug_bounds("usage-trigger").unwrap();
    assert!(trigger.right() <= ui.debug_bounds("hub-").unwrap().left());
    assert!(ui.debug_bounds("usage-character-codex").is_some());
    ui.simulate_click(trigger.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("details-character-codex").is_some());
    assert!(ui.debug_bounds("details-character-antigravity").is_some());
    assert!(ui.debug_bounds("details-character-claude-code").is_none());
    for (name, expected) in [
        ("harness-row-antigravity", Some("antigravity")),
        ("harness-row-antigravity", None),
        ("harness-row-codex", Some("codex")),
    ] {
        let point = ui.debug_bounds(name).unwrap().center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
        ui.read(|cx| {
            assert_eq!(
                view.as_ref().unwrap().read(cx).usage.expanded.as_deref(),
                expected
            )
        });
    }
    ui.simulate_click(trigger.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("details-character-codex").is_none());
    for name in ["picker-trigger", "option-Gemini 4 Neon", "option-High"] {
        let point = ui.debug_bounds(name).expect(name).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    }
    assert!(ui.debug_bounds("usage-character-antigravity").is_some());
    assert!(ui.debug_bounds("model-character-antigravity").is_some());
    let view = view.unwrap();
    cx.read(|cx| assert!(!view.read(cx).usage.open));
    handle
        .update(cx, |_, w, cx| {
            view.update(cx, |ws, cx| {
                // Auto has no model ID on a fresh draft. Use the persona default.
                ws.pages[0].options = Default::default();
                ws.pages[0].current_model = None;
                ws.update_personas(
                    &json!([{"id":"judy","name":"Judy","default_harness":"claude-code"}]),
                    w,
                    cx,
                );
                cx.notify();
            });
        })
        .unwrap();
    ui.run_until_parked();
    assert!(ui.debug_bounds("usage-character-claude-code").is_some());
    assert!(ui.debug_bounds("model-character-claude-code").is_some());
}
