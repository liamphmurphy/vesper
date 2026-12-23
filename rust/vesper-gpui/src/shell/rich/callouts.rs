//! GitHub/Obsidian callouts (`> [!warning] Title`) drawn as the HIG callout
//! panel instead of a bare blockquote. The header grammar is the shared one the
//! transcript segmenter uses, so every client agrees on what is a callout.
use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, CAUTION, GREEN, LINE, NEGATIVE, ORANGE, POSITIVE, RAISED, RED, SOFT};
use vesper_client_rich_blocks::cards::{RbCalloutKind, parse_rb_callout_header};

// A header this long is a sentence the agent ran onto the marker line, not a
// title. Show it as the body under the kind's own title instead.
const MAX_TITLE_CHARS: usize = 100;

#[derive(Debug, PartialEq)]
pub(super) struct Callout {
    pub(super) kind: RbCalloutKind,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) collapsible: bool,
    pub(super) default_collapsed: bool,
}

/// Recognize a blockquote whose first line is a `[!kind]` marker. Ordinary
/// blockquotes stay with the Markdown renderer.
pub(super) fn parse(node: &Node, source: &str) -> Option<Callout> {
    let Node::Blockquote(_) = node else {
        return None;
    };
    let mut lines = source.lines();
    let header = parse_rb_callout_header(lines.next()?.trim_start().to_owned())?;
    // Inside a list the quote is indented, so strip that before the marker.
    // Lazy continuation lines carry no `>` and are kept as written.
    let body = lines
        .map(|line| {
            let line = line.trim_start();
            line.strip_prefix('>')
                .map_or(line, |rest| rest.strip_prefix(' ').unwrap_or(rest))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (title, body) = if header.title.chars().count() > MAX_TITLE_CHARS {
        let body = format!("{}\n{body}", header.title);
        (header.kind.default_title().to_owned(), body)
    } else {
        (header.title, body)
    };
    Some(Callout {
        body: body.trim().to_owned(),
        title,
        kind: header.kind,
        collapsible: header.collapsible,
        default_collapsed: header.default_collapsed,
    })
}

/// Icon, panel fill and ink for each kind, all palette roles.
pub(super) fn tone(kind: RbCalloutKind) -> (Glyph, u32, u32) {
    match kind {
        RbCalloutKind::Note => (Glyph::Info, RAISED, BLUE),
        RbCalloutKind::Tip => (Glyph::Lightbulb, POSITIVE, GREEN),
        RbCalloutKind::Warning => (Glyph::TriangleAlert, CAUTION, ORANGE),
        // Fine print: the quiet panel, so it never competes with a warning.
        RbCalloutKind::Caveat => (Glyph::Asterisk, SURFACE, MUTED),
        RbCalloutKind::Conflict => (Glyph::ArrowRightLeft, NEGATIVE, RED),
    }
}

fn slug(kind: RbCalloutKind) -> &'static str {
    match kind {
        RbCalloutKind::Note => "note",
        RbCalloutKind::Tip => "tip",
        RbCalloutKind::Warning => "warning",
        RbCalloutKind::Caveat => "caveat",
        RbCalloutKind::Conflict => "conflict",
    }
}

#[derive(IntoElement)]
pub(super) struct View {
    pub(super) callout: Arc<Callout>,
    /// Stable across streaming appends: the header's offset and line, not the
    /// growing body, so a callout the reader opened stays open.
    pub(super) key: u64,
}

impl RenderOnce for View {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { callout, key } = self;
        let (glyph, fill, ink) = tone(callout.kind);
        let kind = slug(callout.kind);
        let open = callout.collapsible.then(|| {
            window.use_keyed_state(("callout-open", key as usize), cx, |_, _| {
                !callout.default_collapsed
            })
        });
        let expanded = open.as_ref().is_none_or(|open| *open.read(cx));
        let title = div()
            .flex_1()
            .min_w_0()
            .text_size(px(13.))
            .line_height(px(22.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(ink))
            .child(callout.title.clone());
        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_w_0()
            .child(
                div()
                    .flex_none()
                    .size(px(22.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(ink).opacity(0.16))
                    .child(style::icon(glyph, ink, 14.)),
            )
            .child(title);
        let header = match open {
            // The whole title row is the disclosure button. A transparent
            // hairline keeps the focus ring from shifting the layout.
            Some(open) => header
                .id(("callout-toggle", key as usize))
                .debug_selector(move || format!("callout-{kind}-toggle"))
                .role(Role::Button)
                .aria_label(callout.title.clone())
                .aria_expanded(expanded)
                .tab_index(0)
                .cursor_pointer()
                .m(px(-4.))
                .p(px(3.))
                .rounded(px(7.))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus(|v| v.border_color(rgb(BLUE)))
                .child(style::icon(
                    if expanded {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    },
                    SOFT,
                    14.,
                ))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    open.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                })
                .into_any_element(),
            None => header.into_any_element(),
        };
        div()
            .id(("callout", key as usize))
            .debug_selector(move || format!("callout-{kind}"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(fill))
            .text_color(rgb(TEXT))
            .child(header)
            .when(expanded && !callout.body.is_empty(), |panel| {
                // Indent the body under the title, past the icon tile.
                panel.child(
                    div()
                        .id(("callout-body", key as usize))
                        .debug_selector(move || format!("callout-{kind}-body"))
                        .pl(px(34.))
                        .min_w_0()
                        .child(nested(callout.body.clone())),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_markdown_source(source: &str) -> Option<Callout> {
        let quote = Node::Blockquote(gpui_component::text::markdown_ast::Blockquote {
            children: vec![],
            position: None,
        });
        parse(&quote, source)
    }

    #[test]
    fn titled_header_keeps_its_title_and_body_markdown() {
        let callout = parse_markdown_source(
            "> [!warning] A correction\n> Only `find_photos` checks.\n>\n> - Second block",
        )
        .unwrap();
        assert_eq!(callout.kind, RbCalloutKind::Warning);
        assert_eq!(callout.title, "A correction");
        assert_eq!(callout.body, "Only `find_photos` checks.\n\n- Second block");
        assert!(!callout.collapsible);
    }

    #[test]
    fn bare_marker_falls_back_to_the_kind_title_and_aliases_map() {
        let callout = parse_markdown_source("> [!IMPORTANT]\n> Body").unwrap();
        assert_eq!(callout.kind, RbCalloutKind::Tip);
        assert_eq!(callout.title, "Tip");
        assert_eq!(callout.body, "Body");
        let danger = parse_markdown_source("> [!danger]\n> Body").unwrap();
        assert_eq!(danger.kind, RbCalloutKind::Conflict);
        assert_eq!(danger.title, "Conflict");
    }

    #[test]
    fn collapse_markers_set_the_initial_state() {
        let closed = parse_markdown_source("> [!caveat]- Assumptions\n> Hidden").unwrap();
        assert!(closed.collapsible && closed.default_collapsed);
        assert_eq!(closed.title, "Assumptions");
        let open = parse_markdown_source("> [!tip]+\n> Shown").unwrap();
        assert!(open.collapsible && !open.default_collapsed);
    }

    #[test]
    fn indented_quotes_and_lazy_lines_keep_their_text() {
        let callout = parse_markdown_source("  > [!note] Inside a list\n  > first\nlazy").unwrap();
        assert_eq!(callout.body, "first\nlazy");
    }

    #[test]
    fn sentence_on_the_marker_line_becomes_the_body() {
        let long = "x".repeat(MAX_TITLE_CHARS + 1);
        let callout = parse_markdown_source(&format!("> [!note] {long}\n> more")).unwrap();
        assert_eq!(callout.title, "Note");
        assert_eq!(callout.body, format!("{long}\nmore"));
    }

    #[test]
    fn ordinary_quotes_and_other_nodes_are_left_alone() {
        assert!(parse_markdown_source("> Just a quote").is_none());
        assert!(parse_markdown_source("> [!bad type] nope").is_none());
        let paragraph = Node::Paragraph(gpui_component::text::markdown_ast::Paragraph {
            children: vec![],
            position: None,
        });
        assert!(parse(&paragraph, "> [!note]").is_none());
    }
}
