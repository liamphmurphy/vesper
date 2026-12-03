package wiki_test

import (
	"errors"
	"testing"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func (e env) workbook(t *testing.T, title, description string) uuid.UUID {
	t.Helper()
	var id uuid.UUID
	if err := e.svc.Pool.QueryRow(e.ctx,
		`INSERT INTO sheet_workbooks (workspace_id, user_id, title, description, sheets_json)
		 VALUES ($1, $2, $3, $4, '[{"id":"sheet-1","name":"Sheet1","cells":{}}]'::jsonb)
		 RETURNING id`,
		e.ws, e.me.ID, title, description,
	).Scan(&id); err != nil {
		t.Fatal(err)
	}
	return id
}

func (e env) sheetPage(t *testing.T, workbook uuid.UUID, viewer *uuid.UUID) (store.GetSheetPageRow, error) {
	t.Helper()
	return e.q.GetSheetPage(e.ctx, store.GetSheetPageParams{SheetWorkbookID: &workbook, WorkspaceID: e.ws, Viewer: viewer})
}

func TestSheetWorkbooksArePrivatePagesInSheetsFolder(t *testing.T) {
	e := setup(t)
	first := e.workbook(t, "Q4/Q1 budget", "Quarterly cashflow")
	again := e.workbook(t, "Q4/Q1 budget", "Second scenario")

	for _, tc := range []struct {
		wb   uuid.UUID
		path string
		desc string
	}{
		// A slash in the title can't make folders.
		{first, "Sheets/Q4-Q1 budget", "Quarterly cashflow"},
		// The same title again gets the next free path.
		{again, "Sheets/Q4-Q1 budget (2)", "Second scenario"},
	} {
		p, err := e.sheetPage(t, tc.wb, &e.me.ID)
		if err != nil {
			t.Fatalf("%s: %v", tc.path, err)
		}
		if deref(p.Path) != tc.path {
			t.Errorf("path = %q, want %q", deref(p.Path), tc.path)
		}
		a, err := e.q.GetArtifact(e.ctx, store.GetArtifactParams{ID: p.ID, WorkspaceID: e.ws, Viewer: &e.me.ID})
		if err != nil {
			t.Fatal(err)
		}
		if a.Audience != "private" || a.OwnerUserID == nil || *a.OwnerUserID != e.me.ID || a.CurrentVersionID == nil {
			t.Errorf("%s: audience %s, owner %v, version %v", tc.path, a.Audience, a.OwnerUserID, a.CurrentVersionID)
		}
		if a.Summary != tc.desc {
			t.Errorf("%s: summary = %q, want %q", tc.path, a.Summary, tc.desc)
		}
		if a.SheetWorkbookID == nil || *a.SheetWorkbookID != tc.wb {
			t.Errorf("%s: sheet_workbook_id = %v, want %s", tc.path, a.SheetWorkbookID, tc.wb)
		}
	}

	// Private: another viewer cannot see the sheet page.
	other := uuid.New()
	if _, err := e.sheetPage(t, first, &other); !errors.Is(err, pgx.ErrNoRows) {
		t.Errorf("another viewer found the sheet's page: %v", err)
	}

	// ListNotes surfaces the sheet_workbook_id so the Knowledge tree renders sheet kind.
	rows, err := e.q.ListNotes(e.ctx, store.ListNotesParams{WorkspaceID: e.ws, Viewer: &e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, r := range rows {
		if deref(r.Path) == "Sheets/Q4-Q1 budget" && r.SheetWorkbookID != nil && *r.SheetWorkbookID == first {
			found = true
		}
	}
	if !found {
		t.Errorf("ListNotes did not return Sheets/Q4-Q1 budget with sheet_workbook_id %s", first)
	}
}

func TestRenamingAndDeletingSheetPagesStaysInSync(t *testing.T) {
	e := setup(t)
	wb := e.workbook(t, "Draft model", "Initial notes")
	p, err := e.sheetPage(t, wb, &e.me.ID)
	if err != nil {
		t.Fatal(err)
	}

	// Move the page into another folder, then rename the workbook: title and summary follow, path stays.
	if _, err := e.svc.Pool.Exec(e.ctx, `UPDATE artifacts SET path = 'Finance/Draft model' WHERE id = $1`, p.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.svc.Pool.Exec(e.ctx, `UPDATE sheet_workbooks SET title = 'Q4 forecast', description = 'Updated forecast' WHERE id = $1`, wb); err != nil {
		t.Fatal(err)
	}
	renamed, err := e.sheetPage(t, wb, &e.me.ID)
	if err != nil {
		t.Fatal(err)
	}
	if renamed.Title != "Q4 forecast" || deref(renamed.Path) != "Finance/Draft model" {
		t.Errorf("after workbook update: %q at %q", renamed.Title, deref(renamed.Path))
	}
	a, err := e.q.GetArtifact(e.ctx, store.GetArtifactParams{ID: p.ID, WorkspaceID: e.ws, Viewer: &e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if a.Summary != "Updated forecast" {
		t.Errorf("summary after workbook update = %q, want %q", a.Summary, "Updated forecast")
	}

	// Retitling the page in Knowledge retitles the workbook.
	if _, err := e.svc.Pool.Exec(e.ctx, `UPDATE artifacts SET title = 'FY26 forecast' WHERE id = $1`, p.ID); err != nil {
		t.Fatal(err)
	}
	var wbTitle string
	if err := e.svc.Pool.QueryRow(e.ctx, `SELECT title FROM sheet_workbooks WHERE id = $1`, wb).Scan(&wbTitle); err != nil || wbTitle != "FY26 forecast" {
		t.Errorf("workbook title after page rename = %q (%v)", wbTitle, err)
	}

	// Ensuring a page twice stays idempotent.
	if _, err := e.svc.Pool.Exec(e.ctx, `SELECT ensure_sheet_page($1)`, wb); err != nil {
		t.Fatal(err)
	}
	var pages int
	if err := e.svc.Pool.QueryRow(e.ctx, `SELECT count(*) FROM artifacts WHERE sheet_workbook_id = $1`, wb).Scan(&pages); err != nil || pages != 1 {
		t.Fatalf("pages for workbook = %d (%v)", pages, err)
	}

	// Deleting the page in Knowledge deletes the workbook.
	if err := e.svc.DeletePageAsUser(e.ctx, e.ws, e.me.ID, p.ID); err != nil {
		t.Fatal(err)
	}
	var workbooks int
	if err := e.svc.Pool.QueryRow(e.ctx, `SELECT count(*) FROM sheet_workbooks WHERE id = $1`, wb).Scan(&workbooks); err != nil || workbooks != 0 {
		t.Errorf("workbook outlived its page: %d (%v)", workbooks, err)
	}

	// Deleting a workbook directly cascades and removes its Knowledge page.
	wb2 := e.workbook(t, "Scratch", "")
	if _, err := e.sheetPage(t, wb2, &e.me.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.svc.Pool.Exec(e.ctx, `DELETE FROM sheet_workbooks WHERE id = $1`, wb2); err != nil {
		t.Fatal(err)
	}
	if _, err := e.sheetPage(t, wb2, &e.me.ID); !errors.Is(err, pgx.ErrNoRows) {
		t.Errorf("Knowledge page outlived deleted workbook: %v", err)
	}
}

func TestKnowledgeQueriesNarrowToSheetKindAndCountPendingProposals(t *testing.T) {
	e := setup(t)
	chat := e.chat(t)
	e.canvas(t, chat.ID, "deck", "Q4 review")
	e.canvas(t, chat.ID, "design", "Checkout flow")
	wb := e.workbook(t, "Runway model", "18 month plan")
	note := e.save(t, "Product/Onboarding brief", "Calm first five minutes.")

	// Stage one pending proposal on the workbook to verify Knowledge surfaces it.
	if _, err := e.svc.Pool.Exec(e.ctx,
		`INSERT INTO sheet_proposals (workspace_id, workbook_id, user_id, summary, ops_json, status, base_version)
		 VALUES ($1, $2, $3, 'Update rent', '[]'::jsonb, 'pending', 1)`,
		e.ws, wb, e.me.ID,
	); err != nil {
		t.Fatal(err)
	}

	ctx := pageview.Person(e.ctx, e.me.ID)
	for kind, want := range map[string]string{
		"sheet":    "Sheets/Runway model",
		"deck":     "Slides/Q4 review",
		"design":   "Designs/Checkout flow",
		"document": *note.Note.Path,
	} {
		table, err := wiki.QueryPages(ctx, e.q, e.ws, wiki.PageQuery{Kind: kind, Limit: 50})
		if err != nil {
			t.Fatal(err)
		}
		found := false
		for _, r := range table.Rows {
			if r.Kind != kind {
				t.Errorf("kind=%s returned %s (%s)", kind, r.Path, r.Kind)
			}
			if r.Path == want {
				found = true
				if kind == "sheet" {
					if r.SheetWorkbookID == nil || *r.SheetWorkbookID != wb {
						t.Errorf("sheet row missing sheet_workbook_id: %+v", r)
					}
					if r.Pending != 1 {
						t.Errorf("sheet row pending = %d, want 1", r.Pending)
					}
				}
			}
		}
		if !found {
			t.Errorf("kind=%s left out %s", kind, want)
		}
	}

	var invalid *apperr.ValidationError
	if _, err := wiki.QueryPages(ctx, e.q, e.ws, wiki.PageQuery{Kind: "spreadsheet"}); !errors.As(err, &invalid) || invalid.Field != "kind" {
		t.Errorf("an unknown kind should be refused as invalid, got %v", err)
	}
}
