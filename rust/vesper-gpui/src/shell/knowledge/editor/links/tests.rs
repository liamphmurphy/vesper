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

// The caret observer reapplies the brackets on every editor notify, and the
// collection notifies on every set, so an unconditional set never settled and
// hung the app on any note with a link.
#[cfg(feature = "snapshots")]
#[gpui::test]
fn caret_observer_settles_on_a_note_with_links(cx: &mut gpui::TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let notifies = Rc::new(Cell::new(0));
    handle
        .update(cx, |_, w, cx| {
            ws.update(cx, |ws, cx| {
                ws.reset_note_editor(w, cx);
                let count = notifies.clone();
                cx.observe(&ws.knowledge.editor, move |_, _, _| {
                    count.set(count.get() + 1);
                    assert!(count.get() < 100, "the note editor keeps re-notifying");
                })
                .detach();
                ws.knowledge
                    .editor
                    .update(cx, |s, cx| s.set_value("See [[One]] and [[Two]].", w, cx));
                ws.sync_note_links(cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    notifies.set(0);
    // What a caret move or a page load does to the observer.
    handle
        .update(cx, |_, _, cx| {
            ws.update(cx, |ws, cx| {
                ws.knowledge.editor.update(cx, |_, cx| cx.notify())
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        notifies.get(),
        1,
        "a caret check with no change sets nothing"
    );
    let hidden = ws.read_with(cx, |ws, cx| {
        ws.knowledge
            .edit
            .links
            .hidden
            .as_ref()
            .unwrap()
            .get_ranges(cx)
    });
    assert_eq!(hidden.len(), 6, "two chips, each with two faded brackets");
}
