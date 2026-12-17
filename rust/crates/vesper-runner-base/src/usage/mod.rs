//! How much of a harness's plan allowance is left: the session and weekly
//! windows a Claude, Codex or Antigravity subscription has.
//!
//! Readings come from the CLIs themselves, never from their private HTTP
//! endpoints, so the CLI keeps owning authentication and token refresh:
//!
//! - actively, through each CLI's control protocol ([`probe`]): Claude's
//!   `get_usage` control request and Codex app-server's
//!   `account/rateLimits/read`. Neither sends a prompt or spends tokens.
//! - passively, from the `rate_limit_event` lines Claude's stream-json output
//!   carries during every run ([`from_claude_event`]).

mod parse;
mod probe;
mod service;
pub mod store;

pub use parse::{
    ClaudeEvent, Kind, Snapshot, Window, current, from_claude_event, merge,
    normalize_antigravity_window_label, parse_antigravity_usage, parse_claude_usage,
    parse_codex_rate_limits, sort,
};
pub use probe::{PROBE_TIMEOUT, ProbeError, argv, converse, probe};
pub use service::{Clock, FRESH, HARNESSES, ProbeFn, QUEUED_FRESH, Service};
