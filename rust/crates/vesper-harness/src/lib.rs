//! One contract over the vendor coding CLIs (Claude Code, Codex,
//! Antigravity) and the local-model agent loop, ported from
//! `server/internal/harness` and `server/internal/agentdef`. The runner and
//! the guest agent speak only this crate's types; CLI flags, config files,
//! JSONL/JSON-RPC quirks and tool-policy hooks stay behind it.

pub mod agentdef; // server/internal/agentdef
pub mod core; // harness.go types, Harness/Parser traits, usage limits, pricing, tools, activity, plan, reply blocks
pub mod instructions; // instructions.go + AGENTS.md composition from harness.go
pub mod policy; // native replacement for tool_hook.py / no_tools_hook.py (policy-check)
pub mod session; // session.go: persistent session traits and process plumbing
pub mod skills; // skills.go
