//! Markdown-to-speakable prose conversion and lead splitting.
//! Ported from `server/internal/speech/speakable.go`.

use std::sync::LazyLock;

use regex::Regex;

/// How much of a reply a voice reads by default: about 45 seconds.
pub const MAX_WORDS: usize = 120;

/// How much a lead must say before the rest can follow.
pub const LEAD_MIN_WORDS: usize = 8;

#[allow(clippy::expect_used)]
static FENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)(^|\n)\s*(```|~~~).*?(\n\s*(```|~~~)[^\n]*|$)").expect("re"));
#[allow(clippy::expect_used)]
static IMAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)").expect("re"));
#[allow(clippy::expect_used)]
static LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\([^)]*\)").expect("re"));
#[allow(clippy::expect_used)]
static BARE_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<?https?://\S+>?").expect("re"));
#[allow(clippy::expect_used)]
static CITATION_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\[\d+\]").expect("re"));
#[allow(clippy::expect_used)]
static HTML_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").expect("re"));
#[allow(clippy::expect_used)]
static EMPHASIS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\*\*|__|~~|\*|_|`)").expect("re"));
#[allow(clippy::expect_used)]
static LIST_MARKER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*([-*+]|\d+[.)])\s+").expect("re"));
#[allow(clippy::expect_used)]
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*#{1,6}\s+").expect("re"));
#[allow(clippy::expect_used)]
static QUOTE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*>+\s?").expect("re"));
#[allow(clippy::expect_used)]
static SPACES_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("re"));
#[allow(clippy::expect_used)]
static SENTENCE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[^.!?…]+[.!?…]+["')\]]*"#).expect("re"));

/// Converts a markdown reply into one plain paragraph of speakable prose.
/// Returns `(text, word_count)`.
pub fn speakable(md: &str, max_words: usize) -> (String, usize) {
    let md = FENCE_RE.replace_all(md, "\n");
    let mut parts: Vec<String> = Vec::new();
    for raw_line in md.split('\n') {
        if raw_line.trim_start().starts_with('|') {
            continue; // table row
        }
        let line = IMAGE_RE.replace_all(raw_line, "");
        let line = LINK_RE.replace_all(&line, "$1");
        let line = BARE_URL_RE.replace_all(&line, "");
        let line = CITATION_RE.replace_all(&line, "");
        let line = HTML_RE.replace_all(&line, "");
        let line = HEADING_RE.replace_all(&line, "");
        let line = QUOTE_RE.replace_all(&line, "");
        let line = LIST_MARKER_RE.replace_all(&line, "");
        let line = EMPHASIS_RE.replace_all(&line, "");
        let mut line = SPACES_RE.replace_all(&line, " ").trim().to_owned();
        if line.is_empty() {
            continue;
        }
        // A line ending mid-sentence (a heading, a bullet) still ends a thought.
        if let Some(last) = line.chars().last()
            && (!is_unicode_punct(last) || matches!(last, ',' | ';' | ':' | '-'))
        {
            let trimmed = line.trim_end_matches([',', ';', ':', '-', ' ']);
            line = format!("{trimmed}.");
        }
        line = line.replace(" .", ".");
        parts.push(line);
    }
    cap_words(&parts.join(" "), max_words)
}

fn is_unicode_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '…' | '—'
                | '–'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '。'
                | '！'
                | '？'
                | '、'
                | '；'
                | '：'
        )
}

fn cap_words(text: &str, max_words: usize) -> (String, usize) {
    let max_words = if max_words == 0 { MAX_WORDS } else { max_words };
    let total = text.split_whitespace().count();
    if total <= max_words {
        return (text.to_owned(), total);
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut n = 0usize;
    for m in SENTENCE_RE.find_iter(text) {
        let s = m.as_str().trim();
        let w = s.split_whitespace().count();
        if n + w > max_words {
            break;
        }
        kept.push(s);
        n += w;
    }
    if n == 0 {
        let words: Vec<&str> = text.split_whitespace().take(max_words).collect();
        let joined = words.join(" ");
        let trimmed = joined.trim_end_matches(['.', ',', ';', ':']);
        return (format!("{trimmed}…"), max_words);
    }
    (kept.join(" "), n)
}

/// Splits speakable text after its first whole sentences that reach
/// [`LEAD_MIN_WORDS`], so the lead can be voiced and played while the rest is
/// still being voiced. `rest` is empty when the lead is everything.
pub fn split_lead(text: &str) -> (String, String) {
    let mut words = 0usize;
    for m in SENTENCE_RE.find_iter(text) {
        words += m.as_str().split_whitespace().count();
        if words >= LEAD_MIN_WORDS {
            return (
                text[..m.end()].trim().to_owned(),
                text[m.end()..].trim().to_owned(),
            );
        }
    }
    (text.trim().to_owned(), String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speakable_keeps_only_prose() {
        let md = "## Plan\n\nI checked the **runner** and found _two_ bugs [1].\n\n\
            ```go\nfunc main() {}\n```\n\n\
            | a | b |\n|---|---|\n| 1 | 2 |\n\n\
            - First, fix the [lock](https://example.com/lock).\n- Then run `go test`\n\n\
            > Quoted aside\n\nSee https://example.com/x for details ![diagram](x.png)\n\n\
            ```mermaid\ngraph TD\n```\n";
        let (got, words) = speakable(md, 200);
        let want = "Plan. I checked the runner and found two bugs. First, fix the lock. Then run go test. Quoted aside. See for details.";
        assert_eq!(got, want);
        assert_eq!(words, want.split_whitespace().count());
    }

    #[test]
    fn speakable_caps_at_a_sentence() {
        let md = "One two three. Four five six seven. Eight nine ten.";
        assert_eq!(
            speakable(md, 8),
            ("One two three. Four five six seven.".to_owned(), 7)
        );
        assert_eq!(
            speakable("alpha beta gamma delta epsilon", 3),
            ("alpha beta gamma…".to_owned(), 3)
        );
        assert_eq!(speakable("```\nonly code\n```", 50), (String::new(), 0));
    }

    #[test]
    fn split_lead_ends_on_first_sentences_long_enough_to_lead() {
        let cases = [
            (
                "Sure. I checked the runner and it looks fine. Want the logs?",
                "Sure. I checked the runner and it looks fine.",
                "Want the logs?",
            ),
            (
                "The runner restarted cleanly after the deploy finished. Nothing else changed.",
                "The runner restarted cleanly after the deploy finished.",
                "Nothing else changed.",
            ),
            (
                "Too short to split. Really.",
                "Too short to split. Really.",
                "",
            ),
            (
                "This first sentence is long enough to lead. and then some words…",
                "This first sentence is long enough to lead.",
                "and then some words…",
            ),
            (
                "no punctuation at all here",
                "no punctuation at all here",
                "",
            ),
            ("", "", ""),
        ];
        for (text, want_lead, want_rest) in cases {
            let (lead, rest) = split_lead(text);
            assert_eq!(
                (lead.as_str(), rest.as_str()),
                (want_lead, want_rest),
                "{text:?}"
            );
        }
    }
}
