//! The harness contract: what a turn is, what the runner executes, the
//! normalized events a parser emits, and the `Harness`/`Parser` traits every
//! adapter implements.
//!
//! Adapters (Claude Code, Codex, Antigravity, local) live in sibling modules
//! of this crate and implement `Harness` (plus `session::SessionHarness` /
//! `session::PersistentSessionHarness` for the bidirectional protocols).
//! The name → adapter registry belongs with them and isn't part of this module.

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

/// Variables that name a harness's temp directory. A sandbox that gives a
/// turn its own temp dir sets every one: `TMPDIR` alone isn't enough, since
/// Claude Code on macOS ignores it and uses `/tmp/claude-<uid>`.
pub const TEMP_DIR_ENV_VARS: &[&str] = &["TMPDIR", "CLAUDE_CODE_TMPDIR"];

/// Where a turn runs, as seen from inside its environment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Workspace {
    /// Shared runner cache; execution scopes may write it.
    pub dependency_cache_dir: String,
    /// Absolute path of the checkout, e.g. /workspace.
    pub dir: String,
    /// Directories outside `dir` the turn may read but not write: an aside's
    /// view of its parent's checkout. Adapters only widen what the harness's
    /// file tools may read; they never become writable roots.
    pub read_dirs: Vec<String>,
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
    /// Empty means the turn writes `tool_hook.py` /
    /// `no_tools_hook.py` into the workspace and runs them with python3 (see
    /// `PolicyHook`).
    pub policy_hook_command: Vec<String>,
    /// How long a policy request may be held open waiting for the person's
    /// approval, in seconds. 0 keeps today's behaviour (15 s client timeout,
    /// 20 s hook timeout). When > 0 the policy client's HTTP timeout becomes
    /// this value (`VESPER_POLICY_TIMEOUT_SECS`) and each harness's policy
    /// hook timeout becomes this plus 15 s.
    pub policy_wait_secs: u64,
}

impl Workspace {
    /// The policy hook's timeout in seconds: `default` unless a wait is set,
    /// then the wait plus 15 s of headroom.
    pub fn policy_hook_timeout(&self, default: u64) -> u64 {
        if self.policy_wait_secs > 0 {
            self.policy_wait_secs.saturating_add(15)
        } else {
            default
        }
    }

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
    /// Images attached to the prompt. Each attachment may carry a
    /// workspace-relative file path (used by Codex and Antigravity), inline
    /// encoded bytes (used by Claude Code and Antigravity ACP), or both.
    pub images: Vec<ImageAttachment>,
    /// Per-turn instructions appended without touching AGENTS.md.
    pub system_append: String,
    /// Isolates generated temp config filenames when turns share a workspace.
    pub config_tag: String,
}

impl Turn {
    /// Workspace-relative or absolute paths of all attached images that have one.
    pub fn image_paths(&self) -> Vec<&str> {
        self.images
            .iter()
            .filter_map(|im| im.path.as_deref().filter(|p| !p.is_empty()))
            .collect()
    }

    /// Inline encoded images for adapters that send base64 content blocks.
    pub fn inline_images(&self) -> Vec<&InlineImage> {
        self.images
            .iter()
            .filter_map(|im| im.inline.as_ref())
            .collect()
    }
}

/// An image attached to a [`Turn`], carrying a workspace file path, inline
/// encoded bytes, or both so callers don't split attachments by harness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageAttachment {
    /// Workspace-relative (or absolute) path to the image file, if written to disk.
    pub path: Option<String>,
    /// Encoded image bytes, if loaded in memory.
    pub inline: Option<InlineImage>,
}

impl ImageAttachment {
    pub fn path(path: impl Into<String>) -> ImageAttachment {
        ImageAttachment {
            path: Some(path.into()),
            inline: None,
        }
    }

    pub fn inline(media_type: impl Into<String>, data: Vec<u8>) -> ImageAttachment {
        ImageAttachment {
            path: None,
            inline: Some(InlineImage {
                media_type: media_type.into(),
                data,
            }),
        }
    }

    pub fn with_inline(path: impl Into<String>, inline: InlineImage) -> ImageAttachment {
        ImageAttachment {
            path: Some(path.into()),
            inline: Some(inline),
        }
    }
}

/// An image delivered as bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InlineImage {
    pub media_type: String,
    pub data: Vec<u8>,
}

/// How a harness receives mid-turn steering messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SteerMode {
    /// Mid-turn steering is not supported.
    #[default]
    None,
    /// Steers are pushed over the active stdio session via `SessionControl::steer`.
    Push,
    /// The harness claims pending steers externally through Vesper's hook/MCP endpoints.
    ExternalClaim,
}

/// Which image attachment form a harness accepts on turns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageInputSupport {
    #[default]
    None,
    /// Workspace file paths (`ImageAttachment::path`).
    FilePath,
    /// Inline base64 content blocks (`ImageAttachment::inline`).
    InlineBytes,
    /// Both workspace paths and inline content blocks.
    Both,
}

/// Declarative summary of what a [`Harness`] adapter supports, replacing
/// scattered runtime probes across runners and clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HarnessCapabilities {
    pub sessions: bool,
    pub persistent_sessions: bool,
    /// A warm persistent session takes a different model or effort on its
    /// next turn ([`crate::session::PersistentSession::prepare_model`]), so
    /// changing either doesn't cost a new process.
    pub live_selection: bool,
    /// Can a newly launched CLI restore history from a session ID?
    pub restores_session: bool,
    pub steer_mode: SteerMode,
    pub images: ImageInputSupport,
    pub reports_context_tokens: bool,
    /// The harness automatically loads workspace instruction files (e.g.
    /// `AGENTS.md` or `.agents/rules/vesper-*.md`), so the turn compiler does
    /// not need to duplicate `instructions_markdown` into `system_append`.
    pub loads_workspace_rules: bool,
    /// The harness's shell tool is granted or withheld when its process
    /// starts: a read-only turn's launch drops it, unless the node holds the
    /// turn's writes (`agentdef::OPTION_PLAN_SHELL`). `false`: the shell is
    /// always there and the policy hook judges each call, or there's none.
    pub gates_shell_at_launch: bool,
    /// The program this harness's turns start, found on the runner's `PATH`
    /// (`None` when the harness runs inside `vesper` itself). A process
    /// runner advertises the harness only when it finds this program.
    pub cli: Option<&'static str>,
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

/// What one turn consumed. JSON tags and `omitempty` rules are kept stable.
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

/// What a parser learned by the end of a turn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnResult {
    /// Provider quota/rate limit, eligible for fallback.
    pub usage_limited: bool,
    pub session_id: String,
    pub usage: Usage,
    pub is_error: bool,
    pub error: String,
    /// The last assistant text.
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
    /// Writing to a closed session stream.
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
    /// The context size read so far (`result().usage.context_tokens`),
    /// without copying the result: callers check it after every line.
    fn context_tokens(&self) -> i64 {
        self.result().usage.context_tokens
    }
}

/// One CLI adapter. Adapters live in sibling modules of this crate
/// (claude, codex, antigravity, local); bidirectional ones also implement
/// `SessionHarness` and expose it through `as_session`.
pub trait Harness: Send + Sync {
    /// The `agentdef` harness name, e.g. "claude-code".
    fn name(&self) -> &'static str;
    /// Declarative adapter capabilities (sessions, persistence, steering,
    /// image inputs, and context-token reporting).
    fn capabilities(&self) -> HarnessCapabilities;
    /// A process node writes the section file, but does not run the guest
    /// wrapper that prepends it to the repository's AGENTS.md. Adapters that
    /// depend on that wrapper need a second delivery path here.
    fn process_rules<'a>(&self, _section: &'a str) -> &'a str {
        ""
    }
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

/// Default byte cap on a single tool result placed into model context (~4k
/// tokens). Shared across harness adapters (Claude `BASH_MAX_OUTPUT_LENGTH`,
/// Local agent-loop tool messages, and aligned with Codex's 4,000-token
/// `tool_output_token_limit`) so verbose build/test logs cannot saturate
/// conversation history in a handful of tool calls.
pub const DEFAULT_MODEL_TOOL_OUTPUT_BYTES: usize = 16_000;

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

/// Truncates a large tool result to at most `max_bytes` while keeping both the
/// opening context (~25%) and the tail (~75%, where compiler errors, test
/// failure summaries, and exit diagnostics usually live). Never splits inside
/// a UTF-8 code point and prefers newline boundaries near the cut points.
pub fn clip_head_tail(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let total = s.len();
    // Reserve space for the middle marker; if `max_bytes` is too small to fit
    // head + marker + tail cleanly, fall back to a head-only clip.
    let marker_reserve =
        format!("\n… [truncated {total} bytes from middle of {total}-byte output] …\n").len();
    if max_bytes <= marker_reserve + 32 {
        return clip(s, max_bytes);
    }
    let budget = max_bytes - marker_reserve;
    let head_budget = (budget / 4).max(16);
    let tail_budget = budget.saturating_sub(head_budget).max(16);

    let mut head_end = head_budget.min(total);
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    // Snap head backward to a newline if one sits in the last 25% of head_end.
    if let Some(nl) = s[..head_end].rfind('\n')
        && nl >= head_end * 3 / 4
    {
        head_end = nl + 1;
    }

    let mut tail_start = total.saturating_sub(tail_budget).max(head_end);
    while tail_start < total && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    // Snap tail forward to a newline if one sits in the first 25% of tail.
    let tail_slice = &s[tail_start..];
    if let Some(nl) = tail_slice.find('\n')
        && nl <= tail_slice.len() / 4
    {
        tail_start += nl + 1;
    }

    let omitted = tail_start.saturating_sub(head_end);
    if omitted == 0 {
        return s.to_string();
    }
    format!(
        "{}\n… [truncated {omitted} bytes from middle of {total}-byte output] …\n{}",
        s[..head_end].trim_end_matches('\n'),
        s[tail_start..].trim_start_matches('\n'),
    )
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
    fn clip_head_tail_preserves_head_and_error_tail_within_budget() {
        assert_eq!(clip_head_tail("short", 100), "short");

        let mut log = String::from("HEADER: starting cargo test\n");
        for i in 0..500 {
            log.push_str(&format!("   Compiling crate-{i:04} v0.1.0\n"));
        }
        log.push_str("error[E0425]: cannot find value `missing` in this scope\n");
        let clipped = clip_head_tail(&log, 600);
        assert!(
            clipped.len() <= 600,
            "expected <= 600 bytes, got {}",
            clipped.len()
        );
        assert!(clipped.starts_with("HEADER: starting cargo test"));
        assert!(clipped.contains("truncated "));
        assert!(
            clipped.ends_with("error[E0425]: cannot find value `missing` in this scope\n"),
            "tail error must survive truncation: {clipped:?}"
        );

        // Multibyte UTF-8 characters never panic or split mid-scalar.
        let unicode = "é".repeat(500);
        let clipped_u = clip_head_tail(&unicode, 200);
        assert!(clipped_u.len() <= 200);
        assert!(clipped_u.contains("truncated "));

        // Tiny budget falls back cleanly to clip().
        assert_eq!(clip_head_tail("abcdef", 3), "abc… (3 more bytes)");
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
