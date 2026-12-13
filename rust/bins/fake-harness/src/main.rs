//! Stands in for the `claude`, `codex` and `agy` CLIs in runner tests and
//! demos without API keys. Invoked as `claude -p …` it emits Claude's
//! stream-json and reads the MCP server from --mcp-config; as
//! `codex exec [resume] … --json` (or `codex app-server`) Codex's JSONL (or
//! JSON-RPC), reading the server from `-c mcp_servers.vesper.*` overrides; as
//! `agy` (and `agy models`, `agy acp`) agy's stream-json (or ACP), reading
//! the server from .vesper-run/agy-config.json. Whichever CLI it plays, it
//! does real work through the Vesper MCP server.
//!
//! FAKE_HARNESS_MODE picks the turn's script; the scripts in `turn.rs` and
//! `scripts.rs` define every mode and FAKE_* knob.

mod emit;
mod gocompat;
mod gojson;
mod mcp;
mod media;
mod out;
mod scripts;
mod sessions;
mod turn;

fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    turn::run_turn();
}
