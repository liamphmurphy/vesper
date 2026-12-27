//! The Space Coordinator's orchestration-only spec and tool allowlist.
//! Its purpose constants
//! and `IsChatPurpose` live in `runs/mod.rs`.

use std::sync::LazyLock;

use sqlx::PgConnection;
use vesper_harness::agentdef::{OPTION_SPACE_COORDINATOR, Resolved, tool_off};

use super::chat::{ChatCaps, chat_spec};
use super::chat_tools::{CHAT_TOOLS, without_code_mode_tools};
use crate::agents::assistant::SPACE_COORDINATOR_INSTRUCTIONS;
use crate::store::chat_spaces;
use crate::store::models::ChatSession;

/// The read-only Space Coordinator MCP tools that are also callable
/// programmatically inside `run_script` for coordinator runs.
pub const COORDINATOR_READ_TOOLS: &[&str] = &["list_space_threads", "read_thread_digest"];

/// The direct-only Space Coordinator MCP tools that spawn, steer, resolve
/// child threads, or propose durable Space memories.
pub const COORDINATOR_WRITE_TOOLS: &[&str] = &[
    "spawn_space_thread",
    "steer_space_thread",
    "update_space_thread_state",
    "propose_space_memory",
];

/// The MCP tools exclusive to `runs.purpose = 'space_coordinator'`.
pub static COORDINATOR_ONLY_TOOLS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    COORDINATOR_READ_TOOLS
        .iter()
        .chain(COORDINATOR_WRITE_TOOLS)
        .copied()
        .collect()
});

/// Direct repo-coding, push, playground, and PR-gate tools withheld from
/// orchestration-only Space Coordinator runs.
const COORDINATOR_EXCLUDED_CHAT_TOOLS: &[&str] = &[
    "use_repository",
    "request_push",
    "start_playground",
    "playground_status",
    "stop_playground",
    "set_playground_openapi",
    "infer_repo_gates",
    "run_pr_gates",
    "propose_pr_gate_settings",
    "propose_execution_backend",
    "request_packages",
    "start_video",
    "update_video",
    "finish_video",
    "fail_video",
    "start_audio",
    "update_audio",
    "finish_audio",
    "fail_audio",
];

/// The default-deny MCP allowlist for Space Coordinator runs:
/// orchestration-safe chat tools plus the coordinator-only tools.
pub static COORDINATOR_TOOLS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    CHAT_TOOLS
        .iter()
        .filter(|name| !COORDINATOR_EXCLUDED_CHAT_TOOLS.contains(name))
        .chain(COORDINATOR_ONLY_TOOLS.iter())
        .copied()
        .collect()
});

/// The MCP surface of a Space Coordinator run with `spec`:
/// [`COORDINATOR_TOOLS`], less Code Mode's tools when its persona turned
/// Code Mode off, and less the tools of optional features the workspace
/// turned off.
pub fn coordinator_tools_for(spec: &Resolved) -> Vec<String> {
    without_code_mode_tools(&COORDINATOR_TOOLS, spec)
        .into_iter()
        .filter(|name| !tool_off(spec, name))
        .collect()
}

/// Freezes an orchestration-only Space Coordinator run's capabilities. Even
/// when the persona can code, coding scopes and repo bindings are stripped so
/// repo modifications always run in isolated child threads.
pub fn space_coordinator_spec(r: &Resolved, caps: &ChatCaps) -> Resolved {
    let caps = ChatCaps {
        code: false,
        repo_url: String::new(),
        work_branches: Vec::new(),
        aside: false,
        ..caps.clone()
    };
    let mut spec = chat_spec(r, &caps);
    spec.harness_options
        .insert(OPTION_SPACE_COORDINATOR.to_owned(), "true".to_owned());
    spec.instructions.push_str("\n\n");
    spec.instructions.push_str(SPACE_COORDINATOR_INSTRUCTIONS);
    spec
}

/// Whether `chat` is currently pinned as its Space's Coordinator chat.
pub(crate) async fn is_coordinator_chat(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> sqlx::Result<bool> {
    let Some(space_id) = chat.space_id else {
        return Ok(false);
    };
    if chat.parent_chat_id.is_some() || chat.parent_coordinator_chat_id.is_some() {
        return Ok(false);
    }
    Ok(chat_spaces::get_chat_space_by_id(conn, space_id)
        .await?
        .is_some_and(|sp| sp.coordinator_chat_id == Some(chat.id)))
}

#[cfg(test)]
#[path = "coordinator_spec_tests.rs"]
mod tests;
