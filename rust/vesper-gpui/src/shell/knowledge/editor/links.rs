//! Wiki links hide their `[[` and `]]` until the caret enters the link, as the
//! SwiftUI live preview did. The Markdown buffer keeps the brackets, so
//! selection, undo and saving never see a difference.
//!
//! gpui 0.3 text runs have no per-run font size and `EditorState` rejects
//! inline tokens, so a hidden bracket keeps its advance width. The link gets a
//! tinted background that turns that space into chip padding instead of a gap.
use super::*;
use gpui_component::input::TextDecoration;

const LINK_BACKGROUND: u32 = 0x57adff1f;

/// The byte ranges of links whose brackets are hidden. A link is revealed
/// while the focused caret or selection touches it, including either edge, so
/// typing right after `]]` or arrowing into the link shows the brackets.
pub(super) fn concealed_links(text: &str, caret: Option<Range<usize>>) -> Vec<Range<usize>> {
    let caret = caret.map(|bytes| selection(text, bytes));
    let (mut byte, mut unit) = (0, 0);
    let mut links = Vec::new();
    for token in syntax::scan(text) {
        if !matches!(token.kind, SyntaxKind::WikiLink { .. }) || token.range.location < unit {
            continue;
        }
        if caret.is_some_and(|caret| syntax::intersects(token.range, caret)) {
            continue;
        }
        // Wiki links are scanned in order. Only walk the intervening text once.
        let start = byte + utf16::utf16_to_byte(&text[byte..], token.range.location - unit);
        let end = start + utf16::utf16_to_byte(&text[start..], token.range.length);
        (byte, unit) = (end, token.range.end());
        let link = &text[start..end];
        if link.len() > 4 && link.starts_with("[[") && link.ends_with("]]") {
            links.push(start..end);
        }
    }
    links
}

pub(super) fn link_decorations(text: &str, caret: Option<Range<usize>>) -> Vec<TextDecoration> {
    let chip = HighlightStyle {
        background_color: Some(rgba(LINK_BACKGROUND).into()),
        ..Default::default()
    };
    let hidden = HighlightStyle {
        color: Some(gpui::transparent_black()),
        ..chip
    };
    concealed_links(text, caret)
        .into_iter()
        .flat_map(|link| {
            [
                TextDecoration::new(link.start..link.start + 2, hidden),
                TextDecoration::new(link.start + 2..link.end - 2, chip),
                TextDecoration::new(link.end - 2..link.end, hidden),
            ]
        })
        .collect()
}

impl Workspace {
    /// Recompute after every text change and caret move. Unfocused editors hide
    /// every link's brackets.
    pub(in crate::shell::knowledge) fn update_link_markers(
        &mut self,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let k = &mut self.knowledge;
        let state = k.editor.read(cx);
        let caret = state
            .focus_handle(cx)
            .is_focused(w)
            .then(|| state.selected_range());
        let decorations = link_decorations(&state.value(), caret);
        if let Some(links) = &k.edit.links {
            links.set(decorations, cx);
        } else if !decorations.is_empty() {
            k.edit.links = Some(
                k.editor
                    .update(cx, |s, cx| s.create_decorations_collection(decorations, cx)),
            );
        }
    }
}
