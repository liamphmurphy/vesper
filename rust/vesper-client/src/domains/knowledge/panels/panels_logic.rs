//! Knowledge Panels business logic: backlinks, outgoing links, unlinked mentions discovery,
//! typed properties & tags editing, query table formatting/filtering/sorting, line/word diffing,
//! and review decision builders.

use std::collections::{HashMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const HIDDEN_PROPERTY_KEYS: [&str; 4] = ["tags", "query", "zettel_id", "title"];
const HIDDEN_QUERY_COLUMNS: [&str; 5] = ["tags", "aliases", "query", "zettel_id", "title"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklinkItem {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnlinkedMention {
    pub page_id: String,
    pub page_title: String,
    pub page_path: String,
    pub matched_term: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NetworkNode {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NetworkLink {
    pub source: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub unresolved: Option<String>,
}

pub fn backlinks(page_id: &str, nodes: &[NetworkNode], links: &[NetworkLink]) -> Vec<BacklinkItem> {
    let by_id: HashMap<&str, &NetworkNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut items: Vec<BacklinkItem> = Vec::new();
    for link in links {
        if link.target.as_deref() == Some(page_id)
            && link.source != page_id
            && seen.insert(link.source.as_str())
            && let Some(node) = by_id.get(link.source.as_str())
        {
            items.push(BacklinkItem {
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
    nodes: &[NetworkNode],
    links: &[NetworkLink],
) -> (Vec<BacklinkItem>, Vec<String>) {
    let by_id: HashMap<&str, &NetworkNode> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut seen_resolved: HashSet<&str> = HashSet::new();
    let mut resolved: Vec<BacklinkItem> = Vec::new();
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
            resolved.push(BacklinkItem {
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
    (resolved, unresolved)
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

#[derive(Debug, Clone, Deserialize)]
pub struct CandidatePageRow {
    pub id: String,
    pub title: String,
    pub path: String,
    #[serde(default)]
    pub summary: String,
}

pub fn find_unlinked_mentions(
    target_id: &str,
    target_title: &str,
    target_properties: &Map<String, Value>,
    candidates: &[CandidatePageRow],
    linked_source_ids: &HashSet<String>,
) -> Vec<UnlinkedMention> {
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
                mentions.push(UnlinkedMention {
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

pub fn infer_property_type(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "Boolean",
        Value::Number(_) => "Number",
        Value::Array(_) => "List",
        Value::String(s) => {
            if is_iso_date(s) {
                "Date"
            } else {
                "Text"
            }
        }
        Value::Null | Value::Object(_) => "Text",
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropertyField {
    pub key: String,
    #[serde(rename = "type")]
    pub prop_type: String,
    pub value: Value,
}

pub fn editable_properties(properties: &Map<String, Value>) -> Vec<PropertyField> {
    let mut fields: Vec<PropertyField> = properties
        .iter()
        .filter(|(k, _)| !HIDDEN_PROPERTY_KEYS.contains(&k.as_str()))
        .map(|(k, v)| PropertyField {
            key: k.clone(),
            prop_type: infer_property_type(v).to_string(),
            value: v.clone(),
        })
        .collect();
    fields.sort_by_key(|a| a.key.to_lowercase());
    fields
}

pub fn parse_property_value(raw: &str, prop_type: &str) -> Value {
    let trimmed = raw.trim();
    match prop_type {
        "Text" | "Date" => Value::String(trimmed.to_string()),
        "Number" => {
            if let Ok(i) = trimmed.parse::<i64>() {
                Value::Number(i.into())
            } else if let Ok(d) = trimmed.parse::<f64>() {
                serde_json::Number::from_f64(d)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::Number(0.into()))
            } else {
                Value::Number(serde_json::Number::from_f64(0.0).unwrap())
            }
        }
        "Boolean" => {
            let lowered = trimmed.to_lowercase();
            Value::Bool(lowered == "true" || lowered == "1" || lowered == "yes")
        }
        "List" => {
            let items: Vec<Value> = trimmed
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(|s| Value::String(s.to_string()))
                .collect();
            Value::Array(items)
        }
        _ => Value::String(trimmed.to_string()),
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRowInput {
    pub id: String,
    pub title: String,
    pub path: String,
    pub audience: String,
    pub updated_at: String,
    #[serde(default)]
    pub properties: Map<String, Value>,
}

pub fn filter_and_sort_query_row_ids(
    rows: &[QueryRowInput],
    filter_text: &str,
    sort_kind: &str,
    sort_property: Option<&str>,
    ascending: bool,
) -> Vec<String> {
    let query = filter_text.trim().to_lowercase();
    let mut filtered: Vec<&QueryRowInput> = if query.is_empty() {
        rows.iter().collect()
    } else {
        rows.iter()
            .filter(|row| {
                if row.title.to_lowercase().contains(&query)
                    || row.path.to_lowercase().contains(&query)
                {
                    return true;
                }
                if tags_of(&row.properties)
                    .iter()
                    .any(|t| t.to_lowercase().contains(&query))
                {
                    return true;
                }
                row.properties
                    .values()
                    .any(|v| format_query_cell(Some(v)).to_lowercase().contains(&query))
            })
            .collect()
    };

    filtered.sort_by(|a, b| {
        let ord = match sort_kind {
            "title" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            "audience" => a.audience.to_lowercase().cmp(&b.audience.to_lowercase()),
            "updatedAt" => a.updated_at.cmp(&b.updated_at),
            "property" => {
                let key = sort_property.unwrap_or("");
                let av = format_query_cell(a.properties.get(key)).to_lowercase();
                let bv = format_query_cell(b.properties.get(key)).to_lowercase();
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

    filtered.into_iter().map(|r| r.id.clone()).collect()
}

// MARK: - Line & Word Diff Engine

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSegment {
    pub text: String,
    pub is_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub segments: Vec<DiffSegment>,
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

pub fn diff_words(before: &str, after: &str) -> (Vec<DiffSegment>, Vec<DiffSegment>) {
    let old_tokens = tokenize_words(before);
    let new_tokens = tokenize_words(after);
    let ops = lcs_diff(&old_tokens, &new_tokens);
    let mut before_segs: Vec<DiffSegment> = Vec::new();
    let mut after_segs: Vec<DiffSegment> = Vec::new();

    fn append_seg(text: &str, changed: bool, list: &mut Vec<DiffSegment>) {
        if let Some(last) = list.last_mut()
            && last.is_changed == changed
        {
            last.text.push_str(text);
            return;
        }
        list.push(DiffSegment {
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
    (before_segs, after_segs)
}

pub fn diff_lines(before: &str, after: &str) -> Vec<DiffLine> {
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
            let (b_segs, a_segs) = diff_words(old_text, new_text);
            let id1 = result.len() as i64;
            result.push(DiffLine {
                id: id1,
                kind: "removed".to_string(),
                text: old_text.clone(),
                segments: b_segs,
            });
            let id2 = result.len() as i64;
            result.push(DiffLine {
                id: id2,
                kind: "added".to_string(),
                text: new_text.clone(),
                segments: a_segs,
            });
            idx += 2;
        } else {
            let id = result.len() as i64;
            match &ops[idx] {
                DiffOp::Unchanged(text) => result.push(DiffLine {
                    id,
                    kind: "unchanged".to_string(),
                    text: text.clone(),
                    segments: vec![DiffSegment {
                        text: text.clone(),
                        is_changed: false,
                    }],
                }),
                DiffOp::Removed(text) => result.push(DiffLine {
                    id,
                    kind: "removed".to_string(),
                    text: text.clone(),
                    segments: vec![DiffSegment {
                        text: text.clone(),
                        is_changed: true,
                    }],
                }),
                DiffOp::Added(text) => result.push(DiffLine {
                    id,
                    kind: "added".to_string(),
                    text: text.clone(),
                    segments: vec![DiffSegment {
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewChangeInput {
    pub index: Option<i64>,
    pub state: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewInput {
    pub id: String,
    pub author_id: String,
    pub created_at: String,
    pub changes: Vec<ReviewChangeInput>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingChangeRef {
    pub review_id: String,
    pub change_offset: usize,
    pub change_index: i64,
    pub author_id: String,
    pub created_at: String,
    pub is_stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDecisionOut {
    pub index: i64,
    pub accept: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkDecisionBatch {
    pub review_id: String,
    pub decisions: Vec<ReviewDecisionOut>,
}

pub fn pending_changes(reviews: &[ReviewInput]) -> Vec<PendingChangeRef> {
    let mut items = Vec::new();
    for review in reviews {
        for (offset, change) in review.changes.iter().enumerate() {
            let state = change.state.as_deref().unwrap_or("").to_lowercase();
            if state == "pending" || state == "stale" {
                items.push(PendingChangeRef {
                    review_id: review.id.clone(),
                    change_offset: offset,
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

pub fn past_review_ids(reviews: &[ReviewInput]) -> Vec<String> {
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

pub fn bulk_decisions(reviews: &[ReviewInput], accept: bool) -> Vec<BulkDecisionBatch> {
    let mut batches = Vec::new();
    for review in reviews {
        let decisions: Vec<ReviewDecisionOut> = review
            .changes
            .iter()
            .enumerate()
            .filter_map(|(offset, change)| {
                if change.state.as_deref().unwrap_or("").to_lowercase() != "pending" {
                    return None;
                }
                Some(ReviewDecisionOut {
                    index: change.index.unwrap_or(offset as i64),
                    accept,
                    reason: None,
                })
            })
            .collect();
        if !decisions.is_empty() {
            batches.push(BulkDecisionBatch {
                review_id: review.id.clone(),
                decisions,
            });
        }
    }
    batches
}

pub fn single_decision(change_index: i64, accept: bool, reason: Option<&str>) -> ReviewDecisionOut {
    let final_reason = if accept {
        None
    } else {
        reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    ReviewDecisionOut {
        index: change_index,
        accept,
        reason: final_reason,
    }
}

// MARK: - Dispatch

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NetworkQueryInput {
    page_id: String,
    nodes: Vec<NetworkNode>,
    links: Vec<NetworkLink>,
}

#[derive(Debug, Deserialize)]
struct MentionTermsInput {
    title: String,
    #[serde(default)]
    properties: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindMentionsInput {
    target_id: String,
    target_title: String,
    #[serde(default)]
    target_properties: Map<String, Value>,
    candidates: Vec<CandidatePageRow>,
    #[serde(default)]
    linked_source_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkFirstInput {
    markdown: String,
    term: String,
    target_title: String,
}

#[derive(Debug, Deserialize)]
struct InferPropInput {
    value: Value,
}

#[derive(Debug, Deserialize)]
struct PropsInput {
    properties: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParsePropInput {
    raw: String,
    prop_type: String,
}

#[derive(Debug, Deserialize)]
struct SetPropInput {
    key: String,
    value: Value,
    properties: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct KeyPropsInput {
    key: String,
    properties: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
struct TagPropsInput {
    tag: String,
    properties: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryColsInput {
    rows: Vec<Map<String, Value>>,
    #[serde(default = "default_four")]
    max_columns: usize,
}
fn default_four() -> usize {
    4
}

#[derive(Debug, Deserialize)]
struct TextInput {
    text: String,
}

#[derive(Debug, Deserialize)]
struct CellInput {
    value: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterSortInput {
    rows: Vec<QueryRowInput>,
    filter_text: String,
    sort_kind: String,
    #[serde(default)]
    sort_property: Option<String>,
    ascending: bool,
}

#[derive(Debug, Deserialize)]
struct DiffInput {
    before: String,
    after: String,
}

#[derive(Debug, Deserialize)]
struct ReviewsInput {
    reviews: Vec<ReviewInput>,
}

#[derive(Debug, Deserialize)]
struct BulkDecisionsInput {
    reviews: Vec<ReviewInput>,
    accept: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SingleDecisionInput {
    change_index: i64,
    accept: bool,
    #[serde(default)]
    reason: Option<String>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "panels.backlinks" => {
            let input: NetworkQueryInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&backlinks(&input.page_id, &input.nodes, &input.links))
                .map_err(|e| e.to_string())
        }
        "panels.outgoing_links" => {
            let input: NetworkQueryInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let (resolved, unresolved) = outgoing_links(&input.page_id, &input.nodes, &input.links);
            serde_json::to_string(
                &serde_json::json!({ "resolved": resolved, "unresolved": unresolved }),
            )
            .map_err(|e| e.to_string())
        }
        "panels.mention_terms" => {
            let input: MentionTermsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&mention_terms(&input.title, &input.properties))
                .map_err(|e| e.to_string())
        }
        "panels.find_unlinked_mentions" => {
            let input: FindMentionsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let linked: HashSet<String> = input.linked_source_ids.into_iter().collect();
            let out = find_unlinked_mentions(
                &input.target_id,
                &input.target_title,
                &input.target_properties,
                &input.candidates,
                &linked,
            );
            serde_json::to_string(&out).map_err(|e| e.to_string())
        }
        "panels.link_first_mention" => {
            let input: LinkFirstInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let updated = link_first_mention(&input.markdown, &input.term, &input.target_title);
            serde_json::to_string(&serde_json::json!({ "markdown": updated }))
                .map_err(|e| e.to_string())
        }
        "panels.infer_property_type" => {
            let input: InferPropInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "type": infer_property_type(&input.value)
            }))
            .map_err(|e| e.to_string())
        }
        "panels.editable_properties" => {
            let input: PropsInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&editable_properties(&input.properties))
                .map_err(|e| e.to_string())
        }
        "panels.parse_property_value" => {
            let input: ParsePropInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "value": parse_property_value(&input.raw, &input.prop_type)
            }))
            .map_err(|e| e.to_string())
        }
        "panels.setting_property" => {
            let input: SetPropInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&setting_property(
                &input.key,
                input.value,
                &input.properties,
            ))
            .map_err(|e| e.to_string())
        }
        "panels.removing_property" => {
            let input: KeyPropsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&removing_property(&input.key, &input.properties))
                .map_err(|e| e.to_string())
        }
        "panels.adding_tag" => {
            let input: TagPropsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&adding_tag(&input.tag, &input.properties))
                .map_err(|e| e.to_string())
        }
        "panels.removing_tag" => {
            let input: TagPropsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&removing_tag(&input.tag, &input.properties))
                .map_err(|e| e.to_string())
        }
        "panels.query_table_columns" => {
            let input: QueryColsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&query_table_columns(&input.rows, input.max_columns))
                .map_err(|e| e.to_string())
        }
        "panels.unlink_wiki_text" => {
            let input: TextInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "text": unlink_wiki_text(&input.text)
            }))
            .map_err(|e| e.to_string())
        }
        "panels.format_query_cell" => {
            let input: CellInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({
                "text": format_query_cell(input.value.as_ref())
            }))
            .map_err(|e| e.to_string())
        }
        "panels.filter_and_sort_query_rows" => {
            let input: FilterSortInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let ids = filter_and_sort_query_row_ids(
                &input.rows,
                &input.filter_text,
                &input.sort_kind,
                input.sort_property.as_deref(),
                input.ascending,
            );
            serde_json::to_string(&serde_json::json!({ "ids": ids })).map_err(|e| e.to_string())
        }
        "panels.diff_lines" => {
            let input: DiffInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&diff_lines(&input.before, &input.after))
                .map_err(|e| e.to_string())
        }
        "panels.diff_words" => {
            let input: DiffInput = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let (before, after) = diff_words(&input.before, &input.after);
            serde_json::to_string(&serde_json::json!({ "before": before, "after": after }))
                .map_err(|e| e.to_string())
        }
        "panels.pending_changes" => {
            let input: ReviewsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&pending_changes(&input.reviews)).map_err(|e| e.to_string())
        }
        "panels.past_review_ids" => {
            let input: ReviewsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&serde_json::json!({ "ids": past_review_ids(&input.reviews) }))
                .map_err(|e| e.to_string())
        }
        "panels.bulk_decisions" => {
            let input: BulkDecisionsInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&bulk_decisions(&input.reviews, input.accept))
                .map_err(|e| e.to_string())
        }
        "panels.single_decision" => {
            let input: SingleDecisionInput =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            serde_json::to_string(&single_decision(
                input.change_index,
                input.accept,
                input.reason.as_deref(),
            ))
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown panels op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlinked_mentions_skip_protected_ranges_and_partial_words() {
        let mut props = Map::new();
        props.insert(
            "aliases".into(),
            Value::Array(vec![Value::String("North Tower".into())]),
        );
        let candidates = vec![
            CandidatePageRow {
                id: "src2".into(),
                title: "Harbour".into(),
                path: "Locations/Harbour".into(),
                summary: "South of the North Tower along the cliffs.".into(),
            },
            CandidatePageRow {
                id: "src3".into(),
                title: "Notes".into(),
                path: "Notes".into(),
                summary: "Already linked [[Watchtower]] here.".into(),
            },
            CandidatePageRow {
                id: "src4".into(),
                title: "Mixed".into(),
                path: "Mixed".into(),
                summary:
                    "Has [Watchtower](https://example.com) and `Watchtower` plus a plain Watchtower mention."
                        .into(),
            },
            CandidatePageRow {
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
        let kinds: Vec<&str> = lines.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(kinds, vec!["unchanged", "removed", "added", "unchanged"]);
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
