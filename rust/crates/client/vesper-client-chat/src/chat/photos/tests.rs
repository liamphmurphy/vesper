use super::*;

#[test]
fn introductions_followups_opt_out_and_new_subjects() {
    let previous = Some("Alex Rivera");
    for q in [
        "What was Alex Rivera’s first movie?",
        "What's her first film?",
        "Is she married?",
        "How did she get into acting?",
        "How old is she?",
        "Text only, what did she wear?",
        "Show me more code",
    ] {
        assert_eq!(Plan::new(q, None, previous, false).limit, 0, "{q}");
    }
    assert_eq!(
        Plan::new("Who is Alex Rivera?", previous, None, false).limit,
        1
    );
    assert_eq!(
        Plan::new("Tell me about Alex Rivera", previous, previous, true).limit,
        0
    );
    assert_eq!(
        Plan::new("Who is Sam Reed?", Some("Sam Reed"), previous, false).limit,
        1
    );
    for q in [
        "Show me more photos of her",
        "How has her style evolved?",
        "What are her best films?",
        "Show me Alex Rivera's most striking outfits",
    ] {
        assert_eq!(Plan::new(q, None, previous, false).limit, 6, "{q}");
    }
}

fn sample(title: &str) -> TopicImageCandidate {
    TopicImageCandidate {
        source_url: "https://publisher.example/feature".into(),
        image_path: "cached".into(),
        title: title.into(),
        site: "News".into(),
        width: Some(640),
        height: Some(900),
    }
}

#[test]
fn must_match_subject_and_requested_appearance_even_when_intro_is_neutral() {
    let plan = Plan::new(
        "What did she wear to the Oscars in 2024?",
        None,
        Some("Alex Rivera"),
        false,
    );
    assert_eq!(plan.limit, 1);
    for bad in [
        "Alex Rivera portrait",
        "Alex Rivera Oscars dress 2023",
        "Sam Reed Oscars dress 2024",
        "Alex Rivera Cannes dress 2024",
    ] {
        assert!(plan.score(&sample(bad), None, "").is_none(), "{bad}");
    }
    let photo = sample("Alex Rivera Oscars gown 2024");
    assert!(plan.score(&photo, None, "").is_some());
    assert!(plan.score(&sample(""), Some(&photo.title), "").is_some());
    assert!(
        plan.score(
            &TopicImageCandidate {
                width: Some(80),
                ..photo
            },
            None,
            ""
        )
        .is_none()
    );
}

#[test]
fn prefer_a_full_length_publisher_photo_to_a_cropped_gallery_pick() {
    let plan = Plan::new(
        "Show three of her red carpet outfits",
        None,
        Some("Alex Rivera"),
        false,
    );
    assert_eq!(plan.limit, 3);
    assert!(
        plan.score(&sample("Alex Rivera cropped"), Some("green dress"), "")
            .is_none()
    );
    assert!(
        plan.score(&sample("Alex Rivera at the premiere"), None, "A green gown")
            .is_some()
    );
}

#[test]
fn history_recognizes_reencoded_and_center_cropped_copies() {
    let a = Seen {
        source: "a".into(),
        pixels: 1,
        hashes: vec![123456789, 0xfedcba98],
    };
    let b = Seen {
        source: "b".into(),
        pixels: 2,
        hashes: vec![0xfedcba99],
    };
    assert!(a.matches(&b));
    assert!(!a.matches(&Seen {
        hashes: vec![0x8923edac],
        ..b
    }));
}

#[test]
fn contextual_look_requests_and_gallery_followups() {
    let previous = Some("Florence Pugh");
    let two_looks = Plan::new("Show me the two looks", None, previous, false);
    assert_eq!(two_looks.limit, 2);
    assert_eq!(two_looks.gallery_limit(), 2);

    assert_eq!(
        Plan::new("Show me her looks", None, previous, false).limit,
        6
    );
    assert_eq!(
        Plan::new("Show me three red carpet looks", None, previous, false).limit,
        3
    );
    assert_eq!(
        Plan::new("Show me both photos", None, previous, false).limit,
        2
    );

    // Verb uses of "looks" stay non-visual.
    for q in [
        "It looks great",
        "She looks happy",
        "Which one looks better?",
        "That looks broken",
        "All looks good",
    ] {
        let plan = Plan::new(q, None, previous, false);
        assert_eq!(plan.limit, 0, "{q}");
        assert_eq!(plan.gallery_limit(), 0, "{q}");
    }

    // Contextual deictic requests stay conservative for automatic image search
    // while allowing an explicitly authored gallery to open inline.
    for (q, expected) in [
        ("Show me both", 2),
        ("Let me see both", 2),
        ("Show me the two", 2),
        ("Let me see them", 6),
        ("Show me those", 6),
        ("Can I see them?", 6),
    ] {
        let plan = Plan::new(q, None, previous, false);
        assert_eq!(plan.limit, 0, "{q}");
        assert_eq!(plan.gallery_limit(), expected, "{q}");
    }

    // Explicit text-only preferences veto both automatic and authored galleries.
    for q in [
        "Text only, show me the two looks",
        "No photos, show me both",
        "Don't show them",
    ] {
        let plan = Plan::new(q, None, previous, false);
        assert_eq!(plan.limit, 0, "{q}");
        assert_eq!(plan.gallery_limit(), 0, "{q}");
    }

    // Factual follow-ups stay suppressed for both automatic and authored galleries.
    let factual = Plan::new("What was her first movie?", None, previous, false);
    assert_eq!(factual.limit, 0);
    assert_eq!(factual.gallery_limit(), 0);
    assert!(
        factual
            .score_for_gallery(&sample("Florence Pugh debut"), None, "")
            .is_none()
    );

    // score_for_gallery admits valid authored gallery candidates for contextual
    // follow-ups while score keeps auto-discovery suppressed.
    let both = Plan::new("Show me both", None, previous, false);
    let candidate = sample("Florence Pugh premiere");
    assert!(both.score(&candidate, None, "").is_none());
    assert!(both.score_for_gallery(&candidate, None, "").is_some());

    // Text-only veto blocks score_for_gallery too.
    let vetoed = Plan::new("Text only, show me both", None, previous, false);
    assert!(vetoed.score_for_gallery(&candidate, None, "").is_none());

    // suppress() clears both auto-discovery and contextual gallery expansion.
    let mut suppressed = both.clone();
    suppressed.suppress();
    assert_eq!(suppressed.limit, 0);
    assert_eq!(suppressed.gallery_limit(), 0);

    // Looks follow-up sets fashion filtering while keeping valid style evidence.
    let look_photo = sample("Florence Pugh Dune premiere look");
    assert!(two_looks.score(&look_photo, None, "").is_some());
    assert!(two_looks.score_for_gallery(&look_photo, None, "").is_some());
    let cropped = sample("Florence Pugh cropped");
    assert!(
        two_looks
            .score_for_gallery(&cropped, Some("green dress"), "")
            .is_none()
    );
    // Opaque CDN URL passes when authored gallery description/title supplies style context.
    let cdn = TopicImageCandidate {
        source_url: "https://cdn.example.com/uploads/12345.jpg".into(),
        ..sample("")
    };
    assert!(
        two_looks
            .score_for_gallery(&cdn, Some("Custom Valentino"), "")
            .is_none()
    );
    assert!(
        two_looks
            .score_for_gallery(&cdn, Some("Custom Valentino"), "Dune premiere looks")
            .is_some()
    );
}
