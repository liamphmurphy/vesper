use super::*;
use forms::{Kind, defaults, payload};

#[test]
fn search_combines_terms_across_fields_and_ignores_case() {
    assert!(matches_query(
        "  CAFÉ  design ",
        &["Café review", "Design systems"]
    ));
    assert!(!matches_query("review draft", &["review", "complete"]));
    assert!(matches_query(" ", &[]));
}

#[test]
fn chat_uses_nested_space_persona_and_only_live_run() {
    let mut row = json!({"id":"chat","state":"running","title":" ","space":{"id":"s"},"persona":{"id":"p","name":"A"},"current_run_id":"r","repo_url":"repo"});
    let chat = hub::chat_summary(&row).unwrap();
    assert_eq!(chat.title, "Untitled Chat");
    assert_eq!(chat.space_id.as_deref(), Some("s"));
    assert_eq!(chat.persona_id.as_deref(), Some("p"));
    assert_eq!(chat.persona_name.as_deref(), Some("A"));
    assert_eq!(chat.repository_url.as_deref(), Some("repo"));
    assert_eq!(chat.active_run_id.as_deref(), Some("r"));
    row["state"] = json!("idle");
    assert!(hub::chat_summary(&row).unwrap().active_run_id.is_none());
    assert!(hub::chat_summary(&json!({"title":"Missing id"})).is_none());
}

#[test]
fn create_and_rename_keep_one_sidebar_entry() {
    let mut spaces = Vec::new();
    for name in ["One", "Two"] {
        upsert(
            &mut spaces,
            summary(&json!({"id":"id","name":name,"color":"green"})).unwrap(),
        );
    }
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0].name, "Two");
    assert!(summary(&json!({"name":"No id"})).is_none());
}

#[test]
fn create_omits_default_persona_and_preserves_instruction_whitespace() {
    let data = payload(
        Kind::Space,
        &Value::Null,
        defaults(&Value::Null),
        " Room ",
        "",
        "  keep\n",
    )
    .unwrap();
    assert_eq!(data["name"], "Room");
    assert!(data.get("persona_id").is_none());
    assert_eq!(data["space_memory"], true);
    assert_eq!(data["instructions"], "  keep\n");
}

#[test]
fn patch_only_changes_explicit_settings_and_can_clear_persona() {
    let original = json!({"name":"Room","description":"","instructions":"rules","persona_id":"p","connector_ids":["private"],"space_memory":false,"host_locked":true,"coordinator_chat_id":"c"});
    let mut options = defaults(&original);
    assert!(payload(Kind::Space, &original, options.clone(), "Room", "", "rules").is_err());
    options["persona_id"] = json!("");
    options["space_memory"] = json!(true);
    let patch = payload(Kind::Space, &original, options, "Room", "", "rules").unwrap();
    assert_eq!(patch, json!({"persona_id":"","space_memory":true}));
}

#[test]
fn forms_reject_blank_names_and_respect_character_limits() {
    let create = |name: &str, body: &str| {
        payload(
            Kind::Space,
            &Value::Null,
            defaults(&Value::Null),
            name,
            "",
            body,
        )
    };
    assert!(create("   ", "").is_err());
    assert!(create(&"界".repeat(80), &"a".repeat(4000)).is_ok());
    assert!(create(&"界".repeat(81), "").is_err());
    assert!(create("Space", &"a".repeat(4001)).is_err());
}

#[test]
fn source_and_memory_requests_use_distinct_fields() {
    let make = |kind, title: &str, description: &str, body: &str| {
        payload(kind, &Value::Null, json!({}), title, description, body)
    };
    assert!(make(Kind::Website, "", "file:///local", "").is_err());
    assert_eq!(
        make(Kind::Website, "", "https://example.com", "").unwrap(),
        json!({"kind":"website","url":"https://example.com"})
    );
    assert!(make(Kind::Text, "Note", "", "  ").is_err());
    assert_eq!(
        make(Kind::Text, "Note", "", "Body").unwrap(),
        json!({"kind":"text","title":"Note","text":"Body"})
    );
    assert_eq!(
        make(Kind::Entry, "Note", "Short", "Body").unwrap(),
        json!({"title":"Note","summary":"Short","body":"Body"})
    );
}

#[test]
fn coordinator_no_cap_uses_clear_flag_only_for_existing_budget() {
    let original = json!({"name":"Room","description":"","instructions":"","coordinator_chat_id":"c","coordinator_thread_budget_tokens":50000});
    let mut options = defaults(&original);
    options["coordinator_thread_budget_tokens"] = json!(0);
    let patch = payload(Kind::Space, &original, options, "Room", "", "").unwrap();
    assert_eq!(patch, json!({"clear_coordinator_thread_budget":true}));
    let new = payload(
        Kind::Space,
        &Value::Null,
        defaults(&Value::Null),
        "Room",
        "",
        "",
    )
    .unwrap();
    assert!(new.get("coordinator_thread_budget_tokens").is_none());
    assert!(new.get("clear_coordinator_thread_budget").is_none());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn only_space_detail_defaults_to_all_chats(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(gpui::size(gpui::px(1100.), gpui::px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.restore_space(Some("work".into()), w, cx);
            assert_eq!(s.space_view.filter, "All chats");
            s.restore_space(None, w, cx);
            assert_eq!(s.space_view.filter, "All");
        });
        gpui_component::Root::new(ws, w, cx)
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn primary_spaces_returns_to_selected_tab_and_query(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.show_spaces(Some("designs".into()), w, cx);
            s.load_space_tab(Some("designs".into()), Tasks, w, cx);
            s.space_view
                .search
                .update(cx, |q, cx| q.set_value("review", w, cx));
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    for id in ["section-Home", "section-Spaces"] {
        ui.run_until_parked();
        let b = ui.debug_bounds(id).unwrap();
        ui.simulate_click(b.center(), Default::default());
    }
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert_eq!(s.nav.current(), SPACES);
            assert_eq!(s.space_view.id.as_deref(), Some("designs"));
            assert!(s.space_view.tab == Tasks);
            assert_eq!(s.space_view.search.read(cx).value().as_ref(), "review");
            s.show_spaces(None, w, cx);
            assert!(s.space_view.id.is_none() && s.space_view.search.read(cx).value().is_empty());
        })
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn overview_shares_the_chat_draft_and_sends_in_the_selected_space(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, drafts) = cx.update(crate::live::space_fixture);
    let mut view = None;
    let handle = cx.open_window(size(px(1504.), px(857.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.show_spaces(Some("work".into()), w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let work = drafts.try_recv().unwrap();
    let bounds = ui.debug_bounds("composer").unwrap();
    assert!(bounds.size.width > px(1080.));
    let draft = ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let draft = s.composer_page();
            s.pages[draft]
                .editor
                .update(cx, |e, cx| e.set_value("Review the release", w, cx));
            s.load_space_tab(Some("work".into()), Chats, w, cx);
            draft
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert_eq!(s.composer_page(), draft);
            s.show_spaces(Some("home".into()), w, cx);
            assert_eq!(s.composer_page(), SPACES);
        })
    });
    ui.run_until_parked();
    let home = drafts.try_recv().unwrap();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert!(
                s.pages[s.composer_page()]
                    .editor
                    .read(cx)
                    .value()
                    .is_empty()
            );
            s.show_spaces(Some("work".into()), w, cx);
        })
    });
    ui.run_until_parked();
    assert!(work.is_empty() && home.is_empty() && drafts.is_empty());
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert_eq!(s.composer_page(), draft);
            s.pages[draft].editor.update(cx, |e, cx| e.focus(w, cx));
        })
    });
    ui.simulate_keystrokes("enter");
    ui.run_until_parked();
    let crate::live::Intent::Send { text, options, .. } = work.try_recv().unwrap() else {
        panic!("Expected a message");
    };
    assert_eq!(text, "Review the release");
    assert_eq!(options.space.as_deref(), Some("work"));
    assert!(home.is_empty() && work.is_empty());
    ui.read(|cx| {
        let s = ws.read(cx);
        assert_eq!(s.nav.current(), draft);
        assert!(!s.is_inline_draft(draft));
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn settings_manage_opens_only_the_requested_space_after_loading(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (client, _drafts) = cx.update(crate::live::space_fixture);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(840.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.hub_open("/settings/spaces?space=work", w, cx);
            assert!(s.space_view.form.is_none());
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            assert!(s.space_view.form.is_some());
            assert_eq!(s.space_view.get("space")["id"], "work");
            s.manage_space("home".into(), w, cx);
            s.space_repositories("work".into(), w, cx);
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        let v = &ws.read(cx).space_view;
        assert!(v.form.is_none());
        assert!(v.tab == SharedContext);
        assert_eq!(v.get("space")["id"], "work");
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn in_progress_rows_keep_one_height_and_open_their_chat(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let chat = |id: &str, title: &str, preview: &str| {
        serde_json::json!({
            "id": id, "title": title, "state": "running", "preview": preview,
            "persona": {"id": "judy", "name": "Judy"}, "space": {"id": "work"},
            "last_message_at": "2026-12-22T00:00:00Z"
        })
    };
    let long = "I've updated the doc as one suggestion and withdrawn the earlier one so they don't conflict. ".repeat(6);
    let chats = vec![
        chat("long", "Find harness web-search bug chat", &long),
        chat("short", "Improving Vesper Chat UX", "Done."),
    ];
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(900.)), |w, cx| {
        let rows = chats.clone();
        let (client, _) = crate::live::space_fixture_with(cx, move |path| match path {
            "/api/v1/chat-spaces/work" => serde_json::json!({"id":"work","name":"Work"}),
            _ => serde_json::json!({
                "spaces": [{"id":"work","name":"Work"}],
                "chats": rows.clone(),
                "items": [], "branches": [], "tasks": [], "proposals": [], "result-pins": []
            }),
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            ws.register_row(chats[1].clone(), false, w, cx);
            ws.show_spaces(Some("work".into()), w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let long = ui.debug_bounds("progress-row-long").expect("long row");
    let short = ui.debug_bounds("progress-row-short").expect("short row");
    // A long preview truncates instead of wrapping the row onto extra lines.
    assert!((long.size.height - short.size.height).abs() <= px(1.));
    assert_eq!(long.size.width, short.size.width);
    ui.simulate_click(short.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = ws.read(cx);
        assert_eq!(s.pages[s.nav.current()].existing.as_deref(), Some("short"));
    });
}
