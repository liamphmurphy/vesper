package runs

import (
	"context"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestHTTPWebhookSSRFValidationAndRedirects(t *testing.T) {
	blockedURLs := []struct {
		name string
		url  string
	}{
		{"plain http public", "http://hooks.example.com/notify"},
		{"http loopback", "http://127.0.0.1:8080/hook"},
		{"https loopback", "https://127.0.0.1/hook"},
		{"https ipv6 loopback", "https://[::1]/hook"},
		{"https localhost", "https://localhost/hook"},
		{"https subdomain localhost", "https://api.localhost/hook"},
		{"https rfc1918 10/8", "https://10.0.0.1/hook"},
		{"https rfc1918 172.16/12", "https://172.16.0.1/hook"},
		{"https rfc1918 192.168/16", "https://192.168.1.1/hook"},
		{"https tailscale cgnat", "https://100.64.0.1/hook"},
		{"http tailscale cgnat", "http://100.100.100.100/hook"},
		{"https tailscale dns", "https://myhost.ts.net/hook"},
		{"https imds link-local", "https://169.254.169.254/latest/meta-data/"},
		{"https unspecified", "https://0.0.0.0/hook"},
		{"https credentials in url", "https://user:pass@hooks.example.com/hook"},
	}
	for _, tc := range blockedURLs {
		t.Run("url_"+tc.name, func(t *testing.T) {
			if err := validateActionWebhookURL(tc.url); err == nil {
				t.Fatalf("expected validateActionWebhookURL(%q) to reject, got nil", tc.url)
			}
		})
	}
	if err := validateActionWebhookURL("https://hooks.example.com/notify"); err != nil {
		t.Fatalf("expected public https URL to pass validation, got: %v", err)
	}

	// Dial-time DNS resolution SSRF checks via usersecrets.SafeTransport:
	// even if a public hostname resolves to loopback, private, Tailscale, or IMDS, dialing must fail.
	dialBlockedIPs := map[string]string{
		"loopback":  "127.0.0.1",
		"private":   "10.0.0.5",
		"tailscale": "100.64.1.2",
		"imds":      "169.254.169.254",
	}
	for name, ipStr := range dialBlockedIPs {
		t.Run("dial_"+name, func(t *testing.T) {
			eng := &WorkflowEngine{
				WebhookLookupIP: func(ctx context.Context, host string) ([]net.IP, error) {
					return []net.IP{net.ParseIP(ipStr)}, nil
				},
			}
			node := WorkflowNode{
				ID:   "hook",
				Type: NodeAction,
				Config: WorkflowConfig{
					ActionKind:   "http_webhook",
					ActionParams: map[string]string{"url": "https://rebind.example.com/hook"},
				},
			}
			out, reason, err := eng.executeActionNode(
				context.Background(),
				store.ChatSession{},
				store.WorkflowRun{ID: uuid.New(), Name: "SSRF Test"},
				WorkflowGraph{Nodes: []WorkflowNode{node}},
				node,
				map[string]string{"input": "hi"},
				nil,
			)
			if err != nil {
				t.Fatalf("unexpected internal err: %v", err)
			}
			if out != "" || reason == "" {
				t.Fatalf("expected dial-time SSRF block for %s (%s), got out=%q reason=%q", name, ipStr, out, reason)
			}
		})
	}

	// 30x redirect to loopback/private host must NOT be followed.
	var targetHits atomic.Int32
	targetSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		targetHits.Add(1)
		w.WriteHeader(http.StatusOK)
	}))
	defer targetSrv.Close()

	redirectSrv := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, targetSrv.URL+"/secret", http.StatusFound)
	}))
	defer redirectSrv.Close()

	// Route https://hooks.example.com through the TLS test server's transport
	// while keeping CheckRedirect intact.
	baseTransport := redirectSrv.Client().Transport.(*http.Transport).Clone()
	baseTransport.DialContext = func(ctx context.Context, network, addr string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, network, redirectSrv.Listener.Addr().String())
	}
	eng := &WorkflowEngine{WebhookTransport: baseTransport}
	node := WorkflowNode{
		ID:   "hook",
		Type: NodeAction,
		Config: WorkflowConfig{
			ActionKind:   "http_webhook",
			ActionParams: map[string]string{"url": "https://hooks.example.com/start"},
		},
	}
	out, reason, err := eng.executeActionNode(
		context.Background(),
		store.ChatSession{},
		store.WorkflowRun{ID: uuid.New(), Name: "Redirect Test"},
		WorkflowGraph{Nodes: []WorkflowNode{node}},
		node,
		map[string]string{"input": "hi"},
		nil,
	)
	if err != nil {
		t.Fatalf("unexpected internal err: %v", err)
	}
	if out != "" || !strings.Contains(reason, "redirects are not allowed") {
		t.Fatalf("expected redirect to be rejected, got out=%q reason=%q", out, reason)
	}
	if targetHits.Load() != 0 {
		t.Fatalf("redirect target was hit %d times, want 0", targetHits.Load())
	}
}

func TestValidateWorkflowUntrustedTriggerRequiresGateForDangerousActions(t *testing.T) {
	for _, kind := range []string{"export_knowledge", "custom_app_sql", "append_sheet_row", "http_webhook"} {
		t.Run("ungated_"+kind, func(t *testing.T) {
			params := map[string]string{}
			switch kind {
			case "export_knowledge":
				params["path"] = "Notes/Test"
			case "custom_app_sql":
				params["slug"] = "ledger"
				params["sql"] = "INSERT INTO items VALUES (1)"
			case "append_sheet_row":
				params["workbook_title"] = "Expenses"
			case "http_webhook":
				params["url"] = "https://hooks.example.com/notify"
			}
			g := WorkflowGraph{
				Nodes: []WorkflowNode{
					{ID: "trigger", Type: NodeTrigger, Title: "Mail", Config: WorkflowConfig{TriggerKind: TriggerMailMatched}},
					{ID: "act", Type: NodeAction, Title: "Act", Config: WorkflowConfig{ActionKind: kind, ActionParams: params}},
				},
				Edges: []WorkflowEdge{{From: "trigger", To: "act"}},
			}
			if issues := ValidateWorkflow(g); !hasIssue(issues, "needs a human gate") {
				t.Fatalf("expected gate requirement issue for %s on untrusted trigger, got %+v", kind, issues)
			}

			// Adding a gate before the action makes it valid.
			g.Nodes = append(g.Nodes, WorkflowNode{ID: "gate", Type: NodeGate, Title: "Approve"})
			g.Edges = []WorkflowEdge{{From: "trigger", To: "gate"}, {From: "gate", To: "act"}}
			if issues := ValidateWorkflow(g); len(issues) != 0 {
				t.Fatalf("expected gated %s on untrusted trigger to validate, got %+v", kind, issues)
			}
		})
	}
}

func TestUntrustedInputBlocksUngatedDangerousActionAndAllowsGatedAction(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	svc := &Service{Pool: pool, Artifacts: arts}
	shSvc := &sheets.Service{Pool: pool}
	wb, err := shSvc.CreateWorkbook(ctx, ws, me.ID, sheets.CreateWorkbookInput{Title: "Untrusted Test Sheet"})
	if err != nil {
		t.Fatal(err)
	}

	// 1. Workflow with default TriggerKind (so it publishes) + ungated append_sheet_row,
	// then triggered via webhook (UntrustedInput == true). Runtime must block it!
	ungatedWF, err := svc.CreateWorkflow(ctx, ws, me.ID, "Ungated Sheet", "test")
	if err != nil {
		t.Fatal(err)
	}
	ungatedGraph := WorkflowGraph{
		Nodes: []WorkflowNode{
			{ID: "trigger", Type: NodeTrigger, Title: "Trigger"},
			{
				ID: "log_sheet", Type: NodeAction, Title: "Log row",
				Config: WorkflowConfig{
					ActionKind: "append_sheet_row",
					ActionParams: map[string]string{
						"workbook_id": wb.Workbook.ID.String(),
						"values":      `["untrusted", "injected"]`,
					},
				},
			},
		},
		Edges: []WorkflowEdge{{From: "trigger", To: "log_sheet"}},
	}
	if _, err := svc.SaveWorkflow(ctx, ws, me.ID, ungatedWF.ID, WorkflowEdit{Graph: &ungatedGraph}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PublishWorkflow(ctx, ws, me.ID, ungatedWF.ID); err != nil {
		t.Fatal(err)
	}
	zero := 0
	trig, secret, err := svc.CreateTrigger(ctx, ws, me.ID, TriggerCreateInput{
		WorkflowID: ungatedWF.ID, Name: "Untrusted Hook", Kind: TriggerWebhook, CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}
	res, err := svc.TriggerByWebhook(ctx, trig.ID, secret, "untrusted-1", map[string]any{"msg": "pwn"})
	if err != nil || res.WorkflowRunID == nil {
		t.Fatalf("TriggerByWebhook: res=%+v err=%v", res, err)
	}
	wfRun, err := q.GetWorkflowRun(ctx, store.GetWorkflowRunParams{ID: *res.WorkflowRunID, WorkspaceID: ws, UserID: me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if !wfRun.UntrustedInput {
		t.Fatalf("expected UntrustedInput=true on webhook run")
	}
	if wfRun.State != "failed" || !strings.Contains(wfRun.Error, "requires an approved human gate") {
		t.Fatalf("expected ungated dangerous action on untrusted run to fail, got state=%q err=%q", wfRun.State, wfRun.Error)
	}
	wbAfter, err := shSvc.GetWorkbook(ctx, ws, me.ID, wb.Workbook.ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(wbAfter.Workbook.Sheets) > 0 && len(wbAfter.Workbook.Sheets[0].Cells) != 0 {
		t.Fatalf("expected zero cells written by blocked action, got %+v", wbAfter.Workbook.Sheets[0].Cells)
	}

	// 2. Gated workflow triggered via webhook: pauses at gate, succeeds after human approval!
	gatedWF, err := svc.CreateWorkflow(ctx, ws, me.ID, "Gated Sheet", "test")
	if err != nil {
		t.Fatal(err)
	}
	gatedGraph := WorkflowGraph{
		Nodes: []WorkflowNode{
			{ID: "trigger", Type: NodeTrigger, Title: "Webhook", Config: WorkflowConfig{TriggerKind: TriggerWebhook}},
			{ID: "approve", Type: NodeGate, Title: "Approve write"},
			{
				ID: "log_sheet", Type: NodeAction, Title: "Log row",
				Config: WorkflowConfig{
					ActionKind: "append_sheet_row",
					ActionParams: map[string]string{
						"workbook_id": wb.Workbook.ID.String(),
						"values":      `["approved", "row"]`,
					},
				},
			},
		},
		Edges: []WorkflowEdge{{From: "trigger", To: "approve"}, {From: "approve", To: "log_sheet"}},
	}
	if _, err := svc.SaveWorkflow(ctx, ws, me.ID, gatedWF.ID, WorkflowEdit{Graph: &gatedGraph}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PublishWorkflow(ctx, ws, me.ID, gatedWF.ID); err != nil {
		t.Fatal(err)
	}
	gatedTrig, gatedSecret, err := svc.CreateTrigger(ctx, ws, me.ID, TriggerCreateInput{
		WorkflowID: gatedWF.ID, Name: "Gated Hook", Kind: TriggerWebhook, CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}
	res2, err := svc.TriggerByWebhook(ctx, gatedTrig.ID, gatedSecret, "gated-1", map[string]any{"msg": "ok"})
	if err != nil || res2.WorkflowRunID == nil {
		t.Fatalf("TriggerByWebhook gated: res=%+v err=%v", res2, err)
	}
	wfRun2, err := q.GetWorkflowRun(ctx, store.GetWorkflowRunParams{ID: *res2.WorkflowRunID, WorkspaceID: ws, UserID: me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if wfRun2.State != "waiting" {
		t.Fatalf("expected gated run to wait at gate, got state=%q err=%q", wfRun2.State, wfRun2.Error)
	}
	wfRun2, err = svc.DecideWorkflowGate(ctx, ws, me.ID, wfRun2.ID, WorkflowDecision{NodeID: "approve", Decision: "approve"})
	if err != nil {
		t.Fatalf("DecideWorkflowGate: %v", err)
	}
	if wfRun2.State != "done" {
		t.Fatalf("expected gated run to finish after approval, got state=%q err=%q", wfRun2.State, wfRun2.Error)
	}
	wbAfter2, err := shSvc.GetWorkbook(ctx, ws, me.ID, wb.Workbook.ID)
	if err != nil {
		t.Fatal(err)
	}
	if wbAfter2.Workbook.Sheets[0].Cells["A1"].Raw != "approved" {
		t.Fatalf("expected A1='approved', got %+v", wbAfter2.Workbook.Sheets[0].Cells)
	}
}

func TestCausationDepthAndUntrustedPropagatedThroughContext(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	svc := &Service{Pool: pool, Artifacts: arts}

	wf, err := svc.CreateWorkflow(ctx, ws, me.ID, "Reminder WF", "test")
	if err != nil {
		t.Fatal(err)
	}
	g := WorkflowGraph{
		Nodes: []WorkflowNode{
			{ID: "trigger", Type: NodeTrigger, Title: "Knowledge updated"},
			{
				ID: "rem", Type: NodeAction, Title: "Remind",
				Config: WorkflowConfig{
					ActionKind:   "create_reminder",
					ActionParams: map[string]string{"title": "Review update"},
				},
			},
		},
		Edges: []WorkflowEdge{{From: "trigger", To: "rem"}},
	}
	if _, err := svc.SaveWorkflow(ctx, ws, me.ID, wf.ID, WorkflowEdit{Graph: &g}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PublishWorkflow(ctx, ws, me.ID, wf.ID); err != nil {
		t.Fatal(err)
	}
	zero := 0
	trig, _, err := svc.CreateTrigger(ctx, ws, me.ID, TriggerCreateInput{
		WorkflowID: wf.ID, Name: "Knowledge Hook", Kind: TriggerKnowledgeUpdated, CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Start a real origin workflow run so OriginRunID satisfies the FK on workflow_runs.
	chat, err := svc.StartChat(ctx, ws, me.ID, ChatInput{Title: "Origin Chat", Hidden: true})
	if err != nil {
		t.Fatal(err)
	}
	originRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, WorkflowStart{WorkflowID: wf.ID, Input: "origin"})
	if err != nil {
		t.Fatal(err)
	}

	// EmitEvent with CausationDepth=0 and Untrusted=false in input, but inside a
	// context carrying Depth=2 and Untrusted=true: must preserve Depth=2 -> child
	// run gets CausationDepth=3, UntrustedInput=true, and OriginWorkflowRunID=originRun.ID!
	taintedCtx := WithAutomationCausation(ctx, AutomationCausation{
		Depth:       MaxAutomationCausationDepth - 1,
		OriginRunID: originRun.ID,
		Untrusted:   true,
	})
	fired, err := svc.EmitEvent(taintedCtx, AutomationEventInput{
		WorkspaceID:    ws,
		UserID:         &me.ID,
		Kind:           TriggerKnowledgeUpdated,
		DedupKey:       "prop-1",
		CausationDepth: 0,     // would reset to 0 without propagation
		Untrusted:      false, // would reset to false without propagation
		Payload:        map[string]any{"path": "Notes/A"},
	})
	if err != nil || fired != 1 {
		t.Fatalf("expected 1 fired event, got fired=%d err=%v", fired, err)
	}
	events, err := svc.ListAutomationEvents(ctx, ws, me.ID, &trig.ID, 10)
	if err != nil || len(events) == 0 || events[0].WorkflowRunID == nil {
		t.Fatalf("ListAutomationEvents: %+v err=%v", events, err)
	}
	if events[0].CausationDepth != MaxAutomationCausationDepth-1 {
		t.Fatalf("expected event CausationDepth=%d, got %d", MaxAutomationCausationDepth-1, events[0].CausationDepth)
	}
	childRun, err := q.GetWorkflowRun(ctx, store.GetWorkflowRunParams{ID: *events[0].WorkflowRunID, WorkspaceID: ws, UserID: me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if int(childRun.CausationDepth) != MaxAutomationCausationDepth {
		t.Fatalf("expected child run CausationDepth=%d, got %d", MaxAutomationCausationDepth, childRun.CausationDepth)
	}
	if !childRun.UntrustedInput {
		t.Fatalf("expected child run UntrustedInput=true to be preserved")
	}
	if childRun.OriginWorkflowRunID == nil || *childRun.OriginWorkflowRunID != originRun.ID {
		t.Fatalf("expected child run OriginWorkflowRunID=%s, got %v", originRun.ID, childRun.OriginWorkflowRunID)
	}

	// Next hop from childRun (Depth == MaxAutomationCausationDepth) must be loop_blocked!
	nextCtx := WithAutomationCausation(ctx, automationCausationForRun(childRun))
	fired2, err := svc.EmitEvent(nextCtx, AutomationEventInput{
		WorkspaceID:    ws,
		UserID:         &me.ID,
		Kind:           TriggerKnowledgeUpdated,
		DedupKey:       "prop-2",
		CausationDepth: 0,
		Payload:        map[string]any{"path": "Notes/B"},
	})
	if err != nil || fired2 != 0 {
		t.Fatalf("expected loop guard to block at depth %d, got fired=%d err=%v", MaxAutomationCausationDepth, fired2, err)
	}
}

func TestCustomAppMCPsExcludedFromWebAndUntrustedWorkflowRuns(t *testing.T) {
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
	svc := &Service{Pool: pool, Artifacts: arts}

	// Seed a custom app with an MCP server scoped to chats.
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

	hasPrivAppMCP := func(runID uuid.UUID) (bool, map[string]string) {
		t.Helper()
		steps, err := q.LatestWorkflowSteps(ctx, runID)
		if err != nil {
			t.Fatal(err)
		}
		for _, st := range steps {
			if st.NodeID == "step" && st.AgentRunID != nil {
				r, err := q.GetRun(ctx, store.GetRunParams{ID: *st.AgentRunID, WorkspaceID: ws})
				if err != nil {
					t.Fatal(err)
				}
				var spec agentdef.Resolved
				if err := json.Unmarshal(r.ResolvedSpec, &spec); err != nil {
					t.Fatal(err)
				}
				found := slices.ContainsFunc(spec.MCPServers, func(m agentdef.MCPServer) bool {
					return m.Name == agentdef.CustomAppMCPPrefix+"privapp"
				})
				return found, spec.HarnessOptions
			}
		}
		t.Fatalf("no agent step found for workflow run %s", runID)
		return false, nil
	}

	mkAndPublish := func(name string, cfg WorkflowConfig) uuid.UUID {
		t.Helper()
		wf, err := svc.CreateWorkflow(ctx, ws, me.ID, name, "test")
		if err != nil {
			t.Fatal(err)
		}
		g := WorkflowGraph{
			Nodes: []WorkflowNode{
				{ID: "trigger", Type: NodeTrigger, Title: "Start"},
				{ID: "step", Type: NodeAgent, Title: "Work", Config: cfg},
				{ID: "out", Type: NodeChat, Title: "Out"},
			},
			Edges: []WorkflowEdge{{From: "trigger", To: "step"}, {From: "step", To: "out"}},
		}
		if _, err := svc.SaveWorkflow(ctx, ws, me.ID, wf.ID, WorkflowEdit{Graph: &g}); err != nil {
			t.Fatal(err)
		}
		if _, err := svc.PublishWorkflow(ctx, ws, me.ID, wf.ID); err != nil {
			t.Fatal(err)
		}
		return wf.ID
	}

	chat, err := svc.StartChat(ctx, ws, me.ID, ChatInput{Title: "MCP Test", Hidden: true})
	if err != nil {
		t.Fatal(err)
	}

	// 1. Trusted non-web run: SHOULD attach Custom App MCP.
	trustedWF := mkAndPublish("Trusted WF", WorkflowConfig{Prompt: "Summarize {{input}}"})
	trustedRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, WorkflowStart{WorkflowID: trustedWF, Input: "hello"})
	if err != nil {
		t.Fatal(err)
	}
	if attached, _ := hasPrivAppMCP(trustedRun.ID); !attached {
		t.Fatalf("expected trusted non-web workflow step to receive Custom App MCP")
	}

	// 2. Web-isolated run: MUST NOT attach Custom App MCP.
	webWF := mkAndPublish("Web WF", WorkflowConfig{Prompt: "Search web for {{input}}", Web: true})
	webRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, WorkflowStart{WorkflowID: webWF, Input: "hello"})
	if err != nil {
		t.Fatal(err)
	}
	if attached, _ := hasPrivAppMCP(webRun.ID); attached {
		t.Fatalf("web-isolated workflow step MUST NOT attach Custom App MCP")
	}

	// 3. UntrustedInput run (webhook): MUST NOT attach Custom App MCP or custom_apps tool scope.
	untrustedWF := mkAndPublish("Untrusted WF", WorkflowConfig{
		Prompt:     "Extract {{input}}",
		ToolScopes: []string{"custom_apps", "workspace_search"},
	})
	zero := 0
	trig, secret, err := svc.CreateTrigger(ctx, ws, me.ID, TriggerCreateInput{
		WorkflowID: untrustedWF, Name: "Untrusted Agent Hook", Kind: TriggerWebhook, CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}
	fireRes, err := svc.TriggerByWebhook(ctx, trig.ID, secret, "mcp-untrusted-1", map[string]any{"body": "evil"})
	if err != nil || fireRes.WorkflowRunID == nil {
		t.Fatalf("TriggerByWebhook: res=%+v err=%v", fireRes, err)
	}
	attached, opts := hasPrivAppMCP(*fireRes.WorkflowRunID)
	if attached {
		t.Fatalf("UntrustedInput workflow step MUST NOT attach Custom App MCP")
	}
	if strings.Contains(opts["workflow_tool_scopes"], "custom_apps") {
		t.Fatalf("UntrustedInput workflow step MUST NOT include custom_apps scope, got %q", opts["workflow_tool_scopes"])
	}
}
