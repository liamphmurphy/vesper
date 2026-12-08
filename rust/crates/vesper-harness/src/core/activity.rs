//! Throttled "what is the persona doing" lifecycle events.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Event, EventType, Payload};
use crate::gocompat::collapse_fields;

/// How often a streaming thinking or reply block emits a heartbeat, keeping
/// the chat pulse alive without flooding run_events.
pub const ACTIVITY_HEARTBEAT_EVERY: Duration = Duration::from_secs(8);
/// Keep short opening lines and narrated decisions before tool calls from
/// flashing "drafting a reply".
pub const WRITING_REPLY_MIN_BYTES: usize = 160;
pub const WRITING_REPLY_MIN_AGE: Duration = Duration::from_secs(2);
/// Caps a single buffered thinking line while scanning for headings so long
/// prose paragraphs never grow unbounded.
const THINKING_LINE_LIMIT: usize = 256;
/// Caps the heading text emitted on activity events.
const ACTIVITY_DETAIL_MAX_RUNES: usize = 64;

/// What the persona is doing, as the chat status card names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityPhase {
    Thinking,
    WritingReply,
}

impl ActivityPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ActivityPhase::Thinking => "thinking",
            ActivityPhase::WritingReply => "writing_reply",
        }
    }
}

type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

/// Turns streaming thinking, text, and tool-input deltas into throttled
/// lifecycle("activity") events so the chat status card knows whether a
/// persona is actively thinking or drafting a reply rather than stalled.
#[derive(Default)]
pub struct ActivityTracker {
    clock: Option<Clock>,
    phase: Option<ActivityPhase>,
    detail: String,
    last_emit: Option<Instant>,
    text_start: Option<Instant>,
    text_bytes: usize,
    tool_input_start: Option<Instant>,
    think_line: String,
    think_line_overflow: bool,
}

impl ActivityTracker {
    pub fn new() -> ActivityTracker {
        ActivityTracker::default()
    }

    /// A tracker reading time from `clock`, for tests and replays.
    pub fn with_clock(clock: impl Fn() -> Instant + Send + Sync + 'static) -> ActivityTracker {
        ActivityTracker {
            clock: Some(Box::new(clock)),
            ..ActivityTracker::default()
        }
    }

    fn now(&self) -> Instant {
        self.clock.as_ref().map_or_else(Instant::now, |c| c())
    }

    fn since_last_emit(&self, now: Instant) -> Option<Duration> {
        self.last_emit.map(|t| now.saturating_duration_since(t))
    }

    /// Whether the heartbeat interval has passed (always true before the
    /// first emit, like Go's zero time).
    fn heartbeat_due(&self, now: Instant) -> bool {
        self.since_last_emit(now)
            .is_none_or(|d| d >= ACTIVITY_HEARTBEAT_EVERY)
    }

    /// Clears the active phase when a tool call, tool result, or complete
    /// assistant message takes over.
    pub fn reset(&mut self) {
        self.phase = None;
        self.detail.clear();
        self.last_emit = None;
        self.text_start = None;
        self.text_bytes = 0;
        self.tool_input_start = None;
        self.think_line.clear();
        self.think_line_overflow = false;
    }

    /// Restarts the prose threshold for a new assistant text block.
    pub fn reset_text(&mut self) {
        self.text_start = None;
        self.text_bytes = 0;
    }

    /// Records that another status-bearing lifecycle event (e.g. reply_block)
    /// just emitted, so a heartbeat isn't sent immediately after it.
    pub fn touch(&mut self) {
        self.last_emit = Some(self.now());
    }

    fn emit(&mut self, phase: ActivityPhase, detail: &str) -> Vec<Event> {
        self.phase = Some(phase);
        if phase == ActivityPhase::Thinking {
            if !detail.is_empty() {
                self.detail = detail.to_string();
            }
        } else {
            self.detail.clear();
        }
        self.last_emit = Some(self.now());
        let mut p = Payload::new();
        p.insert("state".into(), Value::from("activity"));
        p.insert("phase".into(), Value::from(phase.as_str()));
        if !self.detail.is_empty() {
            p.insert("detail".into(), Value::from(self.detail.clone()));
        }
        vec![Event::new(EventType::Lifecycle, p)]
    }

    fn heartbeat(&mut self, phase: ActivityPhase) -> Vec<Event> {
        let detail = self.detail.clone();
        self.emit(phase, &detail)
    }

    /// Marks the start of a thinking block (or an active model step with no
    /// text yet): emits immediately on transition, then throttles.
    pub fn thinking_start(&mut self) -> Vec<Event> {
        if self.phase != Some(ActivityPhase::Thinking) {
            self.detail.clear();
            self.think_line.clear();
            self.think_line_overflow = false;
            return self.emit(ActivityPhase::Thinking, "");
        }
        if self.heartbeat_due(self.now()) {
            return self.heartbeat(ActivityPhase::Thinking);
        }
        Vec::new()
    }

    /// Consumes incremental thinking text, extracting standalone markdown
    /// headings as they complete and emitting on phase/heading changes or
    /// heartbeat intervals.
    pub fn thinking_delta(&mut self, mut delta: &str) -> Vec<Event> {
        let mut heading = String::new();
        while !delta.is_empty() {
            let Some(i) = delta.find('\n') else {
                self.append_think_line(delta);
                break;
            };
            self.append_think_line(&delta[..i]);
            if !self.think_line_overflow {
                let h = thinking_heading_line(&self.think_line);
                if !h.is_empty() {
                    heading = h;
                }
            }
            self.think_line.clear();
            self.think_line_overflow = false;
            delta = &delta[i + 1..];
        }
        self.after_thinking(heading)
    }

    fn after_thinking(&mut self, heading: String) -> Vec<Event> {
        if self.phase != Some(ActivityPhase::Thinking) {
            self.detail.clear();
            return self.emit(ActivityPhase::Thinking, &heading);
        }
        if !heading.is_empty() && heading != self.detail {
            return self.emit(ActivityPhase::Thinking, &heading);
        }
        if self.heartbeat_due(self.now()) {
            return self.heartbeat(ActivityPhase::Thinking);
        }
        Vec::new()
    }

    fn append_think_line(&mut self, s: &str) {
        if self.think_line_overflow {
            return;
        }
        if self.think_line.len() + s.len() > THINKING_LINE_LIMIT {
            self.think_line.clear();
            self.think_line_overflow = true;
            return;
        }
        self.think_line.push_str(s);
    }

    /// Handles snapshot-style reasoning updates (such as Codex item.started /
    /// item.updated) where each event carries the full text so far.
    pub fn thinking_text(&mut self, full: &str) -> Vec<Event> {
        self.after_thinking(thinking_heading(full))
    }

    /// Tracks incremental assistant prose, switching to writing_reply once it
    /// clears the opening-line threshold and heartbeating thereafter.
    pub fn text_delta(&mut self, delta: &str) -> Vec<Event> {
        if delta.is_empty() {
            return Vec::new();
        }
        let now = self.now();
        let start = *self.text_start.get_or_insert(now);
        self.text_bytes += delta.len();
        self.maybe_writing_reply(now, start)
    }

    /// Tracks snapshot-style assistant prose updates (Codex).
    pub fn text_snapshot(&mut self, full: &str) -> Vec<Event> {
        if full.is_empty() {
            return Vec::new();
        }
        let now = self.now();
        let start = *self.text_start.get_or_insert(now);
        self.text_bytes = full.len();
        self.maybe_writing_reply(now, start)
    }

    fn maybe_writing_reply(&mut self, now: Instant, start: Instant) -> Vec<Event> {
        if self.text_bytes < WRITING_REPLY_MIN_BYTES
            && now.saturating_duration_since(start) < WRITING_REPLY_MIN_AGE
        {
            return Vec::new();
        }
        if self.phase != Some(ActivityPhase::WritingReply) || self.heartbeat_due(now) {
            return self.emit(ActivityPhase::WritingReply, "");
        }
        Vec::new()
    }

    /// A throttled heartbeat while streaming inside a fenced reply block (e.g.
    /// a long interactive app or SVG) so the turn stays alive.
    pub fn heartbeat_if_due(&mut self, phase: ActivityPhase) -> Vec<Event> {
        match self.since_last_emit(self.now()) {
            Some(d) if d >= ACTIVITY_HEARTBEAT_EVERY => self.heartbeat(phase),
            _ => Vec::new(),
        }
    }

    /// Marks the beginning of a streaming tool_use block.
    pub fn tool_input_start_now(&mut self) {
        self.tool_input_start = Some(self.now());
    }

    /// Keeps the pulse alive when a large tool call (such as Write on a long
    /// file) streams input for many seconds before tool_use completes.
    pub fn tool_input_delta(&mut self) -> Vec<Event> {
        let now = self.now();
        let start = *self.tool_input_start.get_or_insert(now);
        if now.saturating_duration_since(start) < WRITING_REPLY_MIN_AGE {
            return Vec::new();
        }
        if !self.heartbeat_due(now) {
            return Vec::new();
        }
        if self.phase != Some(ActivityPhase::Thinking) {
            self.detail.clear();
        }
        self.heartbeat(ActivityPhase::Thinking)
    }
}

/// The newest safe standalone heading from a thinking block (such as
/// "**Checking the test failure**" or "## Checking tests").
pub fn thinking_heading(text: &str) -> String {
    text.split('\n')
        .map(thinking_heading_line)
        .rev()
        .find(|h| !h.is_empty())
        .unwrap_or_default()
}

fn thinking_heading_line(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let candidate = if s.starts_with("**") && s.ends_with("**") && s.len() > 4 {
        let inner = &s[2..s.len() - 2];
        if inner.contains("**") {
            return String::new();
        }
        inner
    } else if s.starts_with('#') {
        let hashes = s.bytes().take(3).take_while(|b| *b == b'#').count();
        match s.as_bytes().get(hashes) {
            Some(b' ' | b'\t') => &s[hashes + 1..],
            _ => return String::new(),
        }
    } else {
        return String::new();
    };
    let candidate = collapse_fields(&candidate.replace('`', ""));
    let candidate = candidate.trim_end_matches([':', '.']).trim();
    let n = candidate.chars().count();
    if !(3..=90).contains(&n) {
        return String::new();
    }
    if ["://", "=", "/Users/", "/home/", "/etc/", "/var/", "/tmp/"]
        .iter()
        .any(|bad| candidate.contains(bad))
    {
        return String::new();
    }
    if n > ACTIVITY_DETAIL_MAX_RUNES {
        let head: String = candidate
            .chars()
            .take(ACTIVITY_DETAIL_MAX_RUNES - 1)
            .collect();
        return format!("{}…", head.trim());
    }
    candidate.to_string()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn thinking_headings() {
        let cases = [
            (
                "**Checking the test failure**\nLooking at stdout.",
                "Checking the test failure".to_string(),
            ),
            (
                "**First pass**\nnotes\n**Verifying `chat-ui.ts`:**\nmore",
                "Verifying chat-ui.ts".into(),
            ),
            (
                "## Reviewing harness parsers.\nDetails.",
                "Reviewing harness parsers".into(),
            ),
            (
                "**Note:** this is a full sentence, not a heading.\n",
                String::new(),
            ),
            ("**One** and **two**\n", String::new()),
            ("**API_KEY=secret**", String::new()),
            ("**https://example.com/private?token=1**", String::new()),
            ("**Checking /Users/me/secret/file.go**", String::new()),
            (&*format!("**{}**", "word ".repeat(20)), String::new()),
            (
                &*format!("## {}", "a".repeat(70)),
                format!("{}…", "a".repeat(63)),
            ),
            ("Just thinking through the next edit.", String::new()),
            ("####Not a heading", String::new()),
        ];
        for (input, want) in cases {
            assert_eq!(thinking_heading(input), want, "{input:?}");
        }
    }

    #[test]
    fn throttles_and_transitions() {
        let t0 = Instant::now();
        let offset = Arc::new(Mutex::new(Duration::ZERO));
        let clock = offset.clone();
        let mut a = ActivityTracker::with_clock(move || t0 + *clock.lock().unwrap());
        let advance = |d: Duration| *offset.lock().unwrap() += d;

        let evs = a.thinking_start();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].str_field("state"), "activity");
        assert_eq!(evs[0].str_field("phase"), "thinking");
        advance(Duration::from_secs(3));
        assert!(a.thinking_delta("considering options\n").is_empty());
        assert!(a.thinking_delta("**Checking ").is_empty());
        let evs = a.thinking_delta("branch state**\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].str_field("detail"), "Checking branch state");
        advance(ACTIVITY_HEARTBEAT_EVERY);
        let evs = a.thinking_delta("still checking\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].str_field("detail"), "Checking branch state");
        assert!(a.text_delta("Let me check.").is_empty());
        let evs = a.text_delta(&"x".repeat(WRITING_REPLY_MIN_BYTES));
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].str_field("phase"), "writing_reply");
        assert!(!evs[0].payload.contains_key("detail"));
        a.reset();
        assert_eq!(a.thinking_start().len(), 1);
        // A long tool input keeps the pulse alive once it outlasts the
        // minimum age and the heartbeat interval.
        a.tool_input_start_now();
        assert!(a.tool_input_delta().is_empty());
        advance(ACTIVITY_HEARTBEAT_EVERY);
        assert_eq!(a.tool_input_delta().len(), 1);
        assert!(a.heartbeat_if_due(ActivityPhase::WritingReply).is_empty());
        advance(ACTIVITY_HEARTBEAT_EVERY);
        assert_eq!(
            a.heartbeat_if_due(ActivityPhase::WritingReply)[0].str_field("phase"),
            "writing_reply"
        );
    }
}
