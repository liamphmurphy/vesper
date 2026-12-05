package sheets

import (
	"math"
	"strings"
)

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
