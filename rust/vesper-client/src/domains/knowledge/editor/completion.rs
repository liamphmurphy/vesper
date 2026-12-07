//! Pure Rust port of `KnowledgeCompletionLogic.swift`:
//! trigger detection at UTF-16 caret (`[[`, `[[Target#`, `[[Target^`, `![[`, `#`),
//! candidate filtering/ranking, replacement text/range, and session state transitions.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::syntax::is_inside_code_or_frontmatter;
use crate::domains::knowledge::editor::utf16::{
    Utf16Range, byte_to_utf16, utf16_len, utf16_replace, utf16_slice,
};

const MAX_QUERY_LENGTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TriggerKind {
    Page,
    Heading {
        target: String,
    },
    BlockId {
        target: String,
        uses_hash_prefix: bool,
    },
    Embed,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompletionTrigger {
    pub kind: TriggerKind,
    pub query: String,
    pub replacement_range: Utf16Range,
}

impl CompletionTrigger {
    pub const fn trigger_offset(&self) -> usize {
        self.replacement_range.location
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CandidateKind {
    Page,
    Heading,
    BlockId,
    Embed,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompletionCandidate {
    pub kind: CandidateKind,
    pub title: String,
    pub insert_ref: String,
    pub detail: String,
    pub symbol_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CompletionInsertion {
    pub replacement_range: Utf16Range,
    pub inserted_text: String,
    pub new_caret_utf16: usize,
}

fn escaped_trailing_backslashes_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|[^\\])(?:\\\\)*\\$").unwrap())
}

fn closing_brackets_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[^\[\]\n]*\]\]").unwrap())
}

fn trailing_tag_chars_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{L}\p{N}_/-]*").unwrap())
}

pub fn match_trigger(text: &str, caret_utf16: usize) -> Option<CompletionTrigger> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if caret_utf16 > units.len() {
        return None;
    }

    let line_start = find_line_start(&units, caret_utf16);
    let line_end = find_line_end(&units, caret_utf16);
    let before = utf16_slice(text, Utf16Range::new(line_start, caret_utf16 - line_start));
    let after = utf16_slice(text, Utf16Range::new(caret_utf16, line_end - caret_utf16));

    let matched = match_bracket_trigger(before, after, line_start, caret_utf16)
        .or_else(|| match_tag_trigger(before, after, line_start, caret_utf16))?;

    if is_inside_code_or_frontmatter(caret_utf16, text) {
        return None;
    }
    Some(matched)
}

fn match_bracket_trigger(
    before: &str,
    after: &str,
    line_start: usize,
    caret_utf16: usize,
) -> Option<CompletionTrigger> {
    let open_byte = before.rfind("[[")?;
    let at_u16 = byte_to_utf16(before, open_byte);
    let before_units: Vec<u16> = before.encode_utf16().collect();

    // Reject triple bracket `[[[` or escaped `\[[`.
    if at_u16 > 0 && before_units[at_u16 - 1] == b'[' as u16 {
        return None;
    }
    let prefix_before_open = &before[..open_byte];
    if escaped_trailing_backslashes_re().is_match(prefix_before_open) {
        return None;
    }

    let inner = &before[open_byte + 2..];
    if utf16_len(inner) > MAX_QUERY_LENGTH {
        return None;
    }
    if inner
        .chars()
        .any(|c| matches!(c, '[' | ']' | '\n' | '|' | '\u{FFFC}'))
    {
        return None;
    }

    let is_embed = at_u16 > 0 && before_units[at_u16 - 1] == b'!' as u16;
    let start_utf16 = line_start + at_u16 - usize::from(is_embed);

    let closing_len = closing_brackets_re()
        .find(after)
        .map(|m| utf16_len(m.as_str()))
        .unwrap_or(0);
    let replacement_range = Utf16Range::new(start_utf16, (caret_utf16 - start_utf16) + closing_len);

    if is_embed {
        return Some(CompletionTrigger {
            kind: TriggerKind::Embed,
            query: inner.to_string(),
            replacement_range,
        });
    }

    if let Some(hc) = inner.find("#^") {
        return Some(CompletionTrigger {
            kind: TriggerKind::BlockId {
                target: inner[..hc].to_string(),
                uses_hash_prefix: true,
            },
            query: inner[hc + 2..].to_string(),
            replacement_range,
        });
    }
    if let Some(caret) = inner.find('^') {
        return Some(CompletionTrigger {
            kind: TriggerKind::BlockId {
                target: inner[..caret].to_string(),
                uses_hash_prefix: false,
            },
            query: inner[caret + 1..].to_string(),
            replacement_range,
        });
    }
    if let Some(hash) = inner.find('#') {
        return Some(CompletionTrigger {
            kind: TriggerKind::Heading {
                target: inner[..hash].to_string(),
            },
            query: inner[hash + 1..].to_string(),
            replacement_range,
        });
    }

    Some(CompletionTrigger {
        kind: TriggerKind::Page,
        query: inner.to_string(),
        replacement_range,
    })
}

fn match_tag_trigger(
    before: &str,
    after: &str,
    line_start: usize,
    caret_utf16: usize,
) -> Option<CompletionTrigger> {
    let before_units: Vec<u16> = before.encode_utf16().collect();
    if before_units.is_empty() {
        return None;
    }

    let mut idx = before_units.len();
    while idx > 0 && is_tag_body_utf16_unit(before_units[idx - 1]) {
        idx -= 1;
    }
    if idx == 0 || before_units[idx - 1] != b'#' as u16 {
        return None;
    }

    let hash_pos = idx - 1;
    if hash_pos > 0 && is_word_or_slash_or_hash(before_units[hash_pos - 1]) {
        return None;
    }

    let query = utf16_slice(before, Utf16Range::new(idx, before_units.len() - idx));
    if utf16_len(query) > MAX_QUERY_LENGTH {
        return None;
    }

    let trailing_len = trailing_tag_chars_re()
        .find(after)
        .map(|m| utf16_len(m.as_str()))
        .unwrap_or(0);

    let start_utf16 = line_start + hash_pos;
    let replacement_range =
        Utf16Range::new(start_utf16, (caret_utf16 - start_utf16) + trailing_len);
    Some(CompletionTrigger {
        kind: TriggerKind::Tag,
        query: query.to_string(),
        replacement_range,
    })
}

fn expected_candidate_kind(trigger_kind: &TriggerKind) -> CandidateKind {
    match trigger_kind {
        TriggerKind::Page => CandidateKind::Page,
        TriggerKind::Heading { .. } => CandidateKind::Heading,
        TriggerKind::BlockId { .. } => CandidateKind::BlockId,
        TriggerKind::Embed => CandidateKind::Embed,
        TriggerKind::Tag => CandidateKind::Tag,
    }
}

pub fn rank_candidates(
    candidates: &[CompletionCandidate],
    trigger: &CompletionTrigger,
    limit: Option<usize>,
) -> Vec<CompletionCandidate> {
    let expected = expected_candidate_kind(&trigger.kind);
    let query = trigger.query.trim().to_lowercase();

    let matching_kind: Vec<CompletionCandidate> = candidates
        .iter()
        .filter(|c| c.kind == expected)
        .cloned()
        .collect();

    if query.is_empty() {
        let mut sorted = matching_kind;
        sorted.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| {
                    a.insert_ref
                        .to_lowercase()
                        .cmp(&b.insert_ref.to_lowercase())
                })
        });
        if let Some(lim) = limit {
            sorted.truncate(lim);
        }
        return sorted;
    }

    let mut scored: Vec<(CompletionCandidate, i32)> = matching_kind
        .into_iter()
        .filter_map(|c| match_score(&c, &query).map(|s| (c, s)))
        .collect();

    scored.sort_by(|(ac, a_score), (bc, b_score)| {
        b_score
            .cmp(a_score)
            .then_with(|| ac.title.chars().count().cmp(&bc.title.chars().count()))
            .then_with(|| ac.title.to_lowercase().cmp(&bc.title.to_lowercase()))
            .then_with(|| {
                ac.insert_ref
                    .to_lowercase()
                    .cmp(&bc.insert_ref.to_lowercase())
            })
    });

    let mut ranked: Vec<CompletionCandidate> = scored.into_iter().map(|(c, _)| c).collect();
    if let Some(lim) = limit {
        ranked.truncate(lim);
    }
    ranked
}

fn match_score(candidate: &CompletionCandidate, query: &str) -> Option<i32> {
    let title = candidate.title.to_lowercase();
    let ref_str = candidate.insert_ref.to_lowercase();
    let detail = candidate.detail.to_lowercase();
    let leaf = ref_str.split('/').next_back().unwrap_or(&ref_str);

    if candidate.kind == CandidateKind::Embed
        && let Some(rest) = query.strip_prefix("library:")
    {
        if !ref_str.starts_with("library:") {
            return None;
        }
        let sub_query = rest.trim();
        if sub_query.is_empty() {
            return Some(700);
        }
        return score_fields(&title, &ref_str, leaf, &detail, sub_query);
    }

    score_fields(&title, &ref_str, leaf, &detail, query)
}

fn score_fields(title: &str, ref_str: &str, leaf: &str, detail: &str, query: &str) -> Option<i32> {
    if title == query || ref_str == query || leaf == query {
        return Some(1000);
    }
    if title.starts_with(query) || leaf.starts_with(query) {
        return Some(800);
    }
    if ref_str.starts_with(query) {
        return Some(700);
    }
    if has_word_prefix_match(title, query) || has_word_prefix_match(ref_str, query) {
        return Some(600);
    }
    if title.contains(query) {
        return Some(500);
    }
    if ref_str.contains(query) {
        return Some(400);
    }
    if !detail.is_empty() && detail.contains(query) {
        return Some(250);
    }
    if is_subsequence(query, title) || is_subsequence(query, leaf) {
        return Some(200);
    }
    None
}

fn has_word_prefix_match(haystack: &str, query: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| part.starts_with(query))
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut needle_chars = needle.chars();
    let mut current = needle_chars.next();
    for ch in haystack.chars() {
        let Some(target) = current else {
            return true;
        };
        if ch == target {
            current = needle_chars.next();
        }
    }
    current.is_none()
}

pub fn insertion(
    candidate: &CompletionCandidate,
    trigger: &CompletionTrigger,
) -> CompletionInsertion {
    let text = match &trigger.kind {
        TriggerKind::Page => format!("[[{}]]", candidate.insert_ref),
        TriggerKind::Heading { target } => format!("[[{target}#{}]]", candidate.insert_ref),
        TriggerKind::BlockId {
            target,
            uses_hash_prefix,
        } => {
            let clean_id = candidate
                .insert_ref
                .strip_prefix('^')
                .unwrap_or(&candidate.insert_ref);
            let sep = if *uses_hash_prefix { "#^" } else { "^" };
            format!("[[{target}{sep}{clean_id}]]")
        }
        TriggerKind::Embed => format!("![[{}]]", candidate.insert_ref),
        TriggerKind::Tag => {
            let clean_tag = candidate
                .insert_ref
                .strip_prefix('#')
                .unwrap_or(&candidate.insert_ref);
            format!("#{clean_tag}")
        }
    };
    let inserted_len = utf16_len(&text);
    CompletionInsertion {
        replacement_range: trigger.replacement_range,
        inserted_text: text,
        new_caret_utf16: trigger.replacement_range.location + inserted_len,
    }
}

pub fn apply_insertion(ins: &CompletionInsertion, text: &str) -> String {
    utf16_replace(text, ins.replacement_range, &ins.inserted_text)
        .unwrap_or_else(|| text.to_string())
}

pub fn move_selection(active_index: usize, candidate_count: usize, delta: i64) -> usize {
    if candidate_count == 0 {
        return 0;
    }
    let count = candidate_count as i64;
    let next = ((active_index as i64 + delta) % count + count) % count;
    next as usize
}

fn find_line_start(units: &[u16], offset: usize) -> usize {
    let mut idx = offset;
    while idx > 0 && units[idx - 1] != 0x0A {
        idx -= 1;
    }
    idx
}

fn find_line_end(units: &[u16], offset: usize) -> usize {
    let mut idx = offset;
    while idx < units.len() && units[idx] != 0x0A && units[idx] != 0x0D {
        idx += 1;
    }
    idx
}

fn is_tag_body_utf16_unit(unit: u16) -> bool {
    if matches!(unit, 0x5F | 0x2F | 0x2D) {
        return true;
    }
    char::from_u32(unit as u32).is_some_and(|c| c.is_alphanumeric())
}

fn is_word_or_slash_or_hash(unit: u16) -> bool {
    if matches!(unit, 0x5F | 0x2F | 0x23) {
        return true;
    }
    char::from_u32(unit as u32).is_some_and(|c| c.is_alphanumeric())
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeCompletionTriggerKind {
    Page,
    Heading {
        target: String,
    },
    BlockId {
        target: String,
        uses_hash_prefix: bool,
    },
    Embed,
    Tag,
}

impl From<TriggerKind> for KeCompletionTriggerKind {
    fn from(k: TriggerKind) -> Self {
        match k {
            TriggerKind::Page => Self::Page,
            TriggerKind::Heading { target } => Self::Heading { target },
            TriggerKind::BlockId {
                target,
                uses_hash_prefix,
            } => Self::BlockId {
                target,
                uses_hash_prefix,
            },
            TriggerKind::Embed => Self::Embed,
            TriggerKind::Tag => Self::Tag,
        }
    }
}

impl From<KeCompletionTriggerKind> for TriggerKind {
    fn from(k: KeCompletionTriggerKind) -> Self {
        match k {
            KeCompletionTriggerKind::Page => Self::Page,
            KeCompletionTriggerKind::Heading { target } => Self::Heading { target },
            KeCompletionTriggerKind::BlockId {
                target,
                uses_hash_prefix,
            } => Self::BlockId {
                target,
                uses_hash_prefix,
            },
            KeCompletionTriggerKind::Embed => Self::Embed,
            KeCompletionTriggerKind::Tag => Self::Tag,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeCompletionTrigger {
    pub kind: KeCompletionTriggerKind,
    pub query: String,
    pub replacement_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
}

impl From<CompletionTrigger> for KeCompletionTrigger {
    fn from(t: CompletionTrigger) -> Self {
        Self {
            kind: t.kind.into(),
            query: t.query,
            replacement_range: t.replacement_range.into(),
        }
    }
}

impl From<KeCompletionTrigger> for CompletionTrigger {
    fn from(t: KeCompletionTrigger) -> Self {
        Self {
            kind: t.kind.into(),
            query: t.query,
            replacement_range: t.replacement_range.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeCompletionCandidateKind {
    Page,
    Heading,
    BlockId,
    Embed,
    Tag,
}

impl From<CandidateKind> for KeCompletionCandidateKind {
    fn from(k: CandidateKind) -> Self {
        match k {
            CandidateKind::Page => Self::Page,
            CandidateKind::Heading => Self::Heading,
            CandidateKind::BlockId => Self::BlockId,
            CandidateKind::Embed => Self::Embed,
            CandidateKind::Tag => Self::Tag,
        }
    }
}

impl From<KeCompletionCandidateKind> for CandidateKind {
    fn from(k: KeCompletionCandidateKind) -> Self {
        match k {
            KeCompletionCandidateKind::Page => Self::Page,
            KeCompletionCandidateKind::Heading => Self::Heading,
            KeCompletionCandidateKind::BlockId => Self::BlockId,
            KeCompletionCandidateKind::Embed => Self::Embed,
            KeCompletionCandidateKind::Tag => Self::Tag,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeCompletionCandidate {
    pub kind: KeCompletionCandidateKind,
    pub title: String,
    pub insert_ref: String,
    pub detail: String,
    pub symbol_name: Option<String>,
}

impl From<CompletionCandidate> for KeCompletionCandidate {
    fn from(c: CompletionCandidate) -> Self {
        Self {
            kind: c.kind.into(),
            title: c.title,
            insert_ref: c.insert_ref,
            detail: c.detail,
            symbol_name: c.symbol_name,
        }
    }
}

impl From<KeCompletionCandidate> for CompletionCandidate {
    fn from(c: KeCompletionCandidate) -> Self {
        Self {
            kind: c.kind.into(),
            title: c.title,
            insert_ref: c.insert_ref,
            detail: c.detail,
            symbol_name: c.symbol_name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeCompletionInsertion {
    pub replacement_range: crate::domains::knowledge::editor::utf16::KeUtf16Range,
    pub inserted_text: String,
    pub new_caret_utf16: i64,
}

impl From<CompletionInsertion> for KeCompletionInsertion {
    fn from(i: CompletionInsertion) -> Self {
        Self {
            replacement_range: i.replacement_range.into(),
            inserted_text: i.inserted_text,
            new_caret_utf16: i.new_caret_utf16 as i64,
        }
    }
}

impl From<KeCompletionInsertion> for CompletionInsertion {
    fn from(i: KeCompletionInsertion) -> Self {
        Self {
            replacement_range: i.replacement_range.into(),
            inserted_text: i.inserted_text,
            new_caret_utf16: i.new_caret_utf16.max(0) as usize,
        }
    }
}

#[uniffi::export]
pub fn ke_completion_match_trigger(text: String, caret_utf16: i64) -> Option<KeCompletionTrigger> {
    match_trigger(&text, caret_utf16.max(0) as usize).map(Into::into)
}

#[uniffi::export]
pub fn ke_completion_rank_candidates(
    candidates: Vec<KeCompletionCandidate>,
    trigger: KeCompletionTrigger,
    limit: Option<i64>,
) -> Vec<KeCompletionCandidate> {
    let converted: Vec<CompletionCandidate> = candidates.into_iter().map(Into::into).collect();
    let trig: CompletionTrigger = trigger.into();
    rank_candidates(&converted, &trig, limit.map(|l| l.max(0) as usize))
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn ke_completion_insertion(
    candidate: KeCompletionCandidate,
    trigger: KeCompletionTrigger,
) -> KeCompletionInsertion {
    let c: CompletionCandidate = candidate.into();
    let t: CompletionTrigger = trigger.into();
    insertion(&c, &t).into()
}

#[uniffi::export]
pub fn ke_completion_apply_insertion(insertion: KeCompletionInsertion, text: String) -> String {
    let i: CompletionInsertion = insertion.into();
    apply_insertion(&i, &text)
}

#[uniffi::export]
pub fn ke_completion_move_selection(active_index: i64, candidate_count: i64, delta: i64) -> i64 {
    move_selection(
        active_index.max(0) as usize,
        candidate_count.max(0) as usize,
        delta,
    ) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_embed_and_tag_completion_with_emoji_offset() {
        let text = "🎲 Check [[Arch";
        let trigger = match_trigger(text, utf16_len(text)).unwrap();
        assert_eq!(trigger.kind, TriggerKind::Page);
        assert_eq!(trigger.query, "Arch");
        // "🎲 Check " = 2 + 7 = 9 UTF-16 units
        assert_eq!(trigger.replacement_range.location, 9);

        let candidates = vec![
            CompletionCandidate {
                kind: CandidateKind::Page,
                title: "Old Archive".into(),
                insert_ref: "Old Archive".into(),
                detail: "Old".into(),
                symbol_name: None,
            },
            CompletionCandidate {
                kind: CandidateKind::Page,
                title: "Architecture".into(),
                insert_ref: "Architecture".into(),
                detail: "Docs".into(),
                symbol_name: None,
            },
        ];
        let ranked = rank_candidates(&candidates, &trigger, None);
        assert_eq!(ranked[0].title, "Architecture");
        let ins = insertion(&ranked[0], &trigger);
        assert_eq!(apply_insertion(&ins, text), "🎲 Check [[Architecture]]");
    }

    #[test]
    fn library_embed_prefix_filtering() {
        let candidates = vec![
            CompletionCandidate {
                kind: CandidateKind::Embed,
                title: "map.png".into(),
                insert_ref: "attachment:aaa/map.png".into(),
                detail: "Image".into(),
                symbol_name: None,
            },
            CompletionCandidate {
                kind: CandidateKind::Embed,
                title: "Harbour map".into(),
                insert_ref: "library:111/Harbour map".into(),
                detail: "Library · Image".into(),
                symbol_name: None,
            },
        ];
        let trigger = match_trigger("![[library:Harbour", 18).unwrap();
        let ranked = rank_candidates(&candidates, &trigger, None);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].title, "Harbour map");
    }
}
