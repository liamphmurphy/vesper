package wiki

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
	"gopkg.in/yaml.v3"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	BaseViewTable   = "table"
	BaseViewBoard   = "board"
	BaseViewGallery = "gallery"

	defaultBaseLimit = 100
	maxBaseLimit     = 500
	maxBulkBaseCells = 50
)

type BaseFilter struct {
	Field string `json:"field" yaml:"field"`
	Op    string `json:"op" yaml:"op"`
	Value any    `json:"value,omitempty" yaml:"value,omitempty"`
}

type BaseSort struct {
	Field string `json:"field" yaml:"field"`
	Dir   string `json:"dir,omitempty" yaml:"dir,omitempty"`
}

type BaseColumn struct {
	Key     string `json:"key" yaml:"key"`
	Label   string `json:"label,omitempty" yaml:"label,omitempty"`
	Type    string `json:"type,omitempty" yaml:"type,omitempty"`
	Formula string `json:"formula,omitempty" yaml:"formula,omitempty"`
	Width   int    `json:"width,omitempty" yaml:"width,omitempty"`
	Hidden  bool   `json:"hidden,omitempty" yaml:"hidden,omitempty"`
}

type BaseSpec struct {
	Folder        string       `json:"folder,omitempty" yaml:"folder,omitempty"`
	Tag           string       `json:"tag,omitempty" yaml:"tag,omitempty"`
	Audience      string       `json:"audience,omitempty" yaml:"audience,omitempty"`
	Text          string       `json:"text,omitempty" yaml:"text,omitempty"`
	Kind          string       `json:"kind,omitempty" yaml:"kind,omitempty"`
	IncludeAgent  bool         `json:"include_agent,omitempty" yaml:"include_agent,omitempty"`
	View          string       `json:"view,omitempty" yaml:"view,omitempty"`
	Filters       []BaseFilter `json:"filters,omitempty" yaml:"filters,omitempty"`
	Sort          []BaseSort   `json:"sort,omitempty" yaml:"sort,omitempty"`
	Columns       []BaseColumn `json:"columns,omitempty" yaml:"columns,omitempty"`
	GroupBy       string       `json:"group_by,omitempty" yaml:"group_by,omitempty"`
	BoardColumns  []string     `json:"board_columns,omitempty" yaml:"board_columns,omitempty"`
	CoverProperty string       `json:"cover_property,omitempty" yaml:"cover_property,omitempty"`
	Limit         int          `json:"limit,omitempty" yaml:"limit,omitempty"`
}

type KnowledgeBase struct {
	ID          uuid.UUID `json:"id"`
	Name        string    `json:"name"`
	Description string    `json:"description"`
	Folder      string    `json:"folder"`
	ViewType    string    `json:"view_type"`
	Spec        BaseSpec  `json:"spec"`
	CreatedAt   time.Time `json:"created_at"`
	UpdatedAt   time.Time `json:"updated_at"`
}

type BaseInput struct {
	Name        string   `json:"name"`
	Description string   `json:"description,omitempty"`
	Folder      string   `json:"folder,omitempty"`
	ViewType    string   `json:"view_type,omitempty"`
	Spec        BaseSpec `json:"spec"`
}

type BaseRow struct {
	ID         uuid.UUID            `json:"id"`
	Title      string               `json:"title"`
	Path       string               `json:"path"`
	Folder     string               `json:"folder"`
	Audience   string               `json:"audience"`
	Summary    string               `json:"summary"`
	Kind       string               `json:"kind"`
	Properties artifacts.Properties `json:"properties"`
	Computed   map[string]any       `json:"computed"`
	Tags       []string             `json:"tags"`
	WordCount  int                  `json:"word_count"`
	Pending    int                  `json:"pending"`
	Unresolved int                  `json:"unresolved"`
	CoverURL   string               `json:"cover_url,omitempty"`
	UpdatedAt  time.Time            `json:"updated_at"`
	VersionID  *uuid.UUID           `json:"version_id,omitempty"`
}

type BaseBoardGroup struct {
	Key   string    `json:"key"`
	Label string    `json:"label"`
	Count int       `json:"count"`
	Rows  []BaseRow `json:"rows"`
}

type BaseQueryResult struct {
	BaseID               *uuid.UUID       `json:"base_id,omitempty"`
	Name                 string           `json:"name,omitempty"`
	ViewType             string           `json:"view_type"`
	Spec                 BaseSpec         `json:"spec"`
	Columns              []BaseColumn     `json:"columns"`
	DiscoveredProperties []string         `json:"discovered_properties"`
	Rows                 []BaseRow        `json:"rows"`
	Groups               []BaseBoardGroup `json:"groups,omitempty"`
	Total                int              `json:"total"`
	HasMore              bool             `json:"has_more"`
}

type BasePropertyUpdate struct {
	PageID uuid.UUID      `json:"page_id"`
	Set    map[string]any `json:"set,omitempty"`
	Unset  []string       `json:"unset,omitempty"`
}

// ParseBaseSpec parses a Knowledge Base specification from either JSON or an
// Obsidian-style YAML subset. It never executes arbitrary code or expressions.
func ParseBaseSpec(raw string) (BaseSpec, error) {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return BaseSpec{}, nil
	}

	var doc map[string]any
	if strings.HasPrefix(trimmed, "{") {
		if err := json.Unmarshal([]byte(trimmed), &doc); err != nil {
			return BaseSpec{}, apperr.Invalid("spec", "invalid JSON base spec: %v", err)
		}
	} else {
		if err := yaml.Unmarshal([]byte(trimmed), &doc); err != nil {
			return BaseSpec{}, apperr.Invalid("spec", "invalid YAML base spec: %v", err)
		}
	}
	if doc == nil {
		return BaseSpec{}, nil
	}

	var spec BaseSpec
	spec.Folder = strings.Trim(asString(doc["folder"]), "/")
	spec.Tag = strings.TrimPrefix(strings.TrimSpace(asString(doc["tag"])), "#")
	spec.Audience = strings.TrimSpace(asString(doc["audience"]))
	spec.Text = strings.TrimSpace(asString(doc["text"]))
	spec.Kind = strings.TrimSpace(asString(doc["kind"]))
	spec.IncludeAgent = asBool(doc["include_agent"])
	spec.View = strings.TrimSpace(asString(doc["view"]))
	if spec.View == "" {
		spec.View = strings.TrimSpace(asString(doc["view_type"]))
	}
	spec.GroupBy = strings.TrimSpace(asString(doc["group_by"]))
	spec.CoverProperty = strings.TrimSpace(asString(doc["cover_property"]))
	if v, ok := doc["limit"]; ok {
		n, ok := asInt(v)
		if !ok {
			return BaseSpec{}, apperr.Invalid("limit", "must be an integer")
		}
		spec.Limit = n
	}

	if v, ok := doc["board_columns"]; ok && v != nil {
		cols, err := parseStringList(v)
		if err != nil {
			return BaseSpec{}, apperr.Invalid("board_columns", "%v", err)
		}
		spec.BoardColumns = cols
	}
	if v, ok := doc["columns"]; ok && v != nil {
		cols, err := parseBaseColumns(v)
		if err != nil {
			return BaseSpec{}, apperr.Invalid("columns", "%v", err)
		}
		spec.Columns = cols
	}
	if v, ok := doc["filters"]; ok && v != nil {
		filters, err := parseBaseFilters(v)
		if err != nil {
			return BaseSpec{}, apperr.Invalid("filters", "%v", err)
		}
		spec.Filters = filters
	}
	if v, ok := doc["sort"]; ok && v != nil {
		sorts, err := parseBaseSorts(v)
		if err != nil {
			return BaseSpec{}, apperr.Invalid("sort", "%v", err)
		}
		spec.Sort = sorts
	}

	if err := validateBaseSpec(&spec); err != nil {
		return BaseSpec{}, err
	}
	return spec, nil
}

func validateBaseSpec(spec *BaseSpec) error {
	if spec.View != "" {
		v, err := normalizeBaseViewType(spec.View)
		if err != nil {
			return err
		}
		spec.View = v
	}
	for i := range spec.Filters {
		spec.Filters[i].Field = strings.TrimSpace(spec.Filters[i].Field)
		op := normalizeFilterOp(spec.Filters[i].Op)
		if op == "" {
			return apperr.Invalid("filters", "unsupported filter operator %q", spec.Filters[i].Op)
		}
		spec.Filters[i].Op = op
		if spec.Filters[i].Field == "" && op != "has_tag" {
			return apperr.Invalid("filters", "filter field is required")
		}
	}
	for i := range spec.Sort {
		spec.Sort[i].Field = strings.TrimSpace(spec.Sort[i].Field)
		if spec.Sort[i].Field == "" {
			return apperr.Invalid("sort", "sort field is required")
		}
		dir := strings.ToLower(strings.TrimSpace(spec.Sort[i].Dir))
		switch dir {
		case "", "asc":
			spec.Sort[i].Dir = "asc"
		case "desc":
			spec.Sort[i].Dir = "desc"
		default:
			return apperr.Invalid("sort", "sort dir must be asc or desc")
		}
	}
	return nil
}

func normalizeBaseViewType(raw string) (string, error) {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "", BaseViewTable:
		return BaseViewTable, nil
	case BaseViewBoard:
		return BaseViewBoard, nil
	case BaseViewGallery:
		return BaseViewGallery, nil
	default:
		return "", apperr.Invalid("view_type", "must be table, board, or gallery")
	}
}

func parseStringList(v any) ([]string, error) {
	switch x := v.(type) {
	case []string:
		out := make([]string, 0, len(x))
		for _, s := range x {
			if s = strings.TrimSpace(s); s != "" {
				out = append(out, s)
			}
		}
		return out, nil
	case []any:
		out := make([]string, 0, len(x))
		for _, item := range x {
			s := strings.TrimSpace(asString(item))
			if s != "" {
				out = append(out, s)
			}
		}
		return out, nil
	case string:
		parts := strings.Split(x, ",")
		out := make([]string, 0, len(parts))
		for _, p := range parts {
			if p = strings.TrimSpace(p); p != "" {
				out = append(out, p)
			}
		}
		return out, nil
	default:
		return nil, fmt.Errorf("expected a list of strings")
	}
}

func parseBaseColumns(v any) ([]BaseColumn, error) {
	items, ok := v.([]any)
	if !ok {
		return nil, fmt.Errorf("expected a list of column names or objects")
	}
	out := make([]BaseColumn, 0, len(items))
	for _, item := range items {
		switch x := item.(type) {
		case string:
			key := strings.TrimSpace(x)
			if key == "" {
				continue
			}
			col := BaseColumn{Key: key, Label: humanizeColumnKey(key)}
			if isKnownFormula(key) {
				col.Type = "computed"
				col.Formula = key
			}
			out = append(out, col)
		case map[string]any:
			key := strings.TrimSpace(asString(x["key"]))
			if key == "" {
				key = strings.TrimSpace(asString(x["field"]))
			}
			if key == "" {
				return nil, fmt.Errorf("column object missing key")
			}
			col := BaseColumn{
				Key:     key,
				Label:   strings.TrimSpace(asString(x["label"])),
				Type:    strings.TrimSpace(asString(x["type"])),
				Formula: strings.TrimSpace(asString(x["formula"])),
				Hidden:  asBool(x["hidden"]),
			}
			if w, ok := asInt(x["width"]); ok && w > 0 {
				col.Width = w
			}
			if col.Label == "" {
				col.Label = humanizeColumnKey(col.Key)
			}
			if col.Formula != "" && col.Type == "" {
				col.Type = "computed"
			}
			out = append(out, col)
		default:
			return nil, fmt.Errorf("column entry must be a string or object")
		}
	}
	return out, nil
}

var shorthandFilterRe = regexp.MustCompile(`^([A-Za-z0-9_.-]+)\s+(==|!=|>=|<=|>|<|eq|neq|contains|not_contains|gt|gte|lt|lte|has_tag|is_empty|not_empty)(?:\s+(.*))?$`)

func parseBaseFilters(v any) ([]BaseFilter, error) {
	items, ok := v.([]any)
	if !ok {
		return nil, fmt.Errorf("expected a list of filters")
	}
	out := make([]BaseFilter, 0, len(items))
	for _, item := range items {
		switch x := item.(type) {
		case map[string]any:
			out = append(out, BaseFilter{
				Field: strings.TrimSpace(asString(x["field"])),
				Op:    strings.TrimSpace(asString(x["op"])),
				Value: x["value"],
			})
		case string:
			s := strings.TrimSpace(x)
			if s == "" {
				continue
			}
			m := shorthandFilterRe.FindStringSubmatch(s)
			if len(m) == 0 {
				return nil, fmt.Errorf("cannot parse filter %q", s)
			}
			valStr := strings.TrimSpace(m[3])
			valStr = strings.Trim(valStr, `"'`)
			var val any
			if valStr != "" {
				val = valStr
			}
			out = append(out, BaseFilter{Field: m[1], Op: m[2], Value: val})
		default:
			return nil, fmt.Errorf("filter entry must be an object or expression string")
		}
	}
	return out, nil
}

func parseBaseSorts(v any) ([]BaseSort, error) {
	items, ok := v.([]any)
	if !ok {
		return nil, fmt.Errorf("expected a list of sort entries")
	}
	out := make([]BaseSort, 0, len(items))
	for _, item := range items {
		switch x := item.(type) {
		case map[string]any:
			out = append(out, BaseSort{
				Field: strings.TrimSpace(asString(x["field"])),
				Dir:   strings.TrimSpace(asString(x["dir"])),
			})
		case string:
			s := strings.TrimSpace(x)
			if s == "" {
				continue
			}
			dir := "asc"
			if strings.HasPrefix(s, "-") {
				dir = "desc"
				s = strings.TrimSpace(s[1:])
			} else if parts := strings.Fields(s); len(parts) == 2 {
				s = parts[0]
				dir = strings.ToLower(parts[1])
			}
			out = append(out, BaseSort{Field: s, Dir: dir})
		default:
			return nil, fmt.Errorf("sort entry must be a string or object")
		}
	}
	return out, nil
}

// EvaluateBase queries Knowledge pages visible to the caller in ctx, applies
// deterministic computed columns, filters, sorting, cover resolution, column
// discovery, and optional board grouping.
func EvaluateBase(ctx context.Context, pool *pgxpool.Pool, q *store.Queries, ws uuid.UUID, spec BaseSpec) (BaseQueryResult, error) {
	if err := validateBaseSpec(&spec); err != nil {
		return BaseQueryResult{}, err
	}
	viewType, err := normalizeBaseViewType(spec.View)
	if err != nil {
		return BaseQueryResult{}, err
	}
	spec.View = viewType

	limit := spec.Limit
	if limit <= 0 {
		limit = defaultBaseLimit
	}
	if limit > maxBaseLimit {
		limit = maxBaseLimit
	}
	spec.Limit = limit

	// QueryPages caps each SQL call at 200 rows; loop offsets up to fetchCap.
	fetchCap := limit + 1
	if len(spec.Filters) > 0 || len(spec.Sort) > 0 {
		fetchCap = maxBaseLimit + 1
	}

	var fetched []PageRow
	sourceHasMore := false
	for offset := 0; len(fetched) < fetchCap; {
		batchLimit := min(200, fetchCap-len(fetched))
		tbl, err := QueryPages(ctx, q, ws, PageQuery{
			Text:         spec.Text,
			Folder:       spec.Folder,
			Tag:          spec.Tag,
			Audience:     spec.Audience,
			Kind:         spec.Kind,
			IncludeAgent: spec.IncludeAgent,
			Limit:        batchLimit,
			Offset:       offset,
		})
		if err != nil {
			return BaseQueryResult{}, err
		}
		fetched = append(fetched, tbl.Rows...)
		if !tbl.HasMore || len(tbl.Rows) == 0 {
			break
		}
		offset += len(tbl.Rows)
		if len(fetched) >= fetchCap {
			sourceHasMore = true
			break
		}
	}

	now := time.Now().UTC()
	rows := make([]BaseRow, 0, len(fetched))
	for _, p := range fetched {
		row := buildBaseRow(p, spec, now)
		if matchesAllBaseFilters(row, spec.Filters) {
			rows = append(rows, row)
		}
	}

	sortBaseRows(rows, spec.Sort)

	total := len(rows)
	hasMore := sourceHasMore
	if len(rows) > limit {
		rows = rows[:limit]
		hasMore = true
	}

	if err := populateBaseCovers(ctx, pool, ws, rows, spec.CoverProperty); err != nil {
		return BaseQueryResult{}, err
	}

	discovered := discoverBaseProperties(rows)
	columns := resolveBaseColumns(spec.Columns, discovered, rows)

	res := BaseQueryResult{
		ViewType:             viewType,
		Spec:                 spec,
		Columns:              columns,
		DiscoveredProperties: discovered,
		Rows:                 rows,
		Total:                total,
		HasMore:              hasMore,
	}

	groupBy := strings.TrimSpace(spec.GroupBy)
	if groupBy == "" && viewType == BaseViewBoard {
		groupBy = inferBoardGroupBy(discovered)
	}
	if groupBy != "" {
		res.Groups = groupBaseRows(rows, groupBy, spec.BoardColumns)
	}

	return res, nil
}

func buildBaseRow(p PageRow, spec BaseSpec, now time.Time) BaseRow {
	props := p.Properties
	if props == nil {
		props = artifacts.Properties{}
	}
	row := BaseRow{
		ID:         p.ID,
		Title:      p.Title,
		Path:       p.Path,
		Folder:     pathFolder(p.Path),
		Audience:   p.Audience,
		Summary:    p.Summary,
		Kind:       p.Kind,
		Properties: props,
		Computed:   map[string]any{},
		Tags:       extractTagsFromProperties(props),
		WordCount:  p.WordCount,
		Pending:    p.Pending,
		Unresolved: p.Unresolved,
		UpdatedAt:  p.Updated,
		VersionID:  p.Version,
	}
	row.Computed["word_count"] = p.WordCount
	row.Computed["reading_minutes"] = readingMinutes(p.WordCount)

	for _, col := range spec.Columns {
		formula := strings.TrimSpace(col.Formula)
		if formula == "" && (col.Type == "computed" || isKnownFormula(col.Key)) {
			formula = col.Key
		}
		if formula != "" {
			if val, ok := evalBaseFormula(formula, row, now); ok {
				row.Computed[col.Key] = val
			}
		}
	}
	return row
}

func pathFolder(p string) string {
	p = strings.Trim(p, "/")
	if idx := strings.LastIndex(p, "/"); idx > 0 {
		return p[:idx]
	}
	return ""
}

func extractTagsFromProperties(props artifacts.Properties) []string {
	if props == nil {
		return []string{}
	}
	raw, ok := props["tags"]
	if !ok || raw == nil {
		return []string{}
	}
	out := []string{}
	add := func(s string) {
		s = strings.TrimPrefix(strings.TrimSpace(s), "#")
		if s != "" && !slices.Contains(out, s) {
			out = append(out, s)
		}
	}
	switch v := raw.(type) {
	case []string:
		for _, s := range v {
			add(s)
		}
	case []any:
		for _, item := range v {
			add(asString(item))
		}
	case string:
		for _, part := range strings.Split(v, ",") {
			add(part)
		}
	}
	return out
}

func readingMinutes(wordCount int) int {
	if wordCount <= 0 {
		return 0
	}
	return int(math.Ceil(float64(wordCount) / 220.0))
}

var targetPctRe = regexp.MustCompile(`(?i)^target_pct\(\s*([0-9]+(?:\.[0-9]+)?)\s*\)$`)

func isKnownFormula(name string) bool {
	f := strings.ToLower(strings.TrimSpace(name))
	switch f {
	case "word_count", "reading_minutes", "property_count", "pending", "unresolved", "updated_age_days":
		return true
	}
	return targetPctRe.MatchString(f)
}

func evalBaseFormula(formula string, row BaseRow, now time.Time) (any, bool) {
	f := strings.ToLower(strings.TrimSpace(formula))
	switch f {
	case "word_count":
		return row.WordCount, true
	case "reading_minutes":
		return readingMinutes(row.WordCount), true
	case "property_count":
		return len(row.Properties), true
	case "pending":
		return row.Pending, true
	case "unresolved":
		return row.Unresolved, true
	case "updated_age_days":
		if row.UpdatedAt.IsZero() {
			return 0, true
		}
		days := int(math.Floor(now.Sub(row.UpdatedAt).Hours() / 24.0))
		if days < 0 {
			days = 0
		}
		return days, true
	}
	if m := targetPctRe.FindStringSubmatch(f); len(m) == 2 {
		target, err := strconv.ParseFloat(m[1], 64)
		if err != nil || target <= 0 {
			return 0, true
		}
		pct := int(math.Round(float64(row.WordCount) / target * 100.0))
		if pct < 0 {
			pct = 0
		}
		if pct > 100 {
			pct = 100
		}
		return pct, true
	}
	return nil, false
}

func normalizeFilterOp(op string) string {
	switch strings.ToLower(strings.TrimSpace(op)) {
	case "eq", "=", "==":
		return "eq"
	case "neq", "!=":
		return "neq"
	case "contains":
		return "contains"
	case "not_contains":
		return "not_contains"
	case "gt", ">":
		return "gt"
	case "gte", ">=":
		return "gte"
	case "lt", "<":
		return "lt"
	case "lte", "<=":
		return "lte"
	case "is_empty":
		return "is_empty"
	case "not_empty":
		return "not_empty"
	case "has_tag":
		return "has_tag"
	default:
		return ""
	}
}

func baseRowFieldValue(row BaseRow, field string) any {
	key := strings.TrimSpace(field)
	switch strings.ToLower(key) {
	case "title":
		return row.Title
	case "path":
		return row.Path
	case "folder":
		return row.Folder
	case "audience":
		return row.Audience
	case "summary":
		return row.Summary
	case "kind":
		return row.Kind
	case "word_count":
		return row.WordCount
	case "pending":
		return row.Pending
	case "unresolved":
		return row.Unresolved
	case "updated_at":
		return row.UpdatedAt
	case "tags":
		return row.Tags
	}
	if v, ok := row.Computed[key]; ok {
		return v
	}
	if v, ok := row.Properties[key]; ok {
		return v
	}
	for k, v := range row.Properties {
		if strings.EqualFold(k, key) {
			return v
		}
	}
	return nil
}

func matchesAllBaseFilters(row BaseRow, filters []BaseFilter) bool {
	for _, f := range filters {
		if !matchesBaseFilter(row, f) {
			return false
		}
	}
	return true
}

func matchesBaseFilter(row BaseRow, f BaseFilter) bool {
	op := normalizeFilterOp(f.Op)
	if op == "has_tag" {
		want := strings.TrimPrefix(strings.TrimSpace(asString(f.Value)), "#")
		if want == "" {
			return false
		}
		tags := row.Tags
		if f.Field != "" && !strings.EqualFold(f.Field, "tags") {
			tags = valueAsStringSlice(baseRowFieldValue(row, f.Field))
		}
		for _, t := range tags {
			if strings.EqualFold(strings.TrimPrefix(t, "#"), want) {
				return true
			}
		}
		return false
	}

	val := baseRowFieldValue(row, f.Field)
	switch op {
	case "is_empty":
		return isEmptyBaseValue(val)
	case "not_empty":
		return !isEmptyBaseValue(val)
	case "eq":
		return baseValuesEqual(val, f.Value)
	case "neq":
		return !baseValuesEqual(val, f.Value)
	case "contains":
		return baseValueContains(val, f.Value)
	case "not_contains":
		return !baseValueContains(val, f.Value)
	case "gt", "gte", "lt", "lte":
		if isEmptyBaseValue(val) || isEmptyBaseValue(f.Value) {
			return false
		}
		cmp := compareBaseValues(val, f.Value)
		switch op {
		case "gt":
			return cmp > 0
		case "gte":
			return cmp >= 0
		case "lt":
			return cmp < 0
		case "lte":
			return cmp <= 0
		}
	}
	return false
}

func isEmptyBaseValue(v any) bool {
	if v == nil {
		return true
	}
	switch x := v.(type) {
	case string:
		return strings.TrimSpace(x) == ""
	case []string:
		return len(x) == 0
	case []any:
		return len(x) == 0
	case map[string]any:
		return len(x) == 0
	case time.Time:
		return x.IsZero()
	}
	return false
}

func baseValuesEqual(actual, target any) bool {
	if isEmptyBaseValue(actual) && isEmptyBaseValue(target) {
		return true
	}
	if isEmptyBaseValue(actual) || isEmptyBaseValue(target) {
		return false
	}
	if slice := valueAsStringSlice(actual); slice != nil {
		want := strings.TrimSpace(asString(target))
		for _, item := range slice {
			if strings.EqualFold(strings.TrimSpace(item), want) {
				return true
			}
		}
		return false
	}
	if a, okA := asFloat(actual); okA {
		if b, okB := asFloat(target); okB {
			return a == b
		}
	}
	if a, okA := actual.(bool); okA {
		if b, okB := target.(bool); okB {
			return a == b
		}
		return strings.EqualFold(strconv.FormatBool(a), strings.TrimSpace(asString(target)))
	}
	return strings.EqualFold(strings.TrimSpace(asString(actual)), strings.TrimSpace(asString(target)))
}

func baseValueContains(actual, target any) bool {
	needle := strings.ToLower(strings.TrimSpace(asString(target)))
	if needle == "" {
		return true
	}
	if slice := valueAsStringSlice(actual); slice != nil {
		for _, item := range slice {
			if strings.Contains(strings.ToLower(item), needle) {
				return true
			}
		}
		return false
	}
	return strings.Contains(strings.ToLower(asString(actual)), needle)
}

func compareBaseValues(a, b any) int {
	if fa, okA := asFloat(a); okA {
		if fb, okB := asFloat(b); okB {
			switch {
			case fa < fb:
				return -1
			case fa > fb:
				return 1
			default:
				return 0
			}
		}
	}
	if ta, okA := asTime(a); okA {
		if tb, okB := asTime(b); okB {
			switch {
			case ta.Before(tb):
				return -1
			case ta.After(tb):
				return 1
			default:
				return 0
			}
		}
	}
	sa := strings.ToLower(strings.TrimSpace(asString(a)))
	sb := strings.ToLower(strings.TrimSpace(asString(b)))
	return strings.Compare(sa, sb)
}

func sortBaseRows(rows []BaseRow, sorts []BaseSort) {
	if len(rows) <= 1 {
		return
	}
	slices.SortStableFunc(rows, func(a, b BaseRow) int {
		for _, s := range sorts {
			va := baseRowFieldValue(a, s.Field)
			vb := baseRowFieldValue(b, s.Field)
			emptyA := isEmptyBaseValue(va)
			emptyB := isEmptyBaseValue(vb)
			if emptyA && emptyB {
				continue
			}
			// Keep empty values at the end regardless of sort direction.
			if emptyA {
				return 1
			}
			if emptyB {
				return -1
			}
			cmp := compareBaseValues(va, vb)
			if cmp != 0 {
				if strings.EqualFold(s.Dir, "desc") {
					return -cmp
				}
				return cmp
			}
		}
		if !a.UpdatedAt.Equal(b.UpdatedAt) {
			if a.UpdatedAt.After(b.UpdatedAt) {
				return -1
			}
			return 1
		}
		if c := strings.Compare(strings.ToLower(a.Title), strings.ToLower(b.Title)); c != 0 {
			return c
		}
		return strings.Compare(a.ID.String(), b.ID.String())
	})
}

var attachmentUUIDRe = regexp.MustCompile(`attachment:([0-9a-fA-F-]{36})`)

func resolveCoverPropertyValue(val any) string {
	s := strings.TrimSpace(asString(val))
	if s == "" {
		return ""
	}
	if strings.HasPrefix(s, "/api/v1/") || strings.HasPrefix(s, "https://") || strings.HasPrefix(s, "http://") {
		return s
	}
	if m := attachmentUUIDRe.FindStringSubmatch(s); len(m) == 2 {
		if id, err := uuid.Parse(m[1]); err == nil {
			return "/api/v1/knowledge/assets/" + id.String()
		}
	}
	if id, err := uuid.Parse(s); err == nil {
		return "/api/v1/knowledge/assets/" + id.String()
	}
	return ""
}

func populateBaseCovers(ctx context.Context, pool *pgxpool.Pool, ws uuid.UUID, rows []BaseRow, coverProp string) error {
	if len(rows) == 0 {
		return nil
	}
	needAsset := make([]uuid.UUID, 0, len(rows))
	versionIdx := make(map[uuid.UUID][]int, len(rows))
	for i := range rows {
		if coverProp != "" {
			if u := resolveCoverPropertyValue(baseRowFieldValue(rows[i], coverProp)); u != "" {
				rows[i].CoverURL = u
				continue
			}
		}
		for _, fallbackKey := range []string{"cover", "image"} {
			if u := resolveCoverPropertyValue(rows[i].Properties[fallbackKey]); u != "" {
				rows[i].CoverURL = u
				break
			}
		}
		if rows[i].CoverURL == "" && rows[i].VersionID != nil {
			vid := *rows[i].VersionID
			if _, seen := versionIdx[vid]; !seen {
				needAsset = append(needAsset, vid)
			}
			versionIdx[vid] = append(versionIdx[vid], i)
		}
	}
	if len(needAsset) == 0 || pool == nil {
		return nil
	}

	dbRows, err := pool.Query(ctx, `
SELECT DISTINCT ON (r.version_id) r.version_id, a.id
FROM page_asset_refs r
JOIN knowledge_assets a ON a.id = r.asset_id
WHERE r.version_id = ANY($1::uuid[])
  AND a.workspace_id = $2
  AND a.content_type LIKE 'image/%'
ORDER BY r.version_id, a.created_at ASC, a.id ASC
`, needAsset, ws)
	if err != nil {
		return err
	}
	defer dbRows.Close()

	for dbRows.Next() {
		var vid, assetID uuid.UUID
		if err := dbRows.Scan(&vid, &assetID); err != nil {
			return err
		}
		url := "/api/v1/knowledge/assets/" + assetID.String()
		for _, idx := range versionIdx[vid] {
			if rows[idx].CoverURL == "" {
				rows[idx].CoverURL = url
			}
		}
	}
	return dbRows.Err()
}

func discoverBaseProperties(rows []BaseRow) []string {
	seen := map[string]struct{}{}
	for _, r := range rows {
		for k := range r.Properties {
			if k != "" {
				seen[k] = struct{}{}
			}
		}
	}
	out := make([]string, 0, len(seen))
	for k := range seen {
		out = append(out, k)
	}
	slices.Sort(out)
	return out
}

func resolveBaseColumns(specCols []BaseColumn, discovered []string, rows []BaseRow) []BaseColumn {
	if len(specCols) > 0 {
		out := make([]BaseColumn, len(specCols))
		copy(out, specCols)
		for i := range out {
			if out[i].Label == "" {
				out[i].Label = humanizeColumnKey(out[i].Key)
			}
			if out[i].Type == "" {
				out[i].Type = inferColumnType(out[i].Key, rows)
			}
		}
		return out
	}

	cols := []BaseColumn{
		{Key: "title", Label: "Title", Type: "text"},
	}
	added := 0
	for _, k := range discovered {
		if added >= 8 {
			break
		}
		if strings.EqualFold(k, "zettel_id") || strings.EqualFold(k, "aliases") {
			continue
		}
		cols = append(cols, BaseColumn{
			Key:   k,
			Label: humanizeColumnKey(k),
			Type:  inferColumnType(k, rows),
		})
		added++
	}
	cols = append(cols,
		BaseColumn{Key: "word_count", Label: "Words", Type: "computed", Formula: "word_count"},
		BaseColumn{Key: "updated_at", Label: "Updated", Type: "date"},
	)
	return cols
}

func inferColumnType(key string, rows []BaseRow) string {
	switch strings.ToLower(key) {
	case "tags":
		return "tags"
	case "updated_at":
		return "date"
	case "word_count", "reading_minutes", "property_count", "pending", "unresolved", "updated_age_days":
		return "computed"
	}
	if isKnownFormula(key) {
		return "computed"
	}
	for _, r := range rows {
		v, ok := r.Properties[key]
		if !ok || isEmptyBaseValue(v) {
			continue
		}
		switch x := v.(type) {
		case bool:
			return "checkbox"
		case int, int32, int64, float32, float64:
			return "number"
		case []string, []any:
			return "tags"
		case string:
			if _, ok := asTime(x); ok && len(strings.TrimSpace(x)) >= 10 {
				return "date"
			}
			return "text"
		}
	}
	return "text"
}

func inferBoardGroupBy(discovered []string) string {
	for _, k := range discovered {
		if strings.EqualFold(k, "status") {
			return k
		}
	}
	skip := map[string]bool{"tags": true, "aliases": true, "cover": true, "image": true, "zettel_id": true, "source": true, "source_title": true}
	for _, k := range discovered {
		if !skip[strings.ToLower(k)] {
			return k
		}
	}
	return "audience"
}

func groupBaseRows(rows []BaseRow, groupBy string, boardCols []string) []BaseBoardGroup {
	buckets := map[string][]BaseRow{}
	canonicalLabel := map[string]string{}
	for _, r := range rows {
		raw := strings.TrimSpace(asString(baseRowFieldValue(r, groupBy)))
		norm := strings.ToLower(raw)
		if raw == "" {
			norm = ""
		} else if _, ok := canonicalLabel[norm]; !ok {
			canonicalLabel[norm] = raw
		}
		buckets[norm] = append(buckets[norm], r)
	}

	used := map[string]bool{}
	groups := make([]BaseBoardGroup, 0, len(boardCols)+len(buckets))

	// 1. Honor explicit board_columns ordering first (including empty lanes).
	for _, col := range boardCols {
		label := strings.TrimSpace(col)
		if label == "" {
			continue
		}
		norm := strings.ToLower(label)
		if used[norm] {
			continue
		}
		used[norm] = true
		laneRows := buckets[norm]
		if laneRows == nil {
			laneRows = []BaseRow{}
		}
		groups = append(groups, BaseBoardGroup{
			Key:   label,
			Label: label,
			Count: len(laneRows),
			Rows:  laneRows,
		})
	}

	// 2. Extra non-empty values, sorted alphabetically.
	extra := make([]string, 0, len(buckets))
	for norm := range buckets {
		if norm == "" || used[norm] {
			continue
		}
		extra = append(extra, norm)
	}
	slices.Sort(extra)
	for _, norm := range extra {
		label := canonicalLabel[norm]
		laneRows := buckets[norm]
		groups = append(groups, BaseBoardGroup{
			Key:   label,
			Label: label,
			Count: len(laneRows),
			Rows:  laneRows,
		})
	}

	// 3. Unassigned lane for rows with empty group values.
	if unassigned := buckets[""]; len(unassigned) > 0 {
		groups = append(groups, BaseBoardGroup{
			Key:   "",
			Label: "Unassigned",
			Count: len(unassigned),
			Rows:  unassigned,
		})
	}

	return groups
}

// ------------------------------------------------------------ CRUD

func ListBases(ctx context.Context, pool *pgxpool.Pool, ws uuid.UUID) ([]KnowledgeBase, error) {
	rows, err := pool.Query(ctx, `
SELECT id, name, description, folder, view_type, spec, created_at, updated_at
FROM knowledge_bases
WHERE workspace_id = $1
ORDER BY updated_at DESC, id DESC
`, ws)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []KnowledgeBase{}
	for rows.Next() {
		b, err := scanKnowledgeBase(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, b)
	}
	return out, rows.Err()
}

func GetBase(ctx context.Context, pool *pgxpool.Pool, ws, id uuid.UUID) (KnowledgeBase, error) {
	row := pool.QueryRow(ctx, `
SELECT id, name, description, folder, view_type, spec, created_at, updated_at
FROM knowledge_bases
WHERE id = $1 AND workspace_id = $2
`, id, ws)
	b, err := scanKnowledgeBase(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return KnowledgeBase{}, apperr.ErrNotFound
	}
	return b, err
}

func GetBaseByName(ctx context.Context, pool *pgxpool.Pool, ws uuid.UUID, name string) (KnowledgeBase, error) {
	name = strings.TrimSpace(name)
	if name == "" {
		return KnowledgeBase{}, apperr.Invalid("name", "is required")
	}
	row := pool.QueryRow(ctx, `
SELECT id, name, description, folder, view_type, spec, created_at, updated_at
FROM knowledge_bases
WHERE workspace_id = $1 AND lower(name) = lower($2)
ORDER BY updated_at DESC
LIMIT 1
`, ws, name)
	b, err := scanKnowledgeBase(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return KnowledgeBase{}, apperr.ErrNotFound
	}
	return b, err
}

func CreateBase(ctx context.Context, pool *pgxpool.Pool, ws uuid.UUID, createdBy *uuid.UUID, in BaseInput) (KnowledgeBase, error) {
	name, viewType, folder, specRaw, err := normalizeBaseInput(in)
	if err != nil {
		return KnowledgeBase{}, err
	}
	row := pool.QueryRow(ctx, `
INSERT INTO knowledge_bases (workspace_id, created_by, name, description, folder, view_type, spec)
VALUES ($1, $2, $3, $4, $5, $6, $7)
RETURNING id, name, description, folder, view_type, spec, created_at, updated_at
`, ws, createdBy, name, strings.TrimSpace(in.Description), folder, viewType, specRaw)
	return scanKnowledgeBase(row)
}

func UpdateBase(ctx context.Context, pool *pgxpool.Pool, ws, id uuid.UUID, in BaseInput) (KnowledgeBase, error) {
	name, viewType, folder, specRaw, err := normalizeBaseInput(in)
	if err != nil {
		return KnowledgeBase{}, err
	}
	row := pool.QueryRow(ctx, `
UPDATE knowledge_bases
SET name = $3,
    description = $4,
    folder = $5,
    view_type = $6,
    spec = $7,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2
RETURNING id, name, description, folder, view_type, spec, created_at, updated_at
`, id, ws, name, strings.TrimSpace(in.Description), folder, viewType, specRaw)
	b, err := scanKnowledgeBase(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return KnowledgeBase{}, apperr.ErrNotFound
	}
	return b, err
}

func DeleteBase(ctx context.Context, pool *pgxpool.Pool, ws, id uuid.UUID) error {
	tag, err := pool.Exec(ctx, `
DELETE FROM knowledge_bases
WHERE id = $1 AND workspace_id = $2
`, id, ws)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

func (s *Service) ListBases(ctx context.Context, ws uuid.UUID) ([]KnowledgeBase, error) {
	return ListBases(ctx, s.Pool, ws)
}

func (s *Service) GetBase(ctx context.Context, ws, id uuid.UUID) (KnowledgeBase, error) {
	return GetBase(ctx, s.Pool, ws, id)
}

func (s *Service) GetBaseByName(ctx context.Context, ws uuid.UUID, name string) (KnowledgeBase, error) {
	return GetBaseByName(ctx, s.Pool, ws, name)
}

func (s *Service) CreateBase(ctx context.Context, ws uuid.UUID, createdBy *uuid.UUID, in BaseInput) (KnowledgeBase, error) {
	return CreateBase(ctx, s.Pool, ws, createdBy, in)
}

func (s *Service) UpdateBase(ctx context.Context, ws, id uuid.UUID, in BaseInput) (KnowledgeBase, error) {
	return UpdateBase(ctx, s.Pool, ws, id, in)
}

func (s *Service) DeleteBase(ctx context.Context, ws, id uuid.UUID) error {
	return DeleteBase(ctx, s.Pool, ws, id)
}

func normalizeBaseInput(in BaseInput) (name, viewType, folder string, specRaw []byte, err error) {
	name = strings.TrimSpace(in.Name)
	if name == "" || len([]rune(name)) > 200 {
		return "", "", "", nil, apperr.Invalid("name", "must be 1–200 characters")
	}
	vt := strings.TrimSpace(in.ViewType)
	if vt == "" {
		vt = in.Spec.View
	}
	viewType, err = normalizeBaseViewType(vt)
	if err != nil {
		return "", "", "", nil, err
	}
	spec := in.Spec
	if err := validateBaseSpec(&spec); err != nil {
		return "", "", "", nil, err
	}
	folder = strings.Trim(strings.TrimSpace(in.Folder), "/")
	if folder == "" {
		folder = strings.Trim(strings.TrimSpace(spec.Folder), "/")
	}
	if spec.Folder == "" && folder != "" {
		spec.Folder = folder
	}
	if spec.View == "" {
		spec.View = viewType
	}
	specRaw, err = json.Marshal(spec)
	if err != nil {
		return "", "", "", nil, err
	}
	return name, viewType, folder, specRaw, nil
}

type baseRowScanner interface {
	Scan(dest ...any) error
}

func scanKnowledgeBase(row baseRowScanner) (KnowledgeBase, error) {
	var b KnowledgeBase
	var rawSpec []byte
	if err := row.Scan(&b.ID, &b.Name, &b.Description, &b.Folder, &b.ViewType, &rawSpec, &b.CreatedAt, &b.UpdatedAt); err != nil {
		return KnowledgeBase{}, err
	}
	if len(rawSpec) > 0 {
		if err := json.Unmarshal(rawSpec, &b.Spec); err != nil {
			return KnowledgeBase{}, err
		}
	}
	if b.Spec.View == "" {
		b.Spec.View = b.ViewType
	}
	if b.Spec.Folder == "" && b.Folder != "" {
		b.Spec.Folder = b.Folder
	}
	return b, nil
}

// BulkUpdateBasePropertiesAsUser updates frontmatter properties on up to 50
// pages as the signed-in person, versioning each page cleanly via UpdateAsUser.
func BulkUpdateBasePropertiesAsUser(ctx context.Context, svc *Service, ws, userID uuid.UUID, updates []BasePropertyUpdate) ([]BaseRow, error) {
	if len(updates) == 0 || len(updates) > maxBulkBaseCells {
		return nil, apperr.Invalid("updates", "provide 1 to %d updates", maxBulkBaseCells)
	}
	ctx = pageview.Person(ctx, userID)
	q := store.New(svc.Pool)
	now := time.Now().UTC()
	out := make([]BaseRow, 0, len(updates))

	for _, upd := range updates {
		if upd.PageID == uuid.Nil {
			return nil, apperr.Invalid("page_id", "is required")
		}
		_, v, err := OpenPage(ctx, q, ws, upd.PageID.String())
		if err != nil {
			return nil, err
		}
		props := artifacts.DecodeProperties(v.Properties)
		for _, k := range upd.Unset {
			delete(props, strings.TrimSpace(k))
		}
		for k, val := range upd.Set {
			k = strings.TrimSpace(k)
			if k == "" {
				continue
			}
			if val == nil {
				delete(props, k)
			} else {
				props[k] = val
			}
		}
		res, err := svc.UpdateAsUser(ctx, ws, userID, upd.PageID, Save{
			Properties: props,
			Note:       "Updated properties from Base",
		}, nil, nil)
		if err != nil {
			return nil, err
		}

		// Re-read the latest version metadata for the returned BaseRow.
		a, latest, err := OpenPage(ctx, q, ws, res.Note.ID.String())
		if err != nil {
			return nil, err
		}
		kind := "document"
		if a.SheetWorkbookID != nil {
			kind = "sheet"
		} else if a.CanvasID != nil {
			if ck, err := q.CanvasKind(ctx, *a.CanvasID); err == nil {
				kind = PageKind(ck)
			}
		}
		pr := PageRow{
			ID:              a.ID,
			Title:           a.Title,
			Path:            deref(a.Path),
			Audience:        a.Audience,
			Summary:         a.Summary,
			Properties:      artifacts.DecodeProperties(latest.Properties),
			Updated:         a.UpdatedAt,
			Version:         a.CurrentVersionID,
			WordCount:       int(latest.WordCount),
			Kind:            kind,
			CanvasID:        a.CanvasID,
			SheetWorkbookID: a.SheetWorkbookID,
		}
		out = append(out, buildBaseRow(pr, BaseSpec{}, now))
	}

	if err := populateBaseCovers(ctx, svc.Pool, ws, out, ""); err != nil {
		return nil, err
	}
	return out, nil
}

// ------------------------------------------------------------ value helpers

func humanizeColumnKey(key string) string {
	key = strings.TrimSpace(key)
	if key == "" {
		return ""
	}
	switch strings.ToLower(key) {
	case "word_count":
		return "Words"
	case "reading_minutes":
		return "Read Time"
	case "updated_at":
		return "Updated"
	case "updated_age_days":
		return "Age (Days)"
	case "property_count":
		return "Properties"
	}
	parts := strings.FieldsFunc(key, func(r rune) bool { return r == '_' || r == '-' || r == ' ' })
	for i, p := range parts {
		if len(p) > 0 {
			parts[i] = strings.ToUpper(p[:1]) + p[1:]
		}
	}
	return strings.Join(parts, " ")
}

func asString(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case string:
		return x
	case time.Time:
		if x.IsZero() {
			return ""
		}
		return x.UTC().Format(time.RFC3339)
	case bool:
		return strconv.FormatBool(x)
	case int:
		return strconv.Itoa(x)
	case int32:
		return strconv.FormatInt(int64(x), 10)
	case int64:
		return strconv.FormatInt(x, 10)
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	case float32:
		return strconv.FormatFloat(float64(x), 'f', -1, 32)
	case []string:
		return strings.Join(x, ", ")
	case []any:
		parts := make([]string, 0, len(x))
		for _, item := range x {
			if s := strings.TrimSpace(asString(item)); s != "" {
				parts = append(parts, s)
			}
		}
		return strings.Join(parts, ", ")
	default:
		return fmt.Sprint(x)
	}
}

func asBool(v any) bool {
	switch x := v.(type) {
	case bool:
		return x
	case string:
		return strings.EqualFold(strings.TrimSpace(x), "true")
	}
	return false
}

func asInt(v any) (int, bool) {
	switch x := v.(type) {
	case int:
		return x, true
	case int32:
		return int(x), true
	case int64:
		return int(x), true
	case float64:
		if math.Trunc(x) == x {
			return int(x), true
		}
		return 0, false
	case string:
		n, err := strconv.Atoi(strings.TrimSpace(x))
		return n, err == nil
	}
	return 0, false
}

func asFloat(v any) (float64, bool) {
	switch x := v.(type) {
	case int:
		return float64(x), true
	case int32:
		return float64(x), true
	case int64:
		return float64(x), true
	case float32:
		return float64(x), true
	case float64:
		return x, true
	case json.Number:
		f, err := x.Float64()
		return f, err == nil
	case string:
		s := strings.TrimSpace(x)
		if s == "" {
			return 0, false
		}
		f, err := strconv.ParseFloat(s, 64)
		return f, err == nil
	}
	return 0, false
}

func asTime(v any) (time.Time, bool) {
	switch x := v.(type) {
	case time.Time:
		if x.IsZero() {
			return time.Time{}, false
		}
		return x, true
	case string:
		s := strings.TrimSpace(x)
		if len(s) < 10 {
			return time.Time{}, false
		}
		for _, layout := range []string{time.RFC3339Nano, time.RFC3339, "2006-01-02 15:04:05", "2006-01-02"} {
			if t, err := time.Parse(layout, s); err == nil {
				return t, true
			}
		}
	}
	return time.Time{}, false
}

func valueAsStringSlice(v any) []string {
	switch x := v.(type) {
	case []string:
		return x
	case []any:
		out := make([]string, 0, len(x))
		for _, item := range x {
			out = append(out, asString(item))
		}
		return out
	}
	return nil
}
