package sheets

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"
	"unicode"

	"github.com/google/uuid"
)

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
