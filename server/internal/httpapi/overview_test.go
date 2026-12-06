package httpapi

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

func TestPhaseSevenOverviews(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	tr := &tracker.Service{Pool: pool}
	s := &Server{AnonymousAPI: true, Pool: pool, Q: q, Tracker: tr, Runs: &runs.Service{Pool: pool, Tracker: tr}}
	handler := s.Handler()
	get := func(path string, dst any, intended int) {
		t.Helper()
		r := httptest.NewRecorder()
		handler.ServeHTTP(r, httptest.NewRequest("GET", path, nil))
		if r.Code != intended {
			t.Fatalf("%s: %d %s", path, r.Code, r.Body.String())
		}
		if dst != nil {
			if err := json.Unmarshal(r.Body.Bytes(), dst); err != nil {
				t.Fatal(err)
			}
		}
	}
	var dashboard api.Dashboard
	get("/api/v1/dashboard?range=7d", &dashboard, 200)
	if dashboard.Counts.Total != 14 || len(dashboard.Projects) != 4 || dashboard.Runner.Online {
		t.Fatalf("dashboard data: %+v", dashboard)
	}
	if !dashboard.Stats.Performance.MedianCycleSeconds.IsNull() {
		t.Fatal("missing cycle data must stay null")
	}
	get("/api/v1/dashboard?range=invalid", nil, 422)
	var epics api.EpicOverviewList
	get("/api/v1/epics", &epics, 200)
	if len(epics.Epics) != 7 {
		t.Fatal("epics missing")
	}
	found := false
	for _, e := range epics.Epics {
		if e.Epic.Name != "Ledger v2" {
			continue
		}
		found = true
		if e.Counts.Total != 5 || e.Owner == nil || e.Source == nil || string(e.Source.Type) != "prd" || e.StartDate == nil || e.TargetDate == nil || len(e.Agents) != 3 {
			t.Fatalf("featured epic lost metadata: %+v", e)
		}
		var list api.TicketList
		get("/api/v1/tickets?view=all&epic="+e.Epic.Id.String(), &list, 200)
		if len(list.Tickets) != e.Counts.Total {
			t.Fatal("epic filter disagrees with aggregate")
		}
		for _, tkt := range list.Tickets {
			if tkt.Epic == nil || tkt.Epic.Id != e.Epic.Id {
				t.Fatal("epic filter leaked another epic")
			}
		}
	}
	if !found {
		t.Fatal("Ledger v2 missing")
	}
	var boot api.Bootstrap
	get("/api/v1/bootstrap", &boot, 200)
	if len(boot.Projects) != 4 {
		t.Fatalf("bootstrap projects: got %d, want 4", len(boot.Projects))
	}
}

func TestEmptyDashboard(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	s := &Server{AnonymousAPI: true, Pool: pool, Q: store.New(pool)}
	r := httptest.NewRecorder()
	s.Handler().ServeHTTP(r, httptest.NewRequest("GET", "/api/v1/dashboard", nil))
	if r.Code != 200 {
		t.Fatalf("empty dashboard: %d %s", r.Code, r.Body.String())
	}
	var d api.Dashboard
	if err := json.Unmarshal(r.Body.Bytes(), &d); err != nil {
		t.Fatal(err)
	}
	if d.Counts.Total != 0 || d.Stats.Performance.Completed != 0 || len(d.Projects) != 0 || d.Attention == nil || d.RecentArtifacts == nil {
		t.Fatalf("invalid empty dashboard: %+v", d)
	}
}
