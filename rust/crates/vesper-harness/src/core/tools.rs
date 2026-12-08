//! Run events name tools in one vocabulary, whichever harness made the call:
//! Claude Code's names for its built-in tools, which the Antigravity and Codex
//! parsers rename to. The activity scenes, run telemetry and the web-search
//! allowlist then read one set of names. Codex's apply_patch keeps its name:
//! no other harness has a multi-file patch tool.

use super::{LEGACY_MCP_SERVER, VESPER_MCP_SERVER};

pub const TOOL_SHELL: &str = "Bash";
pub const TOOL_WEB_SEARCH: &str = "WebSearch";

/// How events name an MCP tool: Vesper's own tools by their bare name, any
/// other server's as mcp__<server>__<tool>.
pub fn mcp_tool_name(server: &str, tool: &str) -> String {
    if server.is_empty() || server == VESPER_MCP_SERVER || server == LEGACY_MCP_SERVER {
        return tool.to_string();
    }
    format!("mcp__{server}__{tool}")
}

/// Renames a Claude Code tool_use name into the shared vocabulary; Claude
/// Code prefixes Vesper's own tools with mcp__vesper__ (or mcp__lazyagents__
/// in pre-rename events).
pub fn claude_tool_name(name: &str) -> &str {
    for srv in [VESPER_MCP_SERVER, LEGACY_MCP_SERVER] {
        if let Some(rest) = name.strip_prefix(&format!("mcp__{srv}__")[..]) {
            return rest;
        }
    }
    name
}

/// Strips Vesper's MCP prefix from Antigravity tool names (both current
/// mcp__vesper_/_ and legacy mcp__lazyagents_/_ forms).
pub fn agy_vesper_tool_name(tool: &str) -> &str {
    for srv in [VESPER_MCP_SERVER, LEGACY_MCP_SERVER] {
        if let Some(rest) = tool.strip_prefix(&format!("mcp__{srv}_")[..]) {
            return rest.strip_prefix('_').unwrap_or(rest);
        }
        if let Some(rest) = tool.strip_prefix(&format!("mcp_{srv}_")[..]) {
            return rest;
        }
    }
    tool
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names() {
        assert_eq!(mcp_tool_name("", "x"), "x");
        assert_eq!(mcp_tool_name("vesper", "x"), "x");
        assert_eq!(mcp_tool_name("lazyagents", "x"), "x");
        assert_eq!(mcp_tool_name("github", "x"), "mcp__github__x");
        assert_eq!(claude_tool_name("mcp__vesper__set_plan"), "set_plan");
        assert_eq!(claude_tool_name("mcp__lazyagents__set_plan"), "set_plan");
        assert_eq!(claude_tool_name("mcp__github__x"), "mcp__github__x");
        assert_eq!(
            agy_vesper_tool_name("mcp__vesper__run_subagent"),
            "run_subagent"
        );
        assert_eq!(
            agy_vesper_tool_name("mcp__vesper_run_subagent"),
            "run_subagent"
        );
        assert_eq!(
            agy_vesper_tool_name("mcp_vesper_run_subagent"),
            "run_subagent"
        );
        assert_eq!(agy_vesper_tool_name("mcp_lazyagents_x"), "x");
        assert_eq!(agy_vesper_tool_name("view_file"), "view_file");
    }
}
