//! Port of `server/internal/links/parse.go`.

use std::sync::LazyLock;

use regex::Regex;

/// One `[[link]]` as written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ref {
    /// Byte offset within its source line.
    pub start: usize,
    pub end: usize,
    /// The whole `[[…]]` (with `!` for embeds).
    pub raw: String,
    /// Before `#` and `|`, trimmed.
    pub target: String,
    /// Heading text after `#`, as written.
    pub anchor: String,
    /// After `|`.
    pub display: String,
    /// `![[…]]`.
    pub embed: bool,
    /// The line around the link, markup stripped.
    pub snippet: String,
    /// 0-based.
    pub line: usize,
}

// The patterns are constants, so compiling them cannot fail.
#[allow(clippy::expect_used)]
static WIKILINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(!?)\[\[([^\[\]\n]+?)\]\]").expect("wikilink pattern"));
#[allow(clippy::expect_used)]
static CODE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`+[^`\n]*`+").expect("code span pattern"));
#[allow(clippy::expect_used)]
pub(crate) static LIST_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\t\n\f\r ]*(?:[-*+]|[0-9]+[.)]|>|#{1,6})[\t\n\f\r ]+").expect("list marker")
});
// Only * and ~~ are stripped: underscores and backticks are usually
// identifiers (ledger_entries) worth keeping.
#[allow(clippy::expect_used)]
static EMPHASIS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\*{1,3}|~~").expect("emphasis pattern"));
#[allow(clippy::expect_used)]
static WORD_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{Nd}]+").expect("word run pattern"));

const SNIPPET_MAX: usize = 200;

/// The fence a line opens or closes (` ``` ` or `~~~` after at most three
/// spaces), or `""` if it isn't a fence line.
pub(crate) fn fence_marker(line: &str) -> &'static str {
    let mut line = line;
    for _ in 0..3 {
        match line.strip_prefix(' ') {
            Some(rest) => line = rest,
            None => break,
        }
    }
    if line.starts_with("```") {
        "```"
    } else if line.starts_with("~~~") {
        "~~~"
    } else {
        ""
    }
}

/// The lines Go's `strings.Split(md, "\n")` visits in `Parse`'s loop: the
/// final empty piece after a trailing newline is not a line.
pub(crate) fn lines_of(md: &str) -> impl Iterator<Item = &str> {
    let mut it = md.split('\n').peekable();
    std::iter::from_fn(move || {
        let line = it.next()?;
        if line.is_empty() && it.peek().is_none() {
            None
        } else {
            Some(line)
        }
    })
}

/// Returns the links in a markdown body in document order, skipping fenced
/// code blocks and inline code spans.
pub fn parse(md: &str) -> Vec<Ref> {
    let mut out = Vec::new();
    let mut in_fence = "";
    for (i, line) in lines_of(md).enumerate() {
        let line = line.trim_end_matches('\r');
        let f = fence_marker(line);
        if !f.is_empty() {
            if in_fence.is_empty() {
                in_fence = f;
            } else if in_fence == f {
                in_fence = "";
            }
            continue;
        }
        // Most lines hold no link; skip the regexps for them. Blanking code
        // spans only removes brackets, so it can't make a "[[".
        if !in_fence.is_empty() || !line.contains("[[") {
            continue;
        }
        // Blank out code spans so positions still line up with the original.
        let scan = CODE_SPAN.replace_all(line, |c: &regex::Captures<'_>| " ".repeat(c[0].len()));
        for caps in WIKILINK.captures_iter(&scan) {
            let (Some(whole), Some(bang), Some(inner)) = (caps.get(0), caps.get(1), caps.get(2))
            else {
                continue;
            };
            let mut r = split(&line[inner.range()]);
            if r.target.is_empty() && r.anchor.is_empty() {
                continue;
            }
            r.raw = line[whole.range()].to_owned();
            r.start = whole.start();
            r.end = whole.end();
            r.embed = !bang.as_str().is_empty();
            r.line = i;
            r.snippet = snippet(line, whole.start(), whole.end());
            out.push(r);
        }
    }
    out
}

/// Reads `Target#Anchor|Display`. In tables `\|` stands for `|`.
fn split(inner: &str) -> Ref {
    let mut inner = inner.replace("\\|", "|");
    let mut r = Ref::default();
    if let Some((t, d)) = inner.split_once('|') {
        r.display = d.trim().to_owned();
        inner = t.to_owned();
    }
    if let Some((t, a)) = inner.split_once('#') {
        r.anchor = a.trim().to_owned();
        inner = t.to_owned();
    }
    r.target = trim_kind_prefix(inner.trim()).to_owned();
    r
}

/// Drops the `page:` or `wiki:` that chat entity cards put before a page path
/// (`[[page:Decisions/Roadmap]]`). A space after the colon means it is a title
/// (`Page: Intro`), which stays whole.
pub fn trim_kind_prefix(target: &str) -> &str {
    for kind in ["page:", "wiki:"] {
        let bytes = target.as_bytes();
        if bytes.len() > kind.len()
            && bytes[..kind.len()].eq_ignore_ascii_case(kind.as_bytes())
            && bytes[kind.len()] != b' '
        {
            // The prefix is ASCII, so `kind.len()` is a char boundary.
            return &target[kind.len()..];
        }
    }
    target
}

/// Reads a single reference as a person or agent would type it:
/// `Rollback runbook`, `[[ADR-012#Decision]]`, `PAY-214`.
pub fn parse_ref(s: &str) -> Ref {
    let s = s.trim();
    let s = s.strip_prefix('!').unwrap_or(s);
    let s = match s.strip_prefix("[[").and_then(|r| r.strip_suffix("]]")) {
        Some(inner) if s.len() >= 4 => inner,
        _ => s,
    };
    split(s)
}

/// The source line around a link with list markers and emphasis dropped,
/// clipped to about 200 characters centred on the link.
fn snippet(line: &str, start: usize, end: usize) -> String {
    let (mut line, mut start, mut end) = (line, start, end);
    if let Some(m) = LIST_MARKER.find(line)
        && m.end() <= start
    {
        let off = m.end();
        line = &line[off..];
        start -= off;
        end -= off;
    }
    let clipped;
    if line.chars().count() > SNIPPET_MAX {
        let mid = (start + end) / 2;
        let mut from = mid.saturating_sub(SNIPPET_MAX / 2);
        let mut to = (from + SNIPPET_MAX).min(line.len());
        from = to.saturating_sub(SNIPPET_MAX);
        while from > 0 && !line.is_char_boundary(from) {
            from -= 1;
        }
        while to < line.len() && !line.is_char_boundary(to) {
            to += 1;
        }
        let prefix = if from > 0 { "…" } else { "" };
        let suffix = if to < line.len() { "…" } else { "" };
        clipped = format!("{prefix}{}{suffix}", line[from..to].trim());
        line = &clipped;
    }
    EMPHASIS.replace_all(line, "").trim().to_owned()
}

/// Lowercases, keeps letters and digits, and joins the rest with single
/// hyphens: `§4.2 Partition by month` → `4-2-partition-by-month`. Shared with
/// artifact outlines and `web/lib/slug.ts`.
pub fn slug(s: &str) -> String {
    // Go lowercases rune by rune; keep a rune whose lowercase isn't one rune.
    let lower: String = s
        .chars()
        .map(|c| {
            let mut it = c.to_lowercase();
            match (it.next(), it.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        })
        .collect();
    let words: Vec<&str> = WORD_RUN.find_iter(&lower).map(|m| m.as_str()).collect();
    if words.is_empty() {
        "section".to_owned()
    } else {
        words.join("-")
    }
}

/// Rewrites only parsed wikilinks, preserving identical spellings inside code
/// spans and fences and every other byte of the Markdown.
pub fn rewrite_refs(md: &str, mut replace: impl FnMut(&Ref) -> String) -> String {
    let refs = parse(md);
    let mut lines: Vec<String> = md.split('\n').map(str::to_owned).collect();
    for r in refs.iter().rev() {
        let Some(line) = lines.get_mut(r.line) else {
            continue;
        };
        let replacement = replace(r);
        line.replace_range(r.start..r.end, &replacement);
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // fence_marker replaced a regexp; it must agree with it on every line shape.
    #[test]
    fn fence_marker_matches_regexp() {
        let re = Regex::new("^ {0,3}(```|~~~)").unwrap();
        for line in [
            "",
            "```",
            "```go",
            "~~~",
            "~~~ md",
            " ```",
            "   ```",
            "    ```",
            "\t```",
            "``",
            "~~",
            "text ```",
            "  ~~~~",
            "`` `",
            "  ```",
            "[[x]] ```",
            "   ~~~x",
            "     ~~~",
        ] {
            let want = re
                .captures(line)
                .map_or("", |m| m.get(1).map_or("", |g| g.as_str()));
            assert_eq!(fence_marker(line), want, "fence_marker({line:?})");
        }
    }

    #[test]
    fn parse_crlf_and_tilde_fences() {
        let md = "a [[One]]\r\n~~~\r\n[[Skipped]]\r\n```\r\n[[StillSkipped]]\r\n~~~\r\n    ```\r\n[[Two]]\r\n";
        let got = parse(md);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!((got[0].target.as_str(), got[0].line), ("One", 0));
        assert_eq!((got[1].target.as_str(), got[1].line), ("Two", 7));
    }

    #[test]
    fn parse_links() {
        let md = [
            "# Rollback",
            "- See [[ADR-012#Decision|the decision]] and [[PAY-214]].",
            "Inline `[[not a link]]` stays code.",
            "```",
            "[[also not]]",
            "```",
            "| a | [[Runbook\\|table alias]] |",
            "Embed: ![[Payments/Ledger/Runbook#Steps]] and [[@atlas]]",
            "Empty [[ ]] and [[#Only anchor]].",
        ]
        .join("\n");
        let got = parse(&md);
        // (target, anchor, display, embed, line)
        let want = [
            ("ADR-012", "Decision", "the decision", false, 1),
            ("PAY-214", "", "", false, 1),
            ("Runbook", "", "table alias", false, 6),
            ("Payments/Ledger/Runbook", "Steps", "", true, 7),
            ("@atlas", "", "", false, 7),
            ("", "Only anchor", "", false, 8),
        ];
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (i, w) in want.iter().enumerate() {
            let g = &got[i];
            assert_eq!(
                (
                    g.target.as_str(),
                    g.anchor.as_str(),
                    g.display.as_str(),
                    g.embed,
                    g.line
                ),
                *w,
                "link {i}: {g:?}"
            );
        }
        assert_eq!(
            got[0].snippet,
            "See [[ADR-012#Decision|the decision]] and [[PAY-214]]."
        );
        assert_eq!(got[0].raw, "[[ADR-012#Decision|the decision]]");
        assert_eq!(got[3].raw, "![[Payments/Ledger/Runbook#Steps]]");
    }

    #[test]
    fn snippet_clips_long_lines() {
        let line = format!("{}[[Target]]{}", "word ".repeat(100), " tail".repeat(100));
        let s = parse(&line)[0].snippet.clone();
        assert!(s.contains("[[Target]]"), "{s}");
        assert!(s.starts_with('…') && s.ends_with('…'), "{s}");
        assert!(s.chars().count() <= 210, "{s}");
    }

    // Chat entity cards write [[page:Path]]. Left on the target, the prefix made
    // the link an unresolved ghost that "Create page" turned into a stray page at
    // the literal path "page:Path".
    #[test]
    fn parse_drops_page_kind_prefix() {
        for (input, want) in [
            ("[[page:Decisions/Roadmap]]", "Decisions/Roadmap"),
            ("[[Page:Decisions/Roadmap#Why|why]]", "Decisions/Roadmap"),
            ("[[wiki:Rollback runbook]]", "Rollback runbook"),
            (
                "[[Page: A title with a colon]]",
                "Page: A title with a colon",
            ),
            ("[[page:]]", "page:"),
            ("[[Homepage:Intro]]", "Homepage:Intro"),
        ] {
            assert_eq!(parse_ref(input).target, want, "parse_ref({input:?})");
        }
        let refs = parse("See [[page:Decisions/Roadmap]].");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].target, "Decisions/Roadmap");
        assert_eq!(refs[0].raw, "[[page:Decisions/Roadmap]]");
    }

    #[test]
    fn parse_ref_and_slug() {
        let r = parse_ref("[[Ledger v2 — Product requirements#Reconciliation performance]]");
        assert_eq!(r.target, "Ledger v2 — Product requirements");
        assert_eq!(r.anchor, "Reconciliation performance");
        assert_eq!(slug("§4.2 Partition by month"), "4-2-partition-by-month");
        assert_eq!(slug("!!!"), "section");
    }

    #[test]
    fn rewrite_refs_leaves_code_alone() {
        let md = "[[A]] and `[[A]]`\n```\n[[A]]\n```\n![[A|x]]";
        let got = rewrite_refs(md, |r| format!("<{}>", r.target));
        assert_eq!(got, "<A> and `[[A]]`\n```\n[[A]]\n```\n<A>");
    }
}
