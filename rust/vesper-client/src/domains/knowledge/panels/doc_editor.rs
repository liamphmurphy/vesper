//! Docs review diffing, accept/reject reconstruction, outline headings, UTF-16 quote matching,
//! persona mention detection, HTML rendering, and OpenXML `.docx` generation.

use std::collections::HashMap;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::zip_writer::{ZipEntryBytes, base64_encode, build_zip};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInput {
    pub author_type: String,
    pub seq: i64,
}

pub fn review_base(versions: &[VersionInput], reviewed_seq: i64) -> i64 {
    let own_last = versions
        .iter()
        .filter(|v| v.author_type == "user")
        .map(|v| v.seq)
        .max()
        .unwrap_or(0);
    own_last.max(reviewed_seq)
}

fn is_fence(line: &str) -> Option<&'static str> {
    let trimmed = line.trim();
    if trimmed.starts_with("```") {
        Some("```")
    } else if trimmed.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn is_heading(line: &str) -> bool {
    let t = line.trim();
    if !t.starts_with('#') {
        return false;
    }
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    t.len() == hashes || t.as_bytes()[hashes] == b' '
}

fn is_hr(line: &str) -> bool {
    let stripped: String = line.trim().chars().filter(|&c| c != ' ').collect();
    stripped.len() >= 3
        && (stripped.chars().all(|c| c == '-')
            || stripped.chars().all(|c| c == '*')
            || stripped.chars().all(|c| c == '_'))
}

fn is_list_line(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return true;
    }
    let bytes = t.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == 0 || idx >= bytes.len() {
        return false;
    }
    (bytes[idx] == b'.' || bytes[idx] == b')') && idx + 1 < bytes.len() && bytes[idx + 1] == b' '
}

pub fn split_markdown_blocks(markdown: &str) -> Vec<String> {
    let normalized = markdown.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks: Vec<String> = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        if let Some(fence) = is_fence(line) {
            let mut chunk = vec![line];
            i += 1;
            while i < lines.len() {
                chunk.push(lines[i]);
                if lines[i].trim().starts_with(fence) {
                    i += 1;
                    break;
                }
                i += 1;
            }
            blocks.push(chunk.join("\n"));
            continue;
        }
        if is_heading(line) || is_hr(line) {
            blocks.push(line.to_string());
            i += 1;
            continue;
        }
        if line.trim().starts_with('>') {
            let mut chunk = vec![line];
            i += 1;
            while i < lines.len() && lines[i].trim().starts_with('>') {
                chunk.push(lines[i]);
                i += 1;
            }
            blocks.push(chunk.join("\n"));
            continue;
        }
        if is_list_line(line) {
            let mut chunk = vec![line];
            i += 1;
            while i < lines.len() {
                let cur = lines[i];
                if cur.trim().is_empty() {
                    if i + 1 < lines.len()
                        && (is_list_line(lines[i + 1])
                            || lines[i + 1].starts_with("  ")
                            || lines[i + 1].starts_with('\t'))
                    {
                        chunk.push(cur);
                        i += 1;
                        continue;
                    }
                    break;
                }
                if is_list_line(cur) || cur.starts_with("  ") || cur.starts_with('\t') {
                    chunk.push(cur);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(chunk.join("\n"));
            continue;
        }
        let mut chunk = vec![line];
        i += 1;
        while i < lines.len() {
            let cur = lines[i];
            if cur.trim().is_empty() {
                break;
            }
            if is_fence(cur).is_some()
                || is_heading(cur)
                || is_hr(cur)
                || cur.trim().starts_with('>')
            {
                break;
            }
            chunk.push(cur);
            i += 1;
        }
        blocks.push(chunk.join("\n"));
    }
    blocks
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ReviewSegment {
    Same {
        index: i64,
        blocks: Vec<String>,
    },
    Change {
        id: i64,
        before: Vec<String>,
        after: Vec<String>,
    },
}

pub fn review_segments(base: &str, head: &str) -> Vec<ReviewSegment> {
    let a = split_markdown_blocks(base);
    let b = split_markdown_blocks(head);
    let n = a.len();
    let m = b.len();

    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    if n > 0 && m > 0 {
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                if a[i] == b[j] {
                    dp[i][j] = dp[i + 1][j + 1] + 1;
                } else {
                    dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
                }
            }
        }
    }

    enum Step {
        Same(String),
        Del(String),
        Add(String),
    }
    let mut steps = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            steps.push(Step::Same(a[i].clone()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            steps.push(Step::Del(a[i].clone()));
            i += 1;
        } else {
            steps.push(Step::Add(b[j].clone()));
            j += 1;
        }
    }
    while i < n {
        steps.push(Step::Del(a[i].clone()));
        i += 1;
    }
    while j < m {
        steps.push(Step::Add(b[j].clone()));
        j += 1;
    }

    let mut out: Vec<ReviewSegment> = Vec::new();
    let mut change_id = 0i64;
    let mut same_idx = 0i64;

    for step in steps {
        match step {
            Step::Same(blk) => {
                if let Some(ReviewSegment::Same { blocks, .. }) = out.last_mut() {
                    blocks.push(blk);
                } else {
                    out.push(ReviewSegment::Same {
                        index: same_idx,
                        blocks: vec![blk],
                    });
                    same_idx += 1;
                }
            }
            Step::Del(blk) => {
                if let Some(ReviewSegment::Change { before, .. }) = out.last_mut() {
                    before.push(blk);
                } else {
                    out.push(ReviewSegment::Change {
                        id: change_id,
                        before: vec![blk],
                        after: Vec::new(),
                    });
                    change_id += 1;
                }
            }
            Step::Add(blk) => {
                if let Some(ReviewSegment::Change { after, .. }) = out.last_mut() {
                    after.push(blk);
                } else {
                    out.push(ReviewSegment::Change {
                        id: change_id,
                        before: Vec::new(),
                        after: vec![blk],
                    });
                    change_id += 1;
                }
            }
        }
    }
    out
}

pub fn resolve_review(segments: &[ReviewSegment], decisions: &HashMap<i64, String>) -> String {
    let mut blocks: Vec<&str> = Vec::new();
    for seg in segments {
        match seg {
            ReviewSegment::Same {
                blocks: same_blocks,
                ..
            } => {
                for b in same_blocks {
                    blocks.push(b.as_str());
                }
            }
            ReviewSegment::Change { id, before, after } => {
                if decisions.get(id).map(String::as_str) == Some("reject") {
                    for b in before {
                        blocks.push(b.as_str());
                    }
                } else {
                    for b in after {
                        blocks.push(b.as_str());
                    }
                }
            }
        }
    }
    if blocks.is_empty() {
        String::new()
    } else {
        format!("{}\n", blocks.join("\n\n"))
    }
}

pub fn review_note(
    segments: &[ReviewSegment],
    decisions: &HashMap<i64, String>,
    persona: &str,
) -> String {
    let changes: Vec<i64> = segments
        .iter()
        .filter_map(|s| match s {
            ReviewSegment::Change { id, .. } => Some(*id),
            ReviewSegment::Same { .. } => None,
        })
        .collect();
    let kept = changes
        .iter()
        .filter(|id| decisions.get(id).map(String::as_str) != Some("reject"))
        .count();
    if kept == 0 {
        let noun = if changes.len() == 1 {
            "change".to_string()
        } else {
            format!("{} changes", changes.len())
        };
        return format!("Rejected {persona}'s {noun}");
    }
    format!(
        "Kept {kept} of {persona}'s {} changes, rejected {}",
        changes.len(),
        changes.len() - kept
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocHeadingItem {
    pub index: i64,
    pub level: i64,
    pub text: String,
}

pub fn strip_inline_markdown(md: &str) -> String {
    let link_re = Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap();
    let s = link_re.replace_all(md, "$1");
    let stripped: String = s
        .chars()
        .filter(|&c| !matches!(c, '*' | '_' | '`' | '~'))
        .collect();
    stripped.trim().to_string()
}

pub fn outline_of(body: &str) -> Vec<DocHeadingItem> {
    let trailing_re = Regex::new(r"\s+#+\s*$").unwrap();
    let mut out = Vec::new();
    for blk in split_markdown_blocks(body) {
        let first_line = blk.split('\n').next().unwrap_or("");
        let trimmed = first_line.trim();
        if !trimmed.starts_with('#') {
            continue;
        }
        let level = trimmed.bytes().take_while(|&b| b == b'#').count();
        if !(1..=6).contains(&level) {
            continue;
        }
        let rest = &trimmed[level..];
        let Some(after_space) = rest.strip_prefix(' ') else {
            continue;
        };
        let without_trailing = trailing_re.replace(after_space, "");
        let title = strip_inline_markdown(&without_trailing);
        if !title.is_empty() {
            out.push(DocHeadingItem {
                index: out.len() as i64,
                level: level as i64,
                text: title,
            });
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocQuoteRange {
    pub start: i64,
    pub end: i64,
}

fn byte_offset_to_utf16(s: &str, byte_offset: usize) -> i64 {
    s[..byte_offset].encode_utf16().count() as i64
}

pub fn locate_quote(markdown: &str, quote: &str, near_utf16: i64) -> Option<DocQuoteRange> {
    let words: Vec<&str> = quote.split_whitespace().collect();
    if words.is_empty() {
        return None;
    }
    let inline = r"(?:[*_~`]|\][^\n)]*\)|\[)*";
    let between = r"(?:\s|[*_~`>#|\-]|\d+[.)]|\][^\n)]*\)|\[|\[[ xX]\])+";
    let escaped_words: Vec<String> = words
        .iter()
        .map(|word| {
            word.chars()
                .map(|c| regex::escape(&c.to_string()))
                .collect::<Vec<_>>()
                .join(inline)
        })
        .collect();
    let pattern = escaped_words.join(between);
    let re = Regex::new(&pattern).ok()?;
    let mut best: Option<(i64, i64)> = None;
    for m in re.find_iter(markdown) {
        let start_u16 = byte_offset_to_utf16(markdown, m.start());
        let end_u16 = byte_offset_to_utf16(markdown, m.end());
        match best {
            None => best = Some((start_u16, end_u16)),
            Some((bs, _)) => {
                if (start_u16 - near_utf16).abs() < (bs - near_utf16).abs() {
                    best = Some((start_u16, end_u16));
                }
            }
        }
    }
    best.map(|(start, end)| DocQuoteRange { start, end })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocPersonaMention {
    pub instruction: String,
    pub after_context: String,
    pub line_location: i64,
    pub line_length: i64,
}

pub fn detect_persona_mention(
    text: &str,
    cursor_utf16: i64,
    persona_name: &str,
) -> Option<DocPersonaMention> {
    let target = persona_name
        .split_whitespace()
        .next()
        .unwrap_or(persona_name)
        .to_lowercase();
    if target.is_empty() {
        return None;
    }

    // Find line containing cursor_utf16 (matching NSString.lineRange(for:)).
    let total_u16 = text.encode_utf16().count() as i64;
    let clamped = cursor_utf16.clamp(0, total_u16);

    // Split text into lines including their line terminators, tracking byte & UTF-16 ranges.
    let mut line_start_byte = 0usize;
    let mut line_start_u16 = 0i64;
    let mut line_end_byte = text.len();
    let mut line_end_u16 = total_u16;

    let mut cur_byte = 0usize;
    let mut cur_u16 = 0i64;
    let bytes = text.as_bytes();
    while cur_byte < bytes.len() {
        let seg_start_byte = cur_byte;
        let seg_start_u16 = cur_u16;
        while cur_byte < bytes.len() && bytes[cur_byte] != b'\n' && bytes[cur_byte] != b'\r' {
            let ch = text[cur_byte..].chars().next().unwrap();
            cur_byte += ch.len_utf8();
            cur_u16 += ch.len_utf16() as i64;
        }
        if cur_byte < bytes.len() {
            if bytes[cur_byte] == b'\r'
                && cur_byte + 1 < bytes.len()
                && bytes[cur_byte + 1] == b'\n'
            {
                cur_byte += 2;
                cur_u16 += 2;
            } else {
                cur_byte += 1;
                cur_u16 += 1;
            }
        }
        let seg_end_byte = cur_byte;
        let seg_end_u16 = cur_u16;
        if clamped < seg_end_u16 || (clamped == seg_end_u16 && seg_end_byte == bytes.len()) {
            line_start_byte = seg_start_byte;
            line_start_u16 = seg_start_u16;
            line_end_byte = seg_end_byte;
            line_end_u16 = seg_end_u16;
            break;
        }
    }

    let raw_line = text[line_start_byte..line_end_byte].trim_end_matches(['\r', '\n']);
    let rest = raw_line.strip_prefix('@')?;
    let space_idx = rest.find(char::is_whitespace)?;
    let handle = rest[..space_idx]
        .trim_matches(|c| matches!(c, '.' | ',' | ':' | ';' | '!' | '?'))
        .to_lowercase();
    if handle != target {
        return None;
    }
    let instruction = rest[space_idx..].trim();
    if instruction.is_empty() {
        return None;
    }

    let prefix = &text[..line_start_byte];
    let after_context = prefix
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();

    Some(DocPersonaMention {
        instruction: instruction.to_string(),
        after_context,
        line_location: line_start_u16,
        line_length: line_end_u16 - line_start_u16,
    })
}

pub fn sanitized_file_name(title: &str, ext: &str) -> String {
    let bad_re = Regex::new(r#"[\\/:*?"<>|\x00-\x1f]+"#).unwrap();
    let ws_re = Regex::new(r"\s+").unwrap();
    let step1 = bad_re.replace_all(title, " ");
    let step2 = ws_re.replace_all(&step1, " ");
    let cleaned = step2.trim();
    let stem: String = if cleaned.is_empty() {
        "document".to_string()
    } else {
        cleaned.chars().take(120).collect()
    };
    format!("{stem}.{ext}")
}

// MARK: - HTML & DOCX Export

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

struct InlineToken {
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

fn parse_inline_tokens(input: &str) -> Vec<InlineToken> {
    let re = Regex::new(
        r"\[([^\]]+)\]\(([^)\s]+)\)|`([^`]+)`|\*\*([^*]+)\*\*|__([^_]+)__|~~([^~]+)~~|\*([^*]+)\*|_([^_]+)_",
    )
    .unwrap();
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for caps in re.captures_iter(input) {
        let full = caps.get(0).unwrap();
        if full.start() > cursor {
            out.push(InlineToken {
                text: input[cursor..full.start()].to_string(),
                bold: false,
                italic: false,
                strike: false,
                code: false,
                link: None,
            });
        }
        if let (Some(t), Some(u)) = (caps.get(1), caps.get(2)) {
            out.push(InlineToken {
                text: t.as_str().to_string(),
                bold: false,
                italic: false,
                strike: false,
                code: false,
                link: Some(u.as_str().to_string()),
            });
        } else if let Some(c) = caps.get(3) {
            out.push(InlineToken {
                text: c.as_str().to_string(),
                bold: false,
                italic: false,
                strike: false,
                code: true,
                link: None,
            });
        } else if let Some(b) = caps.get(4).or_else(|| caps.get(5)) {
            out.push(InlineToken {
                text: b.as_str().to_string(),
                bold: true,
                italic: false,
                strike: false,
                code: false,
                link: None,
            });
        } else if let Some(st) = caps.get(6) {
            out.push(InlineToken {
                text: st.as_str().to_string(),
                bold: false,
                italic: false,
                strike: true,
                code: false,
                link: None,
            });
        } else if let Some(it) = caps.get(7).or_else(|| caps.get(8)) {
            out.push(InlineToken {
                text: it.as_str().to_string(),
                bold: false,
                italic: true,
                strike: false,
                code: false,
                link: None,
            });
        }
        cursor = full.end();
    }
    if cursor < input.len() {
        out.push(InlineToken {
            text: input[cursor..].to_string(),
            bold: false,
            italic: false,
            strike: false,
            code: false,
            link: None,
        });
    }
    out
}

fn inline_html(input: &str) -> String {
    let mut out = String::new();
    for tok in parse_inline_tokens(input) {
        let mut s = escape_xml(&tok.text);
        if tok.code {
            s = format!("<code>{s}</code>");
        }
        if tok.bold {
            s = format!("<strong>{s}</strong>");
        }
        if tok.italic {
            s = format!("<em>{s}</em>");
        }
        if tok.strike {
            s = format!("<del>{s}</del>");
        }
        if let Some(href) = tok.link {
            s = format!("<a href=\"{}\">{s}</a>", escape_xml(&href));
        }
        out.push_str(&s);
    }
    out
}

fn is_ordered_list_block(blk: &str) -> bool {
    let Some(first) = blk.split('\n').next().map(str::trim) else {
        return false;
    };
    let bytes = first.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    idx > 0
        && idx < bytes.len()
        && (bytes[idx] == b'.' || bytes[idx] == b')')
        && idx + 1 < bytes.len()
        && bytes[idx + 1] == b' '
}

fn is_bullet_list_block(blk: &str) -> bool {
    let Some(first) = blk.split('\n').next().map(str::trim) else {
        return false;
    };
    first.starts_with("- ") || first.starts_with("* ") || first.starts_with("+ ")
}

struct ListItemParsed {
    indent: usize,
    text: String,
    checked: Option<bool>,
}

fn list_items(blk: &str) -> Vec<ListItemParsed> {
    let ord_re = Regex::new(r"^\d+[.)]\s+").unwrap();
    let mut out = Vec::new();
    for raw in blk.split('\n') {
        let indent: usize = raw
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .map(|c| if c == '\t' { 2 } else { 1 })
            .sum();
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let mut content = if let Some(r) = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
        {
            r.to_string()
        } else {
            ord_re.replace(t, "").into_owned()
        };
        let mut checked = None;
        if let Some(r) = content
            .strip_prefix("[x] ")
            .or_else(|| content.strip_prefix("[X] "))
        {
            checked = Some(true);
            content = r.to_string();
        } else if let Some(r) = content.strip_prefix("[ ] ") {
            checked = Some(false);
            content = r.to_string();
        }
        out.push(ListItemParsed {
            indent,
            text: content,
            checked,
        });
    }
    out
}

fn is_pipe_table(blk: &str) -> bool {
    let lines: Vec<&str> = blk.split('\n').map(str::trim).collect();
    if lines.len() < 2 || !lines[0].contains('|') || !lines[1].contains('|') {
        return false;
    }
    let sep: String = lines[1].chars().filter(|&c| c != '|' && c != ' ').collect();
    !sep.is_empty() && sep.chars().all(|c| c == '-' || c == ':')
}

fn parse_table_rows(blk: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = blk
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let mut rows = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx == 1 {
            continue;
        }
        let mut s = *line;
        if let Some(r) = s.strip_prefix('|') {
            s = r;
        }
        if let Some(r) = s.strip_suffix('|') {
            s = r;
        }
        rows.push(s.split('|').map(|c| c.trim().to_string()).collect());
    }
    rows
}

fn render_table_html(blk: &str) -> String {
    let rows = parse_table_rows(blk);
    if rows.is_empty() {
        return String::new();
    }
    let mut html = String::from("<table><thead><tr>");
    for cell in &rows[0] {
        html.push_str(&format!("<th>{}</th>", inline_html(cell)));
    }
    html.push_str("</tr></thead><tbody>");
    for row in rows.iter().skip(1) {
        html.push_str("<tr>");
        for cell in row {
            html.push_str(&format!("<td>{}</td>", inline_html(cell)));
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    html
}

pub fn render_html(markdown: &str, title: &str) -> String {
    let quote_prefix_re = Regex::new(r"^\s*>\s?").unwrap();
    let mut body_parts: Vec<String> = Vec::new();
    for blk in split_markdown_blocks(markdown) {
        let trimmed = blk.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let mut lines: Vec<&str> = blk.split('\n').collect();
            if !lines.is_empty() {
                lines.remove(0);
            }
            if let Some(&last) = lines.last()
                && (last.trim().starts_with("```") || last.trim().starts_with("~~~"))
            {
                lines.pop();
            }
            body_parts.push(format!(
                "<pre><code>{}</code></pre>",
                escape_xml(&lines.join("\n"))
            ));
        } else if trimmed.starts_with('#') {
            let level = trimmed.bytes().take_while(|&b| b == b'#').count().min(6);
            let text = trimmed[level..].trim();
            body_parts.push(format!("<h{level}>{}</h{level}>", inline_html(text)));
        } else if is_hr(trimmed) {
            body_parts.push("<hr/>".to_string());
        } else if trimmed.starts_with('>') {
            let inner = blk
                .split('\n')
                .map(|l| quote_prefix_re.replace(l, "").into_owned())
                .collect::<Vec<_>>()
                .join("<br/>");
            body_parts.push(format!(
                "<blockquote><p>{}</p></blockquote>",
                inline_html(&inner)
            ));
        } else if is_pipe_table(&blk) {
            body_parts.push(render_table_html(&blk));
        } else if is_ordered_list_block(&blk) {
            let items: String = list_items(&blk)
                .iter()
                .map(|it| format!("<li>{}</li>", inline_html(&it.text)))
                .collect();
            body_parts.push(format!("<ol>{items}</ol>"));
        } else if is_bullet_list_block(&blk) {
            let items: String = list_items(&blk)
                .iter()
                .map(|it| {
                    if let Some(checked) = it.checked {
                        let box_ent = if checked { "&#9745;" } else { "&#9744;" };
                        format!("<li>{box_ent} {}</li>", inline_html(&it.text))
                    } else {
                        format!("<li>{}</li>", inline_html(&it.text))
                    }
                })
                .collect();
            body_parts.push(format!("<ul>{items}</ul>"));
        } else {
            let text = blk
                .split('\n')
                .map(inline_html)
                .collect::<Vec<_>>()
                .join("<br/>");
            body_parts.push(format!("<p>{text}</p>"));
        }
    }

    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>\nbody {{ font-family: -apple-system, BlinkMacSystemFont, \"Helvetica Neue\", sans-serif; color: #1a1a1f; line-height: 1.6; max-width: 720px; margin: 32px auto; padding: 0 24px; font-size: 14px; }}\nh1, h2, h3, h4, h5, h6 {{ margin: 1.2em 0 0.45em; line-height: 1.25; }}\nh1 {{ font-size: 26px; }} h2 {{ font-size: 20px; }} h3 {{ font-size: 16px; }}\np {{ margin: 0.6em 0; }}\npre {{ background: #f4f5f7; padding: 12px 14px; border-radius: 6px; overflow-x: auto; font-family: Menlo, monospace; font-size: 12px; }}\ncode {{ background: #f4f5f7; padding: 1px 4px; border-radius: 4px; font-family: Menlo, monospace; font-size: 0.92em; }}\npre code {{ background: none; padding: 0; }}\nblockquote {{ border-left: 3px solid #d0d4dc; margin: 0.8em 0; padding: 2px 14px; color: #525866; }}\ntable {{ border-collapse: collapse; width: 100%; margin: 1em 0; }}\nth, td {{ border: 1px solid #d8dce4; padding: 6px 10px; text-align: left; }}\nth {{ background: #f4f5f7; font-weight: 600; }}\nhr {{ border: none; border-top: 1px solid #d8dce4; margin: 1.4em 0; }}\n</style>\n</head>\n<body>\n{}\n</body>\n</html>",
        escape_xml(title),
        body_parts.join("\n")
    )
}

fn build_run_props(bold: bool, italic: bool, strike: bool, code: bool, is_link: bool) -> String {
    let mut props = String::new();
    if bold {
        props.push_str("<w:b/>");
    }
    if italic {
        props.push_str("<w:i/>");
    }
    if strike {
        props.push_str("<w:strike/>");
    }
    if code {
        props.push_str("<w:rFonts w:ascii=\"Menlo\" w:hAnsi=\"Menlo\"/>");
    }
    if is_link {
        props.push_str("<w:color w:val=\"2563EB\"/><w:u w:val=\"single\"/>");
    }
    if props.is_empty() {
        String::new()
    } else {
        format!("<w:rPr>{props}</w:rPr>")
    }
}

pub fn export_docx_bytes(markdown: &str, title: &str) -> Vec<u8> {
    let quote_prefix_re = Regex::new(r"^\s*>\s?").unwrap();
    let mut rels: Vec<(String, String)> = Vec::new();
    let mut next_rel_id = 3usize;
    let mut body_xml = String::new();
    let mut list_num_id = 0usize;
    let mut ordered_list_num_ids: Vec<usize> = Vec::new();

    let mut runs_xml = |text: &str, force_code: bool| -> String {
        let tokens = parse_inline_tokens(text);
        if tokens.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for tok in tokens {
            let r_pr = build_run_props(
                tok.bold,
                tok.italic,
                tok.strike,
                tok.code || force_code,
                tok.link.is_some(),
            );
            let r_xml = format!(
                "<w:r>{r_pr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                escape_xml(&tok.text)
            );
            if let Some(href) = tok.link.filter(|h| !h.is_empty()) {
                let rid = format!("rId{next_rel_id}");
                next_rel_id += 1;
                rels.push((rid.clone(), href));
                out.push_str(&format!(
                    "<w:hyperlink r:id=\"{rid}\">{r_xml}</w:hyperlink>"
                ));
            } else {
                out.push_str(&r_xml);
            }
        }
        out
    };

    for blk in split_markdown_blocks(markdown) {
        let trimmed = blk.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let mut lines: Vec<&str> = blk.split('\n').collect();
            if !lines.is_empty() {
                lines.remove(0);
            }
            if let Some(&last) = lines.last()
                && (last.trim().starts_with("```") || last.trim().starts_with("~~~"))
            {
                lines.pop();
            }
            let run_lines: String = lines
                .iter()
                .enumerate()
                .map(|(idx, line)| {
                    let br = if idx > 0 { "<w:br/>" } else { "" };
                    format!("{br}<w:t xml:space=\"preserve\">{}</w:t>", escape_xml(line))
                })
                .collect();
            body_xml.push_str(&format!(
                "<w:p><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F3F3F3\"/><w:ind w:left=\"200\" w:right=\"200\"/><w:spacing w:before=\"80\" w:after=\"120\"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"Menlo\" w:hAnsi=\"Menlo\"/><w:sz w:val=\"20\"/></w:rPr>{run_lines}</w:r></w:p>"
            ));
        } else if trimmed.starts_with('#') {
            let level = trimmed.bytes().take_while(|&b| b == b'#').count().min(6);
            let text = trimmed[level..].trim();
            body_xml.push_str(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Heading{level}\"/></w:pPr>{}</w:p>",
                runs_xml(text, false)
            ));
        } else if is_hr(trimmed) {
            body_xml.push_str("<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"CCCCCC\"/></w:pBdr><w:spacing w:before=\"120\" w:after=\"120\"/></w:pPr></w:p>");
        } else if trimmed.starts_with('>') {
            for raw in blk.split('\n') {
                let line = quote_prefix_re.replace(raw, "");
                if !line.trim().is_empty() {
                    body_xml.push_str(&format!(
                        "<w:p><w:pPr><w:ind w:left=\"360\"/><w:pBdr><w:left w:val=\"single\" w:sz=\"12\" w:space=\"8\" w:color=\"CCCCCC\"/></w:pBdr><w:spacing w:after=\"80\"/></w:pPr>{}</w:p>",
                        runs_xml(&line, false)
                    ));
                }
            }
        } else if is_pipe_table(&blk) {
            let rows = parse_table_rows(&blk);
            if !rows.is_empty() {
                body_xml.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders><w:top w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/><w:bottom w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/><w:left w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/><w:right w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/><w:insideH w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/><w:insideV w:val=\"single\" w:sz=\"4\" w:color=\"D1D5DB\"/></w:tblBorders></w:tblPr>");
                for (row_idx, row) in rows.iter().enumerate() {
                    body_xml.push_str("<w:tr>");
                    for cell in row {
                        let shading = if row_idx == 0 {
                            "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F3F3F3\"/>"
                        } else {
                            ""
                        };
                        let cell_content = if row_idx == 0 && !cell.is_empty() {
                            format!(
                                "<w:r><w:rPr><w:b/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                                escape_xml(&strip_inline_markdown(cell))
                            )
                        } else {
                            runs_xml(cell, false)
                        };
                        body_xml.push_str(&format!(
                            "<w:tc><w:tcPr>{shading}</w:tcPr><w:p>{cell_content}</w:p></w:tc>"
                        ));
                    }
                    body_xml.push_str("</w:tr>");
                }
                body_xml.push_str("</w:tbl>");
            }
        } else if is_ordered_list_block(&blk) {
            list_num_id += 1;
            let num_id = 10 + list_num_id;
            ordered_list_num_ids.push(num_id);
            for item in list_items(&blk) {
                let ilvl = (item.indent / 2).min(5);
                body_xml.push_str(&format!(
                    "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{ilvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr></w:pPr>{}</w:p>",
                    runs_xml(&item.text, false)
                ));
            }
        } else if is_bullet_list_block(&blk) {
            for item in list_items(&blk) {
                let ilvl = (item.indent / 2).min(5);
                if let Some(checked) = item.checked {
                    let prefix = if checked { "☑ " } else { "☐ " };
                    body_xml.push_str(&format!(
                        "<w:p><w:pPr><w:ind w:left=\"{}\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{prefix}</w:t></w:r>{}</w:p>",
                        360 * (ilvl + 1),
                        runs_xml(&item.text, false)
                    ));
                } else {
                    body_xml.push_str(&format!(
                        "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{ilvl}\"/><w:numId w:val=\"1\"/></w:numPr></w:pPr>{}</w:p>",
                        runs_xml(&item.text, false)
                    ));
                }
            }
        } else {
            let joined = blk.split('\n').collect::<Vec<_>>().join(" ");
            body_xml.push_str(&format!(
                "<w:p><w:pPr><w:spacing w:after=\"120\"/></w:pPr>{}</w:p>",
                runs_xml(&joined, false)
            ));
        }
    }

    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\n<w:body>\n{body_xml}\n<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\"/></w:sectPr>\n</w:body>\n</w:document>"
    );

    let rel_entries: String = rels
        .iter()
        .map(|(id, url)| {
            format!(
                "<Relationship Id=\"{id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
                escape_xml(url)
            )
        })
        .collect();
    let document_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\n<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>\n{rel_entries}\n</Relationships>"
    );
    let root_rels_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\n<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\n</Relationships>";
    let content_types_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n<Default Extension=\"xml\" ContentType=\"application/xml\"/>\n<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n<Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\n<Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/>\n<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>\n</Types>";
    let core_props_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n<dc:title>{}</dc:title>\n<dc:creator>Vesper</dc:creator>\n</cp:coreProperties>",
        escape_xml(title)
    );
    let styles_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\"/><w:sz w:val=\"22\"/></w:rPr></w:rPrDefault></w:docDefaults>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading1\"><w:name w:val=\"heading 1\"/><w:pPr><w:spacing w:before=\"240\" w:after=\"120\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"40\"/></w:rPr></w:style>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading2\"><w:name w:val=\"heading 2\"/><w:pPr><w:spacing w:before=\"200\" w:after=\"100\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"32\"/></w:rPr></w:style>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading3\"><w:name w:val=\"heading 3\"/><w:pPr><w:spacing w:before=\"160\" w:after=\"80\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"26\"/></w:rPr></w:style>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading4\"><w:name w:val=\"heading 4\"/><w:pPr><w:spacing w:before=\"140\" w:after=\"60\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"24\"/></w:rPr></w:style>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading5\"><w:name w:val=\"heading 5\"/><w:rPr><w:b/><w:sz w:val=\"22\"/></w:rPr></w:style>\n<w:style w:type=\"paragraph\" w:styleId=\"Heading6\"><w:name w:val=\"heading 6\"/><w:rPr><w:b/><w:sz w:val=\"20\"/></w:rPr></w:style>\n</w:styles>";

    let bullet_levels: String = (0..6)
        .map(|lvl| {
            format!(
                "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/><w:lvlText w:val=\"•\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"180\"/></w:pPr></w:lvl>",
                (lvl + 1) * 360
            )
        })
        .collect();
    let decimal_levels: String = (0..6)
        .map(|lvl| {
            format!(
                "<w:lvl w:ilvl=\"{lvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"decimal\"/><w:lvlText w:val=\"%{}.\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{}\" w:hanging=\"180\"/></w:pPr></w:lvl>",
                lvl + 1,
                (lvl + 1) * 360
            )
        })
        .collect();
    let ordered_nums: String = ordered_list_num_ids
        .iter()
        .map(|num_id| format!("<w:num w:numId=\"{num_id}\"><w:abstractNumId w:val=\"2\"/></w:num>"))
        .collect();
    let numbering_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n<w:abstractNum w:abstractNumId=\"1\">{bullet_levels}</w:abstractNum>\n<w:abstractNum w:abstractNumId=\"2\">{decimal_levels}</w:abstractNum>\n<w:num w:numId=\"1\"><w:abstractNumId w:val=\"1\"/></w:num>\n{ordered_nums}\n</w:numbering>"
    );

    let entries = [
        ("[Content_Types].xml", content_types_xml.as_bytes()),
        ("_rels/.rels", root_rels_xml.as_bytes()),
        ("docProps/core.xml", core_props_xml.as_bytes()),
        ("word/document.xml", document_xml.as_bytes()),
        ("word/_rels/document.xml.rels", document_rels_xml.as_bytes()),
        ("word/styles.xml", styles_xml.as_bytes()),
        ("word/numbering.xml", numbering_xml.as_bytes()),
    ];
    let zip_entries: Vec<ZipEntryBytes> = entries
        .into_iter()
        .map(|(path, bytes)| ZipEntryBytes {
            path: path.to_string(),
            raw: bytes.to_vec(),
            deflated: None,
        })
        .collect();
    build_zip(&zip_entries)
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewBaseInput {
    versions: Vec<VersionInput>,
    #[serde(default)]
    reviewed_seq: i64,
}

#[derive(Debug, Deserialize)]
struct MarkdownInput {
    markdown: String,
}

#[derive(Debug, Deserialize)]
struct DiffBaseHeadInput {
    base: String,
    head: String,
}

#[derive(Debug, Deserialize)]
struct ResolveReviewInput {
    segments: Vec<ReviewSegment>,
    decisions: HashMap<i64, String>,
}

#[derive(Debug, Deserialize)]
struct ReviewNoteInput {
    segments: Vec<ReviewSegment>,
    decisions: HashMap<i64, String>,
    persona: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocateQuoteInput {
    markdown: String,
    quote: String,
    #[serde(default)]
    near_utf16: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersonaMentionInput {
    text: String,
    cursor_utf16: i64,
    persona_name: String,
}

#[derive(Debug, Deserialize)]
struct FileNameInput {
    title: String,
    ext: String,
}

#[derive(Debug, Deserialize)]
struct RenderInput {
    markdown: String,
    title: String,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "doc.review_base" => {
            let input: ReviewBaseInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "seq": review_base(&input.versions, input.reviewed_seq)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.split_markdown_blocks" => {
            let input: MarkdownInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&split_markdown_blocks(&input.markdown))
                .map_err(|e| e.to_string())
        }
        "doc.review_segments" => {
            let input: DiffBaseHeadInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&review_segments(&input.base, &input.head))
                .map_err(|e| e.to_string())
        }
        "doc.resolve_review" => {
            let input: ResolveReviewInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "markdown": resolve_review(&input.segments, &input.decisions)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.review_note" => {
            let input: ReviewNoteInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "note": review_note(&input.segments, &input.decisions, &input.persona)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.outline_of" => {
            let input: MarkdownInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&outline_of(&input.markdown)).map_err(|e| e.to_string())
        }
        "doc.strip_inline_markdown" => {
            let input: MarkdownInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "text": strip_inline_markdown(&input.markdown)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.locate_quote" => {
            let input: LocateQuoteInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&locate_quote(
                &input.markdown,
                &input.quote,
                input.near_utf16,
            ))
            .map_err(|e| e.to_string())
        }
        "doc.detect_persona_mention" => {
            let input: PersonaMentionInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&detect_persona_mention(
                &input.text,
                input.cursor_utf16,
                &input.persona_name,
            ))
            .map_err(|e| e.to_string())
        }
        "doc.sanitized_file_name" => {
            let input: FileNameInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "fileName": sanitized_file_name(&input.title, &input.ext)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.render_html" => {
            let input: RenderInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "html": render_html(&input.markdown, &input.title)
            }))
            .map_err(|e| e.to_string())
        }
        "doc.export_docx" => {
            let input: RenderInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let bytes = export_docx_bytes(&input.markdown, &input.title);
            serde_json::to_string(&serde_json::json!({
                "docxBase64": base64_encode(&bytes)
            }))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown doc op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_segments_resolution_and_note() {
        let base = "# Title\n\nFirst paragraph.\n\nSecond paragraph.";
        let head = "# Title\n\nRewritten first.\n\nSecond paragraph.\n\nAdded closing.";
        let segs = review_segments(base, head);
        let changes: Vec<i64> = segs
            .iter()
            .filter_map(|s| match s {
                ReviewSegment::Change { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(changes, vec![0, 1]);

        let mut decisions = HashMap::new();
        decisions.insert(0, "reject".to_string());
        decisions.insert(1, "accept".to_string());
        let resolved = resolve_review(&segs, &decisions);
        assert!(resolved.contains("First paragraph."));
        assert!(!resolved.contains("Rewritten first."));
        assert!(resolved.contains("Added closing."));
        assert_eq!(
            review_note(&segs, &decisions, "Judy"),
            "Kept 1 of Judy's 2 changes, rejected 1"
        );
    }

    #[test]
    fn outline_quote_mention_and_docx_export() {
        let md = "# Intro\n\nBody text\n\n## **Details** [link](https://example.com)\n\n### Deep";
        let outline = outline_of(md);
        assert_eq!(outline.len(), 3);
        assert_eq!(outline[1].text, "Details link");

        let qmd = "Hello **bold world** and *italic* text.";
        let range = locate_quote(qmd, "bold world and italic", 0).unwrap();
        assert!(range.end > range.start);

        let mention_md = "Opening paragraph.\n@Judy tighten this section";
        let mention = detect_persona_mention(
            mention_md,
            mention_md.encode_utf16().count() as i64,
            "Judy Alvarez",
        )
        .unwrap();
        assert_eq!(mention.instruction, "tighten this section");
        assert_eq!(mention.after_context, "Opening paragraph.");

        let docx = export_docx_bytes(
            "# Quarterly Plan\n\nSummary with **bold**, *italic*, `code`, and [link](https://example.com).\n\n- First item\n- [x] Done task\n\n| Metric | Value |\n| --- | --- |\n| Latency | 12ms |",
            "Quarterly Plan",
        );
        assert!(docx.len() > 200);
        assert_eq!(&docx[0..4], &[0x50, 0x4B, 0x03, 0x04]);
        let ascii = String::from_utf8_lossy(&docx);
        assert!(ascii.contains("[Content_Types].xml"));
        assert!(ascii.contains("word/document.xml"));
        assert!(ascii.contains("word/styles.xml"));
        assert!(ascii.contains("word/numbering.xml"));
    }
}
