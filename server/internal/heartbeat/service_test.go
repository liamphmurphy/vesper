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
