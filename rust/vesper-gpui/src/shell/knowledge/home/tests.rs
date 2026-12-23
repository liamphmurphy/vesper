use super::*;

#[test]
fn document_starters_leave_path_allocation_to_the_server() {
    assert_eq!(
        data::document_input("  ", ""),
        json!({"title":"Untitled","body_md":""})
    );
    assert_eq!(
        data::document_input("", "Meeting"),
        json!({"title":"Meeting","body_md":"","template":"Meeting"})
    );
    assert_eq!(data::document_input(" Retro ", "Meeting")["title"], "Retro");
}

#[test]
fn pages_drive_inbox_resume_and_reviews_across_batches() {
    let mut vault = Vault::default();
    let first = json!({"rows":[
        {"id":"empty","title":"Untitled"},
        {"id":"report","title":"Café","summary":"Research","properties":{"tags":["#work","work"]}}
    ],"has_more":true});
    assert_eq!(vault.accept(Feed::Pages, first), Ok(Some(2)));
    assert!(Feed::Pages.path(2).ends_with("offset=2"));
    assert!(
        Feed::Proposals
            .path(0)
            .contains("audience=agent&include_agent=true")
    );
    vault
        .accept(
            Feed::Proposals,
            json!({"rows":[{"id":"idea","audience":"agent"}],"has_more":false}),
        )
        .unwrap();
    vault
        .accept(
            Feed::Pages,
            json!({"rows":[
        {"id":"report","title":"Café"},
        {"id":"capture","path":"Inbox/New","pending":1},
        {"id":"deck","kind":"deck"}
    ],"has_more":false}),
        )
        .unwrap();
    let s = &vault.summary;
    assert_eq!(s.kind_counts["document"], 3);
    assert_eq!(s.latest_page.as_ref().unwrap().id, "report");
    assert_eq!(s.other_recent_pages.len(), 3);
    assert_eq!(s.pages_to_review[0].id, "capture");
    assert_eq!(s.inbox_captures[0].id, "capture");
    assert_eq!(s.agent_proposals[0].id, "idea");
    assert_eq!(s.top_tags[0].count, 1);
    assert_eq!(
        vault.browse(&Pane::Tag("work".into()), "cafe")[0].id,
        "report"
    );
    assert_eq!(vault.browse(&Pane::Documents, "").len(), 3);
}

#[test]
fn overview_links_match_the_cards_in_either_load_order() {
    let network = json!({"nodes":[{"id":"one"},{"id":"two"},{"id":"three"}],
        "links":[{"source":"one","target":"two"},{"source":"three","unresolved":"Missing"},
        {"source":"one","unresolved":"MISSING"}]});
    let pages = json!({"rows":[{"id":"one"},{"id":"two"},{"id":"three"}],"has_more":false});
    for reversed in [true, false] {
        let mut feeds = [
            (Feed::Network, network.clone()),
            (Feed::Pages, pages.clone()),
        ];
        if reversed {
            feeds.reverse();
        }
        let mut vault = Vault::default();
        for (feed, data) in feeds {
            vault.accept(feed, data).unwrap();
        }
        assert_eq!(vault.summary.unresolved_count, 1);
        assert_eq!(vault.summary.orphan_count, 1);
        assert_eq!(vault.browse(&Pane::Orphans, "")[0].id, "three");
        assert_eq!(vault.browse(&Pane::Unresolved, "").len(), 2);
    }
}

#[test]
fn local_calendar_boundaries_and_missing_dates() {
    let now = "2026-01-02T00:10:00-08:00[America/Los_Angeles]"
        .parse::<Zoned>()
        .unwrap();
    assert_eq!(
        data::edited("2026-01-02T08:09:00Z", &now, true),
        ("TODAY", "1 min ago".into())
    );
    assert_eq!(
        data::edited("2026-01-02T07:59:00Z", &now, true),
        ("YESTERDAY", "11:59 PM".into())
    );
    assert_eq!(
        data::edited("invalid", &now, true),
        ("EARLIER", String::new())
    );
}

#[test]
fn bad_feeds_cannot_spin_or_classify_every_page_as_an_orphan() {
    let mut vault = Vault::default();
    assert!(
        vault
            .accept(Feed::Pages, json!({"rows":[],"has_more":true}))
            .is_err()
    );
    assert!(vault.accept(Feed::Network, json!({})).is_err());
    assert!(
        vault
            .accept(Feed::Pages, json!({"has_more":false}))
            .is_err()
    );
    vault
        .accept(
            Feed::Templates,
            json!({"templates":{"Daily":"d","Meeting":"m"}}),
        )
        .unwrap();
    assert_eq!(vault.templates, ["Meeting"]);
    vault
        .accept(Feed::Profile, json!({"me":{"name":"Ada Lovelace"}}))
        .unwrap();
    assert_eq!(vault.name.as_deref(), Some("Ada"));
}

#[test]
fn previews_and_rows_cover_each_page_once_across_width_sort_and_type_changes() {
    use recent::{Kind, Recent};
    let notes: Vec<Note> = serde_json::from_value(json!([
        {"id":"s","kind":"document","sheet_workbook_id":"one"},
        {"id":"c","canvas_id":"canvas"},
        {"id":"d","kind":"deck","canvas_id":"presentation"},
        {"id":"n"},{"id":"d2","kind":"deck"}
    ]))
    .unwrap();
    assert_eq!(Kind::of(&notes[0]), Kind::Sheet);
    assert_eq!(Kind::of(&notes[1]), Kind::Canvas);
    let mut recent = Recent::default();
    for (width, hide, count) in [
        (940., false, 3),
        (560., false, 2),
        (360., false, 1),
        (1200., true, 0),
    ] {
        let (previews, rows) = recent.pages(&notes, width, hide);
        assert_eq!(previews.len(), count);
        assert!(previews.iter().chain(rows).eq(notes.iter()));
    }
    recent.filter = Some(Kind::Deck);
    recent.oldest_first = true;
    let (previews, rows) = recent.pages(&notes, 950., false);
    assert!(previews.is_empty());
    assert_eq!(rows, [&notes[4], &notes[2]]);
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn home_controls_preserve_drafts_and_reflow_pages(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle=cx.open_window(size(px(1360.),px(900.)), |w,cx|{
        let ws=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.hub.appearance.still=true;
            ws.client=Some(crate::live::settings_fixture(cx,|method,path,_|{
                assert_eq!(method,Method::GET);
                if path.ends_with("/pages?limit=200&offset=0"){
                    return json!({"rows":(0..6).map(|i|json!({"id":format!("item{i}"),"title":format!("Note {i}"),"path":format!("Plans/Note {i}")})).collect::<Vec<_>>()});
                }
                json!({"rows":[],"templates":{},"nodes":[],"links":[],"bases":[],"attachments":[]})
            }));
            ws.hub_open("/knowledge",w,cx);
            ws
        });
        view=Some(ws.clone());
        gpui_component::Root::new(ws,w,cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let click = |ui: &mut VisualTestContext, id: &'static str| {
        let bounds = ui
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    };
    assert!(ui.debug_bounds("continue-item0").is_some());
    assert!(ui.debug_bounds("recent-item0").is_none());
    // The sidebar keeps Home and Graph; Today and Inbox live on Home itself.
    assert!(ui.debug_bounds("kn-nav-Home").is_some());
    assert!(ui.debug_bounds("kn-nav-Graph").is_some());
    assert!(ui.debug_bounds("kn-nav-Today").is_none());
    assert!(ui.debug_bounds("kn-nav-Inbox").is_none());
    let original = ui.debug_bounds("recent-item3").unwrap().size.height;
    click(&mut ui, "kn-filter");
    ui.simulate_keystrokes("down down enter");
    ui.run_until_parked();
    ui.read(|cx| {
        assert_eq!(
            view.read(cx).knowledge.home.recent.filter,
            Some(recent::Kind::Document)
        )
    });
    assert!(ui.debug_bounds("recent-item0").is_some());
    click(&mut ui, "kn-location-0");
    assert!(ui.debug_bounds("kn-clear-folder").is_some());
    assert!(ui.debug_bounds("recent-item0").is_some());
    click(&mut ui, "kn-clear-folder");
    click(&mut ui, "Compact rows");
    assert!(ui.debug_bounds("recent-item3").unwrap().size.height < original);
    click(&mut ui, "kn-continue");
    assert!(ui.debug_bounds("continue-item0").is_none());
    assert!(ui.debug_bounds("recent-item0").is_some());
    click(&mut ui, "kn-sort");
    assert!(
        ui.debug_bounds("recent-item0").unwrap().top()
            > ui.debug_bounds("recent-item5").unwrap().top()
    );
    click(&mut ui, "kn-more-0");
    ui.simulate_keystrokes("down down enter");
    ui.run_until_parked();
    ui.read(|cx| {
        assert_eq!(
            view.read(cx).knowledge.tree.data.preferences.pins,
            ["item5"]
        )
    });
    click(&mut ui, "kn-create");
    ui.simulate_input("Draft name");
    click(&mut ui, "kn-quick-capture");
    ui.simulate_input("Remember to file this");
    click(&mut ui, "kn-create");
    ui.read(|cx| {
        let ws = view.read(cx);
        let home = &ws.knowledge.home;
        assert_eq!(home.title.read(cx).value().as_ref(), "Draft name");
        assert_eq!(
            home.capture.read(cx).value().as_ref(),
            "Remember to file this"
        );
        let prefs = &ws.knowledge.tree.data.preferences;
        assert!(prefs.compact && prefs.hide_previews);
    });
    click(&mut ui, "kn-filter-pages");
    ui.simulate_input("Note 5");
    ui.run_until_parked();
    assert!(ui.debug_bounds("tree-item-Note 5").is_some());
    assert!(ui.debug_bounds("tree-item-Note 3").is_none());
}
