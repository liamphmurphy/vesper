//! Knowledge Panels business logic: backlinks, outgoing links, unlinked mentions discovery,
//! typed properties & tags editing, query table formatting/filtering/sorting, line/word diffing,
//! and review decision builders.

use std::collections::{HashMap, HashSet};

use regex::Regex;
use serde_json::{Map, Value};
use vesper_client_api::generated::domain_schemas::{
    DomainInt, KnowledgeNetwork, KnowledgeReviewDecision,
};

use crate::core::shell_ffi::audience_wire;

const HIDDEN_PROPERTY_KEYS: [&str; 4] = ["tags", "query", "zettel_id", "title"];
const HIDDEN_QUERY_COLUMNS: [&str; 5] = ["tags", "aliases", "query", "zettel_id", "title"];

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlBacklinkItem {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlOutgoingLinks {
    pub resolved: Vec<KlBacklinkItem>,
    pub unresolved: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlUnlinkedMention {
    pub page_id: String,
    pub page_title: String,
    pub page_path: String,
    pub matched_term: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct KlNetworkNode {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
}

#[derive(Debug, Clone)]
pub struct KlNetworkLink {
    pub source: String,
    pub target: Option<String>,
    pub unresolved: Option<String>,
}

pub fn backlinks(
    page_id: &str,
    nodes: &[KlNetworkNode],
    links: &[KlNetworkLink],
) -> Vec<KlBacklinkItem> {
    let by_id: HashMap<&str, &KlNetworkNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut items: Vec<KlBacklinkItem> = Vec::new();
    for link in links {
        if link.target.as_deref() == Some(page_id)
            && link.source != page_id
            && seen.insert(link.source.as_str())
            && let Some(node) = by_id.get(link.source.as_str())
        {
            items.push(KlBacklinkItem {
                id: node.id.clone(),
                title: node.title.clone(),
                path: node.path.clone(),
                audience: node.audience.clone(),
            });
        }
    }
    items.sort_by_key(|a| a.title.to_lowercase());
    items
}

pub fn outgoing_links(
    page_id: &str,
    nodes: &[KlNetworkNode],
    links: &[KlNetworkLink],
) -> KlOutgoingLinks {
    let by_id: HashMap<&str, &KlNetworkNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut seen_resolved: HashSet<&str> = HashSet::new();
    let mut resolved: Vec<KlBacklinkItem> = Vec::new();
    let mut seen_unresolved: HashSet<String> = HashSet::new();
    let mut unresolved: Vec<String> = Vec::new();

    for link in links {
        if link.source != page_id {
            continue;
        }
        if let Some(target) = link.target.as_deref()
            && target != page_id
            && seen_resolved.insert(target)
            && let Some(node) = by_id.get(target)
        {
            resolved.push(KlBacklinkItem {
                id: node.id.clone(),
                title: node.title.clone(),
                path: node.path.clone(),
                audience: node.audience.clone(),
            });
            continue;
        }
        if let Some(missing) = link.unresolved.as_deref().filter(|s| !s.is_empty())
            && seen_unresolved.insert(missing.to_lowercase())
        {
            unresolved.push(missing.to_string());
        }
    }
    resolved.sort_by_key(|a| a.title.to_lowercase());
    unresolved.sort_by_key(|a| a.to_lowercase());
    KlOutgoingLinks {
        resolved,
        unresolved,
    }
}

fn is_untitled(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    t.is_empty() || t == "untitled" || t.starts_with("untitled ")
}

pub fn mention_terms(title: &str, properties: &Map<String, Value>) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let trimmed = title.trim();
    if trimmed.chars().count() >= 2 && !is_untitled(trimmed) {
        terms.push(trimmed.to_string());
    }
    if let Some(aliases) = properties.get("aliases") {
        match aliases {
            Value::Array(items) => {
                for item in items {
                    if let Value::String(s) = item {
                        let t = s.trim();
                        if t.chars().count() >= 2 {
                            terms.push(t.to_string());
                        }
                    }
                }
            }
            Value::String(s) => {
                for part in s.split(',') {
                    let t = part.trim();
                    if t.chars().count() >= 2 {
                        terms.push(t.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    terms.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
    let mut seen: HashSet<String> = HashSet::new();
    terms
        .into_iter()
        .filter(|t| seen.insert(t.to_lowercase()))
        .collect()
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn protected_ranges(text: &str) -> Vec<(usize, usize)> {
    if !text.contains('[') && !text.contains('`') {
        return Vec::new();
    }
    let patterns = [r"\[\[[^\]]+\]\]", r"`[^`]+`", r"\[[^\]]+\]\([^\)]+\)"];
    let mut ranges = Vec::new();
    for pat in patterns {
        if let Ok(re) = Regex::new(pat) {
            for m in re.find_iter(text) {
                ranges.push((m.start(), m.end()));
            }
        }
    }
    ranges
}

fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Finds the first whole-word case-insensitive match of `term` in `text` outside protected ranges.
fn first_unlinked_match(
    term: &str,
    text: &str,
    cached_protected: &mut Option<Vec<(usize, usize)>>,
) -> Option<(usize, usize)> {
    let trimmed = term.trim();
    if trimmed.is_empty() {
        return None;
    }
    let escaped = regex::escape(trimmed);
    let re = Regex::new(&format!("(?i){escaped}")).ok()?;
    let mut matches = re.find_iter(text).peekable();
    matches.peek()?;

    let protected = cached_protected.get_or_insert_with(|| protected_ranges(text));
    for m in matches {
        let start = m.start();
        let end = m.end();
        let prev_is_word = text[..start].chars().next_back().is_some_and(is_word_char);
        let next_is_word = text[end..].chars().next().is_some_and(is_word_char);
        if prev_is_word || next_is_word {
            continue;
        }
        if !protected.iter().any(|&p| ranges_overlap(p, (start, end))) {
            return Some((start, end));
        }
    }
    None
}

fn excerpt(text: &str, start_byte: usize, end_byte: usize, radius_chars: usize) -> String {
    let prefix_chars: Vec<(usize, char)> = text[..start_byte].char_indices().collect();
    let start_idx = if prefix_chars.len() > radius_chars {
        prefix_chars[prefix_chars.len() - radius_chars].0
    } else {
        0
    };
    let mut end_idx = text.len();
    for (count, (offset, ch)) in text[end_byte..].char_indices().enumerate() {
        if count == radius_chars {
            end_idx = end_byte + offset;
            break;
        }
        end_idx = end_byte + offset + ch.len_utf8();
    }
    let prefix = if start_idx > 0 { "…" } else { "" };
    let suffix = if end_idx < text.len() { "…" } else { "" };
    let body = text[start_idx..end_idx].replace('\n', " ");
    format!("{prefix}{}{suffix}", body.trim())
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlCandidatePageRow {
    pub id: String,
    pub title: String,
    pub path: String,
    pub summary: String,
}

pub fn find_unlinked_mentions(
    target_id: &str,
    target_title: &str,
    target_properties: &Map<String, Value>,
    candidates: &[KlCandidatePageRow],
    linked_source_ids: &HashSet<String>,
) -> Vec<KlUnlinkedMention> {
    let terms = mention_terms(target_title, target_properties);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut mentions = Vec::new();
    for row in candidates {
        if row.id == target_id || linked_source_ids.contains(&row.id) || row.summary.is_empty() {
            continue;
        }
        let mut cached_protected: Option<Vec<(usize, usize)>> = None;
        for term in &terms {
            if let Some((start, end)) =
                first_unlinked_match(term, &row.summary, &mut cached_protected)
            {
                mentions.push(KlUnlinkedMention {
                    page_id: row.id.clone(),
                    page_title: row.title.clone(),
                    page_path: row.path.clone(),
                    matched_term: term.clone(),
                    snippet: excerpt(&row.summary, start, end, 42),
                });
                break;
            }
        }
    }
    mentions.sort_by(|a, b| {
        a.page_title
            .to_lowercase()
            .cmp(&b.page_title.to_lowercase())
    });
    mentions
}

pub fn link_first_mention(markdown: &str, term: &str, target_title: &str) -> Option<String> {
    let trimmed_target = target_title.trim();
    if trimmed_target.is_empty() {
        return None;
    }
    let mut cached = None;
    let (start, end) = first_unlinked_match(term, markdown, &mut cached)?;
    let matched = &markdown[start..end];
    let replacement = if matched.eq_ignore_ascii_case(trimmed_target)
        || matched.to_lowercase() == trimmed_target.to_lowercase()
    {
        format!("[[{trimmed_target}]]")
    } else {
        format!("[[{trimmed_target}|{matched}]]")
    };
    let mut out = String::with_capacity(markdown.len() + replacement.len());
    out.push_str(&markdown[..start]);
    out.push_str(&replacement);
    out.push_str(&markdown[end..]);
    Some(out)
}

// MARK: - Typed Properties Inspector

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KlPropertyType {
    Text,
    Number,
    Bool,
    Date,
    List,
}

#[uniffi::export]
impl KlPropertyType {
    /// The type picker's and property pill's label.
    pub fn label(&self) -> String {
        match self {
            Self::Text => "Text",
            Self::Number => "Number",
            Self::Bool => "Boolean",
            Self::Date => "Date",
            Self::List => "List",
        }
        .to_string()
    }
}

pub fn infer_property_type(value: &Value) -> KlPropertyType {
    match value {
        Value::Bool(_) => KlPropertyType::Bool,
        Value::Number(_) => KlPropertyType::Number,
        Value::Array(_) => KlPropertyType::List,
        Value::String(s) => {
            if is_iso_date(s) {
                KlPropertyType::Date
            } else {
                KlPropertyType::Text
            }
        }
        Value::Null | Value::Object(_) => KlPropertyType::Text,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlPropertyFieldRaw {
    pub key: String,
    pub prop_type: KlPropertyType,
    pub value_json: String,
}

pub fn editable_properties(properties: &Map<String, Value>) -> Vec<KlPropertyFieldRaw> {
    let mut fields: Vec<KlPropertyFieldRaw> = properties
        .iter()
        .filter(|(k, _)| !HIDDEN_PROPERTY_KEYS.contains(&k.as_str()))
        .map(|(k, v)| KlPropertyFieldRaw {
            key: k.clone(),
            prop_type: infer_property_type(v),
            value_json: serde_json::to_string(v).unwrap_or_else(|_| "null".to_string()),
        })
        .collect();
    fields.sort_by_key(|a| a.key.to_lowercase());
    fields
}

pub fn parse_property_value(raw: &str, prop_type: KlPropertyType) -> Value {
    let trimmed = raw.trim();
    match prop_type {
        KlPropertyType::Text | KlPropertyType::Date => Value::String(trimmed.to_string()),
        KlPropertyType::Number => {
            if let Ok(i) = trimmed.parse::<i64>() {
                Value::Number(i.into())
            } else if let Ok(d) = trimmed.parse::<f64>() {
                serde_json::Number::from_f64(d)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::Number(0.into()))
            } else {
                Value::Number(0.into())
            }
        }
        KlPropertyType::Bool => {
            let lowered = trimmed.to_lowercase();
            Value::Bool(lowered == "true" || lowered == "1" || lowered == "yes")
        }
        KlPropertyType::List => {
            let items: Vec<Value> = trimmed
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_string()))
                .collect();
            Value::Array(items)
        }
    }
}

pub fn tags_of(properties: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(val) = properties.get("tags") {
        match val {
            Value::Array(arr) => {
                for item in arr {
                    if let Value::String(s) = item {
                        let t = s.trim().trim_start_matches('#').trim();
                        if !t.is_empty() {
                            out.push(t.to_string());
                        }
                    }
                }
            }
            Value::String(s) => {
                for part in s.split(',') {
                    let t = part.trim().trim_start_matches('#').trim();
                    if !t.is_empty() {
                        out.push(t.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub fn setting_property(
    key: &str,
    value: Value,
    properties: &Map<String, Value>,
) -> Map<String, Value> {
    let clean_key = key.trim();
    if clean_key.is_empty() {
        return properties.clone();
    }
    let mut next = properties.clone();
    next.insert(clean_key.to_string(), value);
    next
}

pub fn removing_property(key: &str, properties: &Map<String, Value>) -> Map<String, Value> {
    let mut next = properties.clone();
    next.remove(key);
    next
}

pub fn adding_tag(raw_tag: &str, properties: &Map<String, Value>) -> Map<String, Value> {
    let cleaned = raw_tag.trim().trim_matches('#').trim();
    if cleaned.is_empty() {
        return properties.clone();
    }
    let mut tags = tags_of(properties);
    if !tags
        .iter()
        .any(|t| t.to_lowercase() == cleaned.to_lowercase())
    {
        tags.push(cleaned.to_string());
    }
    let mut next = properties.clone();
    next.insert(
        "tags".to_string(),
        Value::Array(tags.into_iter().map(Value::String).collect()),
    );
    next
}

pub fn removing_tag(tag: &str, properties: &Map<String, Value>) -> Map<String, Value> {
    let target = tag.to_lowercase();
    let tags: Vec<String> = tags_of(properties)
        .into_iter()
        .filter(|t| t.to_lowercase() != target)
        .collect();
    let mut next = properties.clone();
    if tags.is_empty() {
        next.remove("tags");
    } else {
        next.insert(
            "tags".to_string(),
            Value::Array(tags.into_iter().map(Value::String).collect()),
        );
    }
    next
}

// MARK: - Query Table Columns, Formatting, Filtering & Sorting

pub fn query_table_columns(rows: &[Map<String, Value>], max_columns: usize) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for props in rows {
        for key in props.keys() {
            if !HIDDEN_QUERY_COLUMNS.contains(&key.as_str()) {
                *counts.entry(key.clone()).or_insert(0) += 1;
            }
        }
    }
    let mut entries: Vec<(String, usize)> = counts.into_iter().collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
        .into_iter()
        .take(max_columns)
        .map(|(k, _)| k)
        .collect()
}

pub fn unlink_wiki_text(text: &str) -> String {
    if !text.contains("[[") {
        return text.to_string();
    }
    let Ok(re) = Regex::new(r"\[\[([^\]|]+)(?:\|([^\]]+))?\]\]") else {
        return text.to_string();
    };
    re.replace_all(text, |caps: &regex::Captures| {
        if let Some(label) = caps.get(2) {
            label.as_str().to_string()
        } else if let Some(target) = caps.get(1) {
            target
                .as_str()
                .rsplit('/')
                .next()
                .unwrap_or(target.as_str())
                .to_string()
        } else {
            String::new()
        }
    })
    .into_owned()
}

pub fn format_query_cell(value: Option<&Value>) -> String {
    let Some(v) = value else {
        return "—".to_string();
    };
    match v {
        Value::Null => "—".to_string(),
        Value::String(s) => unlink_wiki_text(s),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(d) = n.as_f64() {
                if d.fract() == 0.0 {
                    format!("{d:.0}")
                } else {
                    format!("{d}")
                }
            } else {
                n.to_string()
            }
        }
        Value::Array(items) => items
            .iter()
            .map(|item| format_query_cell(Some(item)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KlQuerySortDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlQueryRowInput {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
    pub updated_at: String,
    pub properties_json: String,
}

pub fn filter_and_sort_query_row_ids(
    rows: &[KlQueryRowInput],
    filter_text: &str,
    sort_kind: &str,
    sort_property: Option<&str>,
    ascending: bool,
) -> Vec<String> {
    let parsed: Vec<(&KlQueryRowInput, Map<String, Value>)> = rows
        .iter()
        .map(|row| {
            (
                row,
                serde_json::from_str::<Map<String, Value>>(&row.properties_json)
                    .unwrap_or_default(),
            )
        })
        .collect();
    let query = filter_text.trim().to_lowercase();
    let mut filtered: Vec<&(&KlQueryRowInput, Map<String, Value>)> = if query.is_empty() {
        parsed.iter().collect()
    } else {
        parsed
            .iter()
            .filter(|(row, props)| {
                if row.title.to_lowercase().contains(&query)
                    || row.path.to_lowercase().contains(&query)
                {
                    return true;
                }
                if tags_of(props)
                    .iter()
                    .any(|t| t.to_lowercase().contains(&query))
                {
                    return true;
                }
                props
                    .values()
                    .any(|v| format_query_cell(Some(v)).to_lowercase().contains(&query))
            })
            .collect()
    };

    filtered.sort_by(|(a, a_props), (b, b_props)| {
        let ord = match sort_kind {
            "title" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            "audience" => a.audience.to_lowercase().cmp(&b.audience.to_lowercase()),
            "updatedAt" => a.updated_at.cmp(&b.updated_at),
            "property" => {
                let key = sort_property.unwrap_or("");
                let av = format_query_cell(a_props.get(key)).to_lowercase();
                let bv = format_query_cell(b_props.get(key)).to_lowercase();
                av.cmp(&bv)
            }
            _ => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        };
        if ord == std::cmp::Ordering::Equal {
            a.id.cmp(&b.id)
        } else if ascending {
            ord
        } else {
            ord.reverse()
        }
    });

    filtered.into_iter().map(|(r, _)| r.id.clone()).collect()
}

// MARK: - Line & Word Diff Engine

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KlDiffLineKind {
    Unchanged,
    Removed,
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlDiffSegment {
    pub text: String,
    pub is_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlDiffLine {
    pub id: i64,
    pub kind: KlDiffLineKind,
    pub text: String,
    #[uniffi(default = [])]
    pub segments: Vec<KlDiffSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlDiffWordsResult {
    pub before: Vec<KlDiffSegment>,
    pub after: Vec<KlDiffSegment>,
}

enum DiffOp<T> {
    Unchanged(T),
    Removed(T),
    Added(T),
}

fn lcs_diff<T: PartialEq + Clone>(a: &[T], b: &[T]) -> Vec<DiffOp<T>> {
    let m = a.len();
    let n = b.len();
    if m == 0 {
        return b.iter().cloned().map(DiffOp::Added).collect();
    }
    if n == 0 {
        return a.iter().cloned().map(DiffOp::Removed).collect();
    }
    if m * n > 250_000 {
        let mut out = Vec::with_capacity(m + n);
        out.extend(a.iter().cloned().map(DiffOp::Removed));
        out.extend(b.iter().cloned().map(DiffOp::Added));
        return out;
    }

    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if a[i] == b[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            ops.push(DiffOp::Unchanged(a[i].clone()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffOp::Removed(a[i].clone()));
            i += 1;
        } else {
            ops.push(DiffOp::Added(b[j].clone()));
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffOp::Removed(a[i].clone()));
        i += 1;
    }
    while j < n {
        ops.push(DiffOp::Added(b[j].clone()));
        j += 1;
    }
    ops
}

fn tokenize_words(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut current_is_space: Option<bool> = None;
    for ch in text.chars() {
        let is_space = ch.is_whitespace();
        if let Some(prev) = current_is_space
            && prev != is_space
        {
            tokens.push(std::mem::take(&mut current));
            current.push(ch);
            current_is_space = Some(is_space);
            continue;
        }
        current.push(ch);
        current_is_space = Some(is_space);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub fn diff_words(before: &str, after: &str) -> KlDiffWordsResult {
    let old_tokens = tokenize_words(before);
    let new_tokens = tokenize_words(after);
    let ops = lcs_diff(&old_tokens, &new_tokens);
    let mut before_segs: Vec<KlDiffSegment> = Vec::new();
    let mut after_segs: Vec<KlDiffSegment> = Vec::new();

    fn append_seg(text: &str, changed: bool, list: &mut Vec<KlDiffSegment>) {
        if let Some(last) = list.last_mut()
            && last.is_changed == changed
        {
            last.text.push_str(text);
            return;
        }
        list.push(KlDiffSegment {
            text: text.to_string(),
            is_changed: changed,
        });
    }

    for op in ops {
        match op {
            DiffOp::Unchanged(tok) => {
                append_seg(&tok, false, &mut before_segs);
                append_seg(&tok, false, &mut after_segs);
            }
            DiffOp::Removed(tok) => append_seg(&tok, true, &mut before_segs),
            DiffOp::Added(tok) => append_seg(&tok, true, &mut after_segs),
        }
    }
    KlDiffWordsResult {
        before: before_segs,
        after: after_segs,
    }
}

pub fn diff_lines(before: &str, after: &str) -> Vec<KlDiffLine> {
    let old_lines: Vec<String> = if before.is_empty() {
        Vec::new()
    } else {
        before.split('\n').map(String::from).collect()
    };
    let new_lines: Vec<String> = if after.is_empty() {
        Vec::new()
    } else {
        after.split('\n').map(String::from).collect()
    };
    let ops = lcs_diff(&old_lines, &new_lines);
    let mut result = Vec::new();
    let mut idx = 0;
    while idx < ops.len() {
        if let (DiffOp::Removed(old_text), Some(DiffOp::Added(new_text))) =
            (&ops[idx], ops.get(idx + 1))
        {
            let words = diff_words(old_text, new_text);
            let id1 = result.len() as i64;
            result.push(KlDiffLine {
                id: id1,
                kind: KlDiffLineKind::Removed,
                text: old_text.clone(),
                segments: words.before,
            });
            let id2 = result.len() as i64;
            result.push(KlDiffLine {
                id: id2,
                kind: KlDiffLineKind::Added,
                text: new_text.clone(),
                segments: words.after,
            });
            idx += 2;
        } else {
            let id = result.len() as i64;
            match &ops[idx] {
                DiffOp::Unchanged(text) => result.push(KlDiffLine {
                    id,
                    kind: KlDiffLineKind::Unchanged,
                    text: text.clone(),
                    segments: vec![KlDiffSegment {
                        text: text.clone(),
                        is_changed: false,
                    }],
                }),
                DiffOp::Removed(text) => result.push(KlDiffLine {
                    id,
                    kind: KlDiffLineKind::Removed,
                    text: text.clone(),
                    segments: vec![KlDiffSegment {
                        text: text.clone(),
                        is_changed: true,
                    }],
                }),
                DiffOp::Added(text) => result.push(KlDiffLine {
                    id,
                    kind: KlDiffLineKind::Added,
                    text: text.clone(),
                    segments: vec![KlDiffSegment {
                        text: text.clone(),
                        is_changed: true,
                    }],
                }),
            }
            idx += 1;
        }
    }
    result
}

// MARK: - Review Decisions

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlReviewChangeInput {
    pub index: Option<i64>,
    pub state: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlReviewInput {
    pub id: String,
    pub author_id: String,
    pub created_at: String,
    pub changes: Vec<KlReviewChangeInput>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlPendingChangeRef {
    pub review_id: String,
    pub change_offset: u32,
    pub change_index: i64,
    pub author_id: String,
    pub created_at: String,
    pub is_stale: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlBulkDecisionBatch {
    pub review_id: String,
    pub decisions: Vec<KnowledgeReviewDecision>,
}

pub fn pending_changes(reviews: &[KlReviewInput]) -> Vec<KlPendingChangeRef> {
    let mut items = Vec::new();
    for review in reviews {
        for (offset, change) in review.changes.iter().enumerate() {
            let state = change.state.as_deref().unwrap_or("").to_lowercase();
            if state == "pending" || state == "stale" {
                items.push(KlPendingChangeRef {
                    review_id: review.id.clone(),
                    change_offset: offset as u32,
                    change_index: change.index.unwrap_or(offset as i64),
                    author_id: review.author_id.clone(),
                    created_at: review.created_at.clone(),
                    is_stale: state == "stale",
                });
            }
        }
    }
    items
}

pub fn past_review_ids(reviews: &[KlReviewInput]) -> Vec<String> {
    reviews
        .iter()
        .filter(|review| {
            !review.changes.iter().any(|c| {
                let s = c.state.as_deref().unwrap_or("").to_lowercase();
                s == "pending" || s == "stale"
            })
        })
        .map(|r| r.id.clone())
        .collect()
}

pub fn bulk_decisions(reviews: &[KlReviewInput], accept: bool) -> Vec<KlBulkDecisionBatch> {
    let mut batches = Vec::new();
    for review in reviews {
        let decisions: Vec<KnowledgeReviewDecision> = review
            .changes
            .iter()
            .enumerate()
            .filter_map(|(offset, change)| {
                if change.state.as_deref().unwrap_or("").to_lowercase() != "pending" {
                    return None;
                }
                Some(KnowledgeReviewDecision {
                    index: DomainInt(change.index.unwrap_or(offset as i64)),
                    accept,
                    reason: None,
                })
            })
            .collect();
        if !decisions.is_empty() {
            batches.push(KlBulkDecisionBatch {
                review_id: review.id.clone(),
                decisions,
            });
        }
    }
    batches
}

pub fn single_decision(
    change_index: i64,
    accept: bool,
    reason: Option<&str>,
) -> KnowledgeReviewDecision {
    let final_reason = if accept {
        None
    } else {
        reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    KnowledgeReviewDecision {
        index: DomainInt(change_index),
        accept,
        reason: final_reason,
    }
}

// MARK: - UniFFI Exports

fn parse_props_map(json: &str) -> Map<String, Value> {
    serde_json::from_str::<Map<String, Value>>(json).unwrap_or_default()
}

fn network_graph(network: &KnowledgeNetwork) -> (Vec<KlNetworkNode>, Vec<KlNetworkLink>) {
    let nodes = network
        .nodes
        .iter()
        .map(|n| KlNetworkNode {
            id: n.id.clone(),
            title: n.title.clone(),
            path: n.path.clone(),
            audience: audience_wire(&n.audience).to_string(),
        })
        .collect();
    let links = network
        .links
        .iter()
        .map(|l| KlNetworkLink {
            source: l.source.clone(),
            target: l.target.clone(),
            unresolved: l.unresolved.clone(),
        })
        .collect();
    (nodes, links)
}

#[uniffi::export]
pub fn kl_panels_backlinks(page_id: String, network: KnowledgeNetwork) -> Vec<KlBacklinkItem> {
    let (nodes, links) = network_graph(&network);
    backlinks(&page_id, &nodes, &links)
}

#[uniffi::export]
pub fn kl_panels_outgoing_links(page_id: String, network: KnowledgeNetwork) -> KlOutgoingLinks {
    let (nodes, links) = network_graph(&network);
    outgoing_links(&page_id, &nodes, &links)
}

#[uniffi::export]
pub fn kl_panels_mention_terms(title: String, properties_json: String) -> Vec<String> {
    mention_terms(&title, &parse_props_map(&properties_json))
}

#[uniffi::export]
pub fn kl_panels_find_unlinked_mentions(
    target_id: String,
    target_title: String,
    target_properties_json: String,
    candidates: Vec<KlCandidatePageRow>,
    linked_source_ids: Vec<String>,
) -> Vec<KlUnlinkedMention> {
    let linked: HashSet<String> = linked_source_ids.into_iter().collect();
    find_unlinked_mentions(
        &target_id,
        &target_title,
        &parse_props_map(&target_properties_json),
        &candidates,
        &linked,
    )
}

#[uniffi::export]
pub fn kl_panels_link_first_mention(
    markdown: String,
    term: String,
    target_title: String,
) -> Option<String> {
    link_first_mention(&markdown, &term, &target_title)
}

#[uniffi::export]
pub fn kl_panels_infer_property_type(value_json: String) -> KlPropertyType {
    match serde_json::from_str::<Value>(&value_json) {
        Ok(v) => infer_property_type(&v),
        Err(_) => KlPropertyType::Text,
    }
}

#[uniffi::export]
pub fn kl_panels_editable_properties(properties_json: String) -> Vec<KlPropertyFieldRaw> {
    editable_properties(&parse_props_map(&properties_json))
}

#[uniffi::export]
pub fn kl_panels_parse_property_value(raw: String, prop_type: KlPropertyType) -> String {
    serde_json::to_string(&parse_property_value(&raw, prop_type))
        .unwrap_or_else(|_| "null".to_string())
}

#[uniffi::export]
pub fn kl_panels_setting_property(
    key: String,
    value_json: String,
    properties_json: String,
) -> String {
    let val = serde_json::from_str::<Value>(&value_json).unwrap_or(Value::Null);
    let next = setting_property(&key, val, &parse_props_map(&properties_json));
    serde_json::to_string(&next).unwrap_or(properties_json)
}

#[uniffi::export]
pub fn kl_panels_removing_property(key: String, properties_json: String) -> String {
    let next = removing_property(&key, &parse_props_map(&properties_json));
    serde_json::to_string(&next).unwrap_or(properties_json)
}

#[uniffi::export]
pub fn kl_panels_adding_tag(tag: String, properties_json: String) -> String {
    let next = adding_tag(&tag, &parse_props_map(&properties_json));
    serde_json::to_string(&next).unwrap_or(properties_json)
}

#[uniffi::export]
pub fn kl_panels_removing_tag(tag: String, properties_json: String) -> String {
    let next = removing_tag(&tag, &parse_props_map(&properties_json));
    serde_json::to_string(&next).unwrap_or(properties_json)
}

#[uniffi::export]
pub fn kl_panels_query_table_columns(
    rows_properties_json: Vec<String>,
    max_columns: u32,
) -> Vec<String> {
    let rows: Vec<Map<String, Value>> = rows_properties_json
        .iter()
        .map(|s| parse_props_map(s))
        .collect();
    query_table_columns(&rows, max_columns as usize)
}

#[uniffi::export]
pub fn kl_panels_unlink_wiki_text(text: String) -> String {
    unlink_wiki_text(&text)
}

#[uniffi::export]
pub fn kl_panels_format_query_cell(value_json: Option<String>) -> String {
    let val = value_json.and_then(|s| serde_json::from_str::<Value>(&s).ok());
    format_query_cell(val.as_ref())
}

#[uniffi::export]
pub fn kl_panels_filter_and_sort_query_rows(
    rows: Vec<KlQueryRowInput>,
    filter_text: String,
    sort_kind: String,
    sort_property: Option<String>,
    ascending: bool,
) -> Vec<String> {
    filter_and_sort_query_row_ids(
        &rows,
        &filter_text,
        &sort_kind,
        sort_property.as_deref(),
        ascending,
    )
}

#[uniffi::export]
pub fn kl_panels_diff_lines(before: String, after: String) -> Vec<KlDiffLine> {
    diff_lines(&before, &after)
}

#[uniffi::export]
pub fn kl_panels_diff_words(before: String, after: String) -> KlDiffWordsResult {
    diff_words(&before, &after)
}

#[uniffi::export]
pub fn kl_panels_pending_changes(reviews: Vec<KlReviewInput>) -> Vec<KlPendingChangeRef> {
    pending_changes(&reviews)
}

#[uniffi::export]
pub fn kl_panels_past_review_ids(reviews: Vec<KlReviewInput>) -> Vec<String> {
    past_review_ids(&reviews)
}

#[uniffi::export]
pub fn kl_panels_bulk_decisions(
    reviews: Vec<KlReviewInput>,
    accept: bool,
) -> Vec<KlBulkDecisionBatch> {
    bulk_decisions(&reviews, accept)
}

#[uniffi::export]
pub fn kl_panels_single_decision(
    change_index: i64,
    accept: bool,
    reason: Option<String>,
) -> KnowledgeReviewDecision {
    single_decision(change_index, accept, reason.as_deref())
}

#[cfg(test)]
mod tests {
    use vesper_client_api::generated::domain_schemas::{
        KnowledgeAudience, KnowledgeNetworkLink, KnowledgeNetworkNode,
    };

    use super::*;

    #[test]
    fn property_type_labels_match_the_picker() {
        assert_eq!(KlPropertyType::Bool.label(), "Boolean");
        assert_eq!(KlPropertyType::List.label(), "List");
    }

    #[test]
    fn backlinks_and_decisions_use_domain_records() {
        let node = |id: &str, audience| KnowledgeNetworkNode {
            id: id.into(),
            title: id.to_uppercase(),
            path: id.into(),
            audience,
        };
        let network = KnowledgeNetwork {
            nodes: vec![
                node("a", KnowledgeAudience::Private),
                node("b", KnowledgeAudience::Shared),
            ],
            links: vec![KnowledgeNetworkLink {
                source: "b".into(),
                target: Some("a".into()),
                unresolved: None,
            }],
        };
        let back = kl_panels_backlinks("a".into(), network.clone());
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].id, "b");
        assert_eq!(back[0].audience, "shared");
        assert_eq!(
            kl_panels_outgoing_links("b".into(), network).resolved[0].id,
            "a"
        );

        let rejected = kl_panels_single_decision(3, false, Some("  too long ".into()));
        assert_eq!(rejected.index, DomainInt(3));
        assert_eq!(rejected.reason.as_deref(), Some("too long"));
    }

    #[test]
    fn unlinked_mentions_skip_protected_ranges_and_partial_words() {
        let mut props = Map::new();
        props.insert(
            "aliases".into(),
            Value::Array(vec![Value::String("North Tower".into())]),
        );
        let candidates = vec![
            KlCandidatePageRow {
                id: "src2".into(),
                title: "Harbour".into(),
                path: "Locations/Harbour".into(),
                summary: "South of the North Tower along the cliffs.".into(),
            },
            KlCandidatePageRow {
                id: "src3".into(),
                title: "Notes".into(),
                path: "Notes".into(),
                summary: "Already linked [[Watchtower]] here.".into(),
            },
            KlCandidatePageRow {
                id: "src4".into(),
                title: "Mixed".into(),
                path: "Mixed".into(),
                summary:
                    "Has [Watchtower](https://example.com) and `Watchtower` plus a plain Watchtower mention."
                        .into(),
            },
            KlCandidatePageRow {
                id: "src5".into(),
                title: "PartialWord".into(),
                path: "PartialWord".into(),
                summary: "Watchtowers should not match.".into(),
            },
        ];
        let mentions =
            find_unlinked_mentions("target", "Watchtower", &props, &candidates, &HashSet::new());
        let ids: Vec<&str> = mentions.iter().map(|m| m.page_id.as_str()).collect();
        assert_eq!(ids, vec!["src2", "src4"]);
        assert_eq!(mentions[0].matched_term, "North Tower");

        let linked = link_first_mention(
            "See `Watchtower` and [[Watchtower]] before visiting the north tower.",
            "North Tower",
            "Watchtower",
        );
        assert_eq!(
            linked.as_deref(),
            Some(
                "See `Watchtower` and [[Watchtower]] before visiting the [[Watchtower|north tower]]."
            )
        );
    }

    #[test]
    fn diff_lines_and_words_highlight_changed_tokens() {
        let lines = diff_lines(
            "Header\nThe quick brown fox\nFooter",
            "Header\nThe fast brown wolf\nFooter",
        );
        let kinds: Vec<KlDiffLineKind> = lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            vec![
                KlDiffLineKind::Unchanged,
                KlDiffLineKind::Removed,
                KlDiffLineKind::Added,
                KlDiffLineKind::Unchanged
            ]
        );
        assert!(
            lines[1]
                .segments
                .iter()
                .any(|s| s.text == "quick" && s.is_changed)
        );
        assert!(
            lines[2]
                .segments
                .iter()
                .any(|s| s.text == "fast" && s.is_changed)
        );
    }

    #[test]
    fn properties_and_wiki_cell_formatting() {
        assert_eq!(
            unlink_wiki_text("[[Locations/Watchtower|The Tower]]"),
            "The Tower"
        );
        assert_eq!(unlink_wiki_text("[[Locations/Harbour]]"), "Harbour");
        let props = adding_tag("#Campaign", &Map::new());
        let props = adding_tag("campaign", &props);
        assert_eq!(tags_of(&props), vec!["Campaign"]);
        let props = removing_tag("CAMPAIGN", &props);
        assert!(props.get("tags").is_none());
    }
}
