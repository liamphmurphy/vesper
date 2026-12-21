use super::*;
use crate::live::{Attachment, Transcript};
use gpui_component::Root;
use serde_json::json;

#[gpui::test]
fn instant_send_retries_only_missing_files_and_keeps_the_next_draft(cx: &mut TestAppContext) {
    check_delivery_layout(cx, 1280., "dark", "default");
}

#[gpui::test]
fn compact_recovery_actions_remain_reachable_at_large_text(cx: &mut TestAppContext) {
    check_delivery_layout(cx, 760., "light", "xxxlarge");
}

fn check_delivery_layout(cx: &mut TestAppContext, width: f32, mode: &str, text_size: &str) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let (commands, requests) = async_channel::bounded(1);
    let handle = cx.open_window(size(px(width), px(740.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            ws.change_appearance(
                json!({"appearance":{"mode":mode,"textSize":text_size}}),
                w,
                cx,
            );
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.session = Some(Session {
                commands,
                ..Session::fixture()
            });
            d.page.messages.clear();
            d.options.harness = Some("antigravity".into());
            d.options.files = vec!["one.csv".into(), "two.md".into()];
            d.editor
                .update(cx, |e, cx| e.set_value("Inspect both", w, cx));
            ws.send(w, cx);
            let d = &mut ws.pages[0];
            assert!(d.editor.read(cx).value().is_empty() && d.options.files.is_empty());
            assert!(d.outgoing.is_some() && d.page.messages.is_empty());
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    // The transport has not consumed a single command.
    assert!(ui.debug_bounds("outgoing-message").is_some());
    let Intent::Send { options, .. } = requests.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(options.files.len(), 2);
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.receive(0, Update::Uploaded("receipt-one".into()), w, cx);
            ws.receive(
                0,
                Update::Uploading {
                    index: 1,
                    bytes: 5,
                    total: 10,
                },
                w,
                cx,
            );
            ws.receive(0, Update::Failed("Attachment upload failed"), w, cx);
            let d = &mut ws.pages[0];
            d.editor
                .update(cx, |e, cx| e.set_value("Inspect both", w, cx));
            d.options.harness = Some("codex".into());
            d.options.files.push(Attachment::from("followup.txt"));
            d.options.context_refs.push(json!({"id":"next"}));
        })
    });
    ui.run_until_parked();
    if text_size == "xxxlarge" {
        ui.read(|cx| assert_eq!(view.read(cx).interface_scale, 1.75));
    }
    let composer = ui.debug_bounds("composer").unwrap();
    let retry = ui.debug_bounds("retry-send").unwrap();
    let edit = ui.debug_bounds("edit-unsent").unwrap();
    assert!(!retry.intersects(&edit));
    for button in [retry, edit] {
        assert!(button.top() >= px(0.) && button.bottom() <= composer.top());
        assert!(button.left() >= px(0.) && button.right() <= px(width));
    }
    for key in ["edit-unsent", "cancel-unsent-edit", "retry-send"] {
        let bounds = ui
            .debug_bounds(key)
            .unwrap_or_else(|| panic!("missing {key}"));
        ui.simulate_click(bounds.center(), Modifiers::default());
        ui.run_until_parked();
        if key == "edit-unsent" {
            ui.read(|cx| assert_eq!(view.read(cx).pages[0].options.files.len(), 2));
        }
    }
    let Intent::Send {
        options,
        delivery: Some(delivery),
        ..
    } = requests.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(options.harness.as_deref(), Some("antigravity"));
    assert_eq!(delivery.uploaded, ["receipt-one"]);
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.receive(0, Update::Uploaded("receipt-two".into()), w, cx);
            ws.receive(0, Update::Posting, w, cx);
            ws.receive(
                0,
                Update::Accepted("Inspect both".into(), false, None),
                w,
                cx,
            );
            let d = &ws.pages[0];
            assert_eq!(d.editor.read(cx).value().as_ref(), "Inspect both");
            assert_eq!(d.options.files[0].name(), "followup.txt");
            assert_eq!(d.options.harness.as_deref(), Some("codex"));
            assert_eq!(d.options.context_refs.len(), 1);
            assert_eq!(d.page.messages.len(), 1);
            ws.receive(0, Update::Settled(transcript(11), None), w, cx);
            assert!(ws.pages[0].outgoing.is_none());
            assert_eq!(ws.pages[0].page.messages.len(), 1);
        })
    });
    assert!(requests.is_empty());
}

fn transcript(seq: u64) -> Transcript {
    Transcript::parse(
        &json!({"messages":[{"id":"msg","seq":seq,"role":"user","body_md":"Inspect both"}]}),
    )
    .unwrap()
}

#[gpui::test]
fn lost_acknowledgement_checks_history_before_allowing_a_retry(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(700.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            let (commands, requests) = async_channel::bounded(1);
            ws.pages[0].session = Some(Session {
                commands,
                ..Session::fixture()
            });
            ws.pages[0].existing = Some("chat".into());
            ws.receive(0, Update::Settled(transcript(10), None), w, cx);
            for seq in [10, 11] {
                if seq == 10 {
                    ws.pages[0]
                        .editor
                        .update(cx, |e, cx| e.set_value("Inspect both", w, cx));
                    ws.send(w, cx);
                } else {
                    ws.pages[0].retry_unsent(cx);
                }
                assert!(matches!(requests.try_recv(), Ok(Intent::Send { .. })));
                ws.receive(0, Update::Posting, w, cx);
                ws.receive(0, Update::Failed("Request timed out"), w, cx);
                ws.pages[0].retry_unsent(cx);
                let Ok(Intent::Check(id)) = requests.try_recv() else {
                    panic!("missing receipt lookup")
                };
                ws.receive(0, Update::Receipt(id, seq == 11), w, cx);
                ws.receive(0, Update::Settled(transcript(seq), None), w, cx);
                assert_eq!(ws.pages[0].outgoing.is_none(), seq == 11);
                assert!(requests.is_empty());
            }
        });
        Root::new(view, w, cx)
    });
}

#[gpui::test]
fn cancel_upload_targets_the_outgoing_file_and_keeps_the_follow_up(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (commands, requests) = async_channel::bounded(1);
    let mut workspace = None;
    let handle = cx.open_window(size(px(760.), px(740.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            d.session = Some(Session {
                commands,
                ..Session::fixture()
            });
            d.options.files = vec!["first.csv".into()];
            d.editor.update(cx, |e, cx| e.set_value("First", w, cx));
            ws.send(w, cx);
            ws.receive(
                0,
                Update::Uploading {
                    index: 0,
                    bytes: 50,
                    total: 100,
                },
                w,
                cx,
            );
            ws.pages[0]
                .editor
                .update(cx, |e, cx| e.set_value("Next", w, cx));
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let Intent::Send {
        delivery: Some(delivery),
        ..
    } = requests.try_recv().unwrap()
    else {
        panic!()
    };
    let bounds = ui.debug_bounds("cancel-upload").unwrap();
    ui.simulate_click(bounds.center(), Modifiers::default());
    ui.run_until_parked();
    assert_eq!(delivery.cancel.try_recv(), Ok(()));
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.receive(0, Update::Failed("Upload canceled"), w, cx);
            assert_eq!(ws.pages[0].editor.read(cx).value().as_ref(), "Next");
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("retry-send").is_some());
    assert!(requests.is_empty());
}

#[gpui::test]
fn github_push_retry_confirms_in_the_original_chat_without_losing_a_draft(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let (commands, requests) = async_channel::bounded(1);
    let reason = "refusing to allow an OAuth App to create or update workflow `.github/workflows/ci.yml` without `workflow` scope";
    let handle = cx.open_window(size(px(760.), px(825.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            ws.reference(true,w,cx);
            let d = &mut ws.pages[0];
            d.session = Some(Session { commands, ..Session::fixture() });
            d.pushes = vec![json!({"message_id":"reply","id":"failed-1","state":"failed","error":reason,
                "repository":"https://github.com/example/desktop.git","branch":"fix/ci","gate_report":{"status":"running"}})];
            d.editor.update(cx, |e,cx| e.set_value("Unrelated draft",w,cx));
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let click = |ui: &mut VisualTestContext, button: &'static str| {
        let b = ui
            .debug_bounds(button)
            .unwrap_or_else(|| panic!("Missing {button}"));
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    };
    click(&mut ui, "push-copy-error");
    ui.update(|_, cx| {
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(reason)
        )
    });
    click(&mut ui, "push-reconnect");
    assert!(ui.debug_bounds("hub-Continue to GitHub").is_some());
    click(&mut ui, "hub-Close");
    click(&mut ui, "push-retry");
    click(&mut ui, "hub-Send retry request");
    assert!(requests.is_empty());
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let d = &mut ws.pages[0];
            assert_eq!(d.editor.read(cx).value().as_ref(), "Unrelated draft");
            d.editor.update(cx, |e, cx| e.set_value("", w, cx));
            d.existing = Some("other".into());
        })
    });
    click(&mut ui, "hub-Send retry request");
    assert!(requests.is_empty());
    ui.update(|_, cx| view.update(cx, |ws, _| ws.pages[0].existing = Some("fixture".into())));
    click(&mut ui, "hub-Send retry request");
    let Intent::Send { text, options, .. } = requests.try_recv().unwrap() else {
        panic!()
    };
    assert!(text.contains("fix/ci") && text.contains("example/desktop"));
    assert!(!text.contains(reason));
    assert!(options.files.is_empty() && requests.is_empty());
}

#[gpui::test]
fn retry_rechecks_the_target_and_keeps_an_unrelated_draft_on_every_harness(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    for h in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = h["harness"].as_str().unwrap();
        let mut view = None;
        let (commands, requests) = async_channel::unbounded();
        let handle = cx.open_window(size(px(760.), px(940.)), |w, cx| {
            let v = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.hub.appearance.still = true;
                let d = &mut ws.pages[0];
                d.session = Some(Session {
                    commands,
                    ..Session::fixture()
                });
                d.options.harness = Some(harness.into());
                d.options.files.push("later.md".into());
                d.options
                    .context_refs
                    .push(json!({"type":"page","id":"private"}));
                d.options.research = true;
                d.editor
                    .update(cx, |e, cx| e.set_value("Draft for later", w, cx));
                ws
            });
            view = Some(v.clone());
            Root::new(v, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let b = ui.debug_bounds("reply-retry").unwrap();
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                assert!(ws.sheet_open());
                ws.pages[0].items[1].id = "new".into();
                ws.submit_sheet(0, w, cx);
                assert!(requests.is_empty());
                ws.close_sheet(cx);
                ws.ask_retry(0, w, cx);
                ws.submit_sheet(0, w, cx);
                ws.ask_retry(0, w, cx);
                assert!(!ws.sheet_open());
                let d = &ws.pages[0];
                let Intent::Send {
                    options,
                    text,
                    edit: true,
                    ..
                } = requests.try_recv().unwrap()
                else {
                    panic!()
                };
                assert_eq!(text, d.items[0].body_md);
                assert_eq!(options.harness.as_deref(), Some(harness));
                assert!(
                    options.files.is_empty()
                        && options.context_refs.is_empty()
                        && !options.research
                );
                assert_eq!(d.editor.read(cx).value().as_ref(), "Draft for later");
                assert_eq!(
                    (
                        d.options.files.len(),
                        d.options.context_refs.len(),
                        d.options.research
                    ),
                    (1, 1, true)
                );
                assert!(requests.is_empty());
            })
        });
    }
}

#[gpui::test]
fn retry_rechecks_the_entire_reply_chain(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(1000.), px(800.)), |w, cx| {
        let (commands, requests) = async_channel::unbounded();
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            let d = &mut ws.pages[0];
            d.session = Some(Session {
                commands,
                ..Session::fixture()
            });
            let mut answer = d.items[1].clone();
            answer.id = "answer2".into();
            answer.body_md = "second reply".into();
            d.items.push(answer);
            d.page.messages.push(crate::model::Message {
                author: "Other persona".into(),
                body: "Second reply".into(),
            });
            d.meta.push(json!({"id":"answer2","role":"assistant"}));
            ws
        });
        ws.update(cx, |s, cx| {
            s.ask_retry(0, w, cx);
            assert!(s.sheet_open());
            let d = &mut s.pages[0];
            d.items[2].body_md = "replacement under same id".into();
            s.submit_sheet(0, w, cx);
            let sent = requests.try_recv().is_ok();

            assert!(!sent);
        });
        Root::new(ws, w, cx)
    });
    let _ = handle;
}
#[gpui::test]
fn unrelated_history_never_confirms_a_send(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for harness in ["claude-code", "codex", "antigravity", "local"] {
        for gap in [false, true] {
            cx.open_window(size(px(960.),px(730.)),|w,cx|{
                let ws=cx.new(|cx| Workspace::new(w,cx));
                ws.update(cx,|s,cx|{
                    let (commands,requests)=async_channel::bounded(3);
                    s.pages[0].session=Some(Session{commands,..Session::fixture()});
                    s.pages[0].existing=Some("chat".into());
                    s.receive(0,Update::Settled(transcript(10),None),w,cx);
                    s.pages[0].options.harness=Some(harness.into());
                    s.pages[0].options.files=vec!["report.csv".into()];
                    s.pages[0].editor.update(cx,|e,cx|e.set_value("Review the file",w,cx));
                    s.send(w,cx);
                    let Ok(Intent::Send{delivery:Some(sent),..})=requests.try_recv() else {panic!("missing send")};
                    s.receive(0,Update::Uploaded("own-upload".into()),w,cx);
                    s.receive(0,Update::Posting,w,cx);
                    s.receive(0,Update::Failed("Request timed out"),w,cx);
                    let messages=if gap {
                        (100..300).map(|i|json!({"id":format!("reply{i}"),"seq":i,"role":"assistant","body_md":"Other turn"})).collect::<Vec<_>>()
                    }else{
                        vec![json!({"id":"other","seq":11,"role":"user","body_md":"Review the file","attachments":[{"id":"other-upload","name":"other.csv"}]})]
                    };
                    let history=||Transcript::parse(&json!({"messages":messages,"has_more":gap})).unwrap();
                    s.receive(0,Update::Settled(history(),None),w,cx);
                    let saved=s.pages[0].outgoing.as_ref().unwrap().snapshot(true).unwrap();
                    let disk=serde_json::to_vec(&saved).unwrap();
                    s.pages[0].outgoing=Some(outgoing::Outgoing::restored(serde_json::from_slice(&disk).unwrap()));
                    s.pages[0].editor.update(cx,|e,cx|e.set_value("New draft",w,cx));
                    s.pages[0].retry_unsent(cx);
                    let Ok(Intent::Check(key))=requests.try_recv() else{panic!("missing receipt check")};
                    assert_eq!(key,sent.id);
                    s.receive(0,Update::Receipt(key,gap),w,cx);
                    s.receive(0,Update::Settled(history(),None),w,cx);
                    let doc=&mut s.pages[0];
                    assert_eq!(doc.outgoing.is_none(),gap);
                    assert_eq!(doc.editor.read(cx).value().as_ref(),"New draft");
                    if !gap {doc.edit_unsent(w,cx);assert!(doc.editing_unsent());}
                    assert!(requests.is_empty());
                });
                Root::new(ws,w,cx)
            });
        }
    }
}

#[gpui::test]
fn excerpts_survive_a_failed_delivery_and_are_sent_just_once(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(760.), px(740.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            let (commands, requests) = async_channel::bounded(1);
            let d = &mut ws.pages[0];
            d.session = Some(Session {
                commands,
                ..Session::fixture()
            });
            d.options
                .context_refs
                .push(json!({"kind":"page","id":"one"}));
            assert!(d.add_excerpt("Reading", "18 °C"));
            assert!(d.add_excerpt("Reading", "18 °C"));
            d.editor.update(cx, |e, cx| e.set_value("Why?", w, cx));
            ws.send(w, cx);
            for attempt in 0..2 {
                let Ok(Intent::Send { text, options, .. }) = requests.try_recv() else {
                    panic!()
                };
                assert_eq!(text, "Why?\n\n> 18 °C");
                assert_eq!(options.context_refs, [json!({"kind":"page","id":"one"})]);
                if attempt == 0 {
                    ws.receive(0, Update::Failed("Offline"), w, cx);
                    ws.pages[0].retry_unsent(cx);
                }
            }
        });
        Root::new(view, w, cx)
    });
}
