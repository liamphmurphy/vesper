package heartbeat

import (
	"context"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestScoreAndThresholdInterruption(t *testing.T) {
	cfg := DefaultConfig(uuid.New())
	cfg.UrgencyThreshold = 60
	cfg.QuietHoursEnabled = true
	cfg.QuietHoursStart = "22:00"
	cfg.QuietHoursEnd = "07:00"

	daytime := time.Date(2026, 12, 3, 14, 0, 0, 0, time.UTC)
	nighttime := time.Date(2026, 12, 3, 23, 30, 0, 0, time.UTC)

	lowScore, _ := ScoreSignals([]Signal{{Source: "fsrs", Title: "3 due FSRS cards", Urgency: 15}})
	if ShouldInterrupt(lowScore, cfg, daytime) {
		t.Fatalf("expected low score %d not to interrupt at threshold %d", lowScore, cfg.UrgencyThreshold)
	}

	highScore, summary := ScoreSignals([]Signal{
		{Source: "needs_you", Title: "2 Needs You items", Urgency: 50},
		{Source: "calendar", Title: "1 meeting in 30m", Urgency: 40},
	})
	if highScore != 90 {
		t.Fatalf("expected score 90, got %d", highScore)
	}
	if summary == "" {
		t.Fatal("expected non-empty summary")
	}
	if !ShouldInterrupt(highScore, cfg, daytime) {
		t.Fatal("expected high score to interrupt during daytime")
	}
	if ShouldInterrupt(highScore, cfg, nighttime) {
		t.Fatal("expected quiet hours to suppress interruption at night")
	}
}

func TestHeartbeatConfigAndDigestPersistence(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	var wsID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('hb-test', 'HB Test') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}

	svc := NewService(pool, nil)
	cfg, err := svc.GetConfig(ctx, wsID)
	if err != nil {
		t.Fatalf("get default config: %v", err)
	}
	if cfg.UrgencyThreshold != 60 {
		t.Fatalf("expected default threshold 60, got %d", cfg.UrgencyThreshold)
	}

	cfg.UrgencyThreshold = 75
	cfg.IntervalMinutes = 30
	updated, err := svc.UpdateConfig(ctx, cfg)
	if err != nil {
		t.Fatalf("update config: %v", err)
	}
	if updated.UrgencyThreshold != 75 || updated.IntervalMinutes != 30 {
		t.Fatalf("unexpected updated config: %+v", updated)
	}

	digest, err := svc.RunCheck(ctx, wsID)
	if err != nil {
		t.Fatalf("run check: %v", err)
	}
	if digest.Interrupted {
		t.Fatalf("expected empty workspace not to interrupt, got %+v", digest)
	}

	history, err := svc.ListDigests(ctx, wsID, 10)
	if err != nil {
		t.Fatalf("list digests: %v", err)
	}
	if len(history) != 1 || history[0].ID != digest.ID {
		t.Fatalf("expected 1 persisted digest, got %+v", history)
	}
}

func TestHeartbeatRunCheckCollectsSeededSignals(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	now := time.Date(2026, 12, 3, 14, 0, 0, 0, time.UTC)

	var wsID, userID, agentID, projID, ticketID, runID, mailAcctID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('hb-seeded', 'HB Seeded') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, email, name, initials, password_hash) VALUES ($1, 'hb@example.com', 'HB User', 'HU', 'hash') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatalf("insert user: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'HB Agent', 'hb-agent') RETURNING id`, wsID).Scan(&agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO projects (workspace_id, key, name, color) VALUES ($1, 'HB', 'HB Project', '#60A5FA') RETURNING id`, wsID).Scan(&projID); err != nil {
		t.Fatalf("insert project: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO tickets (workspace_id, project_id, number, key, title) VALUES ($1, $2, 1, 'HB-1', 'Seed ticket') RETURNING id`, wsID, projID).Scan(&ticketID); err != nil {
		t.Fatalf("insert ticket: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO runs (workspace_id, ticket_id, agent_id, mode, state, resolved_spec, harness, model, purpose)
		VALUES ($1, $2, $3, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'ticket') RETURNING id
	`, wsID, ticketID, agentID).Scan(&runID); err != nil {
		t.Fatalf("insert run: %v", err)
	}

	// 1. Needs You: 1 pending approval_requests + 1 pending skill_proposals (plus 1 approved ignored).
	if _, err := pool.Exec(ctx, `
		INSERT INTO approval_requests (workspace_id, run_id, ticket_id, agent_id, scope, action_summary, state)
		VALUES ($1, $2, $3, $4, 'git:push', 'Push branch', 'pending'),
		       ($1, $2, $3, $4, 'git:push', 'Already approved', 'approved')
	`, wsID, runID, ticketID, agentID); err != nil {
		t.Fatalf("insert approval_requests: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO skill_proposals (workspace_id, scope, target_id, name, description, body, status)
		VALUES ($1, 'global', 'default', 'sql-checks', 'SQL checks', 'body', 'pending')
	`, wsID); err != nil {
		t.Fatalf("insert skill_proposals: %v", err)
	}

	// 2. Calendar: 1 confirmed within 90m, 1 cancelled within 90m (ignored).
	if _, err := pool.Exec(ctx, `
		INSERT INTO calendar_events (workspace_id, user_id, title, start_at, end_at, status)
		VALUES ($1, $2, 'Design review', $3, $4, 'confirmed'),
		       ($1, $2, 'Cancelled sync', $3, $4, 'cancelled')
	`, wsID, userID, now.Add(30*time.Minute), now.Add(60*time.Minute)); err != nil {
		t.Fatalf("insert calendar_events: %v", err)
	}

	// 3. PR Reviews: 1 pending_approval + 1 draft (both open), 1 submitted (ignored).
	if _, err := pool.Exec(ctx, `
		INSERT INTO pr_reviews (workspace_id, user_id, repo_owner, repo_name, pr_number, status)
		VALUES ($1, $2, 'acme', 'vesper', 101, 'pending_approval'),
		       ($1, $2, 'acme', 'vesper', 102, 'draft'),
		       ($1, $2, 'acme', 'vesper', 103, 'submitted')
	`, wsID, userID); err != nil {
		t.Fatalf("insert pr_reviews: %v", err)
	}

	// 4. Mail: 1 unseen & unarchived (counted), 1 seen (ignored), 1 archived (ignored).
	if err := pool.QueryRow(ctx, `
		INSERT INTO mail_accounts (workspace_id, user_id, email, password_nonce, password_ciphertext)
		VALUES ($1, $2, 'hb@example.com', '\x01', '\x02') RETURNING id
	`, wsID, userID).Scan(&mailAcctID); err != nil {
		t.Fatalf("insert mail_accounts: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO mail_messages (workspace_id, user_id, account_id, imap_uid, subject, seen, archived)
		VALUES ($1, $2, $3, 1, 'Unread msg', FALSE, FALSE),
		       ($1, $2, $3, 2, 'Read msg', TRUE, FALSE),
		       ($1, $2, $3, 3, 'Archived msg', FALSE, TRUE)
	`, wsID, userID, mailAcctID); err != nil {
		t.Fatalf("insert mail_messages: %v", err)
	}

	// 5. FSRS: 1 due & active (counted), 1 suspended (ignored).
	if _, err := pool.Exec(ctx, `
		INSERT INTO retention_cards (workspace_id, user_id, front, back, due_at, suspended)
		VALUES ($1, $2, 'Q1', 'A1', $3, FALSE),
		       ($1, $2, 'Q2', 'A2', $3, TRUE)
	`, wsID, userID, now.Add(-10*time.Minute)); err != nil {
		t.Fatalf("insert retention_cards: %v", err)
	}

	svc := NewService(pool, nil)
	svc.nowFn = func() time.Time { return now }

	digest, err := svc.RunCheck(ctx, wsID)
	if err != nil {
		t.Fatalf("RunCheck failed on seeded DB: %v", err)
	}

	counts := map[string]int{}
	for _, sig := range digest.Signals {
		counts[sig.Source] = sig.Count
	}
	want := map[string]int{
		"needs_you": 2,
		"calendar":  1,
		"pr_checks": 2,
		"mail":      1,
		"fsrs":      1,
	}
	for src, wantCount := range want {
		if counts[src] != wantCount {
			t.Errorf("signal %q count = %d, want %d (all signals: %+v)", src, counts[src], wantCount, digest.Signals)
		}
	}
	if !digest.Interrupted {
		t.Fatalf("expected seeded signals (score=%d) to interrupt at default threshold %d", digest.UrgencyScore, digest.Threshold)
	}
}
