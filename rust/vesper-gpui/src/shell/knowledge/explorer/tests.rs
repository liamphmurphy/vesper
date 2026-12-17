use super::*;

fn page(id: &str, title: &str, path: &str) -> Note {
    serde_json::from_value(json!({"id":id,"title":title,"path":path,"version_id":"v1"})).unwrap()
}

#[test]
fn filtering_expands_matches_without_changing_folds_or_duplicating_pins() {
    let mut data = Catalog::default();
    data.notes.push(page("n", "Résumé", "Work/People/Résumé"));
    data.notes.push(page("m", "Memo", "Inbox/Memo"));
    data.toggle_pin("n".into());
    let initial = data.rows("", false);
    assert_eq!(initial[0].title, "Pinned");
    assert!(initial[1].item == Item::Page("n".into(), true));
    assert_eq!(initial[3].title, "Inbox");
    assert!(
        !initial
            .iter()
            .any(|r| r.item == Item::Page("n".into(), false))
    );
    let matches = data.rows("resume", false);
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[2].depth, 2);
    assert!(matches[2].item == Item::Page("n".into(), false));
    assert_eq!(data.preferences.expanded, HashSet::from(["Daily".into()]));
    data.toggle_pin("n".into());
    data.reveal_note("n");
    let rows = data.rows("", false);
    assert_eq!(rows[0].title, "Folders");
    assert_eq!(rows.iter().filter(|r| r.item == Item::Label).count(), 1);
    assert!(rows.iter().any(|r| r.item == Item::Page("n".into(), false)));
}

#[test]
fn persona_and_search_query_use_server_scope_and_escape_text() {
    assert_eq!(
        list_path(false, 200, ""),
        "/api/v1/knowledge/pages?limit=200&offset=200"
    );
    assert_eq!(
        list_path(true, 0, "R&D + #1"),
        "/api/v1/knowledge/pages?limit=200&offset=0&include_agent=true&audience=agent&q=R%26D+%2B+%231"
    );
    let batch: PageBatch = serde_json::from_value(
        json!({"columns":[],"rows":[{"id":"a","version_id":"v"}],"has_more":true}),
    )
    .unwrap();
    assert!(batch.has_more);
    assert_eq!(batch.rows[0].version_id.as_deref(), Some("v"));
}

#[test]
fn moves_preserve_filename_and_reject_cycles_and_unchanged_paths() {
    let target = Target::Page(Box::new(page("x", "Display title", "Research/Original")));
    assert_eq!(
        actions::destination(&target, "/Next/").unwrap(),
        "Next/Original"
    );
    assert_eq!(actions::destination(&target, "").unwrap(), "Original");
    assert!(actions::destination(&target, "Research").is_err());
    let folder = Target::Folder("Work/A".into());
    assert!(actions::destination(&folder, "Work/A/Below").is_err());
    assert!(actions::destination(&folder, "Work/A").is_err());
    assert_eq!(
        actions::destination(&folder, "Work/AB").unwrap(),
        "Work/AB/A"
    );
}

#[test]
fn metadata_is_revision_bound_and_never_resends_content() {
    let mut n = page("x", "Title", "A/Title");
    assert_eq!(
        actions::edit_body(&n, None, "B/Title").unwrap(),
        json!({"path":"B/Title","base_version_id":"v1"})
    );
    assert_eq!(
        actions::edit_body(&n, Some("New"), "A/New").unwrap(),
        json!({"title":"New","path":"A/New","base_version_id":"v1"})
    );
    assert_eq!(
        actions::page_path("abc-123").unwrap(),
        "/api/v1/knowledge/pages/abc-123"
    );
    assert!(actions::page_path("../other").is_err());
    let detail = json!(&n);
    assert!(actions::same_revision(&n, &detail));
    for key in ["id", "path", "title", "version_id"] {
        let mut changed = detail.clone();
        changed[key] = json!("changed");
        assert!(!actions::same_revision(&n, &changed));
    }
    n.version_id = None;
    assert!(actions::edit_body(&n, None, "X").is_err());
    assert!(!actions::same_revision(&n, &json!(&n)));
}

#[test]
fn quick_switch_headings_account_for_utf16_and_skip_fences() {
    let text = "🌳\n```\n# Example\n```\n## Étude";
    let headings = switcher::headings(text);
    assert_eq!(headings.len(), 1);
    assert_eq!(headings[0].text, "Étude");
    assert_eq!(headings[0].level.0, 2);
    assert_eq!(
        headings[0].utf16_location.0 as usize,
        text.split_once("Étude").unwrap().0.encode_utf16().count()
    );
}

#[test]
fn dirty_or_in_flight_edits_block_deletion() {
    assert!(actions::require_clean(false, false).is_ok());
    for (dirty, saving) in [(true, false), (false, true), (true, true)] {
        assert!(actions::require_clean(dirty, saving).is_err());
    }
}

#[test]
fn preferences_roundtrip_ordered_pins_and_folder_state_without_page_data() {
    let mut data = Catalog::default();
    data.notes
        .push(page("b", "Never serialized", "Work/Never serialized"));
    data.reveal_note("b");
    data.toggle_pin("b".into());
    data.toggle_pin("a".into());
    let v = json!(data.preferences);
    assert_eq!(v["pins"], json!(["b", "a"]));
    assert!(!v.to_string().contains("Never serialized"));
    let restored: Preferences = serde_json::from_value(v).unwrap();
    assert_eq!(restored.expanded, data.preferences.expanded);
    assert_eq!(restored.pins, data.preferences.pins);
}

#[test]
fn display_preferences_upgrade_and_collapsed_groups_do_not_hide_search_results() {
    let mut catalog = Catalog::default();
    catalog.notes.push(page("p", "Example", "Docs/Example"));
    catalog.preferences =
        serde_json::from_value(json!({"expanded":["Docs"],"pins":["p"]})).unwrap();
    assert!(!catalog.preferences.compact && !catalog.preferences.hide_previews);
    catalog.preferences.compact = true;
    catalog.preferences.hide_previews = true;
    catalog
        .preferences
        .collapsed
        .extend(["Folders".into(), "Pinned".into()]);
    let saved = serde_json::to_value(&catalog.preferences).unwrap();
    catalog.preferences = serde_json::from_value(saved).unwrap();
    assert!(catalog.preferences.compact && catalog.preferences.hide_previews);
    assert!(
        catalog
            .rows("", false)
            .iter()
            .all(|r| r.item == Item::Label)
    );
    assert!(
        catalog
            .rows("Example", false)
            .iter()
            .any(|r| r.item == Item::Page("p".into(), false))
    );
}
