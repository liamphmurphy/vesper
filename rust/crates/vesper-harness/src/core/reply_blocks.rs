//! Spots rich reply blocks as a reply streams.

use super::{Event, EventBody};

/// The fenced blocks the chat renders as something other than code. They can
/// take a while to write and call no tool.
pub const RICH_REPLY_BLOCKS: &[&str] = &[
    "app",
    "html-app",
    "mockup",
    "canvas",
    "research-plan",
    "pdf",
    "math",
    "base",
    "sheet-range",
    "sheet-chart",
    "waterfall",
    "data-table",
    "svg-image",
    "svg-steps",
    "chart",
    "stats",
    "mermaid",
    "choices",
    "workflow-run",
    "recommend",
    "gallery",
    "product",
    "diff",
    "compare",
    "timeline",
    "tree",
    "compare-images",
    "graph",
    "plot",
    "datatable",
    "code-group",
    "kv",
    "json-tree",
    "http",
    "tabs",
    "details",
    "map",
    // Rich blocks (macOS ChatRichBlockKind).
    "run",
    "stacktrace",
    "changeset",
    "flame",
    "logs",
    "cron",
    "code-tour",
    "estimate",
    "decision",
    "positions",
    "palette",
    "gauge",
    "annotate",
    "ask",
    "quiz",
    "week",
    "workout",
    "recipe",
    "itinerary",
    "briefing",
    "hero",
    "statblock",
    "initiative",
    "handout",
    "scene",
];

/// Whether a fence tag is a rich reply block.
pub fn is_rich_reply_block(kind: &str) -> bool {
    RICH_REPLY_BLOCKS.contains(&kind)
}

/// Finds rich blocks in a reply as it streams, so the chat can say what's
/// being written before the finished message arrives. A block is seen once
/// its opening line is complete. Fences inside another code block don't count.
#[derive(Clone, Debug, Default)]
pub struct ReplyScanner {
    /// The unfinished line so far. It never holds a newline, so only new text
    /// is searched, and appending keeps a long line (a minified app or SVG)
    /// linear rather than recopied on every delta.
    line: String,
    fence: Option<(u8, usize)>,
}

impl ReplyScanner {
    pub fn new() -> ReplyScanner {
        ReplyScanner::default()
    }

    /// Whether the reply is inside a code fence, where the prose activity
    /// threshold doesn't apply (a block's body isn't "writing a reply").
    pub fn in_fence(&self) -> bool {
        self.fence.is_some()
    }

    pub fn feed(&mut self, mut text: &str) -> Vec<Event> {
        let mut out = Vec::new();
        while let Some(i) = text.find('\n') {
            self.line.push_str(&text[..i]);
            text = &text[i + 1..];
            let line = self.line.trim();
            if let Some(mark @ (b'\x60' | b'~')) = line.as_bytes().first().copied() {
                let count = line.bytes().take_while(|&b| b == mark).count();
                let suffix = line[count..].trim();
                if let Some((open, len)) = self.fence {
                    if mark == open && count >= len && suffix.is_empty() {
                        self.fence = None
                    }
                } else if count >= 3 {
                    self.fence = Some((mark, count));
                    let kind = suffix
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if is_rich_reply_block(&kind) {
                        out.push(EventBody::ReplyBlock { kind }.into())
                    }
                }
            }
            self.line.clear();
        }
        self.line.push_str(text);
        out
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use crate::agentdef::re;

    /// The playbook every persona follows; each of its fences must get its own
    /// live status rather than a generic "working on it".
    const PLAYBOOK: &str = include_str!("../../../../../protocol/rich_blocks_skill.md");

    #[test]
    fn recognizes_every_playbook_block() {
        static FENCE: LazyLock<regex::Regex> = LazyLock::new(|| re(r"(?m)^```([a-z-]+)$"));
        let fences: Vec<&str> = FENCE
            .captures_iter(PLAYBOOK)
            .filter_map(|c| c.get(1))
            .map(|m| m.as_str())
            .collect();
        assert!(!fences.is_empty());
        for f in fences {
            assert!(
                is_rich_reply_block(f),
                "the reply scanner doesn't know {f:?}"
            );
        }
    }

    #[test]
    fn one_event_per_block_and_none_inside_code() {
        for tag in ["gallery", "map", "scene", "code-tour", "briefing", "hero"] {
            let evs = ReplyScanner::new().feed(&format!("Intro\n```{tag}\n{{}}\n```\n"));
            assert_eq!(evs.len(), 1, "{tag}");
            assert_eq!(evs[0].str_field("kind"), tag);
        }
        let evs = ReplyScanner::new().feed("```go\n```chart\n```\n");
        assert!(evs.is_empty());
    }

    #[test]
    fn mockup_activity_handles_fragmented_tildes_and_nested_examples() {
        let mut scanner = ReplyScanner::new();
        assert!(
            scanner
                .feed("~~~~text\n~~~mockup\n~~~\n~~~~\n~~~mock")
                .is_empty()
        );
        let events = scanner.feed("up\n{}\n~~~\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].str_field("kind"), "mockup");
        assert!(!scanner.in_fence());
    }
    #[test]
    fn ignores_delta_boundaries() {
        let text = "Here:\n```chart\n{}\n```\nand\n```mermaid\ngraph\n```\n";
        let mut whole = ReplyScanner::new();
        let want = whole.feed(text);
        let mut split = ReplyScanner::new();
        let mut got = Vec::new();
        for ch in text.chars() {
            got.extend(split.feed(&ch.to_string()));
        }
        assert_eq!(got, want);
        assert_eq!(want.len(), 2);
    }
}
