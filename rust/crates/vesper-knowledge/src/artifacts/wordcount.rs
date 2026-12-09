//! Port of `server/internal/artifacts/wordcount.go`.

use std::sync::LazyLock;

use regex::Regex;

macro_rules! re {
    ($name:ident, $pat:expr) => {
        #[allow(clippy::expect_used)]
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pat).expect(concat!(stringify!($name), " pattern")));
    };
}

re!(HTML_COMMENT, r"(?s)<!--.*?-->");
re!(OBSIDIAN_EMBED, r"!\[\[[^\]]*\]\]");
re!(MARKDOWN_IMAGE, r"!\[[^\]]*\]\([^)]*\)");
re!(WIKILINK, r"\[\[([^\]]+)\]\]");
re!(MARKDOWN_LINK, r"\[([^\]]+)\]\([^)]*\)");
re!(
    TASK_CHECKBOX,
    r"^[\t\n\f\r ]*[-*+][\t\n\f\r ]+\[[ xX]\][\t\n\f\r ]+"
);
re!(ORDERED_LIST_MARK, r"^[\t\n\f\r ]*[0-9]+[.)][\t\n\f\r ]+");
re!(BLOCK_ANCHOR, r"[\t\n\f\r ]+\^[A-Za-z0-9_-]+[\t\n\f\r ]*$");
re!(CJK_CHAR, r"^[\p{Han}\p{Hiragana}\p{Katakana}]$");
re!(WORD_CHAR, r"^[\p{L}\p{Nd}]$");

/// The number of prose words in a Markdown document. It ignores YAML
/// frontmatter, fenced code blocks, HTML comments, embeds/images, link
/// URLs/targets (keeping display text), task checkboxes, ordered list numbers,
/// table dividers, and block anchors.
pub fn count_words(md: &str) -> usize {
    if md.trim().is_empty() {
        return 0;
    }
    let s = strip_frontmatter(md);
    let s = HTML_COMMENT.replace_all(s, " ");

    let mut total = 0;
    let mut fence_char = 0u8;
    let mut fence_len = 0usize;

    for raw_line in s.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start_matches([' ', '\t']);

        if fence_char != 0 {
            if is_closing_fence(trimmed, fence_char, fence_len) {
                fence_char = 0;
                fence_len = 0;
            }
            continue;
        }
        let (ch, n) = opening_fence(trimmed);
        if n >= 3 {
            fence_char = ch;
            fence_len = n;
            continue;
        }
        if trimmed.is_empty() || is_table_separator(trimmed) {
            continue;
        }
        total += count_line_words(&clean_markdown_line(line));
    }
    total
}

fn strip_frontmatter(md: &str) -> &str {
    // Go normalizes CRLF first and returns the normalized tail; since lines
    // are trimmed of "\r" afterwards, slicing the original is equivalent.
    let norm_start = if md.starts_with("---\n") {
        4
    } else if md.starts_with("---\r\n") {
        5
    } else {
        return md;
    };
    let rest = &md[norm_start..];
    let mut i = 0;
    while i < rest.len() {
        let (line, next) = match rest[i..].find('\n') {
            None => (&rest[i..], rest.len()),
            Some(nl) => (&rest[i..i + nl], i + nl + 1),
        };
        let t = line.trim();
        if t == "---" || t == "..." {
            return &rest[next..];
        }
        i = next;
    }
    md
}

fn opening_fence(trimmed: &str) -> (u8, usize) {
    let b = trimmed.as_bytes();
    if b.len() < 3 || (b[0] != b'`' && b[0] != b'~') {
        return (0, 0);
    }
    let ch = b[0];
    let n = b.iter().take_while(|c| **c == ch).count();
    // Backtick info strings cannot contain backticks per CommonMark.
    if ch == b'`' && trimmed[n..].contains('`') {
        return (0, 0);
    }
    (ch, n)
}

fn is_closing_fence(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let n = trimmed.as_bytes().iter().take_while(|c| **c == ch).count();
    n >= min_len && trimmed[n..].trim().is_empty()
}

fn is_table_separator(trimmed: &str) -> bool {
    let mut has_dash = false;
    for c in trimmed.bytes() {
        match c {
            b'|' | b':' | b' ' | b'\t' => {}
            b'-' => has_dash = true,
            _ => return false,
        }
    }
    has_dash
}

fn clean_markdown_line(line: &str) -> String {
    let line = TASK_CHECKBOX.replace(line, " ");
    let line = ORDERED_LIST_MARK.replace(&line, " ");
    let line = BLOCK_ANCHOR.replace(&line, "");
    let line = OBSIDIAN_EMBED.replace_all(&line, " ");
    let line = MARKDOWN_IMAGE.replace_all(&line, " ");
    let line = WIKILINK.replace_all(&line, |c: &regex::Captures<'_>| {
        let inner = c.get(1).map_or("", |g| g.as_str());
        if let Some(pipe) = inner.find('|') {
            return inner[pipe + 1..].to_owned();
        }
        if let Some(hash) = inner.find('#') {
            if hash == 0 {
                let rest = &inner[1..];
                return rest.strip_prefix('^').unwrap_or(rest).to_owned();
            }
            return inner[..hash].to_owned();
        }
        inner.to_owned()
    });
    MARKDOWN_LINK.replace_all(&line, "$1").into_owned()
}

fn matches_char(re: &Regex, c: char) -> bool {
    let mut buf = [0u8; 4];
    re.is_match(c.encode_utf8(&mut buf))
}

fn is_cjk_ideograph(c: char) -> bool {
    !c.is_ascii() && matches_char(&CJK_CHAR, c)
}

fn is_word_rune(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    matches_char(&WORD_CHAR, c) && !is_cjk_ideograph(c)
}

fn count_line_words(s: &str) -> usize {
    let runes: Vec<char> = s.chars().collect();
    let mut words = 0;
    let mut in_word = false;
    for (i, &r) in runes.iter().enumerate() {
        if is_cjk_ideograph(r) {
            if in_word {
                words += 1;
                in_word = false;
            }
            words += 1;
            continue;
        }
        if is_word_rune(r) {
            in_word = true;
            continue;
        }
        if in_word
            && (r == '\'' || r == '’' || r == '-')
            && runes.get(i + 1).is_some_and(|n| is_word_rune(*n))
        {
            continue;
        }
        if in_word {
            words += 1;
            in_word = false;
        }
    }
    if in_word {
        words += 1;
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_words_cases() {
        let cases: &[(&str, &str, usize)] = &[
            ("empty", "", 0),
            ("whitespace only", "   \n\t\n  ", 0),
            ("plain prose", "Hello world from Vesper.", 4),
            (
                "contractions and hyphens",
                "It's a well-known fact—really.",
                5,
            ),
            ("smart apostrophe", "Don’t panic, it’s fine.", 4),
            (
                "headings and emphasis",
                "# Chapter 1: The Signal\n\n**Bold** and *italic* ~~old~~ ==new==.",
                9,
            ),
            (
                "frontmatter ignored",
                "---\ntitle: Prologue\ntags: [book, draft]\n---\nFirst sentence here.",
                3,
            ),
            (
                "fenced code ignored",
                "Before.\n```go\nfunc main() {\n\tprintln(\"hi\")\n}\n```\nAfter.",
                2,
            ),
            (
                "tilde code fence ignored",
                "One\n~~~\ncode words here\n~~~\nTwo",
                2,
            ),
            ("inline code kept", "Call `CreateArtifactVersion` once.", 3),
            (
                "embeds and images ignored",
                "![[map.png]]\n![alt text here](https://example.com/img.png)\nCaption.",
                1,
            ),
            (
                "wikilinks use display text",
                "See [[Lore/Umbra|the Umbra]] and [[Locations/Citadel#Gate]].",
                6,
            ),
            (
                "markdown links keep label",
                "Read [the full spec](https://example.com/a/b/c) now.",
                5,
            ),
            (
                "task list and ordered list",
                "- [x] Finish chapter 2\n- [ ] Edit prologue\n1. First item\n2. Second item",
                9,
            ),
            (
                "tables skip separator",
                "| Name | Role |\n| --- | :---: |\n| Judy | Netrunner |",
                4,
            ),
            (
                "html comments and block anchors ignored",
                "<!-- hidden note\nwith lines -->\nVisible text ^block-1",
                2,
            ),
            ("cjk characters", "Hello 世界", 3),
        ];
        for (name, md, want) in cases {
            assert_eq!(count_words(md), *want, "{name}: {md:?}");
        }
    }
}
