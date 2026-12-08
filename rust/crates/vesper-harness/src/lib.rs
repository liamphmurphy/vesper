//! One contract over the vendor coding CLIs (Claude Code, Codex,
//! Antigravity) and the local-model agent loop, ported from
//! `server/internal/harness` and `server/internal/agentdef`. The runner and
//! the guest agent speak only this crate's types; CLI flags, config files,
//! JSONL/JSON-RPC quirks and tool-policy hooks stay behind it.

pub mod agentdef; // server/internal/agentdef
pub mod antigravity; // antigravity.go, antigravity_session.go, agy_policy.py, agy_launch.py
pub mod claude; // claude.go, claude_session.go
pub mod codex; // codex.go, codex_session.go
pub mod core; // harness.go contract, pricing, activity, plans, reply blocks, tool hooks
pub mod gocompat; // Go stdlib formatting (strconv.Quote, encoding/json strings, time.ParseDuration)
pub mod instructions; // instructions.go and the generated AGENTS.md sections
pub mod local; // local.go + localmodel's agent loop (client.go, mcp_bridge.go)
pub mod policy; // native tool_hook.py / no_tools_hook.py
pub mod registry; // harness.For / ForConfigured
pub mod session; // session.go: persistent sessions and the Spawner seam
pub mod skills; // skills.go
