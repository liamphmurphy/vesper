package sheets_test

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type svcEnv struct {
	ctx  context.Context
	ws   uuid.UUID
	user uuid.UUID
	svc  *sheets.Service
}

func setupService(t *testing.T) svcEnv {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	return svcEnv{
		ctx:  ctx,
		ws:   me.WorkspaceID,
		user: me.ID,
		svc:  &sheets.Service{Pool: pool},
	}
}

func TestServiceWorkbookCRUDAndMutations(t *testing.T) {
	e := setupService(t)

	// Create default workbook
	detail, err := e.svc.CreateWorkbook(e.ctx, e.ws, e.user, sheets.CreateWorkbookInput{
		Title:       "Q4 Forecast",
		Description: "Revenue model",
	})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}
	if detail.Workbook.Version != 1 || len(detail.Workbook.Sheets) != 1 || detail.Workbook.Sheets[0].Name != "Sheet1" {
		t.Fatalf("unexpected workbook: %+v", detail.Workbook)
	}
	wbID := detail.Workbook.ID

	// List workbooks with search query
	list, err := e.svc.ListWorkbooks(e.ctx, e.ws, e.user, sheets.ListWorkbooksFilter{Query: "Forecast"})
	if err != nil {
		t.Fatalf("ListWorkbooks: %v", err)
	}
	if len(list) != 1 || list[0].ID != wbID {
		t.Fatalf("ListWorkbooks = %+v", list)
	}

	// Update metadata
	newTitle := "Q4 Revenue Forecast"
	updated, err := e.svc.UpdateWorkbookMeta(e.ctx, e.ws, e.user, wbID, sheets.UpdateWorkbookMetaInput{
		Title: &newTitle,
	})
	if err != nil {
		t.Fatalf("UpdateWorkbookMeta: %v", err)
	}
	if updated.Workbook.Title != newTitle {
		t.Fatalf("title = %q, want %q", updated.Workbook.Title, newTitle)
	}

	// Mutate cells, formatting, sheets, rows, column widths
	mutated, err := e.svc.MutateWorkbook(e.ctx, e.ws, e.user, wbID, sheets.MutateWorkbookInput{
		BaseVersion: 1,
		Ops: []sheets.SheetOp{
			{Op: "set_cell", Sheet: "Sheet1", Cell: "A1", Raw: "100"},
			{Op: "set_cell", Sheet: "Sheet1", Cell: "A2", Raw: "250"},
			{Op: "set_cell", Sheet: "Sheet1", Cell: "A3", Raw: "=SUM(A1:A2)"},
			{Op: "set_format", Sheet: "Sheet1", Cell: "A3", Format: &sheets.CellFormat{Kind: "currency", Bold: true}},
			{Op: "set_column_width", Sheet: "Sheet1", Column: "A", Width: 180},
			{Op: "add_sheet", Name: "Assumptions"},
			{Op: "set_cell", Sheet: "Assumptions", Cell: "B1", Raw: "0.15"},
			{Op: "rename_sheet", Sheet: "Sheet1", NewName: "Model"},
		},
	})
	if err != nil {
		t.Fatalf("MutateWorkbook: %v", err)
	}
	if mutated.Workbook.Version != 2 {
		t.Fatalf("version = %d, want 2", mutated.Workbook.Version)
	}
	if len(mutated.Evaluated.Sheets) != 2 || mutated.Evaluated.Sheets[0].Name != "Model" {
		t.Fatalf("sheets = %+v", mutated.Evaluated.Sheets)
	}
	a3 := mutated.Evaluated.Sheets[0].Cells["A3"]
	if a3.Display != "$350.00" {
		t.Fatalf("A3 display = %q, want $350.00", a3.Display)
	}

	// Stale BaseVersion should return ConflictError
	_, err = e.svc.MutateWorkbook(e.ctx, e.ws, e.user, wbID, sheets.MutateWorkbookInput{
		BaseVersion: 1,
		Ops:         []sheets.SheetOp{{Op: "set_cell", Sheet: "Model", Cell: "B1", Raw: "5"}},
	})
	var conflict *apperr.ConflictError
	if !errors.As(err, &conflict) {
		t.Fatalf("expected ConflictError for stale base_version, got %v", err)
	}

	// Insert & delete rows + clear cell + delete sheet
	mutated, err = e.svc.MutateWorkbook(e.ctx, e.ws, e.user, wbID, sheets.MutateWorkbookInput{
		BaseVersion: 2,
		Ops: []sheets.SheetOp{
			{Op: "insert_rows", Sheet: "Model", Row: 1, Count: 1},
			{Op: "set_cell", Sheet: "Model", Cell: "A1", Raw: "Header"},
			{Op: "delete_rows", Sheet: "Model", Row: 1, Count: 1},
			{Op: "clear_cell", Sheet: "Model", Cell: "A2"},
			{Op: "delete_sheet", Sheet: "Assumptions"},
		},
	})
	if err != nil {
		t.Fatalf("MutateWorkbook row ops: %v", err)
	}
	if len(mutated.Workbook.Sheets) != 1 {
		t.Fatalf("expected 1 sheet after delete_sheet, got %d", len(mutated.Workbook.Sheets))
	}
	if _, exists := mutated.Workbook.Sheets[0].Cells["A2"]; exists {
		t.Fatalf("expected A2 to be cleared")
	}

	// Evaluate ad-hoc formula
	ec, err := e.svc.EvaluateFormula(e.ctx, e.ws, e.user, wbID, "Model", "=A1 * 3")
	if err != nil {
		t.Fatalf("EvaluateFormula: %v", err)
	}
	assertNumCell(t, ec, 300, 1e-9)

	// Delete workbook
	if err := e.svc.DeleteWorkbook(e.ctx, e.ws, e.user, wbID); err != nil {
		t.Fatalf("DeleteWorkbook: %v", err)
	}
	if _, err := e.svc.GetWorkbook(e.ctx, e.ws, e.user, wbID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("GetWorkbook after delete = %v, want ErrNotFound", err)
	}
}

func TestServiceCSVAndProposals(t *testing.T) {
	e := setupService(t)

	detail, err := e.svc.CreateWorkbook(e.ctx, e.ws, e.user, sheets.CreateWorkbookInput{
		Title: "Budget",
	})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}
	wbID := detail.Workbook.ID

	// Import CSV into a sheet
	imported, err := e.svc.ImportCSVIntoWorkbook(e.ctx, e.ws, e.user, wbID, sheets.ImportCSVInput{
		SheetName: "Expenses",
		CSV:       "Category,Amount\nRent,2000\nFood,500\nTotal,=SUM(B2:B3)\n",
	})
	if err != nil {
		t.Fatalf("ImportCSVIntoWorkbook: %v", err)
	}
	if imported.Workbook.Version != 2 {
		t.Fatalf("version = %d, want 2", imported.Workbook.Version)
	}

	// Export CSV
	filename, csvOut, err := e.svc.ExportSheetCSV(e.ctx, e.ws, e.user, wbID, "Expenses")
	if err != nil {
		t.Fatalf("ExportSheetCSV: %v", err)
	}
	if !strings.HasSuffix(filename, ".csv") {
		t.Fatalf("filename = %q", filename)
	}
	if !strings.Contains(csvOut, "Total,2500") {
		t.Fatalf("exported CSV missing evaluated total:\n%s", csvOut)
	}

	// Create proposal updating Food from 500 -> 650 (should also diff downstream Total B4!)
	prop, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, wbID, sheets.CreateProposalInput{
		Summary: "Increase food budget to $650",
		Ops: []sheets.SheetOp{
			{Op: "set_cell", Sheet: "Expenses", Cell: "B3", Raw: "650"},
		},
	})
	if err != nil {
		t.Fatalf("CreateProposal: %v", err)
	}
	if prop.Status != "pending" || prop.BaseVersion != 2 {
		t.Fatalf("proposal = %+v", prop)
	}
	if len(prop.Diff) != 2 {
		t.Fatalf("expected 2 diff entries (B3 and B4), got %+v", prop.Diff)
	}

	// GetWorkbook should include pending proposal with diff
	got, err := e.svc.GetWorkbook(e.ctx, e.ws, e.user, wbID)
	if err != nil {
		t.Fatalf("GetWorkbook: %v", err)
	}
	if len(got.Proposals) != 1 || got.Proposals[0].ID != prop.ID {
		t.Fatalf("GetWorkbook proposals = %+v", got.Proposals)
	}

	// Apply proposal
	applied, err := e.svc.ApplyProposal(e.ctx, e.ws, e.user, wbID, prop.ID)
	if err != nil {
		t.Fatalf("ApplyProposal: %v", err)
	}
	if applied.Proposal.Status != "applied" || applied.Proposal.DecidedAt == nil {
		t.Fatalf("applied proposal = %+v", applied.Proposal)
	}
	if applied.Workbook.Workbook.Version != 3 {
		t.Fatalf("version after apply = %d, want 3", applied.Workbook.Workbook.Version)
	}
	// Check evaluated Total is now 2650
	var expSheet sheets.EvaluatedSheet
	for _, s := range applied.Workbook.Evaluated.Sheets {
		if s.Name == "Expenses" {
			expSheet = s
		}
	}
	assertNumCell(t, expSheet.Cells["B4"], 2650, 1e-9)

	// Re-applying should fail with ConflictError
	_, err = e.svc.ApplyProposal(e.ctx, e.ws, e.user, wbID, prop.ID)
	var conflict *apperr.ConflictError
	if !errors.As(err, &conflict) {
		t.Fatalf("expected ConflictError on re-apply, got %v", err)
	}

	// Create and reject a second proposal
	prop2, err := e.svc.CreateProposal(e.ctx, e.ws, e.user, wbID, sheets.CreateProposalInput{
		Summary: "Lower rent",
		Ops:     []sheets.SheetOp{{Op: "set_cell", Sheet: "Expenses", Cell: "B2", Raw: "1500"}},
	})
	if err != nil {
		t.Fatalf("CreateProposal 2: %v", err)
	}
	rejected, err := e.svc.RejectProposal(e.ctx, e.ws, e.user, wbID, prop2.ID)
	if err != nil {
		t.Fatalf("RejectProposal: %v", err)
	}
	if rejected.Status != "rejected" || rejected.DecidedAt == nil {
		t.Fatalf("rejected = %+v", rejected)
	}

	// List all proposals
	allProps, err := e.svc.ListProposals(e.ctx, e.ws, e.user, wbID, "")
	if err != nil {
		t.Fatalf("ListProposals: %v", err)
	}
	if len(allProps) != 2 {
		t.Fatalf("expected 2 proposals, got %d", len(allProps))
	}
}
