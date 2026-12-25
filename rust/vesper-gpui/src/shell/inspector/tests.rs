use super::*;
use changes::{
    gate_inconclusive, live_files, numbered, push_allowed, push_overridable, secrets_failed,
};
use core::prelude::v1::test;

#[test]
fn changes_prefer_last_nonempty_turn_and_fill_missing_patches_per_repository() {
    let messages = json!({"messages":[{"code_changes":[{"path":"old"}]},
        {"code_changes":[{"repository":"a","path":"lib.rs"},{"repository":"b","path":"lib.rs","patch":"turn"}]},
        {"body_md":"done"}]});
    let repos = json!({"repositories":[
        {"repository":"b","files":[{"path":"lib.rs","patch":"branch"}]},
        {"repository":"a","files":[{"path":"lib.rs","patch":"fallback"}]},
        {"repository":"c","files":[{"path":"lib.rs","patch":"other"}]}]});
    let files = live_files(list(&messages, "messages"), list(&repos, "repositories"));
    assert_eq!(
        files
            .iter()
            .map(|(r, f)| (*r, field(f, "patch")))
            .collect::<Vec<_>>(),
        [("a", "fallback"), ("b", "turn"), ("c", "other")]
    );
}

#[test]
fn steer_numbering_tracks_new_side_across_hunks() {
    let patch = "@@ -20,2 +9,2 @@ fn\n-removed\n context\n+追加\n\\ No newline at end of file\n@@ -1 +30 @@\n+new\n@@ invalid\n+bad";
    assert_eq!(
        numbered(patch).map(|(n, _)| n).collect::<Vec<_>>(),
        [
            None,
            None,
            Some(9),
            Some(10),
            None,
            None,
            Some(30),
            None,
            None
        ]
    );
}

#[test]
fn review_never_bypasses_gates_or_redecides_a_push() {
    let mut req = json!({"id":"push-1","state":"pending","head_sha":"a"});
    assert!(push_allowed(&req));
    req["gate_report"] = json!({"status":"passed","head_sha":"a","require_override":false});
    assert!(push_allowed(&req));
    for status in ["running", "failed", "unknown"] {
        req["gate_report"]["status"] = json!(status);
        assert!(!push_allowed(&req));
    }
    req["gate_report"]["status"] = json!("passed");
    req["gate_report"]["require_override"] = json!(true);
    assert!(!push_allowed(&req));
    req["gate_report"]["require_override"] = json!(false);
    req["head_sha"] = json!("b");
    assert!(!push_allowed(&req));
    req["gate_report"] = Value::Null;
    req["state"] = json!("pushed");
    assert!(!push_allowed(&req));
}

#[test]
fn review_pushes_when_the_person_skipped_the_gates() {
    let mut req = json!({"id":"push-1","state":"pending","head_sha":"a","gate_report":
        {"status":"skipped","gates_skipped":true,"head_sha":"a","require_override":true}});
    assert!(push_allowed(&req));
    // A skip without the person's request still needs the override setting off.
    req["gate_report"]["gates_skipped"] = json!(false);
    assert!(!push_allowed(&req));
    req["gate_report"]["gates_skipped"] = json!(true);
    // The secrets scan still runs, and still blocks when it fails or is unfinished.
    for status in ["failed", "running"] {
        req["gate_report"]["status"] = json!(status);
        assert!(!push_allowed(&req));
    }
    req["gate_report"]["status"] = json!("skipped");
    req["head_sha"] = json!("b");
    assert!(!push_allowed(&req));
}

#[test]
fn off_preset_workflow_and_config_changes_allow_one_time_push() {
    for flag in ["workflows_modified", "config_modified"] {
        let mut req = json!({
            "id": "push-1",
            "state": "pending",
            "head_sha": "a",
            "gate_report": {
                "preset": "off",
                "status": "skipped",
                "verdict": "skipped",
                "total_count": 0,
                "require_override": true,
                flag: true
            }
        });
        assert!(
            push_allowed(&req),
            "off preset with {flag} should allow one-time push"
        );
        // Non-off presets with an unrequested skip must still stay blocked.
        req["gate_report"]["preset"] = json!("standard");
        assert!(
            !push_allowed(&req),
            "non-off preset with unrequested skip must stay blocked"
        );
        // Green checks on a non-off preset still allow one-time approval.
        req["gate_report"]["status"] = json!("passed");
        assert!(
            push_allowed(&req),
            "passed checks with {flag} should allow one-time push"
        );
        // A failed check (e.g. gate-storage violation) stays blocked from normal push.
        req["gate_report"]["status"] = json!("failed");
        assert!(
            !push_allowed(&req),
            "failed check with {flag} must not allow normal push"
        );
    }
}

#[test]
fn failed_and_inconclusive_gates_require_explicit_override_on_current_commit() {
    let mut req = json!({
        "id": "push-1",
        "state": "pending",
        "head_sha": "a",
        "gate_report": {
            "status": "failed",
            "verdict": "inconclusive",
            "require_override": true,
            "failed_count": 0,
            "error_count": 2,
            "head_sha": "a",
            "checks": [
                {"id": "build", "name": "Build & typecheck", "status": "failed", "outcome": "error"},
                {"id": "tests", "name": "Tests", "status": "failed", "outcome": "error"}
            ]
        }
    });
    assert!(!push_allowed(&req));
    assert!(push_overridable(&req));
    assert!(gate_inconclusive(&req["gate_report"]));
    assert!(!secrets_failed(&req["gate_report"]));

    req["gate_report"] = json!({
        "status": "failed",
        "verdict": "failed",
        "require_override": true,
        "failed_count": 1,
        "error_count": 0,
        "head_sha": "a",
        "checks": [
            {"id": "no_secrets_and_patterns", "name": "No secrets", "status": "failed", "outcome": "fail"}
        ]
    });
    assert!(!push_allowed(&req));
    assert!(push_overridable(&req));
    assert!(!gate_inconclusive(&req["gate_report"]));
    assert!(secrets_failed(&req["gate_report"]));

    // Mismatched commit SHA, non-failed statuses, or settled states stay blocked.
    req["head_sha"] = json!("b");
    assert!(!push_overridable(&req));
    req["head_sha"] = json!("a");
    for status in ["running", "passed", "skipped", "unknown"] {
        req["gate_report"]["status"] = json!(status);
        assert!(!push_overridable(&req));
    }
    req["gate_report"]["status"] = json!("failed");
    req["state"] = json!("pushed");
    assert!(!push_overridable(&req));
}

#[test]
fn prompt_requires_current_run_and_explicit_text() {
    let mut r = Review {
        chat: "c".into(),
        ..Default::default()
    };
    let target = Target::Steer {
        run: "run1".into(),
        path: "src/λ.rs".into(),
        line: 7,
    };
    r.data
        .insert("chat", json!({"state":"running","current_run_id":"run1"}));
    assert!(r.prompt_request(&target, "   ").is_none());
    assert_eq!(
        r.prompt_request(&target, "check"),
        Some((
            "/api/v1/chats/c/steer".into(),
            json!({"body":"check","file_path":"src/λ.rs","line_number":7})
        ))
    );
    r.panel = Branch;
    assert!(r.prompt_request(&target, "check").is_some());
    r.data
        .insert("chat", json!({"state":"running","current_run_id":"run2"}));
    assert!(r.prompt_request(&target, "old").is_none());
}

#[test]
fn threads_target_only_the_selected_aside() {
    let mut r = Review {
        chat: "c".into(),
        panel: Threads,
        thread: Some("a".into()),
        ..Default::default()
    };
    r.data.insert(
        "asides",
        json!({"asides":[{"id":"a","state":"idle"},{"id":"b","state":"idle"}]}),
    );
    assert_eq!(
        r.prompt_request(&Target::Reply("a".into()), "hello"),
        Some(("/api/v1/chats/a/messages".into(), json!({"body":"hello"})))
    );
    assert!(
        r.prompt_request(&Target::Reply("b".into()), "hello")
            .is_none()
    );
    assert_eq!(
        r.prompt_request(&Target::Thread("m".into()), "why?"),
        Some((
            "/api/v1/chats/c/asides".into(),
            json!({"body":"why?","anchor_message_id":"m"})
        ))
    );
    r.errors.insert("asides", "offline");
    assert!(
        r.prompt_request(&Target::Reply("a".into()), "draft")
            .is_none()
    );
    r.errors.clear();
    assert!(
        r.prompt_request(&Target::Reply("a".into()), "draft")
            .is_some()
    );
    for id in ["", "..", "x?url=x", "x/y", "https://example.com", "%2e%2e"] {
        assert!(!valid(id));
    }
}

#[test]
fn outline_matches_metadata_and_literal_markdown() {
    let m = json!({"bookmarked":true,"attachments":[{}],"code_changes":[{}]});
    assert_eq!(
        panels::tags("- [x] https://example.com\n```rs", &m),
        ["Pin", "Link", "Checklist", "Code", "Diff", "Files"]
    );
    assert_eq!(short("🦀λa", 2), "🦀λ…");
}

#[test]
fn workbench_modes_share_one_right_rail_toggle() {
    for a in [Live, Branch, Visual, Trace] {
        for b in [Live, Branch, Visual, Trace] {
            assert!(a.same_rail_tab(b), "{a:?} should match {b:?}");
        }
        for other in [Push, Goals, Outline, Threads, Panel::Usage] {
            assert!(!a.same_rail_tab(other), "{a:?} should not match {other:?}");
        }
    }
    for panel in [Push, Goals, Outline, Threads, Panel::Usage] {
        assert!(panel.same_rail_tab(panel));
    }
    assert!(!Push.same_rail_tab(Outline));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn right_rail_buttons_toggle_chat_inspector(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(780.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, |_| json!({}));
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(client);
            ws.pages[0].existing = Some("chat-1".into());
            ws.pages[0].review.chat = "chat-1".into();
            ws.inspector = true;
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // Switching from Live to Outline keeps the inspector open on Outline.
    let outline_btn = ui
        .debug_bounds("inspector-rail-Outline")
        .expect("Outline rail button");
    ui.simulate_click(outline_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.inspector);
        assert_eq!(s.pages[0].review.panel, Outline);
    });

    // Clicking the active Outline button toggles the inspector closed.
    let outline_btn = ui
        .debug_bounds("inspector-rail-Outline")
        .expect("Outline rail button while active");
    ui.simulate_click(outline_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).inspector));
    let collapsed = ui
        .debug_bounds("inspector-rail-Outline")
        .expect("collapsed rail");
    assert_eq!(collapsed.center(), outline_btn.center());
    ui.simulate_click(collapsed.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        assert!(view.read(cx).inspector);
        assert_eq!(view.read(cx).pages[0].review.panel, Outline);
    });

    // Reopen on Branch (a Turn workbench sub-mode); clicking Turn workbench closes it.
    ui.update(|w, cx| view.update(cx, |s, cx| s.review_branch(w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.inspector);
        assert_eq!(s.pages[0].review.panel, Branch);
    });
    let workbench_btn = ui
        .debug_bounds("inspector-rail-Turn workbench")
        .expect("Turn workbench rail button");
    ui.simulate_click(workbench_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).inspector));

    // Stepping across the remaining rail buttons switches panels, and clicking the active one closes it.
    ui.update(|w, cx| view.update(cx, |s, cx| s.open_panel(Live, w, cx)));
    ui.run_until_parked();
    for (panel, id) in [
        (Push, "inspector-rail-Push review"),
        (Goals, "inspector-rail-Goals"),
        (Threads, "inspector-rail-Threads"),
        (Panel::Usage, "inspector-rail-Context"),
    ] {
        let btn = ui.debug_bounds(id).expect(id);
        ui.simulate_click(btn.center(), Default::default());
        ui.run_until_parked();
        ui.read(|cx| {
            let s = view.read(cx);
            assert!(s.inspector);
            assert_eq!(s.pages[0].review.panel, panel);
        });
    }
    let context_btn = ui
        .debug_bounds("inspector-rail-Context")
        .expect("Context rail button");
    ui.simulate_click(context_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).inspector));

    // Switching tools parks the draft. Returning and closing retain its target.
    ui.update(|w, cx| {
        view.update(cx, |s, cx| {
            s.open_panel(Threads, w, cx);
            let editor = cx.new(|cx| InputState::new(w, cx));
            editor.update(cx, |s, cx| s.set_value("Draft before switching", w, cx));
            s.pages[0].review.prompt = Some((Target::Thread("m1".into()), editor));
            cx.notify();
        })
    });
    ui.run_until_parked();
    let goals_btn = ui
        .debug_bounds("inspector-rail-Goals")
        .expect("Goals rail button");
    ui.simulate_click(goals_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.inspector);
        assert_eq!(s.pages[0].review.panel, Goals);
        assert!(s.pages[0].review.prompt.is_none());
    });
    let threads_btn = ui
        .debug_bounds("inspector-rail-Threads")
        .expect("Threads rail button");
    ui.simulate_click(threads_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.inspector);
        let (target, editor) = s.pages[0].review.prompt.as_ref().unwrap();
        assert!(matches!(target,Target::Thread(id) if id=="m1"));
        assert_eq!(editor.read(cx).value().as_ref(), "Draft before switching");
    });

    // Even when offline/unconnected, clicking the active rail button still toggles the pane closed.
    ui.update(|_, cx| {
        view.update(cx, |s, cx| {
            s.client = None;
            s.pages[0].review = Review::default();
            s.inspector = true;
            cx.notify();
        })
    });
    ui.run_until_parked();
    let workbench_btn = ui
        .debug_bounds("inspector-rail-Turn workbench")
        .expect("Turn workbench rail button while offline");
    ui.simulate_click(workbench_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| assert!(!view.read(cx).inspector));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn results_select_and_pin_the_exact_sibling(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};
    cx.update(gpui_component::init);
    let mut fixture = None;
    let handle=cx.open_window(size(px(1440.),px(950.)),|w,cx|{
        let (client,requests)=crate::live::review_fixture_with(cx,|_|json!({"result-pins":[]}));
        let view=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.hub.appearance.still=true;
            ws.client=Some(client);
            let d=&mut ws.pages[0];
            d.existing=Some("chat-1".into());
            d.space_id=Some("space-1".into());
            d.meta=vec![json!({"id":"answer","role":"assistant","body_md":"- [ ] First\n\nA break\n\n- [ ] Second"})];
            d.items=d.meta.iter().filter_map(vesper_app_core::api::parse_chat_message).collect();
            d.rebuild();
            assert_eq!(d.results.entries.len(),2);
            ws.show_results(w,cx);
            ws
        });
        fixture=Some((view.clone(),requests));
        gpui_component::Root::new(view,w,cx)
    });
    let (view, requests) = fixture.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for button in ["result-1", "pin-result"] {
        let bounds = ui.debug_bounds(button).expect("result control");
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    }
    let (path, body) = requests.try_recv().expect("pin request");
    assert_eq!(path, "/api/v1/chat-spaces/space-1/result-pins");
    assert_eq!(body["pinned"], true);
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.results.entries[1].matches(&body));
        assert!(!d.results.entries[0].matches(&body));
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn thread_drafts_and_replies_stay_with_the_original_target(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (n, entry) in crate::live::chat_catalog_fixture()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let harness = entry["harness"].as_str().unwrap().to_owned();
        let mut fixture = None;
        let handle=cx.open_window(size(px(if n%2==0{760.}else{1440.}),px(880.)),|w,cx|{
            let (client,requests)=crate::live::review_fixture_with(cx,move|path|{
                if path.ends_with("/asides"){
                    json!({"asides":[{"id":"a","title":"First","harness":harness,"state":"idle","preview":"One","anchor_message_id":"m1"},{"id":"b","state":"idle","title":"Second","second_opinion":true,"anchor_message_id":"m1","harness":harness}]})
                }else{json!({"messages":[]})}
            });
            let view=cx.new(|cx|{
                let mut ws=Workspace::new(w,cx);
                ws.client=Some(client);
                if n%2==0{
                    ws.change_appearance(json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),w,cx);
                    ws.hub.appearance.contrast=true;
                }
                ws.hub.appearance.still=true;
                let d=&mut ws.pages[0];
                d.existing=Some("parent".into());
                d.meta=vec![json!({"id":"m1","role":"assistant","body_md":"Anchor"})];
                d.items=d.meta.iter().filter_map(vesper_app_core::api::parse_chat_message).collect();
                d.rebuild();
                ws.open_panel(Threads,w,cx);
                ws
            });
            fixture=Some((view.clone(),requests));
            gpui_component::Root::new(view,w,cx)
        });
        let (view, requests) = fixture.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let click = |ui: &mut VisualTestContext, key: &'static str| {
            let rect = ui
                .debug_bounds(key)
                .unwrap_or_else(|| panic!("Missing {key}"));
            ui.simulate_click(rect.center(), Default::default());
            ui.run_until_parked()
        };
        click(&mut ui, "aside-a");
        ui.update(|w, cx| {
            let edit = view.read(cx).pages[0]
                .review
                .prompt
                .as_ref()
                .unwrap()
                .1
                .clone();
            edit.update(cx, |e, cx| e.set_value("Only for A", w, cx));
        });
        ui.run_until_parked();
        click(&mut ui, "threads-back");
        click(&mut ui, "aside-b");
        ui.read(|cx| {
            let r = &view.read(cx).pages[0].review;
            assert!(r.prompt.as_ref().unwrap().1.read(cx).value().is_empty());
        });
        click(&mut ui, "threads-back");
        click(&mut ui, "aside-a");
        click(&mut ui, "inspector-rail-Goals");
        click(&mut ui, "inspector-rail-Threads");
        click(&mut ui, "send-prompt");
        let (path, body) = requests.try_recv().expect("one reply");
        assert_eq!(path, "/api/v1/chats/a/messages");
        assert_eq!(body, json!({"body":"Only for A"}));
        assert!(requests.try_recv().is_err());
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn push_review_rejects_changed_request_after_confirmation(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut fixture = None;
    let changed = Rc::new(std::cell::Cell::new(false));
    let remote = changed.clone();
    let handle=cx.open_window(size(px(1280.),px(900.)), |w,cx|{
        let (client,requests)=crate::live::review_fixture_with(cx,move|path|{
            if path.ends_with("/push-requests"){
                let sha=if remote.get(){"second"}else{"first"};
                return json!({"requests":[{"id":"r","head_sha":sha,"state":"pending","branch":"feat/a","repository":"example/test"}]});
            }
            json!({"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
        });
        let view=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.client=Some(client);
            ws.pages[0].existing=Some("chat".into());
            ws.open_panel(Push,w,cx);
            ws
        });
        fixture=Some((view.clone(),requests));
        gpui_component::Root::new(view,w,cx)
    });
    let (view, requests) = fixture.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.update(|w, _| w.activate_window());
    ui.run_until_parked();
    let button = ui.debug_bounds("inspector-Approve").expect("Push once");
    ui.simulate_click(button.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.has_pending_prompt());
    changed.set(true);
    ui.simulate_prompt_answer("Push once");
    ui.run_until_parked();
    assert!(requests.is_empty());
    assert!(ui.debug_bounds("inspector-Approve").is_none());
    assert!(ui.debug_bounds("inspector-latest").is_some());
    ui.update(|_, cx| {
        let doc = &view.read(cx).pages[0];
        assert_eq!(doc.pushes[0]["head_sha"], "second");
        assert!(
            doc.proposals
                .expired_push(&doc.pushes[0])
                .unwrap()
                .contains("first")
        );
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn thread_identity_uses_current_profile_and_keeps_persona_distinct(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(760.),px(800.)), |w,cx|{
        let view=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            let user=json!({"role":"user"});
            ws.update_chat_profile(&json!({"id":"owner","name":"Liam Murphy","avatar_url":"/api/v1/users/owner/avatar?v=5"}),w,cx);
            assert_eq!(Review::speaker(&ws,&user,&ws.pages[0]),"Liam Murphy");
            assert_eq!(ws.account.photo_path.as_deref(),Some("/api/v1/users/owner/avatar?v=5"));
            let assistant=json!({"role":"assistant","persona":{"name":"Judy"}});
            assert_eq!(Review::speaker(&ws,&assistant,&ws.pages[0]),"Judy");
            ws.update_chat_profile(&json!({"id":"other","name":" ","avatar_url":"/api/v1/users/owner/avatar"}),w,cx);
            assert!(ws.account.photo_path.is_none() && ws.account.photo.is_none());
            assert_eq!(Review::speaker(&ws,&user,&ws.pages[0]),"You");
            ws
        });
        gpui_component::Root::new(view,w,cx)
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn personal_reading_rail_preserves_draft_and_space_tools(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(920.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            gpui_component::Theme::update(cx, |t| t.font_size = px(28.));
            w.set_rem_size(px(28.));
            ws.area = sidebar::Area::Chats;
            ws.pages[0].space_id = None;
            ws.pages[0]
                .editor
                .update(cx, |s, cx| s.set_value("Keep this draft", w, cx));
            ws.hub.appearance.still = true;
            ws.hub.appearance.reading_scale = 1.75;
            ws.hub.appearance.contrast = true;
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let strip = ui.debug_bounds("open-tabs").unwrap();
    let active = ui.debug_bounds("tab-0").unwrap();
    assert!(active.left() >= strip.left() && active.right() <= strip.right());
    assert!(ui.debug_bounds("topbar-inspector-toggle").unwrap().right() <= px(760.));
    assert!(ui.debug_bounds("document-subheader").is_none());
    assert!(ui.debug_bounds("global-search").is_some());
    assert!(ui.debug_bounds("chat-tab-tools").is_some());
    let icon_size = ui.debug_bounds("inspector-rail-Outline").unwrap().size;
    assert_eq!(icon_size, size(px(32.), px(32.)));
    assert_eq!(
        ui.debug_bounds("inspector-rail-Threads").unwrap().size,
        icon_size
    );
    assert!(ui.debug_bounds("inspector-close").is_none());
    assert!(ui.debug_bounds("chat-execution-info").is_none());
    for id in [
        "inspector-rail-Activity",
        "inspector-rail-Turn workbench",
        "inspector-rail-Push review",
        "inspector-rail-Goals",
        "inspector-rail-Context",
    ] {
        assert!(ui.debug_bounds(id).is_none());
    }
    for (id, panel, open) in [
        ("inspector-rail-Outline", Outline, true),
        ("inspector-rail-Threads", Threads, true),
        ("inspector-rail-Threads", Threads, false),
    ] {
        let target = ui.debug_bounds(id).unwrap();
        ui.simulate_click(target.center(), Default::default());
        ui.run_until_parked();
        ui.read(|cx| {
            let ws = view.read(cx);
            assert_eq!(ws.inspector, open);
            assert_eq!(ws.pages[0].review.panel, panel);
            assert_eq!(ws.pages[0].editor.read(cx).value(), "Keep this draft");
        });
    }
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.open_panel(Panel::Usage, w, cx)));
    ui.run_until_parked();
    assert!(ui.debug_bounds("chat-execution-info").is_some());
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            ws.pages[0].space_id = Some("space".into());
            cx.notify();
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("open-tabs").is_some());
    assert!(ui.debug_bounds("document-subheader").is_some());
    assert_eq!(
        ui.debug_bounds("inspector-rail-Outline").unwrap().size,
        icon_size
    );
    assert!(ui.debug_bounds("chat-execution-info").is_some());
    assert!(ui.debug_bounds("inspector-rail-Goals").is_some());
    assert!(ui.debug_bounds("inspector-rail-Activity").is_some());
}
