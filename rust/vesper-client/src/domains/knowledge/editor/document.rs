//! Pure Rust port of `KnowledgeEditorDocument.swift`:
//! segment splitting (prose / table / rich block), serialized UTF-16 ranges, prose replacement,
//! prose coalescing on rich-block removal, cross-boundary selection copy as Markdown, and unified Find.

use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::rich_block::{ScannedRichBlock, parse_rich_blocks};
use crate::domains::knowledge::editor::table::{
    TableAlignment, TableCellCoordinate, TableModel, parse_tables, serialize_tiptap_formatted,
};
use crate::domains::knowledge::editor::utf16::{
    Utf16Range, find_ranges_utf16, utf16_len, utf16_replace, utf16_slice, utf16_substring,
};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocFindMatch {
    pub position: DocPosition,
    pub range: Utf16Range,
    pub matched_text: String,
    pub is_in_table: bool,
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

pub fn serialized_utf16_range(segment_texts: &[String], index: usize) -> Option<Utf16Range> {
    if index >= segment_texts.len() {
        return None;
    }
    let mut offset = 0usize;
    for text in &segment_texts[..index] {
        offset += utf16_len(text);
    }
    let len = utf16_len(&segment_texts[index]);
    Some(Utf16Range::new(offset, len))
}

pub fn replace_prose(text: &str, range: Utf16Range, replacement: &str) -> Option<String> {
    let updated = utf16_replace(text, range, replacement)?;
    if updated == text {
        return None;
    }
    Some(updated)
}

pub fn coalesce_prose(prev_text: &str, next_text: &str) -> String {
    let tail = if prev_text.ends_with('\n') && next_text.starts_with('\n') {
        &next_text[1..]
    } else {
        next_text
    };
    format!("{prev_text}{tail}")
}

pub fn selected_markdown(segments: &[DocSegmentInput], selection: DocSelection) -> String {
    if selection.is_collapsed() {
        return String::new();
    }
    let start = selection.start();
    let end = selection.end();
    if end.segment_index() >= segments.len() {
        return String::new();
    }

    // Same-segment fast paths.
    if start.segment_index() == end.segment_index() {
        return match (&segments[start.segment_index()], start, end) {
            (
                DocSegmentInput::Prose { text },
                DocPosition::Prose {
                    utf16_offset: s_off,
                    ..
                },
                DocPosition::Prose {
                    utf16_offset: e_off,
                    ..
                },
            ) => utf16_substring(text, s_off, e_off).to_string(),
            (
                DocSegmentInput::Table {
                    headers,
                    rows,
                    alignments,
                    line_ending,
                    ..
                },
                DocPosition::TableCell {
                    row: s_row,
                    column: s_col,
                    utf16_offset: s_off,
                    ..
                },
                DocPosition::TableCell {
                    row: e_row,
                    column: e_col,
                    utf16_offset: e_off,
                    ..
                },
            ) => {
                if s_row == e_row && s_col == e_col {
                    let cell = table_cell_text(
                        headers,
                        rows,
                        TableCellCoordinate {
                            row: s_row,
                            column: s_col,
                        },
                    );
                    utf16_substring(cell, s_off, e_off).to_string()
                } else {
                    serialize_table_slice(
                        headers,
                        rows,
                        alignments,
                        line_ending,
                        (s_row, s_col, s_off),
                        (e_row, e_col, e_off),
                    )
                }
            }
            (
                DocSegmentInput::RichBlock { body, .. },
                DocPosition::RichBlock {
                    utf16_offset: s_off,
                    ..
                },
                DocPosition::RichBlock {
                    utf16_offset: e_off,
                    ..
                },
            ) => utf16_substring(body, s_off, e_off).to_string(),
            _ => String::new(),
        };
    }

    // Cross-segment selection.
    let mut pieces = Vec::new();
    for (idx, segment) in segments
        .iter()
        .enumerate()
        .take(end.segment_index() + 1)
        .skip(start.segment_index())
    {
        match segment {
            DocSegmentInput::Prose { text } => {
                let len = utf16_len(text);
                let from_off = if idx == start.segment_index() {
                    if let DocPosition::Prose { utf16_offset, .. } = start {
                        utf16_offset
                    } else {
                        0
                    }
                } else {
                    0
                };
                let to_off = if idx == end.segment_index() {
                    if let DocPosition::Prose { utf16_offset, .. } = end {
                        utf16_offset
                    } else {
                        len
                    }
                } else {
                    len
                };
                pieces.push(utf16_substring(text, from_off, to_off).to_string());
            }
            DocSegmentInput::Table {
                headers,
                rows,
                alignments,
                line_ending,
                serialized,
                ..
            } => {
                if idx > start.segment_index() && idx < end.segment_index() {
                    pieces.push(serialized.clone());
                } else if idx == start.segment_index() {
                    if let DocPosition::TableCell {
                        row: s_row,
                        column: s_col,
                        utf16_offset: s_off,
                        ..
                    } = start
                    {
                        let total_rows = 1 + rows.len();
                        let last_row = total_rows.saturating_sub(1);
                        let last_col = headers.len().saturating_sub(1);
                        let last_cell = table_cell_text(
                            headers,
                            rows,
                            TableCellCoordinate {
                                row: last_row,
                                column: last_col,
                            },
                        );
                        pieces.push(serialize_table_slice(
                            headers,
                            rows,
                            alignments,
                            line_ending,
                            (s_row, s_col, s_off),
                            (last_row, last_col, utf16_len(last_cell)),
                        ));
                    } else {
                        pieces.push(serialized.clone());
                    }
                } else if idx == end.segment_index() {
                    if let DocPosition::TableCell {
                        row: e_row,
                        column: e_col,
                        utf16_offset: e_off,
                        ..
                    } = end
                    {
                        pieces.push(serialize_table_slice(
                            headers,
                            rows,
                            alignments,
                            line_ending,
                            (0, 0, 0),
                            (e_row, e_col, e_off),
                        ));
                    } else {
                        pieces.push(serialized.clone());
                    }
                } else {
                    pieces.push(serialized.clone());
                }
            }
            DocSegmentInput::RichBlock { serialized, .. } => {
                pieces.push(serialized.clone());
            }
        }
    }
    pieces.concat()
}

fn table_cell_text<'a>(
    headers: &'a [String],
    rows: &'a [Vec<String>],
    coord: TableCellCoordinate,
) -> &'a str {
    if coord.column >= headers.len() {
        return "";
    }
    if coord.row == 0 {
        &headers[coord.column]
    } else if coord.row - 1 < rows.len() && coord.column < rows[coord.row - 1].len() {
        &rows[coord.row - 1][coord.column]
    } else {
        ""
    }
}

fn serialize_table_slice(
    orig_headers: &[String],
    orig_rows: &[Vec<String>],
    alignments: &[TableAlignment],
    line_ending: &str,
    start_cell: (usize, usize, usize),
    end_cell: (usize, usize, usize),
) -> String {
    let col_count = orig_headers.len();
    if col_count == 0 {
        return String::new();
    }
    let total_rows = 1 + orig_rows.len();
    let first_row = start_cell.0.min(total_rows - 1);
    let last_row = end_cell.0.min(total_rows - 1).max(first_row);

    let mut headers = orig_headers.to_vec();
    if first_row == 0 {
        for (col, h) in headers.iter_mut().enumerate().take(col_count) {
            if col < start_cell.1 {
                h.clear();
            } else if col == start_cell.1 && start_cell.2 > 0 {
                let end_off = if last_row == 0 && col == end_cell.1 {
                    end_cell.2
                } else {
                    utf16_len(h)
                };
                *h = utf16_substring(h, start_cell.2, end_off).to_string();
            } else if last_row == 0 && col == end_cell.1 {
                *h = utf16_substring(h, 0, end_cell.2).to_string();
            } else if last_row == 0 && col > end_cell.1 {
                h.clear();
            }
        }
    }

    let mut body_rows = Vec::new();
    if last_row >= 1 {
        let body_start = first_row.max(1);
        for r in body_start..=last_row {
            let mut cells = orig_rows[r - 1].clone();
            cells.resize(col_count, String::new());
            for (col, cell) in cells.iter_mut().enumerate().take(col_count) {
                if r == first_row && col < start_cell.1 {
                    cell.clear();
                } else if r == first_row
                    && col == start_cell.1
                    && r == last_row
                    && col == end_cell.1
                {
                    *cell = utf16_substring(cell, start_cell.2, end_cell.2).to_string();
                } else if r == first_row && col == start_cell.1 && start_cell.2 > 0 {
                    let end_off = utf16_len(cell);
                    *cell = utf16_substring(cell, start_cell.2, end_off).to_string();
                } else if r == last_row && col == end_cell.1 {
                    *cell = utf16_substring(cell, 0, end_cell.2).to_string();
                } else if r == last_row && col > end_cell.1 {
                    cell.clear();
                }
            }
            body_rows.push(cells);
        }
    }

    serialize_tiptap_formatted(&headers, &body_rows, alignments, line_ending)
}

pub fn find_matches(
    segments: &[DocSegmentInput],
    query: &str,
    case_sensitive: bool,
) -> Vec<DocFindMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();

    for (seg_idx, segment) in segments.iter().enumerate() {
        match segment {
            DocSegmentInput::Prose { text } => {
                for range in find_ranges_utf16(query, text, case_sensitive) {
                    matches.push(DocFindMatch {
                        position: DocPosition::Prose {
                            segment_index: seg_idx,
                            utf16_offset: range.location,
                        },
                        range,
                        matched_text: utf16_slice(text, range).to_string(),
                        is_in_table: false,
                    });
                }
            }
            DocSegmentInput::Table { headers, rows, .. } => {
                let total_rows = 1 + rows.len();
                let col_count = headers.len();
                for row in 0..total_rows {
                    for col in 0..col_count {
                        let cell = table_cell_text(
                            headers,
                            rows,
                            TableCellCoordinate { row, column: col },
                        );
                        for range in find_ranges_utf16(query, cell, case_sensitive) {
                            matches.push(DocFindMatch {
                                position: DocPosition::TableCell {
                                    segment_index: seg_idx,
                                    row,
                                    column: col,
                                    utf16_offset: range.location,
                                },
                                range,
                                matched_text: utf16_slice(cell, range).to_string(),
                                is_in_table: true,
                            });
                        }
                    }
                }
            }
            DocSegmentInput::RichBlock { body, .. } => {
                for range in find_ranges_utf16(query, body, case_sensitive) {
                    matches.push(DocFindMatch {
                        position: DocPosition::RichBlock {
                            segment_index: seg_idx,
                            utf16_offset: range.location,
                        },
                        range,
                        matched_text: utf16_slice(body, range).to_string(),
                        is_in_table: false,
                    });
                }
            }
        }
    }

    matches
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
        table: crate::domains::knowledge::editor::table::KeTableModel,
    },
    RichBlock {
        block: crate::domains::knowledge::editor::rich_block::KeScannedRichBlock,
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
        alignments: Vec<crate::domains::knowledge::editor::table::KeTableAlignment>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeDocSelection {
    pub anchor: KeDocPosition,
    pub focus: KeDocPosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeDocFindMatch {
    pub position: KeDocPosition,
    pub range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub matched_text: String,
    pub is_in_table: bool,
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

#[uniffi::export]
pub fn ke_document_serialized_utf16_range(
    segment_texts: Vec<String>,
    index: i64,
) -> Option<crate::domains::knowledge::editor::utf16::KeUtf16Range> {
    if index < 0 {
        return None;
    }
    serialized_utf16_range(&segment_texts, index as usize).map(Into::into)
}

#[uniffi::export]
pub fn ke_document_replace_prose(
    text: String,
    range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    replacement: String,
) -> Option<String> {
    replace_prose(&text, range.into(), &replacement)
}

#[uniffi::export]
pub fn ke_document_coalesce_prose(prev_text: String, next_text: String) -> String {
    coalesce_prose(&prev_text, &next_text)
}

#[uniffi::export]
pub fn ke_document_selected_markdown(
    segments: Vec<KeDocSegmentInput>,
    selection: KeDocSelection,
) -> String {
    let converted: Vec<DocSegmentInput> = segments.into_iter().map(Into::into).collect();
    let sel = DocSelection {
        anchor: selection.anchor.into(),
        focus: selection.focus.into(),
    };
    selected_markdown(&converted, sel)
}

#[uniffi::export]
pub fn ke_document_find_matches(
    segments: Vec<KeDocSegmentInput>,
    query: String,
    case_sensitive: bool,
) -> Vec<KeDocFindMatch> {
    let converted: Vec<DocSegmentInput> = segments.into_iter().map(Into::into).collect();
    find_matches(&converted, &query, case_sensitive)
        .into_iter()
        .map(|m| KeDocFindMatch {
            position: m.position.into(),
            range: m.range.into(),
            matched_text: m.matched_text,
            is_in_table: m.is_in_table,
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
    fn cross_boundary_selection_and_find() {
        let md = "Intro target.\n\n| A | B |\n| --- | --- |\n| target cell | ok |\n\nOutro target.";
        let segs = build_segments(md);
        assert_eq!(segs.len(), 3);
        let inputs: Vec<DocSegmentInput> = segs
            .into_iter()
            .map(|s| match s {
                SegmentDescriptor::Prose { text, .. } => DocSegmentInput::Prose { text },
                SegmentDescriptor::Table { table } => DocSegmentInput::Table {
                    id: table.id.clone(),
                    serialized: table.serialize_markdown(),
                    headers: table.headers,
                    rows: table.rows,
                    alignments: table.alignments,
                    line_ending: table.line_ending,
                },
                SegmentDescriptor::RichBlock { block } => DocSegmentInput::RichBlock {
                    body: block.body,
                    serialized: block.original_raw_text,
                },
            })
            .collect();

        let sel = DocSelection {
            anchor: DocPosition::Prose {
                segment_index: 0,
                utf16_offset: 0,
            },
            focus: DocPosition::Prose {
                segment_index: 2,
                utf16_offset: 7,
            },
        };
        let copied = selected_markdown(&inputs, sel);
        assert!(copied.contains("Intro target."));
        assert!(copied.contains("| target cell | ok |"));

        let matches = find_matches(&inputs, "target", false);
        assert_eq!(matches.len(), 3);
        assert!(!matches[0].is_in_table);
        assert!(matches[1].is_in_table);
        assert!(!matches[2].is_in_table);
    }
}
