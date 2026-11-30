package sheets

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// SheetChart represents a native chart bound to a worksheet range.
type SheetChart struct {
	ID          uuid.UUID       `json:"id"`
	WorkspaceID uuid.UUID       `json:"workspace_id"`
	UserID      uuid.UUID       `json:"user_id"`
	WorkbookID  uuid.UUID       `json:"workbook_id"`
	SheetName   string          `json:"sheet_name"`
	Title       string          `json:"title"`
	ChartType   string          `json:"chart_type"` // line|bar|stacked_bar|area|waterfall|pie
	RangeA1     string          `json:"range_a1"`
	CategoryCol string          `json:"category_col"`
	ValueCols   []string        `json:"value_cols"`
	Options     json.RawMessage `json:"options"`
	Position    int             `json:"position"`
	CreatedAt   time.Time       `json:"created_at"`
	UpdatedAt   time.Time       `json:"updated_at"`
}

// CreateChartInput configures a new native chart on a workbook.
type CreateChartInput struct {
	SheetName   string          `json:"sheet_name"`
	Title       string          `json:"title"`
	ChartType   string          `json:"chart_type"` // line|bar|stacked_bar|area|waterfall|pie
	RangeA1     string          `json:"range_a1,omitempty"`
	CategoryCol string          `json:"category_col,omitempty"`
	ValueCols   []string        `json:"value_cols,omitempty"`
	Options     json.RawMessage `json:"options,omitempty"`
	Position    int             `json:"position,omitempty"`
}

// UpdateChartInput patches an existing chart.
type UpdateChartInput struct {
	SheetName   *string         `json:"sheet_name,omitempty"`
	Title       *string         `json:"title,omitempty"`
	ChartType   *string         `json:"chart_type,omitempty"`
	RangeA1     *string         `json:"range_a1,omitempty"`
	CategoryCol *string         `json:"category_col,omitempty"`
	ValueCols   *[]string       `json:"value_cols,omitempty"`
	Options     json.RawMessage `json:"options,omitempty"`
	Position    *int            `json:"position,omitempty"`
}

// ChartSeries holds one numeric series evaluated from a chart's range.
type ChartSeries struct {
	Name      string    `json:"name"`
	Values    []float64 `json:"values"`
	ColorHint string    `json:"color_hint"`
}

// WaterfallStep represents one delta bar or the final total bar in a waterfall chart.
type WaterfallStep struct {
	Label   string  `json:"label"`
	Delta   float64 `json:"delta"`
	Start   float64 `json:"start"`
	End     float64 `json:"end"`
	IsTotal bool    `json:"is_total,omitempty"`
}

// PieSlice represents one slice of a pie chart.
type PieSlice struct {
	Label     string  `json:"label"`
	Value     float64 `json:"value"`
	Percent   float64 `json:"percent"`
	ColorHint string  `json:"color_hint"`
}

// EvaluatedChart is the resolved series data for rendering a chart in Sheets or Knowledge embeds.
type EvaluatedChart struct {
	Chart      SheetChart      `json:"chart"`
	Categories []string        `json:"categories"`
	Series     []ChartSeries   `json:"series"`
	Waterfall  []WaterfallStep `json:"waterfall,omitempty"`
	Slices     []PieSlice      `json:"slices,omitempty"`
	Total      float64         `json:"total"`
}

// PivotFilter filters rows before pivot aggregation.
type PivotFilter struct {
	Field string `json:"field"`
	Op    string `json:"op"` // eq|neq|contains|gt|gte|lt|lte
	Value string `json:"value"`
}

// PivotQueryInput configures a live pivot summary over an evaluated worksheet.
type PivotQueryInput struct {
	SheetName  string        `json:"sheet_name,omitempty"`
	RowField   string        `json:"row_field"`
	ColField   string        `json:"col_field,omitempty"`
	ValueField string        `json:"value_field,omitempty"`
	Agg        string        `json:"agg,omitempty"` // sum|avg|count|min|max (default sum)
	Filters    []PivotFilter `json:"filters,omitempty"`
	SortBy     string        `json:"sort_by,omitempty"`  // label|total
	SortDir    string        `json:"sort_dir,omitempty"` // asc|desc
}

// PivotRow is one grouped row in a PivotResult.
type PivotRow struct {
	Key    string             `json:"key"`
	Values map[string]float64 `json:"values"`
	Total  float64            `json:"total"`
	Count  int                `json:"count"`
}

// PivotResult is the computed pivot table with row, column, and grand totals.
type PivotResult struct {
	SheetName  string             `json:"sheet_name"`
	RowField   string             `json:"row_field"`
	ColField   string             `json:"col_field,omitempty"`
	ValueField string             `json:"value_field"`
	Agg        string             `json:"agg"`
	ColKeys    []string           `json:"col_keys"`
	Rows       []PivotRow         `json:"rows"`
	ColTotals  map[string]float64 `json:"col_totals"`
	GrandTotal float64            `json:"grand_total"`
	TotalRows  int                `json:"total_rows"`
}

var chartPalette = []string{
	"#6366f1", // indigo
	"#10b981", // emerald
	"#f59e0b", // amber
	"#ef4444", // red
	"#06b6d4", // cyan
	"#8b5cf6", // violet
	"#ec4899", // pink
	"#14b8a6", // teal
}

func validChartType(raw string) (string, error) {
	t := strings.ToLower(strings.TrimSpace(raw))
	switch t {
	case "line", "bar", "stacked_bar", "area", "waterfall", "pie":
		return t, nil
	default:
		return "", apperr.Invalid("chart_type", "must be line, bar, stacked_bar, area, waterfall, or pie")
	}
}

// ListCharts returns all saved charts for a workbook ordered by position.
func (s *Service) ListCharts(ctx context.Context, workspaceID, userID, workbookID uuid.UUID) ([]SheetChart, error) {
	if _, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false); err != nil {
		return nil, err
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
		       range_a1, category_col, value_cols_json, options_json, position,
		       created_at, updated_at
		FROM sheet_charts
		WHERE workbook_id = $1 AND workspace_id = $2 AND user_id = $3
		ORDER BY position ASC, created_at ASC
	`, workbookID, workspaceID, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := make([]SheetChart, 0)
	for rows.Next() {
		ch, err := scanSheetChart(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, ch)
	}
	return out, rows.Err()
}

// CreateChart creates a new native chart definition attached to a workbook.
func (s *Service) CreateChart(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in CreateChartInput) (SheetChart, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return SheetChart{}, err
	}
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return SheetChart{}, apperr.Invalid("title", "must not be empty")
	}
	ct, err := validChartType(in.ChartType)
	if err != nil {
		return SheetChart{}, err
	}
	sheetName := strings.TrimSpace(in.SheetName)
	if sheetName == "" && len(wb.Sheets) > 0 {
		sheetName = wb.Sheets[0].Name
	}
	if sheetName == "" {
		return SheetChart{}, apperr.Invalid("sheet_name", "must not be empty")
	}
	valCols := cleanColumnList(in.ValueCols)
	valColsJSON, _ := json.Marshal(valCols)
	opts := in.Options
	if len(strings.TrimSpace(string(opts))) == 0 {
		opts = json.RawMessage(`{}`)
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO sheet_charts (
			workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
			range_a1, category_col, value_cols_json, options_json, position
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
		RETURNING id, workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
		          range_a1, category_col, value_cols_json, options_json, position,
		          created_at, updated_at
	`, workspaceID, userID, workbookID, sheetName, title, ct,
		strings.TrimSpace(in.RangeA1), strings.TrimSpace(in.CategoryCol),
		valColsJSON, opts, in.Position)
	return scanSheetChart(row)
}

// UpdateChart patches a saved chart definition.
func (s *Service) UpdateChart(ctx context.Context, workspaceID, userID, workbookID, chartID uuid.UUID, in UpdateChartInput) (SheetChart, error) {
	ch, err := s.loadChart(ctx, workspaceID, userID, workbookID, chartID)
	if err != nil {
		return SheetChart{}, err
	}
	if in.Title != nil {
		t := strings.TrimSpace(*in.Title)
		if t == "" {
			return SheetChart{}, apperr.Invalid("title", "must not be empty")
		}
		ch.Title = t
	}
	if in.SheetName != nil {
		sn := strings.TrimSpace(*in.SheetName)
		if sn == "" {
			return SheetChart{}, apperr.Invalid("sheet_name", "must not be empty")
		}
		ch.SheetName = sn
	}
	if in.ChartType != nil {
		ct, err := validChartType(*in.ChartType)
		if err != nil {
			return SheetChart{}, err
		}
		ch.ChartType = ct
	}
	if in.RangeA1 != nil {
		ch.RangeA1 = strings.TrimSpace(*in.RangeA1)
	}
	if in.CategoryCol != nil {
		ch.CategoryCol = strings.TrimSpace(*in.CategoryCol)
	}
	if in.ValueCols != nil {
		ch.ValueCols = cleanColumnList(*in.ValueCols)
	}
	if len(strings.TrimSpace(string(in.Options))) > 0 {
		ch.Options = in.Options
	}
	if in.Position != nil {
		ch.Position = *in.Position
	}

	valColsJSON, _ := json.Marshal(ch.ValueCols)
	row := s.Pool.QueryRow(ctx, `
		UPDATE sheet_charts
		SET sheet_name = $1, title = $2, chart_type = $3, range_a1 = $4,
		    category_col = $5, value_cols_json = $6, options_json = $7,
		    position = $8, updated_at = now()
		WHERE id = $9 AND workbook_id = $10 AND workspace_id = $11 AND user_id = $12
		RETURNING id, workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
		          range_a1, category_col, value_cols_json, options_json, position,
		          created_at, updated_at
	`, ch.SheetName, ch.Title, ch.ChartType, ch.RangeA1, ch.CategoryCol,
		valColsJSON, ch.Options, ch.Position, chartID, workbookID, workspaceID, userID)
	return scanSheetChart(row)
}

// DeleteChart removes a chart from a workbook.
func (s *Service) DeleteChart(ctx context.Context, workspaceID, userID, workbookID, chartID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM sheet_charts
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, chartID, workbookID, workspaceID, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// EvaluateChart loads a workbook and chart definition and returns the evaluated chart data.
func (s *Service) EvaluateChart(ctx context.Context, workspaceID, userID, workbookID, chartID uuid.UUID) (EvaluatedChart, error) {
	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return EvaluatedChart{}, err
	}
	ch, err := s.loadChart(ctx, workspaceID, userID, workbookID, chartID)
	if err != nil {
		return EvaluatedChart{}, err
	}
	ev := EvaluateWorkbook(wb.Sheets)
	return EvaluateChartSpec(ev, ch)
}

// EvaluateChartSpec computes categories, typed numeric series, waterfall steps, and pie slices
// from an already-evaluated workbook and a SheetChart specification.
func EvaluateChartSpec(wb EvaluatedWorkbook, chart SheetChart) (EvaluatedChart, error) {
	sheetName := chart.SheetName
	rangeSpec := strings.TrimSpace(chart.RangeA1)
	if idx := strings.Index(rangeSpec, "!"); idx > 0 {
		if sheetName == "" {
			sheetName = strings.Trim(strings.TrimSpace(rangeSpec[:idx]), "'\"")
		}
		rangeSpec = strings.TrimSpace(rangeSpec[idx+1:])
	}

	target, err := findEvaluatedSheet(wb, sheetName)
	if err != nil {
		return EvaluatedChart{}, err
	}

	c1, r1, c2, r2, err := resolveRangeBounds(target, rangeSpec)
	if err != nil {
		return EvaluatedChart{}, err
	}
	if c1 == 0 || r1 == 0 || c2 < c1 || r2 < r1 {
		return EvaluatedChart{
			Chart:      chart,
			Categories: []string{},
			Series:     []ChartSeries{},
		}, nil
	}

	// Determine whether the first row of the range is a header row.
	hasHeader := false
	for c := c1; c <= c2; c++ {
		ec, ok := target.Cells[FormatCellRef(c, r1)]
		if !ok {
			continue
		}
		if _, isNum := evalCellFloat(ec); !isNum && strings.TrimSpace(ec.Display) != "" {
			hasHeader = true
			break
		}
	}

	headerByCol := make(map[int]string, c2-c1+1)
	for c := c1; c <= c2; c++ {
		if hasHeader {
			h := strings.TrimSpace(target.Cells[FormatCellRef(c, r1)].Display)
			if h != "" {
				headerByCol[c] = h
				continue
			}
		}
		headerByCol[c] = IndexToCol(c)
	}

	dataStartRow := r1
	if hasHeader {
		dataStartRow = r1 + 1
	}

	resolveCol := func(spec string) (int, bool) {
		spec = strings.TrimSpace(spec)
		if spec == "" {
			return 0, false
		}
		for c := c1; c <= c2; c++ {
			if strings.EqualFold(headerByCol[c], spec) {
				return c, true
			}
		}
		if idx, ok := ColToIndex(spec); ok && idx >= c1 && idx <= c2 {
			return idx, true
		}
		return 0, false
	}

	catCol := c1
	if c, ok := resolveCol(chart.CategoryCol); ok {
		catCol = c
	}

	var valCols []int
	if len(chart.ValueCols) > 0 {
		for _, vc := range chart.ValueCols {
			if c, ok := resolveCol(vc); ok {
				valCols = append(valCols, c)
			}
		}
	}
	if len(valCols) == 0 {
		for c := c1; c <= c2; c++ {
			if c == catCol {
				continue
			}
			valCols = append(valCols, c)
		}
		if len(valCols) == 0 {
			valCols = []int{catCol}
		}
	}

	categories := make([]string, 0, max(0, r2-dataStartRow+1))
	series := make([]ChartSeries, len(valCols))
	for i, c := range valCols {
		series[i] = ChartSeries{
			Name:      headerByCol[c],
			Values:    make([]float64, 0, max(0, r2-dataStartRow+1)),
			ColorHint: chartPalette[i%len(chartPalette)],
		}
	}

	for r := dataStartRow; r <= r2; r++ {
		catLabel := strings.TrimSpace(target.Cells[FormatCellRef(catCol, r)].Display)
		rowHasAny := catLabel != ""
		vals := make([]float64, len(valCols))
		for i, c := range valCols {
			ec, ok := target.Cells[FormatCellRef(c, r)]
			if ok && strings.TrimSpace(ec.Display) != "" {
				rowHasAny = true
			}
			if f, ok := evalCellFloat(ec); ok {
				vals[i] = f
			}
		}
		if !rowHasAny {
			continue
		}
		if catLabel == "" {
			catLabel = fmt.Sprintf("Row %d", r)
		}
		categories = append(categories, catLabel)
		for i := range series {
			series[i].Values = append(series[i].Values, vals[i])
		}
	}

	out := EvaluatedChart{
		Chart:      chart,
		Categories: categories,
		Series:     series,
	}

	// Compute total from first series (or sum of all series).
	if len(series) > 0 {
		var total float64
		for _, v := range series[0].Values {
			total += v
		}
		out.Total = total
	}

	switch strings.ToLower(chart.ChartType) {
	case "waterfall":
		if len(series) > 0 {
			steps := make([]WaterfallStep, 0, len(categories)+1)
			running := 0.0
			for i, label := range categories {
				delta := series[0].Values[i]
				next := running + delta
				steps = append(steps, WaterfallStep{
					Label: label,
					Delta: delta,
					Start: running,
					End:   next,
				})
				running = next
			}
			steps = append(steps, WaterfallStep{
				Label:   "Total",
				Delta:   running,
				Start:   0,
				End:     running,
				IsTotal: true,
			})
			out.Waterfall = steps
			out.Total = running
		}

	case "pie":
		if len(series) > 0 {
			var absSum float64
			for _, v := range series[0].Values {
				absSum += math.Abs(v)
			}
			slices := make([]PieSlice, 0, len(categories))
			for i, label := range categories {
				val := math.Abs(series[0].Values[i])
				pct := 0.0
				if absSum > 0 {
					pct = (val / absSum) * 100.0
				}
				slices = append(slices, PieSlice{
					Label:     label,
					Value:     val,
					Percent:   math.Round(pct*100) / 100,
					ColorHint: chartPalette[i%len(chartPalette)],
				})
			}
			out.Slices = slices
			out.Total = absSum
		}
	}

	return out, nil
}

// QueryPivot groups evaluated rows of a worksheet by RowField (and optional ColField),
// aggregates ValueField using sum/avg/count/min/max, and computes row/column/grand totals.
func (s *Service) QueryPivot(ctx context.Context, workspaceID, userID, workbookID uuid.UUID, in PivotQueryInput) (PivotResult, error) {
	rowField := strings.TrimSpace(in.RowField)
	if rowField == "" {
		return PivotResult{}, apperr.Invalid("row_field", "must not be empty")
	}
	agg := strings.ToLower(strings.TrimSpace(in.Agg))
	if agg == "" {
		agg = "sum"
	}
	switch agg {
	case "sum", "avg", "count", "min", "max":
	default:
		return PivotResult{}, apperr.Invalid("agg", "must be sum, avg, count, min, or max")
	}

	valField := strings.TrimSpace(in.ValueField)
	if valField == "" && agg != "count" {
		return PivotResult{}, apperr.Invalid("value_field", "is required for %s aggregation", agg)
	}

	wb, err := s.loadWorkbook(ctx, s.Pool, workspaceID, userID, workbookID, false)
	if err != nil {
		return PivotResult{}, err
	}
	ev := EvaluateWorkbook(wb.Sheets)
	target, err := findEvaluatedSheet(ev, in.SheetName)
	if err != nil {
		return PivotResult{}, err
	}

	return EvaluatePivot(target, PivotQueryInput{
		SheetName:  target.Name,
		RowField:   rowField,
		ColField:   strings.TrimSpace(in.ColField),
		ValueField: valField,
		Agg:        agg,
		Filters:    in.Filters,
		SortBy:     in.SortBy,
		SortDir:    in.SortDir,
	})
}

// EvaluatePivot executes a pivot aggregation on an already-evaluated sheet.
func EvaluatePivot(target EvaluatedSheet, in PivotQueryInput) (PivotResult, error) {
	c1, r1, c2, r2, err := resolveRangeBounds(target, "")
	if err != nil {
		return PivotResult{}, err
	}
	if c1 == 0 || r1 == 0 || r2 < r1+1 {
		return PivotResult{
			SheetName:  target.Name,
			RowField:   in.RowField,
			ColField:   in.ColField,
			ValueField: in.ValueField,
			Agg:        in.Agg,
			ColKeys:    []string{},
			Rows:       []PivotRow{},
			ColTotals:  map[string]float64{},
		}, nil
	}

	headers := make(map[int]string, c2-c1+1)
	colByName := make(map[string]int, c2-c1+1)
	for c := c1; c <= c2; c++ {
		h := strings.TrimSpace(target.Cells[FormatCellRef(c, r1)].Display)
		if h == "" {
			h = IndexToCol(c)
		}
		headers[c] = h
		colByName[strings.ToLower(h)] = c
	}

	findCol := func(name string) (int, bool) {
		if idx, ok := colByName[strings.ToLower(strings.TrimSpace(name))]; ok {
			return idx, true
		}
		if idx, ok := ColToIndex(name); ok && idx >= c1 && idx <= c2 {
			return idx, true
		}
		return 0, false
	}

	rowCol, ok := findCol(in.RowField)
	if !ok {
		return PivotResult{}, apperr.Invalid("row_field", "column %q not found in sheet %q", in.RowField, target.Name)
	}
	colCol := 0
	if in.ColField != "" {
		colCol, ok = findCol(in.ColField)
		if !ok {
			return PivotResult{}, apperr.Invalid("col_field", "column %q not found in sheet %q", in.ColField, target.Name)
		}
	}
	valCol := 0
	if in.ValueField != "" {
		valCol, ok = findCol(in.ValueField)
		if !ok {
			return PivotResult{}, apperr.Invalid("value_field", "column %q not found in sheet %q", in.ValueField, target.Name)
		}
	}

	type accum struct {
		sum   float64
		count int
		min   float64
		max   float64
		has   bool
	}
	addVal := func(a *accum, v float64, hasNum bool) {
		if in.Agg == "count" {
			a.count++
			a.sum++
			a.has = true
			return
		}
		if !hasNum {
			return
		}
		if !a.has {
			a.min = v
			a.max = v
			a.has = true
		} else {
			if v < a.min {
				a.min = v
			}
			if v > a.max {
				a.max = v
			}
		}
		a.sum += v
		a.count++
	}
	finish := func(a accum) float64 {
		switch in.Agg {
		case "count":
			return float64(a.count)
		case "avg":
			if a.count == 0 {
				return 0
			}
			return a.sum / float64(a.count)
		case "min":
			if !a.has {
				return 0
			}
			return a.min
		case "max":
			if !a.has {
				return 0
			}
			return a.max
		default: // sum
			return a.sum
		}
	}

	colKeySet := make(map[string]bool)
	grid := make(map[string]map[string]*accum)
	rowTotals := make(map[string]*accum)
	colTotals := make(map[string]*accum)
	var grand accum
	matchedRows := 0

	defaultColKey := in.ValueField
	if defaultColKey == "" {
		defaultColKey = in.Agg
	}

	for r := r1 + 1; r <= r2; r++ {
		if !matchesPivotFilters(target, r, colByName, in.Filters) {
			continue
		}
		rKey := strings.TrimSpace(target.Cells[FormatCellRef(rowCol, r)].Display)
		if rKey == "" {
			// Skip completely empty rows.
			nonEmpty := false
			for c := c1; c <= c2; c++ {
				if strings.TrimSpace(target.Cells[FormatCellRef(c, r)].Display) != "" {
					nonEmpty = true
					break
				}
			}
			if !nonEmpty {
				continue
			}
			rKey = "(blank)"
		}

		cKey := defaultColKey
		if colCol > 0 {
			cKey = strings.TrimSpace(target.Cells[FormatCellRef(colCol, r)].Display)
			if cKey == "" {
				cKey = "(blank)"
			}
		}
		colKeySet[cKey] = true

		var v float64
		var hasNum bool
		if valCol > 0 {
			v, hasNum = evalCellFloat(target.Cells[FormatCellRef(valCol, r)])
		}

		if grid[rKey] == nil {
			grid[rKey] = make(map[string]*accum)
		}
		if grid[rKey][cKey] == nil {
			grid[rKey][cKey] = &accum{}
		}
		if rowTotals[rKey] == nil {
			rowTotals[rKey] = &accum{}
		}
		if colTotals[cKey] == nil {
			colTotals[cKey] = &accum{}
		}

		addVal(grid[rKey][cKey], v, hasNum)
		addVal(rowTotals[rKey], v, hasNum)
		addVal(colTotals[cKey], v, hasNum)
		addVal(&grand, v, hasNum)
		matchedRows++
	}

	colKeys := make([]string, 0, len(colKeySet))
	for k := range colKeySet {
		colKeys = append(colKeys, k)
	}
	sort.Strings(colKeys)

	rows := make([]PivotRow, 0, len(grid))
	for rKey, cols := range grid {
		vals := make(map[string]float64, len(colKeys))
		for _, ck := range colKeys {
			if a := cols[ck]; a != nil {
				vals[ck] = finish(*a)
			} else {
				vals[ck] = 0
			}
		}
		rt := rowTotals[rKey]
		rows = append(rows, PivotRow{
			Key:    rKey,
			Values: vals,
			Total:  finish(*rt),
			Count:  rt.count,
		})
	}

	sortBy := strings.ToLower(strings.TrimSpace(in.SortBy))
	sortDesc := strings.EqualFold(strings.TrimSpace(in.SortDir), "desc")
	sort.Slice(rows, func(i, j int) bool {
		var less bool
		if sortBy == "total" {
			if rows[i].Total != rows[j].Total {
				less = rows[i].Total < rows[j].Total
			} else {
				less = strings.ToLower(rows[i].Key) < strings.ToLower(rows[j].Key)
			}
		} else {
			less = strings.ToLower(rows[i].Key) < strings.ToLower(rows[j].Key)
		}
		if sortDesc {
			return !less
		}
		return less
	})

	finalColTotals := make(map[string]float64, len(colKeys))
	for _, ck := range colKeys {
		if a := colTotals[ck]; a != nil {
			finalColTotals[ck] = finish(*a)
		}
	}

	return PivotResult{
		SheetName:  target.Name,
		RowField:   in.RowField,
		ColField:   in.ColField,
		ValueField: in.ValueField,
		Agg:        in.Agg,
		ColKeys:    colKeys,
		Rows:       rows,
		ColTotals:  finalColTotals,
		GrandTotal: finish(grand),
		TotalRows:  matchedRows,
	}, nil
}

// --- Internal Chart & Pivot Helpers ---

func scanSheetChart(row bindingRowScanner) (SheetChart, error) {
	var (
		ch         SheetChart
		valColsRaw []byte
	)
	if err := row.Scan(
		&ch.ID, &ch.WorkspaceID, &ch.UserID, &ch.WorkbookID,
		&ch.SheetName, &ch.Title, &ch.ChartType, &ch.RangeA1,
		&ch.CategoryCol, &valColsRaw, &ch.Options, &ch.Position,
		&ch.CreatedAt, &ch.UpdatedAt,
	); err != nil {
		return SheetChart{}, err
	}
	if len(valColsRaw) > 0 {
		_ = json.Unmarshal(valColsRaw, &ch.ValueCols)
	}
	if ch.ValueCols == nil {
		ch.ValueCols = []string{}
	}
	if len(ch.Options) == 0 {
		ch.Options = json.RawMessage(`{}`)
	}
	return ch, nil
}

func (s *Service) loadChart(ctx context.Context, workspaceID, userID, workbookID, chartID uuid.UUID) (SheetChart, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, workbook_id, sheet_name, title, chart_type,
		       range_a1, category_col, value_cols_json, options_json, position,
		       created_at, updated_at
		FROM sheet_charts
		WHERE id = $1 AND workbook_id = $2 AND workspace_id = $3 AND user_id = $4
	`, chartID, workbookID, workspaceID, userID)
	ch, err := scanSheetChart(row)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return SheetChart{}, apperr.ErrNotFound
		}
		return SheetChart{}, err
	}
	return ch, nil
}

func evalCellFloat(ec EvaluatedCell) (float64, bool) {
	switch x := ec.Value.(type) {
	case float64:
		if !math.IsNaN(x) && !math.IsInf(x, 0) {
			return x, true
		}
	case float32:
		return float64(x), true
	case int:
		return float64(x), true
	case int64:
		return float64(x), true
	}
	s := strings.TrimSpace(ec.Display)
	if s == "" {
		s = strings.TrimSpace(ec.Raw)
	}
	if s == "" {
		return 0, false
	}
	clean := normalizeAmountString(strings.TrimSuffix(s, "%"))
	f, err := strconv.ParseFloat(clean, 64)
	if err != nil {
		return 0, false
	}
	return f, true
}

func matchesPivotFilters(target EvaluatedSheet, row int, colByName map[string]int, filters []PivotFilter) bool {
	for _, f := range filters {
		col, ok := colByName[strings.ToLower(strings.TrimSpace(f.Field))]
		if !ok {
			if c, valid := ColToIndex(f.Field); valid {
				col = c
			} else {
				return false
			}
		}
		ec := target.Cells[FormatCellRef(col, row)]
		actualStr := strings.TrimSpace(ec.Display)
		targetStr := strings.TrimSpace(f.Value)
		op := strings.ToLower(strings.TrimSpace(f.Op))
		if op == "" {
			op = "eq"
		}
		switch op {
		case "eq", "=":
			if !strings.EqualFold(actualStr, targetStr) {
				return false
			}
		case "neq", "!=":
			if strings.EqualFold(actualStr, targetStr) {
				return false
			}
		case "contains":
			if !strings.Contains(strings.ToLower(actualStr), strings.ToLower(targetStr)) {
				return false
			}
		case "gt", ">", "gte", ">=", "lt", "<", "lte", "<=":
			af, aok := evalCellFloat(ec)
			tf, err := strconv.ParseFloat(normalizeAmountString(targetStr), 64)
			if !aok || err != nil {
				return false
			}
			switch op {
			case "gt", ">":
				if !(af > tf) {
					return false
				}
			case "gte", ">=":
				if !(af >= tf) {
					return false
				}
			case "lt", "<":
				if !(af < tf) {
					return false
				}
			case "lte", "<=":
				if !(af <= tf) {
					return false
				}
			}
		}
	}
	return true
}
