package wiki_test

import (
	"bytes"
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type env struct {
	ctx   context.Context
	q     *store.Queries
	ws    uuid.UUID
	me    store.User
	svc   *wiki.Service
	atlas store.Agent
	echo  store.Agent
	adr   store.Artifact
}

func setup(t *testing.T) env {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	n := int32(12)
	adr, err := q.GetADRByNumber(ctx, store.GetADRByNumberParams{WorkspaceID: ws, Number: &n, Viewer: pageview.From(ctx).UserID})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `INSERT INTO agents(workspace_id, name, handle) VALUES($1, 'Atlas', 'atlas'), ($1, 'Echo', 'echo') ON CONFLICT DO NOTHING`, ws); err != nil {
		t.Fatal(err)
	}
	atlas, err := q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "atlas"})
	if err != nil {
		t.Fatal(err)
	}
	echo, err := q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "echo"})
	if err != nil {
		t.Fatal(err)
	}
	return env{ctx, q, ws, me, &wiki.Service{Pool: pool, Artifacts: arts}, atlas, echo, adr}
}

func invalid(err error) bool {
	var v *apperr.ValidationError
	return errors.As(err, &v)
}

func (e env) save(t *testing.T, path, body string) wiki.Result {
	t.Helper()
	r, err := e.svc.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{Path: path, Body: body, Audience: "shared"})
	if err != nil {
		t.Fatalf("save %s: %v", path, err)
	}
	return r
}

func (e env) linksFrom(t *testing.T, id uuid.UUID) []store.KnowledgeLink {
	t.Helper()
	ls, err := e.q.LinksFromSource(e.ctx, store.LinksFromSourceParams{SourceKind: "artifact", SourceID: id})
	if err != nil {
		t.Fatal(err)
	}
	return ls
}

func TestLinksGhostsAndRename(t *testing.T) {
	e := setup(t)
	r := e.save(t, "Ops/Rollback plan",
		"# Rollback runbook\n\nFollow [[ADR-012#Decision]], ask [[@atlas]], and see [[Partition gotchas]].\n")
	if !r.Created || r.State != artifacts.Published || r.Note.Title != "Rollback plan" {
		t.Fatalf("result %+v", r)
	}
	kinds := []string{}
	for _, l := range e.linksFrom(t, r.Note.ID) {
		kinds = append(kinds, l.TargetKind)
	}
	if strings.Join(kinds, ",") != "section,agent,unresolved" {
		t.Fatalf("kinds %v", kinds)
	}

	// The ghost resolves when the page is created.
	g := e.save(t, "Payments/Partition gotchas", "Triggers block ALTER on ledger_entries.")
	ls := e.linksFrom(t, r.Note.ID)
	if ls[2].TargetKind != "artifact" || *ls[2].TargetID != g.Note.ID {
		t.Fatalf("ghost not resolved: %+v", ls[2])
	}

	// Backlinks on ADR-012 count the runbook (as a section citation).
	bl, err := wiki.Backlinks(e.ctx, e.q, e.ws, wiki.Ref{Kind: "artifact", ID: e.adr.ID})
	if err != nil || len(bl) == 0 || bl[0].SourceID != r.Note.ID || len(bl[0].Anchors) != 1 || bl[0].Anchors[0] != "decision" {
		t.Fatalf("backlinks %+v %v", bl, err) // newest first
	}

	// Rename keeps links (by id) and the old path keeps resolving.
	if _, err := e.svc.Rename(e.ctx, e.ws, g.Note.ID, "Payments/Ledger/Partition gotchas"); err != nil {
		t.Fatal(err)
	}
	if ls := e.linksFrom(t, r.Note.ID); *ls[2].TargetID != g.Note.ID {
		t.Fatal("rename broke the link")
	}
	tg, err := links.Resolve(e.ctx, e.q, e.ws, "Payments/Partition gotchas", "")
	if err != nil || tg.Kind != "artifact" || *tg.ID != g.Note.ID || tg.Path != "Payments/Ledger/Partition gotchas" {
		t.Fatalf("alias: %+v %v", tg, err)
	}
	// Writing to the old name writes to the moved page.
	if w := e.save(t, "Payments/Partition gotchas", "Updated."); w.Note.ID != g.Note.ID || w.Created {
		t.Fatalf("old-path write: %+v", w)
	}
	// A new page can take the old path back.
	if n, err := e.svc.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{Path: "Payments/Partition gotchas", Body: "A new page", Mode: wiki.ModeCreate, Audience: "shared"}); err != nil || !n.Created {
		t.Fatal("old path not reusable")
	}

	// Conflicting edit from a stale editor.
	stale := uuid.New()
	if _, err := e.svc.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{Path: "Ops/Rollback plan", Body: "x", BaseID: &stale}); !errors.As(err, new(*apperr.ConflictError)) {
		t.Fatalf("stale save: %v", err)
	}
	// Bad paths.
	for _, p := range []string{"", "a/[[b]]", "x#y", "../up"} {
		if _, err := e.svc.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{Path: p, Body: "x"}); !invalid(err) {
			t.Errorf("path %q: %v", p, err)
		}
	}
}

func TestUnlinkedMentions(t *testing.T) {
	e := setup(t)
	p := e.save(t, "Glossary", "We partition per ADR-012. Code: `ADR-012`. Linked: [[ADR-012]].")
	other := e.save(t, "Notes/Ledger", "Plain mention of ADR-012 here, and ADR-0123 isn't one.")
	linked, _ := wiki.Backlinks(e.ctx, e.q, e.ws, wiki.Ref{Kind: "artifact", ID: e.adr.ID})
	un, err := wiki.UnlinkedMentions(e.ctx, e.q, e.ws, wiki.Ref{Kind: "artifact", ID: e.adr.ID}, linked)
	if err != nil {
		t.Fatal(err)
	}
	found := map[uuid.UUID]bool{}
	for _, m := range un {
		found[m.SourceID] = true
	}
	if found[p.Note.ID] || !found[other.Note.ID] {
		t.Fatalf("unlinked: %+v", un)
	}
	// "Link it" rewrites the first plain mention.
	if err := e.svc.LinkMention(e.ctx, e.ws, e.me.ID, wiki.Ref{Kind: "artifact", ID: e.adr.ID}, "artifact", other.Note.ID); err != nil {
		t.Fatal(err)
	}
	a, _ := e.q.GetArtifact(e.ctx, store.GetArtifactParams{ID: other.Note.ID, WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID})
	v, _ := e.q.GetArtifactVersion(e.ctx, store.GetArtifactVersionParams{ID: *a.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID})
	if *v.BodyMd != "Plain mention of [[ADR-012]] here, and ADR-0123 isn't one." {
		t.Fatalf("rewritten: %q", *v.BodyMd)
	}
	if err := e.svc.LinkMention(e.ctx, e.ws, e.me.ID, wiki.Ref{Kind: "artifact", ID: e.adr.ID}, "artifact", other.Note.ID); !invalid(err) {
		t.Fatalf("second link-it: %v", err)
	}
}

func TestAgentPermissionsAndSuggestions(t *testing.T) {
	e := setup(t)
	if wiki.Decide("atlas", "agents/atlas/x", agentdef.Denied, true) != wiki.Direct ||
		wiki.Decide("atlas", "Agents/Echo/x", agentdef.Allowed, true) != wiki.Refuse ||
		wiki.Decide("atlas", "Payments/x", "", false) != wiki.Suggest ||
		wiki.Decide("atlas", "Payments/x", agentdef.Allowed, true) != wiki.Direct ||
		wiki.Decide("atlas", "Payments/x", agentdef.Denied, true) != wiki.Refuse {
		t.Fatal("Decide")
	}

	// Own memory: published directly, and listed on the Memory index.
	none := map[string]agentdef.Mode{}
	r, err := e.svc.AgentWrite(e.ctx, e.atlas, none, wiki.Save{Path: "agents/atlas/Partition rollback gotchas", Body: "Keep the legacy index 72h. See [[ADR-012]], [[PAY-214]]."})
	if err != nil || r.State != artifacts.Published {
		t.Fatalf("memory write: %+v %v", r, err)
	}
	idx, err := e.q.GetNoteByPath(e.ctx, store.GetNoteByPathParams{WorkspaceID: e.ws, Path: "agents/atlas/Memory", Viewer: pageview.From(e.ctx).UserID})
	if err != nil {
		t.Fatal("no memory index")
	}
	if ls := e.linksFrom(t, idx.ID); len(ls) != 1 || *ls[0].TargetID != r.Note.ID {
		t.Fatalf("index links %+v", ls)
	}
	// Writing again doesn't list it twice.
	if _, err := e.svc.AgentWrite(e.ctx, e.atlas, none, wiki.Save{Path: "agents/atlas/Partition rollback gotchas", Body: "More.", Mode: wiki.ModeAppend}); err != nil {
		t.Fatal(err)
	}
	if ls := e.linksFrom(t, idx.ID); len(ls) != 1 {
		t.Fatalf("index listed twice: %d", len(ls))
	}
	// Another agent's namespace: refused.
	if _, err := e.svc.AgentWrite(e.ctx, e.echo, none, wiki.Save{Path: "agents/atlas/Sneaky", Body: "x"}); !invalid(err) {
		t.Fatalf("cross-namespace: %v", err)
	}
	// Denied: refused.
	if _, err := e.svc.AgentWrite(e.ctx, e.echo, map[string]agentdef.Mode{"wiki:write": agentdef.Denied}, wiki.Save{Path: "Shared", Body: "x"}); !invalid(err) {
		t.Fatalf("denied: %v", err)
	}

	// Shared page, wiki:write unset → suggestion; the page isn't visible yet.
	s1, err := e.svc.AgentWrite(e.ctx, e.echo, none, wiki.Save{Path: "Payments/Conventions", Body: "Use [[ADR-012]]."})
	if err != nil || s1.State != artifacts.Suggested || s1.Note.CurrentVersionID != nil {
		t.Fatalf("suggest new: %+v %v", s1, err)
	}
	if tg, _ := links.Resolve(e.ctx, e.q, e.ws, "Payments/Conventions", ""); tg.Kind != "unresolved" {
		t.Fatalf("suggested page resolves before acceptance: %+v", tg)
	}
	// Rejecting the only suggestion removes the page.
	if _, err := e.svc.DecideSuggestion(e.ctx, e.ws, e.me.ID, s1.Version.ID, false); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.GetNoteByPath(e.ctx, store.GetNoteByPathParams{WorkspaceID: e.ws, Path: "Payments/Conventions", Viewer: pageview.From(e.ctx).UserID}); err == nil {
		t.Fatal("rejected new page still exists")
	}

	before, _ := e.q.CountSuggestions(e.ctx, store.CountSuggestionsParams{WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID}) // the demo seeds one from Sentry
	// Existing page: suggestion, then accept → published as v2, links indexed.
	base := e.save(t, "Payments/Conventions", "Original.")
	s2, err := e.svc.AgentWrite(e.ctx, e.echo, none, wiki.Save{Path: "Payments/Conventions", Body: "See [[ADR-012]].", Mode: wiki.ModeAppend})
	if err != nil || s2.State != artifacts.Suggested {
		t.Fatalf("suggest edit: %+v %v", s2, err)
	}
	if n, _ := e.q.CountSuggestions(e.ctx, store.CountSuggestionsParams{WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID}); n != before+1 {
		t.Fatalf("pending = %d, want %d", n, before+1)
	}
	if len(e.linksFrom(t, base.Note.ID)) != 0 {
		t.Fatal("suggestion indexed before acceptance")
	}
	a, err := e.svc.DecideSuggestion(e.ctx, e.ws, e.me.ID, s2.Version.ID, true)
	if err != nil {
		t.Fatal(err)
	}
	v, _ := e.q.GetArtifactVersion(e.ctx, store.GetArtifactVersionParams{ID: *a.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID})
	if v.Label != "v2" || *v.BodyMd != "Original.\n\nSee [[ADR-012]]." || len(e.linksFrom(t, a.ID)) != 1 {
		t.Fatalf("accepted: %s %q", v.Label, deref(v.BodyMd))
	}
	if _, err := e.svc.DecideSuggestion(e.ctx, e.ws, e.me.ID, s2.Version.ID, true); !errors.As(err, new(*apperr.ConflictError)) {
		t.Fatalf("decide twice: %v", err)
	}
	// Allowed: direct.
	d, err := e.svc.AgentWrite(e.ctx, e.echo, map[string]agentdef.Mode{"wiki:write": agentdef.Allowed}, wiki.Save{Path: "Payments/Conventions", Body: "Direct."})
	if err != nil || d.State != artifacts.Published {
		t.Fatalf("allowed: %+v %v", d, err)
	}
}

func deref(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

func TestGraphSearchVault(t *testing.T) {
	e := setup(t)
	a := e.save(t, "Hub", "[[ADR-012]] [[Spoke]]")
	e.save(t, "Spoke", "Back to [[Hub]].")
	nodes, edges, err := wiki.LocalGraph(e.ctx, e.q, e.ws, wiki.Ref{Kind: "artifact", ID: a.Note.ID}, 1)
	if err != nil {
		t.Fatal(err)
	}
	if len(nodes) != 3 || len(edges) != 3 {
		t.Fatalf("graph: %d nodes, %d edges", len(nodes), len(edges))
	}
	hits, err := wiki.Search(e.ctx, e.q, e.ws, "partitioning", nil, nil, 10)
	if err != nil || len(hits) == 0 {
		t.Fatalf("search: %v %v", hits, err)
	}
	if ac, err := wiki.Autocomplete(e.ctx, e.q, e.ws, "ADR-01"); err != nil || len(ac) == 0 || ac[0].DisplayID != "ADR-012" {
		t.Fatalf("autocomplete: %+v %v", ac, err)
	}

	notes, _ := e.q.ListNotes(e.ctx, store.ListNotesParams{WorkspaceID: e.ws, Viewer: pageview.From(e.ctx).UserID, IncludeAgent: pageview.From(e.ctx).IncludeAgent})
	var buf bytes.Buffer
	if err := wiki.Export(e.ctx, e.q, e.ws, &buf); err != nil {
		t.Fatal(err)
	}
	res, err := e.svc.Import(e.ctx, e.ws, e.me.ID, buf.Bytes())
	if err != nil || res.Unchanged != len(notes) || res.Created != 0 {
		t.Fatalf("re-import: %+v %v", res, err)
	}
	if _, err := e.svc.Import(e.ctx, e.ws, e.me.ID, []byte("not a zip")); !invalid(err) {
		t.Fatal("bad zip accepted")
	}
}
