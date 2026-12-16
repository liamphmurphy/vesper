use super::*;
use completion::{CandidateKind, match_trigger, rank_candidates};
use preview::{Destination, Preview, destination};
use toolbar::Tool;

#[test]
fn toolbar_round_trip_preserves_non_bmp_selection() {
    let source = "🙂 café🦀 東京";
    let selected = "🙂 ".len().."🙂 café🦀".len();
    let range = selection(source, selected.clone());
    assert_eq!(range, Utf16Range::new(3, 6));
    let bold = Tool::Wrap("**");
    let result = bold.transform(source, range).unwrap();
    assert_eq!(result.text, "🙂 **café🦀** 東京");
    assert_eq!(
        &result.text[byte_range(&result.text, result.selection)],
        "café🦀"
    );
    let plain = bold.transform(&result.text, result.selection).unwrap();
    assert_eq!(plain.text, source);
    assert_eq!(byte_range(source, plain.selection), selected);
}

#[test]
fn completion_uses_page_paths_and_replaces_existing_closers() {
    let pool = suggest::catalog(&json!({"rows":[
        {"title":"Roadmap", "path":"Work/Roadmap", "properties":{"tags":["Rust", "rust", "  "]}},
        {"title":"Unfiled","path":""}
    ]}));
    assert_eq!(
        pool.iter().filter(|r| r.kind == CandidateKind::Tag).count(),
        1
    );
    assert_eq!(pool.last().unwrap().insert_ref, "Unfiled");
    let text = "🦀 [[ro]] after";
    let trigger = match_trigger(text, utf16::utf16_len("🦀 [[ro")).unwrap();
    let ranked = rank_candidates(&pool, &trigger, Some(24));
    let insert = completion::insertion(&ranked[0], &trigger);
    let updated = completion::apply_insertion(&insert, text);
    assert_eq!(updated, "🦀 [[Work/Roadmap]] after");
    assert_eq!(
        &updated[utf16::utf16_to_byte(&updated, insert.new_caret_utf16)..],
        " after"
    );
}

#[test]
fn completion_separates_local_anchors_from_assets() {
    let text = "# Intro\n# INTRO\nParagraph ^p1\n```\n# ignored\n```";
    let rows = suggest::local_candidates(text);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].insert_ref, "Intro");
    assert_eq!(rows[1].insert_ref, "p1");
    let files = suggest::catalog(&json!({
        "attachments":[{"ref":"attachment:123/x.png","filename":"x.png"}],
        "items":[{"id":"456","kind":"image","title":"Picture"}]
    }));
    assert_eq!(files[0].insert_ref, "attachment:123/x.png");
    assert_eq!(files[1].insert_ref, "library:456/Picture");
}

#[test]
fn wiki_preview_skips_code_and_maps_task_edits_back_to_source() {
    let text = "🌿 [[Work/Meetings|Notes]] `[[literal]]`\n\n- [ ] Action";
    let view = Preview::build(text.into(), &Value::Null, &Default::default());
    assert!(
        view.rendered
            .contains("[Notes](wikilink:Work%2FMeetings%7CNotes)")
    );
    assert!(view.rendered.contains("`[[literal]]`"));
    let marker = view.rendered.find("[ ]").unwrap();
    assert_eq!(
        view.task_offset(marker..marker + 3),
        Some(text.find("[ ]").unwrap() + 1)
    );
    let Some(Destination::Wiki(link)) = destination("wikilink:Work%2FMeetings%7CNotes") else {
        panic!()
    };
    assert_eq!(link.target, "Work/Meetings");
    assert_eq!(link.alias.as_deref(), Some("Notes"));
}

#[test]
fn embedded_page_tasks_never_mutate_the_host() {
    let page = json!({"embeds":[{"ref":"![[Child]]","markdown":"- [ ] Other"}]});
    let view = Preview::build("![[Child]]\n- [ ] Local".into(), &page, &Default::default());
    let marker = view.rendered.find("[ ]").unwrap();
    assert_eq!(view.task_offset(marker..marker + 3), None);
    assert!(
        view.task_offset(view.rendered.rfind("[ ]").unwrap()..view.rendered.len())
            .is_some()
    );
}

#[test]
fn links_and_image_loads_are_constrained() {
    for url in [
        "javascript:alert(1)",
        "file:///tmp/file",
        "//host",
        "https://a:b@host/t",
        "https://a\\b",
    ] {
        assert!(destination(url).is_none());
    }
    assert!(matches!(
        destination("https://example.org"),
        Some(Destination::External)
    ));
    let text = "🦀\n## Team Plan\n";
    assert_eq!(
        &text[preview::anchor_range(text, "team-plan").unwrap()],
        "Team Plan"
    );
    let mut embed =
        json!({"available":true,"content_type":"image/png","url":"/api/v1/knowledge/assets/a-b"});
    assert_eq!(
        inline::media_path(&embed),
        Some("/api/v1/knowledge/assets/a-b")
    );
    for path in [
        "https://example.org",
        "/api/v1/knowledge/assets/../other",
        "/api/v1/library/a/content?q",
    ] {
        embed["url"] = json!(path);
        assert!(inline::media_path(&embed).is_none());
    }
}

#[test]
fn duplicate_tables_map_to_their_own_byte_ranges_after_wiki_links() {
    let table = "| Column | Value |\n| --- | --- |\n| a | b |";
    let source = format!("🦀 [[Work/Meetings|Notes]]\n\n{table}\n\n[[❄]]\n\n{table}");
    let rendered = Preview::build(source.clone().into(), &Value::Null, &Default::default());
    let offsets = rendered.table_offsets();
    assert_eq!(offsets.len(), 2);
    for ((shown, _), (raw, _)) in rendered
        .rendered
        .match_indices(table)
        .zip(source.match_indices(table))
    {
        assert_eq!(offsets[&shown], raw);
    }
}

#[test]
fn paste_uses_library_embeds_and_wraps_selected_prose() {
    let link = "https://example.org/library?item=01234567-89ab-cdef-0123-456789abcdef";
    let embed = paste_note_link("", Utf16Range::default(), link).unwrap();
    assert_eq!(
        embed.text,
        "![[library:01234567-89ab-cdef-0123-456789abcdef]]"
    );
    let wrapped = paste_note_link("🙂", Utf16Range::new(0, 2), link).unwrap();
    assert_eq!(wrapped.text, format!("[🙂]({link})"));
    assert!(paste_note_link("plain", Utf16Range::default(), "https://example.org").is_none());
}

#[test]
fn wiki_link_brackets_hide_until_the_caret_touches_the_link() {
    let text = "🦀 see [[Work/Roadmap|Plan]] and ![[cat.png]] then [[Inbox]]";
    let plan = text.find("[[Work").unwrap()..text.find(" and").unwrap();
    let inbox = text.rfind("[[Inbox").unwrap()..text.len();
    // Unfocused: every link hides its brackets; embeds are left to inline media.
    assert_eq!(
        links::concealed_links(text, None),
        vec![plan.clone(), inbox.clone()]
    );
    // A caret inside, or on either edge of, a link reveals only that link.
    for at in [plan.start, plan.start + 4, plan.end] {
        assert_eq!(
            links::concealed_links(text, Some(at..at)),
            vec![inbox.clone()]
        );
    }
    let away = text.find("then").unwrap();
    assert_eq!(links::concealed_links(text, Some(away..away)).len(), 2);
    // A selection spanning both links reveals both.
    assert!(links::concealed_links(text, Some(plan.start + 3..inbox.start + 3)).is_empty());
}

#[test]
fn hidden_brackets_are_transparent_and_the_link_keeps_a_chip() {
    let text = "a [[Note]] b";
    let decorations = links::link_decorations(text, None);
    let ranges: Vec<_> = decorations.iter().map(|d| &text[d.range.clone()]).collect();
    assert_eq!(ranges, ["[[", "Note", "]]"]);
    assert_eq!(decorations[0].style.color, Some(gpui::transparent_black()));
    assert_eq!(decorations[1].style.color, None);
    assert!(decorations.iter().all(|d| d.style.background_color.is_some()));
    // Unclosed or empty brackets are not links and stay visible.
    assert!(links::link_decorations("[[Note and [[]]", None).is_empty());
}
