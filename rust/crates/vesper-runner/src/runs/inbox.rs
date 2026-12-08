//! Inbox item classification. Port of `server/internal/runs/inbox.go`.

use std::sync::LazyLock;

use regex::Regex;

#[allow(clippy::expect_used)]
static CODE_FENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```.*?(```|$)").expect("static regex"));
#[allow(clippy::expect_used)]
static INLINE_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`[^`\n]*`").expect("static regex"));
#[allow(clippy::expect_used)]
static QUOTE_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*>.*$").expect("static regex"));
#[allow(clippy::expect_used)]
static LINK_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"https?://\S*[^\s?.,;:!)]").expect("static regex"));

/// Classifies an inbox item into Needs you (`true`) vs Updates (`false`): news
/// that asks the person nothing. Failed scheduled runs elevate to Needs you;
/// successful scheduled runs stay calm Updates. A mention is news unless it
/// asks a question outside code, quotes, and links.
pub fn inbox_needs_you(kind: &str, body: &str) -> bool {
    match kind {
        "scheduled" => body.starts_with("Failed: "),
        "merged" | "pr_approved" => false,
        "mention" => inbox_asks_question(body),
        _ => true,
    }
}

fn inbox_asks_question(md: &str) -> bool {
    let md = CODE_FENCE.replace_all(md, "");
    let md = QUOTE_LINE.replace_all(&md, "");
    let md = INLINE_CODE.replace_all(&md, "");
    let md = LINK_URL.replace_all(&md, "");
    md.contains('?')
}

#[cfg(test)]
mod tests {
    use super::inbox_needs_you;

    #[test]
    fn kinds_classify_as_in_go() {
        assert!(inbox_needs_you("scheduled", "Failed: boom"));
        assert!(!inbox_needs_you("scheduled", "Done"));
        assert!(!inbox_needs_you("merged", "x?"));
        assert!(!inbox_needs_you("pr_approved", "x?"));
        assert!(inbox_needs_you("approval", "anything"));
    }

    #[test]
    fn a_mention_needs_you_only_for_a_real_question() {
        assert!(inbox_needs_you("mention", "can you look at this?"));
        assert!(!inbox_needs_you("mention", "thanks, merged"));
        assert!(!inbox_needs_you(
            "mention",
            "see `a?b` and https://x.dev/?q=1"
        ));
        assert!(!inbox_needs_you("mention", "```\nwhy?\n```\n> quoted?\nok"));
        assert!(inbox_needs_you("mention", "```\ncode\n```\nreally?"));
    }
}
