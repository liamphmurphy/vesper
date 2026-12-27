use super::*;

fn click(ui: &mut VisualTestContext, name: &'static str) {
    let bounds = ui
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("Missing {name}"));
    ui.simulate_click(bounds.center(), Default::default());
    ui.run_until_parked();
}

fn open(ui: &mut VisualTestContext, ws: &Entity<Workspace>, href: &str) {
    ui.update(|w, cx| ws.update(cx, |s, cx| s.hub_open(href, w, cx)));
    ui.run_until_parked();
}

fn window(
    cx: &mut TestAppContext,
    mut respond: impl FnMut(Method, &str) -> Value + 'static,
) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(840.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            s.client = Some(crate::live::settings_fixture(cx, move |method, path, _| {
                respond(method, path)
            }));
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    (
        view.unwrap(),
        VisualTestContext::from_window(handle.into(), cx),
    )
}

#[gpui::test]
fn search_links_keep_the_requested_persona_and_memory(cx: &mut TestAppContext) {
    let (ws, mut ui) = window(cx, |method, path| {
        assert_eq!(method, Method::GET);
        match path {
            "/api/v1/personas" => {
                json!({"personas":[{"id":"first","name":"First","is_default":true},{"id":"second","name":"Second"}]})
            }
            "/api/v1/memories?limit=100" => json!({"memories":[]}),
            "/api/v1/memories/older" => {
                json!({"id":"older","title":"Outside the first page","summary":"Test"})
            }
            "/api/v1/chat-models" | "/api/v1/search/source-settings" => json!([]),
            "/api/v1/memories/insights?status=open" => json!({"insights":[]}),
            _ => panic!("Unexpected {path}"),
        }
    });
    open(&mut ui, &ws, "/settings/personas");
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.hub
                .tools
                .prefs
                .search
                .update(cx, |e, cx| e.set_value("First", w, cx))
        })
    });
    open(&mut ui, &ws, "/settings?section=personas&persona=second");
    ui.read(|cx| {
        let p = &ws.read(cx).hub.tools.prefs;
        assert_eq!(p.personal.persona, "second");
        assert!(p.search.read(cx).value().is_empty());
    });
    assert!(ui.debug_bounds("hub-Edit persona…").is_some());
    open(&mut ui, &ws, "/customization?who=removed");
    assert!(ui.debug_bounds("hub-Edit persona…").is_none());
    for href in [
        "/settings/memory?focus=older",
        "/settings?section=memory&id=older",
    ] {
        open(&mut ui, &ws, href);
        ui.read(|cx| assert_eq!(ws.read(cx).pref_tab(), 1));
        assert!(ui.debug_bounds("hub-Edit").is_some());
        click(&mut ui, "hub-‹ All saved memories");
        assert!(ui.debug_bounds("hub-Edit").is_none());
    }
}

#[gpui::test]
fn integration_links_select_the_right_record_before_requesting_login(cx: &mut TestAppContext) {
    let (ws, mut ui) = window(cx, |method, path| match (method, path) {
        (Method::GET, "/api/v1/api-secrets") => json!({"key_configured":true,"secrets":[
            {"id":"other","name":"Other","kind":"oauth"},{"id":"wanted","name":"Wanted","kind":"oauth"}]}),
        (Method::GET, "/api/v1/connectors") => {
            json!({"connectors":[{"id":"remote","name":"Example","auth_kind":"oauth","status":"needs_sign_in","last_error":"Expired"}]})
        }
        (
            Method::GET,
            "/api/v1/secrets"
            | "/api/v1/chat-spaces"
            | "/api/v1/personas"
            | "/api/v1/desktop-plugins/hosts",
        ) => json!({}),
        (Method::POST, "/api/v1/api-secrets/wanted/sign-in") => {
            json!({"secret":{"id":"wanted"},"authorize_url":"https://example.org/login"})
        }
        (Method::POST, "/api/v1/connectors/remote/authorize") => {
            json!({"connector":{"id":"remote"},"authorize_url":"https://example.org/authorize"})
        }
        _ => panic!("Unexpected {path}"),
    });
    for href in [
        "/settings?section=secrets&tab=api&secret=wanted",
        "/settings?section=connectors",
    ] {
        open(&mut ui, &ws, href);
        assert!(ui.debug_bounds("hub-+  Add credential…").is_none());
        click(&mut ui, "hub-Sign in…");
        assert!(ui.debug_bounds("hub-Open sign-in page").is_some());
        click(&mut ui, "hub-Refresh connection");
        ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
    }
}

#[gpui::test]
fn run_history_and_media_shortcuts_override_previous_tabs(cx: &mut TestAppContext) {
    let (ws, mut ui) = window(cx, |method, path| {
        assert_eq!(method, Method::GET);
        match path {
            "/api/v1/runner/environment?run_id=run-42" => {
                json!({"snapshots":[{"run_id":"run-42","runner_id":"offline","report":{"status":"ready"}}]})
            }
            "/api/v1/runner/environment"
            | "/api/v1/runner/storage"
            | "/api/v1/vm-deps/config"
            | "/api/v1/runner/test-environments"
            | "/api/v1/runner"
            | "/api/v1/chat-models"
            | "/api/v1/chat-spaces"
            | "/api/v1/secrets"
            | "/api/v1/image-engine"
            | "/api/v1/media/providers"
            | "/api/v1/features" => json!({}),
            _ => panic!("Unexpected {path}"),
        }
    });
    open(&mut ui, &ws, "/settings/runner?run_id=run-42");
    ui.read(|cx| {
        let s = ws.read(cx);
        assert_eq!(s.pref_tab(), 2);
        assert_eq!(
            s.hub.data("Run snapshot")["snapshots"][0]["run_id"],
            "run-42"
        );
    });
    click(&mut ui, "hub-‹ Live environments");
    ui.read(|cx| assert!(ws.read(cx).hub.tools.prefs.target.is_none()));
    open(&mut ui, &ws, "/settings#runners");
    ui.read(|cx| assert_eq!(ws.read(cx).pref_tab(), 0));
    open(&mut ui, &ws, "/settings?section=workspace#media");
    ui.read(|cx| assert_eq!(ws.read(cx).pref_tab(), 1));
}

#[gpui::test]
fn library_query_opens_the_requested_item(cx: &mut TestAppContext) {
    let (ws, mut ui) = window(cx, |method, path| {
        assert_eq!(method, Method::GET);
        match path {
            "/api/v1/library/bookmark" => {
                json!({"id":"bookmark","kind":"link","name":"Saved link","url":"https://example.org"})
            }
            _ => json!({"items":[]}),
        }
    });
    open(&mut ui, &ws, "/library?tab=links&item=bookmark");
    ui.read(|cx| {
        let l = &ws.read(cx).hub.library;
        assert_eq!(l.kind, "link");
        assert_eq!(l.detail.as_ref().unwrap()["id"], "bookmark");
    });

    // Select a different item before the linked item's request completes.
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.hub_open("/library?item=bookmark", w, cx);
            s.open_library_item(json!({"id":"newer","kind":"link","name":"Newer"}), w, cx);
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        assert_eq!(
            ws.read(cx).hub.library.detail.as_ref().unwrap()["id"],
            "newer"
        );
    });
}

#[gpui::test]
fn persona_editor_keeps_one_draft_across_focus_and_disclosure(cx: &mut TestAppContext) {
    let (ws, mut ui) = window(cx, |_, path| match path {
        "/api/v1/personas" => json!({"personas":[{
            "id":"robin","name":"Robin","tone":"playful","color":"#8b1e3f",
            "revision":7,"repos":["studio/docs"],"custom_instructions":"Keep this."
        }]}),
        "/api/v1/chat-models" => json!([]),
        _ => panic!("Unexpected {path}"),
    });
    open(&mut ui, &ws, "/settings/personas");
    click(&mut ui, "hub-Edit persona…");
    assert!(ui.debug_bounds("persona-repositories").is_none());
    click(&mut ui, "persona-model-tools");
    assert!(ui.debug_bounds("persona-repositories").is_some());
    click(&mut ui, "persona-model-tools");
    click(&mut ui, "persona-color-1");
    click(&mut ui, "persona-expand");
    assert!(ui.debug_bounds("persona-model-tools").is_none());
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    ui.simulate_input("New instructions");
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.debug_bounds("persona-model-tools").is_some());
    ui.update(|_, cx| {
        ws.update(cx, |s, cx| {
            let form = s.hub.tools.form.as_ref().unwrap();
            assert_eq!(form.line("Color", cx), "#ED8380");
            for (name, editor) in &form.fields {
                if let Editor::Area(input) = editor {
                    let expected = if *name == "Instructions" {
                        "New instructions"
                    } else {
                        "studio/docs"
                    };
                    assert_eq!(input.read(cx).value().as_str(), expected);
                }
            }
        })
    });
    click(&mut ui, "hub-Cancel");
    click(&mut ui, "hub-Edit persona…");
    ui.update(|_, cx| {
        ws.update(cx, |s, cx| {
            assert_eq!(
                s.hub.tools.form.as_ref().unwrap().line("Color", cx),
                "#8b1e3f"
            );
        })
    });
}

#[gpui::test]
fn persona_editor_validates_before_saving_and_preserves_collapsed_defaults(
    cx: &mut TestAppContext,
) {
    let (ws, mut ui) = window(cx, |_, _| json!({}));
    let writes = Rc::new(std::cell::RefCell::new(vec![]));
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let recorded = writes.clone();
            s.client = Some(crate::live::settings_fixture(
                cx,
                move |method, path, body| {
                    if method != Method::GET {
                        recorded.borrow_mut().push((method, path.to_owned(), body));
                    }
                    match path {
                        "/api/v1/chat-models" => crate::live::chat_catalog_fixture(),
                        "/api/v1/personas" => json!({"personas":[]}),
                        _ => json!({}),
                    }
                },
            ));
            s.hub_open("/settings/personas", w, cx);
        })
    });
    ui.run_until_parked();
    for h in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let model = &h["models"][0];
        let effort = model["efforts"][0].as_str().unwrap_or_default();
        let saved = json!({"id":"robin","revision":9,"name":"Robin","tone":"formal","color":"#112233",
            "custom_instructions":"Preserve this.\nAnd this.","repos":["studio/docs","studio/app"],
            "default_harness":h["harness"],"default_model":model["id"],"default_effort":effort});
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.resource_form("personas", saved.clone(), w, cx);
                let f = s.hub.tools.form.as_ref().unwrap();
                f.persona_line("Color")
                    .update(cx, |input, cx| input.set_value("#12", w, cx));
            })
        });
        ui.run_until_parked();
        click(&mut ui, "hub-Save changes");
        assert!(writes.borrow().is_empty());
        ui.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        ui.simulate_input("#ABCDEF");
        ui.run_until_parked();
        click(&mut ui, "hub-Save changes");
        let mut expected = saved;
        expected.as_object_mut().unwrap().remove("id");
        expected["color"] = json!("#ABCDEF");
        assert_eq!(
            writes.borrow_mut().pop().unwrap(),
            (Method::PATCH, "/api/v1/personas/robin".into(), expected)
        );
    }
    ui.update(|w, cx| ws.update(cx, |s, cx| s.resource_form("personas", Value::Null, w, cx)));
    ui.run_until_parked();
    click(&mut ui, "hub-Save");
    assert!(writes.borrow().is_empty());
    ui.simulate_input("New name");
    ui.run_until_parked();
    click(&mut ui, "hub-Save");
    assert_eq!(
        writes.borrow_mut().pop().unwrap(),
        (
            Method::POST,
            "/api/v1/personas".into(),
            json!({"name":"New name","tone":"neutral","color":"#548bff","repos":[]})
        )
    );
}
