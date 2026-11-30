package agentapi

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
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

	// Untrusted input: custom_apps scope (including custom_app_sql) must be excluded.
	untrustedRun := workflowToolsFor(mkRun(map[string]string{
		"workflow_untrusted_input": "true",
		"workflow_tool_scopes":     "workspace_search,custom_apps",
	}))
	if slices.Contains(untrustedRun, "custom_app_sql") || slices.Contains(untrustedRun, "list_custom_apps") {
		t.Fatalf("untrusted workflow tools must exclude custom_apps, got %v", untrustedRun)
	}
	if !slices.Contains(untrustedRun, "search_workspace") {
		t.Fatalf("expected non-custom_apps scope to remain available, got %v", untrustedRun)
	}
}

func TestCustomAppForMCPBlocksWebAndUntrustedWorkflowRuns(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID

	var appID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO custom_apps (workspace_id, user_id, slug, name, manifest)
		VALUES ($1, $2, 'privapp', 'PrivApp', '{"tool_scope":"chats"}'::jsonb)
		RETURNING id
	`, ws, me.ID).Scan(&appID); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO custom_app_versions (app_id, seq, author_type, manifest, files, bundle_js, bundle_mcp_js)
		VALUES ($1, 1, 'user', '{"tool_scope":"chats"}', '{}', 'x', 'export default {}')
	`, appID); err != nil {
		t.Fatal(err)
	}

	svc := &runs.Service{Pool: pool, Artifacts: arts}
	chat, err := svc.StartChat(ctx, ws, me.ID, runs.ChatInput{Title: "MCP Handler Test", Hidden: true})
	if err != nil {
		t.Fatal(err)
	}

	stepAgentRunID := func(wfRunID uuid.UUID) uuid.UUID {
		t.Helper()
		steps, err := q.LatestWorkflowSteps(ctx, wfRunID)
		if err != nil {
			t.Fatal(err)
		}
		for _, st := range steps {
			if st.NodeID == "step" && st.AgentRunID != nil {
				return *st.AgentRunID
			}
		}
		t.Fatalf("no agent step for workflow run %s", wfRunID)
		return uuid.Nil
	}

	mkAndPublish := func(name string, cfg runs.WorkflowConfig) uuid.UUID {
		t.Helper()
		wf, err := svc.CreateWorkflow(ctx, ws, me.ID, name, "test")
		if err != nil {
			t.Fatal(err)
		}
		g := runs.WorkflowGraph{
			Nodes: []runs.WorkflowNode{
				{ID: "trigger", Type: runs.NodeTrigger, Title: "Start"},
				{ID: "step", Type: runs.NodeAgent, Title: "Work", Config: cfg},
				{ID: "out", Type: runs.NodeChat, Title: "Out"},
			},
			Edges: []runs.WorkflowEdge{{From: "trigger", To: "step"}, {From: "step", To: "out"}},
		}
		if _, err := svc.SaveWorkflow(ctx, ws, me.ID, wf.ID, runs.WorkflowEdit{Graph: &g}); err != nil {
			t.Fatal(err)
		}
		if _, err := svc.PublishWorkflow(ctx, ws, me.ID, wf.ID); err != nil {
			t.Fatal(err)
		}
		return wf.ID
	}

	deps := Deps{Q: q, CustomApps: &customapps.Service{Pool: pool}}

	// 1. Trusted non-web run: allowed.
	trustedWF := mkAndPublish("Trusted", runs.WorkflowConfig{Prompt: "Work on {{input}}"})
	trustedRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, runs.WorkflowStart{WorkflowID: trustedWF, Input: "ok"})
	if err != nil {
		t.Fatal(err)
	}
	trustedAgentID := stepAgentRunID(trustedRun.ID)
	if _, _, err := customAppForMCP(ctx, deps, agents.Caller{RunID: &trustedAgentID}, agentdef.CustomAppMCPPrefix+"privapp"); err != nil {
		t.Fatalf("expected trusted non-web workflow run to access custom app MCP, got err=%v", err)
	}

	// 2. Web workflow run: denied.
	webWF := mkAndPublish("Web", runs.WorkflowConfig{Prompt: "Search {{input}}", Web: true})
	webRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, runs.WorkflowStart{WorkflowID: webWF, Input: "ok"})
	if err != nil {
		t.Fatal(err)
	}
	webAgentID := stepAgentRunID(webRun.ID)
	if _, _, err := customAppForMCP(ctx, deps, agents.Caller{RunID: &webAgentID}, agentdef.CustomAppMCPPrefix+"privapp"); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected web workflow run to be denied custom app MCP (ErrNotFound), got err=%v", err)
	}

	// 3. UntrustedInput workflow run: denied.
	untrustedWF := mkAndPublish("Untrusted", runs.WorkflowConfig{Prompt: "Extract {{input}}"})
	zero := 0
	trig, secret, err := svc.CreateTrigger(ctx, ws, me.ID, runs.TriggerCreateInput{
		WorkflowID: untrustedWF, Name: "Webhook", Kind: runs.TriggerWebhook, CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}
	fireRes, err := svc.TriggerByWebhook(ctx, trig.ID, secret, "mcp-deny-1", map[string]any{"msg": "evil"})
	if err != nil || fireRes.WorkflowRunID == nil {
		t.Fatalf("TriggerByWebhook: res=%+v err=%v", fireRes, err)
	}
	untrustedAgentID := stepAgentRunID(*fireRes.WorkflowRunID)
	if _, _, err := customAppForMCP(ctx, deps, agents.Caller{RunID: &untrustedAgentID}, agentdef.CustomAppMCPPrefix+"privapp"); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected UntrustedInput workflow run to be denied custom app MCP (ErrNotFound), got err=%v", err)
	}
}
