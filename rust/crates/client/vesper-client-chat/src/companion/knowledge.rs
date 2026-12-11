//! iOS Companion Knowledge tab, Reader, Wikilinks, Editing, Flashcards, and Library logic
//! (`CompanionKnowledgeLogic.swift`).

use std::collections::{HashMap, HashSet};

use super::share::is_http_url;
use super::time::{cmp_case_insensitive, parse_rfc3339_epoch_secs};

pub const INBOX_FOLDER: &str = "Inbox";
pub const WIKILINK_SCHEME: &str = "vesper-wikilink";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompKnowledgeRowInput {
    pub id: String,
    pub title: String,
    pub path: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompKnowledgeProperty {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompKnowledgeEmbedInput {
    pub embed_ref: String,
    pub is_image_embed: bool,
    pub title: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompKnowledgeReaderBlock {
    Markdown { text: String },
    Image { path: String, title: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompKnowledgeSaveResult {
    Saved,
    Suggested,
    NotApplied,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompDeckSummaryInput {
    pub name: String,
    pub total: i64,
    pub due: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompLibraryFilter {
    All,
    Images,
    Links,
    Videos,
    Audio,
    Files,
    Documents,
    Diagrams,
    Exports,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompLibraryItemInput {
    pub title: String,
    pub filename: String,
    pub site: Option<String>,
}

// MARK: - Pages

#[uniffi::export]
pub fn cc_comp_knowledge_is_inbox_capture(path: String) -> bool {
    path.starts_with("Inbox/")
}

#[uniffi::export]
pub fn cc_comp_knowledge_newest_first_indices(rows: Vec<CcCompKnowledgeRowInput>) -> Vec<i64> {
    let mut indexed: Vec<(usize, &CcCompKnowledgeRowInput, f64)> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                i,
                r,
                parse_rfc3339_epoch_secs(&r.updated_at).unwrap_or(f64::NEG_INFINITY),
            )
        })
        .collect();
    indexed.sort_by(|(_, lhs, l), (_, rhs, r)| {
        if l != r {
            return r.partial_cmp(l).unwrap_or(std::cmp::Ordering::Equal);
        }
        lhs.id.cmp(&rhs.id)
    });
    indexed.into_iter().map(|(i, _, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_knowledge_inbox_capture_indices(rows: Vec<CcCompKnowledgeRowInput>) -> Vec<i64> {
    let mut indexed: Vec<(usize, &CcCompKnowledgeRowInput, f64)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.path.starts_with("Inbox/"))
        .map(|(i, r)| {
            (
                i,
                r,
                parse_rfc3339_epoch_secs(&r.updated_at).unwrap_or(f64::NEG_INFINITY),
            )
        })
        .collect();
    indexed.sort_by(|(_, lhs, l), (_, rhs, r)| {
        if l != r {
            return r.partial_cmp(l).unwrap_or(std::cmp::Ordering::Equal);
        }
        lhs.id.cmp(&rhs.id)
    });
    indexed.into_iter().map(|(i, _, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_knowledge_recent_indices(
    rows: Vec<CcCompKnowledgeRowInput>,
    limit: i64,
) -> Vec<i64> {
    if limit <= 0 {
        return vec![];
    }
    let mut indexed: Vec<(usize, &CcCompKnowledgeRowInput, f64)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.path.starts_with("Inbox/"))
        .map(|(i, r)| {
            (
                i,
                r,
                parse_rfc3339_epoch_secs(&r.updated_at).unwrap_or(f64::NEG_INFINITY),
            )
        })
        .collect();
    indexed.sort_by(|(_, lhs, l), (_, rhs, r)| {
        if l != r {
            return r.partial_cmp(l).unwrap_or(std::cmp::Ordering::Equal);
        }
        lhs.id.cmp(&rhs.id)
    });
    indexed
        .into_iter()
        .take(limit as usize)
        .map(|(i, _, _)| i as i64)
        .collect()
}

#[uniffi::export]
pub fn cc_comp_knowledge_file_targets(folder_paths: Vec<String>) -> Vec<String> {
    let mut filtered: Vec<String> = folder_paths
        .into_iter()
        .filter(|p| p != INBOX_FOLDER && !p.starts_with("Inbox/"))
        .collect();
    filtered.sort_by(|a, b| cmp_case_insensitive(a, b));
    filtered
}

#[uniffi::export]
pub fn cc_comp_knowledge_file_folder(raw: String) -> Option<String> {
    let folder = raw
        .trim()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if folder.is_empty() || folder == INBOX_FOLDER || folder.starts_with("Inbox/") {
        None
    } else {
        Some(folder)
    }
}

#[uniffi::export]
pub fn cc_comp_knowledge_format_properties_json(
    properties_json: String,
) -> Vec<CcCompKnowledgeProperty> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(&properties_json) else {
        return vec![];
    };
    let mut out: Vec<CcCompKnowledgeProperty> = map
        .into_iter()
        .filter(|(k, _)| k != "tags" && k != "zettel_id")
        .filter_map(|(k, v)| {
            let text = display_json_value(&v);
            if text.is_empty() {
                None
            } else {
                Some(CcCompKnowledgeProperty {
                    key: k,
                    value: text,
                })
            }
        })
        .collect();
    out.sort_by(|a, b| cmp_case_insensitive(&a.key, &b.key));
    out
}

fn display_json_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => if *b { "Yes" } else { "No" }.to_string(),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if f == f.round() && f.abs() < 1e15 {
                    (f as i64).to_string()
                } else {
                    f.to_string()
                }
            } else {
                n.to_string()
            }
        }
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(display_json_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        serde_json::Value::Object(fields) => {
            if fields.is_empty() {
                String::new()
            } else {
                "{…}".to_string()
            }
        }
    }
}

// MARK: - Reader

#[uniffi::export]
pub fn cc_comp_knowledge_reader_blocks(
    markdown: String,
    embeds: Vec<CcCompKnowledgeEmbedInput>,
) -> Vec<CcCompKnowledgeReaderBlock> {
    let mut images: HashMap<&str, (&str, &str)> = HashMap::new();
    for embed in &embeds {
        if !embed.is_image_embed {
            continue;
        }
        let svg = embed
            .content_type
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("svg")
            || embed.embed_ref.to_ascii_lowercase().contains(".svg");
        if !svg
            && let Some(url) = embed.url.as_deref()
            && url.starts_with("/api/")
        {
            images.insert(
                embed.embed_ref.as_str(),
                (url, embed.title.as_deref().unwrap_or("")),
            );
        }
    }

    let mut blocks = Vec::new();
    let mut buffer: Vec<&str> = Vec::new();
    let mut in_fence = false;

    let flush = |buf: &mut Vec<&str>, out: &mut Vec<CcCompKnowledgeReaderBlock>| {
        let text = buf.join("\n");
        if !text.trim().is_empty() {
            out.push(CcCompKnowledgeReaderBlock::Markdown { text });
        }
        buf.clear();
    };

    for line in markdown.split('\n') {
        let trimmed = line.trim_matches(|c| c == ' ' || c == '\t');
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if !in_fence && let Some(&(url, title)) = images.get(trimmed) {
            flush(&mut buffer, &mut blocks);
            blocks.push(CcCompKnowledgeReaderBlock::Image {
                path: url.to_string(),
                title: title.to_string(),
            });
            continue;
        }
        buffer.push(line);
    }
    flush(&mut buffer, &mut blocks);
    blocks
}

// MARK: - Wikilinks

#[uniffi::export]
pub fn cc_comp_knowledge_linkified(markdown: String) -> String {
    let mut in_fence = false;
    markdown
        .split('\n')
        .map(|line| {
            let trimmed = line.trim_matches(|c| c == ' ' || c == '\t');
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                in_fence = !in_fence;
                return line.to_string();
            }
            if in_fence {
                line.to_string()
            } else {
                linkify_line(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn linkify_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    let mut in_code = false;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`') {
            in_code = !in_code;
            out.push('`');
            rest = after;
            continue;
        }
        if !in_code && let Some((md, consumed_bytes)) = leading_wikilink(rest) {
            out.push_str(&md);
            rest = &rest[consumed_bytes..];
            continue;
        }
        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            out.push(ch);
            rest = chars.as_str();
        }
    }
    out
}

fn leading_wikilink(text: &str) -> Option<(String, usize)> {
    let (open, body) = if let Some(b) = text.strip_prefix("![[") {
        (3usize, b)
    } else {
        let b = text.strip_prefix("[[")?;
        (2usize, b)
    };
    let close_idx = body.find("]]")?;
    let inner = &body[..close_idx];
    if inner.is_empty() || inner.contains('\n') || inner.contains('[') {
        return None;
    }
    let (raw_target, raw_alias) = match inner.split_once('|') {
        Some((t, a)) => (t, a),
        None => (inner, ""),
    };
    let target = raw_target.trim_matches(|c| c == ' ' || c == '\t');
    if target.is_empty() {
        return None;
    }
    let alias = raw_alias.trim_matches(|c| c == ' ' || c == '\t');
    let label = if alias.is_empty() { target } else { alias };
    let encoded = percent_encode_non_alnum(target);
    let consumed = open + close_idx + 2;
    Some((
        format!("[{}]({WIKILINK_SCHEME}:{encoded})", escape_label(label)),
        consumed,
    ))
}

fn percent_encode_non_alnum(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for &b in ch.encode_utf8(&mut buf).as_bytes() {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn escape_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for ch in label.chars() {
        if matches!(ch, '[' | ']' | '\\' | '*' | '_' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[uniffi::export]
pub fn cc_comp_knowledge_wikilink_target(url: String) -> Option<String> {
    let prefix = format!("{WIKILINK_SCHEME}:");
    let raw = url.strip_prefix(&prefix)?;
    let decoded = percent_decode_str(raw);
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn percent_decode_str(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(b[i + 1]), hex_nibble(b[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[uniffi::export]
pub fn cc_comp_knowledge_resolve_wikilink(
    target: String,
    rows: Vec<CcCompKnowledgeRowInput>,
) -> Option<i64> {
    let mut name = match target.find(['#', '^']) {
        Some(cut) => &target[..cut],
        None => target.as_str(),
    };
    name = name.trim_matches(|c| c == ' ' || c == '\t');
    let name_owned = if name.to_ascii_lowercase().ends_with(".md") {
        &name[..name.len() - 3]
    } else {
        name
    };
    let wanted = name_owned.to_lowercase();
    if wanted.is_empty() {
        return None;
    }

    if let Some((idx, _)) = rows
        .iter()
        .enumerate()
        .find(|(_, r)| r.path.to_lowercase() == wanted)
    {
        return Some(idx as i64);
    }

    let suffix = format!("/{wanted}");
    let suffix_hit = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.path.to_lowercase().ends_with(&suffix))
        .min_by_key(|(_, r)| r.path.chars().count());
    if let Some((idx, _)) = suffix_hit {
        return Some(idx as i64);
    }

    rows.iter()
        .enumerate()
        .find(|(_, r)| r.title.to_lowercase() == wanted)
        .map(|(idx, _)| idx as i64)
}

// MARK: - Editing

#[uniffi::export]
pub fn cc_comp_knowledge_save_result(
    sent_body: String,
    page_body: Option<String>,
    has_reviews: bool,
) -> CcCompKnowledgeSaveResult {
    if page_body.as_deref().unwrap_or("").trim() == sent_body.trim() {
        CcCompKnowledgeSaveResult::Saved
    } else if has_reviews {
        CcCompKnowledgeSaveResult::Suggested
    } else {
        CcCompKnowledgeSaveResult::NotApplied
    }
}

#[uniffi::export]
pub fn cc_comp_knowledge_failure_message(
    http_status: Option<i64>,
    message: String,
) -> Option<String> {
    if http_status == Some(409) {
        let lower = message.to_lowercase();
        if lower.contains("changed since") {
            return Some(
                "This page changed since you opened it. Your text is kept: copy it, reload the page, then edit again."
                    .to_string(),
            );
        }
        if lower.contains("paused") {
            return Some(
                "Edits are paused on this page. Unpause it in Vesper on your Mac to save."
                    .to_string(),
            );
        }
    }
    None
}

#[uniffi::export]
pub fn cc_comp_knowledge_is_conflict(http_status: Option<i64>, message: String) -> bool {
    http_status == Some(409) && message.to_lowercase().contains("changed since")
}

// MARK: - Flashcards

#[uniffi::export]
pub fn cc_comp_knowledge_filter_deck_indices(decks: Vec<CcCompDeckSummaryInput>) -> Vec<i64> {
    let mut matched: Vec<(usize, &CcCompDeckSummaryInput)> = decks
        .iter()
        .enumerate()
        .filter(|(_, d)| d.total > 0 && !d.name.is_empty())
        .collect();
    matched.sort_by(|(_, a), (_, b)| cmp_case_insensitive(&a.name, &b.name));
    matched.into_iter().map(|(i, _)| i as i64).collect()
}

#[uniffi::export]
pub fn cc_comp_knowledge_due_count(
    due_now: i64,
    decks: Vec<CcCompDeckSummaryInput>,
    deck: Option<String>,
) -> i64 {
    let Some(deck_name) = deck else {
        return due_now;
    };
    decks
        .into_iter()
        .find(|d| d.name == deck_name)
        .map(|d| d.due)
        .unwrap_or(0)
}

#[uniffi::export]
pub fn cc_comp_knowledge_after_review_indices(card_ids: Vec<String>, card_id: String) -> Vec<i64> {
    let mut removed = false;
    let mut out = Vec::with_capacity(card_ids.len());
    for (idx, id) in card_ids.iter().enumerate() {
        if !removed && *id == card_id {
            removed = true;
            continue;
        }
        out.push(idx as i64);
    }
    out
}

#[uniffi::export]
pub fn cc_comp_knowledge_review_duration_ms(
    shown_epoch_secs: f64,
    rated_epoch_secs: f64,
    cap_secs: f64,
) -> i64 {
    let elapsed = (rated_epoch_secs - shown_epoch_secs).clamp(0.0, cap_secs.max(0.0));
    (elapsed * 1000.0).round() as i64
}

// MARK: - Library

#[uniffi::export]
pub fn cc_comp_knowledge_library_filter_label(filter: CcCompLibraryFilter) -> String {
    match filter {
        CcCompLibraryFilter::All => "All",
        CcCompLibraryFilter::Images => "Images",
        CcCompLibraryFilter::Links => "Links",
        CcCompLibraryFilter::Videos => "Videos",
        CcCompLibraryFilter::Audio => "Audio",
        CcCompLibraryFilter::Files => "Files",
        CcCompLibraryFilter::Documents => "Documents",
        CcCompLibraryFilter::Diagrams => "Diagrams",
        CcCompLibraryFilter::Exports => "Exports",
    }
    .to_string()
}

#[uniffi::export]
pub fn cc_comp_knowledge_library_filter_kind(filter: CcCompLibraryFilter) -> Option<String> {
    match filter {
        CcCompLibraryFilter::All => None,
        CcCompLibraryFilter::Images => Some("image".to_string()),
        CcCompLibraryFilter::Links => Some("link".to_string()),
        CcCompLibraryFilter::Videos => Some("video".to_string()),
        CcCompLibraryFilter::Audio => Some("audio".to_string()),
        CcCompLibraryFilter::Files => Some("file".to_string()),
        CcCompLibraryFilter::Documents => Some("document".to_string()),
        CcCompLibraryFilter::Diagrams => Some("diagram".to_string()),
        CcCompLibraryFilter::Exports => Some("export".to_string()),
    }
}

#[uniffi::export]
pub fn cc_comp_knowledge_library_merged_new_indices(
    existing_ids: Vec<String>,
    page_ids: Vec<String>,
) -> Vec<i64> {
    let mut seen: HashSet<String> = existing_ids.into_iter().collect();
    let mut new_indices = Vec::new();
    for (idx, id) in page_ids.into_iter().enumerate() {
        if seen.insert(id) {
            new_indices.push(idx as i64);
        }
    }
    new_indices
}

#[uniffi::export]
pub fn cc_comp_knowledge_library_matching_indices(
    items: Vec<CcCompLibraryItemInput>,
    search: String,
) -> Vec<i64> {
    let query = search.trim();
    if query.is_empty() {
        return (0..items.len() as i64).collect();
    }
    let needle = fold_diacritics_lower(query);
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            fold_diacritics_lower(&item.title).contains(&needle)
                || fold_diacritics_lower(&item.filename).contains(&needle)
                || fold_diacritics_lower(item.site.as_deref().unwrap_or("")).contains(&needle)
        })
        .map(|(i, _)| i as i64)
        .collect()
}

#[uniffi::export]
pub fn cc_comp_knowledge_library_opens_as_image(content_type: String) -> bool {
    let lower = content_type.to_ascii_lowercase();
    lower.starts_with("image/") && !lower.contains("svg")
}

#[uniffi::export]
pub fn cc_comp_knowledge_library_link_url(url: Option<String>) -> Option<String> {
    let raw = url?;
    if is_http_url(&raw) { Some(raw) } else { None }
}

/// Folds common Latin diacritics and lowercases for diacritic-insensitive search matching.
fn fold_diacritics_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let folded = match ch {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'é' | 'è' | 'ê' | 'ë' | 'ē' => 'e',
            'í' | 'ì' | 'î' | 'ï' | 'ī' => 'i',
            'ñ' | 'ń' => 'n',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' | 'ō' => 'o',
            'ú' | 'ù' | 'û' | 'ü' | 'ū' => 'u',
            'ý' | 'ÿ' => 'y',
            'ž' | 'ź' | 'ż' => 'z',
            'š' | 'ś' => 's',
            '\u{0300}'..='\u{036f}' => continue, // strip combining diacritical marks
            other => other,
        };
        out.push(folded);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str, path: &str, updated_at: &str) -> CcCompKnowledgeRowInput {
        CcCompKnowledgeRowInput {
            id: id.to_string(),
            title: title.to_string(),
            path: path.to_string(),
            updated_at: updated_at.to_string(),
        }
    }

    #[test]
    fn inbox_captures_and_recent_filtering() {
        let rows = vec![
            row("a", "a", "Inbox/Idea a1b2c3d4", "2026-12-01T09:00:00Z"),
            row("b", "b", "Projects/Inbox/Not", "2026-12-01T10:00:00Z"),
            row("c", "c", "Inbox/Later 99999999", "2026-12-01T11:00:00Z"),
            row("d", "d", "Inboxes", "2026-11-20T09:00:00Z"),
        ];
        assert_eq!(
            cc_comp_knowledge_inbox_capture_indices(rows.clone()),
            vec![2, 0]
        );
        assert_eq!(cc_comp_knowledge_recent_indices(rows, 1), vec![1]);
    }

    #[test]
    fn file_folder_and_properties_formatting() {
        assert_eq!(
            cc_comp_knowledge_file_folder(" /Projects//Vesper/ ".to_string()),
            Some("Projects/Vesper".to_string())
        );
        assert_eq!(cc_comp_knowledge_file_folder("Inbox".to_string()), None);
        assert_eq!(cc_comp_knowledge_file_folder("Inbox/Sub".to_string()), None);

        let props_json = serde_json::json!({
            "tags": ["a"],
            "zettel_id": "x",
            "type": "fleeting",
            "aliases": ["One", "Two"],
            "rating": 4.0,
            "done": true,
            "empty": "  "
        })
        .to_string();
        let props = cc_comp_knowledge_format_properties_json(props_json);
        let keys: Vec<&str> = props.iter().map(|p| p.key.as_str()).collect();
        let vals: Vec<&str> = props.iter().map(|p| p.value.as_str()).collect();
        assert_eq!(keys, vec!["aliases", "done", "rating", "type"]);
        assert_eq!(vals, vec!["One, Two", "Yes", "4", "fleeting"]);
    }

    #[test]
    fn reader_blocks_and_wikilinks() {
        let embeds = vec![
            CcCompKnowledgeEmbedInput {
                embed_ref: "![[photo.png]]".to_string(),
                is_image_embed: true,
                title: Some("photo.png".to_string()),
                url: Some("/api/v1/knowledge/assets/1".to_string()),
                content_type: Some("image/png".to_string()),
            },
            CcCompKnowledgeEmbedInput {
                embed_ref: "![[chart.svg]]".to_string(),
                is_image_embed: true,
                title: None,
                url: Some("/api/v1/knowledge/assets/2".to_string()),
                content_type: Some("image/svg+xml".to_string()),
            },
        ];
        let body = "Intro\n![[photo.png]]\n```\n![[photo.png]]\n```\n![[chart.svg]]";
        let blocks = cc_comp_knowledge_reader_blocks(body.to_string(), embeds);
        assert_eq!(
            blocks,
            vec![
                CcCompKnowledgeReaderBlock::Markdown {
                    text: "Intro".to_string()
                },
                CcCompKnowledgeReaderBlock::Image {
                    path: "/api/v1/knowledge/assets/1".to_string(),
                    title: "photo.png".to_string()
                },
                CcCompKnowledgeReaderBlock::Markdown {
                    text: "```\n![[photo.png]]\n```\n![[chart.svg]]".to_string()
                },
            ]
        );

        assert_eq!(
            cc_comp_knowledge_linkified(
                "See [[Projects/Plan|the plan]] and ![[Daily 2026]].".to_string()
            ),
            "See [the plan](vesper-wikilink:Projects%2FPlan) and [Daily 2026](vesper-wikilink:Daily%202026)."
        );
        assert_eq!(
            cc_comp_knowledge_wikilink_target("vesper-wikilink:Projects%2FPlan".to_string()),
            Some("Projects/Plan".to_string())
        );
        assert_eq!(
            cc_comp_knowledge_linkified("[[A_b*c]]".to_string()),
            "[A\\_b\\*c](vesper-wikilink:A%5Fb%2Ac)"
        );
    }

    #[test]
    fn resolve_wikilink_and_library_search() {
        let rows = vec![
            row("title", "Plan", "Archive/Old plan", "2026-12-01T10:00:00Z"),
            row("deep", "deep", "Work/Projects/Plan", "2026-12-01T10:00:00Z"),
            row(
                "shallow",
                "shallow",
                "Projects/Plan",
                "2026-12-01T10:00:00Z",
            ),
            row("exact", "exact", "Plan", "2026-12-01T10:00:00Z"),
        ];
        assert_eq!(
            cc_comp_knowledge_resolve_wikilink("plan".to_string(), rows.clone()),
            Some(3)
        );
        assert_eq!(
            cc_comp_knowledge_resolve_wikilink(
                "Projects/Plan#Goals".to_string(),
                rows[..3].to_vec()
            ),
            Some(2)
        );
        assert_eq!(
            cc_comp_knowledge_resolve_wikilink("Plan.md".to_string(), rows[..1].to_vec()),
            Some(0)
        );

        let items = vec![
            CcCompLibraryItemInput {
                title: "Café plans".to_string(),
                filename: "a.bin".to_string(),
                site: None,
            },
            CcCompLibraryItemInput {
                title: "Other".to_string(),
                filename: "b.bin".to_string(),
                site: None,
            },
        ];
        assert_eq!(
            cc_comp_knowledge_library_matching_indices(items.clone(), "cafe".to_string()),
            vec![0]
        );
        assert_eq!(
            cc_comp_knowledge_library_matching_indices(items, "b.bin".to_string()),
            vec![1]
        );
    }
}
