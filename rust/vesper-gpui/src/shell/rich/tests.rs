use super::*;

#[test]
fn links_require_an_explicit_web_origin() {
    for url in [
        "https://example.org/a%20b?q=1",
        "http://[::1]:8080/path",
        "HTTPS://example.org",
    ] {
        assert!(safe_link(url), "{url}");
    }
    for url in [
        "javascript:alert(1)",
        "file:///tmp/a",
        "data:image/svg+xml,xx",
        "//example.org",
        "https:///foo",
        "https://",
        "https://a:b@example.org",
        "https://a\\b",
        "https://example.org\n",
        "https://a:99999",
        "https://a/\u{202e}txt",
    ] {
        assert!(!safe_link(url), "{url}");
    }
}

#[test]
fn code_group_cannot_break_out_of_nested_code() {
    let sample = "a\n```\n![x](file:///tmp/a)\n````";
    let text = controls::fenced(sample, Some("rust\nlink"));
    assert_eq!(text, format!("`````\n{sample}\n`````"));
    assert_eq!(controls::fenced("π", Some("c++")), "```c++\nπ\n```");
}

#[test]
fn partial_fences_are_only_stabilized_while_streaming() {
    let partial = "Text\n\n```chart\n{\"type\":\"bar\"";
    let (text, pending) = prepare(partial, true);
    assert_eq!(text, "Text");
    assert_eq!(pending.unwrap().kind, "chart");
    assert_eq!(prepare(partial, false), (partial.to_string(), None));
    assert_eq!(
        prepare("```rust\nlet x = 1;", true).0,
        "```rust\nlet x = 1;\n```"
    );
    assert!(
        !prepare("Text\n```followups\n- hidden", true)
            .0
            .contains("hidden")
    );
}

#[test]
fn briefing_named_accents_and_hex_are_literal() {
    for (token, color) in [
        ("indigo", 0x6366f1),
        ("blue", 0x2684ff),
        ("purple", 0xa855f7),
        ("amber", 0xf59e0b),
        ("teal", 0x14b8a6),
        ("#B3A5FF", 0xb3a5ff),
    ] {
        assert_eq!(briefing::accent(Some(token)), color);
    }
}

#[test]
fn briefing_prefers_explicit_artwork_and_only_accepts_local_content_routes() {
    use serde_json::json;
    let url = "https://example.org/grounding-api-redirect/abc";
    let image = "https://example.org/cover.png";
    let page = "/api/v1/link-previews/page/image";
    let cover = "/api/v1/link-previews/cover/image";
    let mut previews =
        json!({"previews":[{"url":url,"image_url":page},{"url":image,"image_url":cover}]});
    let mut story = interactive::briefing::parse_rb_briefing(
        json!({"headline":"News","url":url,"image":image}).to_string(),
    )
    .unwrap()
    .items
    .remove(0);
    assert_eq!(
        briefing::picture(&story, &previews, &[]).as_deref(),
        Some(cover)
    );
    story.image = None;
    assert_eq!(
        briefing::picture(&story, &previews, &[]).as_deref(),
        Some(page)
    );
    for bad in ["/api/v1/link-previews/../image", "/api/v1/secrets", image] {
        previews["previews"][0]["image_url"] = json!(bad);
        assert_eq!(briefing::picture(&story, &previews, &[]), None);
    }
    story.image = Some("attachment:known".into());
    assert_eq!(briefing::picture(&story, &previews, &[]), None);
    let meta = [json!({"attachments":[{"id":"known"}]})];
    assert_eq!(
        briefing::picture(&story, &previews, &meta).as_deref(),
        Some("/api/v1/chat-attachments/known/content")
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn briefing_switches_featured_story_and_grid_shows_both(cx: &mut TestAppContext) {
    struct Fixture(Arc<card::Card>);
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(card::View(self.0.clone(), None))
        }
    }
    cx.update(gpui_component::init);
    for (tag, layout) in [("briefing", "hero"), ("hero", "grid")] {
        let raw = serde_json::json!({
            "layout": layout,
            "items": [
                {"headline": "First", "icon": "cpu"},
                {"headline": "Second", "icon": "sparkles"}
            ]
        })
        .to_string();
        let card = Arc::new(card::parse(tag, None, &raw).unwrap());
        let handle = cx.open_window(size(px(640.), px(720.)), |w, cx| {
            let view = cx.new(|_| Fixture(card));
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let first = visual.debug_bounds("briefing-card-0").unwrap();
        if layout == "grid" {
            assert!(visual.debug_bounds("briefing-tab-1").is_none());
            assert!(visual.debug_bounds("briefing-card-1").unwrap().left() >= first.right());
        } else {
            assert!(visual.debug_bounds("briefing-card-1").is_none());
            let second = visual.debug_bounds("briefing-tab-1").unwrap();
            visual.simulate_click(second.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("briefing-card-0").is_none());
            assert!(visual.debug_bounds("briefing-card-1").is_some());
        }
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn media_cards_load_the_assistant_message_preview(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (kind, content, photo) in [
        (
            "briefing",
            r#"{"headline":"Story","url":"https://example.org/story"}"#,
            "briefing-photo-0",
        ),
        (
            "product",
            r#"{"items":[{"name":"Story","url":"https://example.org/story"}]}"#,
            "media-photo-0",
        ),
        (
            "gallery",
            r#"{"items":[{"image":"https://example.org/story"}]}"#,
            "media-photo-0",
        ),
        (
            "recommend",
            "https://example.org/story\nRead this story.",
            "media-photo-0",
        ),
    ] {
        let handle = cx.open_window(size(px(950.), px(930.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                let doc = &mut ws.pages[0];
                let body = format!("```{kind}\n{content}\n```");
                let body = body.as_str();
                doc.page.messages[1].body = body.into();
                doc.items[1].body_md = body.into();
                doc.meta[1]["body_md"] = body.into();
                let (client, _) = crate::live::review_fixture_with(cx, |path| {
                    assert_eq!(path, "/api/v1/chat-messages/reply/link-previews?plan=true");
                    serde_json::json!({"previews": [{
                        "url": "https://example.org/story",
                        "image_url": "/api/v1/link-previews/cover/image"
                    }]})
                });
                ws.client = Some(client);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds(photo).is_some(), "{kind}");
        assert!(visual.debug_bounds("briefing-tab-0").is_none());
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn product_svg_fallback_renders_only_when_no_real_photo_loads(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let svg = "<svg viewBox='0 0 240 160'><rect x='40' y='30' width='160' height='100' rx='12' fill='#7aa2f7'/></svg>";
    let body = format!(
        "```product\n{}\n```",
        serde_json::json!({
            "title": "CPUs",
            "items": [
                {
                    "name": "Has Photo",
                    "url": "https://example.org/with-photo",
                    "svg": svg
                },
                {
                    "name": "Missing Photo",
                    "url": "https://example.org/no-photo",
                    "svg": svg
                },
                {
                    "name": "No Media",
                    "url": "https://example.org/empty"
                }
            ]
        })
    );
    let handle = cx.open_window(size(px(950.), px(930.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            doc.page.messages[1].body = body.clone();
            doc.items[1].body_md = body.clone();
            doc.meta[1]["body_md"] = body.clone().into();
            let (client, _) = crate::live::review_fixture_with(cx, |path| {
                assert_eq!(path, "/api/v1/chat-messages/reply/link-previews?plan=true");
                serde_json::json!({"previews": [
                    {
                        "url": "https://example.org/with-photo",
                        "image_url": "/api/v1/link-previews/cover/image"
                    },
                    {
                        "url": "https://example.org/no-photo"
                    },
                    {
                        "url": "https://example.org/empty"
                    }
                ]})
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("media-photo-0").is_some());
    assert!(visual.debug_bounds("media-svg-0").is_none());
    assert!(visual.debug_bounds("media-photo-1").is_none());
    assert!(visual.debug_bounds("media-svg-1").is_some());
    assert!(visual.debug_bounds("media-photo-2").is_none());
    assert!(visual.debug_bounds("media-svg-2").is_none());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn product_columns_compare_and_gallery_fullscreen_follow_real_clicks(cx: &mut TestAppContext) {
    struct Fixture(Arc<card::Card>);
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(720.)).child(card::View(self.0.clone(), None))
        }
    }
    cx.update(gpui_component::init);
    let raw = serde_json::json!({"title":"Equipment","items":(0..3).map(|i|serde_json::json!({
        "image":format!("https://example.org/{i}"), "name":format!("Lens {i}"), "specs":["Weight: 90 g","Travel"]
    })).collect::<Vec<_>>()});
    for kind in ["product", "gallery"] {
        let card = Arc::new(card::parse(kind, None, &raw.to_string()).unwrap());
        let handle = cx.open_window(size(px(960.), px(840.)), |w, cx| {
            let view = cx.new(|_| Fixture(card));
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        if kind == "product" {
            let first = ui.debug_bounds("product-0").unwrap();
            let last = ui.debug_bounds("product-2").unwrap();
            assert_eq!(first.top(), last.top());
            assert!(last.right() <= px(720.) && last.left() > first.right());
            for (mode, visible) in [("product-mode-1", true), ("product-mode-0", false)] {
                let tab = ui.debug_bounds(mode).unwrap();
                ui.simulate_click(tab.center(), Default::default());
                ui.run_until_parked();
                assert_eq!(ui.debug_bounds("spec-0-1").is_some(), visible);
            }
        } else {
            // Three photos sit three across in one shared frame.
            let first = ui.debug_bounds("frame-0").unwrap();
            let thumb = ui.debug_bounds("frame-2").unwrap();
            assert_eq!(first.size, thumb.size);
            assert_eq!(first.top(), thumb.top());
            assert!(thumb.left() > first.right());
            assert!(ui.debug_bounds("gallery-mode").is_none());
            assert!(ui.debug_bounds("gallery-count-3").is_some());
            for (target, visible) in [
                ("frame-2", "gallery-photo-2"),
                ("gallery-next", "gallery-photo-0"),
                ("card-fullscreen", "frame-2"),
            ] {
                let button = ui.debug_bounds(target).unwrap();
                ui.simulate_click(button.center(), Default::default());
                ui.run_until_parked();
                assert!(ui.debug_bounds(visible).is_some(), "{visible}");
                if target == "frame-2" {
                    assert!(ui.debug_bounds("card-overlay").is_some());
                    assert!(ui.debug_bounds("gallery-placeholder").is_some());
                    assert!(ui.debug_bounds("gallery-original").is_some());
                    assert!(ui.debug_bounds("viewer-zoom").is_none());
                }
            }
            assert_eq!(ui.debug_bounds("frame-2"), Some(thumb));
            let origin = ui.update(|w, cx| {
                w.blur(cx);
                w.focus_next(cx);
                w.draw(cx).clear(cx);
                w.focused(cx).expect("first gallery button")
            });
            let keystroke = Keystroke::parse("enter").unwrap();
            ui.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            ui.simulate_event(KeyUpEvent { keystroke });
            ui.run_until_parked();
            assert!(ui.debug_bounds("gallery-fullscreen").is_some());
            ui.simulate_keystrokes("escape");
            ui.run_until_parked();
            ui.update(|w, _| assert!(origin.is_rendered(w) && origin.is_focused(w)));
        }
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn undo_cancels_tracking_before_the_decision_can_create_a_reminder(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle = cx.open_window(size(px(1120.),px(1000.)),|w,cx|{
        let (client,rx)=crate::live::review_fixture(cx,Value::Null);
        requests=Some(rx);
        let view=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.reference(false,w,cx);
            let doc=&mut ws.pages[0];
            let body="~~~decision\n{\"title\":\"Gallery\",\"options\":[{\"name\":\"Cover\",\"chosen\":true},{\"name\":\"Tiles\"}],\"confidence\":80}\n~~~";
            doc.page.messages[1].body=body.into();
            doc.items[1].body_md=body.into();
            doc.meta[1]["body_md"]=body.into();
            ws.client=Some(client);
            ws
        });
        gpui_component::Root::new(view,w,cx)
    });
    let requests = requests.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    for (button, wait) in [
        ("track-decision", 1),
        ("undo-decision", 8),
        ("track-decision", 8),
    ] {
        assert!(requests.is_empty());
        let button = visual
            .debug_bounds(button)
            .unwrap_or_else(|| panic!("missing {button}"));
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        visual
            .cx
            .executor()
            .advance_clock(std::time::Duration::from_secs(wait));
        visual.run_until_parked();
    }
    let (path, body) = requests.try_recv().unwrap();
    assert_eq!(path, "/api/v1/war-room/decisions");
    assert_eq!(body["chosen_option"], "Cover");
    assert!(requests.is_empty());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn gallery_bookmark_and_inbox_capture_use_the_clicked_message(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (body, control, path) in [
        (
            "~~~product\n{\"items\":[{\"name\":\"Lens\",\"url\":\"https://example.org/lens\"}]}\n~~~",
            "product-bookmark-0",
            "/api/v1/library/links",
        ),
        (
            r#"~~~gallery
{"items":[{"caption":"Wide","url":"https://example.org/wide"},{"caption":"Lens","image":"https://example.org/photo","url":"https://example.org/lens"}]}
~~~"#,
            "gallery-save",
            "/api/v1/library/links",
        ),
        (
            "Before the ferry\n\n- [x] Charge both batteries\n- [ ] Pack a rain cover",
            "capture-task-1",
            "/api/v1/knowledge/capture",
        ),
    ] {
        let mut requests = None;
        let handle = cx.open_window(size(px(940.), px(1200.)), |w, cx| {
            let (client, rx) = crate::live::review_fixture(cx, Value::Null);
            requests = Some(rx);
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                let doc = &mut ws.pages[0];
                doc.page.messages[1].body = body.into();
                doc.items[1].body_md = body.into();
                doc.meta[1]["body_md"] = body.into();
                ws.client = Some(client);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let requests = requests.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(requests.is_empty());
        if control == "gallery-save" {
            assert!(visual.debug_bounds("topic-images-strip").is_none());
            let second = visual.debug_bounds("frame-1").unwrap();
            visual.simulate_click(second.center(), Default::default());
            visual.run_until_parked();
            assert!(visual.debug_bounds("gallery-source").is_some());
            assert!(visual.debug_bounds("gallery-original").is_some());
        }
        let button = visual
            .debug_bounds(control)
            .unwrap_or_else(|| panic!("missing {control}"));
        visual.simulate_click(button.center(), Default::default());
        visual.run_until_parked();
        let (posted, data) = requests
            .try_recv()
            .unwrap_or_else(|_| panic!("no request for {control}"));
        assert_eq!(posted, path);
        if matches!(control, "product-bookmark-0" | "gallery-save") {
            assert_eq!(
                data,
                serde_json::json!({"message_id":"reply","url":"https://example.org/lens"})
            );
        } else {
            assert_eq!(data["body_md"], "Pack a rain cover");
        }
        assert!(requests.is_empty());
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn reading_blocks_reflow_without_extra_headers(cx: &mut TestAppContext) {
    struct Fixture(Vec<Arc<card::Card>>);
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().children(
                self.0
                    .iter()
                    .enumerate()
                    .map(|(i, c)| div().id(("fixture", i)).child(card::View(c.clone(), None))),
            )
        }
    }
    cx.update(gpui_component::init);
    let cards = [
        ("stats", r#"[{"value":"3","label":"Albums"},{"value":"2","label":"No. 1s"},{"value":"3","label":"Awards"}]"#),
        ("timeline", r#"{"items":[{"at":2017,"label":"Debut"},{"at":2020,"label":"Second album"}]}"#),
    ].into_iter().map(|(kind, raw)| Arc::new(card::parse(kind, None, raw).unwrap())).collect();
    let handle = cx.open_window(size(px(680.), px(700.)), |w, cx| {
        let view = cx.new(|_| Fixture(cards));
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(ui.debug_bounds("result-title").is_none());
    assert_eq!(
        ui.debug_bounds("stat-0").unwrap().top(),
        ui.debug_bounds("stat-2").unwrap().top()
    );
    ui.simulate_resize(size(px(330.), px(700.)));
    ui.run_until_parked();
    for (a, b) in [
        ("stat-0", "stat-1"),
        ("stat-1", "stat-2"),
        ("stat-2", "milestone-0"),
        ("milestone-0", "milestone-1"),
    ] {
        assert!(
            ui.debug_bounds(a).unwrap().bottom() <= ui.debug_bounds(b).unwrap().top(),
            "{a} before {b}"
        );
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn plot_header_wraps_and_modes_retain_the_adjusted_plot(cx: &mut TestAppContext) {
    struct Fixture(Arc<card::Card>);
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(card::View(self.0.clone(), None))
        }
    }
    cx.update(gpui_component::init);
    let raw = r#"{"title":"Cold launch","functions":["a*x"],"parameters":[{"name":"a","min":1,"max":3,"step":1,"value":2}]}"#;
    let card = Arc::new(card::parse("plot", None, raw).unwrap());
    let handle = cx.open_window(size(px(390.), px(840.)), |w, cx| {
        let view = cx.new(|_| Fixture(card));
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    let click = |ui: &mut VisualTestContext, id: &'static str| {
        let b = ui.debug_bounds(id).unwrap();
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
    };
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("result-title").unwrap().bottom()
            <= ui.debug_bounds("result-mode").unwrap().top()
    );
    let height = ui.debug_bounds("inspect-mark").unwrap().size.height;
    click(&mut ui, "plot-increase-0");
    click(&mut ui, "inspect-mark");
    click(&mut ui, "result-resize");
    assert_eq!(
        ui.debug_bounds("card-overlay").unwrap().size,
        size(px(390.), px(840.))
    );
    let pin = ui.debug_bounds("pinned-mark").unwrap();
    assert!(
        ui.debug_bounds("viewer-toolbar").unwrap().bottom()
            >= ui.debug_bounds("result-mode").unwrap().bottom()
    );
    click(&mut ui, "result-mode");
    assert!(ui.debug_bounds("inspect-mark").is_none());
    click(&mut ui, "result-mode");
    assert!(ui.debug_bounds("inspect-mark").unwrap().size.height > height);
    assert_eq!(ui.debug_bounds("pinned-mark").unwrap(), pin);
    assert!(ui.debug_bounds("plot-parameter-0-3").is_some());
    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(ui.debug_bounds("card-overlay").is_none());
    assert_eq!(ui.debug_bounds("inspect-mark").unwrap().size.height, height);
    assert!(ui.debug_bounds("plot-parameter-0-3").is_some());
}

#[test]
fn split_sync_markdown_chunks_keeps_fences_footnotes_and_offsets_intact() {
    let para = "A detailed paragraph about the release plan and verification checks.\n\n";
    let large = (0..120).map(|i| format!("{i}: {para}")).collect::<String>();
    let chunks = split_sync_markdown_chunks(&large, MAX_SYNC_MARKDOWN_BYTES);
    assert!(chunks.len() > 1);
    for (base, chunk) in &chunks {
        assert!(chunk.len() <= MAX_SYNC_MARKDOWN_BYTES);
        assert_eq!(&large[*base..*base + chunk.len()], chunk.as_str());
    }
    let fenced = format!("{large}\n```rust\n{}\n```", "let x = 1;\n".repeat(450));
    let fchunks = split_sync_markdown_chunks(&fenced, MAX_SYNC_MARKDOWN_BYTES);
    assert!(fchunks.iter().any(|(_, c)| c.starts_with("```rust")));
    for (base, chunk) in &fchunks {
        assert_eq!(&fenced[*base..*base + chunk.len()], chunk.as_str());
    }
    let with_footnote = format!("{large}\n[^1]: note");
    assert_eq!(
        split_sync_markdown_chunks(&with_footnote, MAX_SYNC_MARKDOWN_BYTES).len(),
        1
    );
    let with_ref = format!("{large}\n[docs]: https://example.org");
    assert_eq!(
        split_sync_markdown_chunks(&with_ref, MAX_SYNC_MARKDOWN_BYTES).len(),
        1
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn stored_photos_open_fit_zoom_pan_and_restore_the_inline_strip(cx: &mut TestAppContext) {
    let mut visual = stored_photos_in_window(cx, 950.);
    let tile = visual.debug_bounds("topic-image-tile-0").unwrap();
    assert!(visual.debug_bounds("gallery-count-4").is_some());
    visual.simulate_click(tile.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.debug_bounds("topic-images-fullscreen").is_some());
    let stage = visual.debug_bounds("gallery-photo-0").unwrap();
    let fit = visual.debug_bounds("gallery-image").unwrap();
    assert!(fit.size.width <= stage.size.width + px(1.));
    assert!(fit.size.height <= stage.size.height + px(1.));
    assert!((fit.size.width / fit.size.height - 4. / 3.).abs() < 0.01);

    let zoom = visual.debug_bounds("viewer-zoom-in").unwrap();
    visual.simulate_click(zoom.center(), Default::default());
    visual.run_until_parked();
    let enlarged = visual.debug_bounds("gallery-image").unwrap();
    assert!(enlarged.size.width > fit.size.width);
    let from = stage.center();
    let to = from + point(px(30.), px(30.));
    visual.simulate_mouse_down(from, MouseButton::Left, Default::default());
    visual.simulate_mouse_move(to, MouseButton::Left, Default::default());
    visual.simulate_mouse_up(to, MouseButton::Left, Default::default());
    visual.run_until_parked();
    assert_ne!(
        visual.debug_bounds("gallery-image").unwrap().origin,
        enlarged.origin
    );

    // Left from the first photo wraps around to the last.
    visual.simulate_keystrokes("left");
    visual.run_until_parked();
    assert!(visual.debug_bounds("gallery-photo-3").is_some());
    assert_eq!(visual.debug_bounds("gallery-image").unwrap().size, fit.size);
    visual.simulate_keystrokes("right");
    visual.run_until_parked();
    assert!(visual.debug_bounds("gallery-photo-0").is_some());
    visual.simulate_keystrokes("escape");
    visual.run_until_parked();
    assert!(visual.debug_bounds("card-overlay").is_none());
    assert_eq!(visual.debug_bounds("topic-image-tile-0"), Some(tile));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn stored_photos_keep_outer_edges_aligned_in_compact_and_desktop_panes(cx: &mut TestAppContext) {
    for width in [480., 1280.] {
        let mut visual = stored_photos_in_window(cx, width);
        // Four photos are a 2 × 2 of equal 16:9 tiles with 4 pt gutters.
        let tiles = [
            "topic-image-tile-0",
            "topic-image-tile-1",
            "topic-image-tile-2",
            "topic-image-tile-3",
        ]
        .map(|key| visual.debug_bounds(key).unwrap());
        let [lead, top, bottom, last] = tiles;
        let same = |a: Size<Pixels>, b: Size<Pixels>| {
            (a.width - b.width).abs() <= px(1.) && (a.height - b.height).abs() <= px(1.)
        };
        assert!(tiles.iter().all(|t| same(t.size, lead.size)), "{tiles:?}");
        assert!((lead.size.width / lead.size.height - 16. / 9.).abs() < 0.02);
        assert_eq!(lead.top(), top.top());
        assert_eq!(bottom.top(), last.top());
        assert_eq!(lead.left(), bottom.left());
        assert_eq!(top.right(), last.right());
        assert!((top.left() - lead.right() - px(4.)).abs() <= px(1.));
        assert!((bottom.top() - lead.bottom() - px(4.)).abs() <= px(1.));
        assert!(
            top.right() <= px(width),
            "window={width} lead={lead:?} right={top:?}"
        );
        visual.simulate_click(bottom.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("gallery-photo-2").is_some());
        assert!(visual.debug_bounds("viewer-zoom").is_some());
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert_eq!(visual.debug_bounds("topic-image-tile-2"), Some(bottom));
    }
}

#[cfg(feature = "snapshots")]
fn stored_photos_in_window(cx: &mut TestAppContext, width: f32) -> VisualTestContext {
    cx.update(gpui_component::init);
    let body = "Dua Lipa is a singer and songwriter.\n\nSources:\n1. [Wikipedia](https://en.wikipedia.org/wiki/Dua_Lipa)\n2. [Rolling Stone](https://rollingstone.com/dua)\n3. [Spotify](https://spotify.com/artist/dua)\n4. [Billboard](https://billboard.com/dua)";
    let handle = cx.open_window(size(px(width), px(930.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            doc.page.messages[1].body = body.into();
            doc.items[1].body_md = body.into();
            doc.meta[1]["body_md"] = body.into();
            doc.meta[1]["photos"] = stored_photos(&["wiki", "rs", "sp", "bb"], 640, 480);
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 640, 480, |path| {
                assert!(!path.contains("subject-photo"), "{path}");
                serde_json::json!({"previews": []})
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("topic-images-strip").is_some());
    visual
}

/// A `chat_messages.photos` payload as the retired server pass stored it.
#[cfg(feature = "snapshots")]
fn stored_photos(keys: &[&str], width: u32, height: u32) -> Value {
    serde_json::json!({"v":1,"items":keys.iter().map(|key| serde_json::json!({
        "image_url":format!("/api/v1/link-previews/{key}/image"),
        "page_url":format!("https://example.org/{key}"),
        "width":width,"height":height,"source":"News"
    })).collect::<Vec<_>>()})
}

#[test]
fn bursts_cannot_accumulate_a_whole_word_of_stagger_per_frame() {
    assert_eq!(word_stagger("one two"), Duration::from_millis(18));
    for n in 3..100 {
        let text = "word ".repeat(n);
        assert!(word_stagger(&text) * (n - 1) as u32 <= Duration::from_millis(18));
    }
}

#[gpui::test]
fn first_append_and_motion_changes_preserve_the_rendered_source(cx: &mut TestAppContext) {
    struct Fixture {
        state: Option<Entity<gpui_base::text::TextViewState>>,
        text: String,
    }
    impl Render for Fixture {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let motion = StreamMotion {
                animate: !cx.reduce_motion(),
                previous: self
                    .state
                    .as_ref()
                    .map_or(0, |s| s.read(cx).rendered_text().source().len()),
                changed: None,
            };
            let state = stream_text("sample", 0, &self.text, motion, w, cx);
            self.state = Some(state.clone());
            gpui_component::text::TextView::new(&state)
        }
    }
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(560.), px(400.)), |w, cx| {
        let fixture = cx.new(|_| Fixture {
            state: None,
            text: "## First words".into(),
        });
        view = Some(fixture.clone());
        gpui_component::Root::new(fixture, w, cx)
    });
    let fixture = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for (still, text) in [
        (false, "## First words"),
        (
            true,
            "## First words

More text",
        ),
        (
            false,
            "## First words

More text here",
        ),
    ] {
        ui.update(|_, cx| {
            cx.set_reduce_motion(still);
            fixture.update(cx, |f, cx| {
                f.text = text.into();
                cx.notify();
            });
        });
        ui.run_until_parked();
        ui.update(|_, cx| {
            assert_eq!(
                fixture
                    .read(cx)
                    .state
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .rendered_text()
                    .source(),
                text
            )
        });
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn authored_galleries_render_as_written_whatever_the_question_says(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let url = "https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos";
    let answer = format!(
        "Two premiere looks:\n\n~~~gallery\n{{\"title\":\"Dune: Part Three looks\",\"items\":[{{\"image\":\"https://cdn.example.com/look1.jpg\",\"url\":\"{url}\",\"caption\":\"Custom Valentino\",\"source\":\"W Magazine\"}},{{\"image\":\"https://cdn.example.com/look2.jpg\",\"url\":\"{url}\",\"caption\":\"Archival McQueen\",\"source\":\"Jane Doe / W Magazine\"}}]}}\n~~~\n\n[Source — W Magazine]({url})"
    );
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        // The model decides when a visual helps: a question without visual
        // words never collapses the gallery it chose to author.
        for question in [
            "What was her first movie?",
            "Tell me about Florence Pugh",
            "Show me both",
        ] {
            let answer_body = answer.clone();
            let url_copy = url.to_owned();
            let handle = cx.open_window(size(px(960.), px(920.)), |w, cx| {
                let view = cx.new(|cx| {
                    let mut ws = Workspace::new(w, cx);
                    ws.reference(false, w, cx);
                    ws.area = sidebar::Area::Chats;
                    let doc = &mut ws.pages[0];
                    doc.options.harness = Some(harness.into());
                    doc.space_id = None;
                    doc.pushes.clear();
                    for (i, body) in [question, answer_body.as_str()].iter().enumerate() {
                        doc.items[i].run_id = Some("run".into());
                        doc.items[i].body_md = (*body).to_string();
                        doc.page.messages[i].body = (*body).to_string();
                        doc.meta[i]["body_md"] = json!(body);
                    }
                    let (client, _) =
                        crate::live::review_fixture_with_image_size(cx, 480, 720, move |path| {
                            assert!(!path.contains("subject-photo"), "{path}");
                            json!({"previews":[
                                {"url":"https://cdn.example.com/look1.jpg","image_url":"/api/v1/link-previews/look1/image"},
                                {"url":"https://cdn.example.com/look2.jpg","image_url":"/api/v1/link-previews/look2/image"},
                                {"url":url_copy,"title":"Florence Pugh Dune Looks"}
                            ]})
                        });
                    ws.client = Some(client);
                    ws
                });
                gpui_component::Root::new(view, w, cx)
            });
            let mut ui = VisualTestContext::from_window(handle.into(), cx);
            ui.run_until_parked();
            assert!(
                ui.debug_bounds("gallery-count-2").is_some(),
                "{harness}: {question}"
            );
            assert!(
                ui.debug_bounds("media-photo-0").is_some(),
                "{harness}: {question}"
            );
            assert!(
                ui.debug_bounds("media-photo-1").is_some(),
                "{harness}: {question}"
            );
            assert!(
                ui.debug_bounds("view-photos").is_none(),
                "{harness}: {question}"
            );
            assert!(
                ui.debug_bounds("subject-profile").is_none(),
                "{harness}: {question}"
            );
            assert!(
                ui.debug_bounds("topic-images-strip").is_none(),
                "{harness}: {question}"
            );
        }
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn stored_portrait_photos_share_three_equal_tiles(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(1020.), px(900.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            ws.area = sidebar::Area::Chats;
            let doc = &mut ws.pages[0];
            doc.space_id = None;
            doc.pushes.clear();
            let body = "In interviews...\n\nSources:\n1. [News](https://example.org/a)";
            doc.page.messages[1].body = body.into();
            doc.items[1].body_md = body.into();
            doc.meta[1]["body_md"] = json!(body);
            doc.meta[1]["photos"] = stored_photos(&["b", "c", "d"], 480, 780);
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 480, 780, |path| {
                assert!(path.contains("link-previews"));
                json!({"previews": []})
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(ui.debug_bounds("gallery-count-3").is_some());
    for width in [1020., 760.] {
        ui.simulate_resize(size(px(width), px(900.)));
        ui.run_until_parked();
        // Portraits no longer stretch the strip: three across, one 5:4 frame.
        let strip = ui.debug_bounds("topic-images-strip").unwrap();
        let first = ui.debug_bounds("topic-image-tile-0").unwrap();
        let last = ui.debug_bounds("topic-image-tile-2").unwrap();
        assert_eq!(first.size, last.size);
        assert_eq!(first.top(), last.top());
        assert!((first.size.width / first.size.height - 5. / 4.).abs() < 0.02);
        assert!(last.right() <= strip.right() + px(1.));
        assert_eq!(last.bottom(), strip.bottom(), "no space below the tiles");
        ui.simulate_click(last.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("gallery-photo-2").is_some());
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn older_replies_keep_their_stored_profile_and_strip(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let handle = cx.open_window(size(px(1020.), px(900.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                ws.area = sidebar::Area::Chats;
                let doc = &mut ws.pages[0];
                doc.options.harness = Some(harness.into());
                doc.space_id = None;
                doc.pushes.clear();
                for (i, body) in [
                    "Tell me about Florence Pugh",
                    "**Florence Pugh** is an English actress.\n\nShe rose to fame in *Lady Macbeth*.",
                ]
                .iter()
                .enumerate()
                {
                    doc.items[i].run_id = Some("run".into());
                    doc.items[i].body_md = (*body).into();
                    doc.page.messages[i].body = (*body).into();
                    doc.meta[i]["body_md"] = json!(body);
                }
                let mut photos = stored_photos(&["a", "b"], 640, 480);
                photos["items"].as_array_mut().unwrap().insert(0, json!({
                    "image_url":"/api/v1/link-previews/portrait/image",
                    "page_url":"https://commons.wikimedia.org/wiki/File:Portrait.jpg",
                    "caption":"Florence Pugh","width":640,"height":960,"profile":true,
                    "credit":{"author":"Test","license":"CC BY 4.0",
                        "source":"https://commons.wikimedia.org/wiki/File:Portrait.jpg",
                        "license_url":"https://creativecommons.org/licenses/by/4.0/",
                        "dimensions":[640,960]}
                }));
                doc.meta[1]["photos"] = photos;
                let (client, _) = crate::live::review_fixture_with_image_size(cx, 640, 960, |path| {
                    panic!("stored photos need no lookup: {path}")
                });
                ws.client = Some(client);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        assert!(ui.debug_bounds("subject-profile").is_some(), "{harness}");
        assert!(ui.debug_bounds("topic-images-strip").is_some(), "{harness}");
        assert!(ui.debug_bounds("gallery-count-2").is_some(), "{harness}");
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn settled_photos_open_without_a_gallery_or_citations(cx: &mut TestAppContext) {
    use serde_json::json;
    cx.update(gpui_component::init);
    for group in crate::live::chat_catalog_fixture().as_array().unwrap() {
        let harness = group["harness"].as_str().unwrap();
        let mut workspace = None;
        let handle = cx.open_window(size(px(1020.), px(900.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                ws.area = sidebar::Area::Chats;
                ws.models = json!([{"harness":harness,"capabilities":{"vision":true}}]);
                let doc = &mut ws.pages[0];
                doc.options.harness = Some(harness.into());
                doc.space_id = None;
                doc.pushes.clear();
                for (i, body) in ["Show me her outfits", "Two looks from the gala."]
                    .iter()
                    .enumerate()
                {
                    doc.items[i].body_md = (*body).into();
                    doc.page.messages[i].body = (*body).into();
                    doc.meta[i]["body_md"] = json!(body);
                }
                let (client, _) = crate::live::review_fixture_with_image_size(cx, 480, 720, |_| {
                    panic!("no publisher lookup needed")
                });
                ws.client = Some(client);
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        let workspace = workspace.unwrap();
        ui.run_until_parked();
        assert!(ui.debug_bounds("gallery-count-2").is_none());
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let doc = &mut ws.pages[0];
                doc.meta[1]["photos"] = json!({"v":1,"items":(["a","b"]).map(|key| json!({
                    "image_url":format!("/api/v1/link-previews/{key}/image"),
                    "page_url":format!("https://example.org/{key}"),
                    "width":480,"height":720,"source":"News"
                }))});
                cx.notify();
            })
        });
        for width in [1020., 760.] {
            ui.update(|w, cx| {
                workspace.update(cx, |ws, cx| {
                    let compact = width == 760.;
                    let mode = if compact { "light" } else { "dark" };
                    let scale = if compact { "xxxlarge" } else { "medium" };
                    ws.change_appearance(
                        json!({"appearance":{"mode":mode,"textSize":scale}}),
                        w,
                        cx,
                    );
                    ws.hub.appearance.still = compact;
                    ws.hub.appearance.contrast = compact;
                    cx.set_reduce_motion(compact);
                })
            });
            ui.simulate_resize(size(px(width), px(900.)));
            ui.run_until_parked();
            assert!(ui.debug_bounds("gallery-count-2").is_some(), "{harness}");
            // The count picks the layout, never the words of the question
            // ("outfits" used to select a labeled grid): two equal 4:3 tiles.
            let first = ui.debug_bounds("topic-image-tile-0").unwrap();
            let tile = ui.debug_bounds("topic-image-tile-1").unwrap();
            assert_eq!(first.size, tile.size, "{harness}");
            assert!((first.size.width / first.size.height - 4. / 3.).abs() < 0.02);
            ui.simulate_click(tile.center(), Default::default());
            ui.run_until_parked();
            assert!(ui.debug_bounds("gallery-photo-1").is_some());
            assert!(ui.debug_bounds("film-0").is_some());
            assert!(ui.debug_bounds("ask-current").is_some());
            if width == 760. {
                for key in ["pick-photo-1", "film-0", "pick-photo-0"] {
                    let bounds = ui.debug_bounds(key).unwrap();
                    ui.simulate_click(bounds.center(), Modifiers::default());
                    ui.run_until_parked();
                }
            }
            ui.simulate_keystrokes("escape");
            ui.run_until_parked();
            assert!(ui.debug_bounds("gallery-photo-1").is_none());
        }
        assert!(ui.debug_bounds("compare-selected").is_some());
        let ask = ui.debug_bounds("ask-photo-0").unwrap();
        ui.simulate_mouse_move(ask.center(), None, Modifiers::default());
        ui.simulate_click(ask.center(), Modifiers::default());
        ui.run_until_parked();
        ui.read(|cx| {
            assert_eq!(
                workspace.read(cx).pages[0].options.files.len(),
                1,
                "{harness}"
            )
        });
        ui.update(|w, cx| {
            workspace.update(cx, |ws, cx| {
                ws.models[0]["capabilities"]["vision"] = json!(false);
                ws.pages[0]
                    .editor
                    .update(cx, |e, cx| e.set_value("Draft", w, cx));
                cx.notify()
            })
        });
        ui.run_until_parked();
        let ask = ui.debug_bounds("ask-photo-1").unwrap();
        ui.simulate_mouse_move(ask.center(), None, Modifiers::default());
        ui.simulate_click(ask.center(), Modifiers::default());
        ui.run_until_parked();
        ui.read(|cx| {
            let doc = &workspace.read(cx).pages[0];
            assert_eq!(doc.options.files.len(), 1);
            assert_eq!(doc.options.context_refs.len(), 1);
            assert_eq!(doc.editor.read(cx).value().as_ref(), "Draft");
        });
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn chapter_selection_prepares_a_timed_reference_without_playing_or_sending(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle=cx.open_window(size(px(1150.),px(1000.)),|w,cx|{
        let view=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.reference(false,w,cx);
            let doc=&mut ws.pages[0];
            doc.pushes.clear();
            let body="~~~recommend\nhttps://youtu.be/abcdefghijk\nA guide\nDuration 2:01\n0:31 Introduction\n1:10 Example\n~~~";
            doc.page.messages[1].body=body.into();
            doc.items[1].body_md=body.into();
            doc.meta[1]["body_md"]=body.into();
            doc.editor.update(cx,|e,cx|e.set_value("Why?",w,cx));
            ws
        });
        workspace=Some(view.clone());
        gpui_component::Root::new(view,w,cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for key in ["chapter-toggle", "chapter-70", "ask-moment"] {
        let rect = ui.debug_bounds(key).unwrap_or_else(|| panic!("{key}"));
        ui.simulate_click(rect.center(), Modifiers::default());
        ui.run_until_parked();
        assert!(ui.debug_bounds("play-video").is_some());
    }
    ui.read(|cx| {
        let d = &view.read(cx).pages[0];
        assert_eq!(d.editor.read(cx).value().as_ref(), "Why?");
        assert!(
            d.options.context_refs[0]["text"]
                .as_str()
                .unwrap()
                .ends_with("&t=70s")
        );
        assert!(d.outgoing.is_none());
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn forecast_switches_metrics_and_scores_distinguish_scheduled_games(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for kind in ["forecast", "scoreboard"] {
        let mut workspace = None;
        let h = cx.open_window(size(px(760.), px(875.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                let d = &mut ws.pages[0];
                d.pushes.clear();
                let text = samples::fixture(kind);
                d.page.messages[1].body = text.clone();
                d.items[1].body_md = text.clone();
                d.meta[1]["body_md"] = text.into();
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(h.into(), cx);
        ui.run_until_parked();
        if kind == "forecast" {
            assert!(ui.debug_bounds("forecast-0").is_some());
            let switch = ui.debug_bounds("precipitation").unwrap();
            ui.simulate_click(switch.center(), Modifiers::default());
            ui.run_until_parked();
            assert!(ui.debug_bounds("forecast-1").is_some());
            let plot = ui.debug_bounds("chart-inspector").unwrap();
            ui.simulate_click(plot.center(), Modifiers::default());
            ui.run_until_parked();
            let ask = ui.debug_bounds("reference-point").unwrap();
            ui.simulate_click(ask.center(), Modifiers::default());
            ui.run_until_parked();
            ui.read(|cx| {
                let doc = &workspace.as_ref().unwrap().read(cx).pages[0];
                let excerpt = doc.options.context_refs.last().unwrap()["text"]
                    .as_str()
                    .unwrap();
                assert!(
                    excerpt.contains("Noon") && excerpt.contains("15%"),
                    "{excerpt}"
                );
            });
        } else {
            assert!(ui.debug_bounds("game-0").is_some());
            assert!(ui.debug_bounds("game-1").is_some());
        }
    }
}

#[gpui::test]
fn composed_answers_work_in_personal_chat_and_spaces(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (name, space, width) in [
        ("ui-weather", true, 820.),
        ("ui-albums", false, 760.),
        ("ui-savings", true, 1180.),
        ("ui-fares", true, 1160.),
        ("ui-controls", false, 760.),
        ("ui-controls", true, 1180.),
        ("ui-timeline", true, 760.),
        ("ui-diagram", false, 1060.),
        ("ui-map", true, 1150.),
        ("ui-layout", false, 760.),
        ("ui-layout", true, 1180.),
    ] {
        let text = samples::fixture(name);
        let window = cx.open_window(size(px(width), px(1250.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(false, w, cx);
                let doc = &mut ws.pages[0];
                doc.pushes.clear();
                if !space {
                    doc.space_id = None;
                }
                doc.page.messages[1].body = text.clone();
                doc.items[1].body_md = text.clone();
                doc.meta[1]["body_md"] = text.into();
                if width == 760. && name == "ui-controls" {
                    ws.change_appearance(
                        serde_json::json!({"appearance":{"mode":"light","textSize":"xxxlarge"}}),
                        w,
                        cx,
                    );
                    ws.hub.appearance.contrast = true;
                    ws.hub.appearance.still = true;
                    cx.set_reduce_motion(true);
                }
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(window.into(), cx);
        ui.run_until_parked();
        match name {
            "ui-weather" => {
                for (button, target) in [
                    ("ui-weather-1-1", "ui-forecast-1-true-true"),
                    ("ui-unit-1-false", "ui-forecast-1-true-false"),
                ] {
                    let bounds = ui.debug_bounds(button).unwrap();
                    ui.simulate_click(bounds.center(), Modifiers::default());
                    ui.run_until_parked();
                    assert!(ui.debug_bounds(target).is_some(), "{target}");
                }
            }
            "ui-albums" => {
                for (tab, visible) in [("ui-tab-2", true), ("ui-tab-0", false)] {
                    let bounds = ui.debug_bounds(tab).unwrap();
                    ui.simulate_click(bounds.center(), Modifiers::default());
                    ui.run_until_parked();
                    assert_eq!(ui.debug_bounds("ui-tracks").is_some(), visible);
                }
            }
            "ui-controls" => {
                for (button, total) in [
                    ("ui-step-5-Increase", "ui-metric-4-90"),
                    ("ui-choice-6-1", "ui-metric-4-135"),
                    ("ui-toggle-9", "ui-metric-4-165"),
                    ("ui-step-5-Decrease", "ui-metric-4-110"),
                    ("ui-reset-13", "ui-metric-4-60"),
                ] {
                    let center = ui
                        .debug_bounds(button)
                        .unwrap_or_else(|| panic!("{button}"))
                        .center();
                    ui.simulate_click(center, Modifiers::default());
                    ui.run_until_parked();
                    assert!(
                        ui.debug_bounds(total).is_some(),
                        "{button} updates total to {total}"
                    );
                }
            }
            "ui-layout" => {
                // Above 16 rides the pass card earns its badge.
                for click in 0..5 {
                    assert!(ui.debug_bounds("ui-badge-10").is_none(), "click {click}");
                    let plus = ui.debug_bounds("ui-step-3-Increase").unwrap();
                    ui.simulate_click(plus.center(), Modifiers::default());
                    ui.run_until_parked();
                }
                assert!(ui.debug_bounds("ui-badge-10").is_some());
                let plus = ui.debug_bounds("ui-step-3-Increase").unwrap();
                ui.simulate_click(plus.center(), Modifiers::default());
                ui.run_until_parked();
                assert!(
                    ui.debug_bounds("ui-metric-6-45").is_some(),
                    "18 rides cost $45"
                );
            }
            "ui-fares" => {
                assert!(ui.debug_bounds("chart-inspector").is_some());
                let plus = ui.debug_bounds("ui-step-2-Increase").unwrap();
                assert!(
                    !ui.debug_bounds("rich-tools")
                        .unwrap()
                        .contains(&plus.center())
                );
                for (button, chart) in [
                    ("result-mode", false),
                    ("ui-step-2-Increase", false),
                    ("result-mode", true),
                ] {
                    let center = ui.debug_bounds(button).unwrap().center();
                    ui.simulate_click(center, Modifiers::default());
                    ui.run_until_parked();
                    assert_eq!(
                        ui.debug_bounds("chart-inspector").is_some(),
                        chart,
                        "{button}"
                    );
                }
            }
            "ui-timeline" => assert!(ui.debug_bounds("milestone-2").is_some()),
            "ui-diagram" | "ui-map" => {
                let (button, selected) = if name == "ui-map" {
                    ("map-next", "map-selection-1")
                } else {
                    ("graph-node-1-false", "graph-node-1-true")
                };
                let center = ui
                    .debug_bounds(button)
                    .unwrap_or_else(|| panic!("{button}"))
                    .center();
                ui.simulate_click(center, Modifiers::default());
                ui.run_until_parked();
                assert!(ui.debug_bounds(selected).is_some(), "{selected}");
            }
            _ => {
                let metric = "ui-metric-4-231020";
                assert!(ui.debug_bounds(metric).is_some());
                let slider = ui.debug_bounds("ui-slider-7").unwrap();
                ui.simulate_click(slider.center(), Modifiers::default());
                ui.run_until_parked();
                assert!(
                    ui.debug_bounds(metric).is_none(),
                    "slider recalculated metric"
                );
                assert!(ui.debug_bounds("chart-inspector").is_some());
            }
        }
    }
}

#[gpui::test]
fn partial_ui_renders_closed_content_before_the_fence_finishes(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    struct Example;
    impl Render for Example {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            body(
                77,
                "A result\n\n```ui\n<Column><Metric label=\"Cost\" value={6*7}/><Choice bind=\"ticket\"><Op",
                true,
            )
        }
    }
    let win = cx.open_window(size(px(380.), px(580.)), |w, cx| {
        w.set_rem_size(px(28.));
        let view = cx.new(|_| Example);
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(win.into(), cx);
    ui.run_until_parked();
    assert!(ui.debug_bounds("ui-metric-2-42").is_some());
}

#[gpui::test]
fn composed_charts_keep_separate_inspection_state_and_recover_locally(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    struct Example;
    impl Render for Example {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            body(
                82,
                r#"```ui
<State name="count" value={1}/>
<Stepper label="Count" bind="count" min={0} max={3}/>
<When bind="count" equals={0}><Metric label="Zero" value={0}/></When>
<Tabs>
  <Tab label="First"><Chart type="bar" categories="A,B"><Series values="4/count,2"/></Chart></Tab>
  <Tab label="Second"><Chart type="line" categories="C,D"><Series values="1,2"/></Chart></Tab>
</Tabs>
<Reset/>
<State name="stale" value={1}/>
<Stepper label="Stale" bind="stale" min={0} max={2}/>
```"#,
                false,
            )
        }
    }
    let win = cx.open_window(size(px(520.), px(1050.)), |w, cx| {
        w.set_rem_size(px(28.));
        cx.set_reduce_motion(true);
        let view = cx.new(|_| Example);
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(win.into(), cx);
    ui.run_until_parked();
    assert!(ui.debug_bounds("chart-inspector").is_some());
    assert!(ui.debug_bounds("ui-unlinked-14").is_some());
    assert!(ui.debug_bounds("ui-step-14-Increase").is_none());
    for (button, show_plot, zero) in [
        ("result-mode", false, false),
        ("ui-tab-1", true, false),
        ("ui-tab-0", false, false),
        ("result-mode", true, false),
        ("ui-step-2-Decrease", false, true),
        ("ui-reset-12", true, false),
    ] {
        let center = ui
            .debug_bounds(button)
            .unwrap_or_else(|| panic!("{button}"))
            .center();
        ui.simulate_click(center, Modifiers::default());
        ui.run_until_parked();
        assert_eq!(
            ui.debug_bounds("chart-inspector").is_some(),
            show_plot,
            "{button}"
        );
        assert_eq!(ui.debug_bounds("ui-metric-4-0").is_some(), zero, "{button}");
    }
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn closed_ui_fence_while_streaming_keeps_catalog_images_in_loading_frame(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    struct LiveClosed;
    impl Render for LiveClosed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            body(
                91,
                "```ui\n<Row><Column><Image artist=\"Dua Lipa\" query=\"Future Nostalgia\" /></Column></Row>\n<Itinerary title=\"Ashland\"><Day label=\"Day 1\"><Stop time=\"09:00\" title=\"Lithia Park\" kind=\"sight\" /></Day></Itinerary>\n```\n\nTrailing summary while settlement enriches…",
                true,
            )
        }
    }
    let win = cx.open_window(size(px(760.), px(900.)), |w, cx| {
        let view = cx.new(|_| LiveClosed);
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(win.into(), cx);
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("photo-loading").is_some(),
        "closed ui fence on an unsettled streaming turn must render a loading frame"
    );
    assert!(
        ui.debug_bounds("photo-unavailable").is_none(),
        "closed ui fence on an unsettled streaming turn must not flash Artwork unavailable"
    );
    assert!(
        ui.debug_bounds("ui-itinerary-4").is_some(),
        "embedded <Itinerary> inside ui renders as a native itinerary card"
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn a_lone_photo_takes_its_kinds_frame_with_no_space_below(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(1180.), px(960.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            let body = "```ui\n<Image url=\"https://example.org/ashland.jpg\" query=\"Ashland Plaza\" />\n```";
            doc.page.messages[1].body = body.into();
            doc.items[1].body_md = body.into();
            doc.meta[1]["body_md"] = body.into();
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 640, 480, |path| {
                assert_eq!(path, "/api/v1/chat-messages/reply/link-previews?plan=true");
                serde_json::json!({"previews": [{
                    "url": "https://example.org/ashland.jpg",
                    "image_url": "/api/v1/link-previews/ashland/image"
                }]})
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    // A 4:3 source in a reply that names no kind lands in the 3:2 photo
    // frame: the kind decides the shape, never the picture.
    let frame = ui.debug_bounds("frame-0").expect("single photo frame");
    let ratio = f32::from(frame.size.width) / f32::from(frame.size.height);
    assert!(
        f32::from(frame.size.width) <= 481. && (ratio - 1.5).abs() < 0.03,
        "expected a 3:2 frame at most 480 wide, got {:?} (ratio {ratio})",
        frame.size
    );
    // The reply's block ends where the photo does.
    let strip = ui.debug_bounds("gallery-strip").unwrap();
    assert_eq!(strip.size.height, frame.size.height);
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn partial_preview_batch_keeps_unfetched_siblings_in_loading_state(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut workspace = None;
    let handle = cx.open_window(size(px(960.), px(900.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            let body = "```ui\n<Row><Column><Image url=\"https://example.org/one.jpg\" query=\"First\" /></Column><Column><Image url=\"https://example.org/two.jpg\" query=\"Second\" /></Column></Row>\n```";
            doc.page.messages[1].body = body.into();
            doc.items[1].body_md = body.into();
            doc.meta[1]["body_md"] = body.into();
            // Seed a partial in-flight batch (index=0 arrived, index=1 still in flight).
            let key = format!(
                "{}-0-/api/v1/chat-messages/reply/link-previews",
                ws.account.epoch
            );
            let partial = serde_json::json!({
                "loading": true,
                "previews": [{
                    "url": "https://example.org/one.jpg",
                    "image_url": "/api/v1/link-previews/one/image"
                }]
            });
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 600, 600, |_| {
                serde_json::json!({"previews": []})
            });
            ws.media.previews.seed_for_test(key, partial, true, cx);
            ws.client = Some(client);
            ws
        });
        workspace = Some(view.clone());
        gpui_component::Root::new(view, w, cx)
    });
    let view = workspace.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(
        ui.debug_bounds("media-photo-0").is_some(),
        "arrived sibling renders immediately"
    );
    assert!(
        ui.debug_bounds("photo-loading").is_some(),
        "pending sibling stays in Loading while batch is still in flight"
    );
    assert!(
        ui.debug_bounds("photo-unavailable").is_none(),
        "pending sibling must not flash Failed while batch is still in flight"
    );
    // Once the batch settles without a row for two.jpg, it transitions to unavailable.
    ui.update(|_, cx| {
        view.update(cx, |ws, cx| {
            let key = format!(
                "{}-0-/api/v1/chat-messages/reply/link-previews",
                ws.account.epoch
            );
            ws.media.previews.seed_for_test(
                key,
                serde_json::json!({
                    "previews": [{
                        "url": "https://example.org/one.jpg",
                        "image_url": "/api/v1/link-previews/one/image"
                    }]
                }),
                false,
                cx,
            );
            cx.notify();
        });
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("photo-loading").is_none());
    assert!(ui.debug_bounds("photo-unavailable").is_some());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn callouts_render_as_panels_and_collapsible_headers_toggle(cx: &mut TestAppContext) {
    struct Fixture;
    impl Render for Fixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let text = "Intro.\n\n> [!warning] A correction\n> Only `find_photos` checks.\n\n\
                        > [!caveat]- Assumptions\n> Hidden detail\n\n> Plain quote";
            div()
                .size_full()
                .child(markdown_view("message", text.into(), CHAT.clone()))
        }
    }
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(640.), px(600.)), |w, cx| {
        let view = cx.new(|_| Fixture);
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // The marker becomes a panel with its body, not a literal `[!warning]`.
    let warning = ui.debug_bounds("callout-warning").expect("warning panel");
    let body = ui
        .debug_bounds("callout-warning-body")
        .expect("warning body");
    assert!(warning.contains(&body.center()));
    assert!(ui.debug_bounds("callout-warning-toggle").is_none());
    // A plain blockquote stays a blockquote.
    assert!(ui.debug_bounds("callout-note").is_none());

    // `[!caveat]-` starts collapsed; the header row toggles by click and key.
    assert!(ui.debug_bounds("callout-caveat").is_some());
    assert!(ui.debug_bounds("callout-caveat-body").is_none());
    let toggle = ui
        .debug_bounds("callout-caveat-toggle")
        .expect("caveat toggle");
    ui.simulate_click(toggle.center(), Default::default());
    ui.run_until_parked();
    let body = ui
        .debug_bounds("callout-caveat-body")
        .expect("expanded body");
    assert!(body.top() >= toggle.bottom());
    // GPUI fires a keyboard click on key-up, which `simulate_keystrokes`
    // never sends.
    let press = |ui: &mut VisualTestContext, key: &'static str| {
        use gpui::InputEvent as _;
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        ui.update(|w, cx| {
            w.dispatch_event(
                gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            w.dispatch_event(gpui::KeyUpEvent { keystroke }.to_platform_input(), cx);
        });
        ui.run_until_parked();
    };
    // Tab reaches the header; Return and Space then toggle it.
    ui.update(|w, cx| w.focus_next(cx));
    ui.run_until_parked();
    press(&mut ui, "enter");
    assert!(ui.debug_bounds("callout-caveat-body").is_none());
    press(&mut ui, "space");
    assert!(ui.debug_bounds("callout-caveat-body").is_some());
}

/// A reply about an artist as it now has to be written: every picture's
/// frame comes from its kind and template, whatever shape the source is.
/// The Row is the shape of the 2026-12-24 Dua Lipa reply that set a 2:3
/// portrait beside square album covers at three different heights.
#[cfg(feature = "snapshots")]
#[gpui::test]
fn picture_templates_frame_each_kind_the_same_way_whatever_the_source(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let source = r#"<Subject title="Dua Lipa" subtitle="Singer · Songwriter" badge="Three Grammys" kind="person"><Image url="https://example.org/gone.jpg" query="Dua Lipa"/><Image url="https://example.org/dua.jpg" query="Dua Lipa"/><Fact label="Born" value="1995 · London"/>English pop singer.</Subject>
<Mention name="Future Nostalgia" subtitle="2020 · Studio album" kind="album"><Image url="https://example.org/fn.jpg" query="Future Nostalgia"/></Mention>
She turned to disco on Future Nostalgia.
<Shelf title="Albums" kind="album"><Item title="Future Nostalgia" subtitle="2020"><Image url="https://example.org/fn.jpg" query="Future Nostalgia"/></Item><Item title="Radical Optimism" subtitle="2024"><Image url="https://example.org/ro.jpg" query="Radical Optimism"/></Item></Shelf>
<List title="Biggest songs" kind="song"><Item title="Levitating" subtitle="2020"><Image url="https://example.org/lev.jpg" query="Levitating"/>Her longest-charting US hit.</Item><Item title="Houdini" subtitle="2023">No picture for this one.</Item></List>
<Row><Image url="https://example.org/dua.jpg" query="Dua Lipa" kind="person"/><Image url="https://example.org/fn.jpg" query="Future Nostalgia" kind="album"/><Image url="https://example.org/ro.jpg" query="Radical Optimism" kind="album"/></Row>"#;
    let body = format!("```ui\n{source}\n```");
    let handle = cx.open_window(size(px(1180.), px(1400.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            doc.page.messages[1].body = body.clone();
            doc.items[1].body_md = body.clone();
            doc.meta[1]["body_md"] = body.clone().into();
            // Portrait sources everywhere: the frames must not follow them.
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 480, 720, |_| {
                let previews = ["dua", "fn", "ro", "lev"].map(|key| {
                    serde_json::json!({
                        "url": format!("https://example.org/{key}.jpg"),
                        "image_url": format!("/api/v1/link-previews/{key}/image")
                    })
                });
                serde_json::json!({ "previews": previews })
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // The dead first link is skipped; its spare fills the 3:4 portrait frame.
    let portrait = ui.debug_bounds("subject-photo").expect("subject photo");
    assert_eq!(portrait.size, size(px(138.), px(184.)));
    // Albums on a shelf are 150 pt squares in one row.
    let (a, b) = (
        ui.debug_bounds("shelf-tile-0").unwrap(),
        ui.debug_bounds("shelf-tile-1").unwrap(),
    );
    assert_eq!(
        (a.size, b.size),
        (size(px(150.), px(150.)), size(px(150.), px(150.)))
    );
    assert_eq!(a.top(), b.top());
    assert!(b.left() > a.right());
    // Every list row keeps the same thumbnail; a row with no picture gets
    // the kind's glyph tile, not a hole.
    let (first, second) = (
        ui.debug_bounds("list-thumb-0").unwrap(),
        ui.debug_bounds("list-thumb-1").unwrap(),
    );
    assert_eq!(first.size, size(px(80.), px(80.)));
    assert_eq!(second.size, first.size);
    assert!(ui.debug_bounds("photo-unavailable").is_some());
    // Pictures side by side share the most common kind's frame, so a
    // portrait beside two album covers is as tall as they are.
    let doc = vesper_client_rich_blocks::composed::parse(source, false).unwrap();
    let row = doc.root.children.iter().find(|n| n.tag == "Row").unwrap();
    let heights: Vec<_> = row
        .children
        .iter()
        .map(|n| {
            let key: &'static str = format!("ui-image-{}", n.id).leak();
            ui.debug_bounds(key).unwrap().size
        })
        .collect();
    assert!(heights.iter().all(|s| s == &heights[0]), "{heights:?}");
    assert!(
        (heights[0].width - heights[0].height).abs() <= px(1.),
        "square: {heights:?}"
    );
}

/// Objects are never cropped: a tall painting in a 4:3 frame and a tall
/// product shot on a square tile are drawn whole inside their frames. Both
/// used to take the frame's width, keep their own height and spill out of
/// its bottom edge, so the frame cropped them after all.
#[cfg(feature = "snapshots")]
#[gpui::test]
fn objects_sit_whole_inside_their_frames(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let source = r#"<Subject title="Girl with a Pearl Earring" subtitle="Vermeer · c. 1665" kind="artwork"><Image url="https://example.org/pearl.jpg" query="Girl with a Pearl Earring"/><Fact label="Where" value="Mauritshuis"/></Subject>
<Compare title="Earbuds" kind="product"><Item title="No picture"><Fact label="Price" value="$199"/></Item><Item title="AirPods Pro 3"><Image url="https://example.org/pods.jpg" query="AirPods Pro 3"/><Fact label="Price" value="$249"/></Item></Compare>"#;
    let body = format!("```ui\n{source}\n```");
    let handle = cx.open_window(size(px(1180.), px(1400.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            doc.page.messages[1].body = body.clone();
            doc.items[1].body_md = body.clone();
            doc.meta[1]["body_md"] = body.clone().into();
            let (client, _) = crate::live::review_fixture_with_image_size(cx, 480, 720, |_| {
                let previews = ["pearl", "pods"].map(|key| {
                    serde_json::json!({
                        "url": format!("https://example.org/{key}.jpg"),
                        "image_url": format!("/api/v1/link-previews/{key}/image")
                    })
                });
                serde_json::json!({ "previews": previews })
            });
            ws.client = Some(client);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    for (frame, object) in [
        ("subject-photo", "media-object-0"),
        ("compare-1", "media-object-1"),
    ] {
        let outer = ui.debug_bounds(frame).unwrap_or_else(|| panic!("{frame}"));
        let inner = ui
            .debug_bounds(object)
            .unwrap_or_else(|| panic!("{object}"));
        assert!(
            inner.top() >= outer.top()
                && inner.bottom() <= outer.bottom()
                && inner.left() >= outer.left()
                && inner.right() <= outer.right(),
            "{object} {inner:?} spills out of {frame} {outer:?}"
        );
    }
}

/// Review captures of picture replies, rendered off-screen with the real
/// renderer: `VESPER_CAPTURE_DIR=/tmp/shots cargo test --features snapshots
/// -- --ignored capture_picture_replies`.
#[cfg(all(feature = "snapshots", target_os = "macos"))]
#[test]
#[ignore = "writes PNG captures for review"]
fn capture_picture_replies() {
    use serde_json::json;
    let Some(dir) = std::env::var_os("VESPER_CAPTURE_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    // Source shapes: portraits, squares, posters, and wide stills.
    let scene = |path: &str| {
        let slug = path.split('/').rev().nth(1).unwrap_or_default();
        match slug.split('-').next().unwrap_or_default() {
            "portrait" => (480, 720),
            "square" => (600, 600),
            "poster" => (600, 900),
            "wide" => (1280, 720),
            _ => (960, 640),
        }
    };
    let replies = [
        (
            "artist-row",
            "Tell me about Dua Lipa",
            "Dua Lipa is an English pop singer.\n\n```ui\n<Row>\n<Column><Image url=\"https://example.org/portrait-dua\" query=\"Dua Lipa\" /><Caption>Dua Lipa</Caption></Column>\n<Column><Image url=\"https://example.org/square-fn\" query=\"Future Nostalgia\" /><Caption>Future Nostalgia (2020)</Caption></Column>\n<Column><Image url=\"https://example.org/square-ro\" query=\"Radical Optimism\" /><Caption>Radical Optimism (2024), her third studio album</Caption></Column>\n</Row>\n```\n\nShe broke out in 2017 with “New Rules.”",
        ),
        (
            "single-photo",
            "Who is Florence Pugh?",
            "```ui\n<Image url=\"https://example.org/portrait-pugh\" query=\"Florence Pugh\" />\n```\n\nFlorence Pugh is an English actor known for Little Women, Midsommar and Oppenheimer.",
        ),
        (
            "templates-person",
            "Tell me about Dua Lipa",
            "```ui\n<Subject title=\"Dua Lipa\" subtitle=\"Singer · Songwriter · Model\" badge=\"Grammy-winning artist\" kind=\"person\">\n<Image url=\"https://example.org/portrait-dua\" query=\"Dua Lipa\" />\n<Fact label=\"Born\" value=\"August 22, 1995 · London, England\" />\n<Fact label=\"Albums\" value=\"Dua Lipa · Future Nostalgia · Radical Optimism\" />\n<Fact label=\"Awards\" value=\"3 Grammys · 7 Brit Awards\" />\n</Subject>\n<Mention name=\"Future Nostalgia\" subtitle=\"2020 · Studio album · Dua Lipa\" kind=\"album\"><Image url=\"https://example.org/square-fn\" query=\"Future Nostalgia\" />Grammy, Best Pop Vocal Album</Mention>\nShe broke out in 2017 with “New Rules,” then turned to sleek, retro disco on Future Nostalgia, the record that made her one of the biggest pop stars of the decade.\n<Shelf title=\"Albums\" kind=\"album\">\n<Item title=\"Dua Lipa\" subtitle=\"2017\"><Image url=\"https://example.org/square-dl\" query=\"Dua Lipa\" /></Item>\n<Item title=\"Future Nostalgia\" subtitle=\"2020\"><Image url=\"https://example.org/square-fn\" query=\"Future Nostalgia\" /></Item>\n<Item title=\"Club Future Nostalgia\" subtitle=\"2020 · Remix album\"><Image url=\"https://example.org/square-cfn\" query=\"Club Future Nostalgia\" /></Item>\n<Item title=\"Radical Optimism\" subtitle=\"2024\"><Image url=\"https://example.org/square-ro\" query=\"Radical Optimism\" /></Item>\n<Item title=\"Live\" subtitle=\"2025\"><Image url=\"https://example.org/square-live\" query=\"Live\" /></Item>\n</Shelf>\n<List title=\"Biggest songs\" kind=\"song\">\n<Item title=\"1. New Rules\" subtitle=\"2017 · Dua Lipa\"><Image url=\"https://example.org/wide-nr\" query=\"New Rules\" />The breakout: a breakup checklist set to tropical house.</Item>\n<Item title=\"2. Levitating\" subtitle=\"2020 · Future Nostalgia\"><Image url=\"https://example.org/wide-lev\" query=\"Levitating\" />Her longest-charting hit in the US.</Item>\n<Item title=\"3. Houdini\" subtitle=\"2023 · Radical Optimism\">Lead single from the third album.</Item>\n</List>\n```",
        ),
        (
            "templates-band",
            "Tell me about Spiritbox",
            "```ui\n<Gallery title=\"Spiritbox\" kind=\"group\">\n<Image url=\"https://example.org/wide-band\" query=\"Spiritbox\" />\n<Image url=\"https://example.org/portrait-singer\" query=\"Spiritbox\" />\n<Image url=\"https://example.org/wide-stage\" query=\"Spiritbox\" />\n<Image url=\"https://example.org/wide-bass\" query=\"Spiritbox\" />\n<Image url=\"https://example.org/wide-crowd\" query=\"Spiritbox\" />\n</Gallery>\nSpiritbox is a Canadian metal band from Victoria, British Columbia.\n<People title=\"The band\">\n<Item title=\"Courtney LaPlante\" subtitle=\"Vocals\"><Image url=\"https://example.org/portrait-cl\" query=\"Courtney LaPlante\" /></Item>\n<Item title=\"Mike Stringer\" subtitle=\"Guitar\"><Image url=\"https://example.org/portrait-ms\" query=\"Mike Stringer\" /></Item>\n<Item title=\"Josh Gilbert\" subtitle=\"Bass\"><Image url=\"https://example.org/wide-jg\" query=\"Josh Gilbert\" /></Item>\n<Item title=\"Zev Rose\" subtitle=\"Drums\"><Image url=\"https://example.org/portrait-zr\" query=\"Zev Rose\" /></Item>\n</People>\n<List title=\"Watch first\" kind=\"video\">\n<Item title=\"1. Circle With Me\" subtitle=\"2021 · Official video\"><Image url=\"https://example.org/wide-cwm\" query=\"Circle With Me\" />Huge chorus and a crushing heavy section.</Item>\n<Item title=\"2. Holy Roller\" subtitle=\"2020 · Official video\"><Image url=\"https://example.org/portrait-hr\" query=\"Holy Roller\" />The breakout.</Item>\n</List>\n```",
        ),
        (
            "templates-objects",
            "Florence Pugh films, earbuds and a painting",
            "```ui\n<List title=\"Her best-known films\" kind=\"film\">\n<Item title=\"1. Little Women (2019)\" badge=\"Oscar nominated\"><Image url=\"https://example.org/poster-lw\" query=\"Little Women\" />As Amy March.</Item>\n<Item title=\"2. Oppenheimer (2023)\"><Image url=\"https://example.org/wide-op\" query=\"Oppenheimer\" />As Jean Tatlock. A wide still stays whole.</Item>\n</List>\n<Compare title=\"AirPods Pro 3 vs. Sony WF-1000XM5\" kind=\"product\">\n<Item title=\"AirPods Pro 3\" subtitle=\"$249\"><Image url=\"https://example.org/portrait-app\" query=\"AirPods Pro 3\" /><Fact label=\"Battery, ANC on\" value=\"Up to 8 h\" /><Fact label=\"Heart-rate sensor\" value=\"Yes\" /><Fact label=\"Best for\" value=\"iPhone owners\" /></Item>\n<Item title=\"Sony WF-1000XM5\" subtitle=\"$299 at launch\"><Image url=\"https://example.org/wide-sony\" query=\"Sony WF-1000XM5\" /><Fact label=\"Battery, ANC on\" value=\"Up to 8 h\" /><Fact label=\"Heart-rate sensor\" value=\"No\" /><Fact label=\"Best for\" value=\"Android\" /></Item>\n</Compare>\n<Subject title=\"Girl with a Pearl Earring\" subtitle=\"Johannes Vermeer · c. 1665\" kind=\"artwork\"><Image url=\"https://example.org/portrait-pearl\" query=\"Girl with a Pearl Earring\" /><Fact label=\"Medium\" value=\"Oil on canvas\" /><Fact label=\"Where\" value=\"Mauritshuis, The Hague\" /></Subject>\n```",
        ),
    ];
    std::fs::create_dir_all(&dir).unwrap();
    for (name, prompt, body) in replies {
        let urls: Vec<String> = body
            .split("url=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .map(str::to_owned)
            .collect();
        for light in [false, true] {
            let mut app = gpui::HeadlessAppContext::with_platform(
                Arc::new(gpui_platform_apple::AppleTextSystem::new()),
                Arc::new(gpui_kit_assets::AllAssets),
                gpui_platform::current_headless_renderer,
            );
            app.update(|cx| {
                gpui_component::init(cx);
                crate::shell::init_theme(cx);
            });
            let urls = urls.clone();
            let window = app
                .open_window(size(px(1040.), px(1600.)), move |w, cx| {
                    let view = cx.new(|cx| {
                        let mut ws = Workspace::new(w, cx);
                        ws.reference(false, w, cx);
                        ws.area = sidebar::Area::Chats;
                        // Fades run on wall-clock time; draw pictures settled.
                        ws.hub.appearance.still = true;
                        if light {
                            ws.change_appearance(json!({"appearance":{"mode":"light"}}), w, cx);
                        }
                        let doc = &mut ws.pages[0];
                        doc.space_id = None;
                        doc.pushes.clear();
                        for (i, text) in [prompt, body].into_iter().enumerate() {
                            doc.items[i].body_md = text.into();
                            doc.page.messages[i].body = text.into();
                            doc.meta[i]["body_md"] = json!(text);
                        }
                        let previews: Vec<_> = urls
                            .iter()
                            .map(|url| {
                                let slug = url.rsplit('/').next().unwrap();
                                json!({"url": url, "image_url": format!("/api/v1/link-previews/{slug}/image")})
                            })
                            .collect();
                        ws.client = Some(crate::live::review_fixture_scenes(cx, scene, move |_| {
                            json!({ "previews": previews })
                        }));
                        ws
                    });
                    cx.new(|cx| gpui_component::Root::new(view, w, cx))
                })
                .unwrap();
            for _ in 0..6 {
                app.run_until_parked();
                app.advance_clock(std::time::Duration::from_millis(500));
            }
            let shot = app.capture_screenshot(window.into()).unwrap();
            let mode = if light { "light" } else { "dark" };
            shot.save(dir.join(format!("{name}-{mode}.png"))).unwrap();
        }
    }
}
