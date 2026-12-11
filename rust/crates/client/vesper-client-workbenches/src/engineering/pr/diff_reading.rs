//! Portable PR diff reading logic: word-level LCS diffing, split rows, change blocks,
//! hunk context/gaps, and margin note stacking (`PRDiffReadingLogic.swift`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::guide::{GuideFileLite, starts_folded};

pub const MAX_TOKEN_COMPARISONS: usize = 40_000;
pub const MAX_CHANGED_SHARE: f64 = 0.6;
pub const NOTES_LANE_WIDTH: f64 = 300.0;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct ChangedRangesOutput {
    pub old: Vec<[usize; 2]>,
    pub new: Vec<[usize; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    text: String,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Word,
    Space,
    Punct,
}

fn char_kind(c: char) -> TokenKind {
    if c.is_alphabetic() || c.is_numeric() || c == '_' {
        TokenKind::Word
    } else if c.is_whitespace() {
        TokenKind::Space
    } else {
        TokenKind::Punct
    }
}

fn tokenize(line: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut current: Option<TokenKind> = None;
    let mut start_offset = 0usize;
    let mut buf = String::new();
    let mut offset = 0usize;

    for ch in line.chars() {
        let k = char_kind(ch);
        if current == Some(k) && k != TokenKind::Punct {
            buf.push(ch);
        } else {
            if current.is_some() {
                tokens.push(Token {
                    text: std::mem::take(&mut buf),
                    start: start_offset,
                    end: offset,
                });
            }
            buf.push(ch);
            start_offset = offset;
            current = Some(k);
        }
        offset += 1;
    }

    if current.is_some() {
        tokens.push(Token {
            text: buf,
            start: start_offset,
            end: offset,
        });
    }

    tokens
}

fn append_range(range: [usize; 2], ranges: &mut Vec<[usize; 2]>) {
    if let Some(last) = ranges.last_mut()
        && last[1] == range[0]
    {
        last[1] = range[1];
        return;
    }
    ranges.push(range);
}

fn trim_whitespace(ranges: &[[usize; 2]], chars: &[char]) -> Vec<[usize; 2]> {
    let mut out = Vec::with_capacity(ranges.len());
    for &[start, end] in ranges {
        let mut lower = start;
        let mut upper = end;
        while lower < upper && chars.get(lower).is_some_and(|c| c.is_whitespace()) {
            lower += 1;
        }
        while upper > lower && chars.get(upper - 1).is_some_and(|c| c.is_whitespace()) {
            upper -= 1;
        }
        if lower < upper {
            out.push([lower, upper]);
        }
    }
    out
}

/// Computes word-level changed character ranges between a removed line and its replacement.
pub fn changed_ranges(old: &str, new: &str) -> ChangedRangesOutput {
    if old == new {
        return ChangedRangesOutput::default();
    }
    let a = tokenize(old);
    let b = tokenize(new);
    if a.is_empty() || b.is_empty() || a.len().saturating_mul(b.len()) > MAX_TOKEN_COMPARISONS {
        return ChangedRangesOutput::default();
    }

    let n = a.len();
    let m = b.len();
    let cols = m + 1;
    let mut lcs = vec![0usize; (n + 1) * cols];

    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let eq = a
                .get(i)
                .zip(b.get(j))
                .is_some_and(|(ta, tb)| ta.text == tb.text);
            let val = if eq {
                lcs.get((i + 1) * cols + (j + 1)).copied().unwrap_or(0) + 1
            } else {
                let down = lcs.get((i + 1) * cols + j).copied().unwrap_or(0);
                let right = lcs.get(i * cols + (j + 1)).copied().unwrap_or(0);
                down.max(right)
            };
            if let Some(slot) = lcs.get_mut(i * cols + j) {
                *slot = val;
            }
        }
    }

    let mut old_changed: Vec<[usize; 2]> = Vec::new();
    let mut new_changed: Vec<[usize; 2]> = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n || j < m {
        let eq = i < n
            && j < m
            && a.get(i)
                .zip(b.get(j))
                .is_some_and(|(ta, tb)| ta.text == tb.text);
        if eq {
            i += 1;
            j += 1;
        } else if j < m
            && (i == n
                || lcs.get(i * cols + (j + 1)).copied().unwrap_or(0)
                    >= lcs.get((i + 1) * cols + j).copied().unwrap_or(0))
        {
            if let Some(tok) = b.get(j) {
                append_range([tok.start, tok.end], &mut new_changed);
            }
            j += 1;
        } else {
            if let Some(tok) = a.get(i) {
                append_range([tok.start, tok.end], &mut old_changed);
            }
            i += 1;
        }
    }

    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let old_changed_len: usize = old_changed.iter().map(|r| r[1].saturating_sub(r[0])).sum();
    let new_changed_len: usize = new_changed.iter().map(|r| r[1].saturating_sub(r[0])).sum();
    let old_share = old_changed_len as f64 / old_chars.len().max(1) as f64;
    let new_share = new_changed_len as f64 / new_chars.len().max(1) as f64;

    if old_share > MAX_CHANGED_SHARE && new_share > MAX_CHANGED_SHARE {
        return ChangedRangesOutput::default();
    }

    ChangedRangesOutput {
        old: trim_whitespace(&old_changed, &old_chars),
        new: trim_whitespace(&new_changed, &new_chars),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrDiffRow {
    pub id: i64,
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub old_line: Option<i64>,
    #[serde(default)]
    pub new_line: Option<i64>,
}

pub type DiffRowLite = EnPrDiffRow;

/// Pairs each removed row with the added row that replaced it by position in a deletion/addition block.
pub fn replacement_pairs(rows: &[DiffRowLite]) -> Vec<[i64; 2]> {
    let mut pairs = Vec::new();
    let mut index = 0usize;
    while let Some(row) = rows.get(index) {
        if row.kind != "deletion" {
            index += 1;
            continue;
        }
        let mut deletions = Vec::new();
        while let Some(r) = rows.get(index) {
            if r.kind != "deletion" {
                break;
            }
            deletions.push(r.id);
            index += 1;
        }
        let mut additions = Vec::new();
        while let Some(r) = rows.get(index) {
            if r.kind != "addition" {
                break;
            }
            additions.push(r.id);
            index += 1;
        }
        for (del_id, add_id) in deletions.into_iter().zip(additions) {
            pairs.push([del_id, add_id]);
        }
    }
    pairs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowWordChangesOutput {
    pub row_id: i64,
    pub ranges: Vec<[usize; 2]>,
}

/// Computes word-level changes for every replaced row in a hunk.
pub fn word_changes(rows: &[DiffRowLite]) -> Vec<RowWordChangesOutput> {
    let by_id: HashMap<i64, &DiffRowLite> = rows.iter().map(|r| (r.id, r)).collect();
    let mut out = Vec::new();
    for [del_id, add_id] in replacement_pairs(rows) {
        let (Some(deletion), Some(addition)) = (by_id.get(&del_id), by_id.get(&add_id)) else {
            continue;
        };
        let ranges = changed_ranges(&deletion.text, &addition.text);
        if !ranges.old.is_empty() {
            out.push(RowWordChangesOutput {
                row_id: del_id,
                ranges: ranges.old,
            });
        }
        if !ranges.new.is_empty() {
            out.push(RowWordChangesOutput {
                row_id: add_id,
                ranges: ranges.new,
            });
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitRowIndices {
    pub left_index: Option<usize>,
    pub right_index: Option<usize>,
}

/// Lays a hunk's rows out side-by-side using original row indices.
pub fn split_rows(row_kinds: &[String]) -> Vec<SplitRowIndices> {
    let mut out = Vec::new();
    let mut index = 0usize;
    while let Some(kind) = row_kinds.get(index) {
        match kind.as_str() {
            "context" => {
                out.push(SplitRowIndices {
                    left_index: Some(index),
                    right_index: Some(index),
                });
                index += 1;
            }
            "deletion" | "addition" => {
                let mut deletions = Vec::new();
                let mut additions = Vec::new();
                while let Some(k) = row_kinds.get(index) {
                    if k != "deletion" {
                        break;
                    }
                    deletions.push(index);
                    index += 1;
                }
                while let Some(k) = row_kinds.get(index) {
                    if k != "addition" {
                        break;
                    }
                    additions.push(index);
                    index += 1;
                }
                let count = deletions.len().max(additions.len());
                for k in 0..count {
                    out.push(SplitRowIndices {
                        left_index: deletions.get(k).copied(),
                        right_index: additions.get(k).copied(),
                    });
                }
            }
            _ => {
                index += 1;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrDiffHunk {
    pub id: i64,
    #[serde(default)]
    pub old_start: i64,
    #[serde(default)]
    pub new_start: i64,
    #[serde(default)]
    pub rows: Vec<EnPrDiffRow>,
}

pub type DiffHunkLite = EnPrDiffHunk;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrDiffChangeStop {
    pub hunk_id: i64,
    pub row_id: i64,
    pub line: i64,
    pub side: String,
}

pub type ChangeStopOutput = EnPrDiffChangeStop;

/// The first row of every contiguous run of added or removed lines, in file order.
pub fn change_stops(hunks: &[DiffHunkLite]) -> Vec<ChangeStopOutput> {
    let mut stops = Vec::new();
    for hunk in hunks {
        let mut in_change = false;
        for row in &hunk.rows {
            let is_change = row.kind == "addition" || row.kind == "deletion";
            if is_change && !in_change {
                let side = if row.kind == "deletion" {
                    "LEFT"
                } else {
                    "RIGHT"
                };
                let line = if side == "LEFT" {
                    row.old_line.unwrap_or(0)
                } else {
                    row.new_line.unwrap_or(0)
                };
                stops.push(ChangeStopOutput {
                    hunk_id: hunk.id,
                    row_id: row.id,
                    line,
                    side: side.to_string(),
                });
            }
            in_change = is_change;
        }
    }
    stops
}

pub fn step(current: Option<i64>, by: i64, count: i64) -> Option<i64> {
    if count <= 0 {
        return None;
    }
    let Some(cur) = current else {
        return Some(if by >= 0 { 0 } else { count - 1 });
    };
    Some((cur + by).clamp(0, count - 1))
}

pub fn adjacent_path(paths: &[String], current: Option<&str>, by: i64) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let Some(cur) = current else {
        return paths.first().cloned();
    };
    let Some(index) = paths.iter().position(|p| p == cur) else {
        return paths.first().cloned();
    };
    let next = index as i64 + by;
    if next < 0 {
        return None;
    }
    paths.get(next as usize).cloned()
}

pub fn starting_path(order: &[String], guide_files: Option<&[GuideFileLite]>) -> Option<String> {
    if let Some(files) = guide_files
        && let Some(found) = order.iter().find(|path| {
            let entry = files.iter().find(|f| f.path == **path);
            !starts_folded(entry)
        })
    {
        return Some(found.clone());
    }
    order.first().cloned()
}

pub fn next_unread_path(
    order: &[String],
    after: &str,
    guide_files: Option<&[GuideFileLite]>,
) -> Option<String> {
    let index = order.iter().position(|p| p == after)?;
    let tail = order.get(index + 1..)?;
    tail.iter()
        .find(|path| {
            let entry = guide_files.and_then(|files| files.iter().find(|f| f.path == **path));
            !starts_folded(entry)
        })
        .cloned()
}

pub fn hunk_context(header: &str) -> String {
    let parts: Vec<&str> = header.split("@@").collect();
    if parts.len() < 3 {
        return String::new();
    }
    let rest = parts.get(2..).unwrap_or_default();
    rest.join("@@").trim().to_string()
}

pub const DEFAULT_GAP_EXPAND_STEP: i64 = 20;
pub const TRAILING_GAP_HUNK_ID: i64 = -1;
const EXPANDED_ROW_ID_OFFSET: i64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrDiffGap {
    /// Hunk ID this gap precedes, or `-1` (`TRAILING_GAP_HUNK_ID`) for the trailing gap after the last hunk.
    pub hunk_id: i64,
    /// First hidden 1-based line number in the new file.
    pub new_start: i64,
    /// Exclusive end 1-based line number in the new file.
    pub new_end: i64,
    /// Offset from new line number to old line number: `old_line = new_line + old_offset`.
    pub old_offset: i64,
    /// Whether there is a preceding hunk (expanding downward from the top of the gap is valid).
    pub can_expand_down: bool,
    /// Whether there is a following hunk (expanding upward from the bottom of the gap is valid).
    pub can_expand_up: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnPrGapExpansion {
    /// Number of lines revealed from the top of the gap (immediately below the previous hunk).
    pub top: i64,
    /// Number of lines revealed from the bottom of the gap (immediately above the next hunk).
    pub bottom: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrExpandedGapRows {
    /// Context rows revealed at the top of the gap (render immediately after the previous hunk).
    pub top_rows: Vec<EnPrDiffRow>,
    /// Context rows revealed at the bottom of the gap (render immediately before the next hunk).
    pub bottom_rows: Vec<EnPrDiffRow>,
    /// Unchanged lines still hidden inside this gap.
    pub remaining: i64,
}

/// Computes every hidden unchanged-line gap in a parsed diff, including an optional
/// trailing gap after the last hunk when `total_new_lines` is known.
pub fn diff_gaps(hunks: &[DiffHunkLite], total_new_lines: Option<i64>) -> Vec<EnPrDiffGap> {
    let mut out = Vec::new();
    if hunks.is_empty() {
        return out;
    }

    let mut next_new_line: i64 = 1;
    let mut next_old_line: i64 = 1;

    for (index, hunk) in hunks.iter().enumerate() {
        let gap_end = hunk.new_start;
        if gap_end > next_new_line && next_new_line >= 1 {
            let old_offset = if index == 0 {
                hunk.old_start - hunk.new_start
            } else {
                next_old_line - next_new_line
            };
            out.push(EnPrDiffGap {
                hunk_id: hunk.id,
                new_start: next_new_line,
                new_end: gap_end,
                old_offset,
                can_expand_down: index > 0,
                can_expand_up: true,
            });
        }
        let new_lines = hunk
            .rows
            .iter()
            .filter(|r| r.kind == "context" || r.kind == "addition")
            .count() as i64;
        let old_lines = hunk
            .rows
            .iter()
            .filter(|r| r.kind == "context" || r.kind == "deletion")
            .count() as i64;
        next_new_line = if hunk.new_start == 0 && new_lines == 0 {
            1
        } else {
            hunk.new_start + new_lines
        };
        next_old_line = if hunk.old_start == 0 && old_lines == 0 {
            1
        } else {
            hunk.old_start + old_lines
        };
    }

    if let Some(total) = total_new_lines
        && next_new_line >= 1
        && total >= next_new_line
    {
        out.push(EnPrDiffGap {
            hunk_id: TRAILING_GAP_HUNK_ID,
            new_start: next_new_line,
            new_end: total + 1,
            old_offset: next_old_line - next_new_line,
            can_expand_down: true,
            can_expand_up: false,
        });
    }

    out
}

pub fn gap_total_lines(gap: &EnPrDiffGap) -> i64 {
    (gap.new_end - gap.new_start).max(0)
}

pub fn gap_remaining(gap: &EnPrDiffGap, expansion: EnPrGapExpansion) -> i64 {
    let total = gap_total_lines(gap);
    let top = expansion.top.clamp(0, total);
    let bottom = expansion.bottom.clamp(0, total - top);
    (total - top - bottom).max(0)
}

/// Applies an expansion action (`"up"`, `"down"`, or `"all"`) to a gap without letting
/// top and bottom expansions overlap.
pub fn expand_gap(
    gap: &EnPrDiffGap,
    current: EnPrGapExpansion,
    direction: &str,
    step: i64,
) -> EnPrGapExpansion {
    let total = gap_total_lines(gap);
    if total == 0 {
        return EnPrGapExpansion::default();
    }
    let step = if step > 0 {
        step
    } else {
        DEFAULT_GAP_EXPAND_STEP
    };
    let mut top = current.top.clamp(0, total);
    let mut bottom = current.bottom.clamp(0, total - top);
    let remaining = total - top - bottom;
    if remaining <= 0 {
        return EnPrGapExpansion { top, bottom };
    }
    match direction {
        "down" => {
            if gap.can_expand_down {
                top += step.min(remaining);
            } else {
                bottom += step.min(remaining);
            }
        }
        "up" => {
            if gap.can_expand_up {
                bottom += step.min(remaining);
            } else {
                top += step.min(remaining);
            }
        }
        _ => {
            if gap.can_expand_up && !gap.can_expand_down {
                bottom = total - top;
            } else {
                top = total - bottom;
            }
        }
    }
    EnPrGapExpansion { top, bottom }
}

/// Builds synthetic context `EnPrDiffRow` slices for the expanded top and bottom portions
/// of a gap using 1-based indexing into `file_lines`.
pub fn gap_expanded_rows(
    gap: &EnPrDiffGap,
    expansion: EnPrGapExpansion,
    file_lines: &[String],
) -> EnPrExpandedGapRows {
    let total = gap_total_lines(gap);
    let top = expansion.top.clamp(0, total);
    let bottom = expansion.bottom.clamp(0, total - top);
    let remaining = (total - top - bottom).max(0);

    let make_row = |new_line: i64| -> Option<EnPrDiffRow> {
        let idx = usize::try_from(new_line - 1).ok()?;
        let text = file_lines.get(idx)?.clone();
        let old_line = new_line + gap.old_offset;
        Some(EnPrDiffRow {
            id: -(new_line + EXPANDED_ROW_ID_OFFSET),
            kind: "context".to_string(),
            text,
            old_line: if old_line > 0 { Some(old_line) } else { None },
            new_line: Some(new_line),
        })
    };

    let top_rows = (gap.new_start..gap.new_start + top)
        .filter_map(make_row)
        .collect();
    let bottom_rows = (gap.new_end - bottom..gap.new_end)
        .filter_map(make_row)
        .collect();

    EnPrExpandedGapRows {
        top_rows,
        bottom_rows,
        remaining,
    }
}

pub fn hidden_lines_before(hunks: &[DiffHunkLite]) -> Vec<[i64; 2]> {
    let mut out = Vec::with_capacity(hunks.len());
    let mut next_new_line: i64 = 1;
    for hunk in hunks {
        let hidden = (hunk.new_start - next_new_line).max(0);
        out.push([hunk.id, hidden]);
        let new_lines = hunk
            .rows
            .iter()
            .filter(|r| r.kind == "context" || r.kind == "addition")
            .count() as i64;
        next_new_line = hunk.new_start + new_lines;
    }
    out
}

pub fn notes_fit_in_margin(width: f64, split: bool) -> bool {
    width - NOTES_LANE_WIDTH >= if split { 1000.0 } else { 680.0 }
}

pub fn anchor_key(side: &str, line: i64) -> String {
    let norm = if side.is_empty() {
        "RIGHT".to_string()
    } else {
        side.to_uppercase()
    };
    format!("{norm}:{line}")
}

pub fn stack_notes(desired: &[Option<f64>], heights: &[f64], spacing: f64) -> Vec<f64> {
    let mut tops = Vec::with_capacity(heights.len());
    let mut floor = 0.0f64;
    for (index, &height) in heights.iter().enumerate() {
        let want = desired.get(index).copied().flatten();
        let top = want.unwrap_or(floor).max(floor);
        tops.push(top);
        floor = top + height + spacing;
    }
    tops
}

// --- Typed UniFFI exports ---

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrIntRange {
    pub start: i64,
    pub end: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrChangedRanges {
    pub old: Vec<EnPrIntRange>,
    pub new: Vec<EnPrIntRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrIntPair {
    pub first: i64,
    pub second: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrRowWordChanges {
    pub row_id: i64,
    pub ranges: Vec<EnPrIntRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EnPrSplitRowIndices {
    pub left_index: Option<i64>,
    pub right_index: Option<i64>,
}

#[uniffi::export]
pub fn en_pr_diff_changed_ranges(old: String, new: String) -> EnPrChangedRanges {
    let out = changed_ranges(&old, &new);
    EnPrChangedRanges {
        old: out
            .old
            .into_iter()
            .map(|r| EnPrIntRange {
                start: r[0] as i64,
                end: r[1] as i64,
            })
            .collect(),
        new: out
            .new
            .into_iter()
            .map(|r| EnPrIntRange {
                start: r[0] as i64,
                end: r[1] as i64,
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn en_pr_diff_replacement_pairs(rows: Vec<EnPrDiffRow>) -> Vec<EnPrIntPair> {
    replacement_pairs(&rows)
        .into_iter()
        .map(|[first, second]| EnPrIntPair { first, second })
        .collect()
}

#[uniffi::export]
pub fn en_pr_diff_word_changes(rows: Vec<EnPrDiffRow>) -> Vec<EnPrRowWordChanges> {
    word_changes(&rows)
        .into_iter()
        .map(|item| EnPrRowWordChanges {
            row_id: item.row_id,
            ranges: item
                .ranges
                .into_iter()
                .map(|r| EnPrIntRange {
                    start: r[0] as i64,
                    end: r[1] as i64,
                })
                .collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn en_pr_diff_split_rows(row_kinds: Vec<String>) -> Vec<EnPrSplitRowIndices> {
    split_rows(&row_kinds)
        .into_iter()
        .map(|item| EnPrSplitRowIndices {
            left_index: item.left_index.map(|i| i as i64),
            right_index: item.right_index.map(|i| i as i64),
        })
        .collect()
}

#[uniffi::export]
pub fn en_pr_diff_change_stops(hunks: Vec<EnPrDiffHunk>) -> Vec<EnPrDiffChangeStop> {
    change_stops(&hunks)
}

#[uniffi::export]
pub fn en_pr_diff_step(current: Option<i64>, by: i64, count: i64) -> Option<i64> {
    step(current, by, count)
}

#[uniffi::export]
pub fn en_pr_diff_adjacent_path(
    paths: Vec<String>,
    current: Option<String>,
    by: i64,
) -> Option<String> {
    adjacent_path(&paths, current.as_deref(), by)
}

#[uniffi::export]
pub fn en_pr_diff_starting_path(
    order: Vec<String>,
    guide_files: Option<Vec<super::guide::EnPrGuideFile>>,
) -> Option<String> {
    starting_path(&order, guide_files.as_deref())
}

#[uniffi::export]
pub fn en_pr_diff_next_unread_path(
    order: Vec<String>,
    after: String,
    guide_files: Option<Vec<super::guide::EnPrGuideFile>>,
) -> Option<String> {
    next_unread_path(&order, &after, guide_files.as_deref())
}

#[uniffi::export]
pub fn en_pr_diff_hunk_context(header: String) -> String {
    hunk_context(&header)
}

#[uniffi::export]
pub fn en_pr_diff_hidden_lines_before(hunks: Vec<EnPrDiffHunk>) -> Vec<EnPrIntPair> {
    hidden_lines_before(&hunks)
        .into_iter()
        .map(|[first, second]| EnPrIntPair { first, second })
        .collect()
}

#[uniffi::export]
pub fn en_pr_diff_gaps(hunks: Vec<EnPrDiffHunk>, total_new_lines: Option<i64>) -> Vec<EnPrDiffGap> {
    diff_gaps(&hunks, total_new_lines)
}

#[uniffi::export]
pub fn en_pr_diff_expand_gap(
    gap: EnPrDiffGap,
    current: EnPrGapExpansion,
    direction: String,
    step: i64,
) -> EnPrGapExpansion {
    expand_gap(&gap, current, &direction, step)
}

#[uniffi::export]
pub fn en_pr_diff_gap_remaining(gap: EnPrDiffGap, expansion: EnPrGapExpansion) -> i64 {
    gap_remaining(&gap, expansion)
}

#[uniffi::export]
pub fn en_pr_diff_gap_expanded_rows(
    gap: EnPrDiffGap,
    expansion: EnPrGapExpansion,
    file_lines: Vec<String>,
) -> EnPrExpandedGapRows {
    gap_expanded_rows(&gap, expansion, &file_lines)
}

#[uniffi::export]
pub fn en_pr_diff_notes_fit_in_margin(width: f64, split: bool) -> bool {
    notes_fit_in_margin(width, split)
}

#[uniffi::export]
pub fn en_pr_diff_anchor_key(side: String, line: i64) -> String {
    anchor_key(&side, line)
}

#[uniffi::export]
pub fn en_pr_diff_stack_notes(
    desired: Vec<Option<f64>>,
    heights: Vec<f64>,
    spacing: f64,
) -> Vec<f64> {
    stack_notes(&desired, &heights, spacing)
}

// --- Wire structs & dispatcher ---

#[derive(Deserialize)]
struct ChangedRangesReq {
    old: String,
    new: String,
}

#[derive(Deserialize)]
struct DiffRowsReq {
    rows: Vec<DiffRowLite>,
}

#[derive(Serialize)]
struct PairsResp {
    pairs: Vec<[i64; 2]>,
}

#[derive(Serialize)]
struct WordChangesResp {
    changes: Vec<RowWordChangesOutput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplitRowsReq {
    row_kinds: Vec<String>,
}

#[derive(Serialize)]
struct SplitRowsResp {
    rows: Vec<SplitRowIndices>,
}

#[derive(Deserialize)]
struct HunksReq {
    hunks: Vec<DiffHunkLite>,
}

#[derive(Serialize)]
struct ChangeStopsResp {
    stops: Vec<ChangeStopOutput>,
}

#[derive(Deserialize)]
struct StepReq {
    #[serde(default)]
    current: Option<i64>,
    step: i64,
    count: i64,
}

#[derive(Serialize)]
struct OptIntResp {
    value: Option<i64>,
}

#[derive(Deserialize)]
struct AdjacentPathReq {
    paths: Vec<String>,
    #[serde(default)]
    current: Option<String>,
    step: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartingPathReq {
    order: Vec<String>,
    #[serde(default)]
    guide_files: Option<Vec<GuideFileLite>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NextUnreadPathReq {
    order: Vec<String>,
    after: String,
    #[serde(default)]
    guide_files: Option<Vec<GuideFileLite>>,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Deserialize)]
struct ValueReq {
    value: String,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct HiddenLinesResp {
    entries: Vec<[i64; 2]>,
}

#[derive(Deserialize)]
struct NotesFitReq {
    width: f64,
    split: bool,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Deserialize)]
struct AnchorKeyReq {
    side: String,
    line: i64,
}

#[derive(Deserialize)]
struct StackNotesReq {
    desired: Vec<Option<f64>>,
    heights: Vec<f64>,
    spacing: f64,
}

#[derive(Serialize)]
struct TopsResp {
    tops: Vec<f64>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "diff.changed_ranges" => {
            let req: ChangedRangesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&changed_ranges(&req.old, &req.new)).map_err(|e| e.to_string())
        }
        "diff.replacement_pairs" => {
            let req: DiffRowsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&PairsResp {
                pairs: replacement_pairs(&req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "diff.word_changes" => {
            let req: DiffRowsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&WordChangesResp {
                changes: word_changes(&req.rows),
            })
            .map_err(|e| e.to_string())
        }
        "diff.split_rows" => {
            let req: SplitRowsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&SplitRowsResp {
                rows: split_rows(&req.row_kinds),
            })
            .map_err(|e| e.to_string())
        }
        "diff.change_stops" => {
            let req: HunksReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&ChangeStopsResp {
                stops: change_stops(&req.hunks),
            })
            .map_err(|e| e.to_string())
        }
        "diff.step" => {
            let req: StepReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIntResp {
                value: step(req.current, req.step, req.count),
            })
            .map_err(|e| e.to_string())
        }
        "diff.adjacent_path" => {
            let req: AdjacentPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: adjacent_path(&req.paths, req.current.as_deref(), req.step),
            })
            .map_err(|e| e.to_string())
        }
        "diff.starting_path" => {
            let req: StartingPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: starting_path(&req.order, req.guide_files.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "diff.next_unread_path" => {
            let req: NextUnreadPathReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: next_unread_path(&req.order, &req.after, req.guide_files.as_deref()),
            })
            .map_err(|e| e.to_string())
        }
        "diff.hunk_context" => {
            let req: ValueReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: hunk_context(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "diff.hidden_lines_before" => {
            let req: HunksReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&HiddenLinesResp {
                entries: hidden_lines_before(&req.hunks),
            })
            .map_err(|e| e.to_string())
        }
        "diff.notes_fit_in_margin" => {
            let req: NotesFitReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: notes_fit_in_margin(req.width, req.split),
            })
            .map_err(|e| e.to_string())
        }
        "diff.anchor_key" => {
            let req: AnchorKeyReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: anchor_key(&req.side, req.line),
            })
            .map_err(|e| e.to_string())
        }
        "diff.stack_notes" => {
            let req: StackNotesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&TopsResp {
                tops: stack_notes(&req.desired, &req.heights, req.spacing),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown diff op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn substrings(line: &str, ranges: &[[usize; 2]]) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        ranges
            .iter()
            .map(|&[s, e]| chars[s..e].iter().collect())
            .collect()
    }

    #[test]
    fn marks_only_changed_words_and_ignores_indentation() {
        let old = "\t_, err := s.db.Exec(ctx, upsertViewSQL, v.PRID, v.Path)";
        let new = "\t_, err = s.db.Exec(ctx, upsertViewSQL, v.PRID, v.Path, sha)";
        let r = changed_ranges(old, new);
        assert_eq!(substrings(old, &r.old), vec![":"]);
        assert_eq!(substrings(new, &r.new), vec![", sha"]);

        let r2 = changed_ranges("    foo(a)", "        foo(a, b)");
        assert!(r2.old.is_empty());
        assert_eq!(substrings("        foo(a, b)", &r2.new), vec![", b"]);

        let r3 = changed_ranges("return err", "log.Fatal(cause)");
        assert!(r3.old.is_empty() && r3.new.is_empty());

        let r4 = changed_ranges("same", "same");
        assert!(r4.old.is_empty() && r4.new.is_empty());
    }

    #[test]
    fn split_rows_and_change_stops() {
        let kinds: Vec<String> = vec![
            "context", "deletion", "deletion", "addition", "addition", "addition", "context",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let split = split_rows(&kinds);
        assert_eq!(split.len(), 5);
        assert_eq!(split[0].left_index, Some(0));
        assert_eq!(split[0].right_index, Some(0));
        assert_eq!(split[3].left_index, None);
        assert_eq!(split[3].right_index, Some(5));

        let hunks = vec![DiffHunkLite {
            id: 0,
            old_start: 41,
            new_start: 41,
            rows: vec![
                DiffRowLite {
                    id: 1,
                    kind: "context".to_string(),
                    text: "a".to_string(),
                    old_line: Some(41),
                    new_line: Some(41),
                },
                DiffRowLite {
                    id: 2,
                    kind: "addition".to_string(),
                    text: "b".to_string(),
                    old_line: None,
                    new_line: Some(42),
                },
                DiffRowLite {
                    id: 3,
                    kind: "context".to_string(),
                    text: "c".to_string(),
                    old_line: Some(42),
                    new_line: Some(43),
                },
            ],
        }];
        let stops = change_stops(&hunks);
        assert_eq!(stops.len(), 1);
        assert_eq!(anchor_key(&stops[0].side, stops[0].line), "RIGHT:42");
        assert_eq!(hidden_lines_before(&hunks), vec![[0, 40]]);
    }

    #[test]
    fn navigation_hunk_context_and_margin_notes() {
        assert_eq!(step(None, 1, 3), Some(0));
        assert_eq!(step(None, -1, 3), Some(2));
        assert_eq!(step(Some(2), 1, 3), Some(2));
        assert_eq!(step(None, 1, 0), None);

        let paths = vec!["a.go".to_string(), "b.go".to_string(), "c.go".to_string()];
        assert_eq!(
            adjacent_path(&paths, Some("a.go"), 1).as_deref(),
            Some("b.go")
        );
        assert_eq!(adjacent_path(&paths, Some("c.go"), 1), None);

        assert_eq!(
            hunk_context("@@ -41,3 +41,4 @@ func (s *Store) MarkViewed() {"),
            "func (s *Store) MarkViewed() {"
        );
        assert_eq!(hunk_context("@@ -1 +1 @@"), "");

        assert!(notes_fit_in_margin(1048.0, false));
        assert!(!notes_fit_in_margin(1048.0, true));
        assert!(notes_fit_in_margin(1400.0, true));

        let tops = stack_notes(
            &[Some(100.0), Some(120.0), None, Some(600.0)],
            &[80.0, 40.0, 30.0, 50.0],
            8.0,
        );
        assert_eq!(tops, vec![100.0, 188.0, 236.0, 600.0]);
    }

    #[test]
    fn diff_gaps_and_expansion_preserve_old_line_offsets() {
        // Hunk 0: @@ -10,2 +10,4 @@ (adds 2 lines -> old ends at 12, new ends at 14, offset = -2)
        // Hunk 1: @@ -50,2 +52,2 @@ (gap is new 14..52 = 38 lines, old 12..50)
        let hunks = vec![
            DiffHunkLite {
                id: 0,
                old_start: 10,
                new_start: 10,
                rows: vec![
                    DiffRowLite {
                        id: 1,
                        kind: "context".into(),
                        text: "l10".into(),
                        old_line: Some(10),
                        new_line: Some(10),
                    },
                    DiffRowLite {
                        id: 2,
                        kind: "addition".into(),
                        text: "add1".into(),
                        old_line: None,
                        new_line: Some(11),
                    },
                    DiffRowLite {
                        id: 3,
                        kind: "addition".into(),
                        text: "add2".into(),
                        old_line: None,
                        new_line: Some(12),
                    },
                    DiffRowLite {
                        id: 4,
                        kind: "context".into(),
                        text: "l11".into(),
                        old_line: Some(11),
                        new_line: Some(13),
                    },
                ],
            },
            DiffHunkLite {
                id: 1,
                old_start: 50,
                new_start: 52,
                rows: vec![
                    DiffRowLite {
                        id: 5,
                        kind: "context".into(),
                        text: "l52".into(),
                        old_line: Some(50),
                        new_line: Some(52),
                    },
                    DiffRowLite {
                        id: 6,
                        kind: "context".into(),
                        text: "l53".into(),
                        old_line: Some(51),
                        new_line: Some(53),
                    },
                ],
            },
        ];

        let gaps = diff_gaps(&hunks, Some(60));
        assert_eq!(gaps.len(), 3);

        // Top gap: new 1..10 (9 lines), only expand up.
        assert_eq!(gaps[0].hunk_id, 0);
        assert_eq!(gaps[0].new_start, 1);
        assert_eq!(gaps[0].new_end, 10);
        assert_eq!(gaps[0].old_offset, 0);
        assert!(!gaps[0].can_expand_down);
        assert!(gaps[0].can_expand_up);

        // Middle gap: new 14..52 (38 lines), old_offset = -2, expand both ways.
        assert_eq!(gaps[1].hunk_id, 1);
        assert_eq!(gaps[1].new_start, 14);
        assert_eq!(gaps[1].new_end, 52);
        assert_eq!(gaps[1].old_offset, -2);
        assert!(gaps[1].can_expand_down);
        assert!(gaps[1].can_expand_up);

        // Trailing gap: new 54..61 (7 lines), old_offset = -2, only expand down.
        assert_eq!(gaps[2].hunk_id, TRAILING_GAP_HUNK_ID);
        assert_eq!(gaps[2].new_start, 54);
        assert_eq!(gaps[2].new_end, 61);
        assert_eq!(gaps[2].old_offset, -2);
        assert!(gaps[2].can_expand_down);
        assert!(!gaps[2].can_expand_up);

        // Expand middle gap 20 down, then 20 up (clamps to remaining 18 so no overlap).
        let e1 = expand_gap(&gaps[1], EnPrGapExpansion::default(), "down", 20);
        assert_eq!(e1, EnPrGapExpansion { top: 20, bottom: 0 });
        assert_eq!(gap_remaining(&gaps[1], e1), 18);

        let e2 = expand_gap(&gaps[1], e1, "up", 20);
        assert_eq!(
            e2,
            EnPrGapExpansion {
                top: 20,
                bottom: 18
            }
        );
        assert_eq!(gap_remaining(&gaps[1], e2), 0);

        let lines: Vec<String> = (1..=60).map(|n| format!("line-{n}")).collect();
        let rows = gap_expanded_rows(&gaps[1], e2, &lines);
        assert_eq!(rows.remaining, 0);
        assert_eq!(rows.top_rows.len(), 20);
        assert_eq!(rows.bottom_rows.len(), 18);
        assert_eq!(rows.top_rows[0].new_line, Some(14));
        assert_eq!(rows.top_rows[0].old_line, Some(12));
        assert_eq!(rows.top_rows[0].text, "line-14");
        assert_eq!(rows.bottom_rows.last().unwrap().new_line, Some(51));
        assert_eq!(rows.bottom_rows.last().unwrap().old_line, Some(49));
        assert_eq!(rows.bottom_rows.last().unwrap().text, "line-51");
        // No duplicate line numbers between top and bottom slices.
        assert_eq!(rows.top_rows.last().unwrap().new_line, Some(33));
        assert_eq!(rows.bottom_rows[0].new_line, Some(34));
    }
}
