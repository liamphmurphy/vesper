package sheets

import (
	"math"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
)

// Error codes returned by formula evaluation.
const (
	ErrDivZero = "#DIV/0!"
	ErrRef     = "#REF!"
	ErrValue   = "#VALUE!"
	ErrName    = "#NAME?"
	ErrNA      = "#N/A"
	ErrCirc    = "#CIRC!"
	ErrNum     = "#NUM!"
)

// Workbook is the persistent spreadsheet workbook model.
type Workbook struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SpaceID     *uuid.UUID `json:"space_id,omitempty"`
	Title       string     `json:"title"`
	Description string     `json:"description"`
	Sheets      []Sheet    `json:"sheets"`
	Version     int        `json:"version"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`
}

// Sheet is a single worksheet inside a workbook.
type Sheet struct {
	ID           string          `json:"id"`
	Name         string          `json:"name"`
	Cells        map[string]Cell `json:"cells"`
	ColumnWidths map[string]int  `json:"column_widths,omitempty"`
	FrozenRows   int             `json:"frozen_rows,omitempty"`
	FrozenCols   int             `json:"frozen_cols,omitempty"`
}

// Cell stores the raw user/agent input and optional display formatting.
type Cell struct {
	Raw    string      `json:"raw"`
	Format *CellFormat `json:"format,omitempty"`
}

// CellFormat describes display formatting and visual styling for a cell.
type CellFormat struct {
	Kind      string `json:"kind,omitempty"` // auto|number|currency|percent|date|text
	Decimals  *int   `json:"decimals,omitempty"`
	Currency  string `json:"currency,omitempty"`
	Bold      bool   `json:"bold,omitempty"`
	Italic    bool   `json:"italic,omitempty"`
	Align     string `json:"align,omitempty"` // left|center|right
	BgColor   string `json:"bg_color,omitempty"`
	TextColor string `json:"text_color,omitempty"`
}

// EvaluatedCell is the computed output of a single cell.
type EvaluatedCell struct {
	Raw     string      `json:"raw"`
	Value   any         `json:"value"`
	Display string      `json:"display"`
	Error   string      `json:"error,omitempty"`
	Format  *CellFormat `json:"format,omitempty"`
}

// EvaluatedSheet is a worksheet with all cells evaluated.
type EvaluatedSheet struct {
	ID           string                   `json:"id"`
	Name         string                   `json:"name"`
	Cells        map[string]EvaluatedCell `json:"cells"`
	ColumnWidths map[string]int           `json:"column_widths,omitempty"`
	FrozenRows   int                      `json:"frozen_rows,omitempty"`
	FrozenCols   int                      `json:"frozen_cols,omitempty"`
	RowCount     int                      `json:"row_count"`
	ColCount     int                      `json:"col_count"`
}

// EvaluatedWorkbook holds evaluated worksheets for a workbook.
type EvaluatedWorkbook struct {
	Sheets []EvaluatedSheet `json:"sheets"`
}

// --- A1 Reference Helpers ---

// ColToIndex converts an Excel column label (e.g. "A", "Z", "AA") to a 1-based index.
func ColToIndex(col string) (int, bool) {
	if col == "" {
		return 0, false
	}
	idx := 0
	for i := 0; i < len(col); i++ {
		c := col[i]
		if c >= 'a' && c <= 'z' {
			c = c - 'a' + 'A'
		}
		if c < 'A' || c > 'Z' {
			return 0, false
		}
		idx = idx*26 + int(c-'A'+1)
		if idx > 16384 {
			return 0, false
		}
	}
	return idx, idx > 0
}

// IndexToCol converts a 1-based column index to an Excel column label (1 -> "A", 27 -> "AA").
func IndexToCol(col int) string {
	if col <= 0 {
		return ""
	}
	var buf [8]byte
	pos := len(buf)
	for col > 0 {
		col--
		pos--
		buf[pos] = byte('A' + (col % 26))
		col /= 26
	}
	return string(buf[pos:])
}

// ParseCellRef parses an A1-style reference (allowing optional $ anchors like "$A$1")
// into 1-based (col, row).
func ParseCellRef(ref string) (col, row int, ok bool) {
	s := strings.TrimSpace(ref)
	if s == "" {
		return 0, 0, false
	}
	i := 0
	if i < len(s) && s[i] == '$' {
		i++
	}
	colStart := i
	for i < len(s) && ((s[i] >= 'A' && s[i] <= 'Z') || (s[i] >= 'a' && s[i] <= 'z')) {
		i++
	}
	if i == colStart {
		return 0, 0, false
	}
	colStr := s[colStart:i]
	if i < len(s) && s[i] == '$' {
		i++
	}
	rowStart := i
	for i < len(s) && s[i] >= '0' && s[i] <= '9' {
		i++
	}
	if i == rowStart || i != len(s) {
		return 0, 0, false
	}
	c, ok := ColToIndex(colStr)
	if !ok {
		return 0, 0, false
	}
	r, err := strconv.Atoi(s[rowStart:])
	if err != nil || r <= 0 || r > 1048576 {
		return 0, 0, false
	}
	return c, r, true
}

// FormatCellRef formats 1-based (col, row) as canonical A1 notation (e.g. "B3").
func FormatCellRef(col, row int) string {
	return IndexToCol(col) + strconv.Itoa(row)
}

// NormalizeCellRef converts any valid A1 reference (like "$b$3" or "a1") to canonical "B3"/"A1".
func NormalizeCellRef(ref string) (string, bool) {
	c, r, ok := ParseCellRef(ref)
	if !ok {
		return "", false
	}
	return FormatCellRef(c, r), true
}

// --- Internal Value Model ---

type valKind int

const (
	valEmpty valKind = iota
	valNumber
	valString
	valBool
	valError
	valRange
)

type rangeVal struct {
	rows [][]val // [rowIdx][colIdx]
}

type val struct {
	kind    valKind
	num     float64
	str     string
	b       bool
	errCode string
	rng     rangeVal
}

func emptyVal() val               { return val{kind: valEmpty} }
func numVal(n float64) val        { return val{kind: valNumber, num: cleanZero(n)} }
func strVal(s string) val         { return val{kind: valString, str: s} }
func boolVal(b bool) val          { return val{kind: valBool, b: b} }
func errVal(code string) val      { return val{kind: valError, errCode: code} }
func rangeValue(rows [][]val) val { return val{kind: valRange, rng: rangeVal{rows: rows}} }

func cleanZero(n float64) float64 {
	if n == 0 {
		return 0
	}
	return n
}

func (v val) isError() bool { return v.kind == valError }

func (v val) toNumber() (float64, string) {
	switch v.kind {
	case valEmpty:
		return 0, ""
	case valNumber:
		return v.num, ""
	case valBool:
		if v.b {
			return 1, ""
		}
		return 0, ""
	case valString:
		s := strings.TrimSpace(v.str)
		if s == "" {
			return 0, ""
		}
		if n, _, ok := parseNumericLiteral(s); ok {
			return n, ""
		}
		return 0, ErrValue
	case valError:
		return 0, v.errCode
	case valRange:
		if len(v.rng.rows) == 1 && len(v.rng.rows[0]) == 1 {
			return v.rng.rows[0][0].toNumber()
		}
		return 0, ErrValue
	default:
		return 0, ErrValue
	}
}

func (v val) toBool() (bool, string) {
	switch v.kind {
	case valEmpty:
		return false, ""
	case valBool:
		return v.b, ""
	case valNumber:
		return v.num != 0, ""
	case valString:
		u := strings.ToUpper(strings.TrimSpace(v.str))
		if u == "TRUE" {
			return true, ""
		}
		if u == "FALSE" {
			return false, ""
		}
		return false, ErrValue
	case valError:
		return false, v.errCode
	case valRange:
		if len(v.rng.rows) == 1 && len(v.rng.rows[0]) == 1 {
			return v.rng.rows[0][0].toBool()
		}
		return false, ErrValue
	default:
		return false, ErrValue
	}
}

func (v val) toString() (string, string) {
	switch v.kind {
	case valEmpty:
		return "", ""
	case valString:
		return v.str, ""
	case valNumber:
		return strconv.FormatFloat(cleanZero(v.num), 'f', -1, 64), ""
	case valBool:
		if v.b {
			return "TRUE", ""
		}
		return "FALSE", ""
	case valError:
		return "", v.errCode
	case valRange:
		if len(v.rng.rows) == 1 && len(v.rng.rows[0]) == 1 {
			return v.rng.rows[0][0].toString()
		}
		return "", ErrValue
	default:
		return "", ErrValue
	}
}

func (v val) toAny() any {
	switch v.kind {
	case valEmpty, valError:
		return nil
	case valNumber:
		return cleanZero(v.num)
	case valString:
		return v.str
	case valBool:
		return v.b
	case valRange:
		if len(v.rng.rows) == 1 && len(v.rng.rows[0]) == 1 {
			return v.rng.rows[0][0].toAny()
		}
		return nil
	default:
		return nil
	}
}

// parseNumericLiteral parses plain numbers, comma-separated numbers, currency-prefixed numbers,
// and percentage literals (e.g. "12.5%" -> 0.125).
func parseNumericLiteral(raw string) (float64, string, bool) {
	s := strings.TrimSpace(raw)
	if s == "" {
		return 0, "", false
	}

	// Percent literal: "12.5%" or "-5%"
	if strings.HasSuffix(s, "%") {
		inner := strings.TrimSpace(strings.TrimSuffix(s, "%"))
		inner = strings.ReplaceAll(inner, ",", "")
		if n, err := strconv.ParseFloat(inner, 64); err == nil && !math.IsNaN(n) && !math.IsInf(n, 0) {
			return n / 100.0, "percent", true
		}
		return 0, "", false
	}

	// Currency literal: "$1,234.56" or "-$1,234.56"
	neg := false
	check := s
	if strings.HasPrefix(check, "-") {
		neg = true
		check = strings.TrimSpace(check[1:])
	}
	for _, sym := range []string{"$", "€", "£", "¥"} {
		if strings.HasPrefix(check, sym) {
			inner := strings.TrimSpace(strings.TrimPrefix(check, sym))
			inner = strings.ReplaceAll(inner, ",", "")
			if n, err := strconv.ParseFloat(inner, 64); err == nil && !math.IsNaN(n) && !math.IsInf(n, 0) {
				if neg {
					n = -n
				}
				return n, "currency:" + sym, true
			}
			return 0, "", false
		}
	}

	// Plain or comma-separated number
	cleaned := s
	if strings.Contains(cleaned, ",") {
		// Validate standard thousands grouping so things like "1,2" aren't misparsed
		if !commaNumberRe.MatchString(cleaned) {
			return 0, "", false
		}
		cleaned = strings.ReplaceAll(cleaned, ",", "")
	}
	if n, err := strconv.ParseFloat(cleaned, 64); err == nil && !math.IsNaN(n) && !math.IsInf(n, 0) {
		return n, "", true
	}
	return 0, "", false
}

var commaNumberRe = regexp.MustCompile(`^[+-]?\d{1,3}(,\d{3})+(\.\d+)?$`)
