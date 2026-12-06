package db_test

import (
	"testing"

	"github.com/google/uuid"
	"github.com/pressly/goose/v3"
)

// Migration 00256 drops all 19 Work-mode tables and cleans up Work-mode rows
// and columns from live tables while preserving live chat_sessions, chat runs,
// workspace-level secrets, and chat-level approval_requests.
func TestDropWorkModeTablesMigration(t *testing.T) {
	f, sqlDB := newFixtureAtVersion(t, 255)
	ctx := t.Context()

	// Seed Work-mode rows that migration 00256 must remove.
	var ticketID, ticketRunID uuid.UUID
	if err := f.pool.QueryRow(ctx, `
		INSERT INTO tickets(workspace_id, project_id, number, key, title)
		VALUES($1, $2, 1, 'PRJ-1', 'Legacy ticket') RETURNING id
	`, f.ws, f.project).Scan(&ticketID); err != nil {
		t.Fatal(err)
	}
	if err := f.pool.QueryRow(ctx, `
		INSERT INTO runs(workspace_id, ticket_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
		VALUES($1, $2, $3, 'managed', 'completed', '{}'::jsonb, 'codex', 'm', 'ticket') RETURNING id
	`, f.ws, ticketID, f.agent).Scan(&ticketRunID); err != nil {
		t.Fatal(err)
	}
	mustExec(t, f.pool, `
		INSERT INTO approval_requests(workspace_id, run_id, ticket_id, agent_id, scope, action_summary, state)
		VALUES($1, $2, $3, $4, 'git:push', 'Legacy ticket approval', 'pending')
	`, f.ws, ticketRunID, ticketID, f.agent)
	mustExec(t, f.pool, `
		INSERT INTO secrets(workspace_id, project_id, name, nonce, ciphertext)
		VALUES($1, $2, 'project:secret', '\x01', '\x02')
	`, f.ws, f.project)

	// Seed live rows that migration 00256 must preserve.
	var chatRunID, chatApprovalID, wsSecretID uuid.UUID
	if err := f.pool.QueryRow(ctx, `
		INSERT INTO runs(workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
		VALUES($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'm', 'chat') RETURNING id
	`, f.ws, f.agent).Scan(&chatRunID); err != nil {
		t.Fatal(err)
	}
	if err := f.pool.QueryRow(ctx, `
		INSERT INTO approval_requests(workspace_id, run_id, chat_id, agent_id, scope, action_summary, state)
		VALUES($1, $2, $3, $4, 'git:push', 'Live chat approval', 'pending') RETURNING id
	`, f.ws, chatRunID, f.chat, f.agent).Scan(&chatApprovalID); err != nil {
		t.Fatal(err)
	}
	if err := f.pool.QueryRow(ctx, `
		INSERT INTO secrets(workspace_id, name, nonce, ciphertext)
		VALUES($1, 'git:pat', '\x03', '\x04') RETURNING id
	`, f.ws).Scan(&wsSecretID); err != nil {
		t.Fatal(err)
	}

	if err := goose.UpToContext(ctx, sqlDB, ".", 256); err != nil {
		t.Fatalf("migrate 00256 up: %v", err)
	}

	// Verify all 19 Work-mode tables were dropped.
	droppedTables := []string{
		"agent_project_overrides",
		"chat_ticket_runs",
		"ticket_change_requests",
		"design_frame_links",
		"ticket_artifacts",
		"ticket_dependencies",
		"ticket_labels",
		"acceptance_criteria",
		"comments",
		"activity_events",
		"plan_steps",
		"planning_sessions",
		"epic_criteria",
		"tickets",
		"epics",
		"labels",
		"saved_views",
		"metric_snapshots",
		"projects",
	}
	if len(droppedTables) != 19 {
		t.Fatalf("expected 19 dropped tables in assertion list, got %d", len(droppedTables))
	}
	for _, tbl := range droppedTables {
		var regclass *string
		if err := f.pool.QueryRow(ctx, `SELECT to_regclass('public.' || $1)::text`, tbl).Scan(&regclass); err != nil {
			t.Fatalf("check table %s: %v", tbl, err)
		}
		if regclass != nil {
			t.Errorf("Work-mode table %q still exists after migration 00256", tbl)
		}
	}

	// Verify live chat_sessions preserved.
	var chatCount int
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM chat_sessions WHERE id = $1`, f.chat).Scan(&chatCount); err != nil || chatCount != 1 {
		t.Errorf("chat_sessions preserved = %d (err=%v), want 1", chatCount, err)
	}

	// Verify chat run preserved and ticket run removed.
	var chatRunCount, ticketRunCount int
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM runs WHERE id = $1`, chatRunID).Scan(&chatRunCount); err != nil || chatRunCount != 1 {
		t.Errorf("chat run preserved = %d (err=%v), want 1", chatRunCount, err)
	}
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM runs WHERE id = $1`, ticketRunID).Scan(&ticketRunCount); err != nil || ticketRunCount != 0 {
		t.Errorf("ticket run remaining = %d (err=%v), want 0", ticketRunCount, err)
	}

	// Verify workspace-level secret preserved and project-level secret removed.
	var secretCount int
	var secretID uuid.UUID
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM secrets WHERE workspace_id = $1`, f.ws).Scan(&secretCount); err != nil || secretCount != 1 {
		t.Errorf("secrets count = %d (err=%v), want 1", secretCount, err)
	}
	if err := f.pool.QueryRow(ctx, `SELECT id FROM secrets WHERE workspace_id = $1`, f.ws).Scan(&secretID); err != nil || secretID != wsSecretID {
		t.Errorf("preserved secret id = %s (err=%v), want %s", secretID, err, wsSecretID)
	}

	// Verify chat-level approval_request preserved and ticket-level approval removed.
	var approvalCount int
	var approvalID uuid.UUID
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM approval_requests WHERE workspace_id = $1`, f.ws).Scan(&approvalCount); err != nil || approvalCount != 1 {
		t.Errorf("approval_requests count = %d (err=%v), want 1", approvalCount, err)
	}
	if err := f.pool.QueryRow(ctx, `SELECT id FROM approval_requests WHERE workspace_id = $1`, f.ws).Scan(&approvalID); err != nil || approvalID != chatApprovalID {
		t.Errorf("preserved approval id = %s (err=%v), want %s", approvalID, err, chatApprovalID)
	}
}
