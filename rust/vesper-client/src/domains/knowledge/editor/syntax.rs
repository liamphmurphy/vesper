//! Pure Rust port of `KnowledgeMarkdownSyntax.swift`:
//! token scanning, wiki target parsing, embed dimensions, live-preview hidden/revealed ranges,
//! hit testing, inline embed resolution/grouping/removal, image aspect fitting, and code-region checks.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::utf16::{
    LineSlice, Utf16Range, byte_to_utf16, split_lines, utf16_len, utf16_replace, utf16_slice,
};

// MARK: - Models

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EmbedDimensions {
    pub width: f64,
    pub height: Option<f64>,
}

impl EmbedDimensions {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(x_idx) = trimmed.find('x') {
            let w_str = &trimmed[..x_idx];
            let h_str = &trimmed[x_idx + 1..];
            if w_str.is_empty()
                || !w_str.chars().all(|c| c.is_ascii_digit())
                || h_str.is_empty()
                || !h_str.chars().all(|c| c.is_ascii_digit())
            {
                return None;
            }
            let w: i64 = w_str.parse().ok()?;
            let h: i64 = h_str.parse().ok()?;
            if w <= 0 || h <= 0 {
                return None;
            }
            return Some(Self {
                width: w.clamp(60, 2400) as f64,
                height: Some(h.clamp(40, 2400) as f64),
            });
        }
        if !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let w: i64 = trimmed.parse().ok()?;
        if w <= 0 {
            return None;
        }
        Some(Self {
            width: w.clamp(60, 2400) as f64,
            height: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WikiTarget {
    pub raw: String,
    #[serde(rename = "ref")]
    pub ref_str: String,
    pub target: String,
    pub heading: Option<String>,
    pub block_id: Option<String>,
    pub anchor: Option<String>,
    pub alias: Option<String>,
    pub is_embed: bool,
}

impl WikiTarget {
    pub fn embed_dimensions(&self) -> Option<EmbedDimensions> {
        if !self.is_embed {
            return None;
        }
        let alias = self.alias.as_deref()?;
        if alias.is_empty() {
            return None;
        }
        let trailing = alias.split('|').next_back().unwrap_or(alias);
        EmbedDimensions::parse(trailing)
    }

    pub fn display_label(&self, resolved_title: Option<&str>) -> String {
        if let Some(alias) = self.alias.as_deref()
            && !alias.is_empty()
        {
            if self.is_embed {
                let parts: Vec<&str> = alias.split('|').collect();
                if parts.len() == 1 && EmbedDimensions::parse(parts[0]).is_some() {
                    // Pure dimension alias like `|400`: fall through to target/title.
                } else if parts.len() > 1
                    && parts
                        .last()
                        .and_then(|last| EmbedDimensions::parse(last))
                        .is_some()
                {
                    let caption = parts[..parts.len() - 1].join("|");
                    let caption = caption.trim();
                    if !caption.is_empty() {
                        return caption.to_string();
                    }
                } else {
                    return alias.to_string();
                }
            } else {
                return alias.to_string();
            }
        }
        let effective_target = resolved_title.unwrap_or(&self.target);
        if effective_target.is_empty() {
            return self.anchor.clone().unwrap_or_default();
        }
        let leaf = effective_target
            .split('/')
            .next_back()
            .unwrap_or(effective_target);
        if let Some(anchor) = self.anchor.as_deref()
            && !anchor.is_empty()
        {
            return format!("{leaf} › {anchor}");
        }
        leaf.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SyntaxKind {
    WikiLink {
        target: WikiTarget,
    },
    Embed {
        target: WikiTarget,
    },
    Tag {
        name: String,
    },
    BlockId {
        id: String,
    },
    Heading {
        level: usize,
    },
    Bold,
    Italic,
    BoldItalic,
    InlineCode,
    Strikethrough,
    FencedCodeBlock {
        language: Option<String>,
    },
    Blockquote {
        depth: usize,
    },
    ListItem {
        ordered: bool,
        checked: Option<bool>,
    },
    Frontmatter,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SyntaxToken {
    pub kind: SyntaxKind,
    pub range: Utf16Range,
    pub content_range: Utf16Range,
    pub syntax_ranges: Vec<Utf16Range>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePreviewState {
    pub tokens: Vec<SyntaxToken>,
    pub revealed_token_indices: Vec<usize>,
    pub hidden_ranges: Vec<Utf16Range>,
    pub revealed_ranges: Vec<Utf16Range>,
}

/// Lightweight embed descriptor passed from Swift for inline embed resolution/grouping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedDescriptor {
    #[serde(rename = "ref")]
    pub ref_str: String,
    pub available: bool,
    pub has_inline_preview: bool,
    pub is_image_embed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineEmbedPlacementResult {
    pub id: String,
    pub occurrence_index: usize,
    pub token_range: Utf16Range,
    pub line_content_range: Utf16Range,
    pub line_range: Utf16Range,
    pub is_standalone_line: bool,
    pub target: WikiTarget,
    /// Index into the input `embeds` array.
    pub embed_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineEmbedParagraphResult {
    pub id: String,
    pub group_index: usize,
    pub line_content_range: Utf16Range,
    pub line_range: Utf16Range,
    pub is_standalone_line: bool,
    pub placements: Vec<InlineEmbedPlacementResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedRemovalEdit {
    pub replacement_range: Utf16Range,
    pub replacement: String,
    pub caret_utf16: usize,
    pub resulting_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinimalEditDelta {
    pub old_range: Utf16Range,
    pub new_range: Utf16Range,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size2D {
    pub width: f64,
    pub height: f64,
}

// MARK: - Compiled Regexes

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").unwrap())
}

fn heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}(#{1,6})([ \t]+)(.*)$").unwrap())
}

fn blockquote_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}((?:>[ \t]?)+)").unwrap())
}

fn unordered_list_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[ \t]*([-*+])[ \t]+(?:\[([ xX])\][ \t]+)?").unwrap())
}

fn ordered_list_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[ \t]*(\d+[.)])[ \t]+(?:\[([ xX])\][ \t]+)?").unwrap())
}

fn wiki_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(!?)\[\[([^\[\]\n]+?)\]\]").unwrap())
}

fn block_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([ \t]+\^([A-Za-z0-9-]+))[ \t]*$").unwrap())
}

fn code_span_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| FancyRegex::new(r"(`+)([^`\n]+?)\1").unwrap())
}

fn tag_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| {
        FancyRegex::new(r"(?<![\w/#])(#([\p{L}\p{N}_/-]*\p{L}[\p{L}\p{N}_/-]*))").unwrap()
    })
}

fn bold_italic_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| FancyRegex::new(r"(\*\*\*|___)(?=\S)(.+?)(?<=\S)\1").unwrap())
}

fn bold_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| FancyRegex::new(r"(\*\*|__)(?=\S)(.+?)(?<=\S)\1").unwrap())
}

fn strikethrough_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| FancyRegex::new(r"(~~)(?=\S)(.+?)(?<=\S)\1").unwrap())
}

fn italic_star_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| {
        FancyRegex::new(r"(?<!\*)(\*)(?!\*)(?=\S)([^\*\n]+?)(?<=\S)(?<!\*)\*(?!\*)").unwrap()
    })
}

fn italic_under_re() -> &'static FancyRegex {
    static RE: OnceLock<FancyRegex> = OnceLock::new();
    RE.get_or_init(|| {
        FancyRegex::new(r"(?<![\w_])(_)(?!_)(?=\S)([^_\n]+?)(?<=\S)(?<!_)_(?![\w_])").unwrap()
    })
}

// MARK: - Wiki Target Parsing

pub fn parse_wiki_target(raw: &str) -> Option<WikiTarget> {
    let (is_embed, body) = if raw.starts_with("![[") && raw.ends_with("]]") && raw.len() >= 5 {
        (true, &raw[3..raw.len() - 2])
    } else if raw.starts_with("[[") && raw.ends_with("]]") && raw.len() >= 4 {
        (false, &raw[2..raw.len() - 2])
    } else {
        return None;
    };

    let normalized = body.replace("\\|", "|");
    let mut left = normalized.as_str();
    let mut alias: Option<String> = None;
    if let Some(bar) = left.find('|') {
        let right = left[bar + 1..].trim();
        if !right.is_empty() {
            alias = Some(right.to_string());
        }
        left = &left[..bar];
    }

    let mut target = left;
    let mut heading: Option<String> = None;
    let mut block_id: Option<String> = None;
    let mut anchor: Option<String> = None;

    if let Some(hc) = left.find("#^") {
        let blk = left[hc + 2..].trim();
        target = &left[..hc];
        if !blk.is_empty() {
            block_id = Some(blk.to_string());
            anchor = Some(format!("^{blk}"));
        }
    } else if let Some(hash) = left.find('#') {
        let sec = left[hash + 1..].trim();
        target = &left[..hash];
        if !sec.is_empty() {
            heading = Some(sec.to_string());
            anchor = Some(sec.to_string());
        }
    } else if let Some(caret) = left.find('^') {
        let blk = left[caret + 1..].trim();
        target = &left[..caret];
        if !blk.is_empty() {
            block_id = Some(blk.to_string());
            anchor = Some(format!("^{blk}"));
        }
    }

    let target = target.trim().to_string();
    if target.is_empty() && anchor.is_none() {
        return None;
    }

    Some(WikiTarget {
        raw: raw.to_string(),
        ref_str: normalized,
        target,
        heading,
        block_id,
        anchor,
        alias,
        is_embed,
    })
}

// MARK: - Document Scanning

fn line_may_be_fence(line: &str) -> bool {
    let bytes = line.as_bytes();
    let len = bytes.len();
    if len < 3 {
        return false;
    }
    let mut i = 0;
    while i < len && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    if i + 2 >= len {
        return false;
    }
    let ch = bytes[i];
    (ch == b'`' || ch == b'~') && bytes[i + 1] == ch && bytes[i + 2] == ch
}

fn line_may_be_heading(line: &str) -> bool {
    let bytes = line.as_bytes();
    let len = bytes.len();
    if len < 2 {
        return false;
    }
    let mut i = 0;
    while i < len && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    i < len && bytes[i] == b'#'
}

fn byte_range_to_u16(line: &str, start: usize, end: usize) -> Utf16Range {
    let u16_start = byte_to_utf16(line, start);
    let u16_len = utf16_len(&line[start..end]);
    Utf16Range::new(u16_start, u16_len)
}

pub fn scan(markdown: &str) -> Vec<SyntaxToken> {
    let lines = split_lines(markdown);
    let mut tokens = Vec::new();
    let mut line_index = 0usize;

    // 1. Optional YAML frontmatter starting on line 0 (`---` ... `---` or `...`).
    if let Some(first) = lines.first()
        && first.text == "---"
    {
        let mut closing_idx = None;
        for (idx, line) in lines.iter().enumerate().skip(1) {
            if line.text == "---" || line.text == "..." {
                closing_idx = Some(idx);
                break;
            }
        }
        if let Some(close) = closing_idx {
            let start_offset = first.utf16_offset;
            let end_offset = lines[close].utf16_offset + lines[close].content_utf16_len;
            let full_range = Utf16Range::new(start_offset, end_offset - start_offset);
            let open_delim = Utf16Range::new(first.utf16_offset, first.content_utf16_len);
            let close_delim =
                Utf16Range::new(lines[close].utf16_offset, lines[close].content_utf16_len);
            let content_start = first.utf16_offset + first.total_utf16_len;
            let content_len = lines[close].utf16_offset.saturating_sub(content_start);
            tokens.push(SyntaxToken {
                kind: SyntaxKind::Frontmatter,
                range: full_range,
                content_range: Utf16Range::new(content_start, content_len),
                syntax_ranges: vec![open_delim, close_delim],
            });
            line_index = close + 1;
        }
    }

    // 2. Scan remaining lines, tracking fenced code blocks.
    let mut open_fence_char: Option<u8> = None;
    let mut open_fence_len = 0usize;
    let mut fence_start_offset = 0usize;
    let mut fence_open_delim = Utf16Range::default();
    let mut fence_content_start = 0usize;
    let mut fence_language: Option<String> = None;

    while line_index < lines.len() {
        let line = &lines[line_index];
        if line_may_be_fence(&line.text)
            && let Some(caps) = fence_re().captures(&line.text)
        {
            let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let info = caps.get(2).map(|m| m.as_str()).unwrap_or("").trim();
            let marker_char = marker.as_bytes().first().copied();
            if let Some(cur) = open_fence_char {
                if marker_char == Some(cur) && marker.len() >= open_fence_len && info.is_empty() {
                    let end_offset = line.utf16_offset + line.content_utf16_len;
                    let close_delim = Utf16Range::new(line.utf16_offset, line.content_utf16_len);
                    let content_len = line.utf16_offset.saturating_sub(fence_content_start);
                    tokens.push(SyntaxToken {
                        kind: SyntaxKind::FencedCodeBlock {
                            language: fence_language.take(),
                        },
                        range: Utf16Range::new(fence_start_offset, end_offset - fence_start_offset),
                        content_range: Utf16Range::new(fence_content_start, content_len),
                        syntax_ranges: vec![fence_open_delim, close_delim],
                    });
                    open_fence_char = None;
                    open_fence_len = 0;
                    line_index += 1;
                    continue;
                }
            } else {
                open_fence_char = marker_char;
                open_fence_len = marker.len();
                fence_start_offset = line.utf16_offset;
                fence_open_delim = Utf16Range::new(line.utf16_offset, line.content_utf16_len);
                fence_content_start = line.utf16_offset + line.total_utf16_len;
                let lang_word = info.split_whitespace().next().unwrap_or("");
                fence_language = if lang_word.is_empty() {
                    None
                } else {
                    Some(lang_word.to_string())
                };
                line_index += 1;
                continue;
            }
        }

        if open_fence_char.is_some() {
            line_index += 1;
            continue;
        }

        scan_normal_line(line, &mut tokens);
        line_index += 1;
    }

    // Close unclosed fence at EOF.
    if open_fence_char.is_some()
        && let Some(last) = lines.last()
    {
        let end_offset = last.utf16_offset + last.content_utf16_len;
        let content_len = end_offset.saturating_sub(fence_content_start);
        tokens.push(SyntaxToken {
            kind: SyntaxKind::FencedCodeBlock {
                language: fence_language,
            },
            range: Utf16Range::new(fence_start_offset, end_offset - fence_start_offset),
            content_range: Utf16Range::new(fence_content_start, content_len),
            syntax_ranges: vec![fence_open_delim],
        });
    }

    tokens.sort_by(|a, b| {
        a.range
            .location
            .cmp(&b.range.location)
            .then_with(|| b.range.length.cmp(&a.range.length))
    });
    tokens
}

pub fn scan_headings(markdown: &str) -> Vec<SyntaxToken> {
    if !markdown.contains('#') {
        return Vec::new();
    }
    let lines = split_lines(markdown);
    let mut tokens = Vec::new();
    let mut line_index = 0usize;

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
        if line_may_be_fence(&line.text)
            && let Some(caps) = fence_re().captures(&line.text)
        {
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

        if open_fence_char.is_none()
            && line_may_be_heading(&line.text)
            && let Some(caps) = heading_re().captures(&line.text)
        {
            let full_m = caps.get(0).unwrap();
            let hashes = caps.get(1).unwrap();
            let space = caps.get(2).unwrap();
            let content = caps.get(3).unwrap();
            let base = line.utf16_offset;
            let full_loc = byte_to_utf16(&line.text, full_m.start());
            let hashes_len = hashes.as_str().len();
            let space_len = space.as_str().len();
            let content_r = byte_range_to_u16(&line.text, content.start(), content.end());
            let prefix_range = Utf16Range::new(base + full_loc, hashes_len + space_len);
            tokens.push(SyntaxToken {
                kind: SyntaxKind::Heading { level: hashes_len },
                range: Utf16Range::new(base, line.content_utf16_len),
                content_range: Utf16Range::new(base + content_r.location, content_r.length),
                syntax_ranges: vec![prefix_range],
            });
        }
        line_index += 1;
    }

    tokens
}

fn scan_normal_line(line: &LineSlice, tokens: &mut Vec<SyntaxToken>) {
    if line.content_utf16_len == 0 {
        return;
    }
    let text = line.text.as_str();
    let base = line.utf16_offset;

    let mut leading_spaces = 0usize;
    let mut leading_spaces_only = true;
    let mut first_non_ws: u8 = 0;
    let mut backtick_count = 0usize;
    let mut open_bracket_count = 0usize;
    let mut close_bracket_count = 0usize;
    let mut hash_count = 0usize;
    let mut caret_count = 0usize;
    let mut star_count = 0usize;
    let mut under_count = 0usize;
    let mut tilde_count = 0usize;

    for &b in text.as_bytes() {
        if first_non_ws == 0 {
            if b == b' ' {
                leading_spaces += 1;
                continue;
            } else if b == b'\t' {
                leading_spaces_only = false;
                continue;
            } else {
                first_non_ws = b;
            }
        }
        match b {
            b'`' => backtick_count += 1,
            b'[' => open_bracket_count += 1,
            b']' => close_bracket_count += 1,
            b'#' => hash_count += 1,
            b'^' => caret_count += 1,
            b'*' => star_count += 1,
            b'_' => under_count += 1,
            b'~' => tilde_count += 1,
            _ => {}
        }
    }

    // Block-level prefixes: heading, blockquote, list item.
    let can_block_prefix = leading_spaces_only && leading_spaces <= 3;
    if can_block_prefix
        && first_non_ws == b'#'
        && let Some(caps) = heading_re().captures(text)
    {
        let full_m = caps.get(0).unwrap();
        let hashes = caps.get(1).unwrap();
        let space = caps.get(2).unwrap();
        let content = caps.get(3).unwrap();
        let full_loc = byte_to_utf16(text, full_m.start());
        let hashes_len = hashes.as_str().len();
        let space_len = space.as_str().len();
        let content_r = byte_range_to_u16(text, content.start(), content.end());
        tokens.push(SyntaxToken {
            kind: SyntaxKind::Heading { level: hashes_len },
            range: Utf16Range::new(base, line.content_utf16_len),
            content_range: Utf16Range::new(base + content_r.location, content_r.length),
            syntax_ranges: vec![Utf16Range::new(base + full_loc, hashes_len + space_len)],
        });
    } else if can_block_prefix
        && first_non_ws == b'>'
        && let Some(caps) = blockquote_re().captures(text)
    {
        let full_m = caps.get(0).unwrap();
        let prefix = caps.get(1).unwrap();
        let depth = prefix.as_str().bytes().filter(|&b| b == b'>').count();
        let full_r = byte_range_to_u16(text, full_m.start(), full_m.end());
        let prefix_r = byte_range_to_u16(text, prefix.start(), prefix.end());
        let content_start = full_r.end();
        tokens.push(SyntaxToken {
            kind: SyntaxKind::Blockquote {
                depth: depth.max(1),
            },
            range: Utf16Range::new(base, line.content_utf16_len),
            content_range: Utf16Range::new(
                base + content_start,
                line.content_utf16_len.saturating_sub(content_start),
            ),
            syntax_ranges: vec![Utf16Range::new(base + prefix_r.location, prefix_r.length)],
        });
    } else if (first_non_ws == b'-' || first_non_ws == b'*' || first_non_ws == b'+')
        && let Some(caps) = unordered_list_re().captures(text)
    {
        let full_m = caps.get(0).unwrap();
        let checked = caps.get(2).map(|m| m.as_str() == "x" || m.as_str() == "X");
        let full_r = byte_range_to_u16(text, full_m.start(), full_m.end());
        let content_start = full_r.end();
        tokens.push(SyntaxToken {
            kind: SyntaxKind::ListItem {
                ordered: false,
                checked,
            },
            range: Utf16Range::new(base, line.content_utf16_len),
            content_range: Utf16Range::new(
                base + content_start,
                line.content_utf16_len.saturating_sub(content_start),
            ),
            syntax_ranges: vec![Utf16Range::new(base + full_r.location, full_r.length)],
        });
    } else if first_non_ws.is_ascii_digit()
        && let Some(caps) = ordered_list_re().captures(text)
    {
        let full_m = caps.get(0).unwrap();
        let checked = caps.get(2).map(|m| m.as_str() == "x" || m.as_str() == "X");
        let full_r = byte_range_to_u16(text, full_m.start(), full_m.end());
        let content_start = full_r.end();
        tokens.push(SyntaxToken {
            kind: SyntaxKind::ListItem {
                ordered: true,
                checked,
            },
            range: Utf16Range::new(base, line.content_utf16_len),
            content_range: Utf16Range::new(
                base + content_start,
                line.content_utf16_len.saturating_sub(content_start),
            ),
            syntax_ranges: vec![Utf16Range::new(base + full_r.location, full_r.length)],
        });
    }

    let has_inline_markers = backtick_count >= 2
        || (open_bracket_count >= 2 && close_bracket_count >= 2)
        || hash_count >= 1
        || caret_count >= 1
        || star_count >= 2
        || under_count >= 2
        || tilde_count >= 4;
    if !has_inline_markers {
        return;
    }

    let mut excluded: Vec<Utf16Range> = Vec::new();

    // Inline code spans first.
    if backtick_count >= 2 {
        for caps in code_span_re().captures_iter(text).flatten() {
            let full_m = caps.get(0).unwrap();
            let ticks = caps.get(1).unwrap();
            let content_m = caps.get(2).unwrap();
            let local_full = byte_range_to_u16(text, full_m.start(), full_m.end());
            let tick_len = ticks.as_str().len();
            let full = Utf16Range::new(base + local_full.location, local_full.length);
            let open_delim = Utf16Range::new(full.location, tick_len);
            let close_delim = Utf16Range::new(full.end() - tick_len, tick_len);
            let local_content = byte_range_to_u16(text, content_m.start(), content_m.end());
            let content = Utf16Range::new(base + local_content.location, local_content.length);
            tokens.push(SyntaxToken {
                kind: SyntaxKind::InlineCode,
                range: full,
                content_range: content,
                syntax_ranges: vec![open_delim, close_delim],
            });
            excluded.push(local_full);
        }
    }

    // Wikilinks and embeds: `[[...]]` and `![[...]]`.
    if open_bracket_count >= 2 && close_bracket_count >= 2 {
        for caps in wiki_link_re().captures_iter(text) {
            let full_m = caps.get(0).unwrap();
            let local_full = byte_range_to_u16(text, full_m.start(), full_m.end());
            if overlaps_any(local_full, &excluded) {
                continue;
            }
            let raw = full_m.as_str();
            let Some(target) = parse_wiki_target(raw) else {
                continue;
            };
            let full = Utf16Range::new(base + local_full.location, local_full.length);
            let (content_range, syntax_ranges) = wiki_link_display_ranges(raw, full, &target);
            let kind = if target.is_embed {
                SyntaxKind::Embed { target }
            } else {
                SyntaxKind::WikiLink { target }
            };
            tokens.push(SyntaxToken {
                kind,
                range: full,
                content_range,
                syntax_ranges,
            });
            excluded.push(local_full);
        }
    }

    // `#tags` outside code and wikilinks.
    if hash_count >= 1 {
        for caps in tag_re().captures_iter(text).flatten() {
            let tag_m = caps.get(1).unwrap();
            let local_tag = byte_range_to_u16(text, tag_m.start(), tag_m.end());
            if overlaps_any(local_tag, &excluded) {
                continue;
            }
            let name_m = caps.get(2).unwrap();
            let local_name = byte_range_to_u16(text, name_m.start(), name_m.end());
            let full = Utf16Range::new(base + local_tag.location, local_tag.length);
            let hash_delim = Utf16Range::new(full.location, 1);
            let content = Utf16Range::new(base + local_name.location, local_name.length);
            tokens.push(SyntaxToken {
                kind: SyntaxKind::Tag {
                    name: name_m.as_str().to_string(),
                },
                range: full,
                content_range: content,
                syntax_ranges: vec![hash_delim],
            });
            excluded.push(local_tag);
        }
    }

    // `^block-id` at end of line outside code and wikilinks.
    if caret_count >= 1
        && let Some(caps) = block_id_re().captures(text)
    {
        let blk_m = caps.get(1).unwrap();
        let local_blk = byte_range_to_u16(text, blk_m.start(), blk_m.end());
        if !overlaps_any(local_blk, &excluded) {
            let id_m = caps.get(2).unwrap();
            let local_id = byte_range_to_u16(text, id_m.start(), id_m.end());
            let full = Utf16Range::new(base + local_blk.location, local_blk.length);
            let content = Utf16Range::new(base + local_id.location, local_id.length);
            tokens.push(SyntaxToken {
                kind: SyntaxKind::BlockId {
                    id: id_m.as_str().to_string(),
                },
                range: full,
                content_range: content,
                syntax_ranges: vec![full],
            });
            excluded.push(local_blk);
        }
    }

    // Inline emphasis.
    if star_count >= 6 || under_count >= 6 {
        scan_emphasis(
            bold_italic_re(),
            SyntaxKind::BoldItalic,
            3,
            text,
            base,
            &mut excluded,
            tokens,
        );
    }
    if star_count >= 4 || under_count >= 4 {
        scan_emphasis(
            bold_re(),
            SyntaxKind::Bold,
            2,
            text,
            base,
            &mut excluded,
            tokens,
        );
    }
    if tilde_count >= 4 {
        scan_emphasis(
            strikethrough_re(),
            SyntaxKind::Strikethrough,
            2,
            text,
            base,
            &mut excluded,
            tokens,
        );
    }
    if star_count >= 2 {
        scan_emphasis(
            italic_star_re(),
            SyntaxKind::Italic,
            1,
            text,
            base,
            &mut excluded,
            tokens,
        );
    }
    if under_count >= 2 {
        scan_emphasis(
            italic_under_re(),
            SyntaxKind::Italic,
            1,
            text,
            base,
            &mut excluded,
            tokens,
        );
    }
}

fn scan_emphasis(
    re: &FancyRegex,
    kind: SyntaxKind,
    delim_len: usize,
    text: &str,
    base: usize,
    excluded: &mut Vec<Utf16Range>,
    tokens: &mut Vec<SyntaxToken>,
) {
    for caps in re.captures_iter(text).flatten() {
        let full_m = caps.get(0).unwrap();
        let local_full = byte_range_to_u16(text, full_m.start(), full_m.end());
        if overlaps_any(local_full, excluded) {
            continue;
        }
        let content_m = caps.get(2).unwrap();
        let local_content = byte_range_to_u16(text, content_m.start(), content_m.end());
        let full = Utf16Range::new(base + local_full.location, local_full.length);
        let open_delim = Utf16Range::new(full.location, delim_len);
        let close_delim = Utf16Range::new(full.end() - delim_len, delim_len);
        let content = Utf16Range::new(base + local_content.location, local_content.length);
        tokens.push(SyntaxToken {
            kind: kind.clone(),
            range: full,
            content_range: content,
            syntax_ranges: vec![open_delim, close_delim],
        });
        excluded.push(local_full);
    }
}

fn wiki_link_display_ranges(
    raw: &str,
    full: Utf16Range,
    target: &WikiTarget,
) -> (Utf16Range, Vec<Utf16Range>) {
    let units: Vec<u16> = raw.encode_utf16().collect();
    let open_len = if target.is_embed { 3 } else { 2 };
    let close_len = 2;
    let inner_start = open_len;
    let inner_end = full.length.saturating_sub(close_len).max(inner_start);

    let find_u16 = |ch: u16, start: usize, end: usize| -> Option<usize> {
        (start..end).find(|&i| units[i] == ch)
    };
    let rfind_u16 = |ch: u16, start: usize, end: usize| -> Option<usize> {
        (start..end).rev().find(|&i| units[i] == ch)
    };

    let first_bar = find_u16(b'|' as u16, inner_start, inner_end);
    let pipe_token_start = first_bar.map(|bar| {
        if bar > inner_start && units[bar - 1] == b'\\' as u16 {
            bar - 1
        } else {
            bar
        }
    });

    let make_ranges = |raw_start: usize, raw_end: usize| -> (Utf16Range, Vec<Utf16Range>) {
        let mut start = raw_start.max(inner_start).min(inner_end);
        let mut end = raw_end.max(start).min(inner_end);
        while start < end && (units[start] == 0x20 || units[start] == 0x09) {
            start += 1;
        }
        while end > start && (units[end - 1] == 0x20 || units[end - 1] == 0x09) {
            end -= 1;
        }
        let open_range = Utf16Range::new(full.location, start);
        let content_range = Utf16Range::new(full.location + start, end - start);
        let close_range = Utf16Range::new(full.location + end, full.length - end);
        (content_range, vec![open_range, close_range])
    };

    // 1. Explicit display alias (ignoring pure Obsidian embed dimension suffixes like `|400`).
    if let (Some(alias), Some(first_bar_pos)) = (target.alias.as_deref(), first_bar)
        && !alias.is_empty()
    {
        let alias_start = first_bar_pos + 1;
        if target.is_embed {
            let last_bar_pos = rfind_u16(b'|' as u16, inner_start, inner_end).unwrap();
            if last_bar_pos == first_bar_pos {
                if EmbedDimensions::parse(alias).is_none() {
                    return make_ranges(alias_start, inner_end);
                }
            } else {
                let trailing_start = last_bar_pos + 1;
                let trailing = utf16_slice(
                    raw,
                    Utf16Range::new(trailing_start, inner_end - trailing_start),
                );
                if EmbedDimensions::parse(trailing).is_some() {
                    let caption_end =
                        if last_bar_pos > alias_start && units[last_bar_pos - 1] == b'\\' as u16 {
                            last_bar_pos - 1
                        } else {
                            last_bar_pos
                        };
                    let caption = utf16_slice(
                        raw,
                        Utf16Range::new(alias_start, caption_end.saturating_sub(alias_start)),
                    )
                    .trim();
                    if !caption.is_empty() {
                        return make_ranges(alias_start, caption_end);
                    }
                } else {
                    return make_ranges(alias_start, inner_end);
                }
            }
        } else {
            return make_ranges(alias_start, inner_end);
        }
    }

    // 2. No display alias: hide folder segments before the last `/` in the target portion.
    let target_and_anchor_end = pipe_token_start.unwrap_or(inner_end);
    let mut target_end = target_and_anchor_end;
    if let Some(h) = find_u16(b'#' as u16, inner_start, target_and_anchor_end) {
        target_end = target_end.min(h);
    }
    if let Some(c) = find_u16(b'^' as u16, inner_start, target_and_anchor_end) {
        target_end = target_end.min(c);
    }

    if let Some(last_slash) = rfind_u16(b'/' as u16, inner_start, target_end) {
        let leaf_start = last_slash + 1;
        let leaf = utf16_slice(
            raw,
            Utf16Range::new(leaf_start, target_end.saturating_sub(leaf_start)),
        )
        .trim();
        if !leaf.is_empty() {
            return make_ranges(leaf_start, target_and_anchor_end);
        }
    }

    make_ranges(inner_start, target_and_anchor_end)
}

fn overlaps_any(range: Utf16Range, ranges: &[Utf16Range]) -> bool {
    ranges.iter().any(|r| r.overlaps(range))
}

// MARK: - Live-Preview Reveal / Hide

pub const fn intersects(token_range: Utf16Range, selection: Utf16Range) -> bool {
    selection.location <= token_range.end() && selection.end() >= token_range.location
}

pub fn live_preview(
    markdown: &str,
    selection: Option<Utf16Range>,
    is_focused: bool,
    active_find_match: Option<Utf16Range>,
) -> LivePreviewState {
    live_preview_from_tokens(scan(markdown), selection, is_focused, active_find_match)
}

pub fn live_preview_from_tokens(
    tokens: Vec<SyntaxToken>,
    selection: Option<Utf16Range>,
    is_focused: bool,
    active_find_match: Option<Utf16Range>,
) -> LivePreviewState {
    let mut revealed_indices = Vec::new();
    let mut hidden = Vec::new();
    let mut revealed = Vec::new();

    for (index, token) in tokens.iter().enumerate() {
        let should_reveal = (is_focused
            && selection.is_some_and(|sel| intersects(token.range, sel)))
            || active_find_match.is_some_and(|m| intersects(token.range, m));

        if should_reveal {
            revealed_indices.push(index);
            revealed.extend_from_slice(&token.syntax_ranges);
        } else {
            hidden.extend_from_slice(&token.syntax_ranges);
        }
    }

    LivePreviewState {
        tokens,
        revealed_token_indices: revealed_indices,
        hidden_ranges: hidden,
        revealed_ranges: revealed,
    }
}

// MARK: - Hit Testing

pub fn hit_test_link(
    utf16_offset: usize,
    markdown: &str,
    tokens: Option<&[SyntaxToken]>,
) -> Option<WikiTarget> {
    let owned;
    let list = match tokens {
        Some(t) => t,
        None => {
            owned = scan(markdown);
            &owned
        }
    };
    for token in list {
        let start = token.range.location;
        let end = token.range.end();
        if utf16_offset < start || utf16_offset >= end {
            continue;
        }
        match &token.kind {
            SyntaxKind::WikiLink { target } | SyntaxKind::Embed { target } => {
                return Some(target.clone());
            }
            _ => continue,
        }
    }
    None
}

pub fn updating_embed_width(raw_token: &str, width: Option<i64>) -> String {
    if !raw_token.starts_with("![[") || !raw_token.ends_with("]]") || raw_token.len() < 5 {
        return raw_token.to_string();
    }
    let inner = &raw_token[3..raw_token.len() - 2];
    let mut parts: Vec<String> = inner.split('|').map(|s| s.to_string()).collect();
    if parts.is_empty() {
        return raw_token.to_string();
    }
    if parts.len() > 1
        && parts
            .last()
            .and_then(|last| EmbedDimensions::parse(last))
            .is_some()
    {
        parts.pop();
    }
    if let Some(w) = width {
        let clamped = w.clamp(60, 2400);
        parts.push(clamped.to_string());
    }
    format!("![[{}]]", parts.join("|"))
}

fn embed_matches_target(embed_ref: &str, target: &WikiTarget) -> bool {
    if embed_ref == target.raw || embed_ref == target.ref_str || embed_ref == target.target {
        return true;
    }
    if let Some(parsed) = parse_wiki_target(embed_ref)
        && !parsed.target.is_empty()
        && parsed.target == target.target
        && parsed.anchor == target.anchor
    {
        return true;
    }
    false
}

// MARK: - Inline Embed Resolution & Grouping

/// Returns matched indices into `embeds` in document order, deduplicated by `embed.ref_str`.
pub fn resolve_inline_embeds(markdown: &str, embeds: &[EmbedDescriptor]) -> Vec<usize> {
    if embeds.is_empty() {
        return Vec::new();
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut result = Vec::new();
    for token in scan(markdown) {
        let SyntaxKind::Embed { target } = token.kind else {
            continue;
        };
        if let Some((idx, matched)) = embeds
            .iter()
            .enumerate()
            .find(|(_, e)| e.available && embed_matches_target(&e.ref_str, &target))
            && seen.insert(matched.ref_str.clone())
        {
            result.push(idx);
        }
    }
    result
}

pub fn group_inline_embeds_by_paragraph(
    markdown: &str,
    embeds: &[EmbedDescriptor],
    tokens: Option<&[SyntaxToken]>,
) -> Vec<InlineEmbedParagraphResult> {
    if embeds.is_empty() {
        return Vec::new();
    }
    let owned;
    let scanned = match tokens {
        Some(t) => t,
        None => {
            owned = scan(markdown);
            &owned
        }
    };
    let lines = split_lines(markdown);
    if lines.is_empty() {
        return Vec::new();
    }

    let mut matched_by_line: BTreeMap<usize, Vec<(Utf16Range, WikiTarget, usize)>> =
        BTreeMap::new();
    let mut line_cursor = 0usize;

    for token in scanned {
        let SyntaxKind::Embed { target } = &token.kind else {
            continue;
        };
        let Some((embed_idx, _)) = embeds
            .iter()
            .enumerate()
            .find(|(_, e)| e.has_inline_preview && embed_matches_target(&e.ref_str, target))
        else {
            continue;
        };

        let tok_loc = token.range.location;
        while line_cursor + 1 < lines.len()
            && lines[line_cursor].utf16_offset + lines[line_cursor].total_utf16_len <= tok_loc
        {
            line_cursor += 1;
        }
        let line_idx = line_index_containing(tok_loc, &lines, line_cursor);
        matched_by_line
            .entry(line_idx)
            .or_default()
            .push((token.range, target.clone(), embed_idx));
    }

    if matched_by_line.is_empty() {
        return Vec::new();
    }

    let mut groups = Vec::new();
    let mut occurrence_index = 0usize;

    for (line_idx, entries) in matched_by_line {
        let line = &lines[line_idx];
        let line_content_range = Utf16Range::new(line.utf16_offset, line.content_utf16_len);
        let line_range = Utf16Range::new(line.utf16_offset, line.total_utf16_len);
        let token_ranges: Vec<Utf16Range> = entries.iter().map(|(r, _, _)| *r).collect();
        let is_standalone = is_line_only_embed_tokens(line, &token_ranges);

        let mut placements = Vec::with_capacity(entries.len());
        for (tok_range, target, embed_idx) in entries {
            let stable_key = updating_embed_width(&embeds[embed_idx].ref_str, None);
            placements.push(InlineEmbedPlacementResult {
                id: format!("{occurrence_index}:{stable_key}"),
                occurrence_index,
                token_range: tok_range,
                line_content_range,
                line_range,
                is_standalone_line: is_standalone,
                target,
                embed_index: embed_idx,
            });
            occurrence_index += 1;
        }

        let group_index = groups.len();
        let joined_keys: Vec<String> = placements
            .iter()
            .map(|p| updating_embed_width(&embeds[p.embed_index].ref_str, None))
            .collect();
        let group_id = format!("{group_index}:{}", joined_keys.join("|"));
        groups.push(InlineEmbedParagraphResult {
            id: group_id,
            group_index,
            line_content_range,
            line_range,
            is_standalone_line: is_standalone,
            placements,
        });
    }

    groups
}

fn line_index_containing(utf16_offset: usize, lines: &[LineSlice], hint: usize) -> usize {
    if hint < lines.len() {
        let candidate = &lines[hint];
        let end = candidate.utf16_offset + candidate.total_utf16_len.max(1);
        if utf16_offset >= candidate.utf16_offset && utf16_offset < end {
            return hint;
        }
    }
    let mut lo = 0usize;
    let mut hi = lines.len() - 1;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if lines[mid].utf16_offset <= utf16_offset {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

fn is_line_only_embed_tokens(line: &LineSlice, token_ranges: &[Utf16Range]) -> bool {
    let units: Vec<u16> = line.text.encode_utf16().collect();
    let total = units.len();
    if total == 0 {
        return false;
    }
    let mut covered = vec![false; total];
    for range in token_ranges {
        let local_start = range.location.saturating_sub(line.utf16_offset);
        let local_end = (local_start + range.length).min(total);
        if local_start < local_end {
            for slot in &mut covered[local_start..local_end] {
                *slot = true;
            }
        }
    }
    for (i, &ch) in units.iter().enumerate() {
        if !covered[i] && ch != 0x20 && ch != 0x09 {
            return false;
        }
    }
    true
}

pub const fn should_reveal_embed_source(
    is_standalone_line: bool,
    line_content_range: Utf16Range,
    token_range: Utf16Range,
    selection: Option<Utf16Range>,
    is_focused: bool,
    active_find_match: Option<Utf16Range>,
) -> bool {
    let check_range = if is_standalone_line {
        line_content_range
    } else {
        token_range
    };
    if is_focused
        && let Some(sel) = selection
        && intersects(check_range, sel)
    {
        return true;
    }
    if let Some(m) = active_find_match
        && intersects(check_range, m)
    {
        return true;
    }
    false
}

pub fn removing_embed(
    token_range: Utf16Range,
    line_content_range: Utf16Range,
    line_range: Utf16Range,
    markdown: &str,
) -> Option<EmbedRemovalEdit> {
    let units: Vec<u16> = markdown.encode_utf16().collect();
    let len = units.len();
    let token_end = token_range.end();
    let line_content_end = line_content_range.end();
    let line_end = line_range.end();

    if token_range.length == 0
        || token_end > len
        || line_content_end > len
        || line_end > len
        || token_range.location < line_content_range.location
        || token_end > line_content_end
    {
        return None;
    }

    let prefix = utf16_slice(
        markdown,
        Utf16Range::new(
            line_content_range.location,
            token_range.location - line_content_range.location,
        ),
    );
    let suffix = utf16_slice(
        markdown,
        Utf16Range::new(token_end, line_content_end - token_end),
    );
    let prefix_blank = prefix.trim().is_empty();
    let suffix_blank = suffix.trim().is_empty();

    let (remove_start, remove_end) = if prefix_blank && suffix_blank {
        let mut start = line_range.location;
        let mut end = line_end;
        let line_has_newline = end > line_content_end;

        if line_has_newline {
            let preceded_by_blank_line = start >= 2
                && units[start - 1] == 0x0A
                && (units[start - 2] == 0x0A
                    || (start >= 3 && units[start - 2] == 0x0D && units[start - 3] == 0x0A));
            let trailing_blank_newline_len = if end < len && units[end] == 0x0A {
                1
            } else if end + 1 < len && units[end] == 0x0D && units[end + 1] == 0x0A {
                2
            } else {
                0
            };
            if preceded_by_blank_line && trailing_blank_newline_len > 0 {
                end += trailing_blank_newline_len;
            }
        } else if start > 0 && units[start - 1] == 0x0A {
            start -= 1;
            if start > 0 && units[start - 1] == 0x0D {
                start -= 1;
            }
        }
        (start, end)
    } else {
        let mut start = token_range.location;
        let mut end = token_end;
        let is_space = |u: u16| u == 0x20 || u == 0x09;
        let space_before = start > line_content_range.location && is_space(units[start - 1]);
        let space_after = end < line_content_end && is_space(units[end]);

        if (space_before && space_after) || (space_after && prefix_blank) {
            end += 1;
        } else if space_before && suffix_blank {
            start -= 1;
        }
        (start, end)
    };

    let range = Utf16Range::new(remove_start, remove_end - remove_start);
    let resulting = utf16_replace(markdown, range, "")?;
    Some(EmbedRemovalEdit {
        replacement_range: range,
        replacement: String::new(),
        caret_utf16: remove_start,
        resulting_text: resulting,
    })
}

pub fn fitted_inline_image_size(
    natural_width: f64,
    natural_height: f64,
    max_width: f64,
    max_height: f64,
    explicit_dimensions: Option<EmbedDimensions>,
    container_max_width: Option<f64>,
) -> Size2D {
    let clamped_max_w = max_width.max(1.0);
    let clamped_max_h = max_height.max(1.0);
    if let Some(explicit) = explicit_dimensions {
        let cap_w = container_max_width.unwrap_or(clamped_max_w).max(60.0);
        let target_w = explicit.width.min(cap_w).max(60.0);
        if let Some(explicit_h) = explicit.height {
            let target_h = explicit_h.clamp(40.0, 2400.0);
            if natural_width <= 0.0 || natural_height <= 0.0 {
                return Size2D {
                    width: target_w.ceil(),
                    height: target_h.ceil(),
                };
            }
            let scale = (target_w / natural_width).min(target_h / natural_height);
            return Size2D {
                width: (natural_width * scale).ceil().max(1.0),
                height: (natural_height * scale).ceil().max(1.0),
            };
        }
        if natural_width <= 0.0 || natural_height <= 0.0 {
            return Size2D {
                width: target_w.ceil(),
                height: (target_w * 0.75).ceil(),
            };
        }
        let aspect_h = target_w * (natural_height / natural_width);
        return Size2D {
            width: target_w.ceil().max(1.0),
            height: aspect_h.ceil().clamp(1.0, 2400.0),
        };
    }
    if natural_width <= 0.0 || natural_height <= 0.0 {
        return Size2D {
            width: clamped_max_w.min(160.0),
            height: clamped_max_h.min(120.0),
        };
    }
    let scale = (clamped_max_w / natural_width)
        .min(clamped_max_h / natural_height)
        .min(1.0);
    Size2D {
        width: (natural_width * scale).ceil().max(1.0),
        height: (natural_height * scale).ceil().max(1.0),
    }
}

// MARK: - Code-Exclusion & Incremental Diff Helpers

pub fn minimal_edit_delta(old_text: &str, new_text: &str) -> Option<MinimalEditDelta> {
    if old_text == new_text {
        return None;
    }
    let old_u16: Vec<u16> = old_text.encode_utf16().collect();
    let new_u16: Vec<u16> = new_text.encode_utf16().collect();
    let old_len = old_u16.len();
    let new_len = new_u16.len();
    let min_len = old_len.min(new_len);

    let mut prefix = 0usize;
    while prefix < min_len && old_u16[prefix] == new_u16[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    let max_suffix = min_len - prefix;
    while suffix < max_suffix && old_u16[old_len - 1 - suffix] == new_u16[new_len - 1 - suffix] {
        suffix += 1;
    }

    Some(MinimalEditDelta {
        old_range: Utf16Range::new(prefix, old_len - prefix - suffix),
        new_range: Utf16Range::new(prefix, new_len - prefix - suffix),
    })
}

pub fn line_span(range: Utf16Range, text: &str) -> Utf16Range {
    let units: Vec<u16> = text.encode_utf16().collect();
    let len = units.len();
    if len == 0 {
        return Utf16Range::new(0, 0);
    }
    let clamped_start = range.location.min(len);
    let clamped_end = range.location.saturating_add(range.length).min(len);

    let mut line_start = clamped_start;
    while line_start > 0 && units[line_start - 1] != 0x0A {
        line_start -= 1;
    }

    let mut line_end = clamped_end;
    let ends_after_newline =
        clamped_end > clamped_start && clamped_end > 0 && units[clamped_end - 1] == 0x0A;
    if !ends_after_newline {
        while line_end < len {
            let ch = units[line_end];
            line_end += 1;
            if ch == 0x0A {
                break;
            }
        }
    }
    Utf16Range::new(line_start, line_end - line_start)
}

pub fn is_inside_fenced_code_or_frontmatter(utf16_offset: usize, markdown: &str) -> bool {
    is_inside_code_region(utf16_offset, markdown, false)
}

pub fn is_inside_code_or_frontmatter(utf16_offset: usize, markdown: &str) -> bool {
    is_inside_code_region(utf16_offset, markdown, true)
}

pub fn is_inside_code_region(
    utf16_offset: usize,
    markdown: &str,
    include_inline_code: bool,
) -> bool {
    let total_length = utf16_len(markdown);
    if utf16_offset == 0 || utf16_offset >= total_length {
        return false;
    }

    let lines = split_lines(markdown);
    let mut in_frontmatter = false;
    let mut open_fence_char: Option<u8> = None;
    let mut open_fence_len = 0usize;
    let mut fence_start_offset = 0usize;

    for (line_index, line) in lines.iter().enumerate() {
        let pos = line.utf16_offset;
        let content_end = pos + line.content_utf16_len;
        let line_end = pos + line.total_utf16_len;

        if line_index == 0 && line.text == "---" {
            let closing_end = lines.iter().skip(1).find_map(|s| {
                if s.text == "---" || s.text == "..." {
                    Some(s.utf16_offset + s.content_utf16_len)
                } else {
                    None
                }
            });
            if let Some(c_end) = closing_end {
                if utf16_offset < c_end {
                    return true;
                }
                in_frontmatter = true;
            }
        } else if in_frontmatter {
            if line.text == "---" || line.text == "..." {
                in_frontmatter = false;
            }
            continue;
        }

        if line_may_be_fence(&line.text)
            && let Some(caps) = fence_re().captures(&line.text)
        {
            let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            let info = caps.get(2).map(|m| m.as_str()).unwrap_or("").trim();
            let marker_char = marker.as_bytes().first().copied();
            if let Some(cur) = open_fence_char {
                if marker_char == Some(cur) && marker.len() >= open_fence_len && info.is_empty() {
                    let fence_end_offset = content_end;
                    if utf16_offset > fence_start_offset && utf16_offset < fence_end_offset {
                        return true;
                    }
                    if utf16_offset < line_end {
                        return false;
                    }
                    open_fence_char = None;
                    open_fence_len = 0;
                    continue;
                }
            } else {
                open_fence_char = marker_char;
                open_fence_len = marker.len();
                fence_start_offset = pos;
                if utf16_offset < line_end {
                    let fence_end = if line_end == total_length {
                        content_end
                    } else {
                        total_length
                    };
                    return utf16_offset > fence_start_offset && utf16_offset < fence_end;
                }
                continue;
            }
        }

        if utf16_offset >= pos && utf16_offset < line_end {
            if open_fence_char.is_some() {
                let fence_end = if line_end == total_length {
                    content_end
                } else {
                    total_length
                };
                return utf16_offset > fence_start_offset && utf16_offset < fence_end;
            }
            if !include_inline_code {
                return false;
            }
            if line.text.bytes().filter(|&b| b == b'`').count() < 2 {
                return false;
            }
            let local_offset = utf16_offset - pos;
            for caps in code_span_re().captures_iter(&line.text).flatten() {
                let full_m = caps.get(0).unwrap();
                let r = byte_range_to_u16(&line.text, full_m.start(), full_m.end());
                if local_offset > r.location && local_offset < r.end() {
                    return true;
                }
            }
            return false;
        }
    }

    false
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KeEmbedDimensions {
    pub width: f64,
    pub height: Option<f64>,
}

impl From<EmbedDimensions> for KeEmbedDimensions {
    fn from(d: EmbedDimensions) -> Self {
        Self {
            width: d.width,
            height: d.height,
        }
    }
}

impl From<KeEmbedDimensions> for EmbedDimensions {
    fn from(d: KeEmbedDimensions) -> Self {
        Self {
            width: d.width,
            height: d.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeWikiTarget {
    pub raw: String,
    pub r#ref: String,
    pub target: String,
    pub heading: Option<String>,
    pub block_id: Option<String>,
    pub anchor: Option<String>,
    pub alias: Option<String>,
    pub is_embed: bool,
}

impl From<WikiTarget> for KeWikiTarget {
    fn from(t: WikiTarget) -> Self {
        Self {
            raw: t.raw,
            r#ref: t.ref_str,
            target: t.target,
            heading: t.heading,
            block_id: t.block_id,
            anchor: t.anchor,
            alias: t.alias,
            is_embed: t.is_embed,
        }
    }
}

impl From<KeWikiTarget> for WikiTarget {
    fn from(t: KeWikiTarget) -> Self {
        Self {
            raw: t.raw,
            ref_str: t.r#ref,
            target: t.target,
            heading: t.heading,
            block_id: t.block_id,
            anchor: t.anchor,
            alias: t.alias,
            is_embed: t.is_embed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeSyntaxKind {
    WikiLink {
        target: KeWikiTarget,
    },
    Embed {
        target: KeWikiTarget,
    },
    Tag {
        name: String,
    },
    BlockId {
        id: String,
    },
    Heading {
        level: i64,
    },
    Bold,
    Italic,
    BoldItalic,
    InlineCode,
    Strikethrough,
    FencedCodeBlock {
        language: Option<String>,
    },
    Blockquote {
        depth: i64,
    },
    ListItem {
        ordered: bool,
        checked: Option<bool>,
    },
    Frontmatter,
}

impl From<SyntaxKind> for KeSyntaxKind {
    fn from(k: SyntaxKind) -> Self {
        match k {
            SyntaxKind::WikiLink { target } => Self::WikiLink {
                target: target.into(),
            },
            SyntaxKind::Embed { target } => Self::Embed {
                target: target.into(),
            },
            SyntaxKind::Tag { name } => Self::Tag { name },
            SyntaxKind::BlockId { id } => Self::BlockId { id },
            SyntaxKind::Heading { level } => Self::Heading {
                level: level as i64,
            },
            SyntaxKind::Bold => Self::Bold,
            SyntaxKind::Italic => Self::Italic,
            SyntaxKind::BoldItalic => Self::BoldItalic,
            SyntaxKind::InlineCode => Self::InlineCode,
            SyntaxKind::Strikethrough => Self::Strikethrough,
            SyntaxKind::FencedCodeBlock { language } => Self::FencedCodeBlock { language },
            SyntaxKind::Blockquote { depth } => Self::Blockquote {
                depth: depth as i64,
            },
            SyntaxKind::ListItem { ordered, checked } => Self::ListItem { ordered, checked },
            SyntaxKind::Frontmatter => Self::Frontmatter,
        }
    }
}

impl From<KeSyntaxKind> for SyntaxKind {
    fn from(k: KeSyntaxKind) -> Self {
        match k {
            KeSyntaxKind::WikiLink { target } => Self::WikiLink {
                target: target.into(),
            },
            KeSyntaxKind::Embed { target } => Self::Embed {
                target: target.into(),
            },
            KeSyntaxKind::Tag { name } => Self::Tag { name },
            KeSyntaxKind::BlockId { id } => Self::BlockId { id },
            KeSyntaxKind::Heading { level } => Self::Heading {
                level: level.max(1) as usize,
            },
            KeSyntaxKind::Bold => Self::Bold,
            KeSyntaxKind::Italic => Self::Italic,
            KeSyntaxKind::BoldItalic => Self::BoldItalic,
            KeSyntaxKind::InlineCode => Self::InlineCode,
            KeSyntaxKind::Strikethrough => Self::Strikethrough,
            KeSyntaxKind::FencedCodeBlock { language } => Self::FencedCodeBlock { language },
            KeSyntaxKind::Blockquote { depth } => Self::Blockquote {
                depth: depth.max(1) as usize,
            },
            KeSyntaxKind::ListItem { ordered, checked } => Self::ListItem { ordered, checked },
            KeSyntaxKind::Frontmatter => Self::Frontmatter,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeSyntaxToken {
    pub kind: KeSyntaxKind,
    pub range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub content_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub syntax_ranges: Vec<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
}

impl From<SyntaxToken> for KeSyntaxToken {
    fn from(t: SyntaxToken) -> Self {
        Self {
            kind: t.kind.into(),
            range: t.range.into(),
            content_range: t.content_range.into(),
            syntax_ranges: t.syntax_ranges.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<KeSyntaxToken> for SyntaxToken {
    fn from(t: KeSyntaxToken) -> Self {
        Self {
            kind: t.kind.into(),
            range: t.range.into(),
            content_range: t.content_range.into(),
            syntax_ranges: t.syntax_ranges.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeLivePreviewState {
    pub tokens: Vec<KeSyntaxToken>,
    pub revealed_token_indices: Vec<i64>,
    pub hidden_ranges: Vec<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
    pub revealed_ranges: Vec<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
}

impl From<LivePreviewState> for KeLivePreviewState {
    fn from(s: LivePreviewState) -> Self {
        Self {
            tokens: s.tokens.into_iter().map(Into::into).collect(),
            revealed_token_indices: s
                .revealed_token_indices
                .into_iter()
                .map(|i| i as i64)
                .collect(),
            hidden_ranges: s.hidden_ranges.into_iter().map(Into::into).collect(),
            revealed_ranges: s.revealed_ranges.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeEmbedDescriptor {
    pub r#ref: String,
    pub available: bool,
    pub has_inline_preview: bool,
    pub is_image_embed: bool,
}

impl From<KeEmbedDescriptor> for EmbedDescriptor {
    fn from(e: KeEmbedDescriptor) -> Self {
        Self {
            ref_str: e.r#ref,
            available: e.available,
            has_inline_preview: e.has_inline_preview,
            is_image_embed: e.is_image_embed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeInlineEmbedPlacement {
    pub id: String,
    pub occurrence_index: i64,
    pub token_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub line_content_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub line_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub is_standalone_line: bool,
    pub target: KeWikiTarget,
    pub embed_index: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeInlineEmbedParagraph {
    pub id: String,
    pub group_index: i64,
    pub line_content_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub line_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub is_standalone_line: bool,
    pub placements: Vec<KeInlineEmbedPlacement>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KeEmbedRemovalEdit {
    pub replacement_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub replacement: String,
    pub caret_utf16: i64,
    pub resulting_text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct KeMinimalEditDelta {
    pub old_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub new_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct KeSize2D {
    pub width: f64,
    pub height: f64,
}

#[uniffi::export]
pub fn ke_syntax_parse_embed_dimensions(raw: String) -> Option<KeEmbedDimensions> {
    EmbedDimensions::parse(&raw).map(Into::into)
}

#[uniffi::export]
pub fn ke_syntax_parse_wiki_target(raw: String) -> Option<KeWikiTarget> {
    parse_wiki_target(&raw).map(Into::into)
}

#[uniffi::export]
pub fn ke_syntax_wiki_target_embed_dimensions(target: KeWikiTarget) -> Option<KeEmbedDimensions> {
    let t: WikiTarget = target.into();
    t.embed_dimensions().map(Into::into)
}

#[uniffi::export]
pub fn ke_syntax_wiki_target_display_label(
    target: KeWikiTarget,
    resolved_title: Option<String>,
) -> String {
    let t: WikiTarget = target.into();
    t.display_label(resolved_title.as_deref())
}

#[uniffi::export]
pub fn ke_syntax_scan(markdown: String) -> Vec<KeSyntaxToken> {
    scan(&markdown).into_iter().map(Into::into).collect()
}

#[uniffi::export]
pub fn ke_syntax_scan_headings(markdown: String) -> Vec<KeSyntaxToken> {
    scan_headings(&markdown)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn ke_syntax_intersects(
    token_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    selection: crate::domains::knowledge::editor::utf16::KeUtf16Range,
) -> bool {
    intersects(token_range.into(), selection.into())
}

#[uniffi::export]
pub fn ke_syntax_live_preview(
    markdown: String,
    selection: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
    is_focused: bool,
    active_find_match: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
) -> KeLivePreviewState {
    live_preview(
        &markdown,
        selection.map(Into::into),
        is_focused,
        active_find_match.map(Into::into),
    )
    .into()
}

#[uniffi::export]
pub fn ke_syntax_live_preview_tokens(
    tokens: Vec<KeSyntaxToken>,
    selection: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
    is_focused: bool,
    active_find_match: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
) -> KeLivePreviewState {
    let converted: Vec<SyntaxToken> = tokens.into_iter().map(Into::into).collect();
    live_preview_from_tokens(
        converted,
        selection.map(Into::into),
        is_focused,
        active_find_match.map(Into::into),
    )
    .into()
}

#[uniffi::export]
pub fn ke_syntax_hit_test_link(
    utf16_offset: i64,
    markdown: String,
    tokens: Option<Vec<KeSyntaxToken>>,
) -> Option<KeWikiTarget> {
    if utf16_offset < 0 {
        return None;
    }
    let converted: Option<Vec<SyntaxToken>> =
        tokens.map(|ts| ts.into_iter().map(Into::into).collect());
    hit_test_link(utf16_offset as usize, &markdown, converted.as_deref()).map(Into::into)
}

#[uniffi::export]
pub fn ke_syntax_updating_embed_width(raw_token: String, width: Option<i64>) -> String {
    updating_embed_width(&raw_token, width)
}

#[uniffi::export]
pub fn ke_syntax_resolve_inline_embeds(
    markdown: String,
    embeds: Vec<KeEmbedDescriptor>,
) -> Vec<i64> {
    let converted: Vec<EmbedDescriptor> = embeds.into_iter().map(Into::into).collect();
    resolve_inline_embeds(&markdown, &converted)
        .into_iter()
        .map(|i| i as i64)
        .collect()
}

#[uniffi::export]
pub fn ke_syntax_group_inline_embeds_by_paragraph(
    markdown: String,
    embeds: Vec<KeEmbedDescriptor>,
    tokens: Option<Vec<KeSyntaxToken>>,
) -> Vec<KeInlineEmbedParagraph> {
    let converted_embeds: Vec<EmbedDescriptor> = embeds.into_iter().map(Into::into).collect();
    let converted_tokens: Option<Vec<SyntaxToken>> =
        tokens.map(|ts| ts.into_iter().map(Into::into).collect());
    group_inline_embeds_by_paragraph(&markdown, &converted_embeds, converted_tokens.as_deref())
        .into_iter()
        .map(|g| KeInlineEmbedParagraph {
            id: g.id,
            group_index: g.group_index as i64,
            line_content_range: g.line_content_range.into(),
            line_range: g.line_range.into(),
            is_standalone_line: g.is_standalone_line,
            placements: g
                .placements
                .into_iter()
                .map(|p| KeInlineEmbedPlacement {
                    id: p.id,
                    occurrence_index: p.occurrence_index as i64,
                    token_range: p.token_range.into(),
                    line_content_range: p.line_content_range.into(),
                    line_range: p.line_range.into(),
                    is_standalone_line: p.is_standalone_line,
                    target: p.target.into(),
                    embed_index: p.embed_index as i64,
                })
                .collect(),
        })
        .collect()
}

#[uniffi::export]
pub fn ke_syntax_should_reveal_embed_source(
    is_standalone_line: bool,
    line_content_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    token_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    selection: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
    is_focused: bool,
    active_find_match: Option<crate::domains::knowledge::editor::utf16::KeUtf16Range>,
) -> bool {
    should_reveal_embed_source(
        is_standalone_line,
        line_content_range.into(),
        token_range.into(),
        selection.map(Into::into),
        is_focused,
        active_find_match.map(Into::into),
    )
}

#[uniffi::export]
pub fn ke_syntax_removing_embed(
    token_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    line_content_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    line_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    markdown: String,
) -> Option<KeEmbedRemovalEdit> {
    removing_embed(
        token_range.into(),
        line_content_range.into(),
        line_range.into(),
        &markdown,
    )
    .map(|e| KeEmbedRemovalEdit {
        replacement_range: e.replacement_range.into(),
        replacement: e.replacement,
        caret_utf16: e.caret_utf16 as i64,
        resulting_text: e.resulting_text,
    })
}

#[uniffi::export]
pub fn ke_syntax_fitted_inline_image_size(
    natural_width: f64,
    natural_height: f64,
    max_width: f64,
    max_height: f64,
    explicit_dimensions: Option<KeEmbedDimensions>,
    container_max_width: Option<f64>,
) -> KeSize2D {
    let s = fitted_inline_image_size(
        natural_width,
        natural_height,
        max_width,
        max_height,
        explicit_dimensions.map(Into::into),
        container_max_width,
    );
    KeSize2D {
        width: s.width,
        height: s.height,
    }
}

#[uniffi::export]
pub fn ke_syntax_minimal_edit_delta(
    old_text: String,
    new_text: String,
) -> Option<KeMinimalEditDelta> {
    minimal_edit_delta(&old_text, &new_text).map(|d| KeMinimalEditDelta {
        old_range: d.old_range.into(),
        new_range: d.new_range.into(),
    })
}

#[uniffi::export]
pub fn ke_syntax_line_span(
    range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    text: String,
) -> crate::domains::knowledge::editor::utf16::KeUtf16Range {
    line_span(range.into(), &text).into()
}

#[uniffi::export]
pub fn ke_syntax_is_inside_code_region(
    utf16_offset: i64,
    markdown: String,
    include_inline_code: bool,
) -> bool {
    if utf16_offset < 0 {
        return false;
    }
    is_inside_code_region(utf16_offset as usize, &markdown, include_inline_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible_markdown(md: &str, state: &LivePreviewState) -> String {
        let units: Vec<u16> = md.encode_utf16().collect();
        let mut hidden = vec![false; units.len()];
        for range in &state.hidden_ranges {
            let start = range.location.min(units.len());
            let end = range.end().min(units.len());
            for slot in &mut hidden[start..end] {
                *slot = true;
            }
        }
        let mut out_units = Vec::with_capacity(units.len());
        for (i, &u) in units.iter().enumerate() {
            if !hidden[i] {
                out_units.push(u);
            }
        }
        String::from_utf16(&out_units).unwrap()
    }

    #[test]
    fn wiki_link_display_title_edge_cases_and_emoji_utf16() {
        let cases = [
            (
                "See [[Campaign/Sessions/Session 27#Summary]].",
                "See Session 27#Summary.",
            ),
            (
                "See [[Campaign/Sessions/Session 27#Q1/Q2 Review]].",
                "See Session 27#Q1/Q2 Review.",
            ),
            (
                "Ref [[Campaign/Sessions/Session 27#^intro-1]] and [[Campaign/Sessions/Session 27^intro-2]].",
                "Ref Session 27#^intro-1 and Session 27^intro-2.",
            ),
            ("[[Top Level Note]]", "Top Level Note"),
            ("[[#Section/Part 2]]", "#Section/Part 2"),
            ("[[Campaign/Sessions/]]", "Campaign/Sessions/"),
            ("[[Campaign/Sessions/Session 27|]]", "Session 27"),
            ("[[Campaign/Sessions/Session 27|Foo | Bar]]", "Foo | Bar"),
            ("[[Campaign/Sessions/Session 27\\|Recap]]", "Recap"),
            (
                "[[🎲 Campaign/🗺️ Sessions/Café Session 27]]",
                "Café Session 27",
            ),
            ("![[Campaign/Maps/tavern.png|400]]", "tavern.png"),
            ("![[Campaign/Maps/tavern.png|Tavern Map|400]]", "Tavern Map"),
        ];

        for (md, expected) in cases {
            let state = live_preview(md, None, false, None);
            assert_eq!(visible_markdown(md, &state), expected, "for {md}");
        }
    }

    #[test]
    fn is_inside_code_matches_full_scan_at_every_offset() {
        let samples = [
            "---\ntitle: Demo\n---\n\n# Heading\nInline `code` here and [[link]].\n```swift\nlet x = 1\n```\nTail.\n",
            "Before\n```\nunclosed fence\n",
            "```\n",
            "No frontmatter\n---\nStill prose `tick` end",
            "Line 1\r\n```\r\ninside crlf\r\n```\r\nAfter\r\n",
            "🎲 `emoji 🧪` end",
        ];

        for md in samples {
            let tokens = scan(md);
            let len = utf16_len(md);
            for offset in 0..=len {
                let expected_all = tokens.iter().any(|tok| {
                    matches!(
                        tok.kind,
                        SyntaxKind::FencedCodeBlock { .. }
                            | SyntaxKind::InlineCode
                            | SyntaxKind::Frontmatter
                    ) && offset > tok.range.location
                        && offset < tok.range.end()
                });
                let expected_block = tokens.iter().any(|tok| {
                    matches!(
                        tok.kind,
                        SyntaxKind::FencedCodeBlock { .. } | SyntaxKind::Frontmatter
                    ) && offset > tok.range.location
                        && offset < tok.range.end()
                });
                assert_eq!(
                    is_inside_code_or_frontmatter(offset, md),
                    expected_all,
                    "all mismatch at offset {offset} in {md:?}"
                );
                assert_eq!(
                    is_inside_fenced_code_or_frontmatter(offset, md),
                    expected_block,
                    "block mismatch at offset {offset} in {md:?}"
                );
            }
        }
    }

    #[test]
    fn scan_headings_matches_full_scan() {
        let md = "---\n# Not heading\n---\n\n# One\n  ## Two\n```swift\n# Not\n```\n~~~\n## Not\n~~~\n### Three\n```\n# Unclosed";
        let full: Vec<SyntaxToken> = scan(md)
            .into_iter()
            .filter(|t| matches!(t.kind, SyntaxKind::Heading { .. }))
            .collect();
        assert_eq!(scan_headings(md), full);
    }

    #[test]
    fn embed_width_updates_and_clamps() {
        assert_eq!(
            updating_embed_width("![[img.png]]", Some(400)),
            "![[img.png|400]]"
        );
        assert_eq!(
            updating_embed_width("![[img.png|Caption|300]]", Some(500)),
            "![[img.png|Caption|500]]"
        );
        assert_eq!(
            updating_embed_width("![[img.png|400]]", None),
            "![[img.png]]"
        );
        assert_eq!(
            updating_embed_width("![[img.png]]", Some(10)),
            "![[img.png|60]]"
        );
    }

    #[test]
    fn minimal_edit_delta_and_line_span() {
        assert!(minimal_edit_delta("same", "same").is_none());
        let old = "First line\nSecond line\nThird line";
        let new = "First line\nSecond X line\nThird line";
        let delta = minimal_edit_delta(old, new).unwrap();
        assert_eq!(delta.old_range.length, 0);
        assert_eq!(delta.new_range.length, 2);
        let span = line_span(delta.new_range, new);
        assert_eq!(utf16_slice(new, span), "Second X line\n");
    }
}
