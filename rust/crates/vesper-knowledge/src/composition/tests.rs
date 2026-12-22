use super::*;

#[test]
fn only_public_subjects_and_current_turn_visual_requests() {
    assert_eq!(
        location("Weather in Portland oregon"),
        Some("Portland oregon")
    );
    assert_eq!(
        location("@Iris Weather in Portland oregon"),
        Some("Portland oregon")
    );
    assert_eq!(location("Weather in Portland tomorrow"), None);
    assert_eq!(
        performer("Compare Dua Lipa’s Future Nostalgia and Radical Optimism."),
        Some("Dua Lipa")
    );
    assert_eq!(
        performer("@Judy, compare Dua Lipa’s Future Nostalgia and Radical Optimism."),
        Some("Dua Lipa")
    );
    assert_eq!(
        performer("Tell me about Dua Lipa's albums"),
        Some("Dua Lipa")
    );
    assert!(!public_term("What is the weather?", "Private Project"));
    for q in [
        "Text-only weather",
        "No graphics",
        "without images",
        "no web please",
        "Just text",
    ] {
        assert!(!allowed(q));
    }
}

#[test]
fn previews_respect_fences_and_urls() {
    let md = "```ui\n<Image query=\"cover\" url=\"https://example.org/a.jpg\" />\n```";
    assert!(has_images(md));
    assert!(!has_images(&format!("````md\n{md}\n````")));
    assert_eq!(crate::linkpreview::previewable(md).len(), 1);
    let unclosed =
        "```ui\n<Row>\n  <Image query=\"Lithia Park\" url=\"https://example.org/lithia.jpg\" />\n";
    assert!(has_images(unclosed));
    assert!(!has_images(&format!("````md\n{unclosed}")));
    assert_eq!(
        crate::linkpreview::previewable(unclosed)[0].url,
        "https://example.org/lithia.jpg"
    );
    assert!(crate::linkpreview::previewable(&format!("````md\n{unclosed}")).is_empty());
    for bad in [
        format!("````md\n{md}\n````"),
        md.replace("https://", "file://"),
        md.replace("https://", "http://"),
        md.replace("example.org", "127.0.0.1"),
        md.replace("example.org", "example.org:9001"),
        md.replace("a.jpg", "a.jpg?signature=example"),
        md.replace("https://", "https://user@"),
    ] {
        assert!(crate::linkpreview::previewable(&bad).is_empty());
    }
}

#[tokio::test]
#[ignore = "live Open-Meteo and Apple catalog"]
async fn public_sources() {
    let cases = [
        ("Weather in Portland oregon", "It looks chilly.", "Oregon"),
        (
            "Compare Dua Lipa’s Future Nostalgia and Radical Optimism.",
            "The two albums differ.",
            "Radical Optimism",
        ),
        (
            "Compare Dua Lipa’s Future Nostalgia and Radical Optimism.",
            "```ui\n<Row><Image query=\"Future Nostalgia\"/><Image query=\"Radical Optimism\"/></Row><Tracks album=\"Future Nostalgia\"/>\n```",
            "Physical",
        ),
    ];
    for (q, reply, needle) in cases {
        let body = enrich(None, q, reply, None)
            .await
            .unwrap_or_else(|| panic!("no resolution for {q}"));
        assert!(
            body.contains(DATA) && body.contains(needle),
            "missing {needle}"
        );
        if q.starts_with("Compare") {
            let previews = crate::linkpreview::previewable(&body);
            assert_eq!(previews.len(), 2);
            if reply.starts_with("```ui") {
                let fetcher = crate::linkpreview::Fetcher::new().unwrap();
                for preview in previews {
                    let fetched = fetcher.fetch(&preview.url).await;
                    let bytes = fetched
                        .image
                        .expect("public artwork passed the image guard");
                    assert!(crate::linkpreview::image_dimensions(&bytes).is_some());
                }
            }
        }
    }
}

#[test]
fn the_model_cant_supply_or_inject_a_snapshot() {
    let body = "```ui\n<Weather location=\"Portland\" />\n@data {}\n```";
    let example = format!("````md\n{body}\n````");
    assert_eq!(without_snapshots(&example), example);
    assert_eq!(
        without_snapshots(body),
        "```ui\n<Weather location=\"Portland\" />\n```"
    );
    assert_eq!(
        without_snapshots(&format!("{body}\n{body}"))
            .matches(DATA)
            .count(),
        0
    );
}

#[tokio::test]
async fn respect_opt_out_and_unrelated_turns() {
    for q in [
        "No images. Compare her albums.",
        "What does this function do?",
        "Weather in Portland, no web",
        "Compare Sue’s projects and deadlines",
    ] {
        assert_eq!(enrich(None, q, "Here's a text answer.", None).await, None);
    }
    for q in ["Weather in Portland", "Compare Dua Lipa’s albums"] {
        let input = "````markdown\n```ui\n<Weather location=\"Portland\" />\n```\n````";
        assert_eq!(enrich(None, q, input, None).await, None);
    }
}

#[test]
fn never_look_up_a_pronoun_as_an_artist() {
    assert!(artist_name("H.E.R."));
    for pronoun in ["her", "his", "their"] {
        assert!(!artist_name(pronoun));
        assert_eq!(performer(&format!("compare {pronoun} albums")), None);
    }
}

#[test]
fn only_the_full_previous_name_can_be_reused() {
    let terms = Terms {
        question: "compare her albums",
        previous: Some("Dua Lipa"),
    };
    assert!(terms.permits("Dua Lipa"));
    for other in [
        "Dua",
        "Lipa",
        "Dua Lipa project",
        "Future Nostalgia",
        "Secret Project",
    ] {
        assert!(!terms.permits(other));
    }
}

#[test]
fn publisher_elements_round_trip_without_injecting_tags() {
    let page = "https://example.org/car?size=800&color=blue";
    let subject = r#"A "classic" & a GT"#;
    let element = image_element(page, subject).unwrap();
    let doc = composition::parse(&element, false).unwrap();
    assert_eq!(doc.root.children.len(), 1);
    assert_eq!(doc.root.children[0].get("url"), page);
    assert_eq!(doc.root.children[0].get("query"), subject);
    assert!(image_element(page, "bad\n```").is_none());
    assert!(image_element("http://example.org", "car").is_none());
}

#[tokio::test]
async fn tracks_scope_to_requested_albums_and_partial_deadlines_preserve_resolved_siblings() {
    let doc = composition::parse(
        r#"<Row><Image artist="Dua Lipa" query="Future Nostalgia"/><Image artist="Dua Lipa" query="Radical Optimism"/><Image url="https://example.org/stage.jpg" query="Live"/></Row><Tracks artist="Dua Lipa" album="Future Nostalgia"/>"#,
        false,
    )
    .unwrap();
    let (targets, direct) = collect_targets(&doc, "Compare Dua Lipa's albums", "Dua Lipa");
    assert_eq!(direct, vec!["https://example.org/stage.jpg".to_string()]);
    assert_eq!(targets.len(), 2);
    let fn_spec = targets
        .iter()
        .find(|t| t.title == "Future Nostalgia")
        .unwrap();
    let ro_spec = targets
        .iter()
        .find(|t| t.title == "Radical Optimism")
        .unwrap();
    assert!(
        fn_spec.tracks,
        "Future Nostalgia has <Tracks> and should request songs"
    );
    assert_eq!(
        fn_spec.ids.len(),
        2,
        "Image and Tracks share one catalog lookup"
    );
    assert!(
        !ro_spec.tracks,
        "Radical Optimism has no <Tracks> and must skip song lookup"
    );
    let fn_ids = fn_spec.ids.clone();
    let ro_ids = ro_spec.ids.clone();

    let deadline = Instant::now() + Duration::from_millis(40);
    let resources = bind_with(targets, deadline, |spec| async move {
        if spec.title == "Radical Optimism" {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Some(composition::Resource::Artwork {
            title: spec.title,
            artist: spec.who,
            url: "https://is1-ssl.mzstatic.com/image/thumb/Music/600x600bb.jpg".into(),
            source: "https://music.apple.com/us/album/1".into(),
            tracks: if spec.tracks {
                vec!["Don't Start Now".into()]
            } else {
                vec![]
            },
        })
    })
    .await;
    // Future Nostalgia binds both its <Image> and <Tracks> nodes even though Radical Optimism timed out.
    assert_eq!(resources.len(), 2);
    for id in &fn_ids {
        assert!(resources.contains_key(id));
    }
    for id in &ro_ids {
        assert!(!resources.contains_key(id));
    }
}
