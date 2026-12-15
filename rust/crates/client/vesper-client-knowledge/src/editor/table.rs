//! Pure Rust port of `MarkdownTableModel.swift`:
//! GFM pipe table parsing, alignment, cell editing, Tab/Shift-Tab navigation,
//! row/column mutations, column resizing, Edit-as-Markdown round-trip, and Tiptap-compatible serialization.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::editor::utf16::{Utf16Range, split_lines, utf16_range_to_byte_range, utf16_slice};

pub const DEFAULT_COLUMN_WIDTH: f64 = 160.0;
pub const MIN_COLUMN_WIDTH: f64 = 48.0;
pub const MAX_COLUMN_WIDTH: f64 = 1200.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TableAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TableCellCoordinate {
    pub row: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableModel {
    pub id: String,
    pub source_range: Utf16Range,
    pub utf8_byte_start: usize,
    pub utf8_byte_end: usize,
    pub original_raw_text: String,
    pub is_dirty: bool,
    pub line_ending: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub alignments: Vec<TableAlignment>,
    pub column_widths: Vec<f64>,
    pub is_editing_raw_markdown: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabNavigationResult {
    pub table: TableModel,
    pub next: TableCellCoordinate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoolTableResult {
    pub changed: bool,
    pub table: TableModel,
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").unwrap())
}

fn delimiter_cell_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^:?-{1,}:?$").unwrap())
}

fn line_break_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[ \t]*\r?\n[ \t]*").unwrap())
}

fn clamp_width(width: f64) -> f64 {
    width.clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
}

impl TableModel {
    pub fn column_count(&self) -> usize {
        self.headers.len()
    }

    pub fn total_row_count(&self) -> usize {
        1 + self.rows.len()
    }

    pub fn is_valid_coordinate(&self, coord: TableCellCoordinate) -> bool {
        coord.row < self.total_row_count() && coord.column < self.column_count()
    }

    pub fn cell_text(&self, coord: TableCellCoordinate) -> &str {
        if !self.is_valid_coordinate(coord) {
            return "";
        }
        if coord.row == 0 {
            &self.headers[coord.column]
        } else {
            &self.rows[coord.row - 1][coord.column]
        }
    }

    pub fn set_cell_text(&mut self, text: String, coord: TableCellCoordinate) {
        if !self.is_valid_coordinate(coord) {
            return;
        }
        if coord.row == 0 {
            if self.headers[coord.column] == text {
                return;
            }
            self.headers[coord.column] = text;
        } else {
            if self.rows[coord.row - 1][coord.column] == text {
                return;
            }
            self.rows[coord.row - 1][coord.column] = text;
        }
        self.is_dirty = true;
    }

    pub fn navigate_tab(
        &mut self,
        coord: TableCellCoordinate,
        backwards: bool,
    ) -> TableCellCoordinate {
        let col_count = self.column_count();
        if col_count == 0 {
            return TableCellCoordinate { row: 0, column: 0 };
        }
        let clamped_row = coord.row.min(self.total_row_count() - 1);
        let clamped_col = coord.column.min(col_count - 1);

        if backwards {
            if clamped_col > 0 {
                return TableCellCoordinate {
                    row: clamped_row,
                    column: clamped_col - 1,
                };
            }
            if clamped_row > 0 {
                return TableCellCoordinate {
                    row: clamped_row - 1,
                    column: col_count - 1,
                };
            }
            TableCellCoordinate { row: 0, column: 0 }
        } else {
            if clamped_col + 1 < col_count {
                return TableCellCoordinate {
                    row: clamped_row,
                    column: clamped_col + 1,
                };
            }
            if clamped_row + 1 < self.total_row_count() {
                return TableCellCoordinate {
                    row: clamped_row + 1,
                    column: 0,
                };
            }
            self.add_row(None, None);
            TableCellCoordinate {
                row: self.total_row_count() - 1,
                column: 0,
            }
        }
    }

    pub fn add_row(&mut self, body_index: Option<usize>, cells: Option<Vec<String>>) {
        let col_count = self.column_count();
        let normalized = match cells {
            Some(mut c) => {
                c.resize(col_count, String::new());
                c.truncate(col_count);
                c
            }
            None => vec![String::new(); col_count],
        };
        let target_index = body_index.unwrap_or(self.rows.len()).min(self.rows.len());
        self.rows.insert(target_index, normalized);
        self.is_dirty = true;
    }

    pub fn remove_row(&mut self, body_index: usize) -> bool {
        if body_index >= self.rows.len() {
            return false;
        }
        self.rows.remove(body_index);
        self.is_dirty = true;
        true
    }

    pub fn add_column(
        &mut self,
        index: Option<usize>,
        header: String,
        alignment: TableAlignment,
        width: f64,
    ) {
        let col_count = self.column_count();
        let target_index = index.unwrap_or(col_count).min(col_count);
        self.headers.insert(target_index, header);
        self.alignments.insert(target_index, alignment);
        self.column_widths.insert(target_index, clamp_width(width));
        for row in &mut self.rows {
            row.insert(target_index, String::new());
        }
        self.is_dirty = true;
    }

    pub fn remove_column(&mut self, index: usize) -> bool {
        if self.column_count() <= 1 || index >= self.column_count() {
            return false;
        }
        self.headers.remove(index);
        self.alignments.remove(index);
        self.column_widths.remove(index);
        for row in &mut self.rows {
            row.remove(index);
        }
        self.is_dirty = true;
        true
    }

    pub fn set_alignment(&mut self, alignment: TableAlignment, col_index: usize) {
        if col_index >= self.alignments.len() || self.alignments[col_index] == alignment {
            return;
        }
        self.alignments[col_index] = alignment;
        self.is_dirty = true;
    }

    pub fn resize_column(&mut self, col_index: usize, width: f64) {
        if col_index >= self.column_widths.len() {
            return;
        }
        self.column_widths[col_index] = clamp_width(width);
    }

    pub fn apply_raw_markdown(&mut self, raw: &str) -> bool {
        let trimmed = raw.trim_matches(|c| c == '\n' || c == '\r');
        let parsed = parse_tables(trimmed);
        if parsed.len() != 1 || parsed[0].original_raw_text != trimmed {
            return false;
        }
        let first = &parsed[0];
        self.headers = first.headers.clone();
        self.rows = first.rows.clone();
        self.alignments = first.alignments.clone();
        self.line_ending = first.line_ending.clone();
        self.column_widths
            .resize(self.headers.len(), DEFAULT_COLUMN_WIDTH);
        if trimmed != self.original_raw_text {
            self.is_dirty = true;
        }
        true
    }

    pub fn serialize_markdown(&self) -> String {
        if !self.is_dirty {
            return self.original_raw_text.clone();
        }
        self.serialize_tiptap_formatted()
    }

    pub fn serialize_tiptap_formatted(&self) -> String {
        serialize_tiptap_formatted(
            &self.headers,
            &self.rows,
            &self.alignments,
            &self.line_ending,
        )
    }
}

pub fn serialize_tiptap_formatted(
    headers: &[String],
    rows: &[Vec<String>],
    alignments: &[TableAlignment],
    line_ending: &str,
) -> String {
    let col_count = headers.len();
    if col_count == 0 {
        return String::new();
    }

    let escaped_headers: Vec<String> = headers
        .iter()
        .map(|h| escape_cell_for_serialization(h))
        .collect();
    let escaped_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            (0..col_count)
                .map(|col| {
                    escape_cell_for_serialization(row.get(col).map(|s| s.as_str()).unwrap_or(""))
                })
                .collect()
        })
        .collect();

    let mut col_widths = vec![3usize; col_count];
    for col in 0..col_count {
        col_widths[col] = col_widths[col].max(escaped_headers[col].chars().count());
    }
    for row in &escaped_rows {
        for col in 0..col_count {
            col_widths[col] = col_widths[col].max(row[col].chars().count());
        }
    }

    let pad = |text: &str, width: usize| -> String {
        let len = text.chars().count();
        if len >= width {
            text.to_string()
        } else {
            format!("{text}{}", " ".repeat(width - len))
        }
    };

    let mut lines = Vec::with_capacity(2 + escaped_rows.len());
    let header_cells: Vec<String> = (0..col_count)
        .map(|col| pad(&escaped_headers[col], col_widths[col]))
        .collect();
    lines.push(format!("| {} |", header_cells.join(" | ")));

    let sep_cells: Vec<String> = (0..col_count)
        .map(|col| {
            let dashes = "-".repeat(col_widths[col].max(3));
            match alignments.get(col).copied().unwrap_or(TableAlignment::None) {
                TableAlignment::Left => format!(":{dashes}"),
                TableAlignment::Right => format!("{dashes}:"),
                TableAlignment::Center => format!(":{dashes}:"),
                TableAlignment::None => dashes,
            }
        })
        .collect();
    lines.push(format!("| {} |", sep_cells.join(" | ")));

    for row in &escaped_rows {
        let body_cells: Vec<String> = (0..col_count)
            .map(|col| pad(&row[col], col_widths[col]))
            .collect();
        lines.push(format!("| {} |", body_cells.join(" | ")));
    }

    lines.join(line_ending)
}

fn escape_cell_for_serialization(raw: &str) -> String {
    let with_breaks = line_break_re().replace_all(raw, "<br>");
    let mut out = String::with_capacity(with_breaks.len());
    let mut prev_backslash = false;
    for ch in with_breaks.chars() {
        if ch == '|' && !prev_backslash {
            out.push_str("\\|");
            prev_backslash = false;
        } else {
            out.push(ch);
            prev_backslash = ch == '\\' && !prev_backslash;
        }
    }
    out
}

pub fn parse_tables(markdown: &str) -> Vec<TableModel> {
    let lines = split_lines(markdown);
    if lines.len() < 2 {
        return Vec::new();
    }

    let mut tables = Vec::new();
    let mut line_index = 0usize;

    // Skip YAML frontmatter on line 0.
    if let Some(first) = lines.first()
        && first.text == "---"
    {
        for (idx, line) in lines.iter().enumerate().skip(1) {
            if line.text == "---" || line.text == "..." {
                line_index = idx + 1;
                break;
            }
        }
    }

    let mut open_fence_char: Option<u8> = None;
    let mut open_fence_len = 0usize;

    while line_index < lines.len() {
        let line = &lines[line_index];
        if let Some(caps) = fence_re().captures(&line.text) {
            let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let info = caps.get(2).map(|m| m.as_str()).unwrap_or("").trim();
            let marker_char = marker.as_bytes().first().copied();
            if let Some(cur) = open_fence_char {
                if marker_char == Some(cur) && marker.len() >= open_fence_len && info.is_empty() {
                    open_fence_char = None;
                    open_fence_len = 0;
                }
            } else {
                open_fence_char = marker_char;
                open_fence_len = marker.len();
            }
            line_index += 1;
            continue;
        }

        if open_fence_char.is_some() {
            line_index += 1;
            continue;
        }

        if line_index + 1 < lines.len()
            && contains_unescaped_pipe(&line.text)
            && contains_unescaped_pipe(&lines[line_index + 1].text)
            && let Some(header_cells) = split_pipe_row(&line.text)
            && let Some(alignments) =
                parse_delimiter_row(&lines[line_index + 1].text, header_cells.len())
        {
            let mut body_rows = Vec::new();
            let mut last_row_index = line_index + 1;
            let mut scan_idx = line_index + 2;

            while scan_idx < lines.len() {
                let candidate = &lines[scan_idx].text;
                if is_table_terminator(candidate) || !contains_unescaped_pipe(candidate) {
                    break;
                }
                let Some(mut row_cells) = split_pipe_row(candidate) else {
                    break;
                };
                row_cells.resize(header_cells.len(), String::new());
                row_cells.truncate(header_cells.len());
                body_rows.push(row_cells);
                last_row_index = scan_idx;
                scan_idx += 1;
            }

            let start_u16 = lines[line_index].utf16_offset;
            let end_u16 =
                lines[last_row_index].utf16_offset + lines[last_row_index].content_utf16_len;
            let source_range = Utf16Range::new(start_u16, end_u16 - start_u16);
            let raw_text = utf16_slice(markdown, source_range).to_string();
            let (utf8_start, utf8_end) = utf16_range_to_byte_range(markdown, source_range);
            let line_ending = if raw_text.contains("\r\n") {
                "\r\n".to_string()
            } else {
                "\n".to_string()
            };
            let col_widths = vec![DEFAULT_COLUMN_WIDTH; header_cells.len()];

            tables.push(TableModel {
                id: format!("table-{}-{start_u16}", tables.len()),
                source_range,
                utf8_byte_start: utf8_start,
                utf8_byte_end: utf8_end,
                original_raw_text: raw_text,
                is_dirty: false,
                line_ending,
                headers: header_cells,
                rows: body_rows,
                alignments,
                column_widths: col_widths,
                is_editing_raw_markdown: false,
            });

            line_index = last_row_index + 1;
            continue;
        }

        line_index += 1;
    }

    tables
}

fn is_table_terminator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty()
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with('#')
        || trimmed.starts_with('>')
}

fn contains_unescaped_pipe(line: &str) -> bool {
    let mut in_code = false;
    let mut prev_backslash = false;
    for ch in line.chars() {
        if ch == '`' && !prev_backslash {
            in_code = !in_code;
        } else if ch == '|' && !in_code && !prev_backslash {
            return true;
        }
        prev_backslash = ch == '\\' && !prev_backslash;
    }
    false
}

fn has_unescaped_trailing_backslash_before_last(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return false;
    }
    let mut count = 0usize;
    let mut idx = chars.len() - 2;
    loop {
        if chars[idx] == '\\' {
            count += 1;
        } else {
            break;
        }
        if idx == 0 {
            break;
        }
        idx -= 1;
    }
    count % 2 == 1
}

fn split_pipe_row(line: &str) -> Option<Vec<String>> {
    let mut trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('|') {
        trimmed = rest;
    }
    if trimmed.ends_with('|') && !has_unescaped_trailing_backslash_before_last(trimmed) {
        trimmed = &trimmed[..trimmed.len() - 1];
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    let mut idx = 0usize;

    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '\\' {
            if idx + 1 < chars.len() && chars[idx + 1] == '|' && !in_code {
                current.push('|');
                idx += 2;
                continue;
            }
            current.push(ch);
            idx += 1;
            continue;
        }
        if ch == '`' {
            in_code = !in_code;
            current.push(ch);
            idx += 1;
            continue;
        }
        if ch == '|' && !in_code {
            cells.push(current.trim().to_string());
            current.clear();
            idx += 1;
            continue;
        }
        current.push(ch);
        idx += 1;
    }
    cells.push(current.trim().to_string());
    if cells.is_empty() { None } else { Some(cells) }
}

fn parse_delimiter_row(line: &str, expected_columns: usize) -> Option<Vec<TableAlignment>> {
    let cells = split_pipe_row(line)?;
    if cells.len() != expected_columns {
        return None;
    }
    let mut alignments = Vec::with_capacity(cells.len());
    for cell in cells {
        if !delimiter_cell_re().is_match(&cell) {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        let align = match (left, right) {
            (true, true) => TableAlignment::Center,
            (true, false) => TableAlignment::Left,
            (false, true) => TableAlignment::Right,
            (false, false) => TableAlignment::None,
        };
        alignments.push(align);
    }
    Some(alignments)
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeTableAlignment {
    None,
    Left,
    Center,
    Right,
}

impl From<TableAlignment> for KeTableAlignment {
    fn from(a: TableAlignment) -> Self {
        match a {
            TableAlignment::None => Self::None,
            TableAlignment::Left => Self::Left,
            TableAlignment::Center => Self::Center,
            TableAlignment::Right => Self::Right,
        }
    }
}

impl From<KeTableAlignment> for TableAlignment {
    fn from(a: KeTableAlignment) -> Self {
        match a {
            KeTableAlignment::None => Self::None,
            KeTableAlignment::Left => Self::Left,
            KeTableAlignment::Center => Self::Center,
            KeTableAlignment::Right => Self::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeTableCellCoordinate {
    pub row: i64,
    pub column: i64,
}

impl From<TableCellCoordinate> for KeTableCellCoordinate {
    fn from(c: TableCellCoordinate) -> Self {
        Self {
            row: c.row as i64,
            column: c.column as i64,
        }
    }
}

impl From<KeTableCellCoordinate> for TableCellCoordinate {
    fn from(c: KeTableCellCoordinate) -> Self {
        Self {
            row: c.row.max(0) as usize,
            column: c.column.max(0) as usize,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeTableModel {
    pub id: String,
    pub source_range: crate::editor::utf16::KeUtf16Range,
    pub utf8_byte_start: i64,
    pub utf8_byte_end: i64,
    pub original_raw_text: String,
    pub is_dirty: bool,
    pub line_ending: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub alignments: Vec<KeTableAlignment>,
    pub column_widths: Vec<f64>,
    pub is_editing_raw_markdown: bool,
}

impl From<TableModel> for KeTableModel {
    fn from(t: TableModel) -> Self {
        Self {
            id: t.id,
            source_range: t.source_range.into(),
            utf8_byte_start: t.utf8_byte_start as i64,
            utf8_byte_end: t.utf8_byte_end as i64,
            original_raw_text: t.original_raw_text,
            is_dirty: t.is_dirty,
            line_ending: t.line_ending,
            headers: t.headers,
            rows: t.rows,
            alignments: t.alignments.into_iter().map(Into::into).collect(),
            column_widths: t.column_widths,
            is_editing_raw_markdown: t.is_editing_raw_markdown,
        }
    }
}

impl From<KeTableModel> for TableModel {
    fn from(t: KeTableModel) -> Self {
        Self {
            id: t.id,
            source_range: t.source_range.into(),
            utf8_byte_start: t.utf8_byte_start.max(0) as usize,
            utf8_byte_end: t.utf8_byte_end.max(0) as usize,
            original_raw_text: t.original_raw_text,
            is_dirty: t.is_dirty,
            line_ending: t.line_ending,
            headers: t.headers,
            rows: t.rows,
            alignments: t.alignments.into_iter().map(Into::into).collect(),
            column_widths: t.column_widths,
            is_editing_raw_markdown: t.is_editing_raw_markdown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeBoolTableResult {
    pub changed: bool,
    pub table: KeTableModel,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct KeTabNavigationResult {
    pub table: KeTableModel,
    pub next: KeTableCellCoordinate,
}

#[uniffi::export]
pub fn ke_table_parse_tables(markdown: String) -> Vec<KeTableModel> {
    parse_tables(&markdown)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn ke_table_set_cell_text(
    table: KeTableModel,
    text: String,
    coord: KeTableCellCoordinate,
) -> KeTableModel {
    let mut t: TableModel = table.into();
    t.set_cell_text(text, coord.into());
    t.into()
}

#[uniffi::export]
pub fn ke_table_navigate_tab(
    table: KeTableModel,
    coord: KeTableCellCoordinate,
    backwards: bool,
) -> KeTabNavigationResult {
    let mut t: TableModel = table.into();
    let next = t.navigate_tab(coord.into(), backwards);
    KeTabNavigationResult {
        table: t.into(),
        next: next.into(),
    }
}

#[uniffi::export]
pub fn ke_table_add_row(
    table: KeTableModel,
    body_index: Option<i64>,
    cells: Option<Vec<String>>,
) -> KeTableModel {
    let mut t: TableModel = table.into();
    t.add_row(body_index.map(|i| i.max(0) as usize), cells);
    t.into()
}

#[uniffi::export]
pub fn ke_table_remove_row(table: KeTableModel, body_index: i64) -> KeBoolTableResult {
    let mut t: TableModel = table.into();
    let changed = t.remove_row(body_index.max(0) as usize);
    KeBoolTableResult {
        changed,
        table: t.into(),
    }
}

#[uniffi::export]
pub fn ke_table_add_column(
    table: KeTableModel,
    index: Option<i64>,
    header: String,
    alignment: KeTableAlignment,
    width: f64,
) -> KeTableModel {
    let mut t: TableModel = table.into();
    t.add_column(
        index.map(|i| i.max(0) as usize),
        header,
        alignment.into(),
        width,
    );
    t.into()
}

#[uniffi::export]
pub fn ke_table_remove_column(table: KeTableModel, index: i64) -> KeBoolTableResult {
    let mut t: TableModel = table.into();
    let changed = t.remove_column(index.max(0) as usize);
    KeBoolTableResult {
        changed,
        table: t.into(),
    }
}

#[uniffi::export]
pub fn ke_table_set_alignment(
    table: KeTableModel,
    alignment: KeTableAlignment,
    index: i64,
) -> KeTableModel {
    let mut t: TableModel = table.into();
    t.set_alignment(alignment.into(), index.max(0) as usize);
    t.into()
}

#[uniffi::export]
pub fn ke_table_resize_column(table: KeTableModel, index: i64, width: f64) -> KeTableModel {
    let mut t: TableModel = table.into();
    t.resize_column(index.max(0) as usize, width);
    t.into()
}

#[uniffi::export]
pub fn ke_table_apply_raw_markdown(table: KeTableModel, raw: String) -> KeBoolTableResult {
    let mut t: TableModel = table.into();
    let changed = t.apply_raw_markdown(&raw);
    KeBoolTableResult {
        changed,
        table: t.into(),
    }
}

/// `original_raw_text` verbatim while untouched, so a no-op open/save is byte-for-byte
/// identical; Tiptap-padded GFM once anything was edited.
#[uniffi::export]
pub fn ke_table_serialize(table: KeTableModel) -> String {
    if !table.is_dirty {
        return table.original_raw_text;
    }
    ke_table_serialize_tiptap_formatted(table)
}

/// The column padding of `@tiptap/extension-table` (`renderTableToMarkdown`): each column
/// padded to its widest cell, separators at least 3 wide.
#[uniffi::export]
pub fn ke_table_serialize_tiptap_formatted(table: KeTableModel) -> String {
    let alignments: Vec<TableAlignment> =
        table.alignments.iter().copied().map(Into::into).collect();
    serialize_tiptap_formatted(&table.headers, &table.rows, &alignments, &table.line_ending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_edit_navigate_resize_and_tiptap_serialize() {
        let md = "| Name | Status |\n| --- | --- |\n| Alpha | Done |";
        let mut tables = parse_tables(md);
        assert_eq!(tables.len(), 1);
        let t = &mut tables[0];
        assert!(!t.is_dirty);
        assert_eq!(t.serialize_markdown(), md);

        t.set_cell_text(
            "Beta Release".into(),
            TableCellCoordinate { row: 1, column: 0 },
        );
        assert!(t.is_dirty);
        let next1 = t.navigate_tab(TableCellCoordinate { row: 0, column: 0 }, false);
        assert_eq!(next1, TableCellCoordinate { row: 0, column: 1 });
        let back = t.navigate_tab(next1, true);
        assert_eq!(back, TableCellCoordinate { row: 0, column: 0 });
        let appended = t.navigate_tab(TableCellCoordinate { row: 1, column: 1 }, false);
        assert_eq!(appended, TableCellCoordinate { row: 2, column: 0 });
        assert_eq!(t.rows.len(), 2);

        t.add_column(None, "Owner".into(), TableAlignment::None, 160.0);
        assert_eq!(t.column_count(), 3);
        t.resize_column(0, 240.0);
        assert_eq!(t.column_widths[0], 240.0);
        assert!(t.remove_column(2));
        assert_eq!(t.column_count(), 2);

        let serialized = t.serialize_tiptap_formatted();
        assert!(serialized.contains("| Beta Release | Done   |"));
        assert!(serialized.contains("| ------------ | ------ |"));

        let edited_raw = "| Key | Val |\n| --- | --- |\n| k1  | v1  |";
        assert!(t.apply_raw_markdown(edited_raw));
        assert_eq!(t.headers, vec!["Key", "Val"]);
        assert_eq!(t.cell_text(TableCellCoordinate { row: 1, column: 1 }), "v1");
    }

    #[test]
    fn ke_table_model_serializes_verbatim_until_edited() {
        let md = "|a|b|\n|-|-|\n|1|2|";
        let table = ke_table_parse_tables(md.into()).remove(0);
        assert_eq!(ke_table_serialize(table.clone()), md);
        assert_eq!(
            ke_table_serialize_tiptap_formatted(table.clone()),
            "| a   | b   |\n| --- | --- |\n| 1   | 2   |"
        );

        let edited = ke_table_set_cell_text(
            table,
            "one".into(),
            KeTableCellCoordinate { row: 1, column: 0 },
        );
        assert!(edited.is_dirty);
        assert_eq!(
            ke_table_serialize(edited),
            "| a   | b   |\n| --- | --- |\n| one | 2   |"
        );
    }

    #[test]
    fn table_utf16_ranges_with_emoji_prefix() {
        let md = "🎲 Intro\n\n| A | B |\n| - | - |\n| 🧪 | 2 |";
        let tables = parse_tables(md);
        assert_eq!(tables.len(), 1);
        // "🎲 Intro\n\n" -> 2 + 1 + 5 + 2 = 10 UTF-16 units
        assert_eq!(tables[0].source_range.location, 10);
        assert_eq!(
            utf16_slice(md, tables[0].source_range),
            "| A | B |\n| - | - |\n| 🧪 | 2 |"
        );
    }
}
