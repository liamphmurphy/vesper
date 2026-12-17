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
fn artifacts_view_lists_chat_artifacts_but_not_notes() {
    let list = vec![
        json!({"id":"01a28224-181c-723c-85f3-0d8e56bb84f4","type":"mockup","title":"Home sidebar","summary":"","display_id":""}),
        json!({"id":"01a28224-181c-723c-85f3-0d8e56bb84f5","type":"adr","title":"Node Link","summary":"turn spine","display_id":"ADR-012"}),
        json!({"id":"01a28224-181c-723c-85f3-0d8e56bb84f6","type":"note","title":"Already a page","summary":""}),
        json!({"id":"../escape","type":"spec","title":"Broken"}),
        json!({"id":"01a28224-181c-723c-85f3-0d8e56bb84f7","type":"spec","title":"  ","summary":""}),
    ];
    let rows = data::artifact_rows(&list, "");
    assert_eq!(
        rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
        ["Home sidebar", "Node Link", "Untitled artifact"],
        "notes are Knowledge pages already, and rows without a real ID can't open"
    );
    assert_eq!(rows[0].detail, "Mockup");
    assert_eq!(rows[1].detail, "ADR \u{00B7} ADR-012");

    let found = data::artifact_rows(&list, "SPINE");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Node Link");
    assert_eq!(data::artifact_rows(&list, "adr-012").len(), 1);
}

#[test]
fn artifacts_have_no_knowledge_pages() {
    let mut vault = Vault::default();
    vault
        .accept(
            Feed::Pages,
            json!({"rows":[{"id":"a","title":"Doc","kind":"document"}],"has_more":false}),
        )
        .unwrap();
    assert!(vault.browse(&Pane::Artifacts, "").is_empty());
    assert_eq!(vault.browse(&Pane::Documents, "").len(), 1);
}
