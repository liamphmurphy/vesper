//! One contract over the vendor coding CLIs (Claude Code, Codex,
//! Antigravity) and the local-model agent loop. The runner and the guest agent speak only this crate's types; CLI flags, config files,
//! JSONL/JSON-RPC quirks and tool-policy hooks stay behind it.

pub mod agentdef; // agent definitions, overrides and enforcement
pub mod antigravity; // Antigravity adapter, agy policy and launch hooks
pub mod claude; // Claude Code adapter
pub mod codex; // Codex adapter
pub mod core; // harness contract, pricing, activity, plans, reply blocks, tool hooks
pub mod gocompat; // exact-format helpers (quoting, durations, number encoding)
pub mod instructions; // the generated AGENTS.md sections
pub mod local; // local-model adapter and its agent loop
pub mod login_files; // login files a turn writes at the checkout root, never committed
pub mod policy; // native tool-policy and no-tools hooks
pub mod registry; // harness name → adapter lookup
pub mod session; // persistent sessions and the Spawner seam
pub mod skills; // skill files written for each harness
