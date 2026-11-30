package sheets

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// BaseBinding links a worksheet tab to a live Knowledge Base query with optional
// two-way frontmatter writeback.
type BaseBinding struct {
	ID           uuid.UUID       `json:"id"`
	WorkspaceID  uuid.UUID       `json:"workspace_id"`
	UserID       uuid.UUID       `json:"user_id"`
	WorkbookID   uuid.UUID       `json:"workbook_id"`
	SheetName    string          `json:"sheet_name"`
	BaseID       *uuid.UUID      `json:"base_id,omitempty"`
	BaseName     string          `json:"base_name"`
	QueryJSON    json.RawMessage `json:"query_json"`
	Columns      []string        `json:"columns"`
	TwoWay       bool            `json:"two_way"`
	LastSyncedAt *time.Time      `json:"last_synced_at,omitempty"`
	CreatedAt    time.Time       `json:"created_at"`
	UpdatedAt    time.Time       `json:"updated_at"`
}

// BindBaseInput binds a worksheet tab to a Knowledge Base (by ID, name, =BASE("Name"),
// or inline BaseSpec JSON).
type BindBaseInput struct {
	SheetName string          `json:"sheet_name"`
	BaseID    *uuid.UUID      `json:"base_id,omitempty"`
	BaseName  string          `json:"base_name,omitempty"`
	QueryJSON json.RawMessage `json:"query_json,omitempty"`
	Columns   []string        `json:"columns,omitempty"`
	TwoWay    *bool           `json:"two_way,omitempty"`
}

// BindBaseResult combines the updated workbook detail, binding metadata, and synced row count.
type BindBaseResult struct {
	Workbook   WorkbookDetail `json:"workbook"`
	Binding    BaseBinding    `json:"binding"`
	RowsSynced int            `json:"rows_synced"`
}

// BaseCellEdit describes a cell edit on a Base-bound sheet to write back to Knowledge frontmatter.
type BaseCellEdit struct {
	Cell      string `json:"cell,omitempty"`
	Row       int    `json:"row,omitempty"`
	Column    string `json:"column,omitempty"`
	Value     any    `json:"value"`
	AsPersona bool   `json:"as_persona,omitempty"`
}

// BaseCellEditResult reports the outcome of a single 2-way writeback edit.
type BaseCellEditResult struct {
	Cell     string `json:"cell"`
	PagePath string `json:"page_path,omitempty"`
	Property string `json:"property,omitempty"`
	Status   string `json:"status"` // applied|suggested|paused|refused
	Reason   string `json:"reason,omitempty"`
}

// PushBaseEditsResult summarizes a batch of 2-way writeback edits.
type PushBaseEditsResult struct {
	BindingID uuid.UUID            `json:"binding_id"`
	SheetName string               `json:"sheet_name"`
	Results   []BaseCellEditResult `json:"results"`
	Applied   int                  `json:"applied"`
	Suggested int                  `json:"suggested"`
	Paused    int                  `json:"paused"`
	Refused   int                  `json:"refused"`
}

// SheetRangeCell is a compact evaluated cell for embedded Knowledge sheet-range blocks.
type SheetRangeCell struct {
	Ref     string      `json:"ref"`
	Raw     string      `json:"raw"`
	Value   any         `json:"value"`
	Display string      `json:"display"`
	Error   string      `json:"error,omitempty"`
	Format  *CellFormat `json:"format,omitempty"`
}

// SheetRangeResult is the evaluated grid slice returned for ```sheet-range embeds.
type SheetRangeResult struct {
	WorkbookID    uuid.UUID          `json:"workbook_id"`
	WorkbookTitle string             `json:"workbook_title"`
	SheetName     string             `json:"sheet_name"`
	Range         string             `json:"range"`
	Headers       []string           `json:"headers"`
	Rows          [][]SheetRangeCell `json:"rows"`
	RowCount      int                `json:"row_count"`
	ColCount      int                `json:"col_count"`
}

var baseFormulaRe = regexp.MustCompile(`(?i)^\s*=\s*BASE\s*\(\s*["']([^"']+)["']\s*\)\s*$`)

// ParseBaseFormula extracts the base name from a `=BASE("Name")` or `=BASE('Name')` expression.
func ParseBaseFormula(raw string) (string, bool) {
	m := baseFormulaRe.FindStringSubmatch(strings.TrimSpace(raw))
	if len(m) != 2 {
		return "", false
	}
	name := strings.TrimSpace(m[1])
	return name, name != ""
}

// BindBase creates or updates a live Knowledge Base binding for a worksheet tab and
// immediately syncs rows into the sheet.
func (s *Service) BindBase(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in BindBaseInput) (BindBaseResult, error) {
	if s.Wiki == nil {
		return BindBaseResult{}, apperr.Conflict("Knowledge service is not configured")
	}
	if _, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false); err != nil {
		return BindBaseResult{}, err
	}

	rawName := strings.TrimSpace(in.BaseName)
	if parsed, ok := ParseBaseFormula(rawName); ok {
		rawName = parsed
	}

	var (
		resolvedBase *wiki.KnowledgeBase
		baseID       *uuid.UUID
		baseName     = rawName
		queryJSON    = in.QueryJSON
	)

	if in.BaseID != nil && *in.BaseID != uuid.Nil {
		b, err := s.Wiki.GetBase(ctx, workspaceID, *in.BaseID)
		if err != nil {
			return BindBaseResult{}, err
		}
		resolvedBase = &b
		id := b.ID
		baseID = &id
		baseName = b.Name
	} else if rawName != "" {
		b, err := s.Wiki.GetBaseByName(ctx, workspaceID, rawName)
		if err != nil {
			if !errors.Is(err, apperr.ErrNotFound) || len(strings.TrimSpace(string(queryJSON))) == 0 {
				return BindBaseResult{}, err
			}
		} else {
			resolvedBase = &b
			id := b.ID
			baseID = &id
			baseName = b.Name
		}
	}

	if resolvedBase == nil && len(strings.TrimSpace(string(queryJSON))) == 0 {
		return BindBaseResult{}, apperr.Invalid("base_name", "provide base_id, base_name (or =BASE(\"Name\")), or query_json")
	}

	if len(strings.TrimSpace(string(queryJSON))) == 0 {
		if resolvedBase != nil {
			b, err := json.Marshal(resolvedBase.Spec)
			if err != nil {
				return BindBaseResult{}, err
			}
			queryJSON = b
		} else {
			queryJSON = json.RawMessage(`{}`)
		}
	} else {
		// Validate inline BaseSpec JSON.
		if _, err := wiki.ParseBaseSpec(string(queryJSON)); err != nil {
			return BindBaseResult{}, err
		}
	}

	sheetName := strings.TrimSpace(in.SheetName)
	if sheetName == "" {
		if baseName != "" {
			sheetName = baseName
		} else {
			sheetName = "Base"
		}
	}

	twoWay := true
	if in.TwoWay != nil {
		twoWay = *in.TwoWay
	}

	cols := cleanColumnList(in.Columns)
	colsJSON, err := json.Marshal(cols)
	if err != nil {
		return BindBaseResult{}, err
	}

	var bindingID uuid.UUID
	err = s.Pool.QueryRow(ctx, `
		INSERT INTO sheet_base_bindings (
			workspace_id, user_id, workbook_id, sheet_name, base_id, base_name,
			query_json, columns_json, two_way
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
		ON CONFLICT (workbook_id, sheet_name) DO UPDATE SET
			base_id      = EXCLUDED.base_id,
			base_name    = EXCLUDED.base_name,
			query_json   = EXCLUDED.query_json,
			columns_json = EXCLUDED.columns_json,
			two_way      = EXCLUDED.two_way,
			updated_at   = now()
		RETURNING id
	`, workspaceID, userID, workbookID, sheetName, baseID, baseName, queryJSON, colsJSON, twoWay).Scan(&bindingID)
	if err != nil {
		return BindBaseResult{}, err
	}

	return s.SyncBaseBinding(ctx, workspaceID, userID, workbookID, bindingID)
}

// ListBaseBindings lists all Knowledge Base bindings attached to a workbook.
func (s *Service) ListBaseBindings(ctx context.Context, workspaceID, userID, workbookID uuid.UUID) ([]BaseBinding, error) {
	if _, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false); err != nil {
		return nil, err
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, base_id, base_name,
		       query_json, columns_json, two_way, last_synced_at, created_at, updated_at
		FROM sheet_base_bindings
		WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
		ORDER BY created_at ASC
	`, workbookID, workspaceID, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := make([]BaseBinding, 0)
	for rows.Next() {
		b, err := scanBaseBinding(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, b)
	}
	return out, rows.Err()
}

// DeleteBaseBinding removes a Knowledge Base binding from a workbook without deleting sheet data.
func (s *Service) DeleteBaseBinding(ctx context.Context, workspaceID, userID, workbookID, bindingID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM sheet_base_bindings
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, bindingID, workbookID, workspaceID, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// SyncBaseBinding evaluates the bound Knowledge Base, populates the bound sheet tab
// while preserving any extra user formula columns beyond the bound columns, and updates last_synced_at.
func (s *Service) SyncBaseBinding(ctx context.Context, workspaceID, userID, workbookID, bindingID uuid.UUID) (BindBaseResult, error) {
	if s.Wiki == nil {
		return BindBaseResult{}, apperr.Conflict("Knowledge service is not configured")
	}

	binding, err := s.loadBaseBinding(ctx, workspaceID, userID, workbookID, bindingID)
	if err != nil {
		return BindBaseResult{}, err
	}

	var spec wiki.BaseSpec
	if binding.BaseID != nil {
		if kb, err := s.Wiki.GetBase(ctx, workspaceID, *binding.BaseID); err == nil {
			spec = kb.Spec
			if binding.BaseName == "" {
				binding.BaseName = kb.Name
			}
		} else if len(binding.QueryJSON) > 0 {
			spec, err = wiki.ParseBaseSpec(string(binding.QueryJSON))
			if err != nil {
				return BindBaseResult{}, err
			}
		} else {
			return BindBaseResult{}, err
		}
	} else if len(binding.QueryJSON) > 0 {
		spec, err = wiki.ParseBaseSpec(string(binding.QueryJSON))
		if err != nil {
			return BindBaseResult{}, err
		}
	}

	personCtx := pageview.Person(ctx, userID)
	res, err := wiki.EvaluateBase(personCtx, s.Wiki.Pool, store.New(s.Wiki.Pool), workspaceID, spec)
	if err != nil {
		return BindBaseResult{}, err
	}

	boundCols := buildBoundColumns(binding.Columns, res)
	boundSet := make(map[string]bool, len(boundCols))
	for _, c := range boundCols {
		boundSet[strings.ToLower(c)] = true
	}

	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return BindBaseResult{}, err
	}
	defer func() { _ = tx.Rollback(ctx) }()

	wb, err := s.loadWorkbook(ctx, tx, workspaceID, userID, workbookID, true)
	if err != nil {
		return BindBaseResult{}, err
	}

	nextSheets := cloneSheets(wb.Sheets)
	sheetIdx := -1
	for i, sh := range nextSheets {
		if strings.EqualFold(sh.Name, binding.SheetName) {
			sheetIdx = i
			break
		}
	}

	var prevSheet *Sheet
	if sheetIdx >= 0 {
		cp := nextSheets[sheetIdx]
		prevSheet = &cp
	}

	newCells := make(map[string]Cell)
	headerFmt := &CellFormat{Bold: true}

	// Write header row for bound columns.
	for colIdx, colKey := range boundCols {
		ref := FormatCellRef(colIdx+1, 1)
		newCells[ref] = Cell{Raw: colKey, Format: headerFmt}
	}

	// Write data rows for bound columns.
	for rowIdx, row := range res.Rows {
		r := rowIdx + 2
		for colIdx, colKey := range boundCols {
			raw := baseRowCellRaw(row, colKey)
			if raw == "" {
				continue
			}
			newCells[FormatCellRef(colIdx+1, r)] = Cell{Raw: raw}
		}
	}

	// Preserve any extra user columns (e.g. formula columns) from the existing sheet
	// that sit beyond the previously bound columns or have headers outside boundSet.
	if prevSheet != nil && len(prevSheet.Cells) > 0 {
		prevBoundCount := len(binding.Columns)
		if prevBoundCount == 0 {
			// Infer previously bound columns from row 1 headers that belong to boundSet.
			for ref, cell := range prevSheet.Cells {
				c, r, ok := ParseCellRef(ref)
				if ok && r == 1 && boundSet[strings.ToLower(strings.TrimSpace(cell.Raw))] && c > prevBoundCount {
					prevBoundCount = c
				}
			}
		}

		// Collect extra column indices in ascending order.
		extraColSet := make(map[int]bool)
		for ref := range prevSheet.Cells {
			c, r, ok := ParseCellRef(ref)
			if !ok {
				continue
			}
			if c > prevBoundCount {
				// Also skip if row 1 header is now part of boundSet.
				hdr := strings.ToLower(strings.TrimSpace(prevSheet.Cells[FormatCellRef(c, 1)].Raw))
				if hdr != "" && boundSet[hdr] {
					continue
				}
				extraColSet[c] = true
			} else if r == 1 {
				hdr := strings.ToLower(strings.TrimSpace(prevSheet.Cells[ref].Raw))
				if hdr != "" && !boundSet[hdr] {
					extraColSet[c] = true
				}
			}
		}

		if len(extraColSet) > 0 {
			extraCols := make([]int, 0, len(extraColSet))
			for c := range extraColSet {
				extraCols = append(extraCols, c)
			}
			// Sort ascending.
			for i := 1; i < len(extraCols); i++ {
				for j := i; j > 0 && extraCols[j] < extraCols[j-1]; j-- {
					extraCols[j], extraCols[j-1] = extraCols[j-1], extraCols[j]
				}
			}
			colMap := make(map[int]int, len(extraCols))
			for idx, oldCol := range extraCols {
				colMap[oldCol] = len(boundCols) + idx + 1
			}
			for ref, cell := range prevSheet.Cells {
				c, r, ok := ParseCellRef(ref)
				if !ok {
					continue
				}
				if newCol, ok := colMap[c]; ok {
					newCells[FormatCellRef(newCol, r)] = cell
				}
			}
		}
	}

	if sheetIdx >= 0 {
		nextSheets[sheetIdx].Cells = newCells
		if nextSheets[sheetIdx].FrozenRows == 0 {
			nextSheets[sheetIdx].FrozenRows = 1
		}
	} else {
		nextSheets = append(nextSheets, Sheet{
			ID:           newSheetID(binding.SheetName),
			Name:         binding.SheetName,
			Cells:        newCells,
			ColumnWidths: map[string]int{},
			FrozenRows:   1,
		})
	}

	sheetsJSON, err := json.Marshal(nextSheets)
	if err != nil {
		return BindBaseResult{}, err
	}
	err = tx.QueryRow(ctx, `
		UPDATE sheet_workbooks
		SET sheets_json = $1, version = version + 1, updated_at = now()
		WHERE id = $2 AND workspace_id = $3 AND user_id = $4
		RETURNING version, updated_at
	`, sheetsJSON, workbookID, workspaceID, userID).Scan(&wb.Version, &wb.UpdatedAt)
	if err != nil {
		return BindBaseResult{}, err
	}
	wb.Sheets = nextSheets

	colsJSON, err := json.Marshal(boundCols)
	if err != nil {
		return BindBaseResult{}, err
	}
	var syncedAt time.Time
	err = tx.QueryRow(ctx, `
		UPDATE sheet_base_bindings
		SET columns_json = $1, last_synced_at = now(), updated_at = now()
		WHERE id = $2 AND workbook_id = $3 AND workspace_id = $4 AND user_id = $5
		RETURNING last_synced_at, updated_at
	`, colsJSON, binding.ID, workbookID, workspaceID, userID).Scan(&syncedAt, &binding.UpdatedAt)
	if err != nil {
		return BindBaseResult{}, err
	}
	binding.Columns = boundCols
	binding.LastSyncedAt = &syncedAt

	if err := tx.Commit(ctx); err != nil {
		return BindBaseResult{}, err
	}

	props, err := s.listProposalsForWorkbook(ctx, workspaceID, userID, wb, "pending")
	if err != nil {
		return BindBaseResult{}, err
	}
	return BindBaseResult{
		Workbook: WorkbookDetail{
			Workbook:  wb,
			Evaluated: EvaluateWorkbook(wb.Sheets),
			Proposals: props,
		},
		Binding:    binding,
		RowsSynced: len(res.Rows),
	}, nil
}

// PushBaseCellEdits writes edited cells on a two-way Base-bound sheet back to the
// corresponding Knowledge page frontmatter properties, respecting Knowledge page controls.
func (s *Service) PushBaseCellEdits(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, sheetName string, edits []BaseCellEdit) (PushBaseEditsResult, error) {
	if s.Wiki == nil {
		return PushBaseEditsResult{}, apperr.Conflict("Knowledge service is not configured")
	}
	if len(edits) == 0 {
		return PushBaseEditsResult{}, apperr.Invalid("edits", "must contain at least one edit")
	}

	binding, err := s.loadBaseBindingBySheet(ctx, workspaceID, userID, workbookID, sheetName)
	if err != nil {
		return PushBaseEditsResult{}, err
	}
	if !binding.TwoWay {
		return PushBaseEditsResult{}, apperr.Conflict("two-way writeback is disabled for binding %q", binding.SheetName)
	}

	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return PushBaseEditsResult{}, err
	}
	var targetSheet *Sheet
	for i := range wb.Sheets {
		if strings.EqualFold(wb.Sheets[i].Name, binding.SheetName) {
			targetSheet = &wb.Sheets[i]
			break
		}
	}
	if targetSheet == nil {
		return PushBaseEditsResult{}, apperr.Invalid("sheet_name", "bound sheet %q not found in workbook", binding.SheetName)
	}

	// Build header index -> property key and find _page_path column.
	colHeaders := make(map[int]string)
	pathCol := 0
	for ref, cell := range targetSheet.Cells {
		c, r, ok := ParseCellRef(ref)
		if !ok || r != 1 {
			continue
		}
		h := strings.TrimSpace(cell.Raw)
		if h == "" {
			continue
		}
		colHeaders[c] = h
		if strings.EqualFold(h, "_page_path") {
			pathCol = c
		}
	}
	if pathCol == 0 {
		return PushBaseEditsResult{}, apperr.Conflict("bound sheet %q is missing the _page_path column", binding.SheetName)
	}

	readOnlyCols := map[string]bool{
		"_page_path":       true,
		"title":            true,
		"folder":           true,
		"audience":         true,
		"kind":             true,
		"word_count":       true,
		"reading_minutes":  true,
		"updated_at":       true,
		"updated_age_days": true,
		"property_count":   true,
	}

	personCtx := pageview.Person(ctx, userID)
	q := store.New(s.Wiki.Pool)
	out := PushBaseEditsResult{
		BindingID: binding.ID,
		SheetName: binding.SheetName,
		Results:   make([]BaseCellEditResult, 0, len(edits)),
	}

	for _, ed := range edits {
		col, row, cellRef, ok := resolveEditCoord(ed, colHeaders)
		if !ok {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:   ed.Cell,
				Status: "refused",
				Reason: "invalid cell or column/row coordinate",
			})
			continue
		}
		if row <= 1 {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:   cellRef,
				Status: "refused",
				Reason: "header row cannot be written back",
			})
			continue
		}
		propKey := colHeaders[col]
		if propKey == "" {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:   cellRef,
				Status: "refused",
				Reason: "column has no bound property header",
			})
			continue
		}
		if readOnlyCols[strings.ToLower(propKey)] {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:     cellRef,
				Property: propKey,
				Status:   "refused",
				Reason:   fmt.Sprintf("column %q is read-only", propKey),
			})
			continue
		}

		pagePath := strings.TrimSpace(targetSheet.Cells[FormatCellRef(pathCol, row)].Raw)
		if pagePath == "" {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:     cellRef,
				Property: propKey,
				Status:   "refused",
				Reason:   "row has no _page_path",
			})
			continue
		}

		a, _, err := wiki.OpenPage(personCtx, q, workspaceID, pagePath)
		if err != nil {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:     cellRef,
				PagePath: pagePath,
				Property: propKey,
				Status:   "refused",
				Reason:   fmt.Sprintf("cannot open page: %v", err),
			})
			continue
		}

		// Respect Knowledge page controls when edits originate from a persona/automation.
		if ed.AsPersona {
			if a.PersonaPaused {
				out.Paused++
				out.Results = append(out.Results, BaseCellEditResult{
					Cell:     cellRef,
					PagePath: pagePath,
					Property: propKey,
					Status:   "paused",
					Reason:   "persona edits are paused on this page",
				})
				continue
			}
			if !a.PersonaDirect {
				out.Suggested++
				out.Results = append(out.Results, BaseCellEditResult{
					Cell:     cellRef,
					PagePath: pagePath,
					Property: propKey,
					Status:   "suggested",
					Reason:   "page requires human review for persona edits",
				})
				continue
			}
		}

		upd := wiki.BasePropertyUpdate{PageID: a.ID}
		if ed.Value == nil || (fmt.Sprint(ed.Value) == "") {
			upd.Unset = []string{propKey}
		} else {
			upd.Set = map[string]any{propKey: coercePropertyValue(ed.Value)}
		}
		if _, err := wiki.BulkUpdateBasePropertiesAsUser(personCtx, s.Wiki, workspaceID, userID, []wiki.BasePropertyUpdate{upd}); err != nil {
			out.Refused++
			out.Results = append(out.Results, BaseCellEditResult{
				Cell:     cellRef,
				PagePath: pagePath,
				Property: propKey,
				Status:   "refused",
				Reason:   err.Error(),
			})
			continue
		}

		out.Applied++
		out.Results = append(out.Results, BaseCellEditResult{
			Cell:     cellRef,
			PagePath: pagePath,
			Property: propKey,
			Status:   "applied",
		})
	}

	return out, nil
}

// QuerySheetRange evaluates a workbook and returns a compact grid for an A1 range
// (or the full used range when rangeA1 is empty), powering Knowledge ```sheet-range embeds.
func (s *Service) QuerySheetRange(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, sheetName, rangeA1 string) (SheetRangeResult, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return SheetRangeResult{}, err
	}
	ev := EvaluateWorkbook(wb.Sheets)

	// Allow "SheetName!A1:D10" in rangeA1 if sheetName was omitted.
	rSpec := strings.TrimSpace(rangeA1)
	if idx := strings.Index(rSpec, "!"); idx > 0 {
		prefix := strings.Trim(strings.TrimSpace(rSpec[:idx]), "'\"")
		if sheetName == "" {
			sheetName = prefix
		}
		rSpec = strings.TrimSpace(rSpec[idx+1:])
	}

	target, err := findEvaluatedSheet(ev, sheetName)
	if err != nil {
		return SheetRangeResult{}, err
	}

	c1, r1, c2, r2, err := resolveRangeBounds(target, rSpec)
	if err != nil {
		return SheetRangeResult{}, err
	}
	if c1 == 0 || r1 == 0 || c2 < c1 || r2 < r1 {
		return SheetRangeResult{
			WorkbookID:    wb.ID,
			WorkbookTitle: wb.Title,
			SheetName:     target.Name,
			Range:         rSpec,
			Headers:       []string{},
			Rows:          [][]SheetRangeCell{},
		}, nil
	}

	colCount := c2 - c1 + 1
	rowCount := r2 - r1 + 1
	headers := make([]string, colCount)
	for c := c1; c <= c2; c++ {
		ref := FormatCellRef(c, r1)
		if ec, ok := target.Cells[ref]; ok && strings.TrimSpace(ec.Display) != "" {
			headers[c-c1] = ec.Display
		} else {
			headers[c-c1] = IndexToCol(c)
		}
	}

	grid := make([][]SheetRangeCell, 0, rowCount)
	for r := r1; r <= r2; r++ {
		rowCells := make([]SheetRangeCell, colCount)
		for c := c1; c <= c2; c++ {
			ref := FormatCellRef(c, r)
			if ec, ok := target.Cells[ref]; ok {
				rowCells[c-c1] = SheetRangeCell{
					Ref:     ref,
					Raw:     ec.Raw,
					Value:   ec.Value,
					Display: ec.Display,
					Error:   ec.Error,
					Format:  ec.Format,
				}
			} else {
				rowCells[c-c1] = SheetRangeCell{Ref: ref}
			}
		}
		grid = append(grid, rowCells)
	}

	return SheetRangeResult{
		WorkbookID:    wb.ID,
		WorkbookTitle: wb.Title,
		SheetName:     target.Name,
		Range:         fmt.Sprintf("%s:%s", FormatCellRef(c1, r1), FormatCellRef(c2, r2)),
		Headers:       headers,
		Rows:          grid,
		RowCount:      rowCount,
		ColCount:      colCount,
	}, nil
}

// --- Internal Binding Helpers ---

type bindingRowScanner interface {
	Scan(dest ...any) error
}

func scanBaseBinding(row bindingRowScanner) (BaseBinding, error) {
	var (
		b       BaseBinding
		rawCols []byte
	)
	if err := row.Scan(
		&b.ID, &b.WorkspaceID, &b.UserID, &b.WorkbookID, &b.SheetName,
		&b.BaseID, &b.BaseName, &b.QueryJSON, &rawCols, &b.TwoWay,
		&b.LastSyncedAt, &b.CreatedAt, &b.UpdatedAt,
	); err != nil {
		return BaseBinding{}, err
	}
	if len(rawCols) > 0 {
		_ = json.Unmarshal(rawCols, &b.Columns)
	}
	if b.Columns == nil {
		b.Columns = []string{}
	}
	if len(b.QueryJSON) == 0 {
		b.QueryJSON = json.RawMessage(`{}`)
	}
	return b, nil
}

func (s *Service) loadBaseBinding(ctx context.Context, workspaceID, userID, workbookID, bindingID uuid.UUID) (BaseBinding, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, base_id, base_name,
		       query_json, columns_json, two_way, last_synced_at, created_at, updated_at
		FROM sheet_base_bindings
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, bindingID, workbookID, workspaceID, userID)
	b, err := scanBaseBinding(row)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return BaseBinding{}, apperr.ErrNotFound
		}
		return BaseBinding{}, err
	}
	return b, nil
}

func (s *Service) loadBaseBindingBySheet(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, sheetName string) (BaseBinding, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, base_id, base_name,
		       query_json, columns_json, two_way, last_synced_at, created_at, updated_at
		FROM sheet_base_bindings
		WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3 AND lower(sheet_name) = lower($4)
	`, workbookID, workspaceID, userID, strings.TrimSpace(sheetName))
	b, err := scanBaseBinding(row)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return BaseBinding{}, apperr.ErrNotFound
		}
		return BaseBinding{}, err
	}
	return b, nil
}

func cleanColumnList(cols []string) []string {
	seen := make(map[string]bool, len(cols))
	out := make([]string, 0, len(cols))
	for _, c := range cols {
		k := strings.TrimSpace(c)
		if k == "" {
			continue
		}
		lk := strings.ToLower(k)
		if seen[lk] {
			continue
		}
		seen[lk] = true
		out = append(out, k)
	}
	return out
}

func buildBoundColumns(explicit []string, res wiki.BaseQueryResult) []string {
	seen := map[string]bool{"_page_path": true, "title": true}
	cols := []string{"_page_path", "title"}

	add := func(key string) {
		k := strings.TrimSpace(key)
		if k == "" {
			return
		}
		lk := strings.ToLower(k)
		if seen[lk] {
			return
		}
		seen[lk] = true
		cols = append(cols, k)
	}

	if len(explicit) > 0 {
		for _, c := range explicit {
			add(c)
		}
		return cols
	}
	for _, c := range res.Columns {
		if c.Hidden {
			continue
		}
		add(c.Key)
	}
	for _, p := range res.DiscoveredProperties {
		add(p)
	}
	return cols
}

func baseRowCellRaw(row wiki.BaseRow, colKey string) string {
	switch strings.ToLower(colKey) {
	case "_page_path":
		return row.Path
	case "title":
		return row.Title
	case "folder":
		return row.Folder
	case "audience":
		return row.Audience
	case "summary":
		return row.Summary
	case "kind":
		return row.Kind
	case "tags":
		return strings.Join(row.Tags, ", ")
	case "word_count":
		return strconv.Itoa(row.WordCount)
	case "updated_at":
		if row.UpdatedAt.IsZero() {
			return ""
		}
		return row.UpdatedAt.UTC().Format("2006-01-02")
	}
	if v, ok := row.Computed[colKey]; ok && v != nil {
		return formatAnyAsCellRaw(v)
	}
	if row.Properties != nil {
		if v, ok := row.Properties[colKey]; ok && v != nil {
			return formatAnyAsCellRaw(v)
		}
	}
	return ""
}

func formatAnyAsCellRaw(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case string:
		return x
	case bool:
		if x {
			return "TRUE"
		}
		return "FALSE"
	case int:
		return strconv.Itoa(x)
	case int32:
		return strconv.FormatInt(int64(x), 10)
	case int64:
		return strconv.FormatInt(x, 10)
	case float32:
		return strconv.FormatFloat(float64(x), 'f', -1, 32)
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	case time.Time:
		if x.IsZero() {
			return ""
		}
		return x.UTC().Format("2006-01-02")
	case []string:
		return strings.Join(x, ", ")
	case []any:
		parts := make([]string, 0, len(x))
		for _, item := range x {
			if s := strings.TrimSpace(formatAnyAsCellRaw(item)); s != "" {
				parts = append(parts, s)
			}
		}
		return strings.Join(parts, ", ")
	default:
		return fmt.Sprint(x)
	}
}

func resolveEditCoord(ed BaseCellEdit, colHeaders map[int]string) (col, row int, ref string, ok bool) {
	if strings.TrimSpace(ed.Cell) != "" {
		c, r, valid := ParseCellRef(ed.Cell)
		if !valid {
			return 0, 0, "", false
		}
		return c, r, FormatCellRef(c, r), true
	}
	if ed.Row <= 0 || strings.TrimSpace(ed.Column) == "" {
		return 0, 0, "", false
	}
	colKey := strings.TrimSpace(ed.Column)
	// Match by header name first.
	for c, h := range colHeaders {
		if strings.EqualFold(h, colKey) {
			return c, ed.Row, FormatCellRef(c, ed.Row), true
		}
	}
	// Fall back to column letter (e.g. "C").
	if c, valid := ColToIndex(colKey); valid {
		return c, ed.Row, FormatCellRef(c, ed.Row), true
	}
	return 0, 0, "", false
}

func coercePropertyValue(v any) any {
	s, ok := v.(string)
	if !ok {
		return v
	}
	trimmed := strings.TrimSpace(s)
	if trimmed == "" {
		return ""
	}
	if strings.EqualFold(trimmed, "true") {
		return true
	}
	if strings.EqualFold(trimmed, "false") {
		return false
	}
	if i, err := strconv.ParseInt(trimmed, 10, 64); err == nil {
		return i
	}
	if f, err := strconv.ParseFloat(trimmed, 64); err == nil {
		return f
	}
	return s
}

func findEvaluatedSheet(ev EvaluatedWorkbook, sheetName string) (EvaluatedSheet, error) {
	if len(ev.Sheets) == 0 {
		return EvaluatedSheet{}, apperr.Invalid("sheet", "workbook has no sheets")
	}
	name := strings.TrimSpace(sheetName)
	if name == "" {
		return ev.Sheets[0], nil
	}
	for _, es := range ev.Sheets {
		if strings.EqualFold(es.Name, name) || es.ID == name {
			return es, nil
		}
	}
	return EvaluatedSheet{}, apperr.Invalid("sheet", "sheet %q not found", name)
}

func resolveRangeBounds(es EvaluatedSheet, rangeA1 string) (c1, r1, c2, r2 int, err error) {
	spec := strings.TrimSpace(rangeA1)
	if spec == "" {
		if len(es.Cells) == 0 {
			return 0, 0, 0, 0, nil
		}
		minC, minR := 1<<30, 1<<30
		maxC, maxR := 0, 0
		for ref := range es.Cells {
			c, r, ok := ParseCellRef(ref)
			if !ok {
				continue
			}
			if c < minC {
				minC = c
			}
			if r < minR {
				minR = r
			}
			if c > maxC {
				maxC = c
			}
			if r > maxR {
				maxR = r
			}
		}
		if maxC == 0 || maxR == 0 {
			return 0, 0, 0, 0, nil
		}
		return minC, minR, maxC, maxR, nil
	}

	parts := strings.Split(spec, ":")
	switch len(parts) {
	case 1:
		c, r, ok := ParseCellRef(parts[0])
		if !ok {
			return 0, 0, 0, 0, apperr.Invalid("range", "invalid A1 range %q", rangeA1)
		}
		return c, r, c, r, nil
	case 2:
		sc1, sr1, ok1 := ParseCellRef(parts[0])
		sc2, sr2, ok2 := ParseCellRef(parts[1])
		if !ok1 || !ok2 {
			return 0, 0, 0, 0, apperr.Invalid("range", "invalid A1 range %q", rangeA1)
		}
		if sc1 > sc2 {
			sc1, sc2 = sc2, sc1
		}
		if sr1 > sr2 {
			sr1, sr2 = sr2, sr1
		}
		return sc1, sr1, sc2, sr2, nil
	default:
		return 0, 0, 0, 0, apperr.Invalid("range", "invalid A1 range %q", rangeA1)
	}
}
