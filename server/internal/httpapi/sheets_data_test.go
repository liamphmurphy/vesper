package httpapi

import (
	"net/http"
	"testing"

	"github.com/google/uuid"
)

func TestSheetsBidirectionalBasesFeedsChartsPivotAndMCPFlow(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)

	// 1. Seed a Knowledge page and a Knowledge Base.
	e.want("POST", "/knowledge/pages", map[string]any{
		"path":    "Finance/Holdings/VTI",
		"title":   "VTI ETF",
		"body_md": "# VTI\nCore index holding.",
		"properties": map[string]any{
			"status":     "active",
			"allocation": 60,
		},
	}, http.StatusOK)
	base := e.want("POST", "/knowledge/bases", map[string]any{
		"name":      "Holdings Base",
		"folder":    "Finance/Holdings",
		"view_type": "table",
		"spec": map[string]any{
			"columns": []map[string]any{
				{"key": "title"},
				{"key": "status"},
				{"key": "allocation"},
			},
		},
	}, http.StatusOK)
	baseID := base["id"].(string)

	// 2. Create a workbook and bind a worksheet tab live to Holdings Base.
	wb := e.want("POST", "/sheets", map[string]any{
		"title": "Personal Finance Model",
	}, http.StatusCreated)
	wbID := wb["workbook"].(map[string]any)["id"].(string)

	bound := e.want("POST", "/sheets/"+wbID+"/bindings", map[string]any{
		"sheet_name": "Holdings",
		"base_id":    baseID,
		"two_way":    true,
	}, http.StatusCreated)
	bindingID := bound["binding"].(map[string]any)["id"].(string)
	if bindingID == "" {
		t.Fatalf("expected binding id, got %v", bound)
	}

	// Query live range for Knowledge ```sheet-range embedding.
	rng := e.want("GET", "/sheets/"+wbID+"/range?sheet=Holdings&range=A1:D5", nil, http.StatusOK)
	if len(rng["rows"].([]any)) == 0 {
		t.Fatalf("expected sheet-range rows, got %v", rng)
	}

	// 3. Smart-import OFX transactions with dedup and deterministic categorization rules.
	ofxPayload := `<OFX><BANKMSGSRSV1><STMTTRNRS><STMTRS><BANKTRANLIST>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20261115<TRNAMT>-84.50<FITID>TXN-100<NAME>TRADER JOES #42<MEMO>Groceries</STMTTRN>
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20261118<TRNAMT>-320.00<FITID>TXN-101<NAME>DELTA AIRLINES<MEMO>Flight</STMTTRN>
</BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>`
	imp1 := e.want("POST", "/sheets/"+wbID+"/import-smart", map[string]any{
		"sheet_name": "Transactions",
		"kind":       "ofx",
		"content":    ofxPayload,
		"category_rules": []map[string]any{
			{"pattern": "TRADER JOES", "match_mode": "contains", "category": "Groceries"},
			{"pattern": "DELTA", "match_mode": "contains", "category": "Travel"},
		},
	}, http.StatusOK)
	if int(imp1["rows_imported"].(float64)) != 2 || int(imp1["rows_skipped_dup"].(float64)) != 0 {
		t.Fatalf("expected 2 imported rows, got %v", imp1)
	}
	// Re-import same OFX -> 0 imported, 2 deduplicated!
	imp2 := e.want("POST", "/sheets/"+wbID+"/import-smart", map[string]any{
		"sheet_name": "Transactions",
		"kind":       "ofx",
		"content":    ofxPayload,
	}, http.StatusOK)
	if int(imp2["rows_imported"].(float64)) != 0 || int(imp2["rows_skipped_dup"].(float64)) != 2 {
		t.Fatalf("expected deterministic dedup on re-import, got %v", imp2)
	}

	// 4. Create a native chart & evaluate chart series data.
	chart := e.want("POST", "/sheets/"+wbID+"/charts", map[string]any{
		"sheet_name":   "Transactions",
		"title":        "Spending by Transaction",
		"chart_type":   "bar",
		"category_col": "name",
		"value_cols":   []string{"amount"},
	}, http.StatusCreated)
	chartID := chart["id"].(string)
	chartData := e.want("GET", "/sheets/"+wbID+"/charts/"+chartID+"/data", nil, http.StatusOK)
	if len(chartData["categories"].([]any)) != 2 {
		t.Fatalf("expected 2 chart categories, got %v", chartData)
	}

	// 5. Run pivot summary over Transactions grouped by category.
	pivot := e.want("POST", "/sheets/"+wbID+"/pivot", map[string]any{
		"sheet_name":  "Transactions",
		"row_field":   "category",
		"value_field": "amount",
		"agg":         "sum",
	}, http.StatusOK)
	if len(pivot["rows"].([]any)) != 2 {
		t.Fatalf("expected 2 pivot groups (Groceries, Travel), got %v", pivot)
	}

	// 6. Persona MCP tools: sheet_query_pivot & sheet_add_chart.
	chat := e.want("POST", "/chats", map[string]any{"title": "Finance model"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, pivOut := e.tool(token, "sheet_query_pivot", map[string]any{
		"workbook_id": wbID,
		"sheet_name":  "Transactions",
		"row_field":   "category",
		"value_field": "amount",
		"agg":         "sum",
	})
	if code != 200 || pivOut["rows"] == nil {
		t.Fatalf("sheet_query_pivot %d %v", code, pivOut)
	}

	code, chOut := e.tool(token, "sheet_add_chart", map[string]any{
		"workbook_id":  wbID,
		"sheet_name":   "Transactions",
		"title":        "Cashflow Waterfall",
		"chart_type":   "waterfall",
		"category_col": "name",
		"value_cols":   []string{"amount"},
	})
	if code != 200 || chOut["chart"] == nil {
		t.Fatalf("sheet_add_chart %d %v", code, chOut)
	}
}
