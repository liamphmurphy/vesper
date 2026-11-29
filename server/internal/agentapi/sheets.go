package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
)

func requireSheets(d Deps) (*sheets.Service, error) {
	if d.Sheets == nil {
		return nil, apperr.Conflict("Native Sheets service is not configured")
	}
	return d.Sheets, nil
}

type SheetListIn struct {
	Query   string `json:"query,omitempty" jsonschema:"Optional substring filter on workbook title or description"`
	SpaceID string `json:"space_id,omitempty" jsonschema:"Optional Space UUID to filter workbooks"`
	Limit   int    `json:"limit,omitempty" jsonschema:"Up to 200, default 50"`
}

func sheetListTool(ctx context.Context, d Deps, c agents.Caller, in SheetListIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_list")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	var spaceID *uuid.UUID
	if raw := strings.TrimSpace(in.SpaceID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("space_id", "must be a UUID")
		}
		spaceID = &parsed
	}
	items, err := svc.ListWorkbooks(ctx, c.Agent.WorkspaceID, s.UserID, sheets.ListWorkbooksFilter{
		SpaceID: spaceID,
		Query:   in.Query,
		Limit:   in.Limit,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"workbooks": items, "count": len(items)}, nil
}

type SheetReadIn struct {
	WorkbookID string `json:"workbook_id" jsonschema:"Workbook UUID from sheet_list or sheet_create"`
	Sheet      string `json:"sheet,omitempty" jsonschema:"Optional sheet tab name to focus on; omits other tabs when set"`
}

func sheetReadTool(ctx context.Context, d Deps, c agents.Caller, in SheetReadIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_read")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	detail, err := svc.GetWorkbook(ctx, c.Agent.WorkspaceID, s.UserID, id)
	if err != nil {
		return nil, err
	}
	if name := strings.TrimSpace(in.Sheet); name != "" {
		var rawSheets []sheets.Sheet
		for _, sh := range detail.Workbook.Sheets {
			if strings.EqualFold(sh.Name, name) {
				rawSheets = append(rawSheets, sh)
			}
		}
		var evalSheets []sheets.EvaluatedSheet
		for _, es := range detail.Evaluated.Sheets {
			if strings.EqualFold(es.Name, name) {
				evalSheets = append(evalSheets, es)
			}
		}
		if len(rawSheets) == 0 {
			return nil, apperr.Invalid("sheet", "sheet %q not found in workbook", name)
		}
		detail.Workbook.Sheets = rawSheets
		detail.Evaluated.Sheets = evalSheets
	}
	return detail, nil
}

type SheetCreateIn struct {
	Title       string         `json:"title" jsonschema:"Workbook title, e.g. '2026 FI Model' or 'Umbra Encounter Loot'"`
	Description string         `json:"description,omitempty" jsonschema:"Optional description of the spreadsheet"`
	SpaceID     string         `json:"space_id,omitempty" jsonschema:"Optional Space UUID; defaults to the current chat's Space when available"`
	Sheets      []sheets.Sheet `json:"sheets,omitempty" jsonschema:"Optional initial sheet tabs with cells and formulas; defaults to a blank Sheet1"`
}

func sheetCreateTool(ctx context.Context, d Deps, c agents.Caller, in SheetCreateIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_create")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	spaceID := s.SpaceID
	if raw := strings.TrimSpace(in.SpaceID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("space_id", "must be a UUID")
		}
		spaceID = &parsed
	}
	detail, err := svc.CreateWorkbook(ctx, c.Agent.WorkspaceID, s.UserID, sheets.CreateWorkbookInput{
		Title:       in.Title,
		Description: in.Description,
		SpaceID:     spaceID,
		Sheets:      in.Sheets,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"id":       detail.Workbook.ID,
		"url":      "/sheets/" + detail.Workbook.ID.String(),
		"workbook": detail,
	}, nil
}

type SheetProposeEditsIn struct {
	WorkbookID string           `json:"workbook_id" jsonschema:"Workbook UUID to propose edits against"`
	Summary    string           `json:"summary" jsonschema:"Short human-readable explanation of what these edits change and why"`
	Ops        []sheets.SheetOp `json:"ops" jsonschema:"Ordered cell/formula/format/sheet mutations (set_cell, clear_cell, set_format, add_sheet, rename_sheet, delete_sheet, insert_rows, delete_rows, set_column_width, import_csv)"`
}

// sheetProposeEditsTool stages persona spreadsheet edits as a reviewable proposal
// with a recalculated cell-level diff preview (proposals by default).
func sheetProposeEditsTool(ctx context.Context, d Deps, c agents.Caller, in SheetProposeEditsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_propose_edits")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	prop, err := svc.CreateProposal(ctx, c.Agent.WorkspaceID, s.UserID, id, sheets.CreateProposalInput{
		Summary:   in.Summary,
		Ops:       in.Ops,
		SessionID: &s.ChatID,
		PersonaID: s.PersonaID,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"proposal_id": prop.ID,
		"status":      prop.Status,
		"url":         "/sheets/" + id.String(),
		"diff_count":  len(prop.Diff),
		"proposal":    prop,
		"note":        "Edits are staged as a pending proposal for the person to review and apply in Sheets.",
	}, nil
}

type SheetEvaluateFormulaIn struct {
	WorkbookID string `json:"workbook_id" jsonschema:"Workbook UUID whose live cell values provide formula context"`
	Sheet      string `json:"sheet,omitempty" jsonschema:"Sheet tab name to evaluate against; defaults to the first sheet"`
	Formula    string `json:"formula" jsonschema:"Formula string (e.g. '=SUM(B2:B13)' or '=NPV(0.07, C2:C6)')"`
}

func sheetEvaluateFormulaTool(ctx context.Context, d Deps, c agents.Caller, in SheetEvaluateFormulaIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_evaluate_formula")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	cell, err := svc.EvaluateFormula(ctx, c.Agent.WorkspaceID, s.UserID, id, in.Sheet, in.Formula)
	if err != nil {
		return nil, err
	}
	return cell, nil
}
