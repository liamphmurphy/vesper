//! Pure Rust port of `KnowledgeEditorDocument.swift`:
//! segment splitting (prose / table / rich block), serialized UTF-16 ranges, prose replacement,
//! prose coalescing on rich-block removal, cross-boundary selection copy as Markdown, and unified Find.

use serde::{Deserialize, Serialize};

use crate::editor::rich_block::{ScannedRichBlock, parse_rich_blocks};
use crate::editor::table::{TableAlignment, TableModel, parse_tables};
use crate::editor::utf16::{Utf16Range, utf16_len, utf16_slice};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SegmentDescriptor {
    Prose { id: String, text: String },
    Table { table: TableModel },
    RichBlock { block: ScannedRichBlock },
}

/// Lightweight segment representation passed from Swift for selection/find operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DocSegmentInput {
    Prose {
        text: String,
    },
    Table {
        id: String,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        alignments: Vec<TableAlignment>,
        line_ending: String,
        serialized: String,
    },
    RichBlock {
        body: String,
        serialized: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DocPosition {
    Prose {
        segment_index: usize,
        utf16_offset: usize,
    },
    TableCell {
        segment_index: usize,
        row: usize,
        column: usize,
        utf16_offset: usize,
    },
    RichBlock {
        segment_index: usize,
        utf16_offset: usize,
    },
}

impl DocPosition {
    pub const fn segment_index(self) -> usize {
        match self {
            Self::Prose { segment_index, .. }
            | Self::TableCell { segment_index, .. }
            | Self::RichBlock { segment_index, .. } => segment_index,
        }
    }

    const fn kind_rank(self) -> u8 {
        match self {
            Self::Prose { .. } => 0,
            Self::TableCell { .. } => 1,
            Self::RichBlock { .. } => 2,
        }
    }
}

impl PartialOrd for DocPosition {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for DocPosition {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.segment_index()
            .cmp(&other.segment_index())
            .then_with(|| self.kind_rank().cmp(&other.kind_rank()))
            .then_with(|| match (*self, *other) {
                (
                    Self::Prose {
                        utf16_offset: a, ..
                    },
                    Self::Prose {
                        utf16_offset: b, ..
                    },
                ) => a.cmp(&b),
                (
                    Self::TableCell {
                        row: ar,
                        column: ac,
                        utf16_offset: ao,
                        ..
                    },
                    Self::TableCell {
                        row: br,
                        column: bc,
                        utf16_offset: bo,
                        ..
                    },
                ) => ar
                    .cmp(&br)
                    .then_with(|| ac.cmp(&bc))
                    .then_with(|| ao.cmp(&bo)),
                (
                    Self::RichBlock {
                        utf16_offset: a, ..
                    },
                    Self::RichBlock {
                        utf16_offset: b, ..
                    },
                ) => a.cmp(&b),
                _ => std::cmp::Ordering::Equal,
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DocSelection {
    pub anchor: DocPosition,
    pub focus: DocPosition,
}

impl DocSelection {
    pub fn start(self) -> DocPosition {
        self.anchor.min(self.focus)
    }

    pub fn end(self) -> DocPosition {
        self.anchor.max(self.focus)
    }

    pub fn is_collapsed(self) -> bool {
        self.anchor == self.focus
    }
}

/// Splits `markdown` into ordered prose, table, and rich-block segments with exact UTF-16 ranges.
pub fn build_segments(markdown: &str) -> Vec<SegmentDescriptor> {
    let tables = parse_tables(markdown);
    let rich_blocks = parse_rich_blocks(markdown);
    if tables.is_empty() && rich_blocks.is_empty() {
        return vec![SegmentDescriptor::Prose {
            id: "prose-0".to_string(),
            text: markdown.to_string(),
        }];
    }

    let mut extracted: Vec<(Utf16Range, SegmentDescriptor)> =
        Vec::with_capacity(tables.len() + rich_blocks.len());
    for table in tables {
        extracted.push((table.source_range, SegmentDescriptor::Table { table }));
    }
    for block in rich_blocks {
        extracted.push((block.source_range, SegmentDescriptor::RichBlock { block }));
    }
    extracted.sort_by_key(|(r, _)| r.location);

    let total_u16 = utf16_len(markdown);
    let mut result = Vec::new();
    let mut cursor = 0usize;
    let mut prose_counter = 0usize;

    for (range, segment) in extracted {
        let start = range.location;
        if start < cursor {
            continue;
        }
        if start > cursor {
            let text = utf16_slice(markdown, Utf16Range::new(cursor, start - cursor)).to_string();
            result.push(SegmentDescriptor::Prose {
                id: format!("prose-{prose_counter}"),
                text,
            });
            prose_counter += 1;
        }
        result.push(segment);
        cursor = start + range.length;
    }

    if cursor < total_u16 {
        let tail = utf16_slice(markdown, Utf16Range::new(cursor, total_u16 - cursor)).to_string();
        result.push(SegmentDescriptor::Prose {
            id: format!("prose-{prose_counter}"),
            text: tail,
        });
    }

    result
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeProseSegment {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum KeSegmentDescriptor {
    Prose {
        id: String,
        text: String,
    },
    Table {
        table: crate::editor::table::KeTableModel,
    },
    RichBlock {
        block: crate::editor::rich_block::KeScannedRichBlock,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum KeDocSegmentInput {
    Prose {
        text: String,
    },
    Table {
        id: String,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        alignments: Vec<crate::editor::table::KeTableAlignment>,
        line_ending: String,
        serialized: String,
    },
    RichBlock {
        body: String,
        serialized: String,
    },
}

impl From<KeDocSegmentInput> for DocSegmentInput {
    fn from(s: KeDocSegmentInput) -> Self {
        match s {
            KeDocSegmentInput::Prose { text } => Self::Prose { text },
            KeDocSegmentInput::Table {
                id,
                headers,
                rows,
                alignments,
                line_ending,
                serialized,
            } => Self::Table {
                id,
                headers,
                rows,
                alignments: alignments.into_iter().map(Into::into).collect(),
                line_ending,
                serialized,
            },
            KeDocSegmentInput::RichBlock { body, serialized } => {
                Self::RichBlock { body, serialized }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeDocPosition {
    Prose {
        segment_index: i64,
        utf16_offset: i64,
    },
    TableCell {
        segment_index: i64,
        row: i64,
        column: i64,
        utf16_offset: i64,
    },
    RichBlock {
        segment_index: i64,
        utf16_offset: i64,
    },
}

impl From<DocPosition> for KeDocPosition {
    fn from(p: DocPosition) -> Self {
        match p {
            DocPosition::Prose {
                segment_index,
                utf16_offset,
            } => Self::Prose {
                segment_index: segment_index as i64,
                utf16_offset: utf16_offset as i64,
            },
            DocPosition::TableCell {
                segment_index,
                row,
                column,
                utf16_offset,
            } => Self::TableCell {
                segment_index: segment_index as i64,
                row: row as i64,
                column: column as i64,
                utf16_offset: utf16_offset as i64,
            },
            DocPosition::RichBlock {
                segment_index,
                utf16_offset,
            } => Self::RichBlock {
                segment_index: segment_index as i64,
                utf16_offset: utf16_offset as i64,
            },
        }
    }
}

impl From<KeDocPosition> for DocPosition {
    fn from(p: KeDocPosition) -> Self {
        match p {
            KeDocPosition::Prose {
                segment_index,
                utf16_offset,
            } => Self::Prose {
                segment_index: segment_index.max(0) as usize,
                utf16_offset: utf16_offset.max(0) as usize,
            },
            KeDocPosition::TableCell {
                segment_index,
                row,
                column,
                utf16_offset,
            } => Self::TableCell {
                segment_index: segment_index.max(0) as usize,
                row: row.max(0) as usize,
                column: column.max(0) as usize,
                utf16_offset: utf16_offset.max(0) as usize,
            },
            KeDocPosition::RichBlock {
                segment_index,
                utf16_offset,
            } => Self::RichBlock {
                segment_index: segment_index.max(0) as usize,
                utf16_offset: utf16_offset.max(0) as usize,
            },
        }
    }
}

#[uniffi::export]
pub fn ke_document_build_segments(markdown: String) -> Vec<KeSegmentDescriptor> {
    build_segments(&markdown)
        .into_iter()
        .map(|s| match s {
            SegmentDescriptor::Prose { id, text } => KeSegmentDescriptor::Prose { id, text },
            SegmentDescriptor::Table { table } => KeSegmentDescriptor::Table {
                table: table.into(),
            },
            SegmentDescriptor::RichBlock { block } => KeSegmentDescriptor::RichBlock {
                block: block.into(),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_corpus_is_byte_for_byte_identical() {
        let corpus = [
            "",
            "Hello [[World]] #tag",
            "---\ntitle: Demo\n---\n\n# Title\n",
            "Before\n\n|a|b|\n|-|-|\n|1|2|\n\nAfter\n",
            "Line one\r\n\r\n| H1 | H2 |\r\n| --- | --- |\r\n| v1 | v2 |\r\n\r\nLine two\r\n",
            "# Café & 日本語 🗺️\n\n| Item | Cost |\n| --- | --- |\n| Potion 🧪 | 50 gp |\n",
            "Before\r\n~~~kv\r\nKey: Value\r\n~~~\r\nAfter\r\n",
        ];

        for md in corpus {
            let segs = build_segments(md);
            let rejoined: String = segs
                .iter()
                .map(|s| match s {
                    SegmentDescriptor::Prose { text, .. } => text.as_str(),
                    SegmentDescriptor::Table { table } => table.original_raw_text.as_str(),
                    SegmentDescriptor::RichBlock { block } => block.original_raw_text.as_str(),
                })
                .collect();
            assert_eq!(rejoined, md);
        }
    }

    #[test]
    fn build_segments_splits_prose_around_a_table() {
        let md = "Intro target.\n\n| A | B |\n| --- | --- |\n| target cell | ok |\n\nOutro target.";
        let segs = build_segments(md);
        assert_eq!(segs.len(), 3);
        assert!(matches!(segs[0], SegmentDescriptor::Prose { .. }));
        let SegmentDescriptor::Table { table } = &segs[1] else {
            panic!("middle segment should be the table");
        };
        assert!(table.serialize_markdown().contains("| target cell | ok |"));
        assert!(matches!(segs[2], SegmentDescriptor::Prose { .. }));
    }
}
