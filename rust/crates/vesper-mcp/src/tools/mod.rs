//! Phase 0/1 Agent API & MCP tool modules.
//!
//! Each submodule owns a disjoint set of Go `server/internal/agentapi/*.go`
//! files so parallel helpers implement them without merge conflicts.

pub mod chat;
pub mod codemode;
pub mod dev_tools;
pub mod runs_coord;

use crate::ToolRegistry;

/// Registers all Phase 3a tools into `reg`.
pub fn register_all(reg: &mut ToolRegistry) {
    // @port:meta
    codemode::register(reg);
    chat::register(reg);
    runs_coord::register(reg);
    dev_tools::register(reg);
}
