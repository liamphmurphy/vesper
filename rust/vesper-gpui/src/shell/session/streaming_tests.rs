use super::*;
use crate::live::Transcript;
use gpui_component::Root;
use serde_json::json;
use vesper_client_store::chat_stream::stream_store::CsDeltaInput;

#[gpui::test]
fn recover_partial_reply_without_resending_for_every_harness(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let (commands, requests) = async_channel::bounded(1);
        let mut workspace = None;
        let handle = cx.open_window(size(px(760.), px(840.)), |w, cx| {
            let view = cx.new(|cx| Workspace::new(w, cx));
            view.update(cx, |ws, cx| {
                ws.change_appearance(
                    json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),
                    w,
                    cx,
                );
                ws.hub.appearance.still = true;
                ws.hub.appearance.contrast = true;
                let d = &mut ws.pages[0];
                d.session = Some(Session {
                    commands,
                    timing: Some(ReplyTiming::start()),
                    busy: true,
                    ..Session::fixture()
                });
                d.existing = Some("chat".into());
                d.page.messages.clear();
                d.options.harness = Some(harness.into());
                d.editor
                    .update(cx, |e, cx| e.set_value("Next question", w, cx));
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let delta = |seq, chunk: &str| {
            Update::Text(CsDeltaInput {
                chat_id: "chat".into(),
                run_id: "run".into(),
                turn_id: "turn".into(),
                seq,
                delta: chunk.into(),
                reset: seq == 1,
                done: false,
            })
        };
        let send = |ui: &mut VisualTestContext, update| {
            ui.update(|w, cx| view.update(cx, |ws, cx| ws.receive(0, update, w, cx)));
            ui.run_until_parked();
        };
        let started = std::time::Instant::now();
        send(&mut ui, delta(1, "Hello"));
        assert!(ui.debug_bounds("body-0").is_some());
        eprintln!("{harness} first GPUI layout {:?}", started.elapsed());
        ui.read(|cx| {
            let timing = view.read(cx).pages[0]
                .session
                .as_ref()
                .unwrap()
                .timing
                .as_ref()
                .unwrap();
            assert!(timing.first_delta.get().is_some());
            assert!(
                timing.painted.get(),
                "{harness} must paint the partial response while still busy"
            );
        });
        send(&mut ui, delta(2, " world"));
        send(&mut ui, Update::Connection(false));
        assert!(ui.debug_bounds("reply-recovery").is_some());
        send(&mut ui, Update::Connection(true));
        assert!(requests.is_empty());
        send(&mut ui, Update::Failed("Disconnected"));
        let retry = ui.debug_bounds("reconnect-reply").unwrap();
        assert!(!retry.intersects(&ui.debug_bounds("composer").unwrap()));
        ui.simulate_click(retry.center(), Modifiers::default());
        assert!(matches!(requests.try_recv(), Ok(Intent::Refresh)));
        send(
            &mut ui,
            Update::Settled(
                Transcript {
                    active_run: Some("run".into()),
                    ..Transcript::default()
                },
                None,
            ),
        );
        send(&mut ui, delta(2, " world"));
        send(&mut ui, delta(3, "!"));
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            let session = d.session.as_ref().unwrap();
            assert_eq!(session.partial.as_deref(), Some("Hello world!"));
            assert!(session.busy && !session.interrupted());
        });
        let transcript=Transcript::parse(&json!({"messages":[{"id":"answer","seq":1,"role":"assistant","body_md":"Hello world!"}]})).unwrap();
        send(&mut ui, Update::Settled(transcript, None));
        ui.read(|cx| {
            let d = &view.read(cx).pages[0];
            assert!(d.session.as_ref().unwrap().ready());
            assert_eq!(d.editor.read(cx).value().as_str(), "Next question");
            assert_eq!(d.page.messages.len(), 1);
            assert_eq!(d.page.messages[0].body, "Hello world!");
        });
        assert!(requests.is_empty());
        assert!(ui.debug_bounds("reply-recovery").is_none());
    }
}

#[gpui::test]
fn closing_a_chart_preserves_the_readers_position_and_tail_following(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            let d = &mut ws.pages[0];
            d.existing = Some("chat".into());
            d.page.messages.clear();
            for _ in 0..50 {
                d.page.post("A prior message");
            }
            d.session = Some(Session {
                busy: true,
                ..Session::fixture()
            });
            d.scroll.scroll_to_bottom();
            ws
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let scroll = ui.read(|cx| view.read(cx).pages[0].scroll.clone());
    let append = |ui: &mut VisualTestContext, seq, chunk: &str| {
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                ws.receive(
                    0,
                    Update::Text(CsDeltaInput {
                        chat_id: "chat".into(),
                        run_id: "run".into(),
                        turn_id: "turn".into(),
                        seq,
                        delta: chunk.into(),
                        reset: seq == 1,
                        done: false,
                    }),
                    w,
                    cx,
                )
            })
        });
        ui.run_until_parked();
    };
    append(&mut ui, 1, "**Launch times**\n\n~~~chart\n");
    append(
        &mut ui,
        2,
        r#"{"type":"line","categories":["1","2"],"series":[{"name":"Cold","values":[2.4,1.6]}]}"#,
    );
    assert!(ui.debug_bounds("pending-visual").is_some());
    assert!(scroll.at_end());
    ui.simulate_event(ScrollEvent {
        position: point(px(590.), px(340.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
        ..Default::default()
    });
    ui.run_until_parked();
    let anchor = scroll.state.logical_scroll_top();
    assert!(!scroll.at_end());
    append(&mut ui, 3, "\n~~~\n\nFaster.");
    assert!(ui.debug_bounds("pending-visual").is_none());
    assert!(ui.debug_bounds("body-50").is_some());
    assert_eq!(scroll.state.logical_scroll_top(), anchor);
    let latest = ui.debug_bounds("chat-latest").unwrap();
    ui.simulate_click(latest.center(), Modifiers::default());
    ui.run_until_parked();
    // A chart inspected while streaming keeps the Data tab when the
    // server replaces the partial reply with its persisted message.
    assert!(ui.debug_bounds("result-resize").is_some());
    let mode = ui.debug_bounds("result-mode").unwrap();
    ui.simulate_click(mode.center(), Modifiers::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("result-resize").is_none());
    append(&mut ui, 4, &"\n\nMore detail.".repeat(24));
    assert!(scroll.at_end());
    let last = scroll.state.bounds_for_item(50).unwrap();
    assert!((last.bottom() - scroll.state.viewport_bounds().bottom()).abs() <= px(1.));
    scroll.scroll_to_top_of_item(50);
    ui.update(|w, _| w.refresh());
    ui.run_until_parked();
    assert!(ui.debug_bounds("result-mode").is_some());
    assert!(ui.debug_bounds("result-resize").is_none());
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let d = &ws.pages[0];
            let mut messages: Vec<_> = d
                .page
                .messages
                .iter()
                .enumerate()
                .map(|(n, m)| {
                    json!({
                        "role":"user","id":format!("id-{n}"),"body_md":m.body
                    })
                })
                .collect();
            messages.push(json!({"role":"assistant","id":"answer","run_id":"run",
                             "body_md":d.session.as_ref().unwrap().partial}));
            let transcript = Transcript::parse(&json!({"messages":messages})).unwrap();
            ws.receive(0, Update::Settled(transcript, None), w, cx);
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("result-mode").is_some());
    assert!(ui.debug_bounds("result-resize").is_none());
    assert_eq!(scroll.state.logical_scroll_top().item_ix, 50);
}

#[gpui::test]
fn live_media_and_mixed_fences_mount_before_settlement_on_every_harness(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let mut workspace = None;
        let artifact = "12345678-1234-4012-8111-123456789012";
        let version = "22222222-1234-4012-8111-123456789012";
        let gets = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = gets.clone();
        let handle = cx.open_window(size(px(1280.), px(1200.)), |w,cx| {
            let view = cx.new(|cx| {
                let mut ws=Workspace::new(w,cx);
                ws.area=sidebar::Area::Chats;
                let d=&mut ws.pages[0];
                d.existing=Some("chat".into());
                d.page.messages.clear();
                d.items.clear();
                d.options.harness=Some(harness.into());
                d.session=Some(Session{busy:true,..Session::fixture()});
                let (client,_)=crate::live::review_fixture_with_image_size(cx,640,480,move |path|{
                    if path == format!("/api/v1/artifacts/{artifact}") {
                        return json!({"type":"mockup","id":artifact,"title":"Review","current_version":{"id":version},
                            "versions":[{"id":version,"label":"v1","review":{"state":"pending"}}]});
                    }
                    assert_eq!(path, "/api/v1/chats/chat/turns/turn/link-previews?plan=true");
                    count.set(count.get()+1);
                    json!({"previews":[{"url":"https://example.org/story","image_url":"/api/v1/link-previews/cover/image"}]})
                });
                ws.client=Some(client);
                ws
            });
            workspace=Some(view.clone());
            Root::new(view,w,cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let append = |ui: &mut VisualTestContext, seq, chunk: &str| {
            ui.update(|w, cx| {
                view.update(cx, |ws, cx| {
                    ws.receive(
                        0,
                        Update::Text(CsDeltaInput {
                            chat_id: "chat".into(),
                            run_id: "run".into(),
                            turn_id: "turn".into(),
                            seq,
                            delta: chunk.into(),
                            reset: seq == 1,
                            done: false,
                        }),
                        w,
                        cx,
                    )
                })
            });
            ui.run_until_parked();
        };
        append(
            &mut ui,
            1,
            "~~~gallery\n{\"items\":[{\"url\":\"https://example.org/story\"}",
        );
        assert!(ui.debug_bounds("pending-photo-0").is_some(), "{harness}");
        assert_eq!(gets.get(), 0);
        append(&mut ui, 2, "]}\n~~");
        append(&mut ui, 3, "~\n\nMore to come");
        assert!(ui.debug_bounds("media-photo-0").is_some(), "{harness}");
        assert_eq!(gets.get(), 1);
        append(
            &mut ui,
            4,
            ".\n\n~~~stats\n[{\"label\":\"Songs\",\"value\":3},",
        );
        assert!(ui.debug_bounds("stat-0").is_some());
        assert!(ui.debug_bounds("media-photo-0").is_some());
        append(
            &mut ui,
            5,
            "{\"label\":\"Albums\",\"value\":2}]\n~~~\n\nContinuing...",
        );
        assert!(ui.debug_bounds("stat-1").is_some());
        assert!(ui.debug_bounds("pending-visual").is_none());
        append(
            &mut ui,
            6,
            "\n\n~~~app\n<div>Test</div>\n~~~\n\nStill going",
        );
        assert!(ui.debug_bounds("pending-app").is_some());
        let card = json!({"artifact_id":artifact,"version_id":version});
        append(
            &mut ui,
            7,
            &format!("\n\n~~~mockup\n{card}\n~~~\n\nHere is the design."),
        );
        assert!(ui.debug_bounds("mockup-sheet").is_some());
        assert!(ui.debug_bounds("mockup-approve").is_none());
        assert_eq!(
            gets.get(),
            1,
            "later prose, stats and apps reuse the same preview"
        );
        assert!(ui.read(|cx| view.read(cx).pages[0].session.as_ref().unwrap().busy));
    }
}

#[gpui::test]
fn biography_replies_never_fetch_or_show_an_automatic_photo_for_every_harness(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let mut workspace = None;
        let paths = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let seen = paths.clone();
        let handle=cx.open_window(size(px(1280.),px(920.)),|w,cx|{
            let view=cx.new(|cx|{
                let mut ws=Workspace::new(w,cx);
                ws.area=sidebar::Area::Chats;
                let d=&mut ws.pages[0];
                d.existing=Some("chat".into());
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                d.space_id=None;
                d.options.harness=Some(harness.into());
                d.session=Some(Session{busy:true,..Session::fixture()});
                // Cited pages have preview images: the retired topic strip
                // would have shown them above the reply.
                let (client,_)=crate::live::review_fixture_with_image_size(cx,640,960,move|path|{
                    seen.borrow_mut().push(path.to_owned());
                    if path.contains("subject-photo") {
                        return json!({"photo":{"title":"Florence Pugh","image_url":"/api/v1/link-previews/portrait/image",
                            "credit":{"author":"Test","license":"CC BY 4.0","source":"https://commons.wikimedia.org/wiki/File:Portrait.jpg","license_url":"https://creativecommons.org/licenses/by/4.0/"}}});
                    }
                    json!({"previews":[{"url":"https://en.wikipedia.org/wiki/Florence_Pugh","title":"Florence Pugh","site":"Wikipedia","image_url":"/api/v1/link-previews/wiki/image"}]})
                });
                ws.client=Some(client);
                ws
            });
            workspace=Some(view.clone());
            Root::new(view,w,cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        let deliver = |ui: &mut VisualTestContext, update| {
            ui.update(|w, cx| view.update(cx, |ws, cx| ws.receive(0, update, w, cx)));
            ui.run_until_parked();
        };
        let automatic = |ui: &mut VisualTestContext| {
            [
                "subject-profile",
                "topic-images-strip",
                "topic-image-tile-0",
                "media-photo-0",
            ]
            .into_iter()
            .find(|key| ui.debug_bounds(key).is_some())
        };
        let q = "Tell me about Florence Pugh";
        let receipt = json!({"role":"user","id":"question","body_md":q,"run_id":"run"});
        deliver(
            &mut ui,
            Update::Accepted(
                q.into(),
                false,
                vesper_app_core::api::parse_chat_message(&receipt),
            ),
        );
        assert_eq!(automatic(&mut ui), None, "{harness}");
        let body = "**Florence Pugh** is an English actress.";
        for (seq, delta) in [
            (1, body),
            (
                2,
                "\n\nSee [Wikipedia](https://en.wikipedia.org/wiki/Florence_Pugh).",
            ),
        ] {
            deliver(
                &mut ui,
                Update::Text(CsDeltaInput {
                    chat_id: "chat".into(),
                    run_id: "run".into(),
                    turn_id: "turn".into(),
                    seq,
                    delta: delta.into(),
                    reset: seq == 1,
                    done: false,
                }),
            );
            assert_eq!(automatic(&mut ui), None, "{harness}");
        }
        let saved=Transcript::parse(&json!({"messages":[receipt,{"role":"assistant","id":"reply","body_md":format!("{body}\n\nSee [Wikipedia](https://en.wikipedia.org/wiki/Florence_Pugh)."),"run_id":"run"}]})).unwrap();
        deliver(&mut ui, Update::Settled(saved, None));
        assert!(
            ui.read(|cx| view.read(cx).pages[0].page.messages.len()) == 2,
            "{harness}"
        );
        assert_eq!(automatic(&mut ui), None, "{harness}");
        let paths = paths.borrow();
        assert!(
            paths.iter().all(|p| !p.contains("subject-photo")),
            "{harness}: {paths:?}"
        );
    }
}

#[gpui::test]
fn returning_to_a_finished_reply_offers_its_start_and_preserves_the_draft(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle = cx.open_window(size(px(760.), px(740.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            ws.area = sidebar::Area::Chats;
            let d = &mut ws.pages[0];
            d.existing = Some("chat".into());
            d.session = Some(Session {
                busy: true,
                partial_run: Some("run".into()),
                ..Session::fixture()
            });
            d.mode = composer::Mode::Steer;
            d.editor.update(cx, |e, cx| e.set_value("Keep this", w, cx));
            ws.nav.select(1);
            ws.receive(
                0,
                Update::Settled(
                    Transcript {
                        active_run: Some("run".into()),
                        ..Default::default()
                    },
                    None,
                ),
                w,
                cx,
            );
            assert_eq!(ws.pages[0].mode, composer::Mode::Steer);
            let transcript = Transcript::parse(&json!({"messages":[
                {"id":"q","role":"user","body_md":"Question"},
                {"id":"a","role":"assistant","body_md":"A new paragraph.\n\n".repeat(55)}
            ]}))
            .unwrap();
            ws.receive(0, Update::Settled(transcript, None), w, cx);
            assert_eq!(ws.pages[0].resume_reply.as_deref(), Some("a"));
            ws.nav.select(0);
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let button = ui.debug_bounds("chat-resume").unwrap();
    ui.simulate_click(button.center(), Modifiers::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("chat-resume").is_none());
    ui.read(|cx| {
        let d = &workspace.as_ref().unwrap().read(cx).pages[0];
        assert_eq!(d.scroll.state.logical_scroll_top().item_ix, 1);
        assert_eq!(d.editor.read(cx).value().as_str(), "Keep this");
        assert!(d.resume_reply.is_none());
    });
}

// A reply that opens with a line, calls a tool and answers with a picture, a
// footnote and suggested follow-ups, as harnesses stream it. The server
// stores the opening as its own message and strips the follow-ups fence.
// Settling must leave the answer where it was, with the same picture and
// without a blank frame.
#[gpui::test]
fn settling_a_streamed_reply_keeps_its_text_and_pictures_in_place(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    // Personal chats put the avatar beside the name; Space chats give it a column.
    for space in [None, Some("space")] {
        let mut workspace = None;
        let fetches = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let seen = fetches.clone();
        let preview = json!({"previews":[{"url":"https://example.org/story",
            "image_url":"/api/v1/link-previews/cover/image"}]});
        let handle = cx.open_window(size(px(1280.), px(1200.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.area = sidebar::Area::Chats;
                let d = &mut ws.pages[0];
                d.existing = Some("chat".into());
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                d.space_id = space.map(Into::into);
                d.session = Some(Session {
                    busy: true,
                    ..Session::fixture()
                });
                let (client, _) =
                    crate::live::review_fixture_with_image_size(cx, 640, 480, move |path| {
                        if path.contains("link-previews") {
                            seen.borrow_mut().push(path.to_owned());
                        }
                        preview.clone()
                    });
                ws.client = Some(client);
                ws
            });
            workspace = Some(view.clone());
            Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        let deliver = |ui: &mut VisualTestContext, update| {
            ui.update(|w, cx| view.update(cx, |ws, cx| ws.receive(0, update, w, cx)));
            ui.run_until_parked();
        };
        let question =
            json!({"role":"user","id":"question","body_md":"Show me the story","run_id":"run"});
        deliver(
            &mut ui,
            Update::Accepted(
                "Show me the story".into(),
                false,
                vesper_app_core::api::parse_chat_message(&question),
            ),
        );
        let opening = "Let me find the story.";
        // Over 4 KiB with a footnote, so the saved reply can't be split into
        // chunks that parse synchronously.
        let answer = format!(
            "Here it is.[^1]\n\n~~~gallery\n{{\"items\":[{{\"url\":\"https://example.org/story\"}}]}}\n~~~\n\n{}[^1]: From the archive.",
            "The story ran on the front page and was picked up widely.\n\n".repeat(80)
        );
        let followups =
            "\n\n```followups\n- Read more | The full piece | Show me the full piece\n```";
        for (seq, delta, reset) in [
            (1, opening, true),
            (2, "", true),
            (3, answer.as_str(), false),
            (4, followups, false),
        ] {
            deliver(
                &mut ui,
                Update::Text(CsDeltaInput {
                    chat_id: "chat".into(),
                    run_id: "run".into(),
                    turn_id: "turn".into(),
                    seq,
                    delta: delta.into(),
                    reset,
                    done: false,
                }),
            );
        }
        // Read from the start of the reply, as someone scrolled up would.
        let scroll = ui.read(|cx| view.read(cx).pages[0].scroll.clone());
        scroll.scroll_to_top_of_item(1);
        ui.update(|w, _| w.refresh());
        ui.run_until_parked();
        let live = ui.debug_bounds("body-1").unwrap();
        // What it wrote before the tool reads on the rail, above the answer.
        let live_note = ui
            .debug_bounds("note-1-0")
            .expect("the opening is the step's note");
        assert!(live_note.bottom() <= live.top());
        assert!(ui.debug_bounds("media-photo-0").is_some());
        assert_eq!(fetches.borrow().len(), 1, "{:?}", fetches.borrow());

        let saved = Transcript::parse(&json!({"messages":[
            question,
            {"role":"assistant","id":"opening","body_md":opening,"run_id":"run","turn_seq":1},
            {"role":"assistant","id":"answer","body_md":answer,"run_id":"run","turn_seq":1},
        ]}))
        .unwrap();
        // The first frame after settlement, before any background parse lands.
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                ws.receive(0, Update::Settled(saved, None), w, cx)
            })
        });
        let first = ui
            .debug_bounds("body-2")
            .expect("the saved answer is on screen");
        // The saved opening folds into the answer's rail, where it already was.
        let note = ui
            .debug_bounds("note-2-0")
            .expect("the saved opening stays a note");
        assert!(
            (note.origin.y - live_note.origin.y).abs() <= px(1.),
            "{space:?}: the note jumped from {live_note:?} to {note:?}"
        );
        assert!(
            (first.origin.y - live.origin.y).abs() <= px(1.),
            "{space:?}: the answer jumped from y {:?} to {:?}",
            live.origin.y,
            first.origin.y
        );
        assert!(
            first.size.height >= live.size.height * 0.9,
            "{space:?}: the saved answer painted blank: {first:?} after {live:?}"
        );
        assert_eq!(
            first.origin.x, live.origin.x,
            "{space:?}: the answer moved sideways"
        );
        assert_eq!(
            first.size.width, live.size.width,
            "{space:?}: the answer re-wrapped"
        );
        assert!(
            ui.debug_bounds("media-photo-0").is_some(),
            "{space:?}: the picture left"
        );
        ui.run_until_parked();
        assert!(ui.debug_bounds("media-photo-0").is_some());
        // Nothing settles in after the first frame: the answer stays put.
        ui.update(|w, _| w.refresh());
        ui.run_until_parked();
        let rest = ui.debug_bounds("body-2").unwrap();
        assert!(
            (rest.origin.y - live.origin.y).abs() <= px(1.),
            "{space:?}: the answer moved after it settled: {rest:?}"
        );
        // The saved row refreshes its links but reuses the raster on screen, so
        // the picture doesn't fade in again.
        assert_eq!(
            ui.read(|cx| view.read(cx).media.previews.image_count()),
            1,
            "{space:?}: {:?}",
            fetches.borrow()
        );
    }
}

#[gpui::test]
fn tool_start_reset_keeps_the_draft_mounted(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let (commands, _requests) = async_channel::bounded(1);
    let mut workspace = None;
    let handle = cx.open_window(size(px(760.), px(840.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, _| {
            let d = &mut ws.pages[0];
            d.session = Some(Session {
                commands,
                busy: true,
                ..Session::fixture()
            });
            d.existing = Some("chat".into());
            d.page.messages.clear();
        });
        workspace = Some(view.clone());
        Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let send = |ui: &mut VisualTestContext, seq, chunk: &str, reset| {
        let update = Update::Text(CsDeltaInput {
            chat_id: "chat".into(),
            run_id: "run".into(),
            turn_id: "turn".into(),
            seq,
            delta: chunk.into(),
            reset,
            done: false,
        });
        ui.update(|w, cx| view.update(cx, |ws, cx| ws.receive(0, update, w, cx)));
        ui.run_until_parked();
    };
    let partial = |ui: &mut VisualTestContext| {
        ui.read(|cx| {
            view.read(cx).pages[0]
                .session
                .as_ref()
                .unwrap()
                .partial
                .clone()
        })
    };
    send(&mut ui, 1, "Let me check.", true);
    assert!(ui.debug_bounds("body-0").is_some());
    // A tool start arrives as an empty reset that closes the segment.
    send(&mut ui, 2, "", true);
    assert!(
        ui.debug_bounds("body-0").is_some(),
        "the draft must stay mounted while a tool runs"
    );
    assert_eq!(partial(&mut ui).as_deref(), Some("Let me check.\n\n"));
    // What it wrote before the tool moves to the rail as the step's note.
    assert!(ui.debug_bounds("note-0-0").is_some());
    // The empty new segment means a tool is running, not that text is streaming.
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let a = &mut ws.pages[0].activity;
            assert!(
                !a.streaming,
                "the orbit must not show writing while a tool runs"
            );
            a.sample_log(true);
            assert!(a.tool_running());
            cx.notify();
        })
    });
    ui.run_until_parked();
    // Once the run reports its notes, they hold the rail, with the running step under them.
    assert!(ui.debug_bounds("note-0-0").is_some());
    assert!(ui.debug_bounds("step-5").is_some());
    send(&mut ui, 3, "Found it.", false);
    assert_eq!(
        partial(&mut ui).as_deref(),
        Some("Let me check.\n\nFound it.")
    );
    ui.read(|cx| assert!(view.read(cx).pages[0].activity.streaming));
}
