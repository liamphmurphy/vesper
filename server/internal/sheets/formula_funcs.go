package sheets

import (
	"math"
	"sort"
	"strings"
	"unicode/utf8"
)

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
