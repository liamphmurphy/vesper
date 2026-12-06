package db_test

import (
	"testing"
	"time"

	"github.com/jackc/pgx/v5/stdlib"
	"github.com/pressly/goose/v3"
)

// Migration 00255 archives all leftover Work-mode main agents, revokes their
// tokens, and deletes legacy project overrides while leaving the built-in
// assistant agent and its tokens untouched.
func TestArchiveWorkAgentsMigration(t *testing.T) {
	f := newConstraintFixture(t)
	ctx := t.Context()
	sqlDB := stdlib.OpenDBFromPool(f.pool)
	defer sqlDB.Close()

	if err := goose.DownToContext(ctx, sqlDB, ".", 254); err != nil {
		t.Fatal(err)
	}

	var mainID, assistantID string
	if err := f.pool.QueryRow(ctx, `INSERT INTO agents(workspace_id,name,handle,kind) VALUES($1,'Tech Lead','tech-lead','main') RETURNING id`, f.ws).Scan(&mainID); err != nil {
		t.Fatal(err)
	}
	if err := f.pool.QueryRow(ctx, `INSERT INTO agents(workspace_id,name,handle,kind) VALUES($1,'Assistant','assistant','assistant') RETURNING id`, f.ws).Scan(&assistantID); err != nil {
		t.Fatal(err)
	}
	mustExec(t, f.pool, `INSERT INTO agent_tokens(agent_id,token_hash,prefix,kind,label) VALUES($1,'hash-main','vsp_m','unmanaged','old')`, mainID)
	mustExec(t, f.pool, `INSERT INTO agent_tokens(agent_id,token_hash,prefix,kind,label) VALUES($1,'hash-asst','vsp_a','run','live')`, assistantID)
	mustExec(t, f.pool, `INSERT INTO agent_project_overrides(agent_id,project_id,spec) VALUES($1,$2,'{}'::jsonb)`, mainID, f.project)

	if err := goose.UpContext(ctx, sqlDB, "."); err != nil {
		t.Fatal(err)
	}

	var mainArchived, assistantArchived *time.Time
	if err := f.pool.QueryRow(ctx, `SELECT archived_at FROM agents WHERE id=$1`, mainID).Scan(&mainArchived); err != nil {
		t.Fatal(err)
	}
	if mainArchived == nil {
		t.Fatalf("expected main agent %s to be archived", mainID)
	}
	if err := f.pool.QueryRow(ctx, `SELECT archived_at FROM agents WHERE id=$1`, assistantID).Scan(&assistantArchived); err != nil {
		t.Fatal(err)
	}
	if assistantArchived != nil {
		t.Fatalf("expected assistant agent %s to remain active, got archived_at=%v", assistantID, assistantArchived)
	}

	var mainRevoked, assistantRevoked *time.Time
	if err := f.pool.QueryRow(ctx, `SELECT revoked_at FROM agent_tokens WHERE token_hash='hash-main'`).Scan(&mainRevoked); err != nil {
		t.Fatal(err)
	}
	if mainRevoked == nil {
		t.Fatalf("expected main agent token to be revoked")
	}
	if err := f.pool.QueryRow(ctx, `SELECT revoked_at FROM agent_tokens WHERE token_hash='hash-asst'`).Scan(&assistantRevoked); err != nil {
		t.Fatal(err)
	}
	if assistantRevoked != nil {
		t.Fatalf("expected assistant token to remain active, got revoked_at=%v", assistantRevoked)
	}

	var overrideCount int
	if err := f.pool.QueryRow(ctx, `SELECT count(*) FROM agent_project_overrides`).Scan(&overrideCount); err != nil {
		t.Fatal(err)
	}
	if overrideCount != 0 {
		t.Fatalf("expected 0 agent_project_overrides after migration, got %d", overrideCount)
	}
}
