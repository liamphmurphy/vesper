use super::*;
use std::cell::RefCell;

fn settings(
    cx: &mut TestAppContext,
    width: f32,
    pane: &'static str,
    mut respond: impl FnMut(Method, &str, Value) -> Result<Value, &'static str> + 'static,
) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(width), px(860.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            s.client = Some(crate::live::documents_fixture_result(
                cx,
                move |method, path, body| match path {
                    "/api/v1/me" | "/api/v1/personas" | "/api/v1/chat-spaces" | "/api/v1/api-secrets" => Ok(json!({})),
                    "/api/v1/wisps" | "/api/v1/wisps?include_finished=true" => Ok(json!({"wisps":[{
                        "id":"wisp-1","chat_id":"chat-1","title":"Build watch","status":"paused_user"
                    }]})),
                    _ => respond(method, path, body),
                },
                |_| Vec::new(),
            ));
            s.hub_open(&format!("/settings/{pane}"), w, cx);
            assert_eq!(s.hub.tools.prefs.page, pane);
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    (view.unwrap(), ui)
}

fn click(ui: &mut VisualTestContext, selector: &'static str) {
    let bounds = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("Missing {selector}"));
    ui.simulate_click(bounds.center(), Default::default());
    ui.run_until_parked();
}

fn response(enabled: bool, revision: i64) -> Value {
    json!({"enabled":enabled,"auto_release":false,"revision":revision})
}

fn assert_saved(ui: &VisualTestContext, ws: &Entity<Workspace>, enabled: bool, revision: i64) {
    ui.read(|cx| {
        assert_eq!(
            ws.read(cx).hub.tools.prefs.wisps.saved,
            Some(Saved {
                enabled,
                auto_release: false,
                revision
            }),
        );
    });
}

#[gpui::test]
fn wisps_and_automatic_release_require_separate_confirmation(cx: &mut TestAppContext) {
    let writes = Rc::new(RefCell::new(vec![]));
    let recorded = writes.clone();
    let mut saved = response(false, 0);
    let (ws, mut ui) = settings(cx, 1280., "you", move |method, path, body| {
        assert_eq!(path, SETTINGS);
        match method {
            Method::GET => assert!(body.is_null()),
            Method::PUT => {
                recorded.borrow_mut().push(body.clone());
                assert_eq!(
                    body,
                    json!({"enabled": !saved["enabled"].as_bool().unwrap(), "revision": saved["revision"]})
                );
                saved["enabled"] = body["enabled"].clone();
                saved["revision"] = json!(saved["revision"].as_i64().unwrap() + 1);
            }
            _ => panic!("Unexpected {method}"),
        }
        Ok(saved.clone())
    });
    click(&mut ui, "settings-pane-wisps");
    assert_saved(&ui, &ws, false, 0);
    assert!(ui.debug_bounds("new-wisp").is_none());
    assert!(ui.debug_bounds("hub-Resume").is_none());
    click(&mut ui, "wisps-switch");
    assert!(ui.debug_bounds("hub-Turn on Wisps").is_some());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    ui.update(|w, cx| {
        let s = ws.read(cx);
        assert!(!s.sheet_open());
        assert!(
            s.hub
                .tools
                .prefs
                .wisps
                .switch_focus
                .as_ref()
                .unwrap()
                .is_focused(w)
        );
    });
    assert!(writes.borrow().is_empty());

    let enter = Keystroke::parse("enter").unwrap();
    ui.simulate_event(KeyDownEvent {
        keystroke: enter.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    ui.simulate_event(KeyUpEvent { keystroke: enter });
    ui.run_until_parked();
    click(&mut ui, "hub-Turn on Wisps");
    assert_saved(&ui, &ws, true, 1);
    click(&mut ui, "new-wisp");
    assert!(ui.debug_bounds("hub-Draft Wisp").is_some());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    click(&mut ui, "wisps-auto-release");
    assert_eq!(writes.borrow().len(), 1);
    assert!(ui.debug_bounds("hub-Allow auto-release").is_some());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();

    click(&mut ui, "wisps-switch");
    click(&mut ui, "hub-Cancel");
    assert_saved(&ui, &ws, true, 1);
    assert_eq!(writes.borrow().len(), 1);
    click(&mut ui, "wisps-switch");
    click(&mut ui, "hub-Turn off Wisps");
    assert_saved(&ui, &ws, false, 2);
    assert_eq!(writes.borrow().len(), 2);
}

#[gpui::test]
fn wisps_retry_reads_the_latest_revision_before_a_new_confirmation(cx: &mut TestAppContext) {
    let requests = Rc::new(RefCell::new(vec![]));
    let recorded = requests.clone();
    let mut reads = 0;
    let mut writes = 0;
    let (ws, mut ui) = settings(cx, 760., "wisps", move |method, path, body| {
        assert_eq!(path, SETTINGS);
        recorded.borrow_mut().push((method.clone(), body.clone()));
        match method {
            Method::GET => {
                reads += 1;
                match reads {
                    1 => Ok(json!({"enabled":true,"revision":0})), // Incomplete reads fail closed.
                    2 => Ok(response(true, 5)),
                    3 => Ok(response(true, 8)),
                    _ => panic!("Unexpected read"),
                }
            }
            Method::PUT => {
                writes += 1;
                if writes == 1 {
                    assert_eq!(body, json!({"enabled":false,"revision":5}));
                    Err("This changed on the server. Refresh and try again.")
                } else {
                    assert_eq!(body, json!({"enabled":false,"revision":8}));
                    Ok(response(false, 9))
                }
            }
            _ => panic!("Unexpected {method}"),
        }
    });

    click(&mut ui, "wisps-switch");
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
    click(&mut ui, "hub-Retry");
    assert_saved(&ui, &ws, true, 5);
    click(&mut ui, "wisps-switch");
    click(&mut ui, "hub-Turn off Wisps");
    assert_saved(&ui, &ws, true, 5);
    click(&mut ui, "wisps-switch");
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));

    click(&mut ui, "hub-Retry");
    assert_saved(&ui, &ws, true, 8);
    assert_eq!(requests.borrow().len(), 4);
    click(&mut ui, "wisps-switch");
    click(&mut ui, "hub-Turn off Wisps");
    assert_saved(&ui, &ws, false, 9);
    assert_eq!(requests.borrow().len(), 5);
}

#[gpui::test]
fn wisps_resume_one_errand_without_an_immediate_paid_check(cx: &mut TestAppContext) {
    let writes = Rc::new(RefCell::new(vec![]));
    let recorded = writes.clone();
    let (ws, mut ui) = settings(cx, 760., "wisps", move |method, path, body| {
        if method == Method::GET && path == SETTINGS {
            return Ok(response(true, 1));
        }
        recorded.borrow_mut().push((method, path.to_owned(), body));
        Ok(json!({}))
    });
    click(&mut ui, "hub-Resume");
    assert_eq!(
        *writes.borrow(),
        vec![(
            Method::POST,
            "/api/v1/goals/wisp-1/wake".to_string(),
            json!({"run_now":false})
        )]
    );
    click(&mut ui, "hub-Stop…");
    ui.read(|cx| {
        let pending = ws.read(cx).hub.confirmation.as_ref().unwrap();
        assert_eq!(pending.path, "goals/wisp-1/stop");
    });
    assert_eq!(writes.borrow().len(), 1);
}

#[gpui::test]
fn wisp_undo_replaces_the_countdown_and_prevents_a_late_release(cx: &mut TestAppContext) {
    let clock = cx.executor();
    let decisions = Rc::new(RefCell::new(Vec::new()));
    let seen = decisions.clone();
    let (ws, mut ui) = settings(cx, 760., "wisps", move |method, path, body| {
        if method == Method::POST {
            assert_eq!(path, "/api/v1/wisps/drafts/demo/release");
            seen.borrow_mut().push(body);
        }
        Ok(response(true, 1))
    });
    for (index, action) in ["undo", "switch apps", "release"].into_iter().enumerate() {
        ui.update(|w, _| w.activate_window());
        ui.run_until_parked();
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.wisp_undo(
                    json!({"id":"demo","title":"Build watch"}),
                    Rc::new(|s, _, _, cx| s.close_sheet(cx)),
                    w,
                    cx,
                );
            })
        });
        ui.run_until_parked();
        clock.advance_clock(std::time::Duration::from_secs(9));
        ui.run_until_parked();
        assert_eq!(decisions.borrow().len(), index);
        if action == "undo" {
            click(&mut ui, "hub-Undo");
        } else if action == "switch apps" {
            ui.deactivate_window();
            ui.run_until_parked();
            ui.update(|w, _| w.activate_window());
            ui.run_until_parked();
        }
        clock.advance_clock(std::time::Duration::from_secs(1));
        ui.run_until_parked();
        assert_eq!(decisions.borrow().len(), index + 1);
    }
    assert_eq!(
        *decisions.borrow(),
        [
            json!({"undo":true}),
            json!({"undo":true}),
            json!({"undo":false})
        ]
    );
}
