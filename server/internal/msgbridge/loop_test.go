package msgbridge

import (
	"context"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestIMessageAdapterReceivePollsAndAdvancesRowID(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	var mu sync.Mutex
	var calls int
	adapter := &IMessageAdapter{
		PlatformOverride: "darwin",
		PollInterval:     10 * time.Millisecond,
		PollMessages: func(_ context.Context, sinceRowID int64) ([]PolledMessage, error) {
			mu.Lock()
			defer mu.Unlock()
			calls++
			if sinceRowID == 0 {
				return []PolledMessage{
					{RowID: 101, Sender: "+15551234567", Body: "pending", ReceivedAt: time.Now().UTC()},
				}, nil
			}
			return nil, nil
		},
	}

	ch, err := adapter.Receive(ctx)
	if err != nil {
		t.Fatalf("Receive: %v", err)
	}

	select {
	case msg := <-ch:
		if msg.Transport != "imessage" || msg.Sender != "+15551234567" || msg.Body != "pending" {
			t.Fatalf("unexpected inbound message: %+v", msg)
		}
		if msg.ExternalID != "imsg-row-101" {
			t.Fatalf("expected external_id imsg-row-101, got %q", msg.ExternalID)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("timed out waiting for polled iMessage")
	}

	cancel()
	// Channel must close cleanly after ctx cancellation.
	select {
	case _, ok := <-ch:
		if ok {
			t.Fatal("expected channel to close after cancel")
		}
	case <-time.After(time.Second):
		t.Fatal("channel did not close after cancel")
	}
}

func TestNotifyNeedsYouAssignsCodeWithoutPool(t *testing.T) {
	svc := NewService(nil)
	item, sent, err := svc.NotifyNeedsYou(context.Background(), uuid.New(), "approval", "req-1", "Push branch feat/demo", true)
	if item.Code == "" || len(item.Code) < 3 {
		t.Fatalf("expected Crockford triage code, got %q", item.Code)
	}
	if !item.HighRisk {
		t.Fatal("expected high_risk=true")
	}
	// Default config is disabled without pool, so SendNotification returns disabled error.
	if sent || err == nil {
		t.Fatalf("expected disabled bridge error without config, got sent=%v err=%v", sent, err)
	}
}

func TestSyncNeedsYouQueriesRealApprovalsAndSkillProposals(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	var wsID, userID, agentID, chatID, runID, approvalID, skillPropID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('mb-sync', 'MB Sync') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, email, name, initials, password_hash) VALUES ($1, 'mb@example.com', 'MB User', 'MU', 'hash') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatalf("insert user: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bridge Agent', 'bridge-agent') RETURNING id`, wsID).Scan(&agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
		VALUES ($1, 'Bridge Chat', $2, $3, 'codex', 'test') RETURNING id
	`, wsID, userID, agentID).Scan(&chatID); err != nil {
		t.Fatalf("insert chat_session: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
		VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id
	`, wsID, agentID).Scan(&runID); err != nil {
		t.Fatalf("insert run: %v", err)
	}

	if err := pool.QueryRow(ctx, `
		INSERT INTO approval_requests (workspace_id, run_id, chat_id, agent_id, scope, action_summary, state)
		VALUES ($1, $2, $3, $4, 'git:push', 'Push fix/sql-guardrails', 'pending') RETURNING id
	`, wsID, runID, chatID, agentID).Scan(&approvalID); err != nil {
		t.Fatalf("insert approval_requests: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO skill_proposals (workspace_id, scope, target_id, name, description, body, guard_status, status)
		VALUES ($1, 'global', 'default', 'pr-rigor', 'PR rigor', 'body', 'clean', 'pending') RETURNING id
	`, wsID).Scan(&skillPropID); err != nil {
		t.Fatalf("insert skill_proposals: %v", err)
	}

	tr := &fakeTransport{name: "imessage"}
	svc := NewService(pool, tr)
	svc.now = func() time.Time { return time.Date(2026, 12, 3, 14, 0, 0, 0, time.UTC) }

	if _, err := svc.UpdateConfig(ctx, Config{
		WorkspaceID:       wsID,
		Enabled:           true,
		Transport:         "imessage",
		AllowlistedSender: []string{"+15551234567"},
		QuietHoursEnabled: false,
		HighRiskConfirm:   true,
	}); err != nil {
		t.Fatalf("UpdateConfig: %v", err)
	}

	if err := svc.SyncNeedsYou(ctx); err != nil {
		t.Fatalf("SyncNeedsYou: %v", err)
	}

	items, err := svc.ListPendingTriage(ctx, wsID)
	if err != nil {
		t.Fatalf("ListPendingTriage: %v", err)
	}
	if len(items) != 2 {
		t.Fatalf("expected 2 triage items (approval + skill_proposal), got %d: %+v", len(items), items)
	}
	byKind := map[string]TriageItem{}
	for _, it := range items {
		byKind[it.ItemKind] = it
	}
	if ap, ok := byKind["approval"]; !ok || ap.ItemID != approvalID.String() || !ap.HighRisk {
		t.Fatalf("expected high-risk approval triage item %s, got %+v", approvalID, ap)
	}
	if sp, ok := byKind["skill_proposal"]; !ok || sp.ItemID != skillPropID.String() || sp.HighRisk {
		t.Fatalf("expected skill_proposal triage item %s, got %+v", skillPropID, sp)
	}
	if len(tr.sent) != 2 {
		t.Fatalf("expected 2 outbound bridge alerts, got %d", len(tr.sent))
	}
}
