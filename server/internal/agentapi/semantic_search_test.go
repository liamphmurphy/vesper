package agentapi

import (
	"context"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestSemanticMCPToolsFuseHybridRRF(t *testing.T) {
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
	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)

	title := "OAuth Passkeys Guide"
	if _, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &title,
		Path:     "Security/OAuth Passkeys Guide",
		Body:     "Passkey attestation, cookies, and SSO refresh tokens.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	}); err != nil {
		t.Fatal(err)
	}
	memOwner := memory.Owner{WorkspaceID: ws, UserID: me.ID}
	savedMem, err := memory.New(q).Save(ctx, memOwner, memory.Input{
		Title:   "Deployment pipeline preference",
		Summary: "Always verify staging rollout and rollback before shipping to production.",
		Type:    "work",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}

	if _, err := sem.IndexWorkspace(ctx, ws, 0); err != nil {
		t.Fatal(err)
	}

	deps := Deps{Q: q, Wiki: wk, Semantic: sem}
	caller := agents.Caller{Agent: store.Agent{WorkspaceID: ws}}

	// search_knowledge with zero lexical overlap ("login credentials") must surface the OAuth Passkeys page.
	kRes, err := searchKnowledge(pageview.Person(ctx, me.ID), deps, caller, SearchIn{Q: "login credentials", Limit: 5})
	if err != nil {
		t.Fatalf("searchKnowledge: %v", err)
	}
	kMap := kRes.(map[string]any)
	results := kMap["results"].([]map[string]any)
	foundPage := false
	for _, r := range results {
		if r["ref"] == "Security/OAuth Passkeys Guide" {
			foundPage = true
		}
	}
	if !foundPage {
		t.Fatalf("expected hybrid search_knowledge to return OAuth Passkeys Guide, got %+v", results)
	}

	// search_memory with zero lexical overlap ("release cutover") must surface the Deployment pipeline memory.
	mRes, err := findMemory(ctx, deps, memOwner, SearchMemoryIn{Query: "release cutover", Limit: 5})
	if err != nil {
		t.Fatalf("findMemory: %v", err)
	}
	mMap := mRes.(map[string]any)
	mems := mMap["memories"].([]memoryEntry)
	if len(mems) == 0 || mems[0].ID != savedMem.Memory.ID {
		t.Fatalf("expected hybrid search_memory to return deployment memory %s, got %+v", savedMem.Memory.ID, mems)
	}
}
