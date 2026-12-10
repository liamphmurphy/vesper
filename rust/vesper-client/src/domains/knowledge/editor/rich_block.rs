//! Pure Rust port of `KnowledgeRichBlockModel.swift`:
//! fenced rich-block classification, scanning with exact UTF-16 & UTF-8 ranges,
//! safe fence-length computation, and serialization.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domains::chat_companion::chat::rich_block::{
    CcChatRichBlockKind, cc_chat_rich_block_classify,
};
use crate::domains::knowledge::editor::utf16::{
    Utf16Range, split_lines, utf16_range_to_byte_range, utf16_slice,
};
use crate::scenes::embeds::embedded_block::em_block_classify;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedRichBlock {
    pub id: String,
    pub source_range: Utf16Range,
    pub utf8_byte_start: usize,
    pub utf8_byte_end: usize,
    pub original_raw_text: String,
    pub line_ending: String,
    pub opening_indent: String,
    pub fence_char: String,
    pub fence_length: usize,
    pub info_string: String,
    pub tag: String,
    pub body: String,
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^( {0,3})(`{3,}|~{3,})(.*)$").unwrap())
}

pub fn first_word(info: Option<&str>) -> String {
    info.unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Returns `true` if `info` names a rich block fence supported in Knowledge and Docs.
pub fn is_supported_fence_info(info: Option<&str>) -> bool {
    let word = first_word(info);
    if word.is_empty() {
        return false;
    }
    if matches!(word.as_str(), "base" | "sheet-range" | "sheet-chart") {
        return true;
    }
    let owned = info.map(|s| s.to_string());
    if em_block_classify(owned.clone()).is_some() {
        return true;
    }
    if let Some(rich_kind) = cc_chat_rich_block_classify(owned)
        && rich_kind != CcChatRichBlockKind::Ask
    {
        return true;
    }
    matches!(
        word.as_str(),
        "chart"
            | "stats"
            | "diff"
            | "compare"
            | "timeline"
            | "waterfall"
            | "tree"
            | "compare-images"
            | "graph"
            | "plot"
            | "map"
            | "datatable"
            | "data-table"
            | "code-group"
            | "kv"
            | "json-tree"
            | "http"
            | "tabs"
            | "details"
    )
}

/// Ensures the serialized fence marker is strictly longer than any matching fence run in `body`.
pub fn minimum_safe_fence_length(body: &str, fence_char: char) -> usize {
    let mut longest = 0usize;
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start_matches(' ');
        let mut run = 0usize;
        for c in trimmed.chars() {
            if c == fence_char {
                run += 1;
            } else {
                break;
            }
        }
        if run > longest {
            longest = run;
        }
    }
    (longest + 1).max(3)
}

pub fn fenced_markdown(tag: &str, body: &str, line_ending: &str) -> String {
    let trimmed = body.trim();
    let len = minimum_safe_fence_length(trimmed, '`');
    let marker = "`".repeat(len);
    if trimmed.is_empty() {
        format!("{marker}{tag}{line_ending}{marker}")
    } else {
        format!("{marker}{tag}{line_ending}{trimmed}{line_ending}{marker}")
    }
}

pub fn normalize_line_endings(text: &str, target: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    if target == "\r\n" {
        lf.replace('\n', "\r\n")
    } else {
        lf
    }
}

#[allow(clippy::too_many_arguments)]
pub fn serialize_rich_block(
    is_dirty: bool,
    original_raw_text: &str,
    body: &str,
    line_ending: &str,
    opening_indent: &str,
    fence_char: &str,
    fence_length: usize,
    info_string: &str,
) -> String {
    if !is_dirty {
        return original_raw_text.to_string();
    }
    let ch = fence_char.chars().next().unwrap_or('`');
    let normalized_body = normalize_line_endings(body, line_ending);
    let safe_fence_len = fence_length
        .max(3)
        .max(minimum_safe_fence_length(&normalized_body, ch));
    let marker: String = std::iter::repeat_n(ch, safe_fence_len).collect();
    let opener = format!("{opening_indent}{marker}{info_string}");
    let closer = format!("{opening_indent}{marker}");
    if normalized_body.is_empty() {
        format!("{opener}{line_ending}{closer}")
    } else {
        format!("{opener}{line_ending}{normalized_body}{line_ending}{closer}")
    }
}

/// Scans `markdown` for closed fenced rich blocks outside YAML frontmatter and other fenced code blocks.
pub fn parse_rich_blocks(markdown: &str) -> Vec<ScannedRichBlock> {
    let lines = split_lines(markdown);
    if lines.len() < 2 {
        return Vec::new();
    }

    let mut blocks = Vec::new();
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

    while line_index < lines.len() {
        let line = &lines[line_index];
        let Some(caps) = fence_re().captures(&line.text) else {
            line_index += 1;
            continue;
        };

        let indent = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let marker = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let raw_info = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        let Some(fence_char) = marker.chars().next() else {
            line_index += 1;
            continue;
        };

        // CommonMark: backtick fence info strings cannot contain backticks.
        if fence_char == '`' && raw_info.contains('`') {
            line_index += 1;
            continue;
        }

        // Scan forward for matching closing fence.
        let mut close_index = None;
        let mut scan = line_index + 1;
        while scan < lines.len() {
            let candidate = &lines[scan].text;
            if let Some(close_caps) = fence_re().captures(candidate) {
                let close_marker = close_caps.get(2).map(|m| m.as_str()).unwrap_or("");
                let close_info = close_caps.get(3).map(|m| m.as_str()).unwrap_or("").trim();
                if close_marker.starts_with(fence_char)
                    && close_marker.len() >= marker.len()
                    && close_info.is_empty()
                {
                    close_index = Some(scan);
                    break;
                }
            }
            scan += 1;
        }

        let Some(end_line_index) = close_index else {
            break;
        };

        let info_trimmed = raw_info.trim();
        let tag = first_word(Some(info_trimmed));
        if is_supported_fence_info(Some(info_trimmed)) {
            let body_lines: Vec<&str> = lines[line_index + 1..end_line_index]
                .iter()
                .map(|l| l.text.as_str())
                .collect();
            let body_text = body_lines.join("\n");

            let start_u16 = lines[line_index].utf16_offset;
            let end_u16 =
                lines[end_line_index].utf16_offset + lines[end_line_index].content_utf16_len;
            let source_range = Utf16Range::new(start_u16, end_u16 - start_u16);
            let raw_text = utf16_slice(markdown, source_range).to_string();
            let (utf8_start, utf8_end) = utf16_range_to_byte_range(markdown, source_range);
            let line_ending = if raw_text.contains("\r\n") {
                "\r\n".to_string()
            } else {
                "\n".to_string()
            };

            blocks.push(ScannedRichBlock {
                id: format!("rich-{}-{start_u16}", blocks.len()),
                source_range,
                utf8_byte_start: utf8_start,
                utf8_byte_end: utf8_end,
                original_raw_text: raw_text,
                line_ending,
                opening_indent: indent.to_string(),
                fence_char: fence_char.to_string(),
                fence_length: marker.len(),
                info_string: info_trimmed.to_string(),
                tag,
                body: body_text,
            });
        }

        line_index = end_line_index + 1;
    }

    blocks
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeScannedRichBlock {
    pub id: String,
    pub source_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub utf8_byte_start: i64,
    pub utf8_byte_end: i64,
    pub original_raw_text: String,
    pub line_ending: String,
    pub opening_indent: String,
    pub fence_char: String,
    pub fence_length: i64,
    pub info_string: String,
    pub tag: String,
    pub body: String,
}

impl From<ScannedRichBlock> for KeScannedRichBlock {
    fn from(b: ScannedRichBlock) -> Self {
        Self {
            id: b.id,
            source_range: b.source_range.into(),
            utf8_byte_start: b.utf8_byte_start as i64,
            utf8_byte_end: b.utf8_byte_end as i64,
            original_raw_text: b.original_raw_text,
            line_ending: b.line_ending,
            opening_indent: b.opening_indent,
            fence_char: b.fence_char,
            fence_length: b.fence_length as i64,
            info_string: b.info_string,
            tag: b.tag,
            body: b.body,
        }
    }
}

#[uniffi::export]
pub fn ke_rich_block_is_supported_fence_info(info: Option<String>) -> bool {
    is_supported_fence_info(info.as_deref())
}

#[uniffi::export]
pub fn ke_rich_block_minimum_safe_fence_length(body: String, fence_char: String) -> i64 {
    let ch = fence_char.chars().next().unwrap_or('`');
    minimum_safe_fence_length(&body, ch) as i64
}

#[uniffi::export]
pub fn ke_rich_block_fenced_markdown(tag: String, body: String, line_ending: String) -> String {
    fenced_markdown(&tag, &body, &line_ending)
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn ke_rich_block_serialize(
    is_dirty: bool,
    original_raw_text: String,
    body: String,
    line_ending: String,
    opening_indent: String,
    fence_char: String,
    fence_length: i64,
    info_string: String,
) -> String {
    serialize_rich_block(
        is_dirty,
        &original_raw_text,
        &body,
        &line_ending,
        &opening_indent,
        &fence_char,
        fence_length.max(0) as usize,
        &info_string,
    )
}

#[uniffi::export]
pub fn ke_rich_block_normalize_line_endings(text: String, target: String) -> String {
    normalize_line_endings(&text, &target)
}

#[uniffi::export]
pub fn ke_rich_block_parse_rich_blocks(markdown: String) -> Vec<KeScannedRichBlock> {
    parse_rich_blocks(&markdown)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_supported_and_excludes_chat_only_fences() {
        assert!(is_supported_fence_info(Some("statblock")));
        assert!(is_supported_fence_info(Some("briefing")));
        assert!(is_supported_fence_info(Some("hero")));
        assert!(is_supported_fence_info(Some("mermaid")));
        assert!(is_supported_fence_info(Some("base")));
        assert!(is_supported_fence_info(Some("sheet-range")));
        assert!(is_supported_fence_info(Some("sheet-chart")));
        assert!(is_supported_fence_info(Some("chart")));
        assert!(is_supported_fence_info(Some("diff go")));
        assert!(!is_supported_fence_info(Some("ask")));
        assert!(!is_supported_fence_info(Some("choices")));
        assert!(!is_supported_fence_info(Some("swift")));
        assert!(!is_supported_fence_info(None));
    }

    #[test]
    fn parses_blocks_and_preserves_crlf_and_tildes() {
        let crlf = "Before\r\n~~~kv\r\nKey: Value\r\n~~~\r\nAfter\r\n";
        let blocks = parse_rich_blocks(crlf);
        assert_eq!(blocks.len(), 1);
        let b = &blocks[0];
        assert_eq!(b.tag, "kv");
        assert_eq!(b.fence_char, "~");
        assert_eq!(b.line_ending, "\r\n");

        let serialized = serialize_rich_block(
            true,
            &b.original_raw_text,
            "Key: Updated\n~~~",
            &b.line_ending,
            &b.opening_indent,
            &b.fence_char,
            b.fence_length,
            &b.info_string,
        );
        assert_eq!(serialized, "~~~~kv\r\nKey: Updated\r\n~~~\r\n~~~~");
    }
}
