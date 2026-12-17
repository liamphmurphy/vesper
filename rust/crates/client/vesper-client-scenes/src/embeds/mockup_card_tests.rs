use super::*;

fn shown(review: EmMockupReview) -> EmMockupShown {
    EmMockupShown {
        label: "v2".into(),
        note: "  All tools moves to the end of Tools \n".into(),
        is_first: false,
        review,
        reviewer: Some("you".into()),
        reviewed_at: Some("2:14 PM".into()),
        pins: 1,
    }
}

#[test]
fn card_text_names_who_decided_and_when() {
    let text = em_mockup_card_text(shown(EmMockupReview::Approved));
    assert_eq!(text.status.label, "Approved by you · 2:14 PM");
    assert_eq!(text.status.tone, "done");
    assert_eq!(
        text.change,
        Some(EmMockupChange {
            heading: "What changed in v2".into(),
            note: "All tools moves to the end of Tools".into(),
        })
    );
    assert_eq!(text.comments.as_deref(), Some("1 comment"));

    let mut requested = shown(EmMockupReview::ChangesRequested);
    requested.reviewer = None;
    requested.pins = 3;
    let text = em_mockup_card_text(requested);
    assert_eq!(text.status.label, "Changes requested · 2:14 PM");
    assert_eq!(text.comments.as_deref(), Some("3 comments"));

    // A pending review waits on the person, whoever reviewed an older one.
    let text = em_mockup_card_text(shown(EmMockupReview::Pending));
    assert_eq!(text.status.label, "Waiting for you");
    assert_eq!(text.status.tone, "review");
}

#[test]
fn card_text_skips_change_line_for_first_or_unnoted_versions() {
    let mut first = shown(EmMockupReview::Pending);
    first.is_first = true;
    assert_eq!(em_mockup_card_text(first).change, None);
    let mut blank = shown(EmMockupReview::Pending);
    blank.note = " \n".into();
    blank.pins = 0;
    let text = em_mockup_card_text(blank);
    assert_eq!(text.change, None);
    assert_eq!(text.comments, None);
}
