use super::*;

fn hidden(text: &str, caret: Range<usize>) -> Vec<&str> {
    decorations(&scan(text), &caret)
        .into_iter()
        .filter(|d| d.style.fade_out == Some(1.))
        .map(|d| &text[d.range])
        .collect()
}

#[test]
fn links_fade_to_their_display_label_after_non_bmp_text() {
    // The shared scanner's label: an alias, else the last path component.
    let text = "🦀 See [[Work/Roadmap]] and [[Work/Meetings|Notes]].";
    assert_eq!(
        hidden(text, 0..0),
        ["[[Work/", "]]", "[[Work/Meetings|", "]]"]
    );
    let chips: Vec<_> = decorations(&scan(text), &(0..0))
        .into_iter()
        .filter(|d| d.style.background_color.is_some())
        .map(|d| &text[d.range])
        .collect();
    assert_eq!(chips, ["[[Work/Roadmap]]", "[[Work/Meetings|Notes]]"]);
}

#[test]
fn a_link_the_caret_or_selection_touches_shows_its_brackets() {
    let text = "[[One]] and [[Two]]";
    let two = text.find("[[Two").unwrap();
    for caret in [two..two, text.len()..text.len(), two + 3..two + 3] {
        assert_eq!(hidden(text, caret), ["[[", "]]"], "One stays hidden");
    }
    assert_eq!(hidden(text, 0..text.len()), Vec::<&str>::new());
    assert_eq!(hidden(text, 8..9), ["[[", "]]", "[[", "]]"]);
}

#[test]
fn unclosed_empty_code_and_embeds_keep_their_brackets() {
    assert_eq!(hidden("x [[Page]]", 0..0), ["[[", "]]"]);
    for text in [
        "[[draft",
        "[[]]",
        "`[[literal]]`",
        "![[attachment:a/sky.png]]",
    ] {
        // The caret sits away from the brackets, so only scanning keeps them.
        let text = format!("x {text}");
        assert_eq!(hidden(&text, 0..0), Vec::<&str>::new(), "{text}");
    }
}
