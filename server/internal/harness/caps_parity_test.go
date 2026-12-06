package harness

import (
	"encoding/json"
	"errors"
	"strconv"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

// TestCapabilitiesMatchAdapters holds every harness's row in
// agentdef.Capabilities to what its adapter actually does, through the session
// (or invocation) path the runner uses. The UI and the server read the table to
// decide what a turn can do; a row that drifts from its adapter fails here.
func TestCapabilitiesMatchAdapters(t *testing.T) {
	cases := []struct {
		harness, model string
		adapter        Harness
		// mcpTimeoutSec reads the timeout the invocation gives Vesper's MCP server.
		mcpTimeoutSec func(Invocation) int
		steer         func(*testing.T) error
		// events runs a shell call and a web search with its results through
		// the adapter's parser.
		events func(*testing.T) []Event
	}{
		{
			harness: agentdef.HarnessClaudeCode, model: "opus-5.5", adapter: ClaudeCode{},
			mcpTimeoutSec: func(inv Invocation) int {
				ms, _ := strconv.Atoi(inv.Env["MCP_TOOL_TIMEOUT"])
				return ms / 1000
			},
			steer: func(*testing.T) error { return (&claudeControl{w: newLineWriter(&spyWriteCloser{})}).Steer("focus") },
			events: func(*testing.T) []Event {
				p := ClaudeCode{}.NewParser("")
				var evs []Event
				for _, l := range []string{
					`{"type":"assistant","message":{"content":[{"type":"tool_use","id":"sh1","name":"Bash","input":{"command":"ls"}}]}}`,
					`{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"sh1","content":"go.mod\n"}]}}`,
					`{"type":"assistant","message":{"content":[{"type":"tool_use","id":"ws1","name":"WebSearch","input":{"query":"vesper"}}]}}`,
					`{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"ws1","content":"Web search results for query: \"vesper\"\n\nLinks: [{\"title\":\"Vesper\",\"url\":\"https://example.com/vesper\"}]"}]}}`,
				} {
					evs = append(evs, p.Line([]byte(l))...)
				}
				return evs
			},
		},
		{
			harness: agentdef.HarnessCodex, model: "gpt-5-codex", adapter: Codex{},
			mcpTimeoutSec: func(inv Invocation) int {
				for _, a := range inv.Argv {
					if v, ok := strings.CutPrefix(a, "mcp_servers."+vesperMCPServer+".tool_timeout_sec="); ok {
						n, _ := strconv.Atoi(v)
						return n
					}
				}
				return 0
			},
			steer: func(t *testing.T) error {
				c := &codexControl{w: newLineWriter(&spyWriteCloser{}), thread: "thr-1", turn: "turn-1"}
				errCh := make(chan error, 1)
				go func() { errCh <- c.Steer("focus") }()
				for { // ack the turn/steer request once it is pending
					c.mu.Lock()
					var id int64
					for k := range c.pending {
						id = k
					}
					c.mu.Unlock()
					if id != 0 {
						c.resolve(id, nil)
						return <-errCh
					}
				}
			},
			events: func(*testing.T) []Event {
				var evs []Event
				st := &codexSessionState{emit: func(ev Event) { evs = append(evs, ev) }}
				for _, n := range []string{
					`{"item":{"id":"sh1","type":"commandExecution","command":"ls"}}`,
					`{"item":{"id":"sh1","type":"commandExecution","command":"ls","exitCode":0,"aggregatedOutput":"go.mod\n","status":"completed"}}`,
					`{"item":{"id":"ws1","type":"webSearch","query":"vesper"}}`,
				} {
					method := "item/completed"
					if strings.Contains(n, `"command":"ls"}}`) {
						method = "item/started"
					}
					st.handleNotification(method, []byte(n))
				}
				return evs
			},
		},
		{
			harness: agentdef.HarnessAntigravity, model: "gemini-3.8-flash", adapter: Antigravity{},
			mcpTimeoutSec: func(inv Invocation) int {
				var cfg agyConfigFile
				_ = json.Unmarshal(inv.Files[agyConfigPath], &cfg)
				server, _ := cfg.MCPServers[vesperMCPServer].(map[string]any)
				n, _ := server["timeoutSeconds"].(float64)
				return int(n)
			},
			steer: func(*testing.T) error { return (&agyControl{}).Steer("focus") },
			events: func(*testing.T) []Event {
				var evs []Event
				st := &agySessionState{called: map[string]bool{}, finished: map[string]bool{}, toolNames: map[string]string{},
					emit: func(ev Event) { evs = append(evs, ev) }}
				for _, u := range []string{
					`{"update":{"sessionUpdate":"tool_call","toolCallId":"sh1","name":"run_command","args":{"CommandLine":"ls"}}}`,
					`{"update":{"sessionUpdate":"tool_call_update","toolCallId":"sh1","name":"run_command","status":"completed","content":[{"type":"content","content":{"type":"text","text":"go.mod\n"}}]}}`,
					`{"update":{"sessionUpdate":"tool_call","toolCallId":"ws1","name":"search_web","args":{"query":"vesper"}}}`,
					// agy's results are free text, with no URLs fetch_url can match.
					`{"update":{"sessionUpdate":"tool_call_update","toolCallId":"ws1","name":"search_web","status":"completed","content":[{"type":"content","content":{"type":"text","text":"Vesper: an app for running agents (example.com/vesper)"}}]}}`,
				} {
					st.handleUpdate(json.RawMessage(u))
				}
				return evs
			},
		},
		{
			harness: agentdef.HarnessLocal, model: "qwen2.5-coder:32b", adapter: NewLocalHarness(),
			mcpTimeoutSec: func(inv Invocation) int {
				n, _ := strconv.Atoi(inv.Env["VESPER_LOCAL_MCP_TIMEOUT_SEC"])
				return n
			},
			steer: func(*testing.T) error { return ErrSteerUnsupported },
			events: func(*testing.T) []Event {
				p := NewLocalHarness().NewParser("qwen2.5-coder:32b")
				var evs []Event
				for _, l := range []string{
					`{"type":"tool_call","tool_call_id":"sh1","tool_name":"Bash","tool_args":"{\"command\":\"ls\"}"}`,
					`{"type":"tool_result","tool_call_id":"sh1","tool_name":"Bash","tool_output":"go.mod\n"}`,
					`{"type":"tool_call","tool_call_id":"ws1","tool_name":"WebSearch","tool_args":"{\"query\":\"vesper\"}"}`,
					`{"type":"tool_result","tool_call_id":"ws1","tool_name":"WebSearch","tool_output":"Vesper overview"}`,
				} {
					evs = append(evs, p.Line([]byte(l))...)
				}
				return evs
			},
		},
	}
	if len(cases) != len(agentdef.Harnesses) {
		t.Fatalf("parity covers %d harnesses, want %d; add the new one", len(cases), len(agentdef.Harnesses))
	}
	for _, c := range cases {
		t.Run(c.harness, func(t *testing.T) {
			caps := agentdef.CapsOf(c.harness)
			s := spec("repo:write", "allowed", "tests:run", "allowed")
			s.Harness, s.Model = c.harness, c.model
			s.HarnessOptions[agentdef.OptionWebSearch] = "true"
			s.Skills = []agentdef.Skill{{Name: "probe", Description: "A probe skill.", Body: "Probe."}}
			sh, isSession := c.adapter.(SessionHarness)
			var (
				inv Invocation
				err error
			)
			if isSession {
				inv, err = sh.SessionInvocation(ws, Turn{Spec: s, Prompt: "go"})
			} else {
				inv, err = c.adapter.Invocation(ws, Turn{Spec: s, Prompt: "go"})
			}
			if err != nil {
				t.Fatal(err)
			}
			md := string(ChatAgentsMD(s, nil, "", "", nil))

			if caps.Subagents && !isSession {
				t.Errorf("table says subagents=true, but adapter does not implement SessionHarness")
			}
			if got := agentdef.SubagentsOn(s); got != caps.Subagents {
				t.Errorf("SubagentsOn = %v, table says subagents=%v", got, caps.Subagents)
			}
			if hasGuide := strings.Contains(md, "## Subagents"); hasGuide != caps.Subagents {
				t.Errorf("AGENTS.md has ## Subagents = %v, table says subagents=%v", hasGuide, caps.Subagents)
			}
			if got := c.mcpTimeoutSec(inv); caps.MCPToolTimeoutSec == 0 || got != caps.MCPToolTimeoutSec {
				t.Errorf("MCP tool timeout: invocation gives %ds, table says %ds", got, caps.MCPToolTimeoutSec)
			}
			if caps.SkillsDir != "" {
				if _, ok := inv.Files[caps.SkillsDir+"/probe/SKILL.md"]; !ok {
					t.Errorf("SkillsDir %q: invocation writes no skill there", caps.SkillsDir)
				}
				if strings.Contains(md, "## Skills") {
					t.Error("a harness that discovers skills also got an AGENTS.md skills index")
				}
			} else if !strings.Contains(md, "## Skills") {
				t.Error("a harness without SkillsDir must get an AGENTS.md skills index")
			}
			err = c.steer(t)
			if errors.Is(err, ErrSteerUnsupported) == caps.Steer {
				t.Errorf("Steer = %v, but the table says steer=%v", err, caps.Steer)
			}
			if errors.Is(err, ErrSteerDeferred) {
				if _, ok := inv.Env["VESPER_STEER_URL"]; !ok {
					t.Errorf("hook-delivered steer harness missing VESPER_STEER_URL in session env")
				}
			}

			evs := c.events(t)
			names := map[string]bool{}
			for _, ev := range evs {
				if ev.Type == "tool_call" {
					names[ev.Payload["tool"].(string)] = true
				}
			}
			if !names[toolShell] || !names[toolWebSearch] || len(names) != 2 {
				t.Errorf("tool names %v, want the shared %s and %s", names, toolShell, toolWebSearch)
			}
			if urls := searchResultURLs(evs); (len(urls) > 0) != caps.SearchResultURLs {
				t.Errorf("search result URLs %v, but the table says search_result_urls=%v", urls, caps.SearchResultURLs)
			}
			if offers := strings.Contains(md, "exact WebSearch result URL"); offers != caps.SearchResultURLs {
				t.Errorf("AGENTS.md offers fetching search results = %v, table says %v", offers, caps.SearchResultURLs)
			}
		})
	}
}

// searchResultURLs is what fetch_url may open from a turn's web searches,
// read the way runs.RunWebSearchReturnedURL reads the stored events.
func searchResultURLs(evs []Event) []string {
	queries := map[string]string{}
	var urls []string
	for _, ev := range evs {
		if ev.Payload["tool"] != toolWebSearch {
			continue
		}
		id, _ := ev.Payload["id"].(string)
		switch ev.Type {
		case "tool_call":
			input, _ := ev.Payload["input"].(map[string]any)
			queries[id], _ = input["query"].(string)
		case "tool_result":
			if links, ok := ev.Payload["links"].([]string); ok {
				urls = append(urls, links...)
				continue
			}
			output, _ := ev.Payload["output"].(string)
			urls = append(urls, runs.SearchResultLinks(queries[id], output)...)
		}
	}
	return urls
}
