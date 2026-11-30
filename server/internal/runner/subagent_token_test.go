package runner

import (
	"testing"
)

func TestSanitizeSubagentEnv(t *testing.T) {
	const parentTok = "vsp_parent_live_mcp_token_abc123"
	base := map[string]string{
		"PATH":                           "/usr/bin",
		"LAZYAGENTS_RUN_ID":              "run-1",
		"LAZYAGENTS_TOKEN":               parentTok,
		"CUSTOM_TOKEN_ENV":               parentTok,
		"LAZYAGENTS_POLICY_TOKEN":        parentTok,
		"LAZYAGENTS_POLICY_URL":          "http://api:8000/api/v1/agent/tool-policy",
		"LAZYAGENTS_POLICY_HOOK_PATH":    "/workspace/.lazyagents/tool-policy.py",
		"LAZYAGENTS_POLICY_HOOK_COMMAND": "python3 '/workspace/.lazyagents/tool-policy.py'",
		"VESPER_LOCAL_MCP_TOKEN":         parentTok,
		"VESPER_LOCAL_MCP_URL":           "http://api:8000/mcp",
		"EMBEDDED_AUTH_HEADER":           "Bearer " + parentTok,
		"GIT_AUTHOR_NAME":                "Atlas",
	}

	got := sanitizeSubagentEnv(base, parentTok, "CUSTOM_TOKEN_ENV")

	// Preserves non-token parent env.
	if got["PATH"] != "/usr/bin" || got["LAZYAGENTS_RUN_ID"] != "run-1" || got["GIT_AUTHOR_NAME"] != "Atlas" {
		t.Fatalf("safe env keys lost: %+v", got)
	}
	// Strips all parent token and hook variables.
	for _, stripped := range []string{
		"LAZYAGENTS_TOKEN",
		"CUSTOM_TOKEN_ENV",
		"LAZYAGENTS_POLICY_TOKEN",
		"LAZYAGENTS_POLICY_URL",
		"LAZYAGENTS_POLICY_HOOK_PATH",
		"LAZYAGENTS_POLICY_HOOK_COMMAND",
		"VESPER_LOCAL_MCP_TOKEN",
		"VESPER_LOCAL_MCP_URL",
		"EMBEDDED_AUTH_HEADER",
	} {
		if v, ok := got[stripped]; ok {
			t.Errorf("sanitizeSubagentEnv leaked %s=%q", stripped, v)
		}
	}
	// Does not mutate caller's map.
	if base["LAZYAGENTS_TOKEN"] != parentTok {
		t.Fatalf("base map was mutated")
	}
}
