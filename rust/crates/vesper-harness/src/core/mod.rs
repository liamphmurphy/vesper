//! The harness contract (ported from `server/internal/harness/harness.go`
//! and its shared helpers): what a turn is, what the runner executes, the
//! normalized events a parser emits, and the `Harness`/`Parser` traits every
//! adapter implements.
//!
//! Adapters (Claude Code, Codex, Antigravity, local) live in sibling modules
//! of this crate and implement `Harness` (plus `session::SessionHarness` /
//! `session::PersistentSessionHarness` for the bidirectional protocols).
//! The name → adapter registry (Go's `For`/`ForConfigured`) belongs with them
//! and isn't part of this module.

mod activity;
mod event;
mod limits;
mod plan;
mod pricing;
mod reply_blocks;
mod search_links;
mod tool_hook;
mod tools;

pub use activity::*;
pub use event::*;
pub use limits::*;
pub use plan::*;
pub use pricing::*;
pub use reply_blocks::*;
pub use search_links::*;
pub use tool_hook::*;
pub use tools::*;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agentdef::{self, Mode, Resolved};
use crate::gocompat::{go_f64, is_false, is_zero_f64, is_zero_i64};
use crate::session::{PersistentSessionHarness, SessionHarness};

/// How many delegated children a lead may run at once unless told otherwise.
pub const DEFAULT_MAX_PARALLEL_DELEGATIONS: i64 = 4;

/// Where a turn runs, as seen from inside its environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    /// Shared runner cache; execution scopes may write it.
    pub dependency_cache_dir: String,
    /// Absolute path of the checkout, e.g. /workspace.
    pub dir: String,
    /// The Vesper MCP endpoint, reachable from the turn.
    pub mcp_url: String,
    /// The run's agent token (vsp_…).
    pub token: String,
    /// The env var that carries it, e.g. VESPER_TOKEN.
    pub token_env: String,
    /// An optional policy-only token for tool hooks; `token` when empty.
    pub policy_token: String,
    /// The container is the isolation boundary: Docker blocks the namespaces
    /// Codex's own sandbox (bwrap) needs.
    pub container_sandbox: bool,
    /// Argv prefix of the native policy hook (`vesper-harness`), which the
    /// guest agent ships; hook commands append `policy-check` or `no-tools`.
    /// Empty keeps Go's behavior: the turn writes `tool_hook.py` /
    /// `no_tools_hook.py` into the workspace and runs them with python3 (see
    /// `PolicyHook`).
    pub policy_hook_command: Vec<String>,
}

impl Workspace {
    /// The token tool hooks authorize with.
    pub fn policy_token(&self) -> &str {
        if self.policy_token.is_empty() {
            &self.token
        } else {
            &self.policy_token
        }
    }
}

/// One headless invocation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Turn {
    pub spec: Resolved,
    pub prompt: String,
    /// Resume this harness session when set.
    pub session_id: String,
    /// Files (relative to `Workspace::dir`) attached to the prompt as image
    /// inputs. Only Codex takes them; other harnesses ignore them.
    pub images: Vec<String>,
    /// The same pictures for Claude Code, which takes them as content blocks
    /// in its first message rather than as file arguments.
    pub inline_images: Vec<InlineImage>,
    /// Per-turn instructions appended without touching AGENTS.md.
    pub system_append: String,
    /// Isolates generated temp config filenames when turns share a workspace.
    pub config_tag: String,
}

/// An image delivered as bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineImage {
    pub media_type: String,
    pub data: Vec<u8>,
}

/// What the runner executes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invocation {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Relative to the working directory; written before the turn.
    pub files: BTreeMap<String, Vec<u8>>,
}

/// A run event's type (`run_events.type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    Message,
    ToolCall,
    ToolResult,
    Usage,
    Error,
    Lifecycle,
}

impl EventType {
    pub fn as_str(self) -> &'static str {
        match self {
            EventType::Message => "message",
            EventType::ToolCall => "tool_call",
            EventType::ToolResult => "tool_result",
            EventType::Usage => "usage",
            EventType::Error => "error",
            EventType::Lifecycle => "lifecycle",
        }
    }
}

impl fmt::Display for EventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A run event's JSON payload (`run_events.payload`).
pub type Payload = serde_json::Map<String, Value>;

/// The object inside `v`; anything else yields an empty payload. Meant for
/// `payload(json!({...}))`.
pub fn payload(v: Value) -> Payload {
    match v {
        Value::Object(m) => m,
        _ => Payload::new(),
    }
}

/// A normalized run event.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub kind: EventType,
    pub payload: Payload,
}

impl Event {
    pub fn new(kind: EventType, payload: Payload) -> Event {
        Event { kind, payload }
    }

    /// Decodes this event into its typed [`EventBody`], if canonical.
    pub fn as_body(&self) -> Option<EventBody> {
        EventBody::from_event(self)
    }

    /// The payload's string field, or "".
    pub fn str_field(&self, key: &str) -> &str {
        self.payload.get(key).and_then(Value::as_str).unwrap_or("")
    }
}

/// What one turn consumed. JSON tags and `omitempty` rules match Go's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub session_input_tokens: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub session_output_tokens: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub session_cached_tokens: i64,
    #[serde(skip_serializing_if = "is_false")]
    pub session_cache_known: bool,
    /// claude-code: the session total so far.
    #[serde(skip_serializing_if = "is_zero_f64", serialize_with = "go_f64")]
    pub session_cost_usd: f64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_reported_input_tokens: i64,
    pub cached_tokens: i64,
    pub tool_calls: i64,
    /// Claude Code sub agents' (the explorer's) calls, kept out of
    /// `tool_calls`, which counts the main agent's.
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub subagent_tool_calls: i64,
    #[serde(serialize_with = "go_f64")]
    pub cost_usd: f64,
    /// harness | computed | unknown | "".
    pub cost_source: String,
    /// The prompt size (input + cache read + cache creation) of the main
    /// agent's latest request. 0 means unknown: Codex reports only cumulative
    /// totals, so consumers must not read 0 as "empty".
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub context_tokens: i64,
    /// Bytes of the main agent's tool results, before clipping, by group:
    /// Read/Grep/Glob, Bash, and everything else.
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub explore_output_bytes: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub shell_output_bytes: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub other_output_bytes: i64,
}

impl Usage {
    /// Tallies n bytes of a tool's result under its group.
    pub fn add_tool_output(&mut self, tool: &str, n: i64) {
        match tool {
            "Read" | "Grep" | "Glob" => self.explore_output_bytes += n,
            TOOL_SHELL => self.shell_output_bytes += n,
            _ => self.other_output_bytes += n,
        }
    }
}

/// What a parser learned by the end of a turn (Go's `harness.Result`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnResult {
    /// Provider quota/rate limit, eligible for fallback.
    pub usage_limited: bool,
    pub session_id: String,
    pub usage: Usage,
    pub is_error: bool,
    pub error: String,
    /// The last assistant text (Go's `Final`).
    pub final_text: String,
    /// The first assistant text, when a tool call followed it (runner-set).
    pub opening: String,
    /// Absolute paths of image files the harness reported saving. The runner
    /// reads them only from under the harness's own home.
    pub images: Vec<String>,
    /// The rate_limit_info objects of Claude's rate_limit_event lines, oldest
    /// first.
    pub rate_limits: Vec<Value>,
}

/// Why an adapter, session or spawner failed.
#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("harness: unknown harness {}", crate::gocompat::go_quote(.0))]
    UnknownHarness(String),
    #[error("harness: invalid MCP URL")]
    InvalidMcpUrl,
    #[error("harness: resolve policy hook path: {0}")]
    HookPath(String),
    /// An adapter couldn't build its invocation or speak its protocol.
    #[error("harness: {0}")]
    Protocol(String),
    /// Writing to a closed session stream (Go's io.ErrClosedPipe).
    #[error("io: read/write on closed pipe")]
    ClosedPipe,
    /// The running session can't accept mid-turn steering input.
    #[error("harness session does not support mid-turn steering")]
    SteerUnsupported,
    /// The harness claims pending steers through Vesper's hook/MCP endpoint,
    /// so the runner should leave steers pending instead of aborting the turn.
    #[error("harness session delivers mid-turn steers via external hook or MCP claim")]
    SteerDeferred,
    #[error("harness: cancelled")]
    Cancelled,
    #[error("harness: timed out after {0:?}")]
    Timeout(std::time::Duration),
    #[error("harness: spawn: {0}")]
    Spawn(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Reads one turn's stream, line by line.
pub trait Parser {
    fn line(&mut self, line: &[u8]) -> Vec<Event>;
    fn result(&self) -> TurnResult;
}

/// One CLI adapter. Adapters live in sibling modules of this crate
/// (claude, codex, antigravity, local); bidirectional ones also implement
/// `SessionHarness` and expose it through `as_session`, which replaces Go's
/// `h.(harness.SessionHarness)` type assertion.
pub trait Harness: Send + Sync {
    /// The `agentdef` harness name, e.g. "claude-code".
    fn name(&self) -> &'static str;
    fn invocation(&self, ws: &Workspace, turn: &Turn) -> Result<Invocation, HarnessError>;
    fn new_parser(&self, model: &str) -> Box<dyn Parser + Send>;
    fn as_session(&self) -> Option<&dyn SessionHarness> {
        None
    }
    fn as_persistent(&self) -> Option<&dyn PersistentSessionHarness> {
        None
    }
}

/// Vesper's own MCP server name and its pre-rename alias.
pub const VESPER_MCP_SERVER: &str = agentdef::RESERVED_MCP_NAME;
pub const LEGACY_MCP_SERVER: &str = agentdef::LEGACY_RESERVED_MCP_NAME;

/// Bounds one thinking block in the run's events; the raw log keeps it all.
pub const THINKING_CLIP: usize = 8000;

/// The model's thinking as a message the Activity tab shows beside the step
/// it led to. It has no role, so nothing that reads the assistant's text
/// takes it. `None` for blank thinking.
pub fn thinking_event(text: &str) -> Option<Event> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(
        EventBody::Thinking {
            text: clip(text, THINKING_CLIP),
        }
        .into(),
    )
}

/// Shortens long tool output for the event stream at a UTF-8 boundary; the
/// raw log keeps it all.
pub fn clip(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut cut = n;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}… ({} more bytes)", &s[..cut], s.len() - cut)
}

static CLAUDE_MODEL: LazyLock<Regex> =
    LazyLock::new(|| agentdef::re(r"^(opus|sonnet|haiku|fable)-([0-9]+)\.([0-9]+)$"));

/// Maps definition names ("opus-5.5") to API model ids ("claude-opus-5-5");
/// anything else passes through.
pub fn anthropic_model(m: &str) -> String {
    match CLAUDE_MODEL.captures(m) {
        Some(c) => format!("claude-{}-{}-{}", &c[1], &c[2], &c[3]),
        None => m.to_string(),
    }
}

/// Whether the spec names scope with mode allowed. Unlike `Resolved::mode`,
/// wildcards don't apply: the prompt sections read only exact entries.
pub fn scope_allowed(spec: &Resolved, scope: &str) -> bool {
    spec.scopes
        .iter()
        .find(|s| s.scope == scope)
        .is_some_and(|s| s.mode == Mode::Allowed)
}

/// Whether the spec denies scope; a scope it doesn't name is denied
/// (agentdef `mode_for`).
pub fn scope_denied(spec: &Resolved, scope: &str) -> bool {
    spec.scopes
        .iter()
        .find(|s| s.scope == scope)
        .is_none_or(|s| s.mode == Mode::Denied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_cuts_on_a_char_boundary() {
        assert_eq!(clip("hello", 10), "hello");
        assert_eq!(clip("héllo", 2), "h… (5 more bytes)");
        assert_eq!(clip("abcdef", 3), "abc… (3 more bytes)");
    }

    #[test]
    fn anthropic_model_ids() {
        assert_eq!(anthropic_model("opus-5.5"), "claude-opus-5-5");
        assert_eq!(anthropic_model("fable-5.2"), "claude-fable-5-2");
        assert_eq!(anthropic_model("gpt-5"), "gpt-5");
        assert_eq!(anthropic_model("opus-5.5x"), "opus-5.5x");
    }

    #[test]
    fn thinking_events() {
        assert!(thinking_event("  \n").is_none());
        let e = thinking_event(" hmm ").unwrap();
        assert_eq!(e.kind, EventType::Message);
        assert_eq!(e.str_field("kind"), "thinking");
        assert_eq!(e.str_field("text"), "hmm");
    }

    #[test]
    fn usage_json_matches_go() {
        let golden: Vec<&str> = include_str!("../../testdata/golden/json.txt")
            .lines()
            .collect();
        let full = Usage {
            session_id: "s".into(),
            session_input_tokens: 10,
            session_cache_known: true,
            session_cost_usd: 1.5,
            input_tokens: 100,
            output_tokens: 20,
            cache_reported_input_tokens: 100,
            cached_tokens: 30,
            tool_calls: 2,
            cost_usd: 3.0,
            cost_source: "harness".into(),
            context_tokens: 5,
            shell_output_bytes: 7,
            ..Usage::default()
        };
        let tiny = Usage {
            cost_usd: 0.0123456789,
            session_cost_usd: 1e-7,
            ..Usage::default()
        };
        for (u, want) in [
            (Usage::default(), golden[0]),
            (full, golden[1]),
            (tiny, golden[2]),
        ] {
            assert_eq!(serde_json::to_string(&u).unwrap(), want);
            assert_eq!(serde_json::from_str::<Usage>(want).unwrap(), u);
        }
    }

    #[test]
    fn tool_output_groups() {
        let mut u = Usage::default();
        u.add_tool_output("Read", 3);
        u.add_tool_output("Grep", 1);
        u.add_tool_output("Bash", 5);
        u.add_tool_output("WebFetch", 7);
        assert_eq!(
            (
                u.explore_output_bytes,
                u.shell_output_bytes,
                u.other_output_bytes
            ),
            (4, 5, 7)
        );
    }
}
