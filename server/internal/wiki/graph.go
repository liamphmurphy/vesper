package wiki

import (
	"cmp"
	"context"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// Node is one thing in the link graph.
type Node struct {
	Key    string       `json:"key"` // kind:id
	Hop    int          `json:"hop"` // distance from the centre
	Target links.Target `json:"target"`
}

// Edge is a resolved link between two nodes (source → target).
type Edge struct {
	From string `json:"from"`
	To   string `json:"to"`
}

const maxGraphNodes = 60

func nodeKey(kind string, id uuid.UUID) string { return kind + ":" + id.String() }

// LocalGraph is everything within depth (1–2) links of a centre node, in
// either direction, capped at 60 nodes nearest first.
func LocalGraph(ctx context.Context, q *store.Queries, ws uuid.UUID, centre Ref, depth int) ([]Node, []Edge, error) {
	depth = max(1, min(depth, 2))
	hop := map[string]int{nodeKey(centre.Kind, centre.ID): 0}
	ids := map[string]Ref{nodeKey(centre.Kind, centre.ID): centre}
	edges := map[Edge]bool{}
	frontier := []uuid.UUID{centre.ID}
	for d := 1; d <= depth && len(frontier) > 0; d++ {
		rows, err := q.GraphEdges(ctx, store.GraphEdgesParams{WorkspaceID: ws, Ids: frontier, Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent})
		if err != nil {
			return nil, nil, err
		}
		frontier = nil
		for _, r := range rows {
			from, to := nodeKey(r.SourceKind, r.SourceID), nodeKey(r.TargetKind, r.TargetID)
			if from == to {
				continue
			}
			for _, n := range []struct {
				key string
				ref Ref
			}{{from, Ref{r.SourceKind, r.SourceID}}, {to, Ref{r.TargetKind, r.TargetID}}} {
				if _, seen := hop[n.key]; !seen {
					if len(hop) >= maxGraphNodes {
						continue
					}
					hop[n.key] = d
					ids[n.key] = n.ref
					frontier = append(frontier, n.ref.ID)
				}
			}
			_, okF := hop[from]
			_, okT := hop[to]
			if okF && okT {
				edges[Edge{from, to}] = true
			}
		}
	}

	targets, err := hydrate(ctx, q, ws, ids)
	if err != nil {
		return nil, nil, err
	}
	nodes := make([]Node, 0, len(hop))
	for key, h := range hop {
		t, ok := targets[key]
		if !ok {
			continue // deleted since the link was written
		}
		nodes = append(nodes, Node{Key: key, Hop: h, Target: t})
	}
	out := make([]Edge, 0, len(edges))
	for e := range edges {
		if _, ok := targets[e.From]; !ok {
			continue
		}
		if _, ok := targets[e.To]; !ok {
			continue
		}
		out = append(out, e)
	}
	return nodes, out, nil
}

func hydrate(ctx context.Context, q *store.Queries, ws uuid.UUID, refs map[string]Ref) (map[string]links.Target, error) {
	by := map[string][]uuid.UUID{}
	for _, r := range refs {
		by[r.Kind] = append(by[r.Kind], r.ID)
	}
	out := map[string]links.Target{}
	if ids := by[links.KindArtifact]; len(ids) > 0 {
		rows, err := q.ArtifactsByIDs(ctx, store.ArtifactsByIDsParams{WorkspaceID: ws, Ids: ids, Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent})
		if err != nil {
			return nil, err
		}
		for _, a := range rows {
			out[nodeKey(links.KindArtifact, a.ID)] = links.ArtifactTarget(store.Artifact{ID: a.ID, Type: a.Type, Title: a.Title, Path: a.Path, Number: a.Number}, "")
		}
	}
	if ids := by[links.KindAgent]; len(ids) > 0 {
		rows, err := q.AgentsByIDs(ctx, store.AgentsByIDsParams{WorkspaceID: ws, Ids: ids})
		if err != nil {
			return nil, err
		}
		for _, a := range rows {
			out[nodeKey(links.KindAgent, a.ID)] = links.AgentTarget(store.Agent{ID: a.ID, Name: a.Name, Handle: a.Handle, ColorIndex: a.ColorIndex})
		}
	}
	return out, nil
}

// ------------------------------------------------------------ search

// Hit is one knowledge search result.
type Hit struct {
	links.Target
	Snippet string  `json:"snippet"`
	Score   float64 `json:"score"`
}

// Search is full-text search over artifacts (notes included), with well-linked
// pages ranked higher. kinds filters by artifact type; empty means everything.
func Search(ctx context.Context, q *store.Queries, ws uuid.UUID, text string, kinds []string, _ *uuid.UUID, limit int) ([]Hit, error) {
	return search(ctx, q, ws, text, kinds, limit, false)
}

// PaletteHit is a search hit for the ⌘K palette, with its context line and
// when it last changed.
type PaletteHit struct {
	Hit
	Group     string // "page" or "artifact"
	Detail    string
	UpdatedAt time.Time
}

// SearchPalette is Search for people typing: partial words and typos in titles
// match too, and so do a page's folder path and aliases; title matches score
// higher. Pages and other artifacts are each capped at perKind, so one can't
// crowd the other out, and counts holds how many of each matched before the
// cap. groups narrows to some of "page" and "artifact"; empty means both.
func SearchPalette(ctx context.Context, q *store.Queries, ws uuid.UUID, text string, groups []string, _ *uuid.UUID, perKind int) ([]PaletteHit, map[string]int, error) {
	want := func(g string) bool { return len(groups) == 0 || slices.Contains(groups, g) }
	hits := []PaletteHit{}
	counts := map[string]int{}
	if want("page") || want("artifact") {
		var types []string
		if !want("artifact") {
			types = []string{"note"}
		}
		rows, err := q.SearchKnowledgeArtifacts(ctx, store.SearchKnowledgeArtifactsParams{
			Q: text, Fuzzy: true, WorkspaceID: ws, Types: types, PerGroup: int32(perKind), Lim: int32(2 * perKind),
			Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent,
		})
		if err != nil {
			return nil, nil, err
		}
		for _, r := range rows {
			group, detail := "artifact", ""
			if r.Type == "note" {
				group = "page"
				if r.Path != nil {
					if i := strings.LastIndex(*r.Path, "/"); i > 0 {
						detail = (*r.Path)[:i]
					}
				}
			}
			if !want(group) {
				continue
			}
			counts[group] = int(r.Total)
			hits = append(hits, PaletteHit{
				Hit:   Hit{Target: links.ArtifactTarget(store.Artifact{ID: r.ID, Type: r.Type, Title: r.Title, Path: r.Path, Number: r.Number}, ""), Snippet: r.Snippet, Score: r.Score},
				Group: group, Detail: detail, UpdatedAt: r.UpdatedAt,
			})
		}
	}
	slices.SortStableFunc(hits, func(a, b PaletteHit) int { return cmp.Compare(b.Score, a.Score) })
	return hits, counts, nil
}

func search(ctx context.Context, q *store.Queries, ws uuid.UUID, text string, kinds []string, limit int, fuzzy bool) ([]Hit, error) {
	if limit <= 0 || limit > 50 {
		limit = 10
	}
	var types []string
	for _, k := range kinds {
		if k != "ticket" {
			types = append(types, k)
		}
	}
	hits := []Hit{}
	if len(kinds) == 0 || len(types) > 0 {
		var tf []string
		if len(types) > 0 {
			tf = types
		}
		rows, err := q.SearchKnowledgeArtifacts(ctx, store.SearchKnowledgeArtifactsParams{
			Q: text, Fuzzy: fuzzy, WorkspaceID: ws, Types: tf, PerGroup: int32(limit), Lim: int32(limit), Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent,
		})
		if err != nil {
			return nil, err
		}
		for _, r := range rows {
			hits = append(hits, Hit{Target: links.ArtifactTarget(store.Artifact{ID: r.ID, Type: r.Type, Title: r.Title, Path: r.Path, Number: r.Number}, ""),
				Snippet: r.Snippet, Score: r.Score})
		}
	}
	sortHits(hits)
	if len(hits) > limit {
		hits = hits[:limit]
	}
	return hits, nil
}

func sortHits(h []Hit) {
	for i := 1; i < len(h); i++ { // tiny lists: insertion sort, stable
		for j := i; j > 0 && h[j].Score > h[j-1].Score; j-- {
			h[j], h[j-1] = h[j-1], h[j]
		}
	}
}

// Autocomplete powers [[ autocomplete.
func Autocomplete(ctx context.Context, q *store.Queries, ws uuid.UUID, text string) ([]links.Target, error) {
	rows, err := q.SuggestTargets(ctx, store.SuggestTargetsParams{WorkspaceID: ws, Q: &text, Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent})
	if err != nil {
		return nil, err
	}
	out := make([]links.Target, 0, len(rows))
	for _, r := range rows {
		id := r.ID
		t := links.Target{ID: &id, Title: r.Label}
		switch r.Kind {
		case "note":
			t.Kind, t.ArtifactType, t.Path, t.Href = links.KindArtifact, "note", deref(r.Sub), links.NoteHref(deref(r.Sub))
		case "agent":
			t.Kind, t.DisplayID, t.Title, t.Href = links.KindAgent, r.Label, deref(r.Sub), "/agents/"+r.Label[1:]
		default:
			t.Kind, t.ArtifactType, t.Href = links.KindArtifact, r.Kind, "/artifacts/"+id.String()
			if r.Kind == "adr" {
				t.DisplayID, t.Title = r.Label, deref(r.Sub)
			}
		}
		out = append(out, t)
	}
	return out, nil
}

// LinkText is what to write inside [[…]] for a target.
func LinkText(t links.Target) string {
	switch {
	case t.Kind == links.KindArtifact && t.ArtifactType == "note":
		return t.Path
	case t.DisplayID != "":
		return t.DisplayID
	}
	return fmt.Sprint(t.Title)
}
