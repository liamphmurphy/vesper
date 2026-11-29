package httpapi

import (
	"fmt"
	"net/http"
	"testing"

	"github.com/google/uuid"
)

func TestSheetsHTTPAndMCPFlow(t *testing.T) {
	e := newChatEnvServer(t, nil, nil)

	// 1. Create a workbook over HTTP with initial formulas.
	created := e.want("POST", "/sheets", map[string]any{
		"title":       "FI Budget 2026",
		"description": "Monthly cashflow model",
		"sheets": []map[string]any{
			{
				"name": "Budget",
				"cells": map[string]any{
					"A1": map[string]any{"raw": "Category"},
					"B1": map[string]any{"raw": "Monthly"},
					"A2": map[string]any{"raw": "Rent"},
					"B2": map[string]any{"raw": "2000"},
					"A3": map[string]any{"raw": "Food"},
					"B3": map[string]any{"raw": "600"},
					"A4": map[string]any{"raw": "Total"},
					"B4": map[string]any{"raw": "=SUM(B2:B3)"},
				},
			},
		},
	}, http.StatusCreated)

	wb := created["workbook"].(map[string]any)
	wbID := wb["id"].(string)
	if int(wb["version"].(float64)) != 1 {
		t.Fatalf("expected version 1, got %v", wb["version"])
	}
	evalSheets := created["evaluated"].(map[string]any)["sheets"].([]any)
	b4 := evalSheets[0].(map[string]any)["cells"].(map[string]any)["B4"].(map[string]any)
	if b4["display"] != "2600" {
		t.Fatalf("expected evaluated B4=2600, got %v", b4)
	}

	// 2. Mutate with optimistic version check.
	mutated := e.want("POST", "/sheets/"+wbID+"/mutate", map[string]any{
		"base_version": 1,
		"ops": []map[string]any{
			{"op": "set_cell", "sheet": "Budget", "cell": "B3", "raw": "750"},
		},
	}, http.StatusOK)
	if int(mutated["workbook"].(map[string]any)["version"].(float64)) != 2 {
		t.Fatalf("expected version 2, got %v", mutated["workbook"])
	}
	b4After := mutated["evaluated"].(map[string]any)["sheets"].([]any)[0].(map[string]any)["cells"].(map[string]any)["B4"].(map[string]any)
	if b4After["display"] != "2750" {
		t.Fatalf("expected B4=2750, got %v", b4After)
	}

	// 3. Persona calls sheet_* tools in a chat session; edits must stage as a pending proposal.
	chat := e.want("POST", "/chats", map[string]any{"title": "Budget review"}, http.StatusCreated)
	chatID := uuid.MustParse(chat["id"].(string))
	token := e.canvasToken(chatID)

	code, listed := e.tool(token, "sheet_list", map[string]any{"query": "FI"})
	if code != 200 || int(listed["count"].(float64)) != 1 {
		t.Fatalf("sheet_list %d %v", code, listed)
	}

	code, readRes := e.tool(token, "sheet_read", map[string]any{"workbook_id": wbID, "sheet": "Budget"})
	if code != 200 || readRes["workbook"] == nil {
		t.Fatalf("sheet_read %d %v", code, readRes)
	}

	code, prop := e.tool(token, "sheet_propose_edits", map[string]any{
		"workbook_id": wbID,
		"summary":     "Add annual total row",
		"ops": []map[string]any{
			{"op": "set_cell", "sheet": "Budget", "cell": "A5", "raw": "Annual"},
			{"op": "set_cell", "sheet": "Budget", "cell": "B5", "raw": "=B4*12"},
		},
	})
	if code != 200 || prop["status"] != "pending" || int(prop["diff_count"].(float64)) < 2 {
		t.Fatalf("sheet_propose_edits %d %v", code, prop)
	}
	propID := prop["proposal_id"].(string)

	// Verify live workbook was NOT mutated until person approves.
	before := e.want("GET", "/sheets/"+wbID, nil, http.StatusOK)
	liveCells := before["workbook"].(map[string]any)["sheets"].([]any)[0].(map[string]any)["cells"].(map[string]any)
	if _, exists := liveCells["B5"]; exists {
		t.Fatalf("proposal unexpectedly mutated live workbook before approval")
	}

	// Evaluate formula via MCP read-only tool.
	code, evalRes := e.tool(token, "sheet_evaluate_formula", map[string]any{
		"workbook_id": wbID,
		"sheet":       "Budget",
		"formula":     "=B4*12",
	})
	if code != 200 || fmt.Sprint(evalRes["display"]) != "33000" {
		t.Fatalf("sheet_evaluate_formula %d %v", code, evalRes)
	}

	// 4. Person applies the proposal over HTTP -> live workbook updates & recalculates.
	applied := e.want("POST", "/sheets/"+wbID+"/proposals/"+propID+"/apply", nil, http.StatusOK)
	if applied["proposal"].(map[string]any)["status"] != "applied" {
		t.Fatalf("expected applied proposal, got %v", applied["proposal"])
	}
	b5 := applied["workbook"].(map[string]any)["evaluated"].(map[string]any)["sheets"].([]any)[0].(map[string]any)["cells"].(map[string]any)["B5"].(map[string]any)
	if b5["display"] != "33000" {
		t.Fatalf("expected B5=33000 after apply, got %v", b5)
	}

	// 5. Delete workbook.
	e.want("DELETE", "/sheets/"+wbID, nil, http.StatusNoContent)
}
