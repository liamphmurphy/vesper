//! The prompt a new harness segment gets for the first turn of a follow-up:
//! header, bounded history, pinned artifacts, footer.
//! Port of `server/internal/runs/handoff.go` and the pure rendering half of
//! `handoff_artifacts.go` (`fencedBlocks`, `compactArtifacts`,
//! `renderArtifacts`). `loadHandoffContext`, which reads canvases and image
//! prompts from the database, ships with the chat code that calls it.

use std::collections::HashSet;
use std::fmt::Write as _;

use vesper_harness::gocompat::go_quote;

/// Bounds the rendered handoff header and history.
pub const DEFAULT_HANDOFF_CHARS: usize = 24000;
/// Clips one message body once its artifacts are compacted.
const HANDOFF_ROW_CHARS: usize = 8000;

/// One prior chat message offered to a new harness segment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffMessage {
    pub seq: i64,
    pub role: String,
    pub harness: String,
    pub model: String,
    /// Names who wrote an assistant message in a chat with several personas;
    /// empty otherwise.
    pub persona: String,
    pub body: String,
}

const HANDOFF_CLIP: &str = "\n[…message clipped]";

/// Opens a handoff's header; an aside replaces it with its own.
pub(super) const HANDOFF_LEAD: &str =
    "This conversation continues from earlier turns answered by a different harness or model.";
pub const COMPACT_LEAD: &str = "This conversation was compacted onto a fresh context window on the same harness. Prior messages are below, oldest first, as context only.";
pub const FORK_LEAD: &str = "This conversation was forked from an earlier chat at this point. The prior messages up to the fork point are below, oldest first, as context only.";

/// Customizes a rendered handoff header, git summary, pinned messages, and footer.
#[derive(Clone, Debug, Default)]
pub struct HandoffOptions {
    pub lead: String,
    pub focus: String,
    pub git_brief: String,
    pub pinned_messages: Vec<HandoffMessage>,
    pub footer: String,
}

const MAX_PINNED_HANDOFF_CHARS: usize = 16000;

/// The rich blocks a persona revises from turn to turn. The newest of each
/// kind is handed to a fresh segment whole.
const PINNED_KINDS: [&str; 3] = ["svg-image", "svg-steps", "app"];
/// Bounds one pinned block, fences included.
const PINNED_BLOCK_CHARS: usize = 40000;
/// Bounds the canvas body a fresh segment gets inline.
const HANDOFF_CANVAS_CHARS: usize = 40000;
/// Clips one image prompt.
const HANDOFF_IMAGE_PROMPT_CHARS: usize = 2000;

/// The newest block of one pinned kind in the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffArtifact {
    pub seq: i64,
    pub kind: String,
    /// The whole fenced block, fences included.
    pub source: String,
}

/// What a fresh segment gets about the chat besides its messages: the work its
/// messages only point at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffContext {
    /// Oldest first.
    pub canvases: Vec<HandoffCanvas>,
    /// The prompts behind the chat's newest generated images, newest first.
    pub image_prompts: Vec<String>,
}

/// A canvas in the chat. `body` is set only for the one the handoff shows inline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HandoffCanvas {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub version: i32,
    pub body: String,
}

fn runes(s: &str) -> usize {
    s.chars().count()
}

fn handoff_header_with(omitted: usize, lead: &str, focus: &str) -> String {
    let mut h = if lead.is_empty() {
        format!("{HANDOFF_LEAD} Their messages are below, oldest first, as context only.")
    } else {
        lead.to_string()
    };
    if omitted > 0 {
        let _ = write!(h, " {omitted} earlier message(s) were omitted to fit.");
    }
    let focus = focus.trim();
    if !focus.is_empty() {
        h.push_str("\nCompaction focus requested by the user: ");
        h.push_str(focus);
    }
    h.push_str("\n\n");
    h
}

fn handoff_entry(m: &HandoffMessage, body: &str) -> String {
    let mut who = m.role.clone();
    if !m.persona.is_empty() {
        who.push(' ');
        who.push_str(&m.persona);
    }
    if !m.harness.is_empty() {
        who.push_str(" (");
        who.push_str(&m.harness);
        if !m.model.is_empty() {
            who.push('/');
            who.push_str(&m.model);
        }
        who.push(')');
    }
    format!("[{}] {who}:\n{body}\n\n", m.seq)
}

pub const HANDOFF_FOOTER: &str = "---\nNew message from the user (answer this one):\n";

/// Ends the handoff of a turn one persona handed to another: there is no new
/// message from the user, only the hand-over note.
pub const RELAY_FOOTER: &str = "---\n";

pub(super) fn clip_runes(s: &str, n: usize) -> String {
    if runes(s) <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push_str(HANDOFF_CLIP);
    out
}

/// Entry for `m` clipped to fit `room_total` characters, or `None` when not
/// even the start of the body fits.
fn clipped_entry(m: &HandoffMessage, room_total: usize) -> Option<String> {
    let room = room_total as i64 - runes(&handoff_entry(m, "")) as i64 - runes(HANDOFF_CLIP) as i64;
    if room <= 0 {
        return None;
    }
    let keep: String = m.body.chars().take(room as usize).collect();
    Some(handoff_entry(m, &(keep + HANDOFF_CLIP)))
}

/// Builds the prompt for the first turn of a follow-up segment. `history` is
/// newest first (as queried); `total` is the full count of prior messages.
/// Header and history together stay within `budget` characters; the newest
/// messages win and the header reports how many were omitted. The new message
/// follows the footer, outside the budget. The newest SVG and app blocks, the
/// chat's canvases and its image prompts follow the history, also outside it.
pub fn render_handoff(
    history: &[HandoffMessage],
    total: usize,
    budget: usize,
    hc: &HandoffContext,
    body: &str,
) -> String {
    render_handoff_with(
        history,
        total,
        budget,
        hc,
        &HandoffOptions {
            footer: HANDOFF_FOOTER.into(),
            ..HandoffOptions::default()
        },
        body,
    )
}

/// [`render_handoff`] with a custom lead, focus, pinned messages, git summary
/// and footer.
pub fn render_handoff_with(
    history: &[HandoffMessage],
    total: usize,
    budget: usize,
    hc: &HandoffContext,
    opts: &HandoffOptions,
    body: &str,
) -> String {
    let (history, pinned) = compact_artifacts(history);
    let budget = if budget == 0 {
        DEFAULT_HANDOFF_CHARS
    } else {
        budget
    };
    let total = total.max(history.len());
    let footer = if opts.footer.is_empty() {
        HANDOFF_FOOTER
    } else {
        &opts.footer
    };
    // Reserve for the longest header this call can produce.
    let mut left =
        budget as i64 - runes(&handoff_header_with(total, &opts.lead, &opts.focus)) as i64;
    let mut kept: Vec<String> = Vec::new();
    for m in &history {
        let mut entry = handoff_entry(m, &m.body);
        let mut n = runes(&entry) as i64;
        if n > left {
            if !kept.is_empty() {
                break;
            }
            // The newest message alone is too big: keep its start.
            match clipped_entry(m, left.max(0) as usize) {
                Some(e) => entry = e,
                None => break,
            }
            n = runes(&entry) as i64;
        }
        kept.push(entry);
        left -= n;
    }
    let mut b = handoff_header_with(total - kept.len(), &opts.lead, &opts.focus);
    for e in kept.iter().rev() {
        b.push_str(e);
    }
    b.push_str(&render_artifacts(&pinned, hc));
    if !opts.pinned_messages.is_empty() {
        b.push_str("## Pinned messages (preserved verbatim across compaction)\n");
        let mut remaining = MAX_PINNED_HANDOFF_CHARS as i64;
        for pm in &opts.pinned_messages {
            let mut entry = handoff_entry(pm, &pm.body);
            let mut n = runes(&entry) as i64;
            if n > remaining {
                match clipped_entry(pm, remaining.max(0) as usize) {
                    Some(e) => entry = e,
                    None => break,
                }
                n = runes(&entry) as i64;
            }
            b.push_str(&entry);
            remaining -= n;
            if remaining <= 0 {
                break;
            }
        }
    }
    let brief = opts.git_brief.trim();
    if !brief.is_empty() {
        b.push_str("## Workspace git state\n");
        b.push_str(brief);
        b.push_str("\n\n");
    }
    b.push_str(footer);
    b.push_str(body);
    b
}

/// One fenced code block in a message, as byte offsets covering its opening
/// and closing fence lines.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FencedBlock {
    start: usize,
    end: usize,
    kind: String,
}

/// Finds the fenced code blocks in a Markdown body, in order. An unclosed
/// block runs to the end of the body, as Markdown renders it.
fn fenced_blocks(body: &str) -> Vec<FencedBlock> {
    let mut out = Vec::new();
    let mut open: Option<FencedBlock> = None;
    let mut fence = String::new();
    let mut pos = 0;
    while pos < body.len() {
        let end = body[pos..].find('\n').map_or(body.len(), |i| pos + i + 1);
        let line = body[pos..end].trim();
        if let Some(mut o) = open.take() {
            let first = fence.chars().next().unwrap_or('`');
            if line.starts_with(&fence) && line.trim_matches(first).is_empty() {
                o.end = end;
                out.push(o);
            } else {
                open = Some(o);
            }
        } else if let Some(f) = fence_run(line) {
            let kind = line[f.len()..].trim().split(' ').next().unwrap_or("");
            open = Some(FencedBlock {
                start: pos,
                end: 0,
                kind: kind.to_lowercase(),
            });
            fence = f.to_string();
        }
        pos = end;
    }
    if let Some(mut o) = open {
        o.end = body.len();
        out.push(o);
    }
    out
}

/// The run of three or more backticks or tildes a line opens with.
fn fence_run(line: &str) -> Option<&str> {
    let c = line.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = line.len() - line.trim_start_matches(c).len();
    (n >= 3).then(|| &line[..n])
}

/// Takes history newest first and pins the newest block of each pinned kind,
/// replacing every pinned-kind block in the messages with a short note.
/// Earlier versions are dropped: the persona revises the latest, and each old
/// copy would crowd conversation out of the budget. Message bodies are then
/// clipped to [`HANDOFF_ROW_CHARS`].
fn compact_artifacts(history: &[HandoffMessage]) -> (Vec<HandoffMessage>, Vec<HandoffArtifact>) {
    let mut out = Vec::with_capacity(history.len());
    let mut pinned = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for m in history {
        let blocks = fenced_blocks(&m.body);
        let mut body = m.body.clone();
        // Newest block first, so the last in a message wins, and replacing from
        // the end keeps earlier offsets valid.
        for b in blocks.iter().rev() {
            if !PINNED_KINDS.contains(&b.kind.as_str()) {
                continue;
            }
            let src = &m.body[b.start..b.end];
            let mut note = format!(
                "[earlier {} block omitted ({} chars); the latest is under \"Latest artifacts\" below]\n",
                b.kind,
                runes(src)
            );
            if seen.insert(b.kind.clone()) {
                pinned.push(HandoffArtifact {
                    seq: m.seq,
                    kind: b.kind.clone(),
                    source: clip_runes(src, PINNED_BLOCK_CHARS),
                });
                note = format!(
                    "[{} block: shown in full under \"Latest artifacts\" below]\n",
                    b.kind
                );
            }
            body = format!("{}{note}{}", &body[..b.start], &body[b.end..]);
        }
        let mut m = m.clone();
        m.body = clip_runes(&body, HANDOFF_ROW_CHARS);
        out.push(m);
    }
    (out, pinned)
}

/// The handoff section that carries the persona's latest artifacts and the
/// chat's canvases. It sits outside the history budget, which would otherwise
/// drop exactly the large blocks a redraw needs.
fn render_artifacts(pinned: &[HandoffArtifact], hc: &HandoffContext) -> String {
    if pinned.is_empty() && hc.canvases.is_empty() && hc.image_prompts.is_empty() {
        return String::new();
    }
    let mut b = String::from(
        "---\nLatest artifacts from earlier in this chat, in full. When asked to change one, start from this version rather than redrawing it from memory.\n\n",
    );
    // Oldest first, matching the history above.
    for p in pinned.iter().rev() {
        let _ = write!(b, "From message [{}] ({}):\n{}", p.seq, p.kind, p.source);
        if !p.source.ends_with('\n') {
            b.push('\n');
        }
        b.push('\n');
    }
    if !hc.canvases.is_empty() {
        b.push_str("Canvases in this chat. canvas_read one before changing it, then canvas_patch with the version you read as base_version:\n");
        for c in &hc.canvases {
            let _ = writeln!(
                b,
                "- {} {} ({}, version {})",
                c.id,
                go_quote(&c.title),
                c.kind,
                c.version
            );
        }
        for c in hc.canvases.iter().filter(|c| !c.body.is_empty()) {
            let fence = "`".repeat((longest_run(&c.body, '`') + 1).max(3));
            let _ = write!(
                b,
                "\nMost recently changed canvas, {} version {}:\n{fence}{}\n{}\n{fence}\n",
                go_quote(&c.title),
                c.version,
                c.kind,
                clip_runes(&c.body, HANDOFF_CANVAS_CHARS)
            );
        }
        b.push('\n');
    }
    if !hc.image_prompts.is_empty() {
        b.push_str("Images generated in this chat, newest first, by the prompt that made each. To change one, start from its prompt:\n");
        for (i, p) in hc.image_prompts.iter().enumerate() {
            let _ = writeln!(
                b,
                "{}. {}",
                i + 1,
                clip_runes(p.trim(), HANDOFF_IMAGE_PROMPT_CHARS)
            );
        }
        b.push('\n');
    }
    b
}

fn longest_run(s: &str, c: char) -> usize {
    let (mut best, mut n) = (0, 0);
    for ch in s.chars() {
        if ch == c {
            n += 1;
            best = best.max(n);
        } else {
            n = 0;
        }
    }
    best
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
