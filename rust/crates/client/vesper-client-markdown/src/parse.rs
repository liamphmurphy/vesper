//! The GFM parse: comrak (a Rust port of cmark-gfm) with the extensions remark-gfm gives the web
//! (tables, task lists, strikethrough, autolink literals, footnotes), mapped onto `MdDocument`.

use comrak::nodes::{AstNode, ListType, NodeValue, TableAlignment};
use comrak::{Arena, Options, parse_document};

use super::source::MATH_MARKER;
use super::{MdAlignment, MdBlock, MdDocument, MdFootnote, MdInline, MdList, MdListItem, MdTable};

/// Parses text that already went through `source::prepare`.
pub(crate) fn parse(markdown: &str) -> MdDocument {
    let mut options = Options::default();
    options.extension.table = true;
    options.extension.strikethrough = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;

    let arena = Arena::new();
    let root = parse_document(&arena, markdown, &options);

    // Like cmark, comrak moves referenced footnote definitions to the end in reference order and
    // drops the rest.
    let mut blocks = Vec::new();
    let mut footnotes = Vec::new();
    for child in root.children() {
        if matches!(child.data.borrow().value, NodeValue::FootnoteDefinition(_)) {
            footnotes.push(MdFootnote {
                number: footnotes.len() as i64 + 1,
                blocks: child.children().filter_map(block).collect(),
            });
        } else if let Some(b) = block(child) {
            blocks.push(b);
        }
    }
    MdDocument { blocks, footnotes }
}

// MARK: Blocks

fn block<'a>(node: &'a AstNode<'a>) -> Option<MdBlock> {
    let value = node.data.borrow().value.clone();
    Some(match value {
        NodeValue::Paragraph => MdBlock::Paragraph {
            inlines: inlines(node),
        },
        NodeValue::Heading(h) => MdBlock::Heading {
            level: i64::from(h.level),
            inlines: inlines(node),
        },
        NodeValue::BlockQuote => MdBlock::Blockquote {
            blocks: node.children().filter_map(block).collect(),
        },
        NodeValue::List(list) => {
            let ordered = list.list_type == ListType::Ordered;
            MdBlock::List {
                list: MdList {
                    ordered,
                    start: if ordered { list.start as i64 } else { 1 },
                    items: node.children().map(list_item).collect(),
                },
            }
        }
        NodeValue::CodeBlock(code) => {
            let body = trimming_final_newline(&code.literal).to_owned();
            if code.info == format!("{MATH_MARKER}math") {
                MdBlock::Math { tex: body }
            } else {
                MdBlock::Code {
                    info: normalized_info(&code.info),
                    code: body,
                }
            }
        }
        NodeValue::HtmlBlock(html) => MdBlock::Html {
            html: html.literal.trim_end_matches('\n').to_owned(),
        },
        NodeValue::ThematicBreak(_) => MdBlock::ThematicBreak,
        NodeValue::Table(table) => {
            let mut header = Vec::new();
            let mut rows = Vec::new();
            for row in node.children() {
                let cells: Vec<_> = row.children().map(inlines).collect();
                match row.data.borrow().value {
                    NodeValue::TableRow(ref r) if r.header => header = cells,
                    _ => rows.push(cells),
                }
            }
            MdBlock::Table {
                table: MdTable {
                    alignments: table.alignments.iter().map(alignment).collect(),
                    header,
                    rows,
                },
            }
        }
        _ => return None,
    })
}

fn list_item<'a>(item: &'a AstNode<'a>) -> MdListItem {
    let checked = match &item.data.borrow().value {
        NodeValue::TaskItem(task) => Some(task.symbol.is_some()),
        _ => None,
    };
    MdListItem {
        checked,
        blocks: item.children().filter_map(block).collect(),
    }
}

fn alignment(a: &TableAlignment) -> Option<MdAlignment> {
    match a {
        TableAlignment::Left => Some(MdAlignment::Left),
        TableAlignment::Center => Some(MdAlignment::Center),
        TableAlignment::Right => Some(MdAlignment::Right),
        TableAlignment::None => None,
    }
}

// MARK: Inlines

fn inlines<'a>(node: &'a AstNode<'a>) -> Vec<MdInline> {
    merged(node.children().filter_map(inline))
}

fn inline<'a>(node: &'a AstNode<'a>) -> Option<MdInline> {
    let value = node.data.borrow().value.clone();
    Some(match value {
        NodeValue::Text(text) => MdInline::Text {
            text: text.into_owned(),
        },
        NodeValue::SoftBreak => MdInline::Text { text: "\n".into() },
        NodeValue::LineBreak => MdInline::LineBreak,
        NodeValue::Code(code) => {
            let literal = code.literal;
            match literal
                .strip_prefix(MATH_MARKER)
                .and_then(|s| s.strip_suffix(MATH_MARKER))
            {
                Some(tex) if literal.chars().count() >= 2 => MdInline::Math { tex: tex.into() },
                _ => MdInline::Code { code: literal },
            }
        }
        NodeValue::HtmlInline(html) => MdInline::Html { html },
        NodeValue::Emph(_) => MdInline::Emphasis {
            children: inlines(node),
        },
        NodeValue::Strong(_) => MdInline::Strong {
            children: inlines(node),
        },
        NodeValue::Strikethrough(_) => MdInline::Strikethrough {
            children: inlines(node),
        },
        NodeValue::Link(link) => MdInline::Link {
            url: link.url,
            title: non_empty(link.title),
            children: inlines(node),
        },
        NodeValue::Image(link) => MdInline::Image {
            url: link.url,
            alt: plain_text(&inlines(node)),
            title: non_empty(link.title),
        },
        NodeValue::FootnoteReference(r) => MdInline::FootnoteReference {
            number: i64::from(r.ix),
        },
        _ => return None,
    })
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// An image's alt text: its inlines without formatting, as remark keeps it.
fn plain_text(inlines: &[MdInline]) -> String {
    inlines
        .iter()
        .map(|inline| match inline {
            MdInline::Text { text: s }
            | MdInline::Code { code: s }
            | MdInline::Math { tex: s }
            | MdInline::Html { html: s } => s.clone(),
            MdInline::Emphasis { children }
            | MdInline::Strong { children }
            | MdInline::Strikethrough { children }
            | MdInline::Link { children, .. } => plain_text(children),
            MdInline::Image { alt, .. } => alt.clone(),
            MdInline::LineBreak => "\n".into(),
            MdInline::FootnoteReference { number } => number.to_string(),
        })
        .collect()
}

/// Adjacent text joined (the parser splits text at brackets, entities and soft breaks).
fn merged(inlines: impl Iterator<Item = MdInline>) -> Vec<MdInline> {
    let mut out: Vec<MdInline> = Vec::new();
    for inline in inlines {
        if let (MdInline::Text { text: next }, Some(MdInline::Text { text: previous })) =
            (&inline, out.last_mut())
        {
            previous.push_str(next);
        } else {
            out.push(inline);
        }
    }
    out
}

fn trimming_final_newline(s: &str) -> &str {
    s.strip_suffix('\n').unwrap_or(s)
}

/// "go   title" as remark splits it into lang and meta and the fixtures join them: "go title".
fn normalized_info(info: &str) -> String {
    let trimmed = info.trim();
    match trimmed.find(char::is_whitespace) {
        None => trimmed.to_owned(),
        Some(space) => {
            let meta = trimmed[space..].trim();
            if meta.is_empty() {
                trimmed[..space].to_owned()
            } else {
                format!("{} {meta}", &trimmed[..space])
            }
        }
    }
}
