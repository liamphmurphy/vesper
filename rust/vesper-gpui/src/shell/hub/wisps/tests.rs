use super::*;

#[test]
fn wisp_actions_are_shared_across_the_harness_registry() {
    let catalog: Value = serde_json::from_str(include_str!(
        "../../../../../../protocol/chat-harnesses.json"
    ))
    .unwrap();
    let harnesses = catalog.as_array().unwrap();
    assert_eq!(harnesses.len(), 3);
    for harness in harnesses {
        let mut goal = json!({
            "id": "errand",
            "worker_harness": harness["harness"],
            "lifetime": "standing",
            "status": "waiting_wake"
        });
        assert_eq!(
            WispAction::Sleep.request(&goal, false, ""),
            Some(("/api/v1/goals/errand/sleep".into(), None))
        );
        goal["status"] = json!("paused_user");
        assert!(WispAction::Wake.request(&goal, false, "").is_none());
        assert_eq!(
            WispAction::Wake.request(&goal, true, ""),
            Some((
                "/api/v1/goals/errand/wake".into(),
                Some(json!({"run_now": false}))
            ))
        );
        assert!(
            WispAction::Steer
                .request(&goal, false, "next check")
                .is_none()
        );
        assert!(WispAction::Steer.request(&goal, true, "  ").is_none());
        assert_eq!(
            WispAction::Steer.request(&goal, true, " next check "),
            Some((
                "/api/v1/goals/errand/steer".into(),
                Some(json!({"note": "next check"}))
            ))
        );
        goal["status"] = json!("paused_needs_you");
        assert!(WispAction::Wake.request(&goal, true, "").is_none());
        goal["lifetime"] = json!("bounded");
        goal["status"] = json!("paused_user");
        assert!(WispAction::Wake.request(&goal, true, "").is_none());
        goal["status"] = json!("done");
        assert!(
            WispAction::Steer
                .request(&goal, true, "next check")
                .is_none()
        );
    }
}

#[test]
fn schedule_prefers_the_list_and_falls_back_to_enabled_sources() {
    let early = "2026-12-21T08:00:00Z";
    let late = "2026-12-22T08:00:00Z";
    let mut wisp = json!({"status": "waiting_wake", "next_wake_at": late});
    let detail = json!({"wake_sources": [
        {"enabled": false, "next_wake_at": "2025-12-20T08:00:00Z"},
        {"enabled": true, "next_wake_at": late},
        {"enabled": true, "next_wake_at": early}
    ]});
    assert_eq!(next_wake(&wisp, &detail), local_time(late));
    wisp["next_wake_at"] = Value::Null;
    assert_eq!(next_wake(&wisp, &detail), local_time(early));
    wisp["status"] = json!("paused_user");
    assert_eq!(next_wake(&wisp, &detail), None);
    assert!(is_thread(
        &json!({"chat_id":"errand","surface":"persona_task","lifetime":"bounded"})
    ));
    assert!(is_thread(
        &json!({"chat_id":"errand","surface":"wisp","lifetime":"bounded"})
    ));
    assert!(!is_thread(
        &json!({"chat_id":"normal","surface":"chat","lifetime":"standing"})
    ));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn tray_opens_wisp_feed_and_steer_recovers_after_an_uncertain_response(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;

    cx.update(gpui_component::init);
    let attempts = Rc::new(Cell::new(0));
    let requests = attempts.clone();
    let mut workspace = None;
    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            ws.update_personas(
                &json!({"personas":[
                    {"id":"persona-1","name":"Judy","is_default":true,"in_chat_list":true,"stream_enabled":true},
                    {"id":"persona-fail","name":"Offline","in_chat_list":true,"stream_enabled":true},
                    {"id":"persona-opted-out","name":"Sloane","in_chat_list":true,"stream_enabled":false},
                    {"id":"persona-hidden","name":"Hidden","in_chat_list":false,"stream_enabled":true}
                ]}),
                w,
                cx,
            );
            let mut wisp = json!({
                "id": "watch", "chat_id": "watch-thread",
                "worker_persona_id": "persona-1",
                "surface": "persona_task", "lifetime": "standing",
                "title": "Build watch", "status": "waiting_wake",
                "original_prompt": "Watch the builds.",
                "last_summary": "Build passed.", "last_verdict": "quiet"
            });
            ws.client = Some(crate::live::documents_fixture(
                cx,
                move |method, path, body| match (method, path) {
                    (Method::GET, "/api/v1/persona-tasks/settings") => json!({"enabled": true}),
                    (Method::GET, "/api/v1/persona-tasks?include_finished=true") => {
                        json!({"tasks": [wisp]})
                    }
                    (Method::GET, "/api/v1/chats/watch-thread/goal") => json!({"goal": wisp}),
                    (Method::POST, "/api/v1/personas/persona-1/stream") => {
                        json!({"id": "stream-chat-1", "title": "Judy", "is_stream": true})
                    }
                    (Method::POST, "/api/v1/personas/persona-fail/stream") => Value::Null,
                    (Method::POST, "/api/v1/goals/watch/sleep") => {
                        wisp["status"] = json!("paused_user");
                        wisp.clone()
                    }
                    (Method::POST, "/api/v1/goals/watch/wake") => {
                        assert_eq!(body, json!({"run_now":false}));
                        wisp["status"] = json!("waiting_wake");
                        wisp.clone()
                    }
                    (Method::POST, "/api/v1/goals/watch/steer") => {
                        assert_eq!(body, json!({"note":"Check the release branch"}));
                        requests.set(requests.get() + 1);
                        if requests.get() == 1 {
                            Value::Null
                        } else {
                            wisp.clone()
                        }
                    }
                    _ => json!({"items":[]}),
                },
                |_| Vec::new(),
            ));
            ws
        });
        workspace = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let click = |ui: &mut VisualTestContext, selector: &'static str| {
        let point = ui.debug_bounds(selector).expect(selector).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    };
    click(&mut ui, "hub-");
    click(&mut ui, "hub-Tasks");
    click(&mut ui, "wisp-row-watch");
    ui.read(|cx| {
        assert_eq!(ws.read(cx).route(), Some(Route::Mission));
        assert_eq!(ws.read(cx).hub.wisps.selected.as_deref(), Some("watch"));
    });
    click(&mut ui, "hub-Sleep");
    click(&mut ui, "hub-Wake");
    click(&mut ui, "hub-Steer…");
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.hub.wisps.drafts["watch"].update(cx, |draft, cx| {
                draft.set_value("Check the release branch", w, cx);
            });
        });
    });
    click(&mut ui, "hub-Send instructions");
    ui.read(|cx| {
        let state = &ws.read(cx).hub.wisps;
        assert!(state.error.is_some());
        assert_eq!(
            state.drafts["watch"].read(cx).value().as_ref(),
            "Check the release branch"
        );
    });
    click(&mut ui, "hub-Send instructions");
    ui.read(|cx| {
        let state = &ws.read(cx).hub.wisps;
        assert!(state.error.is_none());
        assert!(!state.drafts.contains_key("watch"));
    });
    assert_eq!(attempts.get(), 2);
    click(&mut ui, "section-Chats");
    assert!(ui.debug_bounds("persona-streams-section").is_some());
    assert!(ui.debug_bounds("persona-streams-manage").is_some());
    assert!(ui.debug_bounds("persona-stream-persona-1").is_some());
    assert!(ui.debug_bounds("persona-stream-persona-fail").is_some());
    assert!(
        ui.debug_bounds("persona-stream-persona-opted-out")
            .is_none()
    );
    assert!(ui.debug_bounds("persona-stream-persona-hidden").is_none());
    click(&mut ui, "persona-stream-persona-1");
    ui.read(|cx| {
        let s = ws.read(cx);
        let cur = &s.pages[s.nav.current()];
        assert_eq!(cur.existing.as_deref(), Some("stream-chat-1"));
        assert_eq!(cur.extra["is_stream"], true);
        assert_eq!(cur.options.persona.as_deref(), Some("persona-1"));
        assert_eq!(s.hub.notice, None);
    });
    click(&mut ui, "persona-stream-persona-fail");
    ui.read(|cx| {
        let s = ws.read(cx);
        assert_eq!(
            s.pages[s.nav.current()].existing.as_deref(),
            Some("stream-chat-1")
        );
        assert_eq!(
            s.hub.notice.as_deref(),
            Some("Could not open this persona stream.")
        );
    });
}
