//! Markdown as the web renders it (`web/components/domain/markdown.tsx`): GFM blocks and inlines,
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

/// Returns a safe UTF-8 byte offset at a top-level block boundary where `markdown` can be split
/// into `(stable_prefix, live_tail)` during streaming so that
/// `parse_markdown(prefix).blocks + parse_markdown(tail).blocks == parse_markdown(markdown).blocks`
/// (with no footnotes). Returns `0` when no safe split point exists or when reference link
/// definitions / footnotes are present.
#[uniffi::export]
pub fn md_split_stable_streaming_prefix(markdown: String) -> u64 {
    split_stable_streaming_prefix(&markdown) as u64
}

pub(crate) fn split_stable_streaming_prefix(markdown: &str) -> usize {
    if markdown.is_empty() || markdown.contains("[^") {
        return 0;
    }

    let bytes = markdown.as_bytes();
    let mut pos = 0usize;
    let mut open_fence: Option<(u8, usize)> = None;
    let mut in_math = false;
    let mut prev_blank = false;
    let mut prev_block_was_list_or_indent = false;
    let mut last_safe_split = 0usize;

    while pos < bytes.len() {
        let line_start = pos;
        let line_end = match markdown[pos..].find('\n') {
            Some(rel) => pos + rel,
            None => bytes.len(),
        };
        let line = markdown[line_start..line_end].trim_end_matches('\r');
        pos = if line_end < bytes.len() {
            line_end + 1
        } else {
            bytes.len()
        };

        let trimmed = line.trim_start_matches([' ', '\t']);
        let leading_spaces = line.len() - trimmed.len();

        // Reference link definitions (`[label]: url`) can affect any earlier block.
        if open_fence.is_none()
            && !in_math
            && leading_spaces <= 3
            && trimmed.starts_with('[')
            && trimmed.contains("]:")
        {
            return 0;
        }

        // Check if this line starts a new safe top-level block right after a blank line.
        if prev_blank && open_fence.is_none() && !in_math && !trimmed.is_empty() {
            let safe_next = leading_spaces == 0
                && !prev_block_was_list_or_indent
                && !is_list_marker(trimmed)
                && !trimmed.starts_with('>')
                && !trimmed.starts_with('|')
                && !trimmed.starts_with('-')
                && !trimmed.starts_with('=')
                && !trimmed.starts_with('<');
            if safe_next && line_start > 0 {
                last_safe_split = line_start;
            }
        }

        if let Some((fc, flen)) = open_fence {
            if leading_spaces <= 3 && trimmed.as_bytes().first() == Some(&fc) {
                let run = trimmed.bytes().take_while(|&b| b == fc).count();
                if run >= flen && trimmed[run..].trim().is_empty() {
                    open_fence = None;
                }
            }
            prev_blank = false;
            continue;
        }

        if in_math {
            if trimmed == "$$" {
                in_math = false;
            }
            prev_blank = false;
            continue;
        }

        if trimmed.is_empty() {
            prev_blank = true;
            continue;
        }

        // Opening fenced code block?
        if leading_spaces <= 3
            && let Some(&first) = trimmed.as_bytes().first()
            && (first == b'`' || first == b'~')
        {
            let run = trimmed.bytes().take_while(|&b| b == first).count();
            if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                open_fence = Some((first, run));
                prev_blank = false;
                prev_block_was_list_or_indent = false;
                continue;
            }
        }

        // Opening display math block (`$$` on its own line)?
        if trimmed == "$$" {
            in_math = true;
            prev_blank = false;
            prev_block_was_list_or_indent = false;
            continue;
        }

        prev_block_was_list_or_indent =
            leading_spaces >= 2 || is_list_marker(trimmed) || trimmed.starts_with('>');
        prev_blank = false;
    }

    last_safe_split
}

fn is_list_marker(trimmed: &str) -> bool {
    let b = trimmed.as_bytes();
    if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && matches!(b[1], b' ' | b'\t') {
        return true;
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0
        && digits <= 9
        && b.len() > digits + 1
        && matches!(b[digits], b'.' | b')')
        && matches!(b[digits + 1], b' ' | b'\t')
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
