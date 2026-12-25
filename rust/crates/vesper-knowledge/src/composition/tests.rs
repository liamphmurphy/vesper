use super::*;
use crate::linkpreview::tests::{Resp, serve};

#[test]
fn opt_out_phrases_veto() {
    for q in [
        "Text-only weather",
        "No graphics",
        "without images",
        "no web please",
        "Just text",
    ] {
        assert!(!allowed(q), "{q}");
    }
    for q in [
        "Will there be snow/ice on the pass?",
        "What's the weather in Ashland?",
    ] {
        assert!(allowed(q), "{q}");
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
        (
            "What should I pack?",
            "```ui\n<Weather location=\"Portland, Oregon\" />\n```",
            "Oregon",
        ),
        (
            "Which should I play first?",
            "```ui\n<Row><Image artist=\"Dua Lipa\" query=\"Future Nostalgia\"/><Image artist=\"Dua Lipa\" query=\"Radical Optimism\"/></Row><Tracks artist=\"Dua Lipa\" album=\"Future Nostalgia\"/>\n```",
            "Physical",
        ),
    ];
    for (q, reply, needle) in cases {
        let body = enrich(None, q, reply)
            .await
            .unwrap_or_else(|| panic!("no resolution for {reply}"));
        assert!(
            body.contains(DATA) && body.contains(needle),
            "missing {needle}"
        );
        if reply.contains("<Tracks") {
            let previews = crate::linkpreview::previewable(&body);
            assert_eq!(previews.len(), 2);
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

/// Open-Meteo and the Apple catalog, standing in on a local server.
async fn providers() -> (
    Endpoints,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    tokio::task::JoinHandle<()>,
) {
    let (base, hits, task) = serve(|req| {
        let body = match req.path.as_str() {
            "/geo" => serde_json::json!({"results":[{"name":"Ashland","admin1":"Oregon","country":"United States","country_code":"US","latitude":42.19,"longitude":-122.71}]}),
            "/forecast" => serde_json::json!({"timezone":"America/Los_Angeles","hourly":{"time":["2026-12-22T10:00"],"temperature_2m":[3.0],"precipitation_probability":[20],"weather_code":[71]}}),
            "/search" if req.query.contains("entity=musicArtist") => {
                serde_json::json!({"results":[{"artistName":"Dua Lipa","artistId":1}]})
            }
            "/lookup" => serde_json::json!({"results":[{"collectionName":"Future Nostalgia","artistName":"Dua Lipa","collectionType":"Album","collectionId":5,"artworkUrl100":"https://is1-ssl.mzstatic.com/image/thumb/fn/100x100bb.jpg","collectionViewUrl":"https://music.apple.com/us/album/future-nostalgia/5"}]}),
            _ => return Resp::status(404),
        };
        Resp::ok("application/json", body.to_string().as_bytes())
    })
    .await;
    let at = Endpoints {
        geocode: format!("{base}/geo"),
        forecast: format!("{base}/forecast"),
        search: format!("{base}/search"),
        lookup: format!("{base}/lookup"),
    };
    (at, hits, task)
}

const ASHLAND: &str = "```ui\n<Weather location=\"Ashland, Oregon\" />\n```";

#[tokio::test]
async fn the_layout_names_the_subject_not_the_question() {
    let (at, hits, task) = providers().await;
    let body = enrich_at(
        None,
        "What should I pack for the weekend?",
        ASHLAND,
        at.clone(),
    )
    .await
    .expect("a declared Weather binds without the question naming the place");
    assert!(
        body.contains(DATA) && body.contains("\"place\":\"Ashland, Oregon\""),
        "{body}"
    );
    assert!(
        hits.lock()
            .unwrap()
            .iter()
            .any(|h| h.contains("name=Ashland")),
        "only the layout's location goes to the geocoder"
    );
    // These used to block every lookup; nothing is taken from the question now.
    for q in [
        "Will there be snow/ice on the pass?",
        "Plan a weekend for @Iris at https://example.org/cabin",
        "Plan the drive in `maps`",
        "Plan a long weekend in the mountains. ".repeat(40).as_str(),
    ] {
        assert!(
            enrich_at(None, q, ASHLAND, at.clone()).await.is_some(),
            "{q}"
        );
    }
    let cover = "```ui\n<Image query=\"Future Nostalgia\" artist=\"Dua Lipa\" />\n```";
    let body = enrich_at(None, "Which record should I start with?", cover, at)
        .await
        .expect("the node's artist names the album");
    assert!(
        body.contains("600x600bb") && body.contains("music.apple.com"),
        "{body}"
    );
    task.abort();
}

#[tokio::test]
async fn vesper_never_searches_for_a_picture_or_overrides_a_veto() {
    let (at, hits, task) = providers().await;
    let reply = "```ui\n<Row><Image query=\"Midsommar\" /><Image query=\"Midsommar\" kind=\"movie\" /><Image query=\"Future Nostalgia\" artist=\"her\" /></Row>\n```";
    let doc = composition::parse(reply.split('\n').nth(1).unwrap(), false).unwrap();
    assert!(collect_targets(&doc).0.is_empty());
    let cover = "```ui\n<Image query=\"Future Nostalgia\" artist=\"Dua Lipa\" />\n```";
    for (q, reply) in [
        ("What should I watch tonight?", reply),
        ("Weather for the trip, text only", ASHLAND),
        ("No images. Which album first?", cover),
        ("Weather in Ashland", "Here's a text answer."),
        (
            "Weather in Ashland",
            "````markdown\n```ui\n<Weather location=\"Ashland\" />\n```\n````",
        ),
    ] {
        assert_eq!(enrich_at(None, q, reply, at.clone()).await, None, "{q}");
    }
    assert!(
        hits.lock().unwrap().is_empty(),
        "{:?}",
        hits.lock().unwrap()
    );
    task.abort();
}

#[test]
fn never_look_up_a_pronoun_as_an_artist() {
    assert!(artist_name("H.E.R."));
    for pronoun in ["her", "his", "their"] {
        assert!(!artist_name(pronoun));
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
    let (targets, direct) = collect_targets(&doc);
    assert_eq!(direct, vec!["https://example.org/stage.jpg".to_string()]);
    assert_eq!(targets.len(), 2);
    assert_eq!(main_artist(&targets).as_deref(), Some("Dua Lipa"));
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
        Some(Resource::Artwork {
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

#[test]
fn image_queries_pair_each_composed_url_with_its_subject() {
    let reply = "Intro\n```ui\n<Row><Image url=\"https://example.org/gt3\" query=\"Porsche 911 GT3\" /><Image url=\" https://example.org/gt3\" query=\"Other\" /><Image query=\"Midsommar\" /><Image url=\"http://example.org/plain.jpg\" query=\"Plain\" /></Row>\n```\n````md\n```ui\n<Image url=\"https://example.org/quoted.jpg\" query=\"Quoted\" />\n```\n````\n```ui\n<Image url=\"https://example.org/lake.jpg\" query=\"Crater Lake\" />\n";
    let image = |url: &str, query: &str| ComposedImage {
        url: url.into(),
        query: query.into(),
        kind: String::new(),
    };
    assert_eq!(
        image_queries(reply),
        vec![
            image("https://example.org/gt3", "Porsche 911 GT3"),
            image("https://example.org/lake.jpg", "Crater Lake"),
        ]
    );
    assert!(image_queries("No layout").is_empty());
}

/// Neon's Emma Stone shelf: every film poster came from English Wikipedia,
/// whose non-free posters are about 220 pixels wide, so the photo floor left
/// four of five frames empty. The Shelf's kind makes them posters.
#[test]
fn a_shelf_of_film_posters_from_wikipedia_is_shown() {
    let reply = "```ui\n<Subject title=\"Emma Stone\" kind=\"person\"><Image url=\"https://example.org/emma\" query=\"Emma Stone\" /></Subject>\n<Shelf title=\"Signature films\" kind=\"film\">\n  <Item title=\"Easy A\"><Image url=\"https://example.org/easy-a\" query=\"Easy A\" /></Item>\n  <Item title=\"Cruella\"><Image url=\"https://example.org/cruella\" query=\"Cruella\" kind=\"person\" /></Item>\n</Shelf>\n```";
    let kinds: Vec<_> = image_queries(reply)
        .into_iter()
        .map(|i| (i.query, i.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            ("Emma Stone".to_owned(), "person".to_owned()),
            ("Easy A".to_owned(), "film".to_owned()),
            ("Cruella".to_owned(), "person".to_owned()),
        ]
    );
    let mut poster = fetched(
        "https://en.wikipedia.org/wiki/Easy_A",
        "Easy A - Wikipedia",
        "https://upload.wikimedia.org/wikipedia/en/5/5c/Easy_A_poster.jpg",
        220,
        325,
    );
    poster.final_url = poster.url.clone();
    assert!(depicts("Easy A", "film", &poster));
    assert!(!depicts("Easy A", "", &poster), "a photo needs 320 pixels");
    assert!(!depicts("Easy A", "person", &poster));
}

fn fetched(url: &str, title: &str, image: &str, width: i32, height: i32) -> LinkPreview {
    LinkPreview {
        id: Uuid::nil(),
        workspace_id: Uuid::nil(),
        url: url.into(),
        kind: if title.is_empty() { "image" } else { "site" }.into(),
        title: title.into(),
        description: String::new(),
        site: String::new(),
        video_id: String::new(),
        blob_key: "link-previews/x".into(),
        image_type: "image/jpeg".into(),
        fetched_at: chrono::Utc::now(),
        final_url: String::new(),
        image_source: image.into(),
        image_width: Some(width),
        image_height: Some(height),
        image_hashes: vec![],
        image_is_icon: false,
    }
}

#[test]
fn page_icons_cannot_illustrate_a_subject_even_with_an_opaque_filename() {
    let mut preview = fetched(
        "https://www.example.org/profile",
        "Cailee Spaeny",
        "https://cdn.example.org/45a12.png",
        512,
        512,
    );
    assert!(depicts("Cailee Spaeny", "", &preview));
    preview.image_is_icon = true;
    assert!(!depicts("Cailee Spaeny", "", &preview));
}

#[test]
fn a_profile_title_does_not_turn_publisher_art_into_a_portrait() {
    let url = "https://goldenglobes.example/person/cailee-spaeny/";
    let mut page = fetched(url, "Cailee Spaeny | Golden Globes", "", 800, 800);
    page.site = "Golden Globes".into();
    for file in [
        "Golden-Globes-800x800.jpg",
        "goldenglobes.png",
        "cropped-Golden%20Globes.png",
        "site-icon-512x512.png",
        "og-default.jpg",
        "apple-touch-icon.png?v=3",
        "default-og-image.webp",
    ] {
        page.image_source = format!("https://cdn.example/uploads/{file}");
        assert!(!depicts("Cailee Spaeny", "", &page), "{file}");
    }
    for file in [
        "Cailee-Spaeny-Golden-Globes.jpg",
        "4f1c2b.jpg",
        "icon-awards-portrait.png",
    ] {
        page.image_source = format!("https://cdn.example/uploads/{file}");
        assert!(depicts("Cailee Spaeny", "", &page), "{file}");
    }
    page.site = "www.goldenglobes.example".into();
    page.image_source = "https://cdn.example/Golden_Globes.jpg?width=800".into();
    assert!(!depicts("Cailee Spaeny", "", &page));
    assert!(depicts("Golden Globes", "", &page));
    page.title.clear();
    assert!(!depicts("Cailee Spaeny", "", &page));
    page.image_source = "https://cdn.example/Golden-Globes/4f1c2b.jpg".into();
    assert!(depicts("Cailee Spaeny", "", &page));

    let mut direct = fetched(
        "https://example.org/go",
        "",
        "https://example.org/go",
        800,
        800,
    );
    direct.final_url = "https://cdn.example/site-icon-512x512.png".into();
    assert!(!depicts("Cailee Spaeny", "", &direct));
    direct.final_url = "https://cdn.example/4f1c2b.jpg".into();
    assert!(depicts("Cailee Spaeny", "", &direct));
}

#[test]
fn a_composed_image_must_be_safe_and_show_its_subject() {
    let photo = "https://cdn.example.org/media/4f1c2b.jpg";
    let product = fetched(
        "https://www.example.com/models/911/",
        "911 GT3 | Porsche USA",
        photo,
        1600,
        900,
    );
    assert!(depicts("Porsche 911 GT3 exterior", "", &product));
    let unrelated = fetched(
        "https://www.example.com/blog/1234",
        "Ten best road trips in Europe",
        photo,
        1600,
        900,
    );
    assert!(!depicts("Porsche 911 GT3", "", &unrelated));
    // Half the words, rounded up: two of four pass, one of four fails.
    let park = fetched("https://example.org/p/1", "Lithia Park", photo, 1200, 800);
    assert!(depicts("Lithia Park, Ashland Oregon", "", &park));
    let guide = fetched(
        "https://example.org/p/1",
        "Oregon travel guide",
        photo,
        1200,
        800,
    );
    assert!(!depicts("Lithia Park, Ashland Oregon", "", &guide));
    // A search redirect is judged by the page it landed on.
    let mut redirected = fetched(
        "https://vertexaisearch.cloud.google.com/grounding-api-redirect/AbC123",
        "The new model | Porsche",
        photo,
        1600,
        900,
    );
    redirected.final_url = "https://www.example.com/models/911-gt3".into();
    assert!(depicts("Porsche 911 GT3", "", &redirected));
    // A direct image has no page to check: safety alone decides.
    let direct = fetched(photo, "", "", 1600, 900);
    assert!(depicts("Porsche 911 GT3", "", &direct));
    for (preview, why) in [
        (fetched(photo, "", "", 200, 150), "tiny"),
        (fetched(photo, "", "", 2000, 400), "banner aspect"),
        (
            fetched(
                "https://www.example.com/models/911-gt3",
                "Porsche 911 GT3",
                "https://www.example.com/assets/logo.png",
                1200,
                1200,
            ),
            "logo",
        ),
        (
            fetched(
                "https://github.com/porsche/911-gt3",
                "Porsche 911 GT3",
                photo,
                1200,
                630,
            ),
            "developer site card",
        ),
        (
            LinkPreview {
                blob_key: String::new(),
                ..fetched(photo, "", "", 1600, 900)
            },
            "no image",
        ),
    ] {
        assert!(!depicts("Porsche 911 GT3", "", &preview), "{why}");
    }
}

/// Neon's Emma Stone shelf linked La La Land to Wikipedia's accolades list,
/// whose lead image is the director: the one frame that loaded showed Damien
/// Chazelle. A Wikimedia file must name the subject; other hosts' opaque
/// filenames still prove nothing.
#[test]
fn a_wikimedia_file_must_name_the_subject() {
    let mut accolades = fetched(
        "https://en.wikipedia.org/wiki/List_of_accolades_received_by_La_La_Land",
        "List of accolades received by La La Land - Wikipedia",
        "https://upload.wikimedia.org/wikipedia/commons/5/54/Damien_Chazelle_%28cropped%29.jpg?utm_source=en.wikipedia.org",
        720,
        960,
    );
    assert!(!depicts("La La Land", "film", &accolades));
    accolades.image_source =
        "https://upload.wikimedia.org/wikipedia/en/a/ab/La_La_Land_%28film%29.png".into();
    assert!(depicts("La La Land", "film", &accolades));

    let portrait = fetched(
        "https://en.wikipedia.org/wiki/Emma_Stone",
        "Emma Stone - Wikipedia",
        "https://thumb.wikimedia.org/wikipedia/commons/thumb/2/23/Emma_Stone_at_the_2025_Venice_Film_Festival-6313_%28cropped%29.jpg/960px-Emma_Stone_at_the_2025_Venice_Film_Festival-6313_%28cropped%29.jpg",
        960,
        1277,
    );
    assert!(depicts("Emma Stone", "person", &portrait));
    // A direct Wikimedia file is judged by its own name too.
    let direct = fetched(
        "https://upload.wikimedia.org/wikipedia/commons/5/54/Damien_Chazelle_%28cropped%29.jpg",
        "",
        "",
        720,
        960,
    );
    assert!(!depicts("Emma Stone", "person", &direct));
    assert!(depicts("Damien Chazelle", "person", &direct));
    // Elsewhere an opaque name is no evidence against the page.
    let elsewhere = fetched(
        "https://www.biography.com/actors/florence-pugh",
        "Florence Pugh",
        "https://hips.hearstapps.com/hmg-prod/images/gettyimages-1205209881.jpg",
        1200,
        600,
    );
    assert!(depicts("Florence Pugh", "person", &elsewhere));
}
