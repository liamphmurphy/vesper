package agentapi

import (
	"encoding/json"
	"slices"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestWorkflowToolsForHonorsOptInScopesAndWebIsolation(t *testing.T) {
	mkRun := func(opts map[string]string) store.Run {
		raw, _ := json.Marshal(agentdef.Resolved{
			Harness:        agentdef.HarnessClaudeCode,
			Model:          "claude-sonnet-4-6",
			HarnessOptions: opts,
		})
		return store.Run{ResolvedSpec: raw}
	}

	// Default: classic read-only workflowTools.
	defTools := workflowToolsFor(mkRun(map[string]string{}))
	if !slices.Equal(defTools, workflowTools) {
		t.Fatalf("default workflow tools = %v, want %v", defTools, workflowTools)
	}

	// Opt-in scopes unlock cross-app tools.
	scoped := workflowToolsFor(mkRun(map[string]string{
		"workflow_tool_scopes": "workspace_search,recordings,calendar,mail_read",
	}))
	for _, want := range []string{"submit_workflow_output", "search_workspace", "recall_context", "read_recording", "list_calendar_events", "mail_propose_draft"} {
		if !slices.Contains(scoped, want) {
			t.Fatalf("expected scoped workflow tools to include %q, got %v", want, scoped)
		}
	}

	// Web search enabled: STRICT isolation — only submit_workflow_output even if scopes were set!
	webRun := workflowToolsFor(mkRun(map[string]string{
		agentdef.OptionWebSearch: "true",
		"workflow_tool_scopes":   "workspace_search,mail_read",
	}))
	if !slices.Equal(webRun, workflowWebTools) {
		t.Fatalf("web workflow tools must remain isolated, got %v", webRun)
	}
}
