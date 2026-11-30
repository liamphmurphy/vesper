package sheets_test

import (
	"bytes"
	"compress/zlib"
	"context"
	"math"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/sheets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestParseOFX_SGMLAndXML(t *testing.T) {
	sgml := `OFXHEADER:100
DATA:OFXSGML
<OFX>
<BANKMSGSRSV1>
<STMTTRNRS>
<STMTRS>
<BANKTRANLIST>
<STMTTRN>
<TRNTYPE>DEBIT
<DTPOSTED>20260215120000
<TRNAMT>-42.50
<FITID>TXN-001
<NAME>Blue Bottle Coffee
<MEMO>Morning latte
</STMTTRN>
<STMTTRN>
<TRNTYPE>CREDIT
<DTPOSTED>20260216
<TRNAMT>2500.00
<FITID>TXN-002
<NAME>Payroll Direct Deposit
</STMTTRN>
</BANKTRANLIST>
</STMTRS>
</STMTTRNRS>
</BANKMSGSRSV1>
</OFX>`

	rows, cols, err := sheets.ParseOFX(sgml)
	if err != nil {
		t.Fatalf("ParseOFX(sgml): %v", err)
	}
	if len(cols) != 6 || len(rows) != 2 {
		t.Fatalf("got %d rows, %d cols; want 2 rows, 6 cols", len(rows), len(cols))
	}
	if rows[0]["date"] != "2026-02-15" || rows[0]["amount"] != "-42.50" || rows[0]["fitid"] != "TXN-001" || rows[0]["name"] != "Blue Bottle Coffee" {
		t.Fatalf("unexpected row[0]: %+v", rows[0])
	}
	if rows[1]["date"] != "2026-02-16" || rows[1]["amount"] != "2500.00" || rows[1]["type"] != "CREDIT" {
		t.Fatalf("unexpected row[1]: %+v", rows[1])
	}

	xmlOFX := `<?xml version="1.0" encoding="UTF-8"?>
<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN>
  <TRNTYPE>POS</TRNTYPE>
  <DTPOSTED>20260301093000.000[-5:EST]</DTPOSTED>
  <TRNAMT>-18.75</TRNAMT>
  <FITID>XML-99</FITID>
  <NAME>Trader Joes</NAME>
  <MEMO>Groceries</MEMO>
</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>`

	xmlRows, _, err := sheets.ParseOFX(xmlOFX)
	if err != nil {
		t.Fatalf("ParseOFX(xml): %v", err)
	}
	if len(xmlRows) != 1 || xmlRows[0]["date"] != "2026-03-01" || xmlRows[0]["fitid"] != "XML-99" || xmlRows[0]["amount"] != "-18.75" {
		t.Fatalf("unexpected xmlRows: %+v", xmlRows)
	}
}

func TestParseQIF(t *testing.T) {
	qif := `!Type:Bank
D01/15/2026
T-125.40
PWhole Foods Market
MWeekly groceries
LGroceries
N1042
^
D01/18'26
T1,200.00
PClient Invoice
MRetainer
^`

	rows, cols, err := sheets.ParseQIF(qif)
	if err != nil {
		t.Fatalf("ParseQIF: %v", err)
	}
	if len(cols) != 6 || len(rows) != 2 {
		t.Fatalf("got %d rows, %d cols; want 2 rows, 6 cols", len(rows), len(cols))
	}
	if rows[0]["date"] != "2026-01-15" || rows[0]["amount"] != "-125.40" || rows[0]["payee"] != "Whole Foods Market" || rows[0]["category"] != "Groceries" {
		t.Fatalf("unexpected qif row[0]: %+v", rows[0])
	}
	if rows[1]["date"] != "2026-01-18" || rows[1]["amount"] != "1200.00" || rows[1]["payee"] != "Client Invoice" {
		t.Fatalf("unexpected qif row[1]: %+v", rows[1])
	}
}

func TestParsePDFStatement_PlainAndFlateDecode(t *testing.T) {
	plain := `ACME Bank Statement - January 2026
01/05/2026 STARBUCKS STORE 123 -$6.75
2026-01-08 AMAZON WEB SERVICES ($84.20)
Jan 12 ACME PAYROLL +$3,200.00
`
	rows, cols, err := sheets.ParsePDFStatement([]byte(plain))
	if err != nil {
		t.Fatalf("ParsePDFStatement(plain): %v", err)
	}
	if len(cols) != 3 || len(rows) != 3 {
		t.Fatalf("got %d rows: %+v", len(rows), rows)
	}
	if rows[0]["date"] != "2026-01-05" || rows[0]["amount"] != "-6.75" {
		t.Fatalf("row[0] = %+v", rows[0])
	}
	if rows[1]["date"] != "2026-01-08" || rows[1]["amount"] != "-84.20" {
		t.Fatalf("row[1] = %+v", rows[1])
	}
	if rows[2]["date"] != "2026-01-12" || rows[2]["amount"] != "3200.00" {
		t.Fatalf("row[2] = %+v", rows[2])
	}

	// Build a minimal valid FlateDecode PDF stream containing transaction text operators.
	content := "BT\n(Statement 2026) Tj T*\n(02/03/2026 BLUE BOTTLE -14.50) Tj T*\n(02/04/2026 RENT PAYMENT -2100.00) Tj T*\nET\n"
	var compressed bytes.Buffer
	zw := zlib.NewWriter(&compressed)
	_, _ = zw.Write([]byte(content))
	_ = zw.Close()

	var pdfBuf bytes.Buffer
	pdfBuf.WriteString("%PDF-1.4\n1 0 obj << /Filter /FlateDecode >>\nstream\n")
	pdfBuf.Write(compressed.Bytes())
	pdfBuf.WriteString("\nendstream\nendobj\n%%EOF\n")

	pdfRows, _, err := sheets.ParsePDFStatement(pdfBuf.Bytes())
	if err != nil {
		t.Fatalf("ParsePDFStatement(flate): %v", err)
	}
	if len(pdfRows) != 2 {
		t.Fatalf("got %d flate rows: %+v", len(pdfRows), pdfRows)
	}
	if pdfRows[0]["date"] != "2026-02-03" || pdfRows[0]["amount"] != "-14.50" {
		t.Fatalf("pdfRows[0] = %+v", pdfRows[0])
	}
	if pdfRows[1]["date"] != "2026-02-04" || pdfRows[1]["amount"] != "-2100.00" {
		t.Fatalf("pdfRows[1] = %+v", pdfRows[1])
	}
}

func TestExtractJSONPathRows(t *testing.T) {
	payload := []byte(`{
		"data": {
			"transactions": [
				{"id": "t1", "amount": -19.99, "merchant": {"name": "Spotify"}},
				{"id": "t2", "amount": 500, "merchant": {"name": "Stripe"}}
			]
		}
	}`)
	rows, cols, err := sheets.ExtractJSONPathRows(payload, "data.transactions")
	if err != nil {
		t.Fatalf("ExtractJSONPathRows: %v", err)
	}
	if len(rows) != 2 || len(cols) != 3 {
		t.Fatalf("got %d rows, %d cols (%v)", len(rows), len(cols), cols)
	}
	if rows[0]["merchant.name"] != "Spotify" || rows[0]["amount"] != "-19.99" {
		t.Fatalf("row[0] = %+v", rows[0])
	}
	if rows[1]["id"] != "t2" || rows[1]["merchant.name"] != "Stripe" {
		t.Fatalf("row[1] = %+v", rows[1])
	}
}

func TestSmartImportDedupAndLocalCategorization(t *testing.T) {
	e := setupService(t)

	localCalled := 0
	e.svc.LocalCategorizer = func(_ context.Context, descriptions []string, _ []string) (map[string]string, error) {
		localCalled++
		out := make(map[string]string, len(descriptions))
		for _, d := range descriptions {
			if d == "Mystery Corner Bistro" {
				out[d] = "Food & Dining"
			}
		}
		return out, nil
	}

	wb, err := e.svc.CreateWorkbook(e.ctx, e.ws, e.user, sheets.CreateWorkbookInput{Title: "Personal Ledger"})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}

	ofx := `<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260301<TRNAMT>-5.50<FITID>F1<NAME>Blue Bottle Coffee</STMTTRN>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260302<TRNAMT>-64.00<FITID>F2<NAME>Mystery Corner Bistro</STMTTRN>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260303<TRNAMT>-120.00<FITID>F3<NAME>AWS Cloud Services</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>`

	rules := []sheets.CategoryRule{
		{Pattern: "coffee", MatchMode: "contains", Category: "Coffee"},
		{Pattern: `^AWS\s+`, MatchMode: "regex", Category: "Cloud Infra"},
	}

	res1, err := e.svc.ImportSmartFile(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.ImportSmartFileInput{
		SheetName:           "Checking",
		Kind:                "ofx",
		Content:             ofx,
		CategoryRules:       rules,
		AutoCategorizeLocal: true,
	})
	if err != nil {
		t.Fatalf("ImportSmartFile(1): %v", err)
	}
	if res1.RowsParsed != 3 || res1.RowsImported != 3 || res1.RowsSkippedDup != 0 {
		t.Fatalf("unexpected import counts: %+v", res1)
	}
	if res1.RowsCategorizedRule != 2 || res1.RowsCategorizedLocal != 1 || localCalled != 1 {
		t.Fatalf("unexpected categorization counts: rule=%d local=%d calls=%d", res1.RowsCategorizedRule, res1.RowsCategorizedLocal, localCalled)
	}

	// Re-importing the exact same OFX file must skip all 3 duplicates!
	res2, err := e.svc.ImportSmartFile(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.ImportSmartFileInput{
		SheetName:           "Checking",
		Kind:                "ofx",
		Content:             ofx,
		CategoryRules:       rules,
		AutoCategorizeLocal: true,
	})
	if err != nil {
		t.Fatalf("ImportSmartFile(2): %v", err)
	}
	if res2.RowsImported != 0 || res2.RowsSkippedDup != 3 {
		t.Fatalf("re-import dedup failed: imported=%d skipped=%d", res2.RowsImported, res2.RowsSkippedDup)
	}
}

func TestTwoWayKnowledgeBaseSyncAndWriteback(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Artifacts: arts}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	ws := me.WorkspaceID
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	svc := &sheets.Service{Pool: pool, Wiki: wk}

	// Create two Knowledge pages in folder "Deals" with frontmatter properties.
	titleA := "Acme Corp"
	pageA, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path:  "Deals/acme-corp",
		Title: &titleA,
		Body:  "Enterprise deal.",
		Properties: artifacts.Properties{
			"status": "Negotiation",
			"amount": 50000,
		},
	})
	if err != nil {
		t.Fatalf("SaveAsUser(A): %v", err)
	}

	titleB := "Globex Inc"
	pageB, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Path:  "Deals/globex-inc",
		Title: &titleB,
		Body:  "Renewal deal.",
		Properties: artifacts.Properties{
			"status": "Prospect",
			"amount": 25000,
		},
	})
	if err != nil {
		t.Fatalf("SaveAsUser(B): %v", err)
	}

	// Pause persona edits on pageB to test page-control enforcement.
	personCtx := pageview.Person(ctx, me.ID)
	if _, err := q.SetPageControls(personCtx, store.SetPageControlsParams{
		ID:          pageB.Note.ID,
		WorkspaceID: ws,
		Viewer:      &me.ID,
		Paused:      true,
	}); err != nil {
		t.Fatalf("SetPageControls: %v", err)
	}

	// Create a Knowledge Base over folder "Deals".
	kb, err := wk.CreateBase(ctx, ws, &me.ID, wiki.BaseInput{
		Name:   "Sales Pipeline",
		Folder: "Deals",
		Spec: wiki.BaseSpec{
			Folder: "Deals",
			Columns: []wiki.BaseColumn{
				{Key: "title"},
				{Key: "status"},
				{Key: "amount"},
			},
			Sort: []wiki.BaseSort{{Field: "title", Dir: "asc"}},
		},
	})
	if err != nil {
		t.Fatalf("CreateBase: %v", err)
	}

	wb, err := svc.CreateWorkbook(ctx, ws, me.ID, sheets.CreateWorkbookInput{Title: "RevOps"})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}

	// Bind using =BASE("Sales Pipeline") syntax.
	bound, err := svc.BindBase(ctx, ws, me.ID, wb.Workbook.ID, sheets.BindBaseInput{
		SheetName: "Pipeline",
		BaseName:  `=BASE("Sales Pipeline")`,
	})
	if err != nil {
		t.Fatalf("BindBase: %v", err)
	}
	if bound.RowsSynced != 2 || bound.Binding.BaseID == nil || *bound.Binding.BaseID != kb.ID {
		t.Fatalf("unexpected bind result: synced=%d baseID=%v", bound.RowsSynced, bound.Binding.BaseID)
	}

	// Add an extra user formula column (column E) to verify SyncBaseBinding preserves it.
	if _, err := svc.MutateWorkbook(ctx, ws, me.ID, wb.Workbook.ID, sheets.MutateWorkbookInput{
		Ops: []sheets.SheetOp{
			{Op: "set_cell", Sheet: "Pipeline", Cell: "E1", Raw: "weighted"},
			{Op: "set_cell", Sheet: "Pipeline", Cell: "E2", Raw: "=D2*0.8"},
		},
	}); err != nil {
		t.Fatalf("MutateWorkbook(formula col): %v", err)
	}

	synced, err := svc.SyncBaseBinding(ctx, ws, me.ID, wb.Workbook.ID, bound.Binding.ID)
	if err != nil {
		t.Fatalf("SyncBaseBinding: %v", err)
	}
	var pipeSheet *sheets.EvaluatedSheet
	for i := range synced.Workbook.Evaluated.Sheets {
		if synced.Workbook.Evaluated.Sheets[i].Name == "Pipeline" {
			pipeSheet = &synced.Workbook.Evaluated.Sheets[i]
			break
		}
	}
	if pipeSheet == nil {
		t.Fatal("Pipeline sheet not found after sync")
	}
	if pipeSheet.Cells["E2"].Raw != "=D2*0.8" || pipeSheet.Cells["E2"].Display != "40000" {
		t.Fatalf("extra formula column not preserved: %+v", pipeSheet.Cells["E2"])
	}

	// Push 2-way edits: update Acme Corp's status & amount as user, and attempt persona edit on paused Globex Inc.
	pushRes, err := svc.PushBaseCellEdits(ctx, ws, me.ID, wb.Workbook.ID, "Pipeline", []sheets.BaseCellEdit{
		{Cell: "C2", Value: "Closed Won"},
		{Cell: "D2", Value: "65000"},
		{Cell: "C3", Value: "Qualified", AsPersona: true},
		{Cell: "A2", Value: "illegal-path-edit"},
	})
	if err != nil {
		t.Fatalf("PushBaseCellEdits: %v", err)
	}
	if pushRes.Applied != 2 || pushRes.Paused != 1 || pushRes.Refused != 1 {
		t.Fatalf("unexpected push results: %+v", pushRes)
	}

	// Verify frontmatter was updated on Acme Corp in Knowledge.
	_, verA, err := wiki.OpenPage(personCtx, q, ws, pageA.Note.ID.String())
	if err != nil {
		t.Fatalf("OpenPage(A): %v", err)
	}
	propsA := artifacts.DecodeProperties(verA.Properties)
	if propsA["status"] != "Closed Won" {
		t.Fatalf("pageA status = %v, want Closed Won", propsA["status"])
	}

	// Verify QuerySheetRange returns compact evaluated grid for ```sheet-range embeds.
	rng, err := svc.QuerySheetRange(ctx, ws, me.ID, wb.Workbook.ID, "Pipeline", "B1:E3")
	if err != nil {
		t.Fatalf("QuerySheetRange: %v", err)
	}
	if rng.RowCount != 3 || rng.ColCount != 4 || rng.Headers[0] != "title" {
		t.Fatalf("unexpected range result: %+v", rng)
	}
}

func TestChartsAndPivotSummaries(t *testing.T) {
	e := setupService(t)

	wb, err := e.svc.CreateWorkbook(e.ctx, e.ws, e.user, sheets.CreateWorkbookInput{
		Title: "Financial Model",
		Sheets: []sheets.Sheet{{
			Name: "Data",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "Month"}, "B1": {Raw: "Region"}, "C1": {Raw: "Revenue"}, "D1": {Raw: "Expenses"},
				"A2": {Raw: "Jan"}, "B2": {Raw: "North"}, "C2": {Raw: "100"}, "D2": {Raw: "60"},
				"A3": {Raw: "Jan"}, "B3": {Raw: "South"}, "C3": {Raw: "80"}, "D3": {Raw: "50"},
				"A4": {Raw: "Feb"}, "B4": {Raw: "North"}, "C4": {Raw: "140"}, "D4": {Raw: "70"},
				"A5": {Raw: "Feb"}, "B5": {Raw: "South"}, "C5": {Raw: "60"}, "D5": {Raw: "40"},
			},
		}, {
			Name: "Summary",
			Cells: map[string]sheets.Cell{
				"A1": {Raw: "Item"}, "B1": {Raw: "Amount"}, "C1": {Raw: "Budget"},
				"A2": {Raw: "Sales"}, "B2": {Raw: "500"}, "C2": {Raw: "450"},
				"A3": {Raw: "COGS"}, "B3": {Raw: "-200"}, "C3": {Raw: "-180"},
				"A4": {Raw: "OpEx"}, "B4": {Raw: "-120"}, "C4": {Raw: "-100"},
			},
		}},
	})
	if err != nil {
		t.Fatalf("CreateWorkbook: %v", err)
	}

	// Test chart CRUD + evaluation for line, stacked_bar, waterfall, and pie.
	for _, ct := range []string{"line", "stacked_bar", "waterfall", "pie"} {
		ch, err := e.svc.CreateChart(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.CreateChartInput{
			SheetName: "Summary",
			Title:     "Chart " + ct,
			ChartType: ct,
			RangeA1:   "A1:C4",
		})
		if err != nil {
			t.Fatalf("CreateChart(%s): %v", ct, err)
		}
		ev, err := e.svc.EvaluateChart(e.ctx, e.ws, e.user, wb.Workbook.ID, ch.ID)
		if err != nil {
			t.Fatalf("EvaluateChart(%s): %v", ct, err)
		}
		if len(ev.Categories) != 3 || len(ev.Series) != 2 {
			t.Fatalf("%s: got %d cats, %d series", ct, len(ev.Categories), len(ev.Series))
		}
		if ct == "waterfall" {
			if len(ev.Waterfall) != 4 || !ev.Waterfall[3].IsTotal || ev.Waterfall[3].End != 180 {
				t.Fatalf("waterfall unexpected: %+v", ev.Waterfall)
			}
		}
		if ct == "pie" {
			if len(ev.Slices) != 3 || math.Abs(ev.Total-820) > 0.01 {
				t.Fatalf("pie unexpected: total=%v slices=%+v", ev.Total, ev.Slices)
			}
		}
	}

	// Test Pivot sum with row & col groups.
	pivSum, err := e.svc.QueryPivot(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.PivotQueryInput{
		SheetName:  "Data",
		RowField:   "Month",
		ColField:   "Region",
		ValueField: "Revenue",
		Agg:        "sum",
	})
	if err != nil {
		t.Fatalf("QueryPivot(sum): %v", err)
	}
	if pivSum.GrandTotal != 380 || pivSum.ColTotals["North"] != 240 || pivSum.ColTotals["South"] != 140 {
		t.Fatalf("unexpected pivot sum: %+v", pivSum)
	}

	// Test Pivot avg & count.
	pivAvg, err := e.svc.QueryPivot(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.PivotQueryInput{
		SheetName:  "Data",
		RowField:   "Region",
		ValueField: "Revenue",
		Agg:        "avg",
	})
	if err != nil {
		t.Fatalf("QueryPivot(avg): %v", err)
	}
	if len(pivAvg.Rows) != 2 || pivAvg.Rows[0].Key != "North" || pivAvg.Rows[0].Total != 120 {
		t.Fatalf("unexpected pivot avg: %+v", pivAvg)
	}

	pivCnt, err := e.svc.QueryPivot(e.ctx, e.ws, e.user, wb.Workbook.ID, sheets.PivotQueryInput{
		SheetName: "Data",
		RowField:  "Region",
		Agg:       "count",
		Filters:   []sheets.PivotFilter{{Field: "Month", Op: "eq", Value: "Feb"}},
	})
	if err != nil {
		t.Fatalf("QueryPivot(count): %v", err)
	}
	if pivCnt.GrandTotal != 2 || pivCnt.TotalRows != 2 {
		t.Fatalf("unexpected pivot count: %+v", pivCnt)
	}
}
