package agents_test

import (
	"context"
	"errors"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestDefinitionsAndVersions(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	svc := &agents.Service{Pool: pool}
	atlas := workRecord(t, ctx, q, ws, me.ID, "atlas")

	spec, cur, err := agents.CurrentSpec(ctx, q, atlas)
	if err != nil || cur.Version != 1 || spec.Scopes["db:migrate"] != agentdef.RequiresApproval {
		t.Fatalf("current = v%d %v %v", cur.Version, spec.Scopes, err)
	}
	resolved, err := agents.Resolve(ctx, q, ws, atlas, "")
	if err != nil || resolved.Mode("db:migrate") != agentdef.RequiresApproval {
		t.Fatalf("resolved = %+v %v", resolved, err)
	}

	// Saving writes v2 and syncs the agent row.
	spec.Model = "opus-5.5-long"
	a, err := svc.SaveDefinition(ctx, ws, me.ID, "atlas", agents.Identity{Name: "Atlas", Role: "Backend", ColorIndex: 0}, spec, "Longer context")
	if err != nil {
		t.Fatal(err)
	}
	_, cur, _ = agents.CurrentSpec(ctx, q, a)
	if cur.Version != 2 || a.Model != "opus-5.5-long" || a.Role != "Backend" {
		t.Fatalf("after save: v%d model=%s role=%s", cur.Version, a.Model, a.Role)
	}

	// Validation surfaces as apperr for the API.
	bad := spec
	bad.Harness = "aider"
	_, err = svc.SaveDefinition(ctx, ws, me.ID, "atlas", agents.Identity{Name: "Atlas"}, bad, "")
	var ve *apperr.ValidationError
	if !errors.As(err, &ve) || ve.Field != "harness" {
		t.Fatalf("bad harness: %v", err)
	}
}

// workRecord makes a bare work record, as a persona's first work does.
func workRecord(t *testing.T, ctx context.Context, q *store.Queries, ws uuid.UUID, by uuid.UUID, handle string) store.Agent {
	t.Helper()
	a, err := q.CreateAgent(ctx, store.CreateAgentParams{WorkspaceID: ws, Name: "Temp", Handle: handle, Status: "idle", Model: agents.DefaultSpec().Model})
	if err != nil {
		t.Fatal(err)
	}
	if a, err = agents.WriteVersion(ctx, q, a, agents.Identity{Name: "Temp"}, agents.DefaultSpec(), "Created", &by, nil); err != nil {
		t.Fatal(err)
	}
	return a
}

func TestDeleteArchivesAgent(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	svc := &agents.Service{Pool: pool}
	workRecord(t, ctx, q, ws, me.ID, "temp")
	if err := svc.Delete(ctx, ws, "temp"); err != nil {
		t.Fatal(err)
	}
	if _, err := q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "temp"}); err == nil {
		t.Fatal("archived agent still resolvable by handle")
	}
	all, _ := q.ListAllAgents(ctx, ws)
	live, _ := q.ListAgents(ctx, ws)
	if len(all) != len(live)+1 {
		t.Fatalf("all=%d live=%d", len(all), len(live))
	}
	if err := svc.Delete(ctx, ws, "temp"); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("second delete = %v", err)
	}
	// The archived record's handle is free again.
	if taken, err := q.AgentHandleTaken(ctx, store.AgentHandleTakenParams{WorkspaceID: ws, Handle: "temp"}); err != nil || taken {
		t.Fatalf("handle reuse: taken=%v %v", taken, err)
	}
}
