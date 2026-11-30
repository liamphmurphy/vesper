package sheets

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/httpclient"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// Service provides persistence, mutations, CSV I/O, formula evaluation, and
// agent edit proposals for Native Sheets workbooks.
type Service struct {
	Pool             *pgxpool.Pool
	Wiki             *wiki.Service
	HTTPClient       *httpclient.Service
	LocalCategorizer func(ctx context.Context, descriptions []string, categories []string) (map[string]string, error)
}

// SheetOp is a single atomic mutation applied to a workbook's sheets.
type SheetOp struct {
	Op      string      `json:"op"` // set_cell|clear_cell|set_format|add_sheet|rename_sheet|delete_sheet|insert_rows|delete_rows|set_column_width|import_csv
	Sheet   string      `json:"sheet,omitempty"`
	Cell    string      `json:"cell,omitempty"`
	Raw     string      `json:"raw,omitempty"`
	Format  *CellFormat `json:"format,omitempty"`
	Name    string      `json:"name,omitempty"`
	NewName string      `json:"new_name,omitempty"`
	Row     int         `json:"row,omitempty"`
	Count   int         `json:"count,omitempty"`
	Column  string      `json:"column,omitempty"`
	Width   int         `json:"width,omitempty"`
	CSV     string      `json:"csv,omitempty"`
}

// CellDiff describes a single cell's before/after state for proposal previews.
type CellDiff struct {
	Sheet      string `json:"sheet"`
	Cell       string `json:"cell"`
	OldRaw     string `json:"old_raw"`
	NewRaw     string `json:"new_raw"`
	OldDisplay string `json:"old_display"`
	NewDisplay string `json:"new_display"`
	Kind       string `json:"kind"` // added|modified|removed
}

// Proposal is a staged set of SheetOps proposed for human review before applying.
type Proposal struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	WorkbookID  uuid.UUID  `json:"workbook_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SessionID   *uuid.UUID `json:"session_id,omitempty"`
	PersonaID   *uuid.UUID `json:"persona_id,omitempty"`
	Summary     string     `json:"summary"`
	Ops         []SheetOp  `json:"ops"`
	Status      string     `json:"status"` // pending|applied|rejected
	BaseVersion int        `json:"base_version"`
	CreatedAt   time.Time  `json:"created_at"`
	DecidedAt   *time.Time `json:"decided_at,omitempty"`
	Diff        []CellDiff `json:"diff,omitempty"`
}

// WorkbookSummary is a lightweight listing entry for a workbook.
type WorkbookSummary struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SpaceID     *uuid.UUID `json:"space_id,omitempty"`
	Title       string     `json:"title"`
	Description string     `json:"description"`
	Version     int        `json:"version"`
	SheetCount  int        `json:"sheet_count"`
	SheetNames  []string   `json:"sheet_names"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`
}

// WorkbookDetail combines the workbook, its evaluated sheets, and pending proposals.
type WorkbookDetail struct {
	Workbook  Workbook          `json:"workbook"`
	Evaluated EvaluatedWorkbook `json:"evaluated"`
	Proposals []Proposal        `json:"proposals"`
}

// ListWorkbooksFilter filters workbook listings.
type ListWorkbooksFilter struct {
	SpaceID *uuid.UUID
	Query   string
	Limit   int
}

// CreateWorkbookInput configures a new workbook.
type CreateWorkbookInput struct {
	Title       string     `json:"title"`
	Description string     `json:"description"`
	SpaceID     *uuid.UUID `json:"space_id,omitempty"`
	Sheets      []Sheet    `json:"sheets,omitempty"`
}

// UpdateWorkbookMetaInput updates workbook metadata fields.
type UpdateWorkbookMetaInput struct {
	Title       *string    `json:"title,omitempty"`
	Description *string    `json:"description,omitempty"`
	SpaceID     *uuid.UUID `json:"space_id,omitempty"`
	ClearSpace  bool       `json:"clear_space,omitempty"`
}

// MutateWorkbookInput applies one or more SheetOps to a workbook.
type MutateWorkbookInput struct {
	BaseVersion int       `json:"base_version,omitempty"`
	Ops         []SheetOp `json:"ops"`
}

// ImportCSVInput imports CSV text into a named sheet (replacing or adding it).
type ImportCSVInput struct {
	SheetName   string `json:"sheet_name"`
	CSV         string `json:"csv"`
	BaseVersion int    `json:"base_version,omitempty"`
}

// CreateProposalInput stages a set of ops as a pending proposal.
type CreateProposalInput struct {
	Summary   string     `json:"summary"`
	Ops       []SheetOp  `json:"ops"`
	SessionID *uuid.UUID `json:"session_id,omitempty"`
	PersonaID *uuid.UUID `json:"persona_id,omitempty"`
}

// ApplyProposalResult is returned when a proposal is applied to a workbook.
type ApplyProposalResult struct {
	Workbook WorkbookDetail `json:"workbook"`
	Proposal Proposal       `json:"proposal"`
}

// --- Pure Sheet Mutation & Diff Engine ---

// ApplyOps applies a sequence of SheetOps to a deep copy of sheets and returns the new slice.
func ApplyOps(sheets []Sheet, ops []SheetOp) ([]Sheet, error) {
	out := cloneSheets(sheets)
	for i, op := range ops {
		var err error
		out, err = applyOneOp(out, op)
		if err != nil {
			return nil, apperr.Invalid(fmt.Sprintf("ops[%d]", i), "%s", err.Error())
		}
	}
	return out, nil
}

func applyOneOp(sheets []Sheet, op SheetOp) ([]Sheet, error) {
	findIdx := func(name string) int {
		if name == "" && len(sheets) > 0 {
			return 0
		}
		for i, s := range sheets {
			if strings.EqualFold(s.Name, name) || s.ID == name {
				return i
			}
		}
		return -1
	}

	switch strings.ToLower(strings.TrimSpace(op.Op)) {
	case "set_cell":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		ref, ok := NormalizeCellRef(op.Cell)
		if !ok {
			return nil, fmt.Errorf("invalid cell reference %q", op.Cell)
		}
		if sheets[idx].Cells == nil {
			sheets[idx].Cells = make(map[string]Cell)
		}
		existing := sheets[idx].Cells[ref]
		cell := Cell{Raw: op.Raw, Format: existing.Format}
		if op.Format != nil {
			cp := *op.Format
			cell.Format = &cp
		}
		if cell.Raw == "" && cell.Format == nil {
			delete(sheets[idx].Cells, ref)
		} else {
			sheets[idx].Cells[ref] = cell
		}
		return sheets, nil

	case "clear_cell":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		ref, ok := NormalizeCellRef(op.Cell)
		if !ok {
			return nil, fmt.Errorf("invalid cell reference %q", op.Cell)
		}
		delete(sheets[idx].Cells, ref)
		return sheets, nil

	case "set_format":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		ref, ok := NormalizeCellRef(op.Cell)
		if !ok {
			return nil, fmt.Errorf("invalid cell reference %q", op.Cell)
		}
		if sheets[idx].Cells == nil {
			sheets[idx].Cells = make(map[string]Cell)
		}
		cell := sheets[idx].Cells[ref]
		if op.Format == nil {
			cell.Format = nil
		} else {
			cp := *op.Format
			cell.Format = &cp
		}
		if cell.Raw == "" && cell.Format == nil {
			delete(sheets[idx].Cells, ref)
		} else {
			sheets[idx].Cells[ref] = cell
		}
		return sheets, nil

	case "add_sheet":
		name := strings.TrimSpace(op.Name)
		if name == "" {
			name = strings.TrimSpace(op.Sheet)
		}
		if name == "" {
			return nil, fmt.Errorf("sheet name is required")
		}
		for _, s := range sheets {
			if strings.EqualFold(s.Name, name) {
				return nil, fmt.Errorf("sheet %q already exists", name)
			}
		}
		sheets = append(sheets, Sheet{
			ID:           newSheetID(name),
			Name:         name,
			Cells:        make(map[string]Cell),
			ColumnWidths: make(map[string]int),
		})
		return sheets, nil

	case "rename_sheet":
		target := op.Sheet
		if target == "" {
			target = op.Name
		}
		idx := findIdx(target)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", target)
		}
		newName := strings.TrimSpace(op.NewName)
		if newName == "" {
			return nil, fmt.Errorf("new_name is required")
		}
		for i, s := range sheets {
			if i != idx && strings.EqualFold(s.Name, newName) {
				return nil, fmt.Errorf("sheet %q already exists", newName)
			}
		}
		sheets[idx].Name = newName
		return sheets, nil

	case "delete_sheet":
		target := op.Sheet
		if target == "" {
			target = op.Name
		}
		idx := findIdx(target)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", target)
		}
		if len(sheets) <= 1 {
			return nil, fmt.Errorf("cannot delete the last sheet in a workbook")
		}
		sheets = append(sheets[:idx], sheets[idx+1:]...)
		return sheets, nil

	case "insert_rows":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		if op.Row < 1 {
			return nil, fmt.Errorf("row must be >= 1")
		}
		count := op.Count
		if count <= 0 {
			count = 1
		}
		nextCells := make(map[string]Cell, len(sheets[idx].Cells))
		for ref, cell := range sheets[idx].Cells {
			c, r, ok := ParseCellRef(ref)
			if !ok {
				continue
			}
			if r >= op.Row {
				r += count
			}
			nextCells[FormatCellRef(c, r)] = cell
		}
		sheets[idx].Cells = nextCells
		return sheets, nil

	case "delete_rows":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		if op.Row < 1 {
			return nil, fmt.Errorf("row must be >= 1")
		}
		count := op.Count
		if count <= 0 {
			count = 1
		}
		nextCells := make(map[string]Cell, len(sheets[idx].Cells))
		for ref, cell := range sheets[idx].Cells {
			c, r, ok := ParseCellRef(ref)
			if !ok {
				continue
			}
			if r >= op.Row && r < op.Row+count {
				continue
			}
			if r >= op.Row+count {
				r -= count
			}
			nextCells[FormatCellRef(c, r)] = cell
		}
		sheets[idx].Cells = nextCells
		return sheets, nil

	case "set_column_width":
		idx := findIdx(op.Sheet)
		if idx < 0 {
			return nil, fmt.Errorf("sheet %q not found", op.Sheet)
		}
		col := strings.ToUpper(strings.TrimSpace(op.Column))
		if _, ok := ColToIndex(col); !ok {
			return nil, fmt.Errorf("invalid column %q", op.Column)
		}
		if op.Width < 20 || op.Width > 2000 {
			return nil, fmt.Errorf("width must be between 20 and 2000")
		}
		if sheets[idx].ColumnWidths == nil {
			sheets[idx].ColumnWidths = make(map[string]int)
		}
		sheets[idx].ColumnWidths[col] = op.Width
		return sheets, nil

	case "import_csv":
		name := strings.TrimSpace(op.Sheet)
		if name == "" {
			name = strings.TrimSpace(op.Name)
		}
		if name == "" {
			name = "Imported"
		}
		imported, err := ImportCSV(name, op.CSV)
		if err != nil {
			return nil, err
		}
		idx := -1
		for i, s := range sheets {
			if strings.EqualFold(s.Name, name) {
				idx = i
				break
			}
		}
		if idx >= 0 {
			imported.ID = sheets[idx].ID
			imported.Name = sheets[idx].Name
			sheets[idx] = imported
		} else {
			sheets = append(sheets, imported)
		}
		return sheets, nil

	default:
		return nil, fmt.Errorf("unsupported op %q", op.Op)
	}
}

// ComputeCellDiffs computes cell-level diffs (raw and evaluated display) between two sheet states.
func ComputeCellDiffs(before, after []Sheet) []CellDiff {
	evBefore := EvaluateWorkbook(before)
	evAfter := EvaluateWorkbook(after)

	beforeByName := make(map[string]EvaluatedSheet, len(evBefore.Sheets))
	for _, s := range evBefore.Sheets {
		beforeByName[strings.ToLower(s.Name)] = s
	}
	afterByName := make(map[string]EvaluatedSheet, len(evAfter.Sheets))
	for _, s := range evAfter.Sheets {
		afterByName[strings.ToLower(s.Name)] = s
	}

	seenSheet := make(map[string]bool)
	var sheetOrder []string
	for _, s := range evAfter.Sheets {
		k := strings.ToLower(s.Name)
		if !seenSheet[k] {
			seenSheet[k] = true
			sheetOrder = append(sheetOrder, k)
		}
	}
	for _, s := range evBefore.Sheets {
		k := strings.ToLower(s.Name)
		if !seenSheet[k] {
			seenSheet[k] = true
			sheetOrder = append(sheetOrder, k)
		}
	}

	var diffs []CellDiff
	for _, sk := range sheetOrder {
		bs, hasB := beforeByName[sk]
		as, hasA := afterByName[sk]
		displayName := as.Name
		if displayName == "" {
			displayName = bs.Name
		}
		refSet := make(map[string]struct{})
		if hasB {
			for ref := range bs.Cells {
				refSet[ref] = struct{}{}
			}
		}
		if hasA {
			for ref := range as.Cells {
				refSet[ref] = struct{}{}
			}
		}
		refs := make([]string, 0, len(refSet))
		for ref := range refSet {
			refs = append(refs, ref)
		}
		sort.Strings(refs)

		for _, ref := range refs {
			bc, inB := bs.Cells[ref]
			ac, inA := as.Cells[ref]
			switch {
			case !inB && inA:
				diffs = append(diffs, CellDiff{
					Sheet:      displayName,
					Cell:       ref,
					NewRaw:     ac.Raw,
					NewDisplay: ac.Display,
					Kind:       "added",
				})
			case inB && !inA:
				diffs = append(diffs, CellDiff{
					Sheet:      displayName,
					Cell:       ref,
					OldRaw:     bc.Raw,
					OldDisplay: bc.Display,
					Kind:       "removed",
				})
			case bc.Raw != ac.Raw || bc.Display != ac.Display:
				diffs = append(diffs, CellDiff{
					Sheet:      displayName,
					Cell:       ref,
					OldRaw:     bc.Raw,
					NewRaw:     ac.Raw,
					OldDisplay: bc.Display,
					NewDisplay: ac.Display,
					Kind:       "modified",
				})
			}
		}
	}
	return diffs
}

func cloneSheets(sheets []Sheet) []Sheet {
	out := make([]Sheet, len(sheets))
	for i, s := range sheets {
		cp := Sheet{
			ID:           s.ID,
			Name:         s.Name,
			Cells:        make(map[string]Cell, len(s.Cells)),
			ColumnWidths: cloneIntMap(s.ColumnWidths),
			FrozenRows:   s.FrozenRows,
			FrozenCols:   s.FrozenCols,
		}
		for k, c := range s.Cells {
			nc := Cell{Raw: c.Raw}
			if c.Format != nil {
				fc := *c.Format
				if c.Format.Decimals != nil {
					d := *c.Format.Decimals
					fc.Decimals = &d
				}
				nc.Format = &fc
			}
			cp.Cells[k] = nc
		}
		out[i] = cp
	}
	return out
}

func normalizeSheets(sheets []Sheet) ([]Sheet, error) {
	if len(sheets) == 0 {
		return []Sheet{{
			ID:           newSheetID("Sheet1"),
			Name:         "Sheet1",
			Cells:        map[string]Cell{},
			ColumnWidths: map[string]int{},
		}}, nil
	}
	seen := make(map[string]bool, len(sheets))
	out := make([]Sheet, 0, len(sheets))
	for i, s := range sheets {
		name := strings.TrimSpace(s.Name)
		if name == "" {
			name = fmt.Sprintf("Sheet%d", i+1)
		}
		lower := strings.ToLower(name)
		if seen[lower] {
			return nil, apperr.Invalid("sheets", "duplicate sheet name %q", name)
		}
		seen[lower] = true
		id := strings.TrimSpace(s.ID)
		if id == "" {
			id = newSheetID(name)
		}
		cells := make(map[string]Cell, len(s.Cells))
		for k, c := range s.Cells {
			nk, ok := NormalizeCellRef(k)
			if !ok {
				return nil, apperr.Invalid("sheets", "invalid cell ref %q in sheet %q", k, name)
			}
			cells[nk] = c
		}
		out = append(out, Sheet{
			ID:           id,
			Name:         name,
			Cells:        cells,
			ColumnWidths: cloneIntMap(s.ColumnWidths),
			FrozenRows:   s.FrozenRows,
			FrozenCols:   s.FrozenCols,
		})
	}
	return out, nil
}

// --- Database Methods ---

// ListWorkbooks lists workbooks owned by the user in the workspace.
func (s *Service) ListWorkbooks(ctx context.Context, workspaceID, userID uuid.UUID, filter ListWorkbooksFilter) ([]WorkbookSummary, error) {
	limit := filter.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}

	args := []any{workspaceID, userID}
	where := []string{"workspace_id = $1", "user_id = $2"}
	if filter.SpaceID != nil {
		args = append(args, *filter.SpaceID)
		where = append(where, fmt.Sprintf("space_id = $%d", len(args)))
	}
	if q := strings.TrimSpace(filter.Query); q != "" {
		args = append(args, "%"+q+"%")
		where = append(where, fmt.Sprintf("(title ILIKE $%d OR description ILIKE $%d)", len(args), len(args)))
	}
	args = append(args, limit)
	sqlQuery := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, space_id, title, description, sheets_json, version, created_at, updated_at
		FROM sheet_workbooks
		WHERE %s
		ORDER BY updated_at DESC
		LIMIT $%d
	`, strings.Join(where, " AND "), len(args))

	rows, err := s.Pool.Query(ctx, sqlQuery, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := make([]WorkbookSummary, 0)
	for rows.Next() {
		var (
			item      WorkbookSummary
			sheetsRaw []byte
		)
		if err := rows.Scan(
			&item.ID, &item.WorkspaceID, &item.UserID, &item.SpaceID,
			&item.Title, &item.Description, &sheetsRaw, &item.Version,
			&item.CreatedAt, &item.UpdatedAt,
		); err != nil {
			return nil, err
		}
		var sh []Sheet
		_ = json.Unmarshal(sheetsRaw, &sh)
		item.SheetCount = len(sh)
		item.SheetNames = make([]string, 0, len(sh))
		for _, sheet := range sh {
			item.SheetNames = append(item.SheetNames, sheet.Name)
		}
		out = append(out, item)
	}
	return out, rows.Err()
}

// CreateWorkbook creates a new workbook with optional starter sheets or a default Sheet1.
func (s *Service) CreateWorkbook(ctx context.Context, workspaceID, userID uuid.UUID, in CreateWorkbookInput) (WorkbookDetail, error) {
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return WorkbookDetail{}, apperr.Invalid("title", "must not be empty")
	}
	sheets, err := normalizeSheets(in.Sheets)
	if err != nil {
		return WorkbookDetail{}, err
	}
	sheetsJSON, err := json.Marshal(sheets)
	if err != nil {
		return WorkbookDetail{}, err
	}

	var wb Workbook
	var rawJSON []byte
	err = s.Pool.QueryRow(ctx, `
		INSERT INTO sheet_workbooks (workspace_id, user_id, space_id, title, description, sheets_json)
		VALUES ($1, $2, $3, $4, $5, $6)
		RETURNING id, workspace_id, user_id, space_id, title, description, sheets_json, version, created_at, updated_at
	`, workspaceID, userID, in.SpaceID, title, strings.TrimSpace(in.Description), sheetsJSON).Scan(
		&wb.ID, &wb.WorkspaceID, &wb.UserID, &wb.SpaceID,
		&wb.Title, &wb.Description, &rawJSON, &wb.Version,
		&wb.CreatedAt, &wb.UpdatedAt,
	)
	if err != nil {
		return WorkbookDetail{}, err
	}
	if err := json.Unmarshal(rawJSON, &wb.Sheets); err != nil {
		return WorkbookDetail{}, err
	}
	return WorkbookDetail{
		Workbook:  wb,
		Evaluated: EvaluateWorkbook(wb.Sheets),
		Proposals: []Proposal{},
	}, nil
}

// GetWorkbook fetches a workbook, evaluates all formulas, and includes pending proposals with diffs.
func (s *Service) GetWorkbook(ctx context.Context, workspaceID, userID, id uuid.UUID) (WorkbookDetail, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, id, false)
	if err != nil {
		return WorkbookDetail{}, err
	}
	props, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return WorkbookDetail{}, err
	}
	return WorkbookDetail{
		Workbook:  wb,
		Evaluated: EvaluateWorkbook(wb.Sheets),
		Proposals: props,
	}, nil
}

// UpdateWorkbookMeta updates title, description, or space_id.
func (s *Service) UpdateWorkbookMeta(ctx context.Context, workspaceID, userID, id uuid.UUID, in UpdateWorkbookMetaInput) (WorkbookDetail, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, id, false)
	if err != nil {
		return WorkbookDetail{}, err
	}
	if in.Title != nil {
		t := strings.TrimSpace(*in.Title)
		if t == "" {
			return WorkbookDetail{}, apperr.Invalid("title", "must not be empty")
		}
		wb.Title = t
	}
	if in.Description != nil {
		wb.Description = strings.TrimSpace(*in.Description)
	}
	if in.ClearSpace {
		wb.SpaceID = nil
	} else if in.SpaceID != nil {
		wb.SpaceID = in.SpaceID
	}

	err = s.Pool.QueryRow(ctx, `
		UPDATE sheet_workbooks
		SET title = $1, description = $2, space_id = $3, updated_at = now()
		WHERE id = $4 AND workspace_id = $5 AND user_id = $6
		RETURNING updated_at
	`, wb.Title, wb.Description, wb.SpaceID, id, workspaceID, userID).Scan(&wb.UpdatedAt)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return WorkbookDetail{}, apperr.ErrNotFound
		}
		return WorkbookDetail{}, err
	}
	props, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return WorkbookDetail{}, err
	}
	return WorkbookDetail{
		Workbook:  wb,
		Evaluated: EvaluateWorkbook(wb.Sheets),
		Proposals: props,
	}, nil
}

// DeleteWorkbook deletes a workbook and cascades its proposals.
func (s *Service) DeleteWorkbook(ctx context.Context, workspaceID, userID, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM sheet_workbooks
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
	`, id, workspaceID, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// MutateWorkbook applies SheetOps atomically with optional optimistic version checking.
func (s *Service) MutateWorkbook(ctx context.Context, workspaceID, userID, id uuid.UUID, in MutateWorkbookInput) (WorkbookDetail, error) {
	if len(in.Ops) == 0 {
		return WorkbookDetail{}, apperr.Invalid("ops", "must contain at least one operation")
	}
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return WorkbookDetail{}, err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	wb, err := s.loadWorkbook(ctx, tx, workspaceID, userID, id, true)
	if err != nil {
		return WorkbookDetail{}, err
	}
	if in.BaseVersion > 0 && wb.Version != in.BaseVersion {
		return WorkbookDetail{}, apperr.ConflictField("base_version", "workbook version mismatch: expected %d, current %d", in.BaseVersion, wb.Version)
	}
	nextSheets, err := ApplyOps(wb.Sheets, in.Ops)
	if err != nil {
		return WorkbookDetail{}, err
	}
	sheetsJSON, err := json.Marshal(nextSheets)
	if err != nil {
		return WorkbookDetail{}, err
	}

	err = tx.QueryRow(ctx, `
		UPDATE sheet_workbooks
		SET sheets_json = $1, version = version + 1, updated_at = now()
		WHERE id = $2 AND workspace_id = $3 AND user_id = $4
		RETURNING version, updated_at
	`, sheetsJSON, id, workspaceID, userID).Scan(&wb.Version, &wb.UpdatedAt)
	if err != nil {
		return WorkbookDetail{}, err
	}
	wb.Sheets = nextSheets

	if err := tx.Commit(ctx); err != nil {
		return WorkbookDetail{}, err
	}

	props, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return WorkbookDetail{}, err
	}
	return WorkbookDetail{
		Workbook:  wb,
		Evaluated: EvaluateWorkbook(wb.Sheets),
		Proposals: props,
	}, nil
}

// ImportCSVIntoWorkbook imports CSV content into a named sheet of a workbook.
func (s *Service) ImportCSVIntoWorkbook(ctx context.Context, workspaceID, userID, id uuid.UUID, in ImportCSVInput) (WorkbookDetail, error) {
	name := strings.TrimSpace(in.SheetName)
	if name == "" {
		name = "Imported"
	}
	return s.MutateWorkbook(ctx, workspaceID, userID, id, MutateWorkbookInput{
		BaseVersion: in.BaseVersion,
		Ops: []SheetOp{{
			Op:    "import_csv",
			Sheet: name,
			CSV:   in.CSV,
		}},
	})
}

// ExportSheetCSV evaluates the workbook and exports the requested sheet (or first sheet) as CSV.
func (s *Service) ExportSheetCSV(ctx context.Context, workspaceID, userID, id uuid.UUID, sheetName string) (string, string, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, id, false)
	if err != nil {
		return "", "", err
	}
	ev := EvaluateWorkbook(wb.Sheets)
	if len(ev.Sheets) == 0 {
		return "sheet.csv", "", nil
	}
	target := ev.Sheets[0]
	if strings.TrimSpace(sheetName) != "" {
		found := false
		for _, es := range ev.Sheets {
			if strings.EqualFold(es.Name, sheetName) || es.ID == sheetName {
				target = es
				found = true
				break
			}
		}
		if !found {
			return "", "", apperr.Invalid("sheet", "sheet %q not found", sheetName)
		}
	}
	csvText, err := ExportCSV(target)
	if err != nil {
		return "", "", err
	}
	safeName := sanitizeFilename(wb.Title + "-" + target.Name)
	if safeName == "" {
		safeName = "sheet"
	}
	return safeName + ".csv", csvText, nil
}

// CreateProposal stages a set of ops as a pending proposal and computes a cell-level diff preview.
func (s *Service) CreateProposal(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in CreateProposalInput) (Proposal, error) {
	if len(in.Ops) == 0 {
		return Proposal{}, apperr.Invalid("ops", "must contain at least one operation")
	}
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return Proposal{}, err
	}
	nextSheets, err := ApplyOps(wb.Sheets, in.Ops)
	if err != nil {
		return Proposal{}, err
	}
	diffs := ComputeCellDiffs(wb.Sheets, nextSheets)
	opsJSON, err := json.Marshal(in.Ops)
	if err != nil {
		return Proposal{}, err
	}

	var prop Proposal
	var rawOps []byte
	err = s.Pool.QueryRow(ctx, `
		INSERT INTO sheet_proposals (workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version)
		VALUES ($1, $2, $3, $4, $5, $6, $7, 'pending', $8)
		RETURNING id, workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version, created_at, decided_at
	`, workspaceID, workbookID, userID, in.SessionID, in.PersonaID, strings.TrimSpace(in.Summary), opsJSON, wb.Version).Scan(
		&prop.ID, &prop.WorkspaceID, &prop.WorkbookID, &prop.UserID,
		&prop.SessionID, &prop.PersonaID, &prop.Summary, &rawOps,
		&prop.Status, &prop.BaseVersion, &prop.CreatedAt, &prop.DecidedAt,
	)
	if err != nil {
		return Proposal{}, err
	}
	if err := json.Unmarshal(rawOps, &prop.Ops); err != nil {
		return Proposal{}, err
	}
	prop.Diff = diffs
	return prop, nil
}

// ListProposals lists proposals for a workbook, optionally filtered by status.
func (s *Service) ListProposals(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, status string) ([]Proposal, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return nil, err
	}
	return s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, status)
}

// ApplyProposal applies a pending proposal inside a transaction, bumping workbook version and marking the proposal applied.
func (s *Service) ApplyProposal(ctx context.Context, workspaceID, userID, workbookID, proposalID uuid.UUID) (ApplyProposalResult, error) {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return ApplyProposalResult{}, err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	wb, err := s.loadWorkbook(ctx, tx, workspaceID, userID, workbookID, true)
	if err != nil {
		return ApplyProposalResult{}, err
	}

	var prop Proposal
	var rawOps []byte
	err = tx.QueryRow(ctx, `
		SELECT id, workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version, created_at, decided_at
		FROM sheet_proposals
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
		FOR UPDATE
	`, proposalID, workbookID, workspaceID, userID).Scan(
		&prop.ID, &prop.WorkspaceID, &prop.WorkbookID, &prop.UserID,
		&prop.SessionID, &prop.PersonaID, &prop.Summary, &rawOps,
		&prop.Status, &prop.BaseVersion, &prop.CreatedAt, &prop.DecidedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return ApplyProposalResult{}, apperr.ErrNotFound
		}
		return ApplyProposalResult{}, err
	}
	if err := json.Unmarshal(rawOps, &prop.Ops); err != nil {
		return ApplyProposalResult{}, err
	}
	if prop.Status != "pending" {
		return ApplyProposalResult{}, apperr.Conflict("proposal is already %s", prop.Status)
	}

	nextSheets, err := ApplyOps(wb.Sheets, prop.Ops)
	if err != nil {
		return ApplyProposalResult{}, err
	}
	diffs := ComputeCellDiffs(wb.Sheets, nextSheets)
	sheetsJSON, err := json.Marshal(nextSheets)
	if err != nil {
		return ApplyProposalResult{}, err
	}

	err = tx.QueryRow(ctx, `
		UPDATE sheet_workbooks
		SET sheets_json = $1, version = version + 1, updated_at = now()
		WHERE id = $2 AND workspace_id = $3 AND user_id = $4
		RETURNING version, updated_at
	`, sheetsJSON, workbookID, workspaceID, userID).Scan(&wb.Version, &wb.UpdatedAt)
	if err != nil {
		return ApplyProposalResult{}, err
	}
	wb.Sheets = nextSheets

	var decided time.Time
	err = tx.QueryRow(ctx, `
		UPDATE sheet_proposals
		SET status = 'applied', decided_at = now()
		WHERE id = $1
		RETURNING decided_at
	`, proposalID).Scan(&decided)
	if err != nil {
		return ApplyProposalResult{}, err
	}
	prop.Status = "applied"
	prop.DecidedAt = &decided
	prop.Diff = diffs

	if err := tx.Commit(ctx); err != nil {
		return ApplyProposalResult{}, err
	}

	remaining, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return ApplyProposalResult{}, err
	}
	return ApplyProposalResult{
		Workbook: WorkbookDetail{
			Workbook:  wb,
			Evaluated: EvaluateWorkbook(wb.Sheets),
			Proposals: remaining,
		},
		Proposal: prop,
	}, nil
}

// RejectProposal marks a pending proposal as rejected.
func (s *Service) RejectProposal(ctx context.Context, workspaceID, userID, workbookID, proposalID uuid.UUID) (Proposal, error) {
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return Proposal{}, err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	var prop Proposal
	var rawOps []byte
	err = tx.QueryRow(ctx, `
		SELECT id, workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version, created_at, decided_at
		FROM sheet_proposals
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
		FOR UPDATE
	`, proposalID, workbookID, workspaceID, userID).Scan(
		&prop.ID, &prop.WorkspaceID, &prop.WorkbookID, &prop.UserID,
		&prop.SessionID, &prop.PersonaID, &prop.Summary, &rawOps,
		&prop.Status, &prop.BaseVersion, &prop.CreatedAt, &prop.DecidedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return Proposal{}, apperr.ErrNotFound
		}
		return Proposal{}, err
	}
	if err := json.Unmarshal(rawOps, &prop.Ops); err != nil {
		return Proposal{}, err
	}
	if prop.Status != "pending" {
		return Proposal{}, apperr.Conflict("proposal is already %s", prop.Status)
	}

	var decided time.Time
	err = tx.QueryRow(ctx, `
		UPDATE sheet_proposals
		SET status = 'rejected', decided_at = now()
		WHERE id = $1
		RETURNING decided_at
	`, proposalID).Scan(&decided)
	if err != nil {
		return Proposal{}, err
	}
	prop.Status = "rejected"
	prop.DecidedAt = &decided

	if err := tx.Commit(ctx); err != nil {
		return Proposal{}, err
	}
	return prop, nil
}

// EvaluateFormula evaluates a formula expression against a stored workbook without mutating it.
func (s *Service) EvaluateFormula(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, sheetName, formula string) (EvaluatedCell, error) {
	if strings.TrimSpace(formula) == "" {
		return EvaluatedCell{}, apperr.Invalid("formula", "must not be empty")
	}
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return EvaluatedCell{}, err
	}
	return EvaluateFormula(wb.Sheets, sheetName, formula), nil
}

// --- Internal DB Helpers ---

type querier interface {
	QueryRow(ctx context.Context, sql string, args ...any) pgx.Row
}

func (s *Service) loadWorkbook(ctx context.Context, q querier, workspaceID, userID, id uuid.UUID, forUpdate bool) (Workbook, error) {
	query := `
		SELECT id, workspace_id, user_id, space_id, title, description, sheets_json, version, created_at, updated_at
		FROM sheet_workbooks
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
	`
	if forUpdate {
		query += " FOR UPDATE"
	}
	var wb Workbook
	var rawJSON []byte
	err := q.QueryRow(ctx, query, id, workspaceID, userID).Scan(
		&wb.ID, &wb.WorkspaceID, &wb.UserID, &wb.SpaceID,
		&wb.Title, &wb.Description, &rawJSON, &wb.Version,
		&wb.CreatedAt, &wb.UpdatedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return Workbook{}, apperr.ErrNotFound
		}
		return Workbook{}, err
	}
	if err := json.Unmarshal(rawJSON, &wb.Sheets); err != nil {
		return Workbook{}, err
	}
	return wb, nil
}

func (s *Service) listProposalsForWorkbook(ctx context.Context, workspaceID, userID uuid.UUID, wb Workbook, status string) ([]Proposal, error) {
	args := []any{wb.ID, workspaceID, userID}
	where := []string{"workbook_id = $1", "workspace_id = $2", "user_id = $3"}
	if st := strings.TrimSpace(status); st != "" {
		if st != "pending" && st != "applied" && st != "rejected" {
			return nil, apperr.Invalid("status", "must be pending, applied, or rejected")
		}
		args = append(args, st)
		where = append(where, fmt.Sprintf("status = $%d", len(args)))
	}
	query := fmt.Sprintf(`
		SELECT id, workspace_id, workbook_id, user_id, session_id, persona_id, summary, ops_json, status, base_version, created_at, decided_at
		FROM sheet_proposals
		WHERE %s
		ORDER BY created_at DESC
	`, strings.Join(where, " AND "))

	rows, err := s.Pool.Query(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := make([]Proposal, 0)
	for rows.Next() {
		var p Proposal
		var rawOps []byte
		if err := rows.Scan(
			&p.ID, &p.WorkspaceID, &p.WorkbookID, &p.UserID,
			&p.SessionID, &p.PersonaID, &p.Summary, &rawOps,
			&p.Status, &p.BaseVersion, &p.CreatedAt, &p.DecidedAt,
		); err != nil {
			return nil, err
		}
		_ = json.Unmarshal(rawOps, &p.Ops)
		if p.Status == "pending" {
			if nextSheets, err := ApplyOps(wb.Sheets, p.Ops); err == nil {
				p.Diff = ComputeCellDiffs(wb.Sheets, nextSheets)
			}
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

func sanitizeFilename(name string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(strings.TrimSpace(name)) {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || r == '-' || r == '_' {
			b.WriteRune(r)
		} else if r == ' ' && b.Len() > 0 && b.String()[b.Len()-1] != '-' {
			b.WriteByte('-')
		}
	}
	return strings.Trim(b.String(), "-")
}
