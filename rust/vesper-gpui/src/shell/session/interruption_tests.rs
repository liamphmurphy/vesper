use super::*;
use crate::live::Transcript;
use gpui_component::Root;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use vesper_transport::Method;

// An empty response object represents a failed read for each card kind.
// Return the expected list shapes for a healthy chat with no proposals.
fn empty_lists() -> Value {
    json!({"requests":[], "proposals":[], "jobs":[], "runs":[], "audio":[], "videos":[]})
}

fn click(ui: &mut VisualTestContext, id: &'static str) {
    if matches!(
        id,
        "queue-followup" | "steer-turn" | "interrupt-turn" | "ask-aside"
    ) && ui.debug_bounds("choose-mode").is_some()
    {
        click(ui, "choose-mode");
    }
    let b = ui
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    ui.simulate_click(b.center(), Modifiers::default());
    ui.run_until_parked();
}

#[gpui::test]
fn queue_steer_stop_and_continue_with_each_registered_harness(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (n, entry) in crate::live::chat_catalog_fixture()
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let harness = entry["harness"].as_str().unwrap();
        let (commands, requests) = async_channel::bounded(2);
        let posts = Rc::new(RefCell::new(Vec::new()));
        let collected = posts.clone();
        let mut queued = None;
        let mut reject_stop = true;
        let mut workspace = None;
        let compact = n % 2 == 0;
        let handle = cx.open_window(
            size(px(if compact { 760. } else { 1320. }), px(815.)),
            |w, cx| {
                let client = crate::live::documents_fixture_result(
                    cx,
                    move |method, path, body| {
                        if method == Method::GET {
                            if path.ends_with("/followups") {
                                return Ok(json!({"followups":queued.iter().collect::<Vec<_>>()}));
                            }
                            return Ok(empty_lists());
                        }
                        if path.ends_with("/cancel") && std::mem::take(&mut reject_stop) {
                            return Err("Couldn’t stop");
                        }
                        collected.borrow_mut().push((path.to_owned(), body.clone()));
                        if method == Method::DELETE {
                            assert_eq!(path, "/api/v1/chats/original/followups/id");
                            queued = None;
                        } else if path.ends_with("/followups") {
                            queued = Some(json!({"id":"id","body":body["body"]}));
                            return Ok(queued.clone().unwrap());
                        }
                        Ok(empty_lists())
                    },
                    |_| vec![],
                );
                let view = cx.new(|cx| Workspace::new(w, cx));
                view.update(cx, |ws, cx| {
                    if compact {
                        ws.change_appearance(
                            json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),
                            w,
                            cx,
                        );
                        ws.hub.appearance.contrast = true;
                        ws.hub.appearance.still = true;
                    }
                    ws.models = json!([{"harness":harness,"capabilities":{"steer":true}}]);
                    ws.area = sidebar::Area::Chats;
                    ws.client = Some(client);
                    let d = &mut ws.pages[0];
                    d.space_id = (n >= 2).then(|| "space".to_string());
                    d.page.messages.clear();
                    d.existing = Some("original".into());
                    d.session = Some(Session {
                        commands,
                        busy: true,
                        partial: Some("Partial answer".into()),
                        ..Session::fixture()
                    });
                    d.options.harness = Some(harness.into());
                    d.editor.update(cx, |e, cx| {
                        e.set_value("Review 🪐", w, cx);
                        e.focus(w, cx)
                    });
                });
                workspace = Some(view.clone());
                Root::new(view, w, cx)
            },
        );
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let editor = ui.read(|cx| view.read(cx).pages[0].editor.clone());
        assert_eq!(ui.debug_bounds("choose-mode").is_some(), n < 2);
        assert_eq!(ui.debug_bounds("steer-turn").is_some(), n >= 2);
        ui.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.set_value("First\nSecond\nThird\nFourth", w, cx)
            })
        });
        ui.run_until_parked();
        let short = ui.debug_bounds("composer").unwrap();
        click(&mut ui, "expand-draft");
        assert!(ui.debug_bounds("composer").unwrap().size.height > short.size.height);
        click(&mut ui, "expand-draft");
        ui.read(|cx| {
            assert_eq!(
                editor.read(cx).value().as_ref(),
                "First\nSecond\nThird\nFourth"
            )
        });
        ui.update(|w, cx| editor.update(cx, |e, cx| e.set_value("Review 🪐", w, cx)));
        ui.run_until_parked();
        let initial = ui.debug_bounds("composer").unwrap();
        ui.simulate_keystrokes("shift-enter");
        ui.run_until_parked();
        assert!(posts.borrow().is_empty());
        ui.update(|w, cx| {
            editor.update(cx, |e, cx| {
                e.set_value("Review 🪐\nCheck tests\nThen report", w, cx)
            })
        });
        ui.run_until_parked();
        assert!(ui.debug_bounds("composer").unwrap().size.height > initial.size.height);
        ui.simulate_keystrokes("enter");
        ui.run_until_parked();
        assert_eq!(posts.borrow().len(), 1, "{harness} Enter must queue");
        assert_eq!(posts.borrow()[0].0, "/api/v1/chats/original/followups");
        assert_eq!(
            posts.borrow()[0].1["body"],
            "Review 🪐\nCheck tests\nThen report"
        );
        ui.update(|w, cx| {
            editor.update(cx, |e, cx| {
                assert!(e.value().is_empty());
                e.set_value("Next draft", w, cx);
                e.set_selected_range(0..4, cx);
            });
        });
        ui.run_until_parked();
        click(&mut ui, "queue-followup");
        assert_eq!(posts.borrow().len(), 1);
        click(&mut ui, "restore-queued-0");
        ui.read(|cx| {
            assert_eq!(
                editor.read(cx).value().as_ref(),
                "Review 🪐\nCheck tests\nThen report\nNext draft"
            );
            assert_eq!(editor.read(cx).selected_value().as_ref(), "Next");
        });
        click(&mut ui, "steer-turn");
        assert!(ui.debug_bounds("running-model").is_some());
        assert_eq!(posts.borrow().len(), 2, "choosing a mode must not send");
        click(&mut ui, "composer-send");
        assert!(ui.debug_bounds("steer-receipt").is_some());
        assert_eq!(posts.borrow()[2].0, "/api/v1/chats/original/steer");
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                let d = &mut ws.pages[0];
                d.options.files.push("private.md".into());
                d.options.context_refs.push(json!({"id":"next"}));
                editor.update(cx, |e, cx| e.set_value("Private draft", w, cx));
                cx.notify();
            })
        });
        ui.run_until_parked();
        click(&mut ui, "steer-turn");
        click(&mut ui, "queue-followup");
        assert_eq!(posts.borrow().len(), 3);
        click(&mut ui, "stop-turn");
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            assert!(!d.interruptions.stopping());
            assert_eq!(
                d.session.as_ref().unwrap().partial.as_deref(),
                Some("Partial answer")
            );
            assert!(d.notice.as_deref().unwrap().contains("Couldn’t stop"));
        });
        if compact {
            click(&mut ui, "stop-turn");
            click(&mut ui, "stop-turn");
        }
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                if !compact {
                    // The SSE settlement can win the race with the cancel POST.
                    ws.intervene(0, "cancel", w, cx);
                }
                ws.receive(0, Update::Settled(Transcript::default(), None), w, cx)
            })
        });
        ui.run_until_parked();
        ui.read(|cx| {
            assert_eq!(
                view.read(cx).pages[0].stopped_text(),
                Some("Partial answer")
            )
        });
        assert_eq!(posts.borrow().len(), 4);
        assert_eq!(posts.borrow()[3].0, "/api/v1/chats/original/cancel");
        assert!(posts.borrow()[3].1.is_null());
        click(&mut ui, "continue-reply");
        let Intent::Send { text, options, .. } = requests.try_recv().unwrap() else {
            panic!("expected continuation")
        };
        assert_eq!(text, "Continue from where you stopped.");
        assert_eq!(options.harness.as_deref(), Some(harness));
        assert!(options.files.is_empty() && options.context_refs.is_empty());
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                ws.receive(0, Update::Accepted(text, false, None), w, cx)
            })
        });
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            assert_eq!(d.options.files.len(), 1);
            assert_eq!(d.options.context_refs.len(), 1);
            assert_eq!(editor.read(cx).value().as_ref(), "Private draft");
        });

        // A queued send needs confirmation during a turn. It must never pick
        // up the files or context refs of the in-progress draft.
        ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                ws.pages[0].followups = vec![json!({"id":"id","body":"Earlier text"})];
                ws.models = json!([{"harness":harness,"capabilities":{"steer":false}}]);
                cx.notify();
            })
        });
        ui.run_until_parked();
        click(&mut ui, "send-queued-0");
        assert!(requests.is_empty());
        click(&mut ui, "send-queued-0");
        let Intent::Send { text, options, .. } = requests.try_recv().unwrap() else {
            panic!("expected queued text")
        };
        assert_eq!(text, "Earlier text");
        assert!(options.files.is_empty() && options.context_refs.is_empty());
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                ws.receive(0, Update::Accepted(text, false, None), w, cx)
            })
        });
        ui.run_until_parked();
        click(&mut ui, "steer-turn");
        click(&mut ui, "composer-send");
        assert!(requests.is_empty());
        ui.read(|cx| assert!(view.read(cx).mode_issue(0).unwrap().contains("unavailable")));
        click(&mut ui, "interrupt-turn");
        ui.read(|cx| {
            assert_eq!(
                view.read(cx).pages[0].mode,
                composer::Mode::Interrupt,
                "{harness}"
            )
        });
        assert!(requests.is_empty());
        click(&mut ui, "composer-send");
        let Intent::Send {
            text,
            options,
            delivery,
            ..
        } = requests.try_recv().unwrap()
        else {
            panic!("expected interrupt")
        };
        assert_eq!(text, "Private draft");
        assert_eq!(options.files.len(), 1);
        assert_eq!(options.context_refs.len(), 1);
        assert!(delivery.is_some() && requests.is_empty());
    }
}

#[gpui::test]
fn cached_switch_keeps_selection_and_routes_late_queue_results_to_original_chat(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let mut other = 0;
    let handle = cx.open_window(size(px(1180.), px(778.)), |w, cx| {
        let client = crate::live::documents_fixture_result(
            cx,
            |method, path, _| {
                if method == Method::POST && path.ends_with("/followups") {
                    assert_eq!(path, "/api/v1/chats/first/followups");
                    return Ok(json!({"id":"id","body":"Queued"}));
                }
                if method == Method::DELETE {
                    return Err("Already sent");
                }
                if path.ends_with("/followups") {
                    return Ok(json!({"followups":[{"id":"id","body":"Queued"}]}));
                }
                Ok(empty_lists())
            },
            |_| vec![],
        );
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            ws.client = Some(client);
            other = Workspace::new_chat(&mut ws.pages, w, cx);
            for (i, id) in [(0, "first"), (other, "second")] {
                let d = &mut ws.pages[i];
                d.existing = Some(id.into());
                d.session = Some(Session {
                    busy: i == 0,
                    ..Session::fixture()
                });
                d.page.messages.clear();
                for j in 0..300 {
                    d.page.post(&format!("{id} {j}"));
                }
                d.editor.update(cx, |e, cx| {
                    e.set_value(if i == 0 { "Queued" } else { "Other draft" }, w, cx)
                });
            }
            ws.pages[0].scroll.scroll_to_top_of_item(83);
            ws.focus_document(w, cx);
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let anchor = ui.read(|cx| view.read(cx).pages[0].scroll.state.logical_scroll_top());
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.intervene(0, "followups", w, cx);
            let d = &mut ws.pages[0];
            d.editor.update(cx, |e, cx| {
                e.set_value("New text", w, cx);
                e.set_selected_range_with_direction(0..3, true, cx);
            });
            d.options.files.push("next.md".into());
            ws.navigate_to(other, true, w, cx);
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        let d = &view.read(cx).pages[other];
        assert_eq!(d.editor.read(cx).value().as_ref(), "Other draft");
        assert!(d.editor.focus_handle(cx).is_focused(w));
    });
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.nav.select(0);
            ws.focus_document(w, cx);
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("body-83").is_some());
    ui.update(|w, cx| {
        let d = &view.read(cx).pages[0];
        assert!(d.editor.focus_handle(cx).is_focused(w));
        assert_eq!(d.editor.read(cx).selected_value().as_ref(), "New");
        assert!(d.editor.read(cx).is_selection_reversed());
        assert_eq!(d.options.files.len(), 1);
        assert_eq!(d.scroll.state.logical_scroll_top(), anchor);
    });
    click(&mut ui, "restore-queued-0");
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert_eq!(d.editor.read(cx).value().as_ref(), "New text");
        assert!(d.notice.as_deref().unwrap().contains("Already sent"));
    });
}
