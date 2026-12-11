//! The text rewrites the web runs before parsing markdown, ported line for line so links come out
//! the same: `[[wiki links]]` (web/lib/wikilinks.ts), bare ticket keys (lib/ticket-keys.ts) and
//! citation markers (lib/chat-sources.ts) in chat, plus `$$` math marked for the parser (GFM has no
//! math syntax; the web uses remark-math).
//!
//! Offsets are byte offsets: a code span is blanked with as many spaces as it has bytes, so matches
//! in the blanked line land on the same offsets in the original.

use std::collections::HashSet;
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;

pub(crate) const WIKI_LINK_SCHEME: &str = "wikilink:";
pub(crate) const CITE_SCHEME: &str = "cite:";

/// Marks math the parser turns back into math nodes: a code fence with this info, or a code span
/// wrapped in it. A private-use character can't come from what anyone types.
pub(crate) const MATH_MARKER: char = '\u{E000}';

/// The source as the web's Markdown component sees it (ChatMarkdown's rewrites first in chat).
pub(crate) fn prepare(markdown: &str, chat: bool, citations: &[i64]) -> String {
    let md = if chat {
        link_citations(&link_ticket_keys(markdown), citations)
    } else {
        markdown.to_owned()
    };
    mark_math(&linkify(&md))
}

// The patterns are literals; a typo is a programming error the tests catch.
fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex literal")
}

fn fancy(pattern: &str) -> FancyRegex {
    FancyRegex::new(pattern).expect("valid regex literal")
}

static FENCE: LazyLock<Regex> = LazyLock::new(|| regex(r"^ {0,3}(```|~~~)"));
static CODE_SPAN: LazyLock<Regex> = LazyLock::new(|| regex(r"`+[^`\n]*`+"));

// MARK: Lines outside code

/// Maps each line outside fenced code; fence lines and the code between them stay as written.
fn map_lines_outside_fences(md: &str, mut transform: impl FnMut(&str) -> String) -> String {
    let mut open = String::new();
    md.split('\n')
        .map(|line| {
            if let Some(f) = FENCE.captures(line) {
                let marker = &f[1];
                if open.is_empty() {
                    open = marker.to_owned();
                } else if open == marker {
                    open.clear();
                }
                return line.to_owned();
            }
            if open.is_empty() {
                transform(line)
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `eachLine` in lib/wikilinks.ts: `scan` is the line with code spans blanked.
fn each_line(md: &str, mut transform: impl FnMut(&str, &str) -> Option<String>) -> String {
    map_lines_outside_fences(md, |line| {
        let scan = CODE_SPAN.replace_all(line, |c: &regex::Captures| " ".repeat(c[0].len()));
        transform(line, &scan).unwrap_or_else(|| line.to_owned())
    })
}

/// Rewrites the parts of each line outside fenced code that `skip` doesn't match (JavaScript's
/// `line.split(/(skip)/)` with every other part rewritten).
fn each_unskipped_part(
    md: &str,
    skip: &Regex,
    mut transform: impl FnMut(&str) -> String,
) -> String {
    map_lines_outside_fences(md, |line| {
        let mut out = String::new();
        let mut last = 0;
        for m in skip.find_iter(line) {
            out += &transform(&line[last..m.start()]);
            out += m.as_str();
            last = m.end();
        }
        out + &transform(&line[last..])
    })
}

// MARK: Wiki links (web/lib/wikilinks.ts)

static WIKI_LINK: LazyLock<Regex> = LazyLock::new(|| regex(r"(!?)\[\[([^\[\]\n]+?)\]\]"));

struct WikiParts {
    target: String,
    anchor: String,
    display: String,
}

fn split(inner: &str) -> WikiParts {
    let mut inner = inner.replace("\\|", "|");
    let mut display = String::new();
    let mut anchor = String::new();
    if let Some(bar) = inner.find('|') {
        display = inner[bar + 1..].trim().to_owned();
        inner.truncate(bar);
    }
    if let Some(hash) = inner.find('#') {
        anchor = inner[hash + 1..].trim().to_owned();
        inner.truncate(hash);
    }
    WikiParts {
        target: inner.trim().to_owned(),
        anchor,
        display,
    }
}

/// Text shown for a link with no "|display" (`defaultLabel`).
fn default_label(parts: &WikiParts) -> String {
    if !parts.display.is_empty() {
        return parts.display.clone();
    }
    if parts.target.is_empty() {
        return parts.anchor.clone();
    }
    let title = parts.target.rsplit('/').next().unwrap_or(&parts.target);
    if parts.anchor.is_empty() {
        title.to_owned()
    } else {
        format!("{title} › {}", parts.anchor)
    }
}

fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\[]*_`".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Rewrites `[[links]]` into markdown links with a `wikilink:` URL (`linkify`).
fn linkify(md: &str) -> String {
    each_line(md, |line, scan| {
        let mut out = String::new();
        let mut last = 0;
        for m in WIKI_LINK.captures_iter(scan) {
            let whole = m.get(0).expect("match");
            let bang = m[1].len();
            let inner = &line[whole.start() + bang + 2..whole.end() - 2];
            let parts = split(inner);
            if parts.target.is_empty() && parts.anchor.is_empty() {
                continue;
            }
            let label = escape_text(&default_label(&parts));
            out += &line[last..whole.start()];
            out += &format!(
                "[{label}]({WIKI_LINK_SCHEME}{})",
                encode_uri_component(&inner.replace("\\|", "|"))
            );
            last = whole.end();
        }
        (last > 0).then(|| out + &line[last..])
    })
}

/// JavaScript's encodeURIComponent: everything but A–Z a–z 0–9 - _ . ! ~ * ' ( ) as UTF-8 %XX.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

// MARK: Chat rewrites (web/lib/ticket-keys.ts, web/lib/chat-sources.ts)

// JavaScript's \b is ASCII-only, so the boundaries are spelled out.
static TICKET_KEY: LazyLock<FancyRegex> =
    LazyLock::new(|| fancy(r"(?<![A-Za-z0-9_])([A-Z][A-Z0-9]+-[0-9]+)(?![A-Za-z0-9_])"));
static TICKET_SKIP: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(`+[^`\n]*`+|!?\[\[[^\[\]\n]+?\]\])"));

/// Wraps bare ticket keys (LAZYAGENTS-12) in `[[…]]` so they link like wiki links.
fn link_ticket_keys(md: &str) -> String {
    each_unskipped_part(md, &TICKET_SKIP, |part| {
        TICKET_KEY.replace_all(part, "[[$1]]").into_owned()
    })
}

static CITE_SKIP: LazyLock<Regex> = LazyLock::new(|| regex(r"(`+[^`\n]*`+)"));
static CITE: LazyLock<FancyRegex> =
    LazyLock::new(|| fancy(r"(?<![\[\\!])\[([0-9]{1,2})\](?![(:])"));

/// Turns `[n]` into a `cite:n` link for the numbers the reply's Sources list defines.
fn link_citations(md: &str, numbers: &[i64]) -> String {
    if numbers.is_empty() {
        return md.to_owned();
    }
    let known: HashSet<i64> = numbers.iter().copied().collect();
    each_unskipped_part(md, &CITE_SKIP, |part| {
        let mut out = String::new();
        let mut last = 0;
        for m in CITE.captures_iter(part).filter_map(Result::ok) {
            let whole = m.get(0).expect("match");
            let digits = &m[1];
            out += &part[last..whole.start()];
            if digits.parse::<i64>().is_ok_and(|n| known.contains(&n)) {
                out += &format!("[{digits}]({CITE_SCHEME}{digits})");
            } else {
                out += whole.as_str();
            }
            last = whole.end();
        }
        out + &part[last..]
    })
}

// MARK: Math

static MATH_OPEN: LazyLock<Regex> = LazyLock::new(|| regex(r"^ {0,3}(\${2,})[^$]*$"));
// `.` as ICU (the Swift port) and JavaScript mean it: anything but a line terminator.
static INLINE_MATH: LazyLock<FancyRegex> = LazyLock::new(|| {
    fancy(r"(?<!\$)(\${2,})(?!\$)([^\n\x{0B}\x{0C}\r\x{85}\x{2028}\x{2029}]+?)(?<!\$)\1(?!\$)")
});
static BACKTICK_RUN: LazyLock<Regex> = LazyLock::new(|| regex(r"`+"));

/// Swift's `.whitespaces`: spaces and tabs, not line breaks.
fn trim_horizontal(s: &str) -> &str {
    s.trim_matches(|c: char| {
        c.is_whitespace()
            && !matches!(
                c,
                '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
    })
}

fn longest_backtick_run(s: &str) -> usize {
    BACKTICK_RUN
        .find_iter(s)
        .map(|m| m.len())
        .max()
        .unwrap_or(0)
}

/// `$$` blocks become fences and `$$x$$` spans become code spans, both marked (remark-math with
/// `singleDollarTextMath: false`). Only top-level blocks: math inside a list or quote stays text.
fn mark_math(md: &str) -> String {
    if !md.contains("$$") {
        return md.to_owned();
    }
    let mut out: Vec<String> = Vec::new();
    let mut code_fence = String::new();
    let mut math: Option<(String, Vec<String>)> = None;
    for line in md.split('\n') {
        if let Some((fence, lines)) = math.as_mut() {
            let trimmed = trim_horizontal(line);
            if trimmed.starts_with(fence.as_str()) && trimmed.chars().all(|c| c == '$') {
                out.extend(math_fence(lines));
                math = None;
            } else {
                lines.push(line.to_owned());
            }
            continue;
        }
        if let Some(f) = FENCE.captures(line) {
            let marker = &f[1];
            if code_fence.is_empty() {
                code_fence = marker.to_owned();
            } else if code_fence == marker {
                code_fence.clear();
            }
            out.push(line.to_owned());
            continue;
        }
        if !code_fence.is_empty() {
            out.push(line.to_owned());
            continue;
        }
        if let Some(m) = MATH_OPEN.captures(line) {
            math = Some((m[1].to_owned(), Vec::new()));
            continue;
        }
        out.push(mark_inline_math(line));
    }
    // An unclosed block runs to the end, as an unclosed fence does.
    if let Some((_, lines)) = math {
        out.extend(math_fence(&lines));
    }
    out.join("\n")
}

fn math_fence(lines: &[String]) -> Vec<String> {
    let ticks = "`".repeat(3.max(longest_backtick_run(&lines.join("\n")) + 1));
    let mut out = Vec::with_capacity(lines.len() + 2);
    out.push(format!("{ticks}{MATH_MARKER}math"));
    out.extend(lines.iter().cloned());
    out.push(ticks);
    out
}

fn mark_inline_math(line: &str) -> String {
    if !line.contains("$$") {
        return line.to_owned();
    }
    // Code spans first, so dollars inside them stay code.
    let spans: Vec<_> = CODE_SPAN.find_iter(line).map(|m| m.range()).collect();
    let mut out = String::new();
    let mut last = 0;
    for m in INLINE_MATH.captures_iter(line).filter_map(Result::ok) {
        let whole = m.get(0).expect("match");
        if spans
            .iter()
            .any(|s| s.start < whole.end() && whole.start() < s.end)
        {
            continue;
        }
        let mut tex = &m[2];
        if tex.chars().count() > 1
            && tex.starts_with(' ')
            && tex.ends_with(' ')
            && tex.chars().any(|c| c != ' ')
        {
            tex = &tex[1..tex.len() - 1];
        }
        let ticks = "`".repeat(longest_backtick_run(tex) + 1);
        out += &line[last..whole.start()];
        out += &format!("{ticks}{MATH_MARKER}{tex}{MATH_MARKER}{ticks}");
        last = whole.end();
    }
    out + &line[last..]
}

/// The rewrite cases from web/lib/wikilinks.test.mjs, chat-sources.test.mjs and ticket-keys.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_links_render_as_titles_without_changing_their_destinations() {
        assert_eq!(
            linkify("[[Campaign/Sessions/Session 27]]"),
            "[Session 27](wikilink:Campaign%2FSessions%2FSession%2027)"
        );
        let in_code = "`[[Campaign/Note]]`\n```\n[[Campaign/Note]]\n```";
        assert_eq!(linkify(in_code), in_code);
        assert_eq!(linkify("[[|]] stays"), "[[|]] stays");
    }

    #[test]
    fn only_numbers_the_list_defines_become_citations_and_never_in_code() {
        assert_eq!(
            link_citations("See [1][2] and [9].", &[1, 2]),
            "See [1](cite:1)[2](cite:2) and [9]."
        );
        let untouched = "`[1]`\n```\n[1]\n```\n[[1]] [1](x) [1]: y";
        assert_eq!(link_citations(untouched, &[1]), untouched);
        assert_eq!(link_citations("[1]", &[]), "[1]");
    }

    #[test]
    fn bare_ticket_keys_become_wiki_links_outside_code_and_links() {
        assert_eq!(
            link_ticket_keys("PAY-1 and [[PAY-2]] and `PAY-3`"),
            "[[PAY-1]] and [[PAY-2]] and `PAY-3`"
        );
        // JavaScript's \b is ASCII-only: a non-ASCII letter is a boundary.
        assert_eq!(
            link_ticket_keys("éPAY-1 xPAY-2 PAY-3x"),
            "é[[PAY-1]] xPAY-2 PAY-3x"
        );
        assert_eq!(link_ticket_keys("```\nPAY-1\n```"), "```\nPAY-1\n```");
    }

    #[test]
    fn encode_uri_component_matches_javascript() {
        assert_eq!(
            encode_uri_component("a b/c#d|é!*'()~"),
            "a%20b%2Fc%23d%7C%C3%A9!*'()~"
        );
    }

    #[test]
    fn code_spans_with_multibyte_text_keep_wiki_link_offsets() {
        assert_eq!(
            linkify("`ünïcødé` [[Note]]"),
            "`ünïcødé` [Note](wikilink:Note)"
        );
    }
}
