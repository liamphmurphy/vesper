//! Highlighted snippets in the `«…»` markers the palette and the MCP tools
//! already render.
//!
//! Tantivy's own snippet generator only knows exact terms, so it can't mark a
//! word matched as a prefix or a typo. This one works on the stored text:
//! a word is marked when it starts with a query word's stem (so "running"
//! marks for "run") or, for the word still being typed, with what was typed.

use crate::query::Word;
use crate::schema::{plain_analyzer, tokens};

pub const OPEN: char = '«';
pub const CLOSE: char = '»';

/// About how many words a snippet shows, like `ts_headline`'s MaxWords=30.
const WINDOW_WORDS: usize = 30;

struct Span {
    start: usize,
    end: usize,
    hit: bool,
}

fn fold(word: &str) -> String {
    if word.is_ascii() {
        return word.to_ascii_lowercase();
    }
    let mut an = plain_analyzer();
    tokens(&mut an, word).concat()
}

fn matches(folded: &str, words: &[(Word, bool)]) -> bool {
    words.iter().any(|(w, prefix)| {
        folded == w.plain
            || folded == w.stem
            || (w.stem.chars().count() >= 3 && folded.starts_with(&w.stem))
            || (*prefix && !w.plain.is_empty() && folded.starts_with(&w.plain))
    })
}

/// The words of `text` (alphanumeric runs) with whether each matches.
fn spans(text: &str, words: &[(Word, bool)]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let push = |s: usize, e: usize, out: &mut Vec<Span>| {
        let hit = matches(&fold(&text[s..e]), words);
        out.push(Span {
            start: s,
            end: e,
            hit,
        });
    };
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            push(s, i, &mut out);
        }
    }
    if let Some(s) = start {
        push(s, text.len(), &mut out);
    }
    out
}

/// A window of `text` around its densest cluster of matches, with matches
/// wrapped in `«…»` and whitespace collapsed. Without a match it is the
/// start of the text, unmarked, like `ts_headline`.
pub fn snippet(text: &str, words: &[(Word, bool)]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let spans = spans(text, words);
    if spans.is_empty() {
        return String::new();
    }
    let n = spans.len();
    let win = WINDOW_WORDS.min(n);
    // The window with the most matches; ties go to the earliest.
    let mut best = 0;
    let mut best_hits = 0;
    let mut hits = spans[..win].iter().filter(|s| s.hit).count();
    if hits > best_hits {
        best_hits = hits;
    }
    for start in 1..=(n - win) {
        if spans[start - 1].hit {
            hits -= 1;
        }
        if spans[start + win - 1].hit {
            hits += 1;
        }
        if hits > best_hits {
            best_hits = hits;
            best = start;
        }
    }
    // Start a few words before the first match, so it reads in context.
    if best_hits > 0
        && let Some(first) = spans[best..best + win].iter().position(|s| s.hit)
    {
        let lead = first.saturating_sub(3);
        best = (best + lead).min(n - win);
    }
    let window = &spans[best..best + win];
    let mut out = String::new();
    if best > 0 {
        out.push('…');
    }
    let mut cursor = window[0].start;
    for s in window {
        push_collapsed(&mut out, &text[cursor..s.start]);
        if s.hit {
            out.push(OPEN);
            out.push_str(&text[s.start..s.end]);
            out.push(CLOSE);
        } else {
            out.push_str(&text[s.start..s.end]);
        }
        cursor = s.end;
    }
    if best + win < n {
        out.push('…');
    }
    out
}

/// Appends the text between two words, with runs of whitespace as one space.
fn push_collapsed(out: &mut String, between: &str) {
    let mut last_space = false;
    for c in between.chars() {
        if c.is_whitespace() {
            if !last_space {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
}

/// Whether any word of `text` matches: a cheap check for "did the title match".
pub fn has_match(text: &str, words: &[(Word, bool)]) -> bool {
    spans(text, words).iter().any(|s| s.hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::parse;

    fn snip(text: &str, q: &str) -> String {
        snippet(text, &parse(q, true).highlight_words())
    }

    #[test]
    fn marks_stems_prefixes_and_folds() {
        assert_eq!(
            snip("We were running late", "run "),
            "We were «running» late"
        );
        assert_eq!(snip("Vesper is fast", "vesp"), "«Vesper» is fast");
        assert_eq!(snip("Le café ouvert", "cafe "), "Le «café» ouvert");
    }

    #[test]
    fn windows_around_the_match() {
        let mut text = String::new();
        for i in 0..100 {
            text.push_str(&format!("w{i} "));
        }
        text.push_str("needle");
        for i in 0..100 {
            text.push_str(&format!(" x{i}"));
        }
        let s = snip(&text, "needle ");
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.contains("«needle»"), "{s}");
        assert!(s.contains("w99"), "keeps a little context before: {s}");
    }

    #[test]
    fn collapses_whitespace_and_falls_back_to_the_start() {
        assert_eq!(snip("one\n\n  two", "zzz "), "one two");
        assert_eq!(snip("", "a"), "");
    }
}
