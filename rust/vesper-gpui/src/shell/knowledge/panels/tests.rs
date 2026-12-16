use super::*;

#[gpui::test]
fn panel_tab_buttons_toggle_knowledge_inspector(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(780.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, |_| json!({}));
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(client);
            ws.nav.visit(NOTE);
            ws.knowledge.id = Some("page-1".into());
            ws.knowledge.page = json!({
                "id": "page-1",
                "title": "Notes",
                "path": "Notes",
                "version_id": "v1",
                "body_md": "# Notes"
            });
            ws.knowledge.panel = true;
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // Switching from Links to Properties keeps the Knowledge panel open on Properties.
    let props_btn = ui
        .debug_bounds("knowledge-panel-Properties")
        .expect("Properties panel button");
    ui.simulate_click(props_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.knowledge.panel);
        assert!(s.knowledge.panels.tab == Tab::Properties);
    });

    // Clicking the active Properties button toggles the Knowledge panel closed.
    let props_btn = ui
        .debug_bounds("knowledge-panel-Properties")
        .expect("Properties panel button while active");
    ui.simulate_click(props_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).knowledge.panel));
    assert!(ui.debug_bounds("knowledge-panel-Properties").is_none());

    // Reopening restores the last tab, and clicking another tab then clicking it again closes it.
    ui.update(|w, cx| view.update(cx, |s, cx| s.toggle_note_panel(w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.knowledge.panel);
        assert!(s.knowledge.panels.tab == Tab::Properties);
    });
    let reviews_btn = ui
        .debug_bounds("knowledge-panel-Reviews")
        .expect("Reviews panel button");
    ui.simulate_click(reviews_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.knowledge.panel);
        assert!(s.knowledge.panels.tab == Tab::Reviews);
    });
    let reviews_btn = ui
        .debug_bounds("knowledge-panel-Reviews")
        .expect("Reviews panel button while active");
    ui.simulate_click(reviews_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).knowledge.panel));
}
