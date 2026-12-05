package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestMemoryInsightsSleepPassAndResolveHTTP(t *testing.T) {
	t.Parallel()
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
	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	handler := (&Server{
		AnonymousAPI: true,
		Pool:         pool,
		Q:            q,
		Tracker:      &tracker.Service{Pool: pool},
		Artifacts:    arts,
		Wiki:         &wiki.Service{Pool: pool, Artifacts: arts},
		Semantic:     sem,
	}).Handler()

	memSvc := memory.New(q)
	stale, err := memSvc.Save(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID}, memory.Input{
		Title:   "Old Q1 rollout note",
		Summary: "Old temporary sprint tasks.",
		Type:    "project",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE memories SET updated_at = now() - interval '95 days' WHERE id = $1`, stale.Memory.ID); err != nil {
		t.Fatal(err)
	}

	// 1. Trigger sleep pass via HTTP.
	runRec := httptest.NewRecorder()
	handler.ServeHTTP(runRec, httptest.NewRequest(http.MethodPost, "/api/v1/memories/insights/run", nil))
	if runRec.Code != http.StatusOK {
		t.Fatalf("POST insights/run status=%d body=%s", runRec.Code, runRec.Body.String())
	}
	var runResp struct {
		Stats    semantic.SleepPassStats      `json:"stats"`
		Insights []semantic.MemoryInsightView `json:"insights"`
		Counts   semantic.InsightCounts       `json:"counts"`
	}
	if err := json.Unmarshal(runRec.Body.Bytes(), &runResp); err != nil {
		t.Fatalf("decode runResp: %v", err)
	}
	if runResp.Counts.Stale < 1 || len(runResp.Insights) < 1 {
		t.Fatalf("expected stale insight from HTTP sleep pass, got %+v", runResp)
	}

	// 2. GET /api/v1/memories/insights returns open insights + freshness map.
	getRec := httptest.NewRecorder()
	handler.ServeHTTP(getRec, httptest.NewRequest(http.MethodGet, "/api/v1/memories/insights?status=open", nil))
	if getRec.Code != http.StatusOK {
		t.Fatalf("GET insights status=%d body=%s", getRec.Code, getRec.Body.String())
	}
	if !bytes.Contains(getRec.Body.Bytes(), []byte(stale.Memory.ID.String())) {
		t.Fatalf("expected stale memory id in GET insights response: %s", getRec.Body.String())
	}

	// 3. POST /api/v1/memories/insights/{id}/resolve with keep_fresh clears staleness.
	insightID := runResp.Insights[0].ID.String()
	resRec := httptest.NewRecorder()
	handler.ServeHTTP(resRec, httptest.NewRequest(http.MethodPost, "/api/v1/memories/insights/"+insightID+"/resolve", bytes.NewBufferString(`{"action":"keep_fresh"}`)))
	if resRec.Code != http.StatusOK {
		t.Fatalf("POST resolve status=%d body=%s", resRec.Code, resRec.Body.String())
	}
	var resolved semantic.MemoryInsightView
	if err := json.Unmarshal(resRec.Body.Bytes(), &resolved); err != nil {
		t.Fatalf("decode resolved: %v", err)
	}
	if resolved.Status != "accepted" {
		t.Fatalf("expected accepted status, got %+v", resolved)
	}
}
