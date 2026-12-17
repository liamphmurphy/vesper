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
fn briefing_loads_the_assistant_message_preview(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle = cx.open_window(size(px(950.), px(930.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(false, w, cx);
            let doc = &mut ws.pages[0];
            let body =
                "```briefing\n{\"headline\":\"Story\",\"url\":\"https://example.org/story\"}\n```";
            doc.page.messages[1].body = body.into();
            doc.items[1].body_md = body.into();
            doc.meta[1]["body_md"] = body.into();
            let (client, _) = crate::live::review_fixture_with(cx, |path| {
                assert_eq!(path, "/api/v1/chat-messages/reply/link-previews");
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
    assert!(visual.debug_bounds("briefing-photo-0").is_some());
    assert!(visual.debug_bounds("briefing-tab-0").is_none());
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
    let pin = ui.debug_bounds("pinned-mark").unwrap();
    click(&mut ui, "result-mode");
    assert!(ui.debug_bounds("inspect-mark").is_none());
    click(&mut ui, "result-mode");
    assert!(ui.debug_bounds("inspect-mark").unwrap().size.height > height);
    assert_eq!(ui.debug_bounds("pinned-mark").unwrap(), pin);
    assert!(ui.debug_bounds("plot-parameter-0-3").is_some());
}
