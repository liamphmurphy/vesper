package wiki_test

import (
	"context"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestParseBaseSpec(t *testing.T) {
	t.Run("json", func(t *testing.T) {
		raw := `{
			"folder": "Writing/Chapters/",
			"tag": "#novel",
			"view": "board",
			"group_by": "status",
			"board_columns": ["Outline", "Drafting", "Done"],
			"cover_property": "cover",
			"limit": 50,
			"filters": [
				{"field": "word_count", "op": "gte", "value": 100},
				{"field": "status", "op": "neq", "value": "Archived"}
			],
			"sort": [
				{"field": "chapter", "dir": "asc"},
				{"field": "updated_at", "dir": "desc"}
			],
			"columns": [
				{"key": "title", "label": "Chapter"},
				{"key": "progress", "label": "Progress", "type": "computed", "formula": "target_pct(3000)"}
			]
		}`
		spec, err := wiki.ParseBaseSpec(raw)
		if err != nil {
			t.Fatalf("ParseBaseSpec(json): %v", err)
		}
		if spec.Folder != "Writing/Chapters" || spec.Tag != "novel" || spec.View != "board" || spec.GroupBy != "status" || spec.Limit != 50 {
			t.Fatalf("unexpected spec: %+v", spec)
		}
		if len(spec.BoardColumns) != 3 || spec.BoardColumns[0] != "Outline" {
			t.Fatalf("board_columns: %+v", spec.BoardColumns)
		}
		if len(spec.Filters) != 2 || spec.Filters[0].Op != "gte" {
			t.Fatalf("filters: %+v", spec.Filters)
		}
		if len(spec.Sort) != 2 || spec.Sort[1].Dir != "desc" {
			t.Fatalf("sort: %+v", spec.Sort)
		}
		if len(spec.Columns) != 2 || spec.Columns[1].Formula != "target_pct(3000)" {
			t.Fatalf("columns: %+v", spec.Columns)
		}
	})

	t.Run("yaml", func(t *testing.T) {
		raw := `
folder: Campaign/NPCs
tag: "#umbra"
view: gallery
group_by: faction
cover_property: portrait
limit: 25
board_columns:
  - Guild
  - Crown
columns:
  - title
  - role
  - key: read_time
    label: Read Time
    type: computed
    formula: reading_minutes
filters:
  - field: role
    op: contains
    value: merchant
  - word_count >= 5
sort:
  - field: title
    dir: asc
  - "-updated_at"
`
		spec, err := wiki.ParseBaseSpec(raw)
		if err != nil {
			t.Fatalf("ParseBaseSpec(yaml): %v", err)
		}
		if spec.Folder != "Campaign/NPCs" || spec.Tag != "umbra" || spec.View != "gallery" || spec.CoverProperty != "portrait" || spec.Limit != 25 {
			t.Fatalf("unexpected yaml spec: %+v", spec)
		}
		if len(spec.Columns) != 3 || spec.Columns[2].Formula != "reading_minutes" {
			t.Fatalf("yaml columns: %+v", spec.Columns)
		}
		if len(spec.Filters) != 2 || spec.Filters[1].Field != "word_count" || spec.Filters[1].Op != "gte" {
			t.Fatalf("yaml filters: %+v", spec.Filters)
		}
		if len(spec.Sort) != 2 || spec.Sort[1].Field != "updated_at" || spec.Sort[1].Dir != "desc" {
			t.Fatalf("yaml sort: %+v", spec.Sort)
		}
	})

	t.Run("validation errors", func(t *testing.T) {
		if _, err := wiki.ParseBaseSpec(`view: timeline`); !invalid(err) {
			t.Fatalf("expected invalid view error, got %v", err)
		}
		if _, err := wiki.ParseBaseSpec(`filters: [{field: status, op: eval_js, value: x}]`); !invalid(err) {
			t.Fatalf("expected invalid filter op error, got %v", err)
		}
		if _, err := wiki.ParseBaseSpec(`{bad json`); !invalid(err) {
			t.Fatalf("expected invalid json error, got %v", err)
		}
	})
}

func TestEvaluateBaseFiltersSortComputedAndGrouping(t *testing.T) {
	e := setup(t)
	ctx := pageview.Person(e.ctx, e.me.ID)

	// Create pages in Novel/ with varying audiences, properties, and word counts.
	words := func(n int) string {
		return strings.TrimSpace(strings.Repeat("word ", n))
	}

	ch1, err := e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:     "Novel/Chapter 1",
		Audience: "shared",
		Body:     words(250),
		Properties: artifacts.Properties{
			"status":  "Done",
			"chapter": 1,
			"pov":     "Elena",
			"tags":    []string{"novel", "act1"},
			"cover":   "/api/v1/knowledge/assets/11111111-1111-1111-1111-111111111111",
		},
	})
	if err != nil {
		t.Fatalf("save ch1: %v", err)
	}

	ch2, err := e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:     "Novel/Chapter 2",
		Audience: "private",
		Body:     words(500),
		Properties: artifacts.Properties{
			"status":  "Drafting",
			"chapter": 2,
			"pov":     "Marcus",
			"tags":    []string{"novel", "act1"},
		},
	})
	if err != nil {
		t.Fatalf("save ch2: %v", err)
	}

	// Unassigned status + extra status lane.
	_, err = e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:     "Novel/Chapter 3",
		Audience: "private",
		Body:     words(50),
		Properties: artifacts.Properties{
			"chapter": 3,
			"tags":    []string{"novel", "act2"},
		},
	})
	if err != nil {
		t.Fatalf("save ch3: %v", err)
	}

	_, err = e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:     "Novel/Epilogue",
		Audience: "shared",
		Body:     words(100),
		Properties: artifacts.Properties{
			"status":  "Revising",
			"chapter": 10,
			"tags":    []string{"novel"},
		},
	})
	if err != nil {
		t.Fatalf("save epilogue: %v", err)
	}

	// Person sees all 4 chapters, sorted numerically by chapter ascending, with computed progress.
	res, err := wiki.EvaluateBase(ctx, e.svc.Pool, e.q, e.ws, wiki.BaseSpec{
		Folder:       "Novel",
		View:         "board",
		GroupBy:      "status",
		BoardColumns: []string{"Outline", "Drafting", "Done"},
		Sort:         []wiki.BaseSort{{Field: "chapter", Dir: "asc"}},
		Columns: []wiki.BaseColumn{
			{Key: "title", Label: "Title"},
			{Key: "status", Label: "Status"},
			{Key: "chapter", Label: "Ch"},
			{Key: "progress", Label: "Progress", Type: "computed", Formula: "target_pct(500)"},
		},
	})
	if err != nil {
		t.Fatalf("EvaluateBase person: %v", err)
	}
	if res.Total != 4 || len(res.Rows) != 4 {
		t.Fatalf("expected 4 rows, got total=%d len=%d", res.Total, len(res.Rows))
	}
	// Numeric sort: 1, 2, 3, 10 (lexicographic would have put 10 before 2!).
	if res.Rows[0].ID != ch1.Note.ID || res.Rows[1].ID != ch2.Note.ID || res.Rows[3].Title != "Epilogue" {
		t.Fatalf("wrong numeric sort order: %v, %v, %v, %v", res.Rows[0].Title, res.Rows[1].Title, res.Rows[2].Title, res.Rows[3].Title)
	}
	if res.Rows[0].Folder != "Novel" {
		t.Fatalf("expected folder Novel, got %q", res.Rows[0].Folder)
	}
	if res.Rows[0].Computed["reading_minutes"] != 2 { // ceil(250/220) = 2
		t.Fatalf("expected reading_minutes=2, got %v", res.Rows[0].Computed["reading_minutes"])
	}
	if res.Rows[0].Computed["progress"] != 50 { // 250/500 = 50%
		t.Fatalf("expected progress=50, got %v", res.Rows[0].Computed["progress"])
	}
	if res.Rows[1].Computed["progress"] != 100 { // 500/500 = 100%
		t.Fatalf("expected progress=100, got %v", res.Rows[1].Computed["progress"])
	}
	if res.Rows[0].CoverURL != "/api/v1/knowledge/assets/11111111-1111-1111-1111-111111111111" {
		t.Fatalf("unexpected cover_url: %q", res.Rows[0].CoverURL)
	}

	// Board grouping: Outline (0), Drafting (1), Done (1), Revising (1), Unassigned (1).
	if len(res.Groups) != 5 {
		t.Fatalf("expected 5 groups, got %d: %+v", len(res.Groups), res.Groups)
	}
	wantLabels := []string{"Outline", "Drafting", "Done", "Revising", "Unassigned"}
	for i, want := range wantLabels {
		if res.Groups[i].Label != want {
			t.Fatalf("group %d: want %q, got %q", i, want, res.Groups[i].Label)
		}
	}
	if res.Groups[0].Count != 0 || res.Groups[1].Count != 1 || res.Groups[4].Count != 1 {
		t.Fatalf("unexpected group counts: %+v", res.Groups)
	}

	// Filter ops: has_tag + word_count gte + not_empty.
	filtered, err := wiki.EvaluateBase(ctx, e.svc.Pool, e.q, e.ws, wiki.BaseSpec{
		Folder: "Novel",
		Filters: []wiki.BaseFilter{
			{Field: "tags", Op: "has_tag", Value: "act1"},
			{Field: "word_count", Op: "gt", Value: 300},
			{Field: "pov", Op: "contains", Value: "mar"},
		},
	})
	if err != nil {
		t.Fatalf("EvaluateBase filtered: %v", err)
	}
	if len(filtered.Rows) != 1 || filtered.Rows[0].ID != ch2.Note.ID {
		t.Fatalf("expected only ch2, got %+v", filtered.Rows)
	}

	// Visibility check: a non-person run context must NOT see private chapters.
	runRes, err := wiki.EvaluateBase(pageview.Run(context.Background()), e.svc.Pool, e.q, e.ws, wiki.BaseSpec{
		Folder: "Novel",
	})
	if err != nil {
		t.Fatalf("EvaluateBase run: %v", err)
	}
	if runRes.Total != 2 {
		t.Fatalf("expected only 2 shared pages for run viewer, got %d", runRes.Total)
	}
	for _, r := range runRes.Rows {
		if r.Audience == "private" {
			t.Fatalf("private page leaked to run viewer: %+v", r)
		}
	}
}

func TestKnowledgeBasesCRUDAndBulkUpdate(t *testing.T) {
	e := setup(t)
	ctx := pageview.Person(e.ctx, e.me.ID)

	created, err := e.svc.CreateBase(ctx, e.ws, &e.me.ID, wiki.BaseInput{
		Name:        "Novel Tracker",
		Description: "Chapters by status",
		Folder:      "Novel",
		ViewType:    "board",
		Spec: wiki.BaseSpec{
			GroupBy:      "status",
			BoardColumns: []string{"Outline", "Drafting", "Done"},
		},
	})
	if err != nil {
		t.Fatalf("CreateBase: %v", err)
	}
	if created.ID == uuid.Nil || created.ViewType != "board" || created.Spec.Folder != "Novel" {
		t.Fatalf("unexpected created base: %+v", created)
	}

	list, err := e.svc.ListBases(ctx, e.ws)
	if err != nil || len(list) != 1 || list[0].ID != created.ID {
		t.Fatalf("ListBases: %+v %v", list, err)
	}

	byName, err := e.svc.GetBaseByName(ctx, e.ws, "novel tracker")
	if err != nil || byName.ID != created.ID {
		t.Fatalf("GetBaseByName: %+v %v", byName, err)
	}

	updated, err := e.svc.UpdateBase(ctx, e.ws, created.ID, wiki.BaseInput{
		Name:     "Novel Board",
		ViewType: "table",
		Folder:   "Novel",
		Spec:     wiki.BaseSpec{Limit: 40},
	})
	if err != nil || updated.Name != "Novel Board" || updated.ViewType != "table" {
		t.Fatalf("UpdateBase: %+v %v", updated, err)
	}

	// Bulk property update.
	p1, err := e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:       "Novel/Scene A",
		Body:       "Hello world",
		Properties: artifacts.Properties{"status": "Outline", "legacy": "remove-me"},
	})
	if err != nil {
		t.Fatal(err)
	}
	p2, err := e.svc.SaveAsUser(ctx, e.ws, e.me.ID, wiki.Save{
		Path:       "Novel/Scene B",
		Body:       "Second scene",
		Properties: artifacts.Properties{"status": "Outline"},
	})
	if err != nil {
		t.Fatal(err)
	}

	rows, err := wiki.BulkUpdateBasePropertiesAsUser(ctx, e.svc, e.ws, e.me.ID, []wiki.BasePropertyUpdate{
		{PageID: p1.Note.ID, Set: map[string]any{"status": "Drafting", "priority": 1}, Unset: []string{"legacy"}},
		{PageID: p2.Note.ID, Set: map[string]any{"status": "Done"}},
	})
	if err != nil {
		t.Fatalf("BulkUpdateBasePropertiesAsUser: %v", err)
	}
	if len(rows) != 2 {
		t.Fatalf("expected 2 updated rows, got %d", len(rows))
	}
	if rows[0].Properties["status"] != "Drafting" || rows[0].Properties["legacy"] != nil {
		t.Fatalf("p1 properties not updated: %+v", rows[0].Properties)
	}
	if rows[1].Properties["status"] != "Done" {
		t.Fatalf("p2 properties not updated: %+v", rows[1].Properties)
	}

	if err := e.svc.DeleteBase(ctx, e.ws, created.ID); err != nil {
		t.Fatalf("DeleteBase: %v", err)
	}
	if _, err := e.svc.GetBase(ctx, e.ws, created.ID); err == nil {
		t.Fatal("expected not found after delete")
	}
}
