package runs

import (
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

func TestIsChatPurpose(t *testing.T) {
	if !IsChatPurpose(PurposeChat) || !IsChatPurpose(PurposeSpaceCoordinator) {
		t.Fatal("chat and space_coordinator must both satisfy IsChatPurpose")
	}
	for _, p := range []string{"ticket", "planning", PurposeResearch, PurposeWorkflow, PurposeLearning, ""} {
		if IsChatPurpose(p) {
			t.Errorf("IsChatPurpose(%q) = true, want false", p)
		}
	}
}

func TestSpaceCoordinatorSpecIsOrchestrationOnly(t *testing.T) {
	base := agentdef.Resolved{
		Harness: agentdef.HarnessClaudeCode,
		Model:   "claude-sonnet-4-6",
		Scopes: []agentdef.ResolvedScope{
			{Scope: "repo:read", Mode: agentdef.Allowed},
			{Scope: "repo:write", Mode: agentdef.Allowed},
			{Scope: "tests:run", Mode: agentdef.Allowed},
		},
	}
	// Even when the persona has CanCode + an attached repo, a Space Coordinator
	// stays orchestration-only: read-only sandbox, no coding scopes, and
	// explicit Coordinator instructions.
	spec := SpaceCoordinatorSpec(base, ChatCaps{
		Code:         true,
		RepoURL:      "https://github.com/example/repo",
		WorkBranches: []string{"feat/a"},
		CodeMode:     true,
	})
	if spec.HarnessOptions["sandbox"] != "read-only" || spec.HarnessOptions["readonly"] != "true" {
		t.Fatalf("coordinator harness options = %v, want read-only sandbox", spec.HarnessOptions)
	}
	for _, scope := range []string{"repo:read", "repo:write", "tests:run"} {
		if got := spec.Mode(scope); got != agentdef.Denied {
			t.Errorf("coordinator scope %s = %s, want denied", scope, got)
		}
	}
	if !agentdef.CodeModeOn(spec) {
		t.Fatal("coordinator should inherit Code Mode when enabled on the persona")
	}
	if !strings.Contains(spec.Instructions, "spawn_space_thread") || !strings.Contains(spec.Instructions, "read_thread_digest") {
		t.Fatalf("coordinator instructions missing orchestration guidance:\n%s", spec.Instructions)
	}
}

func TestCoordinatorToolsAllowlist(t *testing.T) {
	on := SpaceCoordinatorSpec(agentdef.Resolved{Harness: agentdef.HarnessClaudeCode}, ChatCaps{CodeMode: true})
	off := SpaceCoordinatorSpec(agentdef.Resolved{Harness: agentdef.HarnessClaudeCode}, ChatCaps{CodeMode: false})

	toolsOn := CoordinatorToolsFor(on)
	toolsOff := CoordinatorToolsFor(off)

	for _, want := range CoordinatorOnlyTools {
		if !slices.Contains(toolsOn, want) {
			t.Errorf("CoordinatorToolsFor(on) missing %q", want)
		}
		if slices.Contains(ChatTools, want) {
			t.Errorf("Coordinator-only tool %q must not be in regular ChatTools", want)
		}
	}
	for _, excluded := range []string{"use_repository", "request_push", "start_playground", "run_pr_gates"} {
		if slices.Contains(toolsOn, excluded) {
			t.Errorf("orchestration-only CoordinatorTools must not include %q", excluded)
		}
	}
	if !slices.Contains(toolsOn, "run_script") || !slices.Contains(toolsOn, "search_tools") {
		t.Fatal("CoordinatorToolsFor(on) must include run_script and search_tools")
	}
	if slices.Contains(toolsOff, "run_script") || slices.Contains(toolsOff, "search_tools") {
		t.Fatal("CoordinatorToolsFor(off) must omit run_script and search_tools")
	}
}
