package httpapi

import (
	"net/http"
	"testing"

	"github.com/google/uuid"
)

func TestEvalsHTTPAndMCPFlow(t *testing.T) {
	e := newChatEnvServer(t, nil, nil)

	// 1. Create a suite over HTTP with deterministic assertions.
	suite := e.want("POST", "/evals/suites", map[string]any{
		"name":        "JSON Formatter Regression",
		"description": "Checks structured JSON output and latency",
		"cases": []map[string]any{
			{
				"id":              "c1",
				"name":            "Valid summary JSON",
				"prompt":          "Return {\"status\":\"ok\",\"count\":3}",
				"expected_output": `{"status":"ok","count":3}`,
				"assertions": []map[string]any{
					{"kind": "json_valid", "weight": 1},
					{"kind": "json_path_equals", "path": "status", "value": "ok", "weight": 2},
				},
			},
		},
	}, http.StatusCreated)
	suiteID := suite["id"].(string)

	// 2. Run baseline eval over HTTP (recorded/dry-run mode uses expected_output cleanly).
	run1 := e.want("POST", "/evals/suites/"+suiteID+"/runs", map[string]any{
		"label":   "Baseline",
		"harness": "dry-run",
		"model":   "baseline-v1",
	}, http.StatusCreated)
	run1ID := run1["run"].(map[string]any)["id"].(string)
	if run1["run"].(map[string]any)["status"] != "completed" {
		t.Fatalf("expected completed run1, got %v", run1["run"])
	}

	// 3. Persona MCP tools: list_eval_suites, create_eval_suite, run_eval, compare_eval_runs.
	chat := e.want("POST", "/chats", map[string]any{"title": "Eval lab"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, listOut := e.tool(token, "list_eval_suites", map[string]any{})
	if code != 200 || int(listOut["count"].(float64)) != 1 {
		t.Fatalf("list_eval_suites %d %v", code, listOut)
	}

	code, run2Out := e.tool(token, "run_eval", map[string]any{
		"suite_id": suiteID,
		"label":    "Candidate",
		"harness":  "dry-run",
		"model":    "candidate-v2",
	})
	if code != 200 || run2Out["run_id"] == "" {
		t.Fatalf("run_eval %d %v", code, run2Out)
	}
	run2ID := run2Out["run_id"].(string)

	code, cmpOut := e.tool(token, "compare_eval_runs", map[string]any{
		"baseline_run_id":  run1ID,
		"candidate_run_id": run2ID,
	})
	if code != 200 || len(cmpOut["cases"].([]any)) != 1 {
		t.Fatalf("compare_eval_runs %d %v", code, cmpOut)
	}

	// 4. Compare via HTTP GET /api/v1/evals/compare.
	httpCmp := e.want("GET", "/evals/compare?baseline="+run1ID+"&candidate="+run2ID, nil, http.StatusOK)
	if len(httpCmp["cases"].([]any)) != 1 {
		t.Fatalf("expected 1 compared case, got %v", httpCmp)
	}

	// 5. Delete suite.
	e.want("DELETE", "/evals/suites/"+suiteID, nil, http.StatusNoContent)
}
