package sheets

import (
	"math"
	"strconv"
	"strings"
)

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
