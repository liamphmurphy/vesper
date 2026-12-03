package transfer_test

import (
	"testing"

	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/db"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/transfer"
)

// preSheetPagesSchema is the last migration before sheet workbooks became Knowledge pages
// (00227_sheet_pages).
const preSheetPagesSchema = 226

func sheetIn(t *testing.T, pool *pgxpool.Pool, title string) string {
	t.Helper()
	ctx := t.Context()
	var ws, user, wb string
	scan := func(dst *string, sql string, args ...any) {
		t.Helper()
		if err := pool.QueryRow(ctx, sql, args...).Scan(dst); err != nil {
			t.Fatalf("%s: %v", sql, err)
		}
	}
	scan(&user, `SELECT id FROM users LIMIT 1`)
	scan(&ws, `SELECT workspace_id FROM users WHERE id=$1`, user)
	scan(&wb, `INSERT INTO sheet_workbooks(workspace_id,user_id,title,description,sheets_json) VALUES($1,$2,$3,'Cashflow','[{"id":"s1","name":"Sheet1","cells":{}}]'::jsonb) RETURNING id`, ws, user, title)
	return wb
}

func sheetPagesFor(t *testing.T, pool *pgxpool.Pool, wb string) (count int, path string) {
	t.Helper()
	if err := pool.QueryRow(t.Context(), `SELECT count(*), coalesce(min(path),'') FROM artifacts WHERE sheet_workbook_id=$1`, wb).Scan(&count, &path); err != nil {
		t.Fatal(err)
	}
	return count, path
}

// An export from before workbooks were Knowledge pages imports into the new schema, and the newer
// migration gives each workbook its page in Sheets/.
func TestPreSheetPagesExportImportsWorkbooksAsPages(t *testing.T) {
	ctx := t.Context()
	src := testdb.NewUnmigrated(t)
	if err := db.MigrateTo(ctx, src, preSheetPagesSchema); err != nil {
		t.Fatal(err)
	}
	seed(t, src)
	wb := sheetIn(t, src, "Q4 Budget")

	zr, m := exportToZip(t, src, newMemBlobs(), "")
	if m.SchemaVersion != preSheetPagesSchema {
		t.Fatalf("export schema %d, want %d", m.SchemaVersion, preSheetPagesSchema)
	}
	dst := testdb.NewUnmigrated(t)
	if err := (&transfer.Importer{Pool: dst, Blobs: newMemBlobs()}).Import(ctx, zr); err != nil {
		t.Fatalf("import: %v", err)
	}
	if n, path := sheetPagesFor(t, dst, wb); n != 1 || path != "Sheets/Q4 Budget" {
		t.Errorf("workbook: %d pages at %q", n, path)
	}
}

// Exported with their Knowledge pages, workbooks come back at their moved paths with no duplicates:
// the insert trigger doesn't create a second page while the import loads sheet_workbooks.
func TestSheetPagesRoundTripWithoutDuplicates(t *testing.T) {
	ctx := t.Context()
	src := testdb.New(t)
	seed(t, src)
	wb := sheetIn(t, src, "Q4 Budget")
	if _, err := src.Exec(ctx, `UPDATE artifacts SET path='Finance/Q4 Budget' WHERE sheet_workbook_id=$1`, wb); err != nil {
		t.Fatal(err)
	}

	zr, _ := exportToZip(t, src, newMemBlobs(), "")
	dst := testdb.NewUnmigrated(t)
	if err := (&transfer.Importer{Pool: dst, Blobs: newMemBlobs()}).Import(ctx, zr); err != nil {
		t.Fatalf("import: %v", err)
	}
	if n, path := sheetPagesFor(t, dst, wb); n != 1 || path != "Finance/Q4 Budget" {
		t.Errorf("workbook after round trip: %d pages at %q", n, path)
	}
}
