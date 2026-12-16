//! Wiki links read as their label while editing: `[[`, `]]` and an alias's
//! `Target|` fade out. The Markdown keeps them, so selection, undo and saving
//! are unchanged, and a link the caret or selection touches shows them again
//! so it can be edited.
use super::*;
use gpui_component::input::{TextDecoration, TextDecorationCollection};

struct Link {
    bytes: Range<usize>,
    syntax: Vec<Range<usize>>,
}

#[derive(Default)]
pub(super) struct Links {
    // Rescanned on text changes only; caret moves just filter this list.
    links: Vec<Link>,
    hidden: Option<TextDecorationCollection>,
    // What `hidden` last received. `TextDecorationCollection::set` notifies the
    // editor even when nothing changed, and this runs from the editor's
    // observer, so setting unconditionally re-notifies forever and hangs the UI.
    applied: Option<Vec<TextDecoration>>,
}

fn scan(text: &str) -> Vec<Link> {
    syntax::scan(text)
        .into_iter()
        .filter(|token| matches!(token.kind, SyntaxKind::WikiLink { .. }))
        .map(|token| Link {
            bytes: byte_range(text, token.range),
            syntax: token
                .syntax_ranges
                .into_iter()
                .map(|r| byte_range(text, r))
                .collect(),
        })
        .collect()
}

// Inclusive at both edges: a caret just before `[[` or after `]]` is editing it.
fn touches(link: &Range<usize>, selection: &Range<usize>) -> bool {
    link.start <= selection.end && selection.start <= link.end
}

fn decorations(links: &[Link], selection: &Range<usize>) -> Vec<TextDecoration> {
    let mut spans = Vec::new();
    for link in links.iter().filter(|l| !touches(&l.bytes, selection)) {
        // A faded glyph keeps its advance, so tint the whole link: the hidden
        // brackets then read as the chip's padding instead of stray spaces.
        spans.push(TextDecoration::new(
            link.bytes.clone(),
            HighlightStyle {
                background_color: Some(
                    crate::shell::palette::rgb(crate::shell::style::BLUE)
                        .opacity(0.14)
                        .into(),
                ),
                ..Default::default()
            },
        ));
        // fade_out, not a transparent colour: GPUI blends a decoration colour
        // over the syntax colour, so only fade_out reaches zero opacity.
        spans.extend(link.syntax.iter().map(|r| {
            TextDecoration::new(
                r.clone(),
                HighlightStyle {
                    fade_out: Some(1.),
                    ..Default::default()
                },
            )
        }));
    }
    spans
}

impl Workspace {
    pub(in crate::shell::knowledge) fn sync_note_links(&mut self, cx: &mut Context<Self>) {
        let links = &mut self.knowledge.edit.links;
        links.links = scan(&self.knowledge.editor.read(cx).value());
        // The editor shifted the applied ranges through the edit, so they no
        // longer match what was set.
        links.applied = None;
        self.update_link_brackets(cx);
    }

    pub(in crate::shell) fn update_link_brackets(&mut self, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        let selection = k.editor.read(cx).selected_range();
        let links = &mut k.edit.links;
        let spans = decorations(&links.links, &selection);
        if links.applied.as_ref() == Some(&spans) {
            return;
        }
        if let Some(hidden) = &links.hidden {
            hidden.set(spans.clone(), cx);
        } else if !spans.is_empty() {
            let initial = spans.clone();
            links.hidden = Some(
                k.editor
                    .update(cx, |s, cx| s.create_decorations_collection(initial, cx)),
            );
        }
        links.applied = Some(spans);
    }
}

#[cfg(test)]
mod tests;
