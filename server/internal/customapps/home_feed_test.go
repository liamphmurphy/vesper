package customapps_test

import (
	"context"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestNormalizeHomeFeedSpecRejectsWritesAndInvalidFields(t *testing.T) {
	if _, err := customapps.NormalizeHomeFeedSpec(customapps.HomeFeedSpec{
		Enabled:  true,
		Category: "personal",
		Kind:     "metric",
		Query:    "DELETE FROM entries",
	}); err == nil {
		t.Fatal("expected write SQL in home_feed.query to be rejected")
	}

	if _, err := customapps.NormalizeHomeFeedSpec(customapps.HomeFeedSpec{
		Enabled:  true,
		Category: "unknown",
	}); err == nil {
		t.Fatal("expected invalid category to be rejected")
	}

	spec, err := customapps.NormalizeHomeFeedSpec(customapps.HomeFeedSpec{
		Enabled:  true,
		Category: "Personal",
		Kind:     "Metric",
		Accent:   "GREEN",
		Query:    "SELECT 'Rent due' AS title, '$2,000' AS metric_value, '[10, 12, 11]' AS sparkline_json",
	})
	if err != nil {
		t.Fatalf("NormalizeHomeFeedSpec: %v", err)
	}
	if spec.Category != "personal" || spec.Kind != "metric" || spec.Accent != "green" || spec.Priority != 50 {
		t.Fatalf("unexpected normalized spec: %+v", spec)
	}
}

func TestEvaluateHomeFeedRunsReadOnlySQLIntoNativeCards(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("local user: %v", err)
	}

	svc := &customapps.Service{Pool: pool}
	t.Cleanup(svc.Close)

	// 1. Metric app with SQLite aggregation + sparkline
	if _, err := svc.Create(ctx, u.WorkspaceID, u.ID, customapps.CreateInput{
		Slug:     "finance-home",
		Name:     "Finance",
		Template: "blank",
		Files: map[string]string{
			"app.tsx": "export default function App() { return null; }\n",
		},
		Manifest: &customapps.Manifest{
			Entry: "app.tsx",
			HomeFeed: &customapps.HomeFeedSpec{
				Enabled:  true,
				Category: "personal",
				Kind:     "metric",
				Accent:   "green",
				Priority: 80,
				Query:    "SELECT 'Monthly spend' AS title, printf('$%.0f', COALESCE(SUM(amount), 0)) AS metric_value, '44% savings' AS metric_delta, '[10, 14, 12, 18]' AS sparkline_json FROM ledger",
			},
		},
	}); err != nil {
		t.Fatalf("Create finance-home: %v", err)
	}
	if _, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, "finance-home", "CREATE TABLE ledger (id INTEGER PRIMARY KEY, amount REAL)", nil); err != nil {
		t.Fatalf("create table: %v", err)
	}
	if _, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, "finance-home", "INSERT INTO ledger (amount) VALUES (418)", nil); err != nil {
		t.Fatalf("insert ledger: %v", err)
	}

	// 2. List app with multi-row query
	if _, err := svc.Create(ctx, u.WorkspaceID, u.ID, customapps.CreateInput{
		Slug:     "watch-home",
		Name:     "Watch Feed",
		Template: "blank",
		Files: map[string]string{
			"app.tsx": "export default function App() { return null; }\n",
		},
		Manifest: &customapps.Manifest{
			Entry: "app.tsx",
			HomeFeed: &customapps.HomeFeedSpec{
				Enabled:  true,
				Category: "personal",
				Kind:     "list",
				Title:    "Unwatched queue",
				Accent:   "pink",
				Priority: 60,
				Query:    "SELECT title AS label, duration AS detail FROM videos ORDER BY id",
			},
		},
	}); err != nil {
		t.Fatalf("CreateApp watch-home: %v", err)
	}
	if _, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, "watch-home", "CREATE TABLE videos (id INTEGER PRIMARY KEY, title TEXT, duration TEXT)", nil); err != nil {
		t.Fatalf("create videos: %v", err)
	}
	if _, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, "watch-home", "INSERT INTO videos (title, duration) VALUES ('OG Crew — Truth or Drink', '42m'), ('Smosh Pit', '28m')", nil); err != nil {
		t.Fatalf("insert videos: %v", err)
	}

	cards, enabled, err := svc.EvaluateHomeFeed(ctx, u.WorkspaceID, u.ID)
	if err != nil {
		t.Fatalf("EvaluateHomeFeed: %v", err)
	}
	if len(enabled) != 2 || len(cards) != 2 {
		t.Fatalf("expected 2 home feed cards, got cards=%d enabled=%d", len(cards), len(enabled))
	}

	bySlug := map[string]customapps.HomeFeedCard{}
	for _, c := range cards {
		bySlug[c.Slug] = c
	}
	fin := bySlug["finance-home"]
	if fin.MetricValue != "$418" || fin.MetricDelta != "44% savings" || len(fin.Sparkline) != 4 || fin.Href != "/apps/finance-home" {
		t.Fatalf("unexpected finance card: %+v", fin)
	}
	watch := bySlug["watch-home"]
	if watch.Title != "Unwatched queue" || len(watch.Items) != 2 || watch.Items[0].Label != "OG Crew — Truth or Drink" || watch.Items[0].Detail != "42m" {
		t.Fatalf("unexpected watch card: %+v", watch)
	}
}
