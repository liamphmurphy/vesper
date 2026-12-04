package harness

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

func explorerSpec(opts ...string) agentdef.Resolved {
	s := spec("repo:write", "allowed", "tests:run", "allowed")
	for i := 0; i+1 < len(opts); i += 2 {
		s.HarnessOptions[opts[i]] = opts[i+1]
	}
	return s
}

func TestNoNativeSubagentConfigsAcrossHarnesses(t *testing.T) {
	for _, tc := range []struct {
		name string
		h    Harness
		s    func() agentdef.Resolved
	}{
		{"claude", ClaudeCode{}, func() agentdef.Resolved { return explorerSpec() }},
		{"codex", Codex{}, func() agentdef.Resolved {
			s := explorerSpec()
			s.Harness, s.Model = agentdef.HarnessCodex, "gpt-5-codex"
			return s
		}},
		{"antigravity", Antigravity{}, func() agentdef.Resolved {
			s := explorerSpec()
			s.Harness, s.Model = agentdef.HarnessAntigravity, "gemini-3.8-flash"
			return s
		}},
	} {
		inv, err := tc.h.Invocation(ws, Turn{Spec: tc.s(), Prompt: "go"})
		if err != nil {
			t.Fatalf("%s Invocation: %v", tc.name, err)
		}
		if slices.Contains(inv.Argv, "--agents") || inv.Env["CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"] != "" {
			t.Errorf("%s emitted native subagent flags/env: argv=%v env=%v", tc.name, inv.Argv, inv.Env)
		}
		if slices.Contains(strings.Split(flag(inv.Argv, "--allowedTools"), ","), "Agent") {
			t.Errorf("%s allowed native Agent tool: %v", tc.name, inv.Argv)
		}
		for path := range inv.Files {
			if strings.Contains(path, "claude-agents.json") || strings.Contains(path, ".agents/agents/") {
				t.Errorf("%s wrote native subagent file %q", tc.name, path)
			}
		}
	}
}

func TestIsolatedSubagentSessionConfigs(t *testing.T) {
	const tag = "subagent-job123"
	wsSandbox := ws
	wsSandbox.ContainerSandbox = true

	// Claude Code: isolated config paths and no MCP servers.
	cs := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
	cInv, err := (ClaudeCode{}).SessionInvocation(wsSandbox, Turn{Spec: cs, Prompt: "read x", ConfigTag: tag})
	if err != nil {
		t.Fatal(err)
	}
	wantClaudeMCP := ".lazyagents/" + tag + "-mcp.json"
	if flag(cInv.Argv, "--mcp-config") != wantClaudeMCP || flag(cInv.Argv, "--settings") != ".lazyagents/"+tag+"-claude-settings.json" {
		t.Fatalf("claude tagged argv = %v", cInv.Argv)
	}
	var cMCP struct {
		MCPServers map[string]any `json:"mcpServers"`
	}
	if err := json.Unmarshal(cInv.Files[wantClaudeMCP], &cMCP); err != nil || len(cMCP.MCPServers) != 0 {
		t.Fatalf("claude OptionNoMCP mcpServers = %v (%v)", cMCP.MCPServers, err)
	}

	// Codex: isolated hook path and no vesper MCP server.
	xs := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
	xs.Harness, xs.Model = agentdef.HarnessCodex, "gpt-5-mini"
	xInv, err := (Codex{}).SessionInvocation(wsSandbox, Turn{Spec: xs, Prompt: "read x", ConfigTag: tag})
	if err != nil {
		t.Fatal(err)
	}
	wantCodexHook := ".lazyagents/" + tag + "-tool-policy.py"
	if len(xInv.Files[wantCodexHook]) == 0 || xInv.Files[toolHookPath] != nil {
		t.Fatalf("codex tagged hook files missing %s: %v", wantCodexHook, xInv.Files)
	}
	for _, a := range xInv.Argv {
		if strings.Contains(a, "mcp_servers."+vesperMCPServer) || strings.Contains(a, "mcp_servers."+legacyMCPServer) {
			t.Fatalf("codex OptionNoMCP registered MCP server: %v", xInv.Argv)
		}
	}

	// Antigravity: isolated config/policy files, isolated_home flag, and no MCP servers.
	as := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
	as.Harness, as.Model = agentdef.HarnessAntigravity, "gemini-3.8-flash"
	aInv, err := (Antigravity{}).SessionInvocation(wsSandbox, Turn{Spec: as, Prompt: "read x", ConfigTag: tag})
	if err != nil {
		t.Fatal(err)
	}
	wantAgyCfg := ".lazyagents/" + tag + "-agy-config.json"
	wantAgyPolicy := ".lazyagents/" + tag + "-agy-policy.py"
	if flag(aInv.Argv, "--config") != wantAgyCfg || len(aInv.Files[wantAgyPolicy]) == 0 || aInv.Files[agyConfigPath] != nil {
		t.Fatalf("agy tagged invocation = %v", aInv.Argv)
	}
	var aCfg struct {
		IsolatedHome bool           `json:"isolated_home"`
		MCPServers   map[string]any `json:"mcp_servers"`
	}
	if err := json.Unmarshal(aInv.Files[wantAgyCfg], &aCfg); err != nil || !aCfg.IsolatedHome || len(aCfg.MCPServers) != 0 {
		t.Fatalf("agy tagged config = %+v (%v)", aCfg, err)
	}
}

func TestSubagentNoParentTokenLeak(t *testing.T) {
	const (
		tag         = "subagent-job456"
		parentToken = "vsp_parent_secret_live_token_1234567890"
		policyToken = "vsp_policy_only_scoped_token_9876543210"
	)

	assertNoParentToken := func(t *testing.T, name string, inv Invocation) {
		t.Helper()
		if v := inv.Env["LAZYAGENTS_TOKEN"]; v != "" {
			t.Errorf("%s leaked LAZYAGENTS_TOKEN=%q", name, v)
		}
		if v := inv.Env["VESPER_LOCAL_MCP_TOKEN"]; v != "" {
			t.Errorf("%s leaked VESPER_LOCAL_MCP_TOKEN=%q", name, v)
		}
		for k, v := range inv.Env {
			if strings.Contains(v, parentToken) {
				t.Errorf("%s env[%q] contains parent token", name, k)
			}
		}
		for p, body := range inv.Files {
			if strings.Contains(string(body), parentToken) {
				t.Errorf("%s file %q contains parent token", name, p)
			}
		}
		for _, a := range inv.Argv {
			if strings.Contains(a, parentToken) {
				t.Errorf("%s argv contains parent token", name)
			}
		}
	}

	// Subagent workspace: parent Token cleared, PolicyToken populated.
	subWS := Workspace{
		Dir:              "/workspace",
		MCPURL:           "http://api:8000/mcp",
		PolicyToken:      policyToken,
		ContainerSandbox: true,
	}
	// Defense-in-depth workspace: even if a caller passes OptionNoMCP with ws.Token still set,
	// LAZYAGENTS_TOKEN must never be emitted and PolicyToken must win for LAZYAGENTS_POLICY_TOKEN.
	defenseWS := Workspace{
		Dir:              "/workspace",
		MCPURL:           "http://api:8000/mcp",
		Token:            parentToken,
		TokenEnv:         "LAZYAGENTS_TOKEN",
		PolicyToken:      policyToken,
		ContainerSandbox: true,
	}

	for _, wsCase := range []struct {
		label string
		ws    Workspace
	}{
		{"subagentWS", subWS},
		{"defenseWS", defenseWS},
	} {
		// Claude Code SessionInvocation: no MCP, no command hook, no policy token at all.
		cs := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
		cInv, err := (ClaudeCode{}).SessionInvocation(wsCase.ws, Turn{Spec: cs, Prompt: "read x", ConfigTag: tag})
		if err != nil {
			t.Fatalf("%s claude: %v", wsCase.label, err)
		}
		assertNoParentToken(t, wsCase.label+"/claude", cInv)
		if v := cInv.Env["LAZYAGENTS_POLICY_TOKEN"]; v != "" {
			t.Errorf("%s/claude SessionInvocation unexpectedly set LAZYAGENTS_POLICY_TOKEN=%q", wsCase.label, v)
		}

		// Codex SessionInvocation: no LAZYAGENTS_TOKEN, LAZYAGENTS_POLICY_TOKEN uses PolicyToken.
		xs := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
		xs.Harness, xs.Model = agentdef.HarnessCodex, "gpt-5-mini"
		xInv, err := (Codex{}).SessionInvocation(wsCase.ws, Turn{Spec: xs, Prompt: "read x", ConfigTag: tag})
		if err != nil {
			t.Fatalf("%s codex: %v", wsCase.label, err)
		}
		assertNoParentToken(t, wsCase.label+"/codex", xInv)
		if got := xInv.Env["LAZYAGENTS_POLICY_TOKEN"]; got != policyToken {
			t.Errorf("%s/codex LAZYAGENTS_POLICY_TOKEN = %q, want %q", wsCase.label, got, policyToken)
		}

		// Antigravity SessionInvocation: no LAZYAGENTS_TOKEN, empty token_env in config, LAZYAGENTS_POLICY_TOKEN uses PolicyToken.
		as := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
		as.Harness, as.Model = agentdef.HarnessAntigravity, "gemini-3.8-flash"
		aInv, err := (Antigravity{}).SessionInvocation(wsCase.ws, Turn{Spec: as, Prompt: "read x", ConfigTag: tag})
		if err != nil {
			t.Fatalf("%s agy: %v", wsCase.label, err)
		}
		assertNoParentToken(t, wsCase.label+"/agy", aInv)
		if got := aInv.Env["LAZYAGENTS_POLICY_TOKEN"]; got != policyToken {
			t.Errorf("%s/agy LAZYAGENTS_POLICY_TOKEN = %q, want %q", wsCase.label, got, policyToken)
		}
		var aCfg struct {
			TokenEnv string `json:"token_env"`
		}
		if err := json.Unmarshal(aInv.Files[".lazyagents/"+tag+"-agy-config.json"], &aCfg); err != nil {
			t.Fatalf("%s/agy config decode: %v", wsCase.label, err)
		}
		if aCfg.TokenEnv != "" {
			t.Errorf("%s/agy config token_env = %q, want empty", wsCase.label, aCfg.TokenEnv)
		}

		// LocalHarness Invocation: no LAZYAGENTS_TOKEN or VESPER_LOCAL_MCP_TOKEN.
		ls := explorerSpec(agentdef.OptionNoMCP, "true", agentdef.OptionSubagents, "false")
		ls.Harness, ls.Model = agentdef.HarnessLocal, "qwen3"
		lInv, err := NewLocalHarness().Invocation(wsCase.ws, Turn{Spec: ls, Prompt: "read x", ConfigTag: tag})
		if err != nil {
			t.Fatalf("%s local: %v", wsCase.label, err)
		}
		assertNoParentToken(t, wsCase.label+"/local", lInv)
	}
}

func TestClaudeSubagentMessagesAreNotTheReply(t *testing.T) {
	lines := []string{
		`{"type":"assistant","message":{"content":[{"type":"text","text":"Let me ask the explorer."},{"type":"tool_use","id":"a1","name":"Agent","input":{"subagent_type":"explorer","prompt":"where?"}}]}}`,
		`{"type":"user","parent_tool_use_id":"a1","message":{"content":"where?"}}`,
		`{"type":"assistant","parent_tool_use_id":"a1","message":{"content":[{"type":"tool_use","id":"s1","name":"Grep","input":{}},{"type":"tool_use","id":"s2","name":"Read","input":{}}]}}`,
		`{"type":"user","parent_tool_use_id":"a1","message":{"content":[{"type":"tool_result","tool_use_id":"s1","content":"x.go:1"},{"type":"tool_result","tool_use_id":"s2","content":"package x"}]}}`,
		`{"type":"assistant","parent_tool_use_id":"a1","message":{"content":[{"type":"text","text":"It's in x.go:1."}]}}`,
		`{"type":"assistant","parent_tool_use_id":"a1","message":{"content":"plain sub agent text"}}`,
		`{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a1","content":"It's in x.go:1."}]}}`,
		`{"type":"assistant","message":{"content":[{"type":"text","text":"Found it in x.go."}]}}`,
	}
	p := ClaudeCode{}.NewParser("")
	var evs []Event
	for _, l := range lines {
		evs = append(evs, p.Line([]byte(l))...)
	}
	res := p.Result()
	if res.Final != "Found it in x.go." {
		t.Errorf("Final = %q", res.Final)
	}
	if res.Usage.ToolCalls != 1 || res.Usage.SubagentToolCalls != 2 {
		t.Errorf("tool calls lead=%d sub=%d, want 1/2", res.Usage.ToolCalls, res.Usage.SubagentToolCalls)
	}
	if res.Usage.ExploreOutputBytes != 0 {
		t.Errorf("sub agent output counted as the lead's: %d", res.Usage.ExploreOutputBytes)
	}
	want := "message tool_call:Agent tool_call:Grep tool_call:Read tool_result:Grep tool_result:Read tool_result:Agent message"
	if types(evs) != want {
		t.Fatalf("events:\n got %s\nwant %s", types(evs), want)
	}
	for i, e := range evs {
		sub := i >= 2 && i <= 5
		if (e.Payload["subagent"] == true) != sub {
			t.Errorf("event %d %s subagent=%v", i, types([]Event{e}), e.Payload["subagent"])
		}
	}
}

func TestSubagentGuideInPrompts(t *testing.T) {
	guide := agentdef.SubagentGuide(explorerSpec())
	if guide == "" {
		t.Fatal("no guide")
	}
	if !strings.Contains(string(AgentsMD("", explorerSpec(), nil, "T-1")), "## Subagents\n\n"+guide) {
		t.Error("lead run: no sub agent guide")
	}
	if !strings.Contains(string(SubagentAgentsMD("", explorerSpec(), nil, "T-1")), "## Subagents\n\n"+guide) {
		t.Error("delegated run: no sub agent guide")
	}
	if strings.Contains(string(AgentsMD("", explorerSpec(agentdef.OptionSubagents, "false"), nil, "T-1")), "run_subagent") {
		t.Error("subagents: false still mentions them")
	}
	// Codex now gets the same Vesper MCP run_subagent/run_subagents guide as Claude and Antigravity.
	codex := explorerSpec()
	codex.Harness = agentdef.HarnessCodex
	if md := string(AgentsMD("", codex, nil, "T-1")); !strings.Contains(md, "run_subagent") || !strings.Contains(md, "run_subagents") {
		t.Error("codex run missing run_subagent/run_subagents guide")
	}
	// A chat encourages its own sub agents instead of forbidding delegation;
	// a chat without them still says not to delegate.
	for _, h := range []string{agentdef.HarnessClaudeCode, agentdef.HarnessCodex, agentdef.HarnessAntigravity} {
		chat := explorerSpec("readonly", "true")
		chat.Harness = h
		md := string(ChatAgentsMD(chat, nil, "", "", nil))
		wantGuide := subagentGuideForHarness(chat)
		if !strings.Contains(md, "## Subagents\n\n"+wantGuide) || strings.Contains(md, "Do not delegate work") || strings.Contains(md, "share your checkout") {
			t.Errorf("%s read-only chat:\n%s", h, md)
		}
		wantAgy := h == agentdef.HarnessAntigravity
		for _, token := range []string{"mcp_vesper_run_subagent", "mcp_vesper_run_subagents", "invoke_subagent", "run_workflow", "schedule"} {
			if strings.Contains(md, token) != wantAgy {
				t.Errorf("%s read-only chat contains %q = %v, want %v", h, token, !wantAgy, wantAgy)
			}
		}
		if strings.Contains(md, "mcp_lazyagents_") {
			t.Errorf("%s read-only chat still references legacy mcp_lazyagents_ prefix", h)
		}
	}
	off := explorerSpec("readonly", "true", agentdef.OptionSubagents, "false")
	if md := string(ChatAgentsMD(off, nil, "", "", nil)); !strings.Contains(md, "Do not delegate work") || strings.Contains(md, "run_subagent") {
		t.Errorf("subagents off chat:\n%s", md)
	}
}
