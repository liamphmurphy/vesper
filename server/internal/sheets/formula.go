package sheets

import (
	"sort"
	"strings"
	"time"
)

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
