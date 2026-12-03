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
	if server == "" || server == lazyagentsServer {
		return tool
	}
	return "mcp__" + server + "__" + tool
}

// claudeToolName renames a Claude Code tool_use name into the shared
// vocabulary; Claude Code prefixes Vesper's own tools with mcp__lazyagents__.
func claudeToolName(name string) string {
	return strings.TrimPrefix(name, "mcp__"+lazyagentsServer+"__")
}
