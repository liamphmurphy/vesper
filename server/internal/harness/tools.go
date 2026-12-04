package harness

import "strings"

// Run events name tools in one vocabulary, whichever harness made the call:
// Claude Code's names for its built-in tools, which antigravityTool and the
// Codex parsers rename to. The activity scenes, run telemetry
// (Usage.AddToolOutput, run efficiency) and the web-search allowlist then
// read one set of names. Codex's apply_patch keeps its name: no other
// harness has a multi-file patch tool, and every consumer already knows it.
const (
	toolShell     = "Bash"
	toolWebSearch = "WebSearch"
)

// mcpToolName is how events name an MCP tool: Vesper's own tools by their
// bare name, any other server's as mcp__<server>__<tool>.
func mcpToolName(server, tool string) string {
	if server == "" || server == vesperMCPServer || server == legacyMCPServer {
		return tool
	}
	return "mcp__" + server + "__" + tool
}

// claudeToolName renames a Claude Code tool_use name into the shared
// vocabulary; Claude Code prefixes Vesper's own tools with mcp__vesper__
// (or mcp__lazyagents__ in pre-rename events).
func claudeToolName(name string) string {
	if rest, ok := strings.CutPrefix(name, "mcp__"+vesperMCPServer+"__"); ok {
		return rest
	}
	if rest, ok := strings.CutPrefix(name, "mcp__"+legacyMCPServer+"__"); ok {
		return rest
	}
	return name
}

// agyVesperToolName strips Vesper's MCP prefix from Antigravity tool names
// (both current mcp__vesper_/_ and legacy mcp__lazyagents_/_ forms).
func agyVesperToolName(tool string) string {
	for _, srv := range []string{vesperMCPServer, legacyMCPServer} {
		if rest, ok := strings.CutPrefix(tool, "mcp__"+srv+"_"); ok {
			return strings.TrimPrefix(rest, "_")
		}
		if rest, ok := strings.CutPrefix(tool, "mcp_"+srv+"_"); ok {
			return rest
		}
	}
	return tool
}
