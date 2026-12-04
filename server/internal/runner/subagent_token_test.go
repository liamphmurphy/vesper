package runner

import (
	"testing"
)

func TestSanitizeSubagentEnv(t *testing.T) {
	const parentTok = "vsp_parent_live_mcp_token_abc123"
	base := map[string]string{
		"PATH":                           "/usr/bin",
		"VESPER_RUN_ID":              "run-1",
		"VESPER_TOKEN":               parentTok,
		"CUSTOM_TOKEN_ENV":               parentTok,
		"VESPER_POLICY_TOKEN":        parentTok,
		"VESPER_POLICY_URL":          "http://api:8000/api/v1/agent/tool-policy",
		"VESPER_POLICY_HOOK_PATH":    "/workspace/.vesper-run/tool-policy.py",
		"VESPER_POLICY_HOOK_COMMAND": "python3 '/workspace/.vesper-run/tool-policy.py'",
		"VESPER_LOCAL_MCP_TOKEN":         parentTok,
		"VESPER_LOCAL_MCP_URL":           "http://api:8000/mcp",
		"EMBEDDED_AUTH_HEADER":           "Bearer " + parentTok,
		"GIT_AUTHOR_NAME":                "Atlas",
	}

	got := sanitizeSubagentEnv(base, parentTok, "CUSTOM_TOKEN_ENV")

	// Preserves non-token parent env.
	if got["PATH"] != "/usr/bin" || got["VESPER_RUN_ID"] != "run-1" || got["GIT_AUTHOR_NAME"] != "Atlas" {
		t.Fatalf("safe env keys lost: %+v", got)
	}
	// Strips all parent token and hook variables.
	for _, stripped := range []string{
		"VESPER_TOKEN",
		"CUSTOM_TOKEN_ENV",
		"VESPER_POLICY_TOKEN",
		"VESPER_POLICY_URL",
		"VESPER_POLICY_HOOK_PATH",
		"VESPER_POLICY_HOOK_COMMAND",
		"VESPER_LOCAL_MCP_TOKEN",
		"VESPER_LOCAL_MCP_URL",
		"EMBEDDED_AUTH_HEADER",
	} {
		if v, ok := got[stripped]; ok {
			t.Errorf("sanitizeSubagentEnv leaked %s=%q", stripped, v)
		}
	}
	// Does not mutate caller's map.
	if base["VESPER_TOKEN"] != parentTok {
		t.Fatalf("base map was mutated")
	}
}
