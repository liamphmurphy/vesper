package sheets_test

import (
	"math"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/sheets"
)

func intPtr(v int) *int { return &v }

func approxEqual(a, b, tol float64) bool {
	return math.Abs(a-b) <= tol
}

func assertNumCell(t *testing.T, ec sheets.EvaluatedCell, want float64, tol float64) {
	t.Helper()
	if ec.Error != "" {
		t.Fatalf("cell %q returned error %s (want %v)", ec.Raw, ec.Error, want)
	}
	got, ok := ec.Value.(float64)
	if !ok {
		t.Fatalf("cell %q value = %T(%v), want float64(%v)", ec.Raw, ec.Value, ec.Value, want)
	}
	if !approxEqual(got, want, tol) {
		t.Fatalf("cell %q value = %v, want %v (tol %v)", ec.Raw, got, want, tol)
	}
}

func TestA1Helpers(t *testing.T) {
	if idx, ok := sheets.ColToIndex("A"); !ok || idx != 1 {
		t.Fatalf("ColToIndex(A) = %d, %v", idx, ok)
	}
	if idx, ok := sheets.ColToIndex("Z"); !ok || idx != 26 {
		t.Fatalf("ColToIndex(Z) = %d, %v", idx, ok)
	}
	if idx, ok := sheets.ColToIndex("AA"); !ok || idx != 27 {
		t.Fatalf("ColToIndex(AA) = %d, %v", idx, ok)
	}
	if got := sheets.IndexToCol(27); got != "AA" {
		t.Fatalf("IndexToCol(27) = %q, want AA", got)
	}
	if c, r, ok := sheets.ParseCellRef("$AA$12"); !ok || c != 27 || r != 12 {
		t.Fatalf("ParseCellRef($AA$12) = %d, %d, %v", c, r, ok)
	}
	if ref, ok := sheets.NormalizeCellRef("$b$4"); !ok || ref != "B4" {
		t.Fatalf("NormalizeCellRef($b$4) = %q, %v", ref, ok)
	}
}

func TestArithmeticAndOperators(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "s1",
			Name: "Sheet1",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "10"},
				"A2": {Raw: "3"},
				"B1": {Raw: "=A1 + A2 * 2"},
				"B2": {Raw: "=(A1 + A2) * 2"},
				"B3": {Raw: "=2^3 + 100 * 50%"},
				"B4": {Raw: "=-A1 + +A2"},
				"B5": {Raw: `="Hello " & "World"`},
				"B6": {Raw: "=A1 > A2"},
				"B7": {Raw: "=A1 <> 10"},
				"B8": {Raw: "=A1 != 5"},
				"B9": {Raw: "=A1 / 0"},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	cells := ev.Sheets[0].Cells

	assertNumCell(t, cells["B1"], 16, 1e-9)
	assertNumCell(t, cells["B2"], 26, 1e-9)
	assertNumCell(t, cells["B3"], 58, 1e-9)
	assertNumCell(t, cells["B4"], -7, 1e-9)
	if cells["B5"].Value != "Hello World" || cells["B5"].Display != "Hello World" {
		t.Fatalf("B5 = %+v", cells["B5"])
	}
	if cells["B6"].Value != true || cells["B6"].Display != "TRUE" {
		t.Fatalf("B6 = %+v", cells["B6"])
	}
	if cells["B7"].Value != false || cells["B7"].Display != "FALSE" {
		t.Fatalf("B7 = %+v", cells["B7"])
	}
	if cells["B8"].Value != true {
		t.Fatalf("B8 = %+v", cells["B8"])
	}
	if cells["B9"].Error != sheets.ErrDivZero || cells["B9"].Display != sheets.ErrDivZero {
		t.Fatalf("B9 = %+v, want #DIV/0!", cells["B9"])
	}
}

func TestCrossSheetRefsAndRanges(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "s1",
			Name: "Summary",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "=SUM('Monthly Budget'!B2:B4)"},
				"A2": {Raw: "=Sheet2!A1 * 2"},
				"A3": {Raw: "=AVERAGE('Monthly Budget'!B2:B4)"},
				"A4": {Raw: "=MissingSheet!A1"},
			},
		},
		{
			ID:   "s2",
			Name: "Monthly Budget",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "Category"},
				"B1": {Raw: "Amount"},
				"A2": {Raw: "Rent"},
				"B2": {Raw: "$2,000"},
				"A3": {Raw: "Food"},
				"B3": {Raw: "600"},
				"A4": {Raw: "Utilities"},
				"B4": {Raw: "400"},
			},
		},
		{
			ID:   "s3",
			Name: "Sheet2",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "21"},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	sumCells := ev.Sheets[0].Cells
	assertNumCell(t, sumCells["A1"], 3000, 1e-9)
	assertNumCell(t, sumCells["A2"], 42, 1e-9)
	assertNumCell(t, sumCells["A3"], 1000, 1e-9)
	if sumCells["A4"].Error != sheets.ErrRef {
		t.Fatalf("A4 error = %q, want %q", sumCells["A4"].Error, sheets.ErrRef)
	}
}

func TestFinancialFunctions(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "fin",
			Name: "Finance",
			Cells: map[string]sheets.Cell{
				// Cash flows for IRR & NPV
				"A1": {Raw: "-1000"},
				"A2": {Raw: "300"},
				"A3": {Raw: "400"},
				"A4": {Raw: "500"},
				// Monthly payment on $100,000 loan at 6% annual (0.5%/mo) for 360 months -> -599.55
				"B1": {Raw: "=PMT(0.06/12, 360, 100000)"},
				// Future value of $100/mo for 12 months at 0.5%/mo -> -1233.56
				"B2": {Raw: "=FV(0.06/12, 12, -100)"},
				// Present value of $599.55/mo for 360 months at 0.5%/mo -> 100,000
				"B3": {Raw: "=PV(0.06/12, 360, B1)"},
				// NPV at 10% of [300, 400, 500] -> 300/1.1 + 400/1.21 + 500/1.331 = 978.96318557
				"B4": {Raw: "=NPV(0.1, A2:A4)"},
				// IRR of [-1000, 300, 400, 500] -> ~0.088963
				"B5": {Raw: "=IRR(A1:A4)"},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	c := ev.Sheets[0].Cells

	assertNumCell(t, c["B1"], -599.550525, 1e-4)
	assertNumCell(t, c["B2"], 1233.556237, 1e-4)
	assertNumCell(t, c["B3"], 100000.0, 1e-2)
	assertNumCell(t, c["B4"], 978.96318557, 1e-4)
	assertNumCell(t, c["B5"], 0.08896339, 1e-4)
}

func TestLookupFunctions(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "lu",
			Name: "Products",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "SKU-1"}, "B1": {Raw: "Widget"}, "C1": {Raw: "19.99"},
				"A2": {Raw: "SKU-2"}, "B2": {Raw: "Gadget"}, "C2": {Raw: "49.50"},
				"A3": {Raw: "SKU-3"}, "B3": {Raw: "Gizmo"}, "C3": {Raw: "99.00"},

				// VLOOKUP exact
				"E1": {Raw: `=VLOOKUP("SKU-2", A1:C3, 3, FALSE)`},
				// VLOOKUP missing -> #N/A
				"E2": {Raw: `=VLOOKUP("SKU-9", A1:C3, 2, FALSE)`},
				// INDEX / MATCH
				"E3": {Raw: `=INDEX(C1:C3, MATCH("Gizmo", B1:B3, 0))`},
				// XLOOKUP exact
				"E4": {Raw: `=XLOOKUP("Gadget", B1:B3, C1:C3, "Not Found")`},
				// XLOOKUP fallback
				"E5": {Raw: `=XLOOKUP("Unknown", B1:B3, C1:C3, "Not Found")`},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	c := ev.Sheets[0].Cells

	assertNumCell(t, c["E1"], 49.50, 1e-9)
	if c["E2"].Error != sheets.ErrNA {
		t.Fatalf("E2 = %+v, want #N/A", c["E2"])
	}
	assertNumCell(t, c["E3"], 99.0, 1e-9)
	assertNumCell(t, c["E4"], 49.50, 1e-9)
	if c["E5"].Value != "Not Found" {
		t.Fatalf("E5 = %+v, want Not Found", c["E5"])
	}
}

func TestSumIfCountIfStatsAndLogic(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "st",
			Name: "Sales",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "North"}, "B1": {Raw: "100"},
				"A2": {Raw: "South"}, "B2": {Raw: "250"},
				"A3": {Raw: "North"}, "B3": {Raw: "150"},
				"A4": {Raw: "East"}, "B4": {Raw: "300"},
				"A5": {Raw: "North"}, "B5": {Raw: "50"},

				"D1": {Raw: `=SUMIF(A1:A5, "North", B1:B5)`},
				"D2": {Raw: `=COUNTIF(A1:A5, "North")`},
				"D3": {Raw: `=COUNTIF(B1:B5, ">=150")`},
				"D4": {Raw: `=MEDIAN(B1:B5)`},
				"D5": {Raw: `=STDEV(B1:B5)`},
				"D6": {Raw: `=IF(B1=100, "ok", 1/0)`},
				"D7": {Raw: `=IFERROR(1/0, 42)`},
				"D8": {Raw: `=IFS(B1<50, "low", B1<200, "mid", TRUE, "high")`},
				"D9": {Raw: `=AND(B1>0, OR(B2=250, FALSE), NOT(FALSE))`},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	c := ev.Sheets[0].Cells

	assertNumCell(t, c["D1"], 300, 1e-9)
	assertNumCell(t, c["D2"], 3, 1e-9)
	assertNumCell(t, c["D3"], 3, 1e-9)
	assertNumCell(t, c["D4"], 150, 1e-9)
	// Sample stdev of [100, 250, 150, 300, 50]: mean=170, sq=4900+6400+400+16900+14400=43000, sqrt(43000/4)=103.6822067666
	assertNumCell(t, c["D5"], 103.6822067666, 1e-4)
	if c["D6"].Value != "ok" {
		t.Fatalf("D6 = %+v, want ok", c["D6"])
	}
	assertNumCell(t, c["D7"], 42, 1e-9)
	if c["D8"].Value != "mid" {
		t.Fatalf("D8 = %+v, want mid", c["D8"])
	}
	if c["D9"].Value != true {
		t.Fatalf("D9 = %+v, want true", c["D9"])
	}
}

func TestCycleDetectionAndErrors(t *testing.T) {
	wb := []sheets.Sheet{
		{
			ID:   "c",
			Name: "Cycles",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "=B1 + 1"},
				"B1": {Raw: "=C1 + 1"},
				"C1": {Raw: "=A1 + 1"},
				"D1": {Raw: "=D1"},
				"E1": {Raw: "=UNKNOWNFUNC(1, 2)"},
				"F1": {Raw: `="abc" + 1`},
			},
		},
	}

	ev := sheets.EvaluateWorkbook(wb)
	c := ev.Sheets[0].Cells

	for _, ref := range []string{"A1", "B1", "C1", "D1"} {
		if c[ref].Error != sheets.ErrCirc {
			t.Fatalf("%s error = %q, want %q", ref, c[ref].Error, sheets.ErrCirc)
		}
	}
	if c["E1"].Error != sheets.ErrName {
		t.Fatalf("E1 error = %q, want %q", c["E1"].Error, sheets.ErrName)
	}
	if c["F1"].Error != sheets.ErrValue {
		t.Fatalf("F1 error = %q, want %q", c["F1"].Error, sheets.ErrValue)
	}
}

func TestDisplayFormattingAndTextFunctions(t *testing.T) {
	if got := sheets.FormatValue(1234.56, &sheets.CellFormat{Kind: "currency"}); got != "$1,234.56" {
		t.Fatalf("currency = %q, want $1,234.56", got)
	}
	if got := sheets.FormatValue(-1234.5, &sheets.CellFormat{Kind: "currency", Currency: "EUR", Decimals: intPtr(2)}); got != "-€1,234.50" {
		t.Fatalf("neg EUR = %q, want -€1,234.50", got)
	}
	if got := sheets.FormatValue(0.125, &sheets.CellFormat{Kind: "percent"}); got != "12.5%" {
		t.Fatalf("percent = %q, want 12.5%%", got)
	}
	if got := sheets.FormatValue(1234567.89, &sheets.CellFormat{Kind: "number", Decimals: intPtr(1)}); got != "1,234,567.9" {
		t.Fatalf("number = %q, want 1,234,567.9", got)
	}
	if got := sheets.FormatValue(true, nil); got != "TRUE" {
		t.Fatalf("bool = %q, want TRUE", got)
	}

	ec := sheets.EvaluateFormula(nil, "Sheet1", `=UPPER(TRIM("  hello   world  "))`)
	if ec.Value != "HELLO WORLD" {
		t.Fatalf("UPPER(TRIM) = %+v", ec)
	}
	ec = sheets.EvaluateFormula(nil, "Sheet1", `=TEXT(1234.5, "$#,##0.00")`)
	if ec.Value != "$1,234.50" {
		t.Fatalf("TEXT = %+v", ec)
	}
	ec = sheets.EvaluateFormula(nil, "Sheet1", `=MID("VesperSheets", 7, 6)`)
	if ec.Value != "Sheets" {
		t.Fatalf("MID = %+v", ec)
	}
	ec = sheets.EvaluateFormula(nil, "Sheet1", `=TODAY()`)
	if s, ok := ec.Value.(string); !ok || len(s) != 10 || !strings.Contains(s, "-") {
		t.Fatalf("TODAY() = %+v", ec)
	}
}

func TestCSVRoundTrip(t *testing.T) {
	input := "Item,Qty,Price,Total\nApples,4,1.5,=B2*C2\nBananas,10,0.75,=B3*C3\n"
	sheet, err := sheets.ImportCSV("Groceries", input)
	if err != nil {
		t.Fatalf("ImportCSV: %v", err)
	}
	if sheet.Name != "Groceries" {
		t.Fatalf("sheet.Name = %q", sheet.Name)
	}
	ev := sheets.EvaluateWorkbook([]sheets.Sheet{sheet})
	assertNumCell(t, ev.Sheets[0].Cells["D2"], 6.0, 1e-9)
	assertNumCell(t, ev.Sheets[0].Cells["D3"], 7.5, 1e-9)

	exported, err := sheets.ExportCSV(ev.Sheets[0])
	if err != nil {
		t.Fatalf("ExportCSV: %v", err)
	}
	want := "Item,Qty,Price,Total\nApples,4,1.5,6\nBananas,10,0.75,7.5\n"
	if exported != want {
		t.Fatalf("ExportCSV:\ngot:\n%s\nwant:\n%s", exported, want)
	}
}
