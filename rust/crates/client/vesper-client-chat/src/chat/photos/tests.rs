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
