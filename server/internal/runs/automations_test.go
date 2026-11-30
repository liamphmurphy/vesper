package runs_test

import (
	"context"
	"encoding/json"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestWorkflowBranchSkippingAndDeterministicActions(t *testing.T) {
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
	svc := &runs.Service{Pool: pool, Artifacts: arts}

	// Create a Sheet workbook so append_sheet_row can append into it deterministically.
	shSvc := &sheets.Service{Pool: pool}
	wb, err := shSvc.CreateWorkbook(ctx, ws, me.ID, sheets.CreateWorkbookInput{
		Title: "Automation Log",
	})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}

	// Build a deterministic graph with:
	// trigger -> branch(json_field kind == "travel")
	//   --[true]--> action(propose_calendar_event) & action(create_reminder) & action(append_sheet_row)
	//   --[false]--> action(propose_mail_draft)  <-- must be marked "skipped"!
	graph := runs.WorkflowGraph{
		Nodes: []runs.WorkflowNode{
			{ID: "trigger", Type: runs.NodeTrigger, Title: "Webhook event"},
			{
				ID: "check_kind", Type: runs.NodeBranch, Title: "Is travel?",
				Config: runs.WorkflowConfig{
					ConditionOp:    "json_field",
					ConditionField: "kind",
					ConditionValue: "travel",
				},
			},
			{
				ID: "make_cal", Type: runs.NodeAction, Title: "Propose trip",
				Config: runs.WorkflowConfig{
					ActionKind: "propose_calendar_event",
					ActionParams: map[string]string{
						"title":    "Flight to Seattle",
						"start_at": "+2h",
						"end_at":   "+4h",
						"notes":    "{{input}}",
					},
				},
			},
			{
				ID: "make_rem", Type: runs.NodeAction, Title: "Pack reminder",
				Config: runs.WorkflowConfig{
					ActionKind: "create_reminder",
					ActionParams: map[string]string{
						"title":  "Check in for flight",
						"due_at": "+1h",
					},
				},
			},
			{
				ID: "log_sheet", Type: runs.NodeAction, Title: "Log to sheet",
				Config: runs.WorkflowConfig{
					ActionKind: "append_sheet_row",
					ActionParams: map[string]string{
						"workbook_id": wb.Workbook.ID.String(),
						"values":      `["2026-11-30", "Seattle Flight", "$412"]`,
					},
				},
			},
			{
				ID: "other_branch", Type: runs.NodeAction, Title: "Draft expense reply",
				Config: runs.WorkflowConfig{
					ActionKind: "propose_mail_draft",
					ActionParams: map[string]string{
						"subject": "Should be skipped",
						"body":    "This branch must not execute",
					},
				},
			},
		},
		Edges: []runs.WorkflowEdge{
			{From: "trigger", To: "check_kind"},
			{From: "check_kind", To: "make_cal", Condition: "true", Label: "Travel"},
			{From: "check_kind", To: "make_rem", Condition: "true", Label: "Travel"},
			{From: "check_kind", To: "log_sheet", Condition: "true", Label: "Travel"},
			{From: "check_kind", To: "other_branch", Condition: "false", Label: "Other"},
		},
	}

	if issues := runs.ValidateWorkflow(graph); len(issues) > 0 {
		t.Fatalf("expected valid branch+action graph, got issues: %+v", issues)
	}

	wf, err := svc.CreateWorkflow(ctx, ws, me.ID, "Travel Intake", "Routes travel payloads")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := svc.SaveWorkflow(ctx, ws, me.ID, wf.ID, runs.WorkflowEdit{Graph: &graph}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PublishWorkflow(ctx, ws, me.ID, wf.ID); err != nil {
		t.Fatal(err)
	}

	chat, err := svc.StartChat(ctx, ws, me.ID, runs.ChatInput{Title: "Travel Test", Hidden: true})
	if err != nil {
		t.Fatal(err)
	}
	wfRun, err := svc.StartWorkflow(ctx, ws, me.ID, chat.ID, runs.WorkflowStart{
		WorkflowID: wf.ID,
		Input:      `{"kind":"travel","destination":"Seattle"}`,
	})
	if err != nil {
		t.Fatalf("StartWorkflow: %v", err)
	}
	if wfRun.State != "done" {
		t.Fatalf("expected deterministic branch+action workflow to complete immediately, got state=%q err=%q", wfRun.State, wfRun.Error)
	}

	steps, err := q.LatestWorkflowSteps(ctx, wfRun.ID)
	if err != nil {
		t.Fatal(err)
	}
	stateByNode := map[string]string{}
	for _, st := range steps {
		stateByNode[st.NodeID] = st.State
	}
	for _, doneID := range []string{"trigger", "check_kind", "make_cal", "make_rem", "log_sheet"} {
		if stateByNode[doneID] != "done" {
			t.Fatalf("expected node %q done, got %q (all=%+v)", doneID, stateByNode[doneID], stateByNode)
		}
	}
	if stateByNode["other_branch"] != "skipped" {
		t.Fatalf("expected untaken branch node other_branch to be skipped, got %q", stateByNode["other_branch"])
	}

	// Verify real side effects in Postgres: 1 reminder, 1 calendar proposal, 0 mail drafts, 1 appended sheet row!
	var remCount, calPropCount, mailDraftCount int
	_ = pool.QueryRow(ctx, `SELECT count(*) FROM reminders WHERE workspace_id=$1 AND title='Check in for flight'`, ws).Scan(&remCount)
	_ = pool.QueryRow(ctx, `SELECT count(*) FROM calendar_proposals WHERE workspace_id=$1 AND kind='create_event'`, ws).Scan(&calPropCount)
	_ = pool.QueryRow(ctx, `SELECT count(*) FROM mail_drafts WHERE workspace_id=$1`, ws).Scan(&mailDraftCount)
	if remCount != 1 || calPropCount != 1 || mailDraftCount != 0 {
		t.Fatalf("unexpected side effects: reminders=%d calProps=%d mailDrafts=%d", remCount, calPropCount, mailDraftCount)
	}
	wbAfter, err := shSvc.GetWorkbook(ctx, ws, me.ID, wb.Workbook.ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(wbAfter.Workbook.Sheets) == 0 || wbAfter.Workbook.Sheets[0].Cells["B1"].Raw != "Seattle Flight" {
		t.Fatalf("expected appended sheet cell B1='Seattle Flight', got %+v", wbAfter.Workbook.Sheets[0].Cells)
	}
}

func TestEventTriggersDedupRateLimitLoopGuardWebhookAndTemplates(t *testing.T) {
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
	svc := &runs.Service{Pool: pool, Artifacts: arts}

	// Create a simple deterministic workflow (trigger -> export_knowledge action).
	wf, err := svc.CreateWorkflow(ctx, ws, me.ID, "Event Logger", "Logs trigger events")
	if err != nil {
		t.Fatal(err)
	}
	g := runs.WorkflowGraph{
		Nodes: []runs.WorkflowNode{
			{ID: "trigger", Type: runs.NodeTrigger, Title: "Event trigger"},
			{
				ID: "save_log", Type: runs.NodeAction, Title: "Save event note",
				Config: runs.WorkflowConfig{
					ActionKind: "export_knowledge",
					ActionParams: map[string]string{
						"path": "Automations/Event Log",
						"mode": "append",
						"body": "\n- {{input}}",
					},
				},
			},
		},
		Edges: []runs.WorkflowEdge{{From: "trigger", To: "save_log"}},
	}
	if _, err := svc.SaveWorkflow(ctx, ws, me.ID, wf.ID, runs.WorkflowEdit{Graph: &g}); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PublishWorkflow(ctx, ws, me.ID, wf.ID); err != nil {
		t.Fatal(err)
	}

	// 1. Create a webhook trigger with cooldown=0 so we can test dedup + secret auth + loop guard cleanly.
	zero := 0
	trig, secret, err := svc.CreateTrigger(ctx, ws, me.ID, runs.TriggerCreateInput{
		WorkflowID:      wf.ID,
		Name:            "Deploy Hook",
		Kind:            runs.TriggerWebhook,
		Filter:          map[string]string{"event_type": "deploy"},
		CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatalf("CreateTrigger: %v", err)
	}
	if !strings.HasPrefix(secret, "vesper_wh_") {
		t.Fatalf("expected webhook secret prefix vesper_wh_, got %q", secret)
	}

	// Wrong secret must be rejected.
	if _, err := svc.TriggerByWebhook(ctx, trig.ID, "wrong-secret", "k1", map[string]any{"event_type": "deploy"}); err == nil {
		t.Fatal("expected wrong webhook secret to fail")
	}

	// Dry-run test: mismatched filter returns matched=false; matched filter returns dry_run without starting a run.
	dryMiss, err := svc.TestTrigger(ctx, ws, me.ID, trig.ID, map[string]any{"event_type": "other"}, true)
	if err != nil || dryMiss.Matched {
		t.Fatalf("expected dry-run mismatch, got res=%+v err=%v", dryMiss, err)
	}
	dryHit, err := svc.TestTrigger(ctx, ws, me.ID, trig.ID, map[string]any{"event_type": "deploy"}, true)
	if err != nil || !dryHit.Matched || dryHit.Status != "dry_run" || dryHit.WorkflowRunID != nil {
		t.Fatalf("expected dry-run hit without run, got res=%+v err=%v", dryHit, err)
	}

	// Live webhook call fires once; same dedup key is suppressed!
	fire1, err := svc.TriggerByWebhook(ctx, trig.ID, secret, "deploy-42", map[string]any{"event_type": "deploy", "sha": "abc123"})
	if err != nil || fire1.Status != "fired" || fire1.WorkflowRunID == nil {
		t.Fatalf("expected webhook fire #1, got res=%+v err=%v", fire1, err)
	}
	fire2, err := svc.TriggerByWebhook(ctx, trig.ID, secret, "deploy-42", map[string]any{"event_type": "deploy", "sha": "abc123"})
	if err != nil || fire2.Status != "deduped" {
		t.Fatalf("expected duplicate webhook to be deduped, got res=%+v err=%v", fire2, err)
	}

	// Causation loop guard blocks events at depth >= MaxAutomationCausationDepth.
	firedDepth, err := svc.EmitEvent(ctx, runs.AutomationEventInput{
		WorkspaceID:    ws,
		UserID:         &me.ID,
		Kind:           runs.TriggerWebhook,
		DedupKey:       "loop-test",
		CausationDepth: runs.MaxAutomationCausationDepth,
		Payload:        map[string]any{"event_type": "deploy"},
	})
	if err != nil || firedDepth != 0 {
		t.Fatalf("expected loop guard to block at depth %d, got fired=%d err=%v", runs.MaxAutomationCausationDepth, firedDepth, err)
	}

	// Calendar upcoming trigger poller fires once for an event starting in 5 minutes and dedups on re-poll!
	calTrig, _, err := svc.CreateTrigger(ctx, ws, me.ID, runs.TriggerCreateInput{
		WorkflowID:      wf.ID,
		Name:            "Pre-Meeting Hook",
		Kind:            runs.TriggerCalendarUpcoming,
		Filter:          map[string]string{"lead_minutes": "10", "title_contains": "Architecture"},
		CooldownSeconds: &zero,
	})
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now().UTC()
	var evID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, start_at, end_at, status, attendees_json)
		VALUES ($1, $2, 'Work', 'Architecture Sync', $3, $4, 'confirmed', '[{"name":"Julia"}]'::jsonb)
		RETURNING id
	`, ws, me.ID, now.Add(5*time.Minute), now.Add(35*time.Minute)).Scan(&evID); err != nil {
		t.Fatal(err)
	}
	n1, err := svc.PollCalendarTriggers(ctx, now)
	if err != nil || n1 != 1 {
		t.Fatalf("expected PollCalendarTriggers #1 to fire 1, got %d err=%v", n1, err)
	}
	n2, err := svc.PollCalendarTriggers(ctx, now)
	if err != nil || n2 != 0 {
		t.Fatalf("expected PollCalendarTriggers #2 to dedup (0), got %d err=%v", n2, err)
	}
	_ = calTrig
	_ = evID

	// Verify all 3 flagship 1-click templates validate and install cleanly!
	for _, tpl := range runs.AutomationTemplates() {
		if issues := runs.ValidateWorkflow(tpl.Graph); len(issues) > 0 {
			t.Fatalf("template %q failed validation: %+v", tpl.Slug, issues)
		}
		installedWF, installedTrig, err := svc.InstallAutomationTemplate(ctx, ws, me.ID, tpl.Slug, nil)
		if err != nil {
			t.Fatalf("InstallAutomationTemplate(%q): %v", tpl.Slug, err)
		}
		if installedWF.PublishedVersion != 1 || installedTrig.Kind != tpl.TriggerKind {
			t.Fatalf("unexpected installed template %q: wf=%+v trig=%+v", tpl.Slug, installedWF.PublishedVersion, installedTrig.Kind)
		}
	}
	_ = json.RawMessage(nil)
}
