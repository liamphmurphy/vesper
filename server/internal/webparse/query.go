package webparse

import (
	"fmt"
	"math"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
)

const (
	DefaultLimit   = 50
	MaxLimit       = 200
	maxRegexLength = 256
)

// Filter is a single generic predicate evaluated against each item.
type Filter struct {
	Field         string `json:"field"`
	Op            string `json:"op"`
	Value         any    `json:"value,omitempty"`
	CaseSensitive bool   `json:"case_sensitive,omitempty"`
}

// QueryOptions controls server-side projection, filtering, sorting, and slicing
// over an array of structured items.
type QueryOptions struct {
	Fields       map[string]string
	Where        []Filter
	SinceField   string
	Since        string
	Search       string
	SearchFields []string
	SortBy       string
	SortOrder    string
	Limit        int
	Offset       int
}

// ItemsResult is the bounded result of FilterAndProject.
type ItemsResult struct {
	Items         []any `json:"items"`
	TotalItems    int   `json:"total_items"`
	MatchedItems  int   `json:"matched_items"`
	ReturnedItems int   `json:"returned_items"`
	Truncated     bool  `json:"truncated,omitempty"`
}

// EvalPath evaluates a dot/index/wildcard path expression with optional
// '|'-separated fallback alternatives (e.g. "publishedAt|updated_at",
// "location.name", "tags[].name", "items.0.id").
func EvalPath(root any, expr string) any {
	expr = strings.TrimSpace(expr)
	if expr == "" {
		return root
	}
	for _, alt := range strings.Split(expr, "|") {
		alt = strings.TrimSpace(alt)
		if alt == "" {
			continue
		}
		v := evalSinglePath(root, strings.Split(alt, "."))
		if !isEmptyValue(v) {
			return v
		}
	}
	return nil
}

func evalSinglePath(cur any, segs []string) any {
	if cur == nil || len(segs) == 0 {
		return cur
	}
	seg := segs[0]
	rest := segs[1:]

	// Wildcard array mapping: "tags[]" or bare "[]".
	if strings.HasSuffix(seg, "[]") {
		key := strings.TrimSuffix(seg, "[]")
		target := cur
		if key != "" {
			target = stepSegment(cur, key)
		}
		arr, ok := target.([]any)
		if !ok {
			return nil
		}
		var out []any
		for _, elem := range arr {
			got := evalSinglePath(elem, rest)
			if got == nil {
				continue
			}
			if sub, ok := got.([]any); ok {
				out = append(out, sub...)
			} else {
				out = append(out, got)
			}
		}
		if len(out) == 0 {
			return nil
		}
		return out
	}

	next := stepSegment(cur, seg)
	return evalSinglePath(next, rest)
}

func stepSegment(cur any, seg string) any {
	switch c := cur.(type) {
	case map[string]any:
		return c[seg]
	case []any:
		idx, err := strconv.Atoi(seg)
		if err != nil || idx < 0 || idx >= len(c) {
			return nil
		}
		return c[idx]
	default:
		return nil
	}
}

func isEmptyValue(v any) bool {
	if v == nil {
		return true
	}
	switch x := v.(type) {
	case string:
		return strings.TrimSpace(x) == ""
	case []any:
		return len(x) == 0
	case map[string]any:
		return len(x) == 0
	}
	return false
}

// ParseTime parses common web timestamp representations (RFC3339, ISO-8601
// date/datetime, RFC1123/822, and Unix epoch seconds or milliseconds).
func ParseTime(v any) (time.Time, bool) {
	switch x := v.(type) {
	case time.Time:
		return x.UTC(), !x.IsZero()
	case float64:
		return parseEpochNumber(x)
	case int64:
		return parseEpochNumber(float64(x))
	case int:
		return parseEpochNumber(float64(x))
	case string:
		s := strings.TrimSpace(x)
		if s == "" {
			return time.Time{}, false
		}
		if n, err := strconv.ParseFloat(s, 64); err == nil {
			if t, ok := parseEpochNumber(n); ok {
				return t, true
			}
		}
		layouts := []string{
			time.RFC3339Nano,
			time.RFC3339,
			"2006-01-02T15:04:05.999999999-0700",
			"2006-01-02T15:04:05-0700",
			"2006-01-02T15:04:05",
			"2006-01-02 15:04:05Z07:00",
			"2006-01-02 15:04:05",
			"2006-01-02",
			time.RFC1123Z,
			time.RFC1123,
			time.RFC822Z,
			time.RFC822,
			time.RFC850,
			time.ANSIC,
		}
		for _, layout := range layouts {
			if t, err := time.Parse(layout, s); err == nil {
				return t.UTC(), true
			}
		}
	}
	return time.Time{}, false
}

func parseEpochNumber(n float64) (time.Time, bool) {
	if math.IsNaN(n) || math.IsInf(n, 0) {
		return time.Time{}, false
	}
	// Unix milliseconds (2001–2286)
	if n >= 1e12 && n <= 1e15 {
		ms := int64(n)
		return time.UnixMilli(ms).UTC(), true
	}
	// Unix seconds (2001–2286)
	if n >= 1e9 && n <= 1e11 {
		sec := int64(n)
		return time.Unix(sec, 0).UTC(), true
	}
	return time.Time{}, false
}

type compiledFilter struct {
	Filter
	re *regexp.Regexp
}

// FilterAndProject runs the unified projection, filtering, sorting, and
// pagination pipeline over rawItems.
func FilterAndProject(rawItems []any, opts QueryOptions) (ItemsResult, error) {
	limit := opts.Limit
	if limit < 0 || limit > MaxLimit {
		return ItemsResult{}, invalid("limit", "must be between 1 and %d", MaxLimit)
	}
	if limit == 0 {
		limit = DefaultLimit
	}
	if opts.Offset < 0 {
		return ItemsResult{}, invalid("offset", "must be non-negative")
	}

	sortOrder := strings.ToLower(strings.TrimSpace(opts.SortOrder))
	if sortOrder != "" && sortOrder != "asc" && sortOrder != "desc" {
		return ItemsResult{}, invalid("sort_order", "must be asc or desc")
	}

	var sinceTime time.Time
	hasSince := strings.TrimSpace(opts.Since) != ""
	if hasSince {
		var ok bool
		sinceTime, ok = ParseTime(opts.Since)
		if !ok {
			return ItemsResult{}, invalid("since", "must be an ISO date (YYYY-MM-DD) or RFC3339 timestamp")
		}
	}
	sinceField := strings.TrimSpace(opts.SinceField)
	if hasSince && sinceField == "" {
		sinceField = "published_at|updated_at|created_at|date"
	}

	compiled := make([]compiledFilter, 0, len(opts.Where))
	for i, f := range opts.Where {
		f.Field = strings.TrimSpace(f.Field)
		f.Op = strings.ToLower(strings.TrimSpace(f.Op))
		if f.Field == "" {
			return ItemsResult{}, invalid("where", "filter %d requires field", i)
		}
		if f.Op == "match" {
			f.Op = "regex"
		}
		cf := compiledFilter{Filter: f}
		switch f.Op {
		case "eq", "neq", "contains", "not_contains", "gt", "gte", "lt", "lte", "exists", "in":
		case "regex":
			pat, ok := f.Value.(string)
			if !ok || strings.TrimSpace(pat) == "" {
				return ItemsResult{}, invalid("where", "filter %d regex requires non-empty string value", i)
			}
			if len(pat) > maxRegexLength {
				return ItemsResult{}, invalid("where", "filter %d regex exceeds %d characters", i, maxRegexLength)
			}
			if !f.CaseSensitive {
				pat = "(?i)" + pat
			}
			re, err := regexp.Compile(pat)
			if err != nil {
				return ItemsResult{}, invalid("where", "filter %d invalid regex: %v", i, err)
			}
			cf.re = re
		default:
			return ItemsResult{}, invalid("where", "filter %d unsupported op %q", i, f.Op)
		}
		compiled = append(compiled, cf)
	}

	searchQuery := strings.ToLower(strings.TrimSpace(opts.Search))

	type row struct {
		raw  any
		out  any
		proj map[string]any
	}
	matched := make([]row, 0, len(rawItems))

	for _, raw := range rawItems {
		var proj map[string]any
		out := raw
		if len(opts.Fields) > 0 {
			proj = make(map[string]any, len(opts.Fields))
			for name, path := range opts.Fields {
				proj[name] = EvalPath(raw, path)
			}
			out = proj
		}

		lookup := func(field string) any {
			if proj != nil {
				if v, ok := proj[field]; ok {
					return v
				}
				if strings.Contains(field, "|") {
					for _, alt := range strings.Split(field, "|") {
						alt = strings.TrimSpace(alt)
						if v, ok := proj[alt]; ok && !isEmptyValue(v) {
							return v
						}
					}
				}
			}
			return EvalPath(raw, field)
		}

		if hasSince {
			tv, ok := ParseTime(lookup(sinceField))
			if !ok || tv.Before(sinceTime) {
				continue
			}
		}

		okAll := true
		for _, cf := range compiled {
			if !evalFilter(cf, lookup(cf.Field)) {
				okAll = false
				break
			}
		}
		if !okAll {
			continue
		}

		if searchQuery != "" {
			if !matchesSearch(searchQuery, opts.SearchFields, out, lookup) {
				continue
			}
		}

		matched = append(matched, row{raw: raw, out: out, proj: proj})
	}

	sortBy := strings.TrimSpace(opts.SortBy)
	if sortBy != "" && len(matched) > 1 {
		keyFor := func(r row) any {
			if r.proj != nil {
				if v, ok := r.proj[sortBy]; ok {
					return v
				}
			}
			return EvalPath(r.raw, sortBy)
		}
		// Pick a sensible default order: desc for dates/numbers, asc for strings.
		if sortOrder == "" {
			sortOrder = "asc"
			for _, r := range matched {
				v := keyFor(r)
				if v == nil {
					continue
				}
				if _, ok := ParseTime(v); ok {
					sortOrder = "desc"
				} else if _, ok := toFloat(v); ok {
					sortOrder = "desc"
				}
				break
			}
		}
		desc := sortOrder == "desc"
		sort.SliceStable(matched, func(i, j int) bool {
			a, b := keyFor(matched[i]), keyFor(matched[j])
			aEmpty, bEmpty := isEmptyValue(a), isEmptyValue(b)
			if aEmpty != bEmpty {
				return !aEmpty // always sort missing values last
			}
			if aEmpty {
				return false
			}
			cmp := compareValues(a, b)
			if desc {
				return cmp > 0
			}
			return cmp < 0
		})
	}

	totalMatched := len(matched)
	start := min(opts.Offset, totalMatched)
	end := min(start+limit, totalMatched)
	items := make([]any, 0, end-start)
	for _, r := range matched[start:end] {
		items = append(items, r.out)
	}

	return ItemsResult{
		Items:         items,
		TotalItems:    len(rawItems),
		MatchedItems:  totalMatched,
		ReturnedItems: len(items),
		Truncated:     end < totalMatched,
	}, nil
}

func evalFilter(cf compiledFilter, actual any) bool {
	switch cf.Op {
	case "exists":
		want := true
		if b, ok := cf.Value.(bool); ok {
			want = b
		}
		return (!isEmptyValue(actual)) == want
	case "eq":
		return valuesEqual(actual, cf.Value, cf.CaseSensitive)
	case "neq":
		return !valuesEqual(actual, cf.Value, cf.CaseSensitive)
	case "contains":
		return valueContains(actual, cf.Value, cf.CaseSensitive)
	case "not_contains":
		return !valueContains(actual, cf.Value, cf.CaseSensitive)
	case "regex":
		return valueMatchesRegex(actual, cf.re)
	case "in":
		arr, ok := cf.Value.([]any)
		if !ok {
			return false
		}
		for _, elem := range arr {
			if valuesEqual(actual, elem, cf.CaseSensitive) {
				return true
			}
		}
		return false
	case "gt", "gte", "lt", "lte":
		if isEmptyValue(actual) || cf.Value == nil {
			return false
		}
		cmp := compareValues(actual, cf.Value)
		switch cf.Op {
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

func valuesEqual(actual, want any, caseSensitive bool) bool {
	if actual == nil || want == nil {
		return actual == want
	}
	if arr, ok := actual.([]any); ok {
		for _, elem := range arr {
			if valuesEqual(elem, want, caseSensitive) {
				return true
			}
		}
		return false
	}
	if ab, ok := actual.(bool); ok {
		if wb, ok := want.(bool); ok {
			return ab == wb
		}
		if ws, ok := want.(string); ok {
			return strconv.FormatBool(ab) == strings.ToLower(strings.TrimSpace(ws))
		}
		return false
	}
	if af, ok := toFloat(actual); ok {
		if wf, ok := toFloat(want); ok {
			return af == wf
		}
	}
	as, ws := scalarString(actual), scalarString(want)
	if !caseSensitive {
		return strings.EqualFold(as, ws)
	}
	return as == ws
}

func valueContains(actual, want any, caseSensitive bool) bool {
	if actual == nil || want == nil {
		return false
	}
	if arr, ok := actual.([]any); ok {
		for _, elem := range arr {
			if valueContains(elem, want, caseSensitive) {
				return true
			}
		}
		return false
	}
	hay := scalarString(actual)
	needle := scalarString(want)
	if needle == "" {
		return true
	}
	if !caseSensitive {
		return strings.Contains(strings.ToLower(hay), strings.ToLower(needle))
	}
	return strings.Contains(hay, needle)
}

func valueMatchesRegex(actual any, re *regexp.Regexp) bool {
	if actual == nil {
		return false
	}
	if arr, ok := actual.([]any); ok {
		for _, elem := range arr {
			if valueMatchesRegex(elem, re) {
				return true
			}
		}
		return false
	}
	return re.MatchString(scalarString(actual))
}

func matchesSearch(query string, fields []string, item any, lookup func(string) any) bool {
	if len(fields) > 0 {
		for _, f := range fields {
			if containsText(lookup(f), query) {
				return true
			}
		}
		return false
	}
	return containsText(item, query)
}

func containsText(v any, lowerQuery string) bool {
	switch x := v.(type) {
	case nil:
		return false
	case string:
		return strings.Contains(strings.ToLower(x), lowerQuery)
	case []any:
		for _, elem := range x {
			if containsText(elem, lowerQuery) {
				return true
			}
		}
	case map[string]any:
		for _, val := range x {
			if containsText(val, lowerQuery) {
				return true
			}
		}
	default:
		return strings.Contains(strings.ToLower(fmt.Sprint(x)), lowerQuery)
	}
	return false
}

func compareValues(a, b any) int {
	if at, ok := ParseTime(a); ok {
		if bt, ok := ParseTime(b); ok {
			return at.Compare(bt)
		}
	}
	if af, ok := toFloat(a); ok {
		if bf, ok := toFloat(b); ok {
			switch {
			case af < bf:
				return -1
			case af > bf:
				return 1
			default:
				return 0
			}
		}
	}
	return strings.Compare(strings.ToLower(scalarString(a)), strings.ToLower(scalarString(b)))
}

func toFloat(v any) (float64, bool) {
	switch x := v.(type) {
	case float64:
		return x, true
	case float32:
		return float64(x), true
	case int:
		return float64(x), true
	case int64:
		return float64(x), true
	case int32:
		return float64(x), true
	case string:
		f, err := strconv.ParseFloat(strings.TrimSpace(x), 64)
		return f, err == nil
	}
	return 0, false
}

func scalarString(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case string:
		return x
	case bool:
		return strconv.FormatBool(x)
	case float64:
		return strconv.FormatFloat(x, 'f', -1, 64)
	default:
		return fmt.Sprint(x)
	}
}
