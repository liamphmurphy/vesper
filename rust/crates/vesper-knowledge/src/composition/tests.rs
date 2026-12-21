use super::*;

#[test]
fn only_public_subjects_and_current_turn_visual_requests() {
    assert_eq!(
        location("Weather in Portland oregon"),
        Some("Portland oregon")
    );
    assert_eq!(location("Weather in Portland tomorrow"), None);
    assert_eq!(
        performer("Compare Dua Lipa’s Future Nostalgia and Radical Optimism."),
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
    for bad in [
        format!("````md\n{md}\n````"),
        md.replace("https://", "file://"),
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
        let body = enrich(None, q, reply)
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
        assert_eq!(enrich(None, q, "Here's a text answer.").await, None);
    }
    for q in ["Weather in Portland", "Compare Dua Lipa’s albums"] {
        let input = "````markdown\n```ui\n<Weather location=\"Portland\" />\n```\n````";
        assert_eq!(enrich(None, q, input).await, None);
    }
}
