//! Markdown as Vesper renders it: GFM blocks and inlines,
//! `$$` math, and footnotes gathered at the end numbered by first reference. Wiki links, ticket
//! keys and citations come out as links with the `wikilink:` and `cite:` schemes.
//!
//! `protocol/markdown/` holds the fixtures both this parser and the web's must agree on.

pub mod highlight;
mod parse;
mod source;
#[cfg(test)]
mod tests;

/// Parses markdown as the web renders it: the source rewrites (`[[wiki links]]`, `$$` math, and
/// in chat ticket keys and `[n]` citations for the numbers in `citations`), then a GFM parse.
#[uniffi::export]
pub fn parse_markdown(markdown: String, chat: bool, citations: Vec<i64>) -> MdDocument {
    vesper_client_foundation::ffi_guard::catch_ffi_unwind(
        "parse_markdown",
        || parse::parse(&source::prepare(&markdown, chat, &citations)),
        |_| MdDocument {
            blocks: if markdown.is_empty() {
                Vec::new()
            } else {
                vec![MdBlock::Paragraph {
                    inlines: vec![MdInline::Text {
                        text: markdown.clone(),
                    }],
                }]
            },
            footnotes: Vec::new(),
        },
    )
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MdDocument {
    pub blocks: Vec<MdBlock>,
    /// Footnote definitions in reference order; unreferenced ones are dropped.
    pub footnotes: Vec<MdFootnote>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MdFootnote {
    /// What the reference shows: its position in reference order, from 1.
    pub number: i64,
    pub blocks: Vec<MdBlock>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MdBlock {
    Paragraph {
        inlines: Vec<MdInline>,
    },
    Heading {
        level: i64,
        inlines: Vec<MdInline>,
    },
    Blockquote {
        blocks: Vec<MdBlock>,
    },
    List {
        list: MdList,
    },
    /// A fenced or indented block; `info` is the fence's info string ("go", "ts title").
    Code {
        info: String,
        code: String,
    },
    /// A `$$` display formula, as its TeX source.
    Math {
        tex: String,
    },
    /// Raw HTML, which the web escapes and shows as text.
    Html {
        html: String,
    },
    ThematicBreak,
    Table {
        table: MdTable,
    },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MdList {
    pub ordered: bool,
    pub start: i64,
    pub items: Vec<MdListItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MdListItem {
    /// A task list item's checkbox; None for an ordinary item.
    pub checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MdAlignment {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MdTable {
    /// One per column; None leaves the column at its natural (leading) alignment.
    pub alignments: Vec<Option<MdAlignment>>,
    pub header: Vec<Vec<MdInline>>,
    pub rows: Vec<Vec<Vec<MdInline>>>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MdInline {
    /// Text; a soft line break is a "\n" in it.
    Text {
        text: String,
    },
    Emphasis {
        children: Vec<MdInline>,
    },
    Strong {
        children: Vec<MdInline>,
    },
    Strikethrough {
        children: Vec<MdInline>,
    },
    Code {
        code: String,
    },
    Math {
        tex: String,
    },
    Link {
        url: String,
        title: Option<String>,
        children: Vec<MdInline>,
    },
    Image {
        url: String,
        alt: String,
        title: Option<String>,
    },
    LineBreak,
    Html {
        html: String,
    },
    FootnoteReference {
        number: i64,
    },
}

uniffi::setup_scaffolding!();
