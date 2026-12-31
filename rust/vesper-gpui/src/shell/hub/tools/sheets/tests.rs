use super::*;

#[gpui::test]
fn checkpoint_rechecks_scope_and_fork_keeps_the_revision_choice(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let writes = Rc::new(std::cell::RefCell::new(Vec::new()));
    let original = json!({"checkpoint":{"kind":"git_tree","turn_index":2},"files":[{"path":"a.rs"},{"path":"b.rs"}],"patch":"original"});
    let mut changed = original.clone();
    changed["patch"] = json!("new edits");
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            let log = writes.clone();
            s.client = Some(crate::live::settings_fixture(
                cx,
                move |method, path, body| {
                    if method == Method::POST {
                        log.borrow_mut().push((path.to_owned(), body));
                    }
                    if path.ends_with("/preview") {
                        changed.clone()
                    } else {
                        json!({})
                    }
                },
            ));
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    let select = |s: &mut Workspace, i: usize, item: &str| {
        let sh = s.hub.tools.sheet.as_mut().unwrap();
        let Control::Options(_, selected, _) = &mut sh.controls[i].1 else {
            panic!()
        };
        *selected = vec![item.into()];
    };
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.rollback_preview(s.nav.current(), "test".into(), original, w, cx);
            s.submit_sheet(0, w, cx);
            assert!(s.hub.tools.sheet.as_ref().unwrap().error.is_some());
            select(s, 0, "a.rs");
            s.submit_sheet(0, w, cx);
        })
    });
    ui.run_until_parked();
    assert!(writes.borrow().is_empty());
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let sh = s.hub.tools.sheet.as_ref().unwrap();
            assert!(sh.detail.contains("new edits"));
            assert!(matches!(&sh.controls[0].1,Control::Options(_,items,_) if items.is_empty()));
            select(s, 0, "b.rs");
            s.submit_sheet(0, w, cx);
            s.submit_sheet(0, w, cx);
        })
    });
    ui.run_until_parked();
    assert_eq!(
        *writes.borrow(),
        vec![(
            "/api/v1/checkpoints/test/rollback".into(),
            json!({"selected_files":["b.rs"]})
        )]
    );
    for include in [true, false] {
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                s.workflow_fixture("fork", w, cx);
                if !include {
                    select(s, 1, "Conversation only");
                }
                s.submit_sheet(0, w, cx)
            })
        });
        ui.run_until_parked();
        let log = writes.borrow();
        let (path, body) = log.last().unwrap();
        assert_eq!(path, "/api/v1/chats/demo/fork");
        assert_eq!(body["branch_repo"], include);
        assert_eq!(body["message_id"], "message");
    }
}

#[gpui::test]
fn verification_failure_preserves_provider_and_a_late_reply_cannot_replace_a_draft(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            s.client = Some(crate::live::settings_fixture(cx, |method, path, body| {
                assert_eq!(method, Method::POST);
                assert_eq!(path, "/api/v1/harness/codex/verify");
                assert!(body.is_null());
                json!({"ok":false,"error":"Sign in again"})
            }));
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.workflow_fixture("welcome", w, cx);
            let sheet = s.hub.tools.sheet.as_mut().unwrap();
            let Control::Options(_, selected, _) = &mut sheet.controls[0].1 else {
                panic!()
            };
            selected.push("codex".into());
            s.submit_sheet(0, w, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let sheet = s.hub.tools.sheet.as_ref().unwrap();
            assert!(!sheet.busy);
            assert_eq!(sheet.error.as_deref(), Some("Sign in again"));
            assert!(matches!(&sheet.controls[0].1,Control::Options(_,v,_) if v==&["codex"]));
            s.submit_sheet(0, w, cx);
            s.workflow_fixture("fork", w, cx);
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        let sheet = ws.read(cx).hub.tools.sheet.as_ref().unwrap();
        assert_eq!(sheet.title, "Fork conversation");
        assert!(sheet.error.is_none());
        assert!(!sheet.busy);
    });
}

#[gpui::test]
fn wisp_retries_keep_text_and_reuse_the_key_only_for_uncertain_delivery(cx: &mut TestAppContext) {
    let clock = cx.executor();
    cx.update(gpui_component::init);
    let requests = Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            let log = requests.clone();
            s.client = Some(crate::live::documents_fixture_result(
                cx,
                move |method, path, body| {
                    if method == Method::POST {
                        assert_eq!(path, "/api/v1/persona-tasks/draft");
                        log.borrow_mut().push(body);
                        return match log.borrow().len() {
                            1 => Err("Lost response"),
                            2 => Ok(json!({"status":"failed"})),
                            _ => Ok(json!({"id":"draft-1","status":"pending"})),
                        };
                    }
                    if path == "/api/v1/persona-tasks/drafts/draft-1" {
                        return Ok(json!({"status":"ready","character_svg":"owl"}));
                    }
                    Ok(json!({}))
                },
                |_| Vec::new(),
            ));
            s
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            let sheet = Sheet::new("Character", "").area("Description", "Purple owl", w, cx);
            s.wisp_prompt(sheet, Some("chat-1".into()), w, cx, |s, v, _, cx| {
                assert_eq!(v["character_svg"], "owl");
                s.close_sheet(cx);
            });
        })
    });
    for _ in 0..3 {
        ui.update(|w, cx| {
            ws.update(cx, |s, cx| {
                let sh = s.hub.tools.sheet.as_ref().unwrap();
                assert!(!sh.busy);
                let Control::Area(input) = &sh.controls[0].1 else {
                    panic!()
                };
                assert_eq!(input.read(cx).value().to_string(), "Purple owl");
                s.submit_sheet(0, w, cx);
            })
        });
        ui.run_until_parked();
    }
    let bodies = requests.borrow();
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(bodies[0]["character_for_chat_id"], "chat-1");
    assert_ne!(bodies[1]["request_key"], bodies[2]["request_key"]);
    clock.advance_clock(std::time::Duration::from_secs(1));
    ui.run_until_parked();
    ui.read(|cx| assert!(!ws.read(cx).sheet_open()));
}
