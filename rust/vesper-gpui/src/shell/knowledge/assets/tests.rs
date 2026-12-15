use super::*;

use std::path::Path;

fn photo() -> Value {
    json!({"ref":"![[attachment:abc-123/雪.png]]", "title":"雪.png", "kind":"file",
         "content_type":"image/png", "url":"/api/v1/knowledge/assets/abc-123","available":true})
}

#[test]
fn authenticated_requests_require_a_single_same_origin_asset_component() {
    assert_eq!(
        asset_id("/api/v1/knowledge/assets/abc-123"),
        Some("abc-123")
    );
    for path in [
        "https://host/api/v1/knowledge/assets/id",
        "//host/api/v1/knowledge/assets/id",
        "/api/v1/knowledge/assets/",
        "/api/v1/knowledge/assets/..",
        "/api/v1/knowledge/assets/id/other",
        "/api/v1/knowledge/assets/id\\other",
        "/api/v1/knowledge/assets/%2e%2e",
        "/api/v1/knowledge/assets/id?q=x",
        "/api/v1/knowledge/assets/id#anchor",
        "/api/v1/library/id/content",
    ] {
        let mut file = photo();
        file["url"] = json!(path);
        let list = cards(&json!({"embeds":[file]}));
        assert!(list[0].asset.is_none(), "{path}");
    }
}

#[test]
fn only_resolved_assets_are_fetchable_and_pages_are_literal() {
    let mut missing = photo();
    missing["ref"] = json!("![[missing.png]]");
    missing["available"] = json!(false);
    let page = json!({"ref":"![[Plan#Next]]", "kind":"page", "markdown":"<b>Now</b>\n![[nested]]",
        "available":true, "url":"/api/v1/knowledge/assets/abc-123"});
    let list = cards(&json!({"embeds":[photo(),missing,page,photo(),null]}));
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].asset.as_deref(), Some("abc-123"));
    assert!(list[0].image);
    assert_eq!(list[0].title, "雪.png");
    assert!(list[1].asset.is_none());
    assert_eq!(list[1].detail, "Unavailable");
    assert!(list[2].asset.is_none());
    assert_eq!(list[2].page.as_deref(), Some("Plan#Next"));
    assert_eq!(list[2].detail, "Page · <b>Now</b> ![[nested]]");
}

#[test]
fn upload_response_is_bound_to_its_id_and_cannot_add_markdown() {
    let response = json!({"id":"abc-123","ref":"attachment:abc-123/雪.png",
        "url":"/api/v1/knowledge/assets/abc-123","filename":"雪.png","size_bytes":19,"content_type":"image/png"});
    assert_eq!(
        upload::upload_ref(response.clone()).unwrap(),
        "attachment:abc-123/雪.png"
    );
    for (field, value) in [
        ("id", "other"),
        ("url", "/api/v1/knowledge/assets/other"),
        ("ref", "attachment:xyz/雪.png"),
        ("ref", "attachment:abc-123/ok]]\n![[other"),
        ("ref", "attachment:abc-123/x|alias"),
    ] {
        let mut bad = response.clone();
        bad[field] = json!(value);
        assert!(upload::upload_ref(bad).is_err());
    }
}

#[test]
fn insertion_follows_utf8_selection_and_preserves_batch_order() {
    let refs = ["attachment:1/a".to_string(), "attachment:2/b".to_string()];
    let block = "![[attachment:1/a]]\n![[attachment:2/b]]\n";
    assert_eq!(upload::insertion("雪\n", 4, &refs).unwrap(), block);
    assert_eq!(upload::insertion("", 0, &refs).unwrap(), block);
    assert_eq!(
        upload::insertion("雪!", 3, &refs).unwrap(),
        format!("\n{block}")
    );
    assert!(upload::insertion("雪!", 2, &refs).is_none());
}

#[test]
fn changed_text_or_caret_needs_an_explicit_insertion() {
    let start = upload::Anchor {
        text: "abcd".into(),
        selection: 1..2,
    };
    assert!(
        start
            != upload::Anchor {
                text: "abXd".into(),
                selection: 1..2
            }
    );
    assert!(
        start
            != upload::Anchor {
                text: "abcd".into(),
                selection: 2..2
            }
    );
}

#[test]
fn page_change_discards_previous_downloads_uploads_and_preview() {
    let mut state = Assets::default();
    let note = json!({"embeds":[photo()]});
    state.refresh(1, &note);
    state.saved.insert("abc-123".into(), "/user/saved".into());
    state.uploading = Some("Uploading".into());
    state.picture = Some(("abc-123".into(), Picture::Loading));
    state.pending.push("attachment:1/a".into());
    state.refresh(1, &note);
    assert!(state.saved.contains_key("abc-123"));
    state.refresh(2, &note);
    assert!(state.saved.is_empty() && state.pending.is_empty());
    assert!(state.uploading.is_none() && state.picture.is_none());
}

#[test]
fn downloads_use_leaf_names_and_only_offer_open_for_documents() {
    assert_eq!(
        download::suggested_name("../../other\\report.pdf"),
        "report.pdf"
    );
    assert_eq!(download::suggested_name(".."), "attachment");
    assert_eq!(download::suggested_name(".hidden\u{202e}\r\n"), "hidden");
    assert!(download::can_open(Path::new("report.PDF")));
    assert!(!download::can_open(Path::new("photo.png.desktop")));
    assert!(!download::can_open(Path::new("run.command")));
}

#[test]
fn save_copy_is_private_and_does_not_overwrite() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!(
        "vesper-gpui-asset-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    download::write_copy(&path, b"original").unwrap();
    assert!(download::write_copy(&path, b"replacement").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_preceding_save_does_not_lose_the_new_preview_selection() {
    let mut state = Assets::default();
    let previous = json!({"ref":"![[Plan]]","kind":"page","available":true});
    let earlier = json!({"embeds":[previous]});
    state.refresh(4, &earlier);
    state.inserted = Some("![[attachment:abc-123/雪.png]]".into());
    state.refresh(4, &earlier);
    assert_eq!(state.selected().unwrap().page.as_deref(), Some("Plan"));
    state.refresh(4, &json!({"embeds":[previous,photo()]}));
    assert_eq!(state.selected().unwrap().asset.as_deref(), Some("abc-123"));
    assert!(state.inserted.is_none());
}
