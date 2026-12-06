package db_test

import (
	"context"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/db"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

// Pages saved before Summary skipped rules and frontmatter kept "---" as
// their stored preview until someone edited them again.
func TestMigrateRecomputesRuleSummariesWithoutReorderingPages(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	var stale, healthy, version uuid.UUID
	if err := pool.QueryRow(ctx, `SELECT id, current_version_id FROM artifacts WHERE type = 'note' AND current_version_id IS NOT NULL ORDER BY id LIMIT 1`).Scan(&stale, &version); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `SELECT id FROM artifacts WHERE type = 'note' AND current_version_id IS NOT NULL AND id <> $1 ORDER BY id LIMIT 1`, stale).Scan(&healthy); err != nil {
		t.Fatal(err)
	}
	edited := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	if _, err := pool.Exec(ctx, `UPDATE artifact_versions SET body_md = E'---\ntitle: x\n---\n\nReal first line.' WHERE id = $1`, version); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE artifacts SET summary = '--- title: x ---', updated_at = $2 WHERE id = $1`, stale, edited); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE artifacts SET summary = 'Left alone.', updated_at = $2 WHERE id = $1`, healthy, edited); err != nil {
		t.Fatal(err)
	}

	if err := db.Migrate(ctx, pool); err != nil {
		t.Fatal(err)
	}

	var summary string
	var updated time.Time
	if err := pool.QueryRow(ctx, `SELECT summary, updated_at FROM artifacts WHERE id = $1`, stale).Scan(&summary, &updated); err != nil {
		t.Fatal(err)
	}
	if summary != "Real first line." {
		t.Errorf("summary = %q, want %q", summary, "Real first line.")
	}
	if d := updated.Sub(edited); d < 0 || d > time.Millisecond {
		t.Errorf("updated_at moved by %v; the backfill must not reorder Recent", d)
	}
	if err := pool.QueryRow(ctx, `SELECT summary, updated_at FROM artifacts WHERE id = $1`, healthy).Scan(&summary, &updated); err != nil {
		t.Fatal(err)
	}
	if summary != "Left alone." || !updated.Equal(edited) {
		t.Errorf("healthy page touched: summary %q, updated_at %v", summary, updated)
	}
}
