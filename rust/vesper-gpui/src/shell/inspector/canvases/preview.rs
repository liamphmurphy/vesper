//! Only literal strings reach GPUI. No link handlers, image loaders or rich block plugins.
use super::*;
use vesper_client_markdown::{MdBlock, MdInline, parse_markdown};
use vesper_client_scenes::{
    designs, mockup_svg,
    slides::schema::{SlideElement, parse_deck},
};

#[derive(Debug, PartialEq)]
pub(super) enum Line {
    Heading(String),
    Text(String),
    Source(String),
    Note(String),
}
use self::Line::{Heading, Note, Source, Text};

impl Line {
    pub(super) fn render(&self) -> Div {
        match self {
            Heading(s) => title(s.clone()),
            Text(s) => div().child(s.clone()),
            Source(s) => div()
                .bg(rgb(BG))
                .p_2()
                .font_family("Menlo")
                .child(s.clone()),
            Note(s) => muted(s.clone()),
        }
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .flex_none()
    }
}

fn inline(nodes: &[MdInline]) -> String {
    use MdInline::{
        Code, Emphasis, FootnoteReference, Html, Image, LineBreak, Link, Math, Strikethrough,
        Strong, Text,
    };
    let mut out = String::new();
    for node in nodes {
        match node {
            Text { text } | Code { code: text } | Math { tex: text } | Html { html: text } => {
                out.push_str(text)
            }
            Emphasis { children }
            | Strong { children }
            | Strikethrough { children }
            | Link { children, .. } => out.push_str(&inline(children)),
            Image { alt, .. } => out.push_str(&format!("[Image: {alt}]")),
            LineBreak => out.push('\n'),
            FootnoteReference { number } => out.push_str(&format!("[{number}]")),
        }
    }
    out
}

fn blocks(nodes: &[MdBlock], out: &mut Vec<Line>) {
    for node in nodes {
        if out.len() > 200 {
            break;
        }
        match node {
            MdBlock::Heading { inlines, .. } => out.push(Heading(inline(inlines))),
            MdBlock::Paragraph { inlines } => out.push(Text(inline(inlines))),
            MdBlock::Html { html: s }
            | MdBlock::Code { code: s, .. }
            | MdBlock::Math { tex: s } => out.push(Source(s.clone())),
            MdBlock::ThematicBreak => out.push(Note("────────".into())),
            MdBlock::Blockquote { blocks: inner } => {
                let start = out.len();
                blocks(inner, out);
                for line in &mut out[start..] {
                    if let Text(s) = line {
                        s.insert_str(0, "│ ");
                    }
                }
            }
            MdBlock::List { list } => {
                for (i, item) in list.items.iter().enumerate() {
                    let marker = match item.checked {
                        Some(true) => "☑ ".into(),
                        Some(false) => "☐ ".into(),
                        None if list.ordered => {
                            format!("{}. ", list.start.saturating_add(i as i64))
                        }
                        None => "• ".into(),
                    };
                    let start = out.len();
                    blocks(&item.blocks, out);
                    if let Some(Text(s)) = out.get_mut(start) {
                        s.insert_str(0, &marker);
                    }
                }
            }
            MdBlock::Table { table } => {
                let cells = |row: &Vec<Vec<MdInline>>| {
                    row.iter()
                        .map(|c| inline(c))
                        .collect::<Vec<_>>()
                        .join("  │  ")
                };
                out.push(Heading(cells(&table.header)));
                out.extend(table.rows.iter().take(201).map(|r| Text(cells(r))));
            }
        }
    }
}

fn elements(nodes: &[SlideElement], out: &mut Vec<Line>) {
    for node in nodes {
        if let SlideElement::Group(group) = node {
            elements(&group.elements, out);
        } else {
            let s = node.plain_text();
            if !s.trim().is_empty() {
                out.push(Text(s));
            }
        }
    }
}

fn layers(nodes: &[designs::schema::DesignNode], out: &mut Vec<Line>) {
    for node in nodes {
        let label = node.name.as_deref().unwrap_or(&node.id);
        out.push(Note(format!(
            "{:?} · {label} · {:.0} × {:.0}",
            node.node_type, node.w, node.h
        )));
        if let Some(ps) = node
            .paragraphs
            .as_ref()
            .or_else(|| node.shape_text.as_ref().map(|t| &t.paragraphs))
        {
            out.push(Text(designs::edit_export::plain_text(ps)));
        } else if let Some(s) = node.sticky_text.as_ref().or(node.alt.as_ref()) {
            out.push(Text(s.clone()));
        }
        if let Some(children) = &node.children {
            layers(children, out);
        }
    }
}

fn literal(body: &str) -> Vec<Line> {
    vec![
        Note("Static source preview".into()),
        Source(short(body, 6000)),
    ]
}

pub(super) fn parse(kind: &str, body: &str) -> Vec<Line> {
    if body.len() > 256 * 1024 {
        return literal(body);
    }
    let mut out = vec![];
    match kind {
        "text" => {
            let doc = parse_markdown(body.to_owned(), false, vec![]);
            blocks(&doc.blocks, &mut out);
            for footnote in doc.footnotes {
                out.push(Note(format!("[{}]", footnote.number)));
                blocks(&footnote.blocks, &mut out);
            }
        }
        "deck" => {
            let Ok(deck) = parse_deck(body) else {
                return literal(body);
            };
            for (i, slide) in deck.slides.iter().enumerate() {
                out.push(Heading(format!(
                    "Slide {} · {} elements",
                    i + 1,
                    slide.elements.len()
                )));
                elements(&slide.elements, &mut out);
                if let Some(notes) = &slide.notes {
                    out.push(Note(notes.clone()));
                }
            }
        }
        "design" => {
            let Ok(doc) = designs::schema::parse_document(body) else {
                return literal(body);
            };
            for page in doc.pages {
                out.push(Heading(page.name));
                layers(&page.children, &mut out);
            }
        }
        // Bound recursion in the XML parser even for deeply nested invalid input.
        "svg" if body.matches('<').count() <= 128 => {
            let mockup_svg::MsDocumentParseResult::Ok { document } =
                mockup_svg::ms_parse_document(body.to_owned())
            else {
                return literal(body);
            };
            let meta = document.meta;
            out.push(Heading(format!(
                "SVG · {:.0} × {:.0} · {} objects",
                meta.intrinsic_width,
                meta.intrinsic_height,
                meta.drawable_paths.len()
            )));
            for node in document.tree.nodes {
                if matches!(
                    node.kind,
                    mockup_svg::MsNodeKind::Text | mockup_svg::MsNodeKind::Cdata
                ) && !node.text.trim().is_empty()
                {
                    out.push(Text(node.text));
                }
            }
            out.push(Source(short(body, 6000)));
        }
        _ => return literal(body),
    }
    if out.is_empty() {
        out.push(Note("No content to preview.".into()));
    }
    if out.len() > 200 {
        out.truncate(200);
        out.push(Note("Showing the first 200 blocks.".into()));
    }
    for line in &mut out {
        let (Heading(s) | Text(s) | Source(s) | Note(s)) = line;
        if s.len() > 6000 {
            *s = short(s, 6000);
        }
    }
    out
}
