//! Print document builder logic: splitting Knowledge/Artifact bodies into print segments
//! (markdown, callouts, embeds), stripping duplicate leading headings & Obsidian block IDs,
//! formatting properties & query tables, and validating printable image URLs.

use std::collections::HashMap;

use regex::Regex;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KlCalloutTone {
    Note,
    Tip,
    Warning,
    Danger,
    Quote,
}

pub fn callout_tone(raw_type: &str) -> KlCalloutTone {
    match raw_type.trim().to_lowercase().as_str() {
        "tip" | "hint" | "important" | "success" | "check" | "done" => KlCalloutTone::Tip,
        "warning" | "caution" | "attention" | "question" | "help" | "faq" => KlCalloutTone::Warning,
        "danger" | "error" | "fail" | "failure" | "missing" | "bug" => KlCalloutTone::Danger,
        "quote" | "cite" => KlCalloutTone::Quote,
        _ => KlCalloutTone::Note,
    }
}

/// Replaces `[[target|label]]` with `label` and `[[folder/Page]]` with `Page`.
pub fn strip_wiki_brackets(text: &str) -> String {
    if !text.contains("[[") {
        return text.to_string();
    }
    let Ok(re) = Regex::new(r"\[\[([^\]\n]+)\]\]") else {
        return text.to_string();
    };
    re.replace_all(text, |caps: &regex::Captures| {
        let inner = &caps[1];
        if let Some((_, label)) = inner.split_once('|') {
            label.trim().to_string()
        } else {
            let target = inner.split('#').next().unwrap_or(inner);
            let base = target.rsplit('/').next().unwrap_or(target);
            base.trim().to_string()
        }
    })
    .into_owned()
}

pub fn format_property_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(d) = n.as_f64() {
                if d.fract() == 0.0 {
                    format!("{}", d as i64)
                } else {
                    format!("{d}")
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => strip_wiki_brackets(s),
        Value::Array(arr) => arr
            .iter()
            .map(format_property_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// Drops a leading `# Title` line when it repeats the document's own title header.
pub fn strip_duplicate_leading_heading(md: &str, title: &str) -> String {
    let normalized_title = title.trim().to_lowercase();
    if normalized_title.is_empty() {
        return md.to_string();
    }
    let normalized = md.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut first = 0usize;
    while first < lines.len() && lines[first].trim().is_empty() {
        first += 1;
    }
    if first >= lines.len() {
        return md.to_string();
    }
    let trimmed = lines[first].trim();
    let Some(after_hash) = trimmed.strip_prefix('#') else {
        return md.to_string();
    };
    if !after_hash.starts_with(' ') && !after_hash.starts_with('\t') {
        return md.to_string();
    }
    let heading = after_hash
        .trim()
        .trim_end_matches('#')
        .trim()
        .to_lowercase();
    if heading != normalized_title {
        return md.to_string();
    }
    let mut next = first + 1;
    while next < lines.len() && lines[next].trim().is_empty() {
        next += 1;
    }
    lines[next..].join("\n")
}

fn opening_fence(line: &str) -> Option<String> {
    let spaces = line.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return None;
    }
    let trimmed = &line[spaces..];
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run_len = trimmed.chars().take_while(|&c| c == ch).count();
    if run_len >= 3 {
        Some(std::iter::repeat_n(ch, run_len).collect())
    } else {
        None
    }
}

fn is_closing_fence(line: &str, fence: &str) -> bool {
    let Some(ch) = fence.chars().next() else {
        return false;
    };
    let trimmed = line.trim();
    trimmed.len() >= fence.len() && trimmed.chars().all(|c| c == ch)
}

/// Masks backtick-delimited inline code spans with `_` of equal byte length so regexes skip them.
fn mask_inline_code(line: &str) -> String {
    if !line.contains('`') {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            let mut ticks = 0;
            while i < bytes.len() && bytes[i] == b'`' {
                ticks += 1;
                i += 1;
            }
            // Find matching closing run of exact length `ticks` on the same line
            let mut search = i;
            let mut found_end: Option<usize> = None;
            while search < bytes.len() {
                if bytes[search] == b'`' {
                    let close_start = search;
                    while search < bytes.len() && bytes[search] == b'`' {
                        search += 1;
                    }
                    if search - close_start == ticks {
                        found_end = Some(search);
                        break;
                    }
                } else {
                    search += 1;
                }
            }
            if let Some(end) = found_end {
                let span_len = end - start;
                for _ in 0..span_len {
                    out.push('_');
                }
                i = end;
            } else {
                out.push_str(&line[start..i]);
            }
        } else if let Some(ch) = line[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Strips Obsidian `^block-id` suffixes outside fenced code blocks and inline code spans.
pub fn strip_obsidian_block_ids(md: &str) -> String {
    let normalized = md.replace("\r\n", "\n").replace('\r', "\n");
    let Ok(block_id_re) = Regex::new(r"\s+\^[A-Za-z0-9-]+\s*$") else {
        return normalized;
    };
    let mut fence = String::new();
    let out_lines: Vec<String> = normalized
        .split('\n')
        .map(|line| {
            if fence.is_empty() {
                if let Some(opened) = opening_fence(line) {
                    fence = opened;
                    return line.to_string();
                }
            } else {
                if is_closing_fence(line, &fence) {
                    fence.clear();
                }
                return line.to_string();
            }
            let masked = mask_inline_code(line);
            if let Some(m) = block_id_re.find(&masked) {
                line[..m.start()].to_string()
            } else {
                line.to_string()
            }
        })
        .collect();
    out_lines.join("\n")
}

pub fn embed_fallback_label(raw: &str) -> String {
    let mut inner = raw.trim();
    if let Some(rest) = inner.strip_prefix("![[") {
        inner = rest;
    }
    if let Some(rest) = inner.strip_suffix("]]") {
        inner = rest;
    }
    inner = inner.trim();
    if let Some((left, right)) = inner.split_once('|') {
        let display = right.trim();
        if !display.is_empty() {
            return display.to_string();
        }
        inner = left.trim();
    }
    let mut anchor: Option<&str> = None;
    if let Some((left, right)) = inner.split_once('#') {
        anchor = Some(right.trim());
        inner = left.trim();
    }
    let target = if let Some(rest) = inner.strip_prefix("attachment:") {
        if let Some((_, after)) = rest.split_once('/') {
            after
        } else if rest.is_empty() {
            "Attachment"
        } else {
            rest
        }
    } else if let Some(rest) = inner.strip_prefix("library:") {
        if let Some((_, after)) = rest.split_once('/') {
            after
        } else if rest.is_empty() {
            "Library item"
        } else {
            rest
        }
    } else if let Some(rest) = inner.strip_prefix("design:") {
        if rest.is_empty() { "Design" } else { rest }
    } else {
        inner
    };
    let base = target.rsplit('/').next().unwrap_or(target);
    if base.is_empty() {
        return anchor.unwrap_or("Attachment").to_string();
    }
    if let Some(a) = anchor.filter(|a| !a.is_empty()) {
        return format!("{base} › {a}");
    }
    base.to_string()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlPrintEmbedInput {
    pub embed_ref: String,
    pub kind: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum KlPrintSegment {
    Markdown {
        content: String,
    },
    Callout {
        callout_type: String,
        tone: KlCalloutTone,
        title: String,
        body: String,
    },
    Embed {
        raw: String,
        fallback_label: String,
        embed_index: Option<u32>,
    },
}

fn find_embed<'a>(
    raw: &str,
    embeds: &'a [KlPrintEmbedInput],
) -> Option<(usize, &'a KlPrintEmbedInput)> {
    if let Some((i, e)) = embeds.iter().enumerate().find(|(_, e)| e.embed_ref == raw) {
        return Some((i, e));
    }
    let target = raw.trim();
    embeds
        .iter()
        .enumerate()
        .find(|(_, e)| e.embed_ref.trim() == target)
}

fn rewrite_inline_embeds(line: &str, embeds: &[KlPrintEmbedInput]) -> String {
    if !line.contains("![[") {
        return line.to_string();
    }
    let masked = mask_inline_code(line);
    let Ok(re) = Regex::new(r"!\[\[([^\[\]\n]+?)\]\]") else {
        return line.to_string();
    };
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut matched = false;
    for m in re.find_iter(&masked) {
        matched = true;
        out.push_str(&line[cursor..m.start()]);
        let raw = &line[m.start()..m.end()];
        let embed = find_embed(raw, embeds).map(|(_, e)| e);
        let fallback = embed_fallback_label(raw);
        if let Some(e) = embed
            && e.available
            && let Some(url) = e.url.as_deref().filter(|u| !u.is_empty())
            && (e.kind == "image"
                || e.content_type
                    .as_deref()
                    .is_some_and(|ct| ct.starts_with("image/")))
        {
            let alt = e
                .title
                .as_deref()
                .unwrap_or(&fallback)
                .replace(['[', ']'], "");
            let safe_url = url
                .replace(' ', "%20")
                .replace('(', "%28")
                .replace(')', "%29");
            out.push_str(&format!("![{alt}]({safe_url})"));
        } else {
            out.push_str(embed.and_then(|e| e.title.as_deref()).unwrap_or(&fallback));
        }
        cursor = m.end();
    }
    if !matched {
        return line.to_string();
    }
    out.push_str(&line[cursor..]);
    out
}

pub fn prepare_knowledge_print(
    body: &str,
    title: &str,
    embeds: &[KlPrintEmbedInput],
    strip_title: bool,
) -> Vec<KlPrintSegment> {
    let without_title = if strip_title {
        strip_duplicate_leading_heading(body, title)
    } else {
        body.to_string()
    };
    let cleaned = strip_obsidian_block_ids(&without_title);
    let normalized = cleaned.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let mut segments: Vec<KlPrintSegment> = Vec::new();
    let mut md_buffer: Vec<String> = Vec::new();
    let mut fence = String::new();

    let flush_markdown = |buf: &mut Vec<String>, segs: &mut Vec<KlPrintSegment>| {
        let joined = buf.join("\n");
        let content = joined.trim();
        if !content.is_empty() {
            segs.push(KlPrintSegment::Markdown {
                content: content.to_string(),
            });
        }
        buf.clear();
    };

    let callout_re = Regex::new(r"^ {0,3}>\s*\[!([A-Za-z-]+)\]([+-])?(?:\s+(.*))?$").ok();
    let quote_line_re = Regex::new(r"^ {0,3}>\s?").ok();
    let standalone_embed_re = Regex::new(r"^!\[\[([^\[\]\n]+?)\]\]$").ok();

    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        if !fence.is_empty() {
            md_buffer.push(line.to_string());
            if is_closing_fence(line, &fence) {
                fence.clear();
            }
            i += 1;
            continue;
        }
        if let Some(opened) = opening_fence(line) {
            fence = opened;
            md_buffer.push(line.to_string());
            i += 1;
            continue;
        }

        if let Some(caps) = callout_re.as_ref().and_then(|re| re.captures(line)) {
            flush_markdown(&mut md_buffer, &mut segments);
            let raw_type = &caps[1];
            let explicit_title = caps.get(3).map(|m| m.as_str().trim()).unwrap_or("");
            let callout_title = if explicit_title.is_empty() {
                let mut chars = raw_type.chars();
                match chars.next() {
                    Some(first) => {
                        format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase())
                    }
                    None => String::new(),
                }
            } else {
                explicit_title.to_string()
            };

            let mut body_lines: Vec<String> = Vec::new();
            let mut callout_fence = String::new();
            while i + 1 < lines.len() {
                let next = lines[i + 1];
                let Some(qm) = quote_line_re.as_ref().and_then(|re| re.find(next)) else {
                    break;
                };
                i += 1;
                let inner = &next[qm.end()..];
                if !callout_fence.is_empty() {
                    body_lines.push(inner.to_string());
                    if is_closing_fence(inner, &callout_fence) {
                        callout_fence.clear();
                    }
                } else if let Some(opened) = opening_fence(inner) {
                    callout_fence = opened;
                    body_lines.push(inner.to_string());
                } else {
                    body_lines.push(rewrite_inline_embeds(inner, embeds));
                }
            }
            segments.push(KlPrintSegment::Callout {
                callout_type: raw_type.to_lowercase(),
                tone: callout_tone(raw_type),
                title: callout_title,
                body: body_lines.join("\n").trim().to_string(),
            });
            i += 1;
            continue;
        }

        let trimmed = line.trim();
        if standalone_embed_re
            .as_ref()
            .is_some_and(|re| re.is_match(trimmed))
        {
            flush_markdown(&mut md_buffer, &mut segments);
            let embed_index = find_embed(trimmed, embeds).map(|(idx, _)| idx as u32);
            segments.push(KlPrintSegment::Embed {
                raw: trimmed.to_string(),
                fallback_label: embed_fallback_label(trimmed),
                embed_index,
            });
            i += 1;
            continue;
        }

        md_buffer.push(rewrite_inline_embeds(line, embeds));
        i += 1;
    }
    flush_markdown(&mut md_buffer, &mut segments);
    segments
}

pub fn visible_property_keys(keys: &[String]) -> Vec<String> {
    const HIDDEN: [&str; 4] = ["query", "zettel_id", "aliases", "title"];
    let mut out: Vec<String> = keys
        .iter()
        .filter(|k| !HIDDEN.contains(&k.as_str()) && !k.starts_with('_'))
        .cloned()
        .collect();
    out.sort_by_key(|a| a.to_lowercase());
    out
}

pub fn is_printable_image_url(url: &str) -> bool {
    let lower = url.trim().to_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || (lower.starts_with('/') && !lower.starts_with("//"))
        || lower.starts_with("data:image/")
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlPrintQueryRowInput {
    pub title: String,
    pub audience: String,
    pub properties_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlPrintQueryTable {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    #[uniffi(default = None)]
    pub footnote: Option<String>,
}

pub fn build_query_table(rows: &[KlPrintQueryRowInput], has_more: bool) -> KlPrintQueryTable {
    const EXCLUDED: [&str; 5] = ["tags", "aliases", "query", "zettel_id", "title"];
    let parsed_props: Vec<Map<String, Value>> = rows
        .iter()
        .map(|row| {
            serde_json::from_str::<Map<String, Value>>(&row.properties_json).unwrap_or_default()
        })
        .collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for props in &parsed_props {
        for key in props.keys() {
            if !EXCLUDED.contains(&key.as_str()) {
                *counts.entry(key.clone()).or_insert(0) += 1;
            }
        }
    }
    let mut col_entries: Vec<(String, usize)> = counts.into_iter().collect();
    col_entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let cols: Vec<String> = col_entries.into_iter().take(4).map(|(k, _)| k).collect();

    let out_rows: Vec<Vec<String>> = rows
        .iter()
        .zip(parsed_props.iter())
        .map(|(row, props)| {
            let mut cells = Vec::with_capacity(cols.len() + 3);
            cells.push(row.title.clone());
            for col in &cols {
                let val = props
                    .get(col)
                    .map(format_property_value)
                    .unwrap_or_default();
                cells.push(if val.is_empty() {
                    "—".to_string()
                } else {
                    val
                });
            }
            let tags = match props.get("tags") {
                Some(Value::Array(arr)) => arr
                    .iter()
                    .take(3)
                    .map(format_property_value)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("#{s}"))
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => String::new(),
            };
            cells.push(tags);
            let audience = match row.audience.as_str() {
                "shared" => "Shared",
                "agent" => "Agent",
                _ => "Private",
            };
            cells.push(audience.to_string());
            cells
        })
        .collect();

    let mut columns = Vec::with_capacity(cols.len() + 3);
    columns.push("Name".to_string());
    columns.extend(cols);
    columns.push("Tags".to_string());
    columns.push("Audience".to_string());

    KlPrintQueryTable {
        columns,
        rows: out_rows,
        footnote: if has_more {
            Some(format!("Showing the first {} pages.", rows.len()))
        } else {
            None
        },
    }
}

// MARK: - UniFFI Exports

#[uniffi::export]
pub fn kl_print_callout_tone(raw_type: String) -> KlCalloutTone {
    callout_tone(&raw_type)
}

#[uniffi::export]
pub fn kl_print_format_property_value(value_json: String) -> String {
    match serde_json::from_str::<Value>(&value_json) {
        Ok(v) => format_property_value(&v),
        Err(_) => String::new(),
    }
}

#[uniffi::export]
pub fn kl_print_strip_wiki_brackets(text: String) -> String {
    strip_wiki_brackets(&text)
}

#[uniffi::export]
pub fn kl_print_strip_duplicate_leading_heading(md: String, title: String) -> String {
    strip_duplicate_leading_heading(&md, &title)
}

#[uniffi::export]
pub fn kl_print_strip_obsidian_block_ids(md: String) -> String {
    strip_obsidian_block_ids(&md)
}

#[uniffi::export]
pub fn kl_print_embed_fallback_label(raw: String) -> String {
    embed_fallback_label(&raw)
}

#[uniffi::export]
pub fn kl_print_prepare_knowledge_print(
    body: String,
    title: String,
    embeds: Vec<KlPrintEmbedInput>,
    strip_title: bool,
) -> Vec<KlPrintSegment> {
    prepare_knowledge_print(&body, &title, &embeds, strip_title)
}

#[uniffi::export]
pub fn kl_print_visible_property_keys(keys: Vec<String>) -> Vec<String> {
    visible_property_keys(&keys)
}

#[uniffi::export]
pub fn kl_print_query_table(rows: Vec<KlPrintQueryRowInput>, has_more: bool) -> KlPrintQueryTable {
    build_query_table(&rows, has_more)
}

#[uniffi::export]
pub fn kl_print_is_printable_image_url(url: String) -> bool {
    is_printable_image_url(&url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_heading_block_ids_and_embed_labels() {
        assert_eq!(
            strip_duplicate_leading_heading(
                "\n# Project Plan ##\n\nBody text here.",
                "project plan"
            ),
            "Body text here."
        );
        assert_eq!(
            embed_fallback_label("![[library:11111111-2222-4333-8444-555555555555/Harbour map]]"),
            "Harbour map"
        );
        let stripped = strip_obsidian_block_ids(
            "Regular paragraph ^abc-123\nKeep `inline ^keep-1` literal ^drop-2\n```\nfenced ^keep-3\n```",
        );
        assert!(!stripped.contains("^abc-123"));
        assert!(stripped.contains("`inline ^keep-1`"));
        assert!(!stripped.contains("^drop-2"));
        assert!(stripped.contains("fenced ^keep-3"));
    }

    #[test]
    fn prepare_knowledge_print_extracts_callouts_and_embeds() {
        let body = "# Architecture\n\nIntro line with ![[attachment:abc/diagram.png]].\n\n> [!warning] Heads up\n> Watch out.\n\n![[Notes/Subpage]]";
        let embeds = vec![
            KlPrintEmbedInput {
                embed_ref: "![[attachment:abc/diagram.png]]".into(),
                kind: "image".into(),
                title: Some("Diagram".into()),
                url: Some("/api/v1/files/diagram.png".into()),
                content_type: Some("image/png".into()),
                available: true,
            },
            KlPrintEmbedInput {
                embed_ref: "![[Notes/Subpage]]".into(),
                kind: "page".into(),
                title: Some("Subpage".into()),
                url: None,
                content_type: None,
                available: true,
            },
        ];
        let segs = prepare_knowledge_print(body, "Architecture", &embeds, true);
        assert_eq!(segs.len(), 3);
        match &segs[0] {
            KlPrintSegment::Markdown { content } => {
                assert!(content.contains("![Diagram](/api/v1/files/diagram.png)"));
            }
            _ => panic!("expected markdown"),
        }
        match &segs[1] {
            KlPrintSegment::Callout { tone, title, .. } => {
                assert_eq!(*tone, KlCalloutTone::Warning);
                assert_eq!(title, "Heads up");
            }
            _ => panic!("expected callout"),
        }
        match &segs[2] {
            KlPrintSegment::Embed {
                fallback_label,
                embed_index,
                ..
            } => {
                assert_eq!(fallback_label, "Subpage");
                assert_eq!(*embed_index, Some(1));
            }
            _ => panic!("expected embed"),
        }
    }
}
