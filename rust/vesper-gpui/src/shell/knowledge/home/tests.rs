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
