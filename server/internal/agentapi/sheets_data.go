package agentapi

import (
	"context"
	"encoding/json"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
)

func requireSheetsData(d Deps) (*sheets.Service, error) {
	base, err := requireSheets(d)
	if err != nil {
		return nil, err
	}
	if base.Wiki != nil {
		return base, nil
	}
	cp := *base
	cp.Wiki = d.Wiki
	return &cp, nil
}

type SheetBindBaseIn struct {
	WorkbookID string   `json:"workbook_id" jsonschema:"Workbook UUID to attach the live Knowledge Base binding to"`
	SheetName  string   `json:"sheet_name,omitempty" jsonschema:"Target worksheet tab name; defaults to the Base name"`
	BaseID     string   `json:"base_id,omitempty" jsonschema:"Optional Knowledge Base UUID"`
	BaseName   string   `json:"base_name,omitempty" jsonschema:"Knowledge Base name or =BASE(\"Name\") expression"`
	QueryJSON  string   `json:"query_json,omitempty" jsonschema:"Optional inline Knowledge Base JSON/YAML spec override"`
	Columns    []string `json:"columns,omitempty" jsonschema:"Optional ordered list of column keys to include"`
	TwoWay     *bool    `json:"two_way,omitempty" jsonschema:"Enable two-way frontmatter writeback (default true)"`
}

func sheetBindBaseTool(ctx context.Context, d Deps, c agents.Caller, in SheetBindBaseIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_bind_base")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheetsData(d)
	if err != nil {
		return nil, err
	}
	wbID, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	var baseID *uuid.UUID
	if raw := strings.TrimSpace(in.BaseID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("base_id", "must be a UUID")
		}
		baseID = &parsed
	}
	var queryRaw json.RawMessage
	if q := strings.TrimSpace(in.QueryJSON); q != "" {
		queryRaw = json.RawMessage(q)
	}
	res, err := svc.BindBase(ctx, c.Agent.WorkspaceID, s.UserID, wbID, sheets.BindBaseInput{
		SheetName: in.SheetName,
		BaseID:    baseID,
		BaseName:  in.BaseName,
		QueryJSON: queryRaw,
		Columns:   in.Columns,
		TwoWay:    in.TwoWay,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"binding":     res.Binding,
		"rows_synced": res.RowsSynced,
		"url":         "/sheets/" + wbID.String(),
		"workbook":    res.Workbook,
	}, nil
}

type SheetImportFileIn struct {
	WorkbookID          string                `json:"workbook_id" jsonschema:"Workbook UUID to import rows into"`
	SheetName           string                `json:"sheet_name,omitempty" jsonschema:"Target worksheet tab name; defaults to Transactions"`
	Kind                string                `json:"kind" jsonschema:"File format: csv, ofx, qif, or pdf_statement"`
	Content             string                `json:"content,omitempty" jsonschema:"Raw text content (CSV, OFX, QIF, or extracted statement text)"`
	ContentBase64       string                `json:"content_base64,omitempty" jsonschema:"Optional base64-encoded binary content (e.g. PDF bank statement)"`
	DedupColumns        []string              `json:"dedup_columns,omitempty" jsonschema:"Optional column names for deterministic deduplication"`
	CategoryRules       []sheets.CategoryRule `json:"category_rules,omitempty" jsonschema:"Optional deterministic categorization rules (contains, regex, exact)"`
	AutoCategorizeLocal bool                  `json:"auto_categorize_local,omitempty" jsonschema:"If true, classify remaining uncategorized rows using a local-only model"`
}

func sheetImportFileTool(ctx context.Context, d Deps, c agents.Caller, in SheetImportFileIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_import_file")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheetsData(d)
	if err != nil {
		return nil, err
	}
	wbID, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	res, err := svc.ImportSmartFile(ctx, c.Agent.WorkspaceID, s.UserID, wbID, sheets.ImportSmartFileInput{
		SheetName:           in.SheetName,
		Kind:                in.Kind,
		Content:             in.Content,
		ContentBase64:       in.ContentBase64,
		DedupColumns:        in.DedupColumns,
		CategoryRules:       in.CategoryRules,
		AutoCategorizeLocal: in.AutoCategorizeLocal,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"sheet_name":             res.SheetName,
		"rows_parsed":            res.RowsParsed,
		"rows_imported":          res.RowsImported,
		"rows_skipped_dup":       res.RowsSkippedDup,
		"rows_categorized_rule":  res.RowsCategorizedRule,
		"rows_categorized_local": res.RowsCategorizedLocal,
		"url":                    "/sheets/" + wbID.String(),
	}, nil
}

type SheetAddChartIn struct {
	WorkbookID  string   `json:"workbook_id" jsonschema:"Workbook UUID to add the chart to"`
	SheetName   string   `json:"sheet_name,omitempty" jsonschema:"Worksheet tab name; defaults to the first sheet"`
	Title       string   `json:"title" jsonschema:"Chart title"`
	ChartType   string   `json:"chart_type" jsonschema:"Chart type: line, bar, stacked_bar, area, waterfall, or pie"`
	RangeA1     string   `json:"range_a1,omitempty" jsonschema:"Optional A1 range (e.g. A1:D13); defaults to full used range"`
	CategoryCol string   `json:"category_col,omitempty" jsonschema:"Optional category column letter or header name"`
	ValueCols   []string `json:"value_cols,omitempty" jsonschema:"Optional value column letters or header names"`
	Position    int      `json:"position,omitempty" jsonschema:"Optional display order position"`
}

func sheetAddChartTool(ctx context.Context, d Deps, c agents.Caller, in SheetAddChartIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_add_chart")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheetsData(d)
	if err != nil {
		return nil, err
	}
	wbID, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	chart, err := svc.CreateChart(ctx, c.Agent.WorkspaceID, s.UserID, wbID, sheets.CreateChartInput{
		SheetName:   in.SheetName,
		Title:       in.Title,
		ChartType:   in.ChartType,
		RangeA1:     in.RangeA1,
		CategoryCol: in.CategoryCol,
		ValueCols:   in.ValueCols,
		Position:    in.Position,
	})
	if err != nil {
		return nil, err
	}
	eval, err := svc.EvaluateChart(ctx, c.Agent.WorkspaceID, s.UserID, wbID, chart.ID)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"chart":     chart,
		"evaluated": eval,
		"url":       "/sheets/" + wbID.String(),
	}, nil
}

type SheetQueryPivotIn struct {
	WorkbookID string               `json:"workbook_id" jsonschema:"Workbook UUID to pivot"`
	SheetName  string               `json:"sheet_name,omitempty" jsonschema:"Worksheet tab name; defaults to the first sheet"`
	RowField   string               `json:"row_field" jsonschema:"Column header or letter to group rows by"`
	ColField   string               `json:"col_field,omitempty" jsonschema:"Optional column header or letter for cross-tab columns"`
	ValueField string               `json:"value_field,omitempty" jsonschema:"Column header or letter to aggregate (required unless agg is count)"`
	Agg        string               `json:"agg,omitempty" jsonschema:"Aggregation function: sum, avg, count, min, or max (default sum)"`
	Filters    []sheets.PivotFilter `json:"filters,omitempty" jsonschema:"Optional row filters"`
	SortBy     string               `json:"sort_by,omitempty" jsonschema:"Sort rows by label or total (default label)"`
	SortDir    string               `json:"sort_dir,omitempty" jsonschema:"Sort direction: asc or desc (default asc)"`
}

func sheetQueryPivotTool(ctx context.Context, d Deps, c agents.Caller, in SheetQueryPivotIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "sheet_query_pivot")
	if err != nil {
		return nil, err
	}
	svc, err := requireSheetsData(d)
	if err != nil {
		return nil, err
	}
	wbID, err := uuid.Parse(strings.TrimSpace(in.WorkbookID))
	if err != nil {
		return nil, apperr.Invalid("workbook_id", "must be a UUID")
	}
	res, err := svc.QueryPivot(ctx, c.Agent.WorkspaceID, s.UserID, wbID, sheets.PivotQueryInput{
		SheetName:  in.SheetName,
		RowField:   in.RowField,
		ColField:   in.ColField,
		ValueField: in.ValueField,
		Agg:        in.Agg,
		Filters:    in.Filters,
		SortBy:     in.SortBy,
		SortDir:    in.SortDir,
	})
	if err != nil {
		return nil, err
	}
	return res, nil
}
