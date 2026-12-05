package httpapi

import (
	"net/http"
	"testing"

	"github.com/google/uuid"
)

func TestEvalsHTTPAndMCPFlow(t *testing.T) {
	t.Parallel()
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

func TestEvalsCodeModePresetAndArmFlag(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)
	chat := e.want("POST", "/chats", map[string]any{"title": "Code Mode Eval"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	// 1. list_eval_suites exposes built-in presets.
	code, listOut := e.tool(token, "list_eval_suites", map[string]any{})
	if code != 200 {
		t.Fatalf("list_eval_suites %d %v", code, listOut)
	}
	presets, ok := listOut["presets"].([]any)
	if !ok || len(presets) == 0 {
		t.Fatalf("expected built-in presets in list_eval_suites, got %v", listOut)
	}

	// 2. create_eval_suite with preset installs idempotently.
	code, firstOut := e.tool(token, "create_eval_suite", map[string]any{
		"preset": "code-mode-cross-source",
	})
	if code != 200 || firstOut["created"] != true {
		t.Fatalf("first preset install %d %v", code, firstOut)
	}
	suiteID := firstOut["id"].(string)
	suiteMap := firstOut["suite"].(map[string]any)
	if len(suiteMap["cases"].([]any)) != 5 {
		t.Fatalf("expected 5 preset cases, got %v", suiteMap["cases"])
	}

	code, secondOut := e.tool(token, "create_eval_suite", map[string]any{
		"preset": "code-mode-cross-source",
	})
	if code != 200 || secondOut["created"] != false || secondOut["id"].(string) != suiteID {
		t.Fatalf("expected idempotent preset install, got %d %v", code, secondOut)
	}

	// HTTP POST with preset also returns 200 OK with the same suite.
	httpPreset := e.want("POST", "/evals/suites", map[string]any{
		"preset": "code-mode-cross-source",
	}, http.StatusOK)
	if httpPreset["id"].(string) != suiteID {
		t.Fatalf("HTTP preset install returned different id: %v vs %s", httpPreset["id"], suiteID)
	}

	// 3. run_eval records code_mode=false and code_mode=true arms cleanly.
	code, offOut := e.tool(token, "run_eval", map[string]any{
		"suite_id":  suiteID,
		"label":     "Sequential MCP",
		"harness":   "dry-run",
		"code_mode": false,
	})
	if code != 200 || offOut["run_id"] == "" {
		t.Fatalf("run_eval off %d %v", code, offOut)
	}
	offID := offOut["run_id"].(string)

	code, onOut := e.tool(token, "run_eval", map[string]any{
		"suite_id":  suiteID,
		"label":     "Code Mode ON",
		"harness":   "dry-run",
		"code_mode": true,
	})
	if code != 200 || onOut["run_id"] == "" {
		t.Fatalf("run_eval on %d %v", code, onOut)
	}
	onID := onOut["run_id"].(string)

	// 4. compare_eval_runs preserves code_mode on baseline_run and candidate_run.
	code, cmpOut := e.tool(token, "compare_eval_runs", map[string]any{
		"baseline_run_id":  offID,
		"candidate_run_id": onID,
	})
	if code != 200 {
		t.Fatalf("compare_eval_runs %d %v", code, cmpOut)
	}
	baseRun := cmpOut["baseline_run"].(map[string]any)
	candRun := cmpOut["candidate_run"].(map[string]any)
	if baseRun["code_mode"] != false || candRun["code_mode"] != true {
		t.Fatalf("expected code_mode false/true on compared runs, got base=%v cand=%v", baseRun["code_mode"], candRun["code_mode"])
	}
	if len(cmpOut["cases"].([]any)) != 5 {
		t.Fatalf("expected 5 compared cases, got %v", cmpOut["cases"])
	}
}
