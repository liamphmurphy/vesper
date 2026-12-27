use super::*;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

/// Two finished turns: `r1` answers `u1`, `r2` answers `u2`.
fn transcript(running: bool) -> Vec<Value> {
    let mut meta = vec![
        json!({"id":"u1","role":"user","body_md":"Review the release checklist.","created_at":"2026-12-20T10:00:00Z"}),
        json!({"id":"r1","role":"assistant","body_md":"Both fixes landed.","created_at":"2026-12-20T10:01:00Z","persona":{"name":"Judy"}}),
        json!({"id":"u2","role":"user","body_md":"Now verify the install tests.","created_at":"2026-12-20T10:02:00Z"}),
    ];
    if !running {
        meta.push(json!({"id":"r2","role":"assistant","body_md":"The install tests pass.","created_at":"2026-12-20T10:03:00Z","persona":{"name":"Judy"}}));
    }
    meta
}

/// Generic asides of both turns, listed newest first as the server does,
/// plus a thread and a second opinion asked during the second turn.
fn asides(second_running: bool) -> Value {
    json!({"asides":[
        {"id":"s1","title":"Second opinion","state":"idle","second_opinion":true,"created_at":"2026-12-20T10:02:45Z","preview":"Looks right."},
        {"id":"t1","title":"Thread on the fixes","state":"idle","anchor_message_id":"r1","created_at":"2026-12-20T10:02:40Z","preview":"About that fix."},
        {"id":"a3","title":"Aside: Which suite is slowest?","state":if second_running {"running"} else {"idle"},"created_at":"2026-12-20T10:02:30Z","last_message_at":"2026-12-20T10:02:50Z","preview":if second_running {Value::Null} else {json!("The install suite.")}},
        {"id":"a2","title":"Aside: Is the build cached?","state":"failed","error":"Harness crashed","created_at":"2026-12-20T10:00:30Z"},
        {"id":"a1","title":"Aside: Which tests failed?","state":"idle","created_at":"2026-12-20T10:00:20Z","last_message_at":"2026-12-20T10:00:40Z","preview":"Only the install test."}
    ]})
}

struct Fixture {
    view: Entity<Workspace>,
    ui: VisualTestContext,
    gets: Rc<RefCell<Vec<String>>>,
}

fn open(cx: &mut TestAppContext, width: f32, running: bool, light: bool) -> Fixture {
    cx.update(gpui_component::init);
    let gets = Rc::new(RefCell::new(Vec::new()));
    let log = gets.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(width), px(900.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, move |path| {
            log.borrow_mut().push(path.to_owned());
            if path.ends_with("/parent/asides") {
                asides(running)
            } else if path.starts_with("/api/v1/chats/a3/messages") {
                json!({"messages":[
                    {"id":"q","role":"user","body_md":"Which suite is slowest?"},
                    {"id":"a","role":"assistant","body_md":"The **install** suite, by far."}
                ]})
            } else {
                json!({})
            }
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            if light {
                ws.change_appearance(
                    json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),
                    w,
                    cx,
                );
                ws.hub.appearance.contrast = true;
            }
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("parent".into());
            d.meta = transcript(running);
            d.items = d
                .meta
                .iter()
                .filter_map(vesper_app_core::api::parse_chat_message)
                .collect();
            if running {
                let mut session = Session::fixture();
                session.busy = true;
                d.session = Some(session);
            }
            d.rebuild();
            ws.refresh_context(0, w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    Fixture {
        view: view.unwrap(),
        ui,
        gets,
    }
}

fn bounds(ui: &mut VisualTestContext, key: &'static str) -> Bounds<Pixels> {
    ui.debug_bounds(key)
        .unwrap_or_else(|| panic!("Missing {key}"))
}

fn click(ui: &mut VisualTestContext, key: &'static str) {
    let rect = bounds(ui, key);
    ui.simulate_click(rect.center(), Default::default());
    ui.run_until_parked();
}

#[gpui::test]
fn finished_turns_fold_their_asides_under_their_own_reply(cx: &mut TestAppContext) {
    for (width, light) in [(1280., false), (760., true)] {
        let Fixture { view, mut ui, .. } = open(cx, width, false, light);
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            let ids = |reply: &str| {
                d.reply_asides(reply)
                    .into_iter()
                    .map(|k| d.asides[k]["id"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            };
            // In the order asked, under the turn they were asked during.
            assert_eq!(ids("r1"), ["a1", "a2"]);
            // The thread and the second opinion stay in the Threads panel.
            assert_eq!(ids("r2"), ["a3"]);
            assert!(ids("u1").is_empty() && ids("u2").is_empty());
            assert_eq!(cs_asides_count_label(ids("r1").len() as i64), "2 asides");
            assert_eq!(cs_asides_count_label(ids("r2").len() as i64), "1 aside");
            assert!(d.live_asides().is_empty());
        });
        // Each chip sits under its reply's text, above the next message.
        let chip = bounds(&mut ui, "asides-chip-r1");
        assert!(chip.top() >= bounds(&mut ui, "body-1").bottom());
        assert!(chip.bottom() <= bounds(&mut ui, "body-2").top());
        let second = bounds(&mut ui, "asides-chip-r2");
        assert!(second.top() >= bounds(&mut ui, "body-3").bottom());
        assert!(ui.debug_bounds("reply-copy-1").unwrap().top() >= chip.bottom());
        // Folded by default, with no cards in the transcript.
        for id in [
            "aside-row-a1",
            "aside-row-a2",
            "aside-row-a3",
            "aside-row-t1",
            "aside-row-s1",
            "aside-card-a1",
            "aside-card-a3",
            "aside-card-t1",
            "aside-card-s1",
        ] {
            assert!(ui.debug_bounds(id).is_none(), "{id} should be folded");
        }
        assert!(ui.debug_bounds("asides-chip-u1").is_none());
    }
}

#[gpui::test]
fn a_reply_remembers_its_open_asides(cx: &mut TestAppContext) {
    let Fixture { view, mut ui, .. } = open(cx, 1280., false, false);
    click(&mut ui, "asides-chip-r1");
    let first = bounds(&mut ui, "aside-row-a1");
    let failed = bounds(&mut ui, "aside-row-a2");
    assert!(first.top() >= bounds(&mut ui, "asides-chip-r1").bottom());
    assert!(failed.top() >= first.bottom());
    assert!(failed.bottom() <= bounds(&mut ui, "body-2").top());
    // Only that reply opened.
    assert!(ui.debug_bounds("aside-row-a3").is_none());
    // A transcript refresh keeps it open.
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.pages[0].rebuild();
            cx.notify();
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("aside-row-a1").is_some());
    ui.read(|cx| assert!(view.read(cx).pages[0].open_asides.contains("r1")));
    // Clicking again folds it.
    click(&mut ui, "asides-chip-r1");
    assert!(ui.debug_bounds("aside-row-a1").is_none());
    click(&mut ui, "asides-chip-r2");
    assert!(ui.debug_bounds("aside-row-a3").is_some());
    // The thread and second opinion never join the reply's rows.
    assert!(ui.debug_bounds("aside-row-t1").is_none());
    assert!(ui.debug_bounds("aside-row-s1").is_none());
}

#[gpui::test]
fn running_turn_asides_wait_below_the_live_row(cx: &mut TestAppContext) {
    let Fixture { view, mut ui, gets } = open(cx, 1280., true, false);
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.live_row());
        assert_eq!(d.live_asides().len(), 1);
    });
    let card = bounds(&mut ui, "aside-card-a3");
    assert!(card.top() >= bounds(&mut ui, "body-2").bottom());
    assert!(card.top() >= bounds(&mut ui, "live-asides").top());
    // The live card reads the aside's own messages for its whole answer.
    assert!(
        gets.borrow()
            .iter()
            .any(|p| p == "/api/v1/chats/a3/messages?limit=10")
    );
    // Only the running aside is read; finished turns use the list's preview.
    assert!(!gets.borrow().iter().any(|p| p.contains("/a1/messages")));
    // The finished turn keeps its own asides; the live one isn't folded into it.
    assert!(ui.debug_bounds("asides-chip-r1").is_some());
    click(&mut ui, "asides-chip-r1");
    assert!(ui.debug_bounds("aside-row-a3").is_none());
    assert!(ui.debug_bounds("aside-card-t1").is_none());
    assert!(ui.debug_bounds("aside-card-s1").is_none());
    assert!(ui.debug_bounds("asides-running").is_some());
    // When the reply lands it takes the live row's place and folds the aside.
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            d.session.as_mut().unwrap().busy = false;
            d.meta.push(json!({"id":"r2","role":"assistant","body_md":"The install tests pass.","created_at":"2026-12-20T10:03:00Z"}));
            d.items = d
                .meta
                .iter()
                .filter_map(vesper_app_core::api::parse_chat_message)
                .collect();
            d.rebuild();
            cx.notify();
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("live-asides").is_none());
    assert!(ui.debug_bounds("aside-card-a3").is_none());
    assert!(ui.debug_bounds("asides-chip-r2").is_some());
}

#[gpui::test]
fn open_thread_shows_that_aside_in_threads(cx: &mut TestAppContext) {
    let Fixture { view, mut ui, gets } = open(cx, 1280., false, false);
    ui.read(|cx| assert!(!view.read(cx).inspector));
    click(&mut ui, "asides-chip-r1");
    gets.borrow_mut().clear();
    click(&mut ui, "aside-open-a2");
    ui.read(|cx| assert!(view.read(cx).inspector));
    // The panel reads that aside's replies and shows it, not the list.
    assert!(
        gets.borrow()
            .iter()
            .any(|p| p == "/api/v1/chats/a2/messages?limit=100")
    );
    assert!(ui.debug_bounds("threads-back").is_some());
    assert!(ui.debug_bounds("inspector-rail-Threads").is_some());
}

#[gpui::test]
fn live_aside_updates_in_place_when_context_changes_during_running_turn(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let aside_running = Rc::new(std::cell::Cell::new(true));
    let aside_flag = aside_running.clone();
    let gets = Rc::new(RefCell::new(Vec::new()));
    let log = gets.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(900.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, move |path| {
            log.borrow_mut().push(path.to_owned());
            if path.ends_with("/parent/asides") {
                asides(aside_flag.get())
            } else if path.starts_with("/api/v1/chats/a3/messages") {
                if aside_flag.get() {
                    json!({"messages":[
                        {"id":"q","role":"user","body_md":"Which suite is slowest?"}
                    ]})
                } else {
                    json!({"messages":[
                        {"id":"q","role":"user","body_md":"Which suite is slowest?"},
                        {"id":"a","role":"assistant","body_md":"The **install** suite, by far."}
                    ]})
                }
            } else {
                json!({})
            }
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("parent".into());
            d.meta = transcript(true);
            d.items = d
                .meta
                .iter()
                .filter_map(vesper_app_core::api::parse_chat_message)
                .collect();
            let mut session = Session::fixture();
            session.busy = true;
            d.session = Some(session);
            d.rebuild();
            ws.refresh_context(0, w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let view = view.unwrap();

    // Initially the aside is answering while the main turn runs.
    assert!(ui.debug_bounds("asides-running").is_some());
    assert!(ui.debug_bounds("aside-card-a3").is_some());
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        let a3 = d.asides.iter().find(|a| a["id"] == "a3").unwrap();
        assert_eq!(d.aside_content(a3).status, CsAsideStatus::Answering);
    });

    // The aside finishes on the server while the main turn is still running;
    // ContextChanged refetches `/asides` and loads the full markdown answer.
    aside_running.set(false);
    gets.borrow_mut().clear();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.receive(0, crate::live::Update::ContextChanged, w, cx);
        });
    });
    ui.run_until_parked();

    assert!(
        gets.borrow()
            .iter()
            .any(|p| p == "/api/v1/chats/parent/asides"),
        "ContextChanged must refetch /asides"
    );
    assert!(
        gets.borrow()
            .iter()
            .any(|p| p == "/api/v1/chats/a3/messages?limit=10"),
        "finished live aside must refetch its full messages"
    );
    assert!(ui.debug_bounds("asides-running").is_none());
    assert!(ui.debug_bounds("aside-card-a3").is_some());
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.session.as_ref().is_some_and(|s| s.busy));
        let a3 = d.asides.iter().find(|a| a["id"] == "a3").unwrap();
        assert_eq!(
            d.aside_content(a3).status,
            CsAsideStatus::Answered {
                body: "The **install** suite, by far.".into()
            }
        );
    });
}

#[gpui::test]
fn first_turn_new_chat_shows_live_aside_before_settlement(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(900.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, |path| {
            if path.ends_with("/fresh/asides") {
                json!({"asides":[
                    {"id":"a1","title":"Aside: Quick check","state":"running","created_at":"2026-12-20T10:00:05Z"},
                    {"id":"t1","title":"Thread","state":"idle","anchor_message_id":"m1","created_at":"2026-12-20T10:00:06Z"},
                    {"id":"s1","title":"Second opinion","state":"idle","second_opinion":true,"created_at":"2026-12-20T10:00:07Z"}
                ]})
            } else {
                json!({})
            }
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("fresh".into());
            let mut session = Session::fixture();
            session.busy = true;
            d.session = Some(session);
            d.rebuild();
            ws.refresh_context(0, w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let view = view.unwrap();

    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.meta.is_empty());
        assert_eq!(d.live_asides(), vec![0]);
    });
    assert!(ui.debug_bounds("aside-card-a1").is_some());
    assert!(ui.debug_bounds("aside-card-t1").is_none());
    assert!(ui.debug_bounds("aside-card-s1").is_none());
}
