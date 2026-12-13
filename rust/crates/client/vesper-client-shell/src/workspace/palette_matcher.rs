//! Local fuzzy title matching for the Command Palette (`⌘K`), built on `nucleo-matcher`.
//!
//! The palette loads the titles it already has (chats, pages, personas, spaces, recents) into a
//! [`PlMatcher`] once when it opens, then calls [`PlMatcher::matches`] on every keystroke so rows
//! show in the first frame, before the server answers. One call in, one ranked list out.
//!
//! Ranking: smart-case fuzzy match (an uppercase letter in the query makes it case-sensitive),
//! grouped into tiers so the obvious hit wins: exact title, then title prefix, then a word in the
//! title starting with the query, then any fuzzy match. Within a tier the nucleo score decides
//! (it already rewards word-boundary and consecutive matches), then recency, then the shorter
//! title, then input order.

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// One searchable target the palette already knows about.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlCandidate {
    /// Target id (chat id, page id, persona id, space id, recent href…).
    pub id: String,
    /// Target kind, e.g. `chat`, `page`, `people`, `space`, `recent`. With `id` it is the
    /// dedupe key the palette uses when server hits arrive.
    pub kind: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub href: Option<String>,
    /// RFC 3339 timestamp; newer wins ties. Unparseable or missing sorts last.
    pub updated_at: Option<String>,
}

/// One local hit, best first.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlMatch {
    /// Index into the candidates last passed to `set_candidates`.
    pub index: u32,
    pub id: String,
    pub kind: String,
    /// Higher is better; only comparable within one `matches` call.
    pub score: u32,
    /// Matched offsets in `title`, ascending, for highlighting. Offsets count grapheme
    /// clusters (nucleo segments non-ASCII text into graphemes), i.e. Swift `Character`s;
    /// for ASCII and precomposed text that is the same as chars.
    pub positions: Vec<u32>,
}

/// Tier weight: keeps tiers apart whatever the nucleo score (which stays far below this for
/// palette-length titles and queries).
const TIER_WEIGHT: u32 = 1 << 20;
const TIER_EXACT: u32 = 3;
const TIER_PREFIX: u32 = 2;
const TIER_WORD_PREFIX: u32 = 1;
const TIER_FUZZY: u32 = 0;

struct Entry {
    candidate: PlCandidate,
    /// Lower-cased title for the tier checks on lower-case queries.
    title_lower: String,
    /// Epoch seconds, `f64::NEG_INFINITY` when unknown.
    updated: f64,
}

struct Inner {
    entries: Vec<Entry>,
    matcher: Matcher,
}

/// Holds the palette's local candidates and matches queries against their titles.
#[derive(uniffi::Object)]
pub struct PlMatcher {
    inner: Mutex<Inner>,
}

impl Default for PlMatcher {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: Vec::new(),
                matcher: Matcher::new(Config::DEFAULT),
            }),
        }
    }
}

#[uniffi::export]
impl PlMatcher {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Replaces every candidate. Call once per palette open (or when the source lists change),
    /// not per keystroke.
    pub fn set_candidates(&self, candidates: Vec<PlCandidate>) {
        let entries = candidates
            .into_iter()
            .map(|candidate| Entry {
                title_lower: candidate.title.to_lowercase(),
                updated: candidate
                    .updated_at
                    .as_deref()
                    .and_then(vesper_client_foundation::parse_rfc3339)
                    .unwrap_or(f64::NEG_INFINITY),
                candidate,
            })
            .collect();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.entries = entries;
    }

    pub fn candidate_count(&self) -> u32 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        u32::try_from(inner.entries.len()).unwrap_or(u32::MAX)
    }

    /// Up to `limit` candidates whose title matches `query`, best first. A blank query or a zero
    /// limit returns nothing.
    pub fn matches(&self, query: String, limit: u32) -> Vec<PlMatch> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Inner { entries, matcher } = &mut *guard;

        let pattern = Pattern::new(
            query,
            CaseMatching::Smart,
            Normalization::Smart,
            AtomKind::Fuzzy,
        );
        let case_sensitive = query.chars().any(char::is_uppercase);
        let query_cmp = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };

        let mut buf = Vec::new();
        let mut scored: Vec<(usize, u32)> = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let haystack = Utf32Str::new(&entry.candidate.title, &mut buf);
            let Some(base) = pattern.score(haystack, matcher) else {
                continue;
            };
            let title = if case_sensitive {
                entry.candidate.title.as_str()
            } else {
                entry.title_lower.as_str()
            };
            let tier = tier(title, &query_cmp);
            let score = tier
                .saturating_mul(TIER_WEIGHT)
                .saturating_add(base.min(TIER_WEIGHT - 1));
            scored.push((i, score));
        }

        scored.sort_by(|&(ai, a_score), &(bi, b_score)| {
            let (a, b) = (&entries[ai], &entries[bi]);
            b_score
                .cmp(&a_score)
                .then_with(|| b.updated.partial_cmp(&a.updated).unwrap_or(Ordering::Equal))
                .then_with(|| {
                    a.candidate
                        .title
                        .chars()
                        .count()
                        .cmp(&b.candidate.title.chars().count())
                })
                .then_with(|| ai.cmp(&bi))
        });
        scored.truncate(limit as usize);

        let mut positions = Vec::new();
        scored
            .into_iter()
            .map(|(i, score)| {
                let entry = &entries[i];
                positions.clear();
                let haystack = Utf32Str::new(&entry.candidate.title, &mut buf);
                let _ = pattern.indices(haystack, matcher, &mut positions);
                positions.sort_unstable();
                positions.dedup();
                PlMatch {
                    index: u32::try_from(i).unwrap_or(u32::MAX),
                    id: entry.candidate.id.clone(),
                    kind: entry.candidate.kind.clone(),
                    score,
                    positions: positions.clone(),
                }
            })
            .collect()
    }
}

/// Which ranking tier `title` falls in for `query` (both already case-folded alike).
fn tier(title: &str, query: &str) -> u32 {
    let title = title.trim();
    if title == query {
        return TIER_EXACT;
    }
    if title.starts_with(query) {
        return TIER_PREFIX;
    }
    let first_word = query.split_whitespace().next().unwrap_or(query);
    let word_prefix = title
        .char_indices()
        .filter(|&(i, _)| {
            i > 0
                && title[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|prev| !prev.is_alphanumeric())
        })
        .any(|(i, _)| title[i..].starts_with(first_word));
    if word_prefix {
        TIER_WORD_PREFIX
    } else {
        TIER_FUZZY
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, title: &str, updated_at: Option<&str>) -> PlCandidate {
        PlCandidate {
            id: id.to_string(),
            kind: "page".to_string(),
            title: title.to_string(),
            subtitle: None,
            href: Some(format!("/knowledge/{id}")),
            updated_at: updated_at.map(str::to_string),
        }
    }

    fn ids(matches: &[PlMatch]) -> Vec<&str> {
        matches.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn blank_query_or_zero_limit_returns_nothing() {
        let m = PlMatcher::new();
        m.set_candidates(vec![cand("a", "Alpha", None)]);
        assert!(m.matches(String::new(), 10).is_empty());
        assert!(m.matches("   ".into(), 10).is_empty());
        assert!(m.matches("al".into(), 0).is_empty());
        assert_eq!(m.candidate_count(), 1);
    }

    #[test]
    fn fuzzy_matches_and_skips_non_matches() {
        let m = PlMatcher::new();
        m.set_candidates(vec![
            cand("a", "Release checklist", None),
            cand("b", "Roadmap", None),
        ]);
        let got = m.matches("rlschk".into(), 10);
        assert_eq!(ids(&got), vec!["a"]);
        assert_eq!(got[0].index, 0);
    }

    #[test]
    fn prefix_beats_word_start_beats_fuzzy() {
        let m = PlMatcher::new();
        m.set_candidates(vec![
            cand("fuzzy", "Explain the lantern", None),
            cand("word", "Quarterly plan review", None),
            cand("prefix", "Plan for Q3", None),
            cand("exact", "plan", None),
        ]);
        let got = m.matches("plan".into(), 10);
        assert_eq!(ids(&got), vec!["exact", "prefix", "word", "fuzzy"]);
    }

    #[test]
    fn ties_break_by_recency_then_length() {
        let m = PlMatcher::new();
        m.set_candidates(vec![
            cand("old", "Notes", Some("2025-01-01T00:00:00Z")),
            cand("unknown", "Notes", None),
            cand("new", "Notes", Some("2026-06-01T12:00:00Z")),
        ]);
        let got = m.matches("notes".into(), 10);
        assert_eq!(ids(&got), vec!["new", "old", "unknown"]);
    }

    #[test]
    fn smart_case() {
        let m = PlMatcher::new();
        m.set_candidates(vec![
            cand("lower", "vesper", None),
            cand("upper", "Vesper", None),
        ]);
        let lower = m.matches("vesper".into(), 10);
        assert_eq!(lower.len(), 2);
        let upper = m.matches("Ves".into(), 10);
        assert_eq!(ids(&upper), vec!["upper"]);
    }

    #[test]
    fn positions_are_sorted_offsets() {
        let m = PlMatcher::new();
        m.set_candidates(vec![cand("a", "Café menu", None)]);
        let got = m.matches("menu".into(), 10);
        assert_eq!(got[0].positions, vec![5, 6, 7, 8]);
        let multi = m.matches("menu caf".into(), 10);
        assert_eq!(multi[0].positions, vec![0, 1, 2, 5, 6, 7, 8]);
    }

    #[test]
    fn limit_truncates_after_ranking() {
        let m = PlMatcher::new();
        m.set_candidates(vec![
            cand("c", "Design notes", None),
            cand("b", "Design", None),
            cand("a", "Old design", None),
        ]);
        let got = m.matches("design".into(), 1);
        assert_eq!(ids(&got), vec!["b"]);
    }

    #[test]
    fn set_candidates_replaces() {
        let m = PlMatcher::new();
        m.set_candidates(vec![cand("a", "Alpha", None)]);
        m.set_candidates(vec![cand("b", "Beta", None)]);
        assert!(m.matches("alpha".into(), 10).is_empty());
        assert_eq!(ids(&m.matches("beta".into(), 10)), vec!["b"]);
    }
}
