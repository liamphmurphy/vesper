//! Markdown outlines: headings, sections, slugs, plain text and summaries.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::links;
use crate::links::parse::fence_marker;

/// One markdown heading, in document order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub level: i32,
    pub heading: String,
    pub anchor: String,
}

#[allow(clippy::expect_used)]
static ATX_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$").expect("atx heading")
});
// Underscores stay: identifiers like posted_at matter more than _emphasis_.
#[allow(clippy::expect_used)]
static INLINE_MD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[*`~]|\[([^\]]*)\]\([^)]*\)").expect("inline markdown"));

/// Extracts ATX headings (`# …`), skipping fenced code blocks. Anchors use the
/// same slug rules as the UI so it can link to sections it renders itself.
pub fn outline(md: &str) -> Vec<Section> {
    outline_lines(md).into_iter().map(|l| l.section).collect()
}

pub(crate) struct LineSection {
    pub section: Section,
    /// 0-based line index of the heading.
    pub line: usize,
}

pub(crate) fn outline_lines(md: &str) -> Vec<LineSection> {
    let mut out = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut in_fence = "";
    for (idx, line) in md.split('\n').enumerate() {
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
        if !in_fence.is_empty() {
            continue;
        }
        let Some(m) = ATX_HEADING.captures(line) else {
            continue;
        };
        let level = m.get(1).map_or(0, |g| g.as_str().len());
        let text = strip_inline(m.get(2).map_or("", |g| g.as_str()))
            .trim()
            .to_owned();
        if text.is_empty() {
            continue;
        }
        let mut anchor = slug(&text);
        let n = seen.get(&anchor).copied().unwrap_or(0);
        if n > 0 {
            seen.insert(anchor.clone(), n + 1);
            anchor = format!("{anchor}-{}", n + 1);
        } else {
            seen.insert(anchor.clone(), 1);
        }
        out.push(LineSection {
            section: Section {
                level: level as i32,
                heading: text,
                anchor,
            },
            line: idx,
        });
    }
    out
}

/// Returns one section: its heading line through to the next heading of the
/// same or a higher level. `None` for an unknown anchor.
pub fn section_text(md: &str, anchor: &str) -> Option<String> {
    if let Some(id) = anchor.strip_prefix('^') {
        return links::blocks(md).remove(id);
    }
    let secs = outline_lines(md);
    let lines: Vec<&str> = md.split('\n').collect();
    for (i, s) in secs.iter().enumerate() {
        if s.section.anchor != anchor {
            continue;
        }
        let end = secs[i + 1..]
            .iter()
            .find(|n| n.section.level <= s.section.level)
            .map_or(lines.len(), |n| n.line);
        let joined = lines[s.line..end].join("\n");
        return Some(format!("{}\n", joined.trim_end_matches('\n')));
    }
    None
}

/// Reports a thematic break: three or more of the same `-`, `*` or `_`,
/// optionally spaced (`---`, `* * *`).
fn is_rule(trimmed: &str) -> bool {
    let t: String = trimmed.chars().filter(|c| *c != ' ').collect();
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    t.chars().count() >= 3 && "-*_".contains(first) && chars.all(|c| c == first)
}

/// The index of the first line after a leading `---` block with no blank line
/// in it, or 0 when the body doesn't open with one. A lone opening `---` is a
/// rule, not frontmatter.
fn frontmatter_end(lines: &[&str]) -> usize {
    if lines.is_empty() || lines[0].trim() != "---" {
        return 0;
    }
    for (i, line) in lines[1..].iter().enumerate() {
        match line.trim() {
            "" => return 0,
            "---" => return i + 2,
            _ => {}
        }
    }
    0
}

pub(crate) fn strip_inline(s: &str) -> String {
    INLINE_MD
        .replace_all(s, |c: &regex::Captures<'_>| {
            c.get(1).map_or("", |g| g.as_str()).to_owned()
        })
        .into_owned()
}

/// `links::slug`: `§4.2 Partition by month` → `4-2-partition-by-month`.
pub fn slug(s: &str) -> String {
    links::slug(s)
}

/// The searchable text of a markdown body: markup characters removed, link
/// text kept. Good enough for tsvector input.
pub fn plain_text(md: &str) -> String {
    let mut b = String::new();
    for line in md.split('\n') {
        let line = line.trim_start_matches([' ', '\t', '>', '#', '-', '*', '+']);
        b.push_str(&strip_inline(line));
        b.push('\n');
    }
    b
}

/// The first prose paragraph (no heading, list or code), trimmed to about 240
/// characters, for artifacts saved without one.
pub fn summary(md: &str) -> String {
    let mut para: Vec<&str> = Vec::new();
    let mut in_fence = false;
    let lines: Vec<&str> = md.split('\n').collect();
    for line in &lines[frontmatter_end(&lines)..] {
        let t = line.trim();
        if !fence_marker(line).is_empty() {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if t.is_empty() {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with('#')
            || t.starts_with("- ")
            || t.starts_with("* ")
            || t.starts_with('|')
            || t.starts_with('>')
            || is_rule(t)
        {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(t);
    }
    let s = strip_inline(&para.join(" ")).trim().to_owned();
    if s.chars().count() > 240 {
        let mut cut: String = s.chars().take(240).collect();
        if let Some(i) = cut.rfind(' ')
            && i > 160
        {
            cut.truncate(i);
        }
        return format!("{cut}…");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(level: i32, heading: &str, anchor: &str) -> Section {
        Section {
            level,
            heading: heading.into(),
            anchor: anchor.into(),
        }
    }

    #[test]
    fn outline_extracts_headings() {
        let md = [
            "# Ledger v2 — Product requirements",
            "Intro.",
            "## 1. Problem & goals",
            "```sql",
            "# not a heading",
            "```",
            "## Users and **merchant** impact ##",
            "### 4.2 Partition by `posted_at`",
            "#hashtag is not a heading",
            "## Problem & goals",
            "## [Out of scope](https://x)",
            "####### too deep",
        ]
        .join("\n");
        assert_eq!(
            outline(&md),
            vec![
                sec(
                    1,
                    "Ledger v2 — Product requirements",
                    "ledger-v2-product-requirements"
                ),
                sec(2, "1. Problem & goals", "1-problem-goals"),
                sec(2, "Users and merchant impact", "users-and-merchant-impact"),
                sec(
                    3,
                    "4.2 Partition by posted_at",
                    "4-2-partition-by-posted-at"
                ),
                sec(2, "Problem & goals", "problem-goals"),
                sec(2, "Out of scope", "out-of-scope"),
            ]
        );
    }

    #[test]
    fn duplicate_anchors() {
        let got = outline("## Notes\n## Notes\n## Notes");
        for (i, want) in ["notes", "notes-2", "notes-3"].iter().enumerate() {
            assert_eq!(got[i].anchor, *want);
        }
    }

    #[test]
    fn slug_cases() {
        for (input, want) in [
            ("§4.2 Partition by month", "4-2-partition-by-month"),
            ("Émigré café", "émigré-café"),
            ("!!!", "section"),
        ] {
            assert_eq!(slug(input), want, "slug({input:?})");
        }
    }

    #[test]
    fn summary_first_paragraph_and_clip() {
        let md = "# Title\n\n> quote\n\nGoals and constraints for the **ledger** rebuild.\nSecond line.\n\nNext paragraph.";
        assert_eq!(
            summary(md),
            "Goals and constraints for the ledger rebuild. Second line."
        );
        let long = "word ".repeat(100);
        let got = summary(&long);
        assert!(got.chars().count() <= 241 && got.ends_with('…'), "{got}");
    }

    // A page that opens with a rule or frontmatter used to get the delimiter as
    // its summary, which Knowledge Home showed as the page's preview.
    #[test]
    fn summary_skips_rules_and_frontmatter() {
        for (input, want) in [
            ("---\n\nReal first line.", "Real first line."),
            ("***\n\nReal first line.", "Real first line."),
            ("___\nReal first line.", "Real first line."),
            ("---\ntitle: x\ntags: [a]\n---\n\nBody line.", "Body line."),
            ("Intro.\n---\nAfter the rule.", "Intro."),
            (
                "---\nnot closed frontmatter\n\nNext.",
                "not closed frontmatter",
            ),
        ] {
            assert_eq!(summary(input), want, "summary({input:?})");
        }
    }

    #[test]
    fn section_text_ranges_and_blocks() {
        let md =
            "# Doc\n\nIntro\n\n## Goals\n\nFast.\n\n### Sub\n\nDetail.\n\n## Risks\n\nLocks.\n";
        assert_eq!(
            section_text(md, "goals").as_deref(),
            Some("## Goals\n\nFast.\n\n### Sub\n\nDetail.\n")
        );
        assert_eq!(
            section_text(md, "risks").as_deref(),
            Some("## Risks\n\nLocks.\n")
        );
        assert_eq!(section_text(md, "nope"), None);
        assert_eq!(
            section_text("Para ^abc\n", "^abc").as_deref(),
            Some("Para\n")
        );
    }

    #[test]
    fn plain_text_strips_markup() {
        assert_eq!(plain_text("# A [b](c) *d*\n- e"), "A b d\ne\n");
    }
}
