package agentapi

import (
	"context"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestRequireCustomAppWritePersonaChecksCanCode(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	d := Deps{Q: q}
	caller := agents.Caller{Agent: store.Agent{WorkspaceID: u.WorkspaceID}}

	// Nil persona fails closed.
	if err := requireCustomAppWritePersona(ctx, d, caller, &chatScope{UserID: u.ID}, "create custom apps"); err == nil || !strings.Contains(err.Error(), "coding enabled") {
		t.Fatalf("nil persona err = %v, want coding enabled error", err)
	}

	// Non-coding persona is rejected.
	nonCoder, err := q.CreatePersona(ctx, store.CreatePersonaParams{
		WorkspaceID: u.WorkspaceID,
		UserID:      u.ID,
		Name:        "Writer",
		Tone:        "neutral",
		Color:       "#22aa66",
		CanCode:     false,
		Repos:       []string{},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := requireCustomAppWritePersona(ctx, d, caller, &chatScope{UserID: u.ID, PersonaID: &nonCoder.ID}, "create custom apps"); err == nil || !strings.Contains(err.Error(), "coding isn't enabled") {
		t.Fatalf("non-coding persona err = %v, want coding disabled error", err)
	}

	// Coding persona is allowed.
	coder, err := q.CreatePersona(ctx, store.CreatePersonaParams{
		WorkspaceID: u.WorkspaceID,
		UserID:      u.ID,
		Name:        "Builder",
		Tone:        "neutral",
		Color:       "#9b8cff",
		CanCode:     true,
		Repos:       []string{},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := requireCustomAppWritePersona(ctx, d, caller, &chatScope{UserID: u.ID, PersonaID: &coder.ID}, "create custom apps"); err != nil {
		t.Fatalf("coding persona err = %v, want nil", err)
	}
}
