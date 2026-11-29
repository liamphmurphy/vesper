package semantic_test

import (
	"context"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestComputeMemoryFreshnessDecayAndRecallBoost(t *testing.T) {
	now := time.Date(2026, 11, 29, 0, 0, 0, 0, time.UTC)

	// Moment never decays.
	moment := semantic.ComputeMemoryFreshness(memory.TypeMoment, now.Add(-400*24*time.Hour), nil, 0, now)
	if moment.Stale || moment.Score != 1.0 || moment.Label != "fresh" {
		t.Fatalf("moment should never decay: %+v", moment)
	}

	// Unrecalled 90-day-old project memory is stale.
	staleProj := semantic.ComputeMemoryFreshness("project", now.Add(-90*24*time.Hour), nil, 0, now)
	if !staleProj.Stale || staleProj.Label != "stale" || staleProj.DaysSinceActive < 89 {
		t.Fatalf("expected stale project memory: %+v", staleProj)
	}

	// Same old project memory recalled 2 days ago stays fresh!
	recentRecall := now.Add(-48 * time.Hour)
	recalledProj := semantic.ComputeMemoryFreshness("project", now.Add(-90*24*time.Hour), &recentRecall, 4, now)
	if recalledProj.Stale || recalledProj.Label != "fresh" || recalledProj.RecallCount != 4 {
		t.Fatalf("expected recently recalled memory to stay fresh: %+v", recalledProj)
	}
}

func TestLivingMemorySleepPassContradictionsStaleSynthesisAndResolution(t *testing.T) {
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
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	memSvc := memory.New(q)
	owner := memory.Owner{WorkspaceID: ws, UserID: me.ID}

	// 1. Contradicting memory pair (older affirmative vs newer cessation).
	older, err := memSvc.Save(ctx, owner, memory.Input{
		Title:   "Evening drinks habit",
		Summary: "Enjoys craft beer and drinking alcohol on weekends with friends.",
		Type:    "life",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}
	// Backdate older memory slightly so newer is strictly more recent.
	if _, err := pool.Exec(ctx, `UPDATE memories SET updated_at = now() - interval '30 days' WHERE id = $1`, older.Memory.ID); err != nil {
		t.Fatal(err)
	}
	newer, err := memSvc.Save(ctx, owner, memory.Input{
		Title:   "Alcohol lifestyle change",
		Summary: "Stopped drinking alcohol completely for health reasons.",
		Type:    "life",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}

	// 2. Stale project memory (untouched for 100 days, 0 recalls).
	staleMem, err := memSvc.Save(ctx, owner, memory.Input{
		Title:   "Legacy Q1 migration checklist",
		Summary: "Tracking temporary database migration tasks for Q1 launch.",
		Type:    "project",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE memories SET updated_at = now() - interval '100 days' WHERE id = $1`, staleMem.Memory.ID); err != nil {
		t.Fatal(err)
	}

	// 3. Two unlinked semantically close Knowledge pages.
	titleA := "PostgreSQL Failover Guide"
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &titleA,
		Path:     "Ops/PG Failover",
		Body:     "Postgres replication lag checks, WAL archiving, and replica promotion runbook.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	}); err != nil {
		t.Fatal(err)
	}
	titleB := "Database Replica Promotion Steps"
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &titleB,
		Path:     "Ops/Replica Promotion",
		Body:     "Verify Postgres WAL archiving and check replication lag before promoting standby replica.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	}); err != nil {
		t.Fatal(err)
	}

	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	stats, err := sem.RunSleepPass(ctx, ws, time.Now())
	if err != nil {
		t.Fatal(err)
	}
	if stats.Contradictions < 1 || stats.Stale < 1 || stats.Synthesis < 1 {
		t.Fatalf("expected contradiction, stale, and synthesis insights; got %+v", stats)
	}

	insights, counts, freshness, err := sem.ListInsights(ctx, ws, me.ID, "open", "", 50)
	if err != nil {
		t.Fatal(err)
	}
	if counts.Contradiction < 1 || counts.Stale < 1 || counts.Synthesis < 1 {
		t.Fatalf("unexpected open insight counts: %+v", counts)
	}
	if !freshness[staleMem.Memory.ID.String()].Stale {
		t.Fatalf("expected staleMem flagged stale in freshness map: %+v", freshness[staleMem.Memory.ID.String()])
	}

	// Resolve contradiction with retire_older -> older memory becomes superseded by newer!
	var conflictID, staleID, synthID string
	for _, in := range insights {
		switch in.Kind {
		case semantic.InsightContradiction:
			if conflictID == "" {
				conflictID = in.ID.String()
			}
		case semantic.InsightStale:
			if staleID == "" {
				staleID = in.ID.String()
			}
		case semantic.InsightSynthesis:
			if synthID == "" {
				synthID = in.ID.String()
			}
		}
	}

	for _, ins := range insights {
		if ins.ID.String() == conflictID {
			resolved, err := sem.ResolveInsight(ctx, ws, me.ID, ins.ID, "retire_older")
			if err != nil || resolved.Status != "accepted" {
				t.Fatalf("retire_older failed: resolved=%+v err=%v", resolved, err)
			}
			// Verify older memory is now superseded by newer.
			mOld, err := memSvc.Get(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID, Scope: memory.ScopeAll}, older.Memory.ID)
			if err != nil || mOld.SupersededBy == nil || *mOld.SupersededBy != newer.Memory.ID {
				t.Fatalf("expected older memory superseded by newer %s, got %+v err=%v", newer.Memory.ID, mOld.SupersededBy, err)
			}
		}
		if ins.ID.String() == staleID {
			resolved, err := sem.ResolveInsight(ctx, ws, me.ID, ins.ID, "keep_fresh")
			if err != nil || resolved.Status != "accepted" {
				t.Fatalf("keep_fresh failed: resolved=%+v err=%v", resolved, err)
			}
		}
		if ins.ID.String() == synthID {
			resolved, err := sem.ResolveInsight(ctx, ws, me.ID, ins.ID, "dismiss")
			if err != nil || resolved.Status != "dismissed" {
				t.Fatalf("dismiss failed: resolved=%+v err=%v", resolved, err)
			}
		}
	}

	// Running the sleep pass again must NEVER resurrect the dismissed synthesis insight!
	if _, err := sem.RunSleepPass(ctx, ws, time.Now()); err != nil {
		t.Fatal(err)
	}
	openAfter, _, _, err := sem.ListInsights(ctx, ws, me.ID, "open", "", 50)
	if err != nil {
		t.Fatal(err)
	}
	for _, ins := range openAfter {
		if ins.ID.String() == synthID {
			t.Fatalf("dismissed insight %s was resurrected by subsequent sleep pass", synthID)
		}
	}
}
