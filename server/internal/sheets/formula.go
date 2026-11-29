package sheets

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"math"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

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

// --- Lexer ---

type tokKind int

const (
	tokEOF tokKind = iota
	tokNumber
	tokString
	tokIdent
	tokQuotedIdent
	tokPlus
	tokMinus
	tokStar
	tokSlash
	tokCaret
	tokAmp
	tokPercent
	tokEq
	tokNeq
	tokLt
	tokLte
	tokGt
	tokGte
	tokLParen
	tokRParen
	tokComma
	tokColon
	tokBang
	tokInvalid
)

type token struct {
	kind tokKind
	text string
}

type lexer struct {
	src string
	pos int
}

func tokenize(src string) []token {
	l := &lexer{src: src}
	var toks []token
	for {
		tok := l.next()
		toks = append(toks, tok)
		if tok.kind == tokEOF {
			break
		}
	}
	return toks
}

func (l *lexer) next() token {
	for l.pos < len(l.src) && (l.src[l.pos] == ' ' || l.src[l.pos] == '\t' || l.src[l.pos] == '\n' || l.src[l.pos] == '\r') {
		l.pos++
	}
	if l.pos >= len(l.src) {
		return token{kind: tokEOF}
	}
	ch := l.src[l.pos]

	switch ch {
	case '+':
		l.pos++
		return token{kind: tokPlus, text: "+"}
	case '-':
		l.pos++
		return token{kind: tokMinus, text: "-"}
	case '*':
		l.pos++
		return token{kind: tokStar, text: "*"}
	case '/':
		l.pos++
		return token{kind: tokSlash, text: "/"}
	case '^':
		l.pos++
		return token{kind: tokCaret, text: "^"}
	case '&':
		l.pos++
		return token{kind: tokAmp, text: "&"}
	case '%':
		l.pos++
		return token{kind: tokPercent, text: "%"}
	case '(':
		l.pos++
		return token{kind: tokLParen, text: "("}
	case ')':
		l.pos++
		return token{kind: tokRParen, text: ")"}
	case ',':
		l.pos++
		return token{kind: tokComma, text: ","}
	case ':':
		l.pos++
		return token{kind: tokColon, text: ":"}
	case '!':
		if l.pos+1 < len(l.src) && l.src[l.pos+1] == '=' {
			l.pos += 2
			return token{kind: tokNeq, text: "!="}
		}
		l.pos++
		return token{kind: tokBang, text: "!"}
	case '=':
		l.pos++
		return token{kind: tokEq, text: "="}
	case '<':
		if l.pos+1 < len(l.src) {
			if l.src[l.pos+1] == '=' {
				l.pos += 2
				return token{kind: tokLte, text: "<="}
			}
			if l.src[l.pos+1] == '>' {
				l.pos += 2
				return token{kind: tokNeq, text: "<>"}
			}
		}
		l.pos++
		return token{kind: tokLt, text: "<"}
	case '>':
		if l.pos+1 < len(l.src) && l.src[l.pos+1] == '=' {
			l.pos += 2
			return token{kind: tokGte, text: ">="}
		}
		l.pos++
		return token{kind: tokGt, text: ">"}
	case '"':
		return l.readString()
	case '\'':
		return l.readQuotedIdent()
	}

	if (ch >= '0' && ch <= '9') || (ch == '.' && l.pos+1 < len(l.src) && l.src[l.pos+1] >= '0' && l.src[l.pos+1] <= '9') {
		return l.readNumber()
	}

	if isIdentStart(ch) {
		return l.readIdent()
	}

	l.pos++
	return token{kind: tokInvalid, text: string(ch)}
}

func (l *lexer) readString() token {
	l.pos++ // skip opening "
	var b strings.Builder
	for l.pos < len(l.src) {
		ch := l.src[l.pos]
		if ch == '"' {
			if l.pos+1 < len(l.src) && l.src[l.pos+1] == '"' {
				b.WriteByte('"')
				l.pos += 2
				continue
			}
			l.pos++
			return token{kind: tokString, text: b.String()}
		}
		b.WriteByte(ch)
		l.pos++
	}
	return token{kind: tokInvalid, text: b.String()}
}

func (l *lexer) readQuotedIdent() token {
	l.pos++ // skip opening '
	var b strings.Builder
	for l.pos < len(l.src) {
		ch := l.src[l.pos]
		if ch == '\'' {
			if l.pos+1 < len(l.src) && l.src[l.pos+1] == '\'' {
				b.WriteByte('\'')
				l.pos += 2
				continue
			}
			l.pos++
			return token{kind: tokQuotedIdent, text: b.String()}
		}
		b.WriteByte(ch)
		l.pos++
	}
	return token{kind: tokInvalid, text: b.String()}
}

func (l *lexer) readNumber() token {
	start := l.pos
	for l.pos < len(l.src) && l.src[l.pos] >= '0' && l.src[l.pos] <= '9' {
		l.pos++
	}
	if l.pos < len(l.src) && l.src[l.pos] == '.' {
		l.pos++
		for l.pos < len(l.src) && l.src[l.pos] >= '0' && l.src[l.pos] <= '9' {
			l.pos++
		}
	}
	if l.pos < len(l.src) && (l.src[l.pos] == 'e' || l.src[l.pos] == 'E') {
		save := l.pos
		l.pos++
		if l.pos < len(l.src) && (l.src[l.pos] == '+' || l.src[l.pos] == '-') {
			l.pos++
		}
		expStart := l.pos
		for l.pos < len(l.src) && l.src[l.pos] >= '0' && l.src[l.pos] <= '9' {
			l.pos++
		}
		if l.pos == expStart {
			l.pos = save
		}
	}
	return token{kind: tokNumber, text: l.src[start:l.pos]}
}

func isIdentStart(ch byte) bool {
	return (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || ch == '_' || ch == '$'
}

func isIdentPart(ch byte) bool {
	return isIdentStart(ch) || (ch >= '0' && ch <= '9') || ch == '.'
}

func (l *lexer) readIdent() token {
	start := l.pos
	for l.pos < len(l.src) && isIdentPart(l.src[l.pos]) {
		l.pos++
	}
	return token{kind: tokIdent, text: l.src[start:l.pos]}
}

// --- AST ---

type expr interface {
	eval(ev *evaluator, sheetName string) val
}

type litExpr struct{ v val }

func (e *litExpr) eval(_ *evaluator, _ string) val { return e.v }

type cellRefExpr struct {
	sheet string // empty means current sheet
	col   int
	row   int
}

func (e *cellRefExpr) eval(ev *evaluator, sheetName string) val {
	target := e.sheet
	if target == "" {
		target = sheetName
	}
	return ev.evalCell(target, FormatCellRef(e.col, e.row))
}

type rangeRefExpr struct {
	sheet  string // empty means current sheet
	c1, r1 int
	c2, r2 int
}

func (e *rangeRefExpr) eval(ev *evaluator, sheetName string) val {
	target := e.sheet
	if target == "" {
		target = sheetName
	}
	if _, ok := ev.sheetByName(target); !ok {
		return errVal(ErrRef)
	}
	minC, maxC := e.c1, e.c2
	if minC > maxC {
		minC, maxC = maxC, minC
	}
	minR, maxR := e.r1, e.r2
	if minR > maxR {
		minR, maxR = maxR, minR
	}
	// Guard against runaway memory from huge ranges like A1:XFD1048576
	if (maxR-minR+1)*(maxC-minC+1) > 100000 {
		return errVal(ErrValue)
	}
	rows := make([][]val, 0, maxR-minR+1)
	for r := minR; r <= maxR; r++ {
		rowVals := make([]val, 0, maxC-minC+1)
		for c := minC; c <= maxC; c++ {
			rowVals = append(rowVals, ev.evalCell(target, FormatCellRef(c, r)))
		}
		rows = append(rows, rowVals)
	}
	return rangeValue(rows)
}

type unaryExpr struct {
	op   tokKind
	expr expr
}

func (e *unaryExpr) eval(ev *evaluator, sheetName string) val {
	v := e.expr.eval(ev, sheetName)
	if v.isError() {
		return v
	}
	n, errCode := v.toNumber()
	if errCode != "" {
		return errVal(errCode)
	}
	if e.op == tokMinus {
		return numVal(-n)
	}
	return numVal(n)
}

type postfixPercentExpr struct {
	expr expr
}

func (e *postfixPercentExpr) eval(ev *evaluator, sheetName string) val {
	v := e.expr.eval(ev, sheetName)
	if v.isError() {
		return v
	}
	n, errCode := v.toNumber()
	if errCode != "" {
		return errVal(errCode)
	}
	return numVal(n / 100.0)
}

type binaryExpr struct {
	op    tokKind
	left  expr
	right expr
}

func (e *binaryExpr) eval(ev *evaluator, sheetName string) val {
	lv := e.left.eval(ev, sheetName)
	if lv.isError() {
		return lv
	}
	rv := e.right.eval(ev, sheetName)
	if rv.isError() {
		return rv
	}

	switch e.op {
	case tokAmp:
		ls, err1 := lv.toString()
		if err1 != "" {
			return errVal(err1)
		}
		rs, err2 := rv.toString()
		if err2 != "" {
			return errVal(err2)
		}
		return strVal(ls + rs)

	case tokEq, tokNeq, tokLt, tokLte, tokGt, tokGte:
		cmp := compareVals(lv, rv)
		switch e.op {
		case tokEq:
			return boolVal(cmp == 0)
		case tokNeq:
			return boolVal(cmp != 0)
		case tokLt:
			return boolVal(cmp < 0)
		case tokLte:
			return boolVal(cmp <= 0)
		case tokGt:
			return boolVal(cmp > 0)
		case tokGte:
			return boolVal(cmp >= 0)
		}
	}

	ln, err1 := lv.toNumber()
	if err1 != "" {
		return errVal(err1)
	}
	rn, err2 := rv.toNumber()
	if err2 != "" {
		return errVal(err2)
	}

	var res float64
	switch e.op {
	case tokPlus:
		res = ln + rn
	case tokMinus:
		res = ln - rn
	case tokStar:
		res = ln * rn
	case tokSlash:
		if rn == 0 {
			return errVal(ErrDivZero)
		}
		res = ln / rn
	case tokCaret:
		res = math.Pow(ln, rn)
	default:
		return errVal(ErrValue)
	}
	if math.IsNaN(res) || math.IsInf(res, 0) {
		return errVal(ErrNum)
	}
	return numVal(res)
}

type callExpr struct {
	name string
	args []expr
}

func (e *callExpr) eval(ev *evaluator, sheetName string) val {
	return evalFunc(ev, sheetName, strings.ToUpper(e.name), e.args)
}

// --- Parser ---

type parser struct {
	toks []token
	pos  int
}

func parseFormula(src string) (expr, string) {
	p := &parser{toks: tokenize(src)}
	if p.peek().kind == tokEOF {
		return &litExpr{v: emptyVal()}, ""
	}
	e, errCode := p.parseComparison()
	if errCode != "" {
		return nil, errCode
	}
	if p.peek().kind != tokEOF {
		return nil, ErrValue
	}
	return e, ""
}

func (p *parser) peek() token {
	if p.pos >= len(p.toks) {
		return token{kind: tokEOF}
	}
	return p.toks[p.pos]
}

func (p *parser) peekAt(offset int) token {
	idx := p.pos + offset
	if idx < 0 || idx >= len(p.toks) {
		return token{kind: tokEOF}
	}
	return p.toks[idx]
}

func (p *parser) next() token {
	tok := p.peek()
	if p.pos < len(p.toks) {
		p.pos++
	}
	return tok
}

func (p *parser) parseComparison() (expr, string) {
	left, errCode := p.parseConcat()
	if errCode != "" {
		return nil, errCode
	}
	for {
		k := p.peek().kind
		if k != tokEq && k != tokNeq && k != tokLt && k != tokLte && k != tokGt && k != tokGte {
			break
		}
		p.next()
		right, errCode := p.parseConcat()
		if errCode != "" {
			return nil, errCode
		}
		left = &binaryExpr{op: k, left: left, right: right}
	}
	return left, ""
}

func (p *parser) parseConcat() (expr, string) {
	left, errCode := p.parseAdd()
	if errCode != "" {
		return nil, errCode
	}
	for p.peek().kind == tokAmp {
		p.next()
		right, errCode := p.parseAdd()
		if errCode != "" {
			return nil, errCode
		}
		left = &binaryExpr{op: tokAmp, left: left, right: right}
	}
	return left, ""
}

func (p *parser) parseAdd() (expr, string) {
	left, errCode := p.parseMul()
	if errCode != "" {
		return nil, errCode
	}
	for p.peek().kind == tokPlus || p.peek().kind == tokMinus {
		op := p.next().kind
		right, errCode := p.parseMul()
		if errCode != "" {
			return nil, errCode
		}
		left = &binaryExpr{op: op, left: left, right: right}
	}
	return left, ""
}

func (p *parser) parseMul() (expr, string) {
	left, errCode := p.parseUnary()
	if errCode != "" {
		return nil, errCode
	}
	for p.peek().kind == tokStar || p.peek().kind == tokSlash {
		op := p.next().kind
		right, errCode := p.parseUnary()
		if errCode != "" {
			return nil, errCode
		}
		left = &binaryExpr{op: op, left: left, right: right}
	}
	return left, ""
}

func (p *parser) parseUnary() (expr, string) {
	if p.peek().kind == tokPlus || p.peek().kind == tokMinus {
		op := p.next().kind
		inner, errCode := p.parseUnary()
		if errCode != "" {
			return nil, errCode
		}
		return &unaryExpr{op: op, expr: inner}, ""
	}
	return p.parsePower()
}

func (p *parser) parsePower() (expr, string) {
	left, errCode := p.parsePostfix()
	if errCode != "" {
		return nil, errCode
	}
	if p.peek().kind == tokCaret {
		p.next()
		right, errCode := p.parseUnary()
		if errCode != "" {
			return nil, errCode
		}
		return &binaryExpr{op: tokCaret, left: left, right: right}, ""
	}
	return left, ""
}

func (p *parser) parsePostfix() (expr, string) {
	e, errCode := p.parsePrimary()
	if errCode != "" {
		return nil, errCode
	}
	for p.peek().kind == tokPercent {
		p.next()
		e = &postfixPercentExpr{expr: e}
	}
	return e, ""
}

func (p *parser) parsePrimary() (expr, string) {
	tok := p.peek()
	switch tok.kind {
	case tokNumber:
		p.next()
		n, err := strconv.ParseFloat(tok.text, 64)
		if err != nil {
			return nil, ErrValue
		}
		return &litExpr{v: numVal(n)}, ""

	case tokString:
		p.next()
		return &litExpr{v: strVal(tok.text)}, ""

	case tokLParen:
		p.next()
		inner, errCode := p.parseComparison()
		if errCode != "" {
			return nil, errCode
		}
		if p.peek().kind != tokRParen {
			return nil, ErrValue
		}
		p.next()
		return inner, ""

	case tokQuotedIdent:
		p.next()
		if p.peek().kind != tokBang {
			return nil, ErrName
		}
		p.next()
		return p.parseRefAfterSheet(tok.text)

	case tokIdent:
		p.next()
		// Cross-sheet reference: Sheet2!A1 or Sheet2!A1:B10
		if p.peek().kind == tokBang {
			p.next()
			return p.parseRefAfterSheet(tok.text)
		}
		// Function call: SUM(...)
		if p.peek().kind == tokLParen {
			p.next()
			var args []expr
			if p.peek().kind != tokRParen {
				for {
					arg, errCode := p.parseComparison()
					if errCode != "" {
						return nil, errCode
					}
					args = append(args, arg)
					if p.peek().kind == tokComma {
						p.next()
						continue
					}
					break
				}
			}
			if p.peek().kind != tokRParen {
				return nil, ErrValue
			}
			p.next()
			return &callExpr{name: tok.text, args: args}, ""
		}
		// Boolean literal
		upper := strings.ToUpper(tok.text)
		if upper == "TRUE" {
			return &litExpr{v: boolVal(true)}, ""
		}
		if upper == "FALSE" {
			return &litExpr{v: boolVal(false)}, ""
		}
		// Cell reference or range
		c1, r1, ok := ParseCellRef(tok.text)
		if !ok {
			return &litExpr{v: errVal(ErrName)}, ""
		}
		if p.peek().kind == tokColon {
			p.next()
			endTok := p.next()
			if endTok.kind != tokIdent {
				return nil, ErrRef
			}
			c2, r2, ok := ParseCellRef(endTok.text)
			if !ok {
				return nil, ErrRef
			}
			return &rangeRefExpr{c1: c1, r1: r1, c2: c2, r2: r2}, ""
		}
		return &cellRefExpr{col: c1, row: r1}, ""

	default:
		return nil, ErrValue
	}
}

func (p *parser) parseRefAfterSheet(sheetName string) (expr, string) {
	refTok := p.next()
	if refTok.kind != tokIdent {
		return nil, ErrRef
	}
	c1, r1, ok := ParseCellRef(refTok.text)
	if !ok {
		return nil, ErrRef
	}
	if p.peek().kind == tokColon {
		p.next()
		endTok := p.next()
		if endTok.kind != tokIdent {
			return nil, ErrRef
		}
		c2, r2, ok := ParseCellRef(endTok.text)
		if !ok {
			return nil, ErrRef
		}
		return &rangeRefExpr{sheet: sheetName, c1: c1, r1: r1, c2: c2, r2: r2}, ""
	}
	return &cellRefExpr{sheet: sheetName, col: c1, row: r1}, ""
}

// --- Evaluator ---

type evalState int

const (
	stateUnvisited evalState = iota
	stateVisiting
	stateDone
)

type cellKey struct {
	sheet string
	ref   string
}

type evaluator struct {
	sheetsByName map[string]Sheet
	sheetOrder   []string
	state        map[cellKey]evalState
	cache        map[cellKey]val
	impliedKind  map[cellKey]string // e.g. "percent", "currency:$" for raw literals
	now          func() time.Time
}

func newEvaluator(sheets []Sheet) *evaluator {
	ev := &evaluator{
		sheetsByName: make(map[string]Sheet, len(sheets)),
		sheetOrder:   make([]string, 0, len(sheets)),
		state:        make(map[cellKey]evalState),
		cache:        make(map[cellKey]val),
		impliedKind:  make(map[cellKey]string),
		now:          func() time.Time { return time.Now().UTC() },
	}
	for _, s := range sheets {
		normCells := make(map[string]Cell, len(s.Cells))
		for k, c := range s.Cells {
			if nk, ok := NormalizeCellRef(k); ok {
				normCells[nk] = c
			}
		}
		ns := s
		ns.Cells = normCells
		key := strings.ToLower(s.Name)
		ev.sheetsByName[key] = ns
		ev.sheetOrder = append(ev.sheetOrder, key)
	}
	return ev
}

func (ev *evaluator) sheetByName(name string) (Sheet, bool) {
	s, ok := ev.sheetsByName[strings.ToLower(name)]
	return s, ok
}

func (ev *evaluator) evalCell(sheetName, ref string) val {
	normRef, ok := NormalizeCellRef(ref)
	if !ok {
		return errVal(ErrRef)
	}
	sheet, ok := ev.sheetByName(sheetName)
	if !ok {
		return errVal(ErrRef)
	}
	key := cellKey{sheet: strings.ToLower(sheet.Name), ref: normRef}
	switch ev.state[key] {
	case stateDone:
		return ev.cache[key]
	case stateVisiting:
		return errVal(ErrCirc)
	}

	cell, exists := sheet.Cells[normRef]
	if !exists || cell.Raw == "" {
		ev.state[key] = stateDone
		ev.cache[key] = emptyVal()
		return emptyVal()
	}

	ev.state[key] = stateVisiting
	v := ev.evalRaw(sheet.Name, key, cell)
	ev.state[key] = stateDone
	ev.cache[key] = v
	return v
}

func (ev *evaluator) evalRaw(sheetName string, key cellKey, cell Cell) val {
	raw := cell.Raw
	if raw == "" {
		return emptyVal()
	}
	if strings.HasPrefix(raw, "=") {
		formula := strings.TrimSpace(raw[1:])
		ast, errCode := parseFormula(formula)
		if errCode != "" {
			return errVal(errCode)
		}
		v := ast.eval(ev, sheetName)
		if v.kind == valRange {
			if len(v.rng.rows) == 1 && len(v.rng.rows[0]) == 1 {
				return v.rng.rows[0][0]
			}
			return errVal(ErrValue)
		}
		return v
	}
	if strings.HasPrefix(raw, "'") {
		return strVal(raw[1:])
	}
	if cell.Format != nil && cell.Format.Kind == "text" {
		return strVal(raw)
	}
	upper := strings.ToUpper(strings.TrimSpace(raw))
	if upper == "TRUE" {
		return boolVal(true)
	}
	if upper == "FALSE" {
		return boolVal(false)
	}
	if n, implied, ok := parseNumericLiteral(raw); ok {
		if implied != "" {
			ev.impliedKind[key] = implied
		}
		return numVal(n)
	}
	return strVal(raw)
}

func (ev *evaluator) toEvaluatedCell(sheetName, ref string, cell Cell, v val) EvaluatedCell {
	ec := EvaluatedCell{
		Raw:    cell.Raw,
		Format: cell.Format,
	}
	if v.isError() {
		ec.Error = v.errCode
		ec.Display = v.errCode
		return ec
	}
	ec.Value = v.toAny()
	fmtSpec := cell.Format
	if fmtSpec == nil || fmtSpec.Kind == "" || fmtSpec.Kind == "auto" {
		key := cellKey{sheet: strings.ToLower(sheetName), ref: ref}
		if implied, ok := ev.impliedKind[key]; ok {
			cp := CellFormat{}
			if fmtSpec != nil {
				cp = *fmtSpec
			}
			if implied == "percent" {
				cp.Kind = "percent"
				fmtSpec = &cp
			} else if strings.HasPrefix(implied, "currency:") {
				cp.Kind = "currency"
				cp.Currency = strings.TrimPrefix(implied, "currency:")
				fmtSpec = &cp
			}
		}
	}
	ec.Display = FormatValue(ec.Value, fmtSpec)
	return ec
}

// EvaluateWorkbook evaluates every cell in every sheet deterministically.
func EvaluateWorkbook(sheets []Sheet) EvaluatedWorkbook {
	ev := newEvaluator(sheets)
	out := EvaluatedWorkbook{
		Sheets: make([]EvaluatedSheet, 0, len(sheets)),
	}
	for _, s := range sheets {
		es := EvaluatedSheet{
			ID:           s.ID,
			Name:         s.Name,
			Cells:        make(map[string]EvaluatedCell, len(s.Cells)),
			ColumnWidths: cloneIntMap(s.ColumnWidths),
			FrozenRows:   s.FrozenRows,
			FrozenCols:   s.FrozenCols,
		}
		refs := make([]string, 0, len(s.Cells))
		for k := range s.Cells {
			if nk, ok := NormalizeCellRef(k); ok {
				refs = append(refs, nk)
			}
		}
		sort.Strings(refs)

		maxR, maxC := 0, 0
		sheetData, _ := ev.sheetByName(s.Name)
		for _, ref := range refs {
			cell := sheetData.Cells[ref]
			if cell.Raw == "" && cell.Format == nil {
				continue
			}
			c, r, ok := ParseCellRef(ref)
			if ok {
				if r > maxR {
					maxR = r
				}
				if c > maxC {
					maxC = c
				}
			}
			v := ev.evalCell(s.Name, ref)
			es.Cells[ref] = ev.toEvaluatedCell(s.Name, ref, cell, v)
		}
		es.RowCount = maxR
		es.ColCount = maxC
		out.Sheets = append(out.Sheets, es)
	}
	return out
}

// EvaluateFormula evaluates an ad-hoc formula string in the context of a workbook and sheet.
func EvaluateFormula(sheets []Sheet, sheetName, formula string) EvaluatedCell {
	ev := newEvaluator(sheets)
	if sheetName == "" && len(sheets) > 0 {
		sheetName = sheets[0].Name
	}
	raw := formula
	if !strings.HasPrefix(strings.TrimSpace(raw), "=") {
		raw = "=" + raw
	}
	cell := Cell{Raw: raw}
	key := cellKey{sheet: strings.ToLower(sheetName), ref: "__eval__"}
	v := ev.evalRaw(sheetName, key, cell)
	return ev.toEvaluatedCell(sheetName, "__eval__", cell, v)
}

func cloneIntMap(m map[string]int) map[string]int {
	if len(m) == 0 {
		return nil
	}
	out := make(map[string]int, len(m))
	for k, v := range m {
		out[k] = v
	}
	return out
}

// --- Built-in Functions ---

func evalFunc(ev *evaluator, sheetName, name string, args []expr) val {
	// Lazy / short-circuiting functions first.
	switch name {
	case "IF":
		if len(args) < 2 || len(args) > 3 {
			return errVal(ErrValue)
		}
		cv := args[0].eval(ev, sheetName)
		if cv.isError() {
			return cv
		}
		b, errCode := cv.toBool()
		if errCode != "" {
			return errVal(errCode)
		}
		if b {
			return args[1].eval(ev, sheetName)
		}
		if len(args) == 3 {
			return args[2].eval(ev, sheetName)
		}
		return boolVal(false)

	case "IFS":
		if len(args) < 2 || len(args)%2 != 0 {
			return errVal(ErrValue)
		}
		for i := 0; i < len(args); i += 2 {
			cv := args[i].eval(ev, sheetName)
			if cv.isError() {
				return cv
			}
			b, errCode := cv.toBool()
			if errCode != "" {
				return errVal(errCode)
			}
			if b {
				return args[i+1].eval(ev, sheetName)
			}
		}
		return errVal(ErrNA)

	case "IFERROR":
		if len(args) != 2 {
			return errVal(ErrValue)
		}
		v := args[0].eval(ev, sheetName)
		if v.isError() {
			return args[1].eval(ev, sheetName)
		}
		return v
	}

	// Eagerly evaluate all arguments for remaining functions.
	vals := make([]val, len(args))
	for i, a := range args {
		vals[i] = a.eval(ev, sheetName)
	}

	switch name {
	// --- Aggregation & Statistics ---
	case "SUM":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		sum := 0.0
		for _, n := range nums {
			sum += n
		}
		return numVal(sum)

	case "AVERAGE", "AVG":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		if len(nums) == 0 {
			return errVal(ErrDivZero)
		}
		sum := 0.0
		for _, n := range nums {
			sum += n
		}
		return numVal(sum / float64(len(nums)))

	case "MIN":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		if len(nums) == 0 {
			return numVal(0)
		}
		m := nums[0]
		for _, n := range nums[1:] {
			if n < m {
				m = n
			}
		}
		return numVal(m)

	case "MAX":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		if len(nums) == 0 {
			return numVal(0)
		}
		m := nums[0]
		for _, n := range nums[1:] {
			if n > m {
				m = n
			}
		}
		return numVal(m)

	case "COUNT":
		nums, errCode := collectNumbers(vals, true)
		if errCode != "" {
			return errVal(errCode)
		}
		return numVal(float64(len(nums)))

	case "COUNTA":
		count := 0
		for _, v := range vals {
			if v.kind == valRange {
				for _, row := range v.rng.rows {
					for _, cell := range row {
						if cell.kind != valEmpty {
							count++
						}
					}
				}
			} else if v.kind != valEmpty {
				count++
			}
		}
		return numVal(float64(count))

	case "COUNTIF":
		if len(vals) != 2 {
			return errVal(ErrValue)
		}
		if vals[0].isError() {
			return vals[0]
		}
		if vals[1].isError() {
			return vals[1]
		}
		flat := flattenVals(vals[0])
		crit := vals[1]
		count := 0
		for _, cell := range flat {
			if matchesCriteria(cell, crit) {
				count++
			}
		}
		return numVal(float64(count))

	case "SUMIF":
		if len(vals) < 2 || len(vals) > 3 {
			return errVal(ErrValue)
		}
		for _, v := range vals {
			if v.isError() {
				return v
			}
		}
		critCells := flattenVals(vals[0])
		sumCells := critCells
		if len(vals) == 3 {
			sumCells = flattenVals(vals[2])
		}
		crit := vals[1]
		total := 0.0
		for i, cell := range critCells {
			if i >= len(sumCells) {
				break
			}
			if matchesCriteria(cell, crit) {
				if sumCells[i].isError() {
					return sumCells[i]
				}
				if sumCells[i].kind == valNumber {
					total += sumCells[i].num
				}
			}
		}
		return numVal(total)

	case "MEDIAN":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		if len(nums) == 0 {
			return errVal(ErrNum)
		}
		sort.Float64s(nums)
		mid := len(nums) / 2
		if len(nums)%2 == 1 {
			return numVal(nums[mid])
		}
		return numVal((nums[mid-1] + nums[mid]) / 2.0)

	case "STDEV":
		nums, errCode := collectNumbers(vals, false)
		if errCode != "" {
			return errVal(errCode)
		}
		if len(nums) < 2 {
			return errVal(ErrDivZero)
		}
		mean := 0.0
		for _, n := range nums {
			mean += n
		}
		mean /= float64(len(nums))
		sq := 0.0
		for _, n := range nums {
			d := n - mean
			sq += d * d
		}
		return numVal(math.Sqrt(sq / float64(len(nums)-1)))

	// --- Logic ---
	case "AND":
		if len(vals) == 0 {
			return errVal(ErrValue)
		}
		hasBool := false
		for _, v := range vals {
			if v.kind == valRange {
				for _, row := range v.rng.rows {
					for _, cell := range row {
						if cell.isError() {
							return cell
						}
						if cell.kind == valEmpty || cell.kind == valString {
							continue
						}
						b, errCode := cell.toBool()
						if errCode != "" {
							return errVal(errCode)
						}
						hasBool = true
						if !b {
							return boolVal(false)
						}
					}
				}
			} else {
				if v.isError() {
					return v
				}
				b, errCode := v.toBool()
				if errCode != "" {
					return errVal(errCode)
				}
				hasBool = true
				if !b {
					return boolVal(false)
				}
			}
		}
		if !hasBool {
			return errVal(ErrValue)
		}
		return boolVal(true)

	case "OR":
		if len(vals) == 0 {
			return errVal(ErrValue)
		}
		hasBool := false
		for _, v := range vals {
			if v.kind == valRange {
				for _, row := range v.rng.rows {
					for _, cell := range row {
						if cell.isError() {
							return cell
						}
						if cell.kind == valEmpty || cell.kind == valString {
							continue
						}
						b, errCode := cell.toBool()
						if errCode != "" {
							return errVal(errCode)
						}
						hasBool = true
						if b {
							return boolVal(true)
						}
					}
				}
			} else {
				if v.isError() {
					return v
				}
				b, errCode := v.toBool()
				if errCode != "" {
					return errVal(errCode)
				}
				hasBool = true
				if b {
					return boolVal(true)
				}
			}
		}
		if !hasBool {
			return errVal(ErrValue)
		}
		return boolVal(false)

	case "NOT":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		b, errCode := vals[0].toBool()
		if errCode != "" {
			return errVal(errCode)
		}
		return boolVal(!b)

	// --- Math ---
	case "ROUND":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		digits := 0.0
		if len(vals) == 2 {
			digits, errCode = vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		pow := math.Pow(10, math.Trunc(digits))
		return numVal(math.Round(n*pow) / pow)

	case "FLOOR":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		sig := 1.0
		if len(vals) == 2 {
			sig, errCode = vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
			if sig == 0 {
				return numVal(0)
			}
		}
		return numVal(math.Floor(n/sig) * sig)

	case "CEIL", "CEILING":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		sig := 1.0
		if len(vals) == 2 {
			sig, errCode = vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
			if sig == 0 {
				return numVal(0)
			}
		}
		return numVal(math.Ceil(n/sig) * sig)

	case "ABS":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		return numVal(math.Abs(n))

	case "SQRT":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		if n < 0 {
			return errVal(ErrNum)
		}
		return numVal(math.Sqrt(n))

	case "POW", "POWER":
		if len(vals) != 2 {
			return errVal(ErrValue)
		}
		base, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		exp, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		res := math.Pow(base, exp)
		if math.IsNaN(res) || math.IsInf(res, 0) {
			return errVal(ErrNum)
		}
		return numVal(res)

	case "MOD":
		if len(vals) != 2 {
			return errVal(ErrValue)
		}
		n, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		d, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		if d == 0 {
			return errVal(ErrDivZero)
		}
		// Excel MOD(n, d) = n - d * floor(n/d)
		return numVal(n - d*math.Floor(n/d))

	// --- Financial ---
	case "NPV":
		if len(vals) < 2 {
			return errVal(ErrValue)
		}
		rate, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		if rate == -1 {
			return errVal(ErrDivZero)
		}
		cfs, errCode := collectNumbers(vals[1:], false)
		if errCode != "" {
			return errVal(errCode)
		}
		npv := 0.0
		for i, cf := range cfs {
			npv += cf / math.Pow(1+rate, float64(i+1))
		}
		return numVal(npv)

	case "PMT":
		if len(vals) < 3 || len(vals) > 5 {
			return errVal(ErrValue)
		}
		rate, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		nper, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		pv, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		fv := 0.0
		if len(vals) >= 4 {
			fv, errCode = vals[3].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		payType := 0.0
		if len(vals) == 5 {
			payType, errCode = vals[4].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		if nper == 0 {
			return errVal(ErrDivZero)
		}
		if rate == 0 {
			return numVal(-(pv + fv) / nper)
		}
		pvif := math.Pow(1+rate, nper)
		pmt := rate / (pvif - 1) * -(pv*pvif + fv)
		if payType != 0 {
			pmt /= (1 + rate)
		}
		return numVal(pmt)

	case "FV":
		if len(vals) < 3 || len(vals) > 5 {
			return errVal(ErrValue)
		}
		rate, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		nper, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		pmt, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		pv := 0.0
		if len(vals) >= 4 {
			pv, errCode = vals[3].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		payType := 0.0
		if len(vals) == 5 {
			payType, errCode = vals[4].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		if rate == 0 {
			return numVal(-(pv + pmt*nper))
		}
		pvif := math.Pow(1+rate, nper)
		t := 0.0
		if payType != 0 {
			t = 1.0
		}
		return numVal(-(pv*pvif + pmt*(1+rate*t)*(pvif-1)/rate))

	case "PV":
		if len(vals) < 3 || len(vals) > 5 {
			return errVal(ErrValue)
		}
		rate, errCode := vals[0].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		nper, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		pmt, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		fv := 0.0
		if len(vals) >= 4 {
			fv, errCode = vals[3].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		payType := 0.0
		if len(vals) == 5 {
			payType, errCode = vals[4].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		if rate == 0 {
			return numVal(-(fv + pmt*nper))
		}
		pvif := math.Pow(1+rate, nper)
		t := 0.0
		if payType != 0 {
			t = 1.0
		}
		return numVal(-(fv + pmt*(1+rate*t)*(pvif-1)/rate) / pvif)

	case "IRR":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		cfs, errCode := collectNumbers(vals[:1], false)
		if errCode != "" {
			return errVal(errCode)
		}
		guess := 0.1
		if len(vals) == 2 {
			guess, errCode = vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
		}
		rate, ok := computeIRR(cfs, guess)
		if !ok {
			return errVal(ErrNum)
		}
		return numVal(rate)

	// --- Lookup ---
	case "VLOOKUP":
		return evalVLOOKUP(vals)

	case "XLOOKUP":
		return evalXLOOKUP(vals)

	case "INDEX":
		return evalINDEX(vals)

	case "MATCH":
		return evalMATCH(vals)

	// --- Text ---
	case "CONCAT", "CONCATENATE":
		var b strings.Builder
		for _, v := range vals {
			if v.kind == valRange {
				for _, row := range v.rng.rows {
					for _, cell := range row {
						if cell.isError() {
							return cell
						}
						s, errCode := cell.toString()
						if errCode != "" {
							return errVal(errCode)
						}
						b.WriteString(s)
					}
				}
			} else {
				if v.isError() {
					return v
				}
				s, errCode := v.toString()
				if errCode != "" {
					return errVal(errCode)
				}
				b.WriteString(s)
			}
		}
		return strVal(b.String())

	case "LEN":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		return numVal(float64(utf8.RuneCountInString(s)))

	case "LOWER":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		return strVal(strings.ToLower(s))

	case "UPPER":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		return strVal(strings.ToUpper(s))

	case "TRIM":
		if len(vals) != 1 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		return strVal(strings.Join(strings.Fields(s), " "))

	case "LEFT":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		n := 1
		if len(vals) == 2 {
			nf, errCode := vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
			n = int(nf)
		}
		if n < 0 {
			return errVal(ErrValue)
		}
		runes := []rune(s)
		if n > len(runes) {
			n = len(runes)
		}
		return strVal(string(runes[:n]))

	case "RIGHT":
		if len(vals) < 1 || len(vals) > 2 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		n := 1
		if len(vals) == 2 {
			nf, errCode := vals[1].toNumber()
			if errCode != "" {
				return errVal(errCode)
			}
			n = int(nf)
		}
		if n < 0 {
			return errVal(ErrValue)
		}
		runes := []rune(s)
		if n > len(runes) {
			n = len(runes)
		}
		return strVal(string(runes[len(runes)-n:]))

	case "MID":
		if len(vals) != 3 {
			return errVal(ErrValue)
		}
		s, errCode := vals[0].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		startF, errCode := vals[1].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		lenF, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		start := int(startF)
		count := int(lenF)
		if start < 1 || count < 0 {
			return errVal(ErrValue)
		}
		runes := []rune(s)
		idx := start - 1
		if idx >= len(runes) {
			return strVal("")
		}
		end := idx + count
		if end > len(runes) {
			end = len(runes)
		}
		return strVal(string(runes[idx:end]))

	case "TEXT":
		if len(vals) != 2 {
			return errVal(ErrValue)
		}
		if vals[0].isError() {
			return vals[0]
		}
		pattern, errCode := vals[1].toString()
		if errCode != "" {
			return errVal(errCode)
		}
		return strVal(formatTextPattern(vals[0], pattern))

	// --- Date / Time ---
	case "TODAY":
		if len(vals) != 0 {
			return errVal(ErrValue)
		}
		return strVal(ev.now().Format("2006-01-02"))

	case "NOW":
		if len(vals) != 0 {
			return errVal(ErrValue)
		}
		return strVal(ev.now().Format("2006-01-02 15:04:05"))

	default:
		return errVal(ErrName)
	}
}

func collectNumbers(vals []val, ignoreErrorsInRanges bool) ([]float64, string) {
	var out []float64
	for _, v := range vals {
		switch v.kind {
		case valRange:
			for _, row := range v.rng.rows {
				for _, cell := range row {
					if cell.isError() {
						if ignoreErrorsInRanges {
							continue
						}
						return nil, cell.errCode
					}
					if cell.kind == valNumber {
						out = append(out, cell.num)
					}
				}
			}
		case valError:
			if ignoreErrorsInRanges {
				continue
			}
			return nil, v.errCode
		case valEmpty:
			continue
		case valNumber:
			out = append(out, v.num)
		case valBool:
			if v.b {
				out = append(out, 1)
			} else {
				out = append(out, 0)
			}
		case valString:
			if ignoreErrorsInRanges {
				if n, _, ok := parseNumericLiteral(v.str); ok {
					out = append(out, n)
				}
				continue
			}
			n, errCode := v.toNumber()
			if errCode != "" {
				return nil, errCode
			}
			out = append(out, n)
		}
	}
	return out, ""
}

func flattenVals(v val) []val {
	if v.kind != valRange {
		return []val{v}
	}
	var out []val
	for _, row := range v.rng.rows {
		out = append(out, row...)
	}
	return out
}

func compareVals(a, b val) int {
	// Empty coerced to 0 when compared with number, "" when compared with string, false when compared with bool.
	if a.kind == valEmpty && b.kind == valEmpty {
		return 0
	}
	if a.kind == valEmpty {
		switch b.kind {
		case valNumber:
			a = numVal(0)
		case valString:
			a = strVal("")
		case valBool:
			a = boolVal(false)
		}
	} else if b.kind == valEmpty {
		switch a.kind {
		case valNumber:
			b = numVal(0)
		case valString:
			b = strVal("")
		case valBool:
			b = boolVal(false)
		}
	}

	if a.kind == valNumber && b.kind == valNumber {
		if math.Abs(a.num-b.num) < 1e-12 {
			return 0
		}
		if a.num < b.num {
			return -1
		}
		return 1
	}
	if a.kind == valString && b.kind == valString {
		la := strings.ToLower(a.str)
		lb := strings.ToLower(b.str)
		if la < lb {
			return -1
		}
		if la > lb {
			return 1
		}
		return 0
	}
	if a.kind == valBool && b.kind == valBool {
		if a.b == b.b {
			return 0
		}
		if !a.b && b.b {
			return -1
		}
		return 1
	}
	// Cross-type order: number < string < bool (Excel convention)
	rank := func(k valKind) int {
		switch k {
		case valNumber:
			return 1
		case valString:
			return 2
		case valBool:
			return 3
		default:
			return 0
		}
	}
	ra, rb := rank(a.kind), rank(b.kind)
	if ra < rb {
		return -1
	}
	if ra > rb {
		return 1
	}
	return 0
}

func matchesCriteria(cell val, crit val) bool {
	if cell.isError() {
		return false
	}
	if crit.kind == valString {
		s := crit.str
		var op string
		var rhs string
		switch {
		case strings.HasPrefix(s, ">="):
			op, rhs = ">=", s[2:]
		case strings.HasPrefix(s, "<="):
			op, rhs = "<=", s[2:]
		case strings.HasPrefix(s, "<>"):
			op, rhs = "<>", s[2:]
		case strings.HasPrefix(s, "!="):
			op, rhs = "<>", s[2:]
		case strings.HasPrefix(s, ">"):
			op, rhs = ">", s[1:]
		case strings.HasPrefix(s, "<"):
			op, rhs = "<", s[1:]
		case strings.HasPrefix(s, "="):
			op, rhs = "=", s[1:]
		}
		if op != "" {
			var target val
			if rhs == "" {
				target = emptyVal()
			} else if n, _, ok := parseNumericLiteral(rhs); ok {
				target = numVal(n)
			} else if strings.EqualFold(rhs, "TRUE") {
				target = boolVal(true)
			} else if strings.EqualFold(rhs, "FALSE") {
				target = boolVal(false)
			} else {
				target = strVal(rhs)
			}
			// For numeric inequality operators, non-numeric cells don't match
			if (op == ">" || op == ">=" || op == "<" || op == "<=") && target.kind == valNumber && cell.kind != valNumber {
				return false
			}
			if op == "=" && target.kind == valString && (strings.Contains(rhs, "*") || strings.Contains(rhs, "?")) {
				cs, _ := cell.toString()
				return wildcardMatch(strings.ToLower(cs), strings.ToLower(rhs))
			}
			cmp := compareVals(cell, target)
			switch op {
			case "=":
				return cmp == 0
			case "<>":
				return cmp != 0
			case ">":
				return cmp > 0
			case ">=":
				return cmp >= 0
			case "<":
				return cmp < 0
			case "<=":
				return cmp <= 0
			}
		}
		if strings.Contains(s, "*") || strings.Contains(s, "?") {
			if cell.kind != valString {
				return false
			}
			return wildcardMatch(strings.ToLower(cell.str), strings.ToLower(s))
		}
	}
	return compareVals(cell, crit) == 0
}

func wildcardMatch(text, pattern string) bool {
	tr := []rune(text)
	pr := []rune(pattern)
	ti, pi := 0, 0
	starIdx, matchIdx := -1, 0
	for ti < len(tr) {
		if pi < len(pr) && (pr[pi] == '?' || pr[pi] == tr[ti]) {
			ti++
			pi++
		} else if pi < len(pr) && pr[pi] == '*' {
			starIdx = pi
			matchIdx = ti
			pi++
		} else if starIdx != -1 {
			pi = starIdx + 1
			matchIdx++
			ti = matchIdx
		} else {
			return false
		}
	}
	for pi < len(pr) && pr[pi] == '*' {
		pi++
	}
	return pi == len(pr)
}

func computeIRR(cfs []float64, guess float64) (float64, bool) {
	if len(cfs) < 2 {
		return 0, false
	}
	hasPos, hasNeg := false, false
	for _, cf := range cfs {
		if cf > 0 {
			hasPos = true
		} else if cf < 0 {
			hasNeg = true
		}
	}
	if !hasPos || !hasNeg {
		return 0, false
	}
	npvAt := func(r float64) (float64, float64) {
		f, df := 0.0, 0.0
		for i, cf := range cfs {
			t := float64(i)
			denom := math.Pow(1+r, t)
			f += cf / denom
			if i > 0 {
				df -= t * cf / (denom * (1 + r))
			}
		}
		return f, df
	}
	// Newton-Raphson
	r := guess
	if r <= -0.9999 {
		r = 0.1
	}
	for iter := 0; iter < 100; iter++ {
		f, df := npvAt(r)
		if math.Abs(f) < 1e-10 {
			return r, true
		}
		if math.Abs(df) < 1e-14 {
			break
		}
		next := r - f/df
		if math.IsNaN(next) || math.IsInf(next, 0) || next <= -1.0 {
			break
		}
		if math.Abs(next-r) < 1e-10 {
			return next, true
		}
		r = next
	}
	// Fallback bisection on [-0.99, 10.0]
	lo, hi := -0.99, 10.0
	flo, _ := npvAt(lo)
	fhi, _ := npvAt(hi)
	if flo*fhi > 0 {
		return 0, false
	}
	for iter := 0; iter < 200; iter++ {
		mid := (lo + hi) / 2
		fmid, _ := npvAt(mid)
		if math.Abs(fmid) < 1e-10 || (hi-lo) < 1e-10 {
			return mid, true
		}
		if flo*fmid <= 0 {
			hi = mid
		} else {
			lo = mid
			flo = fmid
		}
	}
	return (lo + hi) / 2, true
}

func evalVLOOKUP(vals []val) val {
	if len(vals) < 3 || len(vals) > 4 {
		return errVal(ErrValue)
	}
	lookup := vals[0]
	if lookup.isError() {
		return lookup
	}
	table := vals[1]
	if table.isError() {
		return table
	}
	if table.kind != valRange || len(table.rng.rows) == 0 {
		return errVal(ErrValue)
	}
	colIdxF, errCode := vals[2].toNumber()
	if errCode != "" {
		return errVal(errCode)
	}
	colIdx := int(colIdxF)
	if colIdx < 1 {
		return errVal(ErrValue)
	}
	if colIdx > len(table.rng.rows[0]) {
		return errVal(ErrRef)
	}
	approx := true
	if len(vals) == 4 {
		b, errCode := vals[3].toBool()
		if errCode != "" {
			return errVal(errCode)
		}
		approx = b
	}
	if !approx {
		for _, row := range table.rng.rows {
			if compareVals(row[0], lookup) == 0 {
				return row[colIdx-1]
			}
		}
		return errVal(ErrNA)
	}
	bestIdx := -1
	for i, row := range table.rng.rows {
		cmp := compareVals(row[0], lookup)
		if cmp == 0 {
			return row[colIdx-1]
		}
		if cmp < 0 {
			bestIdx = i
		} else {
			break
		}
	}
	if bestIdx == -1 {
		return errVal(ErrNA)
	}
	return table.rng.rows[bestIdx][colIdx-1]
}

func evalXLOOKUP(vals []val) val {
	if len(vals) < 3 || len(vals) > 6 {
		return errVal(ErrValue)
	}
	lookup := vals[0]
	if lookup.isError() {
		return lookup
	}
	if vals[1].isError() {
		return vals[1]
	}
	if vals[2].isError() {
		return vals[2]
	}
	lookupArr := flattenVals(vals[1])
	returnArr := flattenVals(vals[2])
	if len(lookupArr) != len(returnArr) || len(lookupArr) == 0 {
		return errVal(ErrValue)
	}
	hasFallback := len(vals) >= 4
	fallback := errVal(ErrNA)
	if hasFallback {
		fallback = vals[3]
	}
	matchMode := 0
	if len(vals) >= 5 {
		mf, errCode := vals[4].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		matchMode = int(mf)
	}
	searchMode := 1
	if len(vals) >= 6 {
		sf, errCode := vals[5].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		searchMode = int(sf)
	}

	indices := make([]int, len(lookupArr))
	if searchMode == -1 {
		for i := range lookupArr {
			indices[i] = len(lookupArr) - 1 - i
		}
	} else {
		for i := range lookupArr {
			indices[i] = i
		}
	}

	switch matchMode {
	case 0:
		for _, idx := range indices {
			if compareVals(lookupArr[idx], lookup) == 0 {
				return returnArr[idx]
			}
		}
	case 2:
		pat, _ := lookup.toString()
		pat = strings.ToLower(pat)
		for _, idx := range indices {
			s, _ := lookupArr[idx].toString()
			if wildcardMatch(strings.ToLower(s), pat) {
				return returnArr[idx]
			}
		}
	case -1:
		best := -1
		for _, idx := range indices {
			cmp := compareVals(lookupArr[idx], lookup)
			if cmp == 0 {
				return returnArr[idx]
			}
			if cmp < 0 && (best == -1 || compareVals(lookupArr[idx], lookupArr[best]) > 0) {
				best = idx
			}
		}
		if best != -1 {
			return returnArr[best]
		}
	case 1:
		best := -1
		for _, idx := range indices {
			cmp := compareVals(lookupArr[idx], lookup)
			if cmp == 0 {
				return returnArr[idx]
			}
			if cmp > 0 && (best == -1 || compareVals(lookupArr[idx], lookupArr[best]) < 0) {
				best = idx
			}
		}
		if best != -1 {
			return returnArr[best]
		}
	default:
		return errVal(ErrValue)
	}

	return fallback
}

func evalINDEX(vals []val) val {
	if len(vals) < 2 || len(vals) > 3 {
		return errVal(ErrValue)
	}
	arr := vals[0]
	if arr.isError() {
		return arr
	}
	if arr.kind != valRange || len(arr.rng.rows) == 0 {
		return errVal(ErrValue)
	}
	rowF, errCode := vals[1].toNumber()
	if errCode != "" {
		return errVal(errCode)
	}
	rowNum := int(rowF)
	colNum := 1
	if len(vals) == 3 {
		colF, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		colNum = int(colF)
	} else if len(arr.rng.rows) == 1 && len(arr.rng.rows[0]) > 1 {
		// 1D horizontal range: INDEX(A1:E1, 3) -> col 3, row 1
		colNum = rowNum
		rowNum = 1
	}
	if rowNum < 1 || rowNum > len(arr.rng.rows) {
		return errVal(ErrRef)
	}
	row := arr.rng.rows[rowNum-1]
	if colNum < 1 || colNum > len(row) {
		return errVal(ErrRef)
	}
	return row[colNum-1]
}

func evalMATCH(vals []val) val {
	if len(vals) < 2 || len(vals) > 3 {
		return errVal(ErrValue)
	}
	lookup := vals[0]
	if lookup.isError() {
		return lookup
	}
	if vals[1].isError() {
		return vals[1]
	}
	arr := flattenVals(vals[1])
	matchType := 1
	if len(vals) == 3 {
		mf, errCode := vals[2].toNumber()
		if errCode != "" {
			return errVal(errCode)
		}
		matchType = int(mf)
	}

	switch matchType {
	case 0:
		if lookup.kind == valString && (strings.Contains(lookup.str, "*") || strings.Contains(lookup.str, "?")) {
			pat := strings.ToLower(lookup.str)
			for i, item := range arr {
				if item.kind == valString && wildcardMatch(strings.ToLower(item.str), pat) {
					return numVal(float64(i + 1))
				}
			}
			return errVal(ErrNA)
		}
		for i, item := range arr {
			if compareVals(item, lookup) == 0 {
				return numVal(float64(i + 1))
			}
		}
		return errVal(ErrNA)

	case 1:
		best := -1
		for i, item := range arr {
			cmp := compareVals(item, lookup)
			if cmp == 0 {
				return numVal(float64(i + 1))
			}
			if cmp < 0 {
				best = i
			} else {
				break
			}
		}
		if best == -1 {
			return errVal(ErrNA)
		}
		return numVal(float64(best + 1))

	case -1:
		best := -1
		for i, item := range arr {
			cmp := compareVals(item, lookup)
			if cmp == 0 {
				return numVal(float64(i + 1))
			}
			if cmp > 0 {
				best = i
			} else {
				break
			}
		}
		if best == -1 {
			return errVal(ErrNA)
		}
		return numVal(float64(best + 1))

	default:
		return errVal(ErrValue)
	}
}

// --- Display Formatting ---

// FormatValue formats a computed cell value according to an optional CellFormat.
func FormatValue(v any, format *CellFormat) string {
	if v == nil {
		return ""
	}
	switch x := v.(type) {
	case bool:
		if x {
			return "TRUE"
		}
		return "FALSE"
	case string:
		if format != nil && format.Kind == "date" {
			if t, ok := parseDateString(x); ok {
				return t.Format("2006-01-02")
			}
		}
		return x
	case time.Time:
		return x.Format("2006-01-02")
	case float64:
		return formatNumberValue(x, format)
	case int:
		return formatNumberValue(float64(x), format)
	default:
		return fmt.Sprint(v)
	}
}

func formatNumberValue(n float64, format *CellFormat) string {
	n = cleanZero(n)
	kind := "auto"
	if format != nil && format.Kind != "" {
		kind = format.Kind
	}
	switch kind {
	case "currency":
		dec := 2
		if format != nil && format.Decimals != nil && *format.Decimals >= 0 {
			dec = *format.Decimals
		}
		sym := currencySymbol(format.Currency)
		neg := n < 0
		s := formatWithCommas(math.Abs(n), dec)
		if neg {
			return "-" + sym + s
		}
		return sym + s

	case "percent":
		pct := n * 100.0
		if format != nil && format.Decimals != nil && *format.Decimals >= 0 {
			return fmt.Sprintf("%.*f%%", *format.Decimals, cleanZero(pct))
		}
		// Default: up to 2 decimals, trimming trailing zeros (e.g. 12.5%, 50%, 12.34%)
		s := fmt.Sprintf("%.2f", cleanZero(pct))
		s = strings.TrimRight(strings.TrimRight(s, "0"), ".")
		return s + "%"

	case "number":
		if format != nil && format.Decimals != nil && *format.Decimals >= 0 {
			return formatWithCommas(n, *format.Decimals)
		}
		return formatAutoCommas(n)

	case "date":
		// Excel serial date (days since 1899-12-30)
		base := time.Date(1899, 12, 30, 0, 0, 0, 0, time.UTC)
		return base.AddDate(0, 0, int(math.Round(n))).Format("2006-01-02")

	case "text":
		return strconv.FormatFloat(n, 'f', -1, 64)

	default: // auto
		if format != nil && format.Decimals != nil && *format.Decimals >= 0 {
			return formatWithCommas(n, *format.Decimals)
		}
		return strconv.FormatFloat(n, 'f', -1, 64)
	}
}

func currencySymbol(code string) string {
	switch strings.ToUpper(strings.TrimSpace(code)) {
	case "", "USD", "$":
		return "$"
	case "EUR", "€":
		return "€"
	case "GBP", "£":
		return "£"
	case "JPY", "¥":
		return "¥"
	default:
		return code
	}
}

func formatWithCommas(n float64, decimals int) string {
	neg := n < 0
	abs := math.Abs(n)
	raw := strconv.FormatFloat(abs, 'f', decimals, 64)
	intPart, fracPart, hasDot := strings.Cut(raw, ".")
	grouped := addThousandsCommas(intPart)
	if hasDot {
		grouped += "." + fracPart
	}
	if neg {
		return "-" + grouped
	}
	return grouped
}

func formatAutoCommas(n float64) string {
	neg := n < 0
	abs := math.Abs(n)
	raw := strconv.FormatFloat(abs, 'f', -1, 64)
	intPart, fracPart, hasDot := strings.Cut(raw, ".")
	grouped := addThousandsCommas(intPart)
	if hasDot {
		grouped += "." + fracPart
	}
	if neg {
		return "-" + grouped
	}
	return grouped
}

func addThousandsCommas(intPart string) string {
	n := len(intPart)
	if n <= 3 {
		return intPart
	}
	var b strings.Builder
	rem := n % 3
	if rem > 0 {
		b.WriteString(intPart[:rem])
		if rem < n {
			b.WriteByte(',')
		}
	}
	for i := rem; i < n; i += 3 {
		if i > rem {
			b.WriteByte(',')
		}
		b.WriteString(intPart[i : i+3])
	}
	return b.String()
}

func parseDateString(s string) (time.Time, bool) {
	s = strings.TrimSpace(s)
	for _, layout := range []string{"2006-01-02", "2006/01/02", "01/02/2006", time.RFC3339} {
		if t, err := time.Parse(layout, s); err == nil {
			return t, true
		}
	}
	return time.Time{}, false
}

func formatTextPattern(v val, pattern string) string {
	if v.kind == valString {
		if t, ok := parseDateString(v.str); ok && strings.ContainsAny(strings.ToLower(pattern), "ymd") {
			return formatDatePattern(t, pattern)
		}
		return v.str
	}
	n, errCode := v.toNumber()
	if errCode != "" {
		s, _ := v.toString()
		return s
	}
	p := strings.TrimSpace(pattern)
	if strings.HasSuffix(p, "%") {
		dec := 0
		if idx := strings.IndexByte(p, '.'); idx >= 0 {
			for i := idx + 1; i < len(p); i++ {
				if p[i] == '0' || p[i] == '#' {
					dec++
				}
			}
		}
		return FormatValue(n, &CellFormat{Kind: "percent", Decimals: &dec})
	}
	for _, sym := range []string{"$", "€", "£", "¥"} {
		if strings.HasPrefix(p, sym) {
			dec := 0
			if idx := strings.IndexByte(p, '.'); idx >= 0 {
				for i := idx + 1; i < len(p); i++ {
					if p[i] == '0' || p[i] == '#' {
						dec++
					}
				}
			}
			return FormatValue(n, &CellFormat{Kind: "currency", Currency: sym, Decimals: &dec})
		}
	}
	dec := 0
	if idx := strings.IndexByte(p, '.'); idx >= 0 {
		for i := idx + 1; i < len(p); i++ {
			if p[i] == '0' || p[i] == '#' {
				dec++
			}
		}
	}
	if strings.Contains(p, ",") {
		return formatWithCommas(n, dec)
	}
	return strconv.FormatFloat(cleanZero(n), 'f', dec, 64)
}

func formatDatePattern(t time.Time, pattern string) string {
	r := strings.NewReplacer(
		"YYYY", t.Format("2006"),
		"yyyy", t.Format("2006"),
		"MM", t.Format("01"),
		"mm", t.Format("01"),
		"DD", t.Format("02"),
		"dd", t.Format("02"),
	)
	return r.Replace(pattern)
}

// --- CSV Import / Export ---

// ImportCSV parses CSV text into a Sheet with cells populated in A1 coordinates.
func ImportCSV(name, csvText string) (Sheet, error) {
	if strings.TrimSpace(name) == "" {
		name = "Sheet1"
	}
	r := csv.NewReader(strings.NewReader(csvText))
	r.FieldsPerRecord = -1
	records, err := r.ReadAll()
	if err != nil {
		return Sheet{}, fmt.Errorf("parse csv: %w", err)
	}
	cells := make(map[string]Cell)
	for rowIdx, rec := range records {
		for colIdx, field := range rec {
			if field == "" {
				continue
			}
			ref := FormatCellRef(colIdx+1, rowIdx+1)
			cells[ref] = Cell{Raw: field}
		}
	}
	return Sheet{
		ID:           newSheetID(name),
		Name:         strings.TrimSpace(name),
		Cells:        cells,
		ColumnWidths: map[string]int{},
	}, nil
}

// ExportCSV serializes an EvaluatedSheet's display values into CSV text.
func ExportCSV(evalSheet EvaluatedSheet) (string, error) {
	maxRow, maxCol := evalSheet.RowCount, evalSheet.ColCount
	for ref := range evalSheet.Cells {
		c, r, ok := ParseCellRef(ref)
		if !ok {
			continue
		}
		if r > maxRow {
			maxRow = r
		}
		if c > maxCol {
			maxCol = c
		}
	}
	if maxRow == 0 || maxCol == 0 {
		return "", nil
	}
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	for r := 1; r <= maxRow; r++ {
		row := make([]string, maxCol)
		for c := 1; c <= maxCol; c++ {
			ref := FormatCellRef(c, r)
			if cell, ok := evalSheet.Cells[ref]; ok {
				row[c-1] = cell.Display
			}
		}
		if err := w.Write(row); err != nil {
			return "", fmt.Errorf("write csv row %d: %w", r, err)
		}
	}
	w.Flush()
	if err := w.Error(); err != nil {
		return "", fmt.Errorf("flush csv: %w", err)
	}
	return buf.String(), nil
}

func newSheetID(name string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(strings.TrimSpace(name)) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			b.WriteRune(r)
		} else if b.Len() > 0 && b.String()[b.Len()-1] != '-' {
			b.WriteByte('-')
		}
	}
	slug := strings.Trim(b.String(), "-")
	if slug == "" {
		slug = "sheet"
	}
	if len(slug) > 20 {
		slug = slug[:20]
	}
	return slug + "-" + uuid.NewString()[:8]
}
