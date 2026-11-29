package evals

import (
	"context"
	"errors"
	"math"
	"testing"
)

func almostEqual(a, b, tol float64) bool {
	return math.Abs(a-b) <= tol
}

func TestEvaluateAssertions_AllKinds(t *testing.T) {
	ctx := context.Background()

	t.Run("contains and not_contains", func(t *testing.T) {
		passed, score, res := EvaluateAssertions(ctx, "Hello Vesper Lab", CaseMetrics{}, []Assertion{
			{Kind: AssertContains, Value: "Vesper"},
			{Kind: AssertNotContains, Value: "ERROR"},
		}, nil)
		if !passed || !almostEqual(score, 1.0, 1e-9) || len(res) != 2 {
			t.Fatalf("got passed=%v score=%v len=%d", passed, score, len(res))
		}

		passed, score, _ = EvaluateAssertions(ctx, "Hello ERROR", CaseMetrics{}, []Assertion{
			{Kind: AssertContains, Value: "Hello"},
			{Kind: AssertNotContains, Value: "ERROR"},
		}, nil)
		if passed || !almostEqual(score, 0.5, 1e-9) {
			t.Fatalf("expected fail with 0.5 score, got passed=%v score=%v", passed, score)
		}
	})

	t.Run("regex valid and invalid", func(t *testing.T) {
		passed, score, _ := EvaluateAssertions(ctx, "order #4821 confirmed", CaseMetrics{}, []Assertion{
			{Kind: AssertRegex, Value: `order #\d+ confirmed`},
		}, nil)
		if !passed || score != 1.0 {
			t.Fatalf("expected regex pass, got passed=%v score=%v", passed, score)
		}

		passed, score, res := EvaluateAssertions(ctx, "anything", CaseMetrics{}, []Assertion{
			{Kind: AssertRegex, Value: `[unclosed`},
		}, nil)
		if passed || score != 0 || res[0].Detail == "" {
			t.Fatalf("expected invalid regex fail, got %+v", res[0])
		}
	})

	t.Run("exact trims whitespace", func(t *testing.T) {
		passed, score, _ := EvaluateAssertions(ctx, "  ok  \n", CaseMetrics{}, []Assertion{
			{Kind: AssertExact, Value: "ok"},
		}, nil)
		if !passed || score != 1.0 {
			t.Fatalf("expected exact pass, got passed=%v score=%v", passed, score)
		}
	})

	t.Run("json_valid and json_path_equals", func(t *testing.T) {
		payload := `{"status":"ok","meta":{"count":3},"items":[{"name":"alpha"},{"name":"beta"}]}`
		passed, score, _ := EvaluateAssertions(ctx, payload, CaseMetrics{}, []Assertion{
			{Kind: AssertJSONValid},
			{Kind: AssertJSONPathEquals, Path: "status", Value: "ok"},
			{Kind: AssertJSONPathEquals, Path: "$.meta.count", Value: "3"},
			{Kind: AssertJSONPathEquals, Path: "items.1.name", Value: "beta"},
		}, nil)
		if !passed || score != 1.0 {
			t.Fatalf("expected json assertions to pass, got passed=%v score=%v", passed, score)
		}

		passed, _, res := EvaluateAssertions(ctx, `not-json`, CaseMetrics{}, []Assertion{
			{Kind: AssertJSONValid},
			{Kind: AssertJSONPathEquals, Path: "status", Value: "ok"},
		}, nil)
		if passed || res[0].Passed || res[1].Passed {
			t.Fatalf("expected invalid json to fail both assertions: %+v", res)
		}
	})

	t.Run("latency and token budgets", func(t *testing.T) {
		metrics := CaseMetrics{LatencyMS: 420, InputTokens: 300, OutputTokens: 150}
		passed, score, _ := EvaluateAssertions(ctx, "reply", metrics, []Assertion{
			{Kind: AssertMaxLatencyMS, Max: 500},
			{Kind: AssertMaxTokens, Max: 500},
		}, nil)
		if !passed || score != 1.0 {
			t.Fatalf("expected budget pass, got passed=%v score=%v", passed, score)
		}

		passed, score, _ = EvaluateAssertions(ctx, "reply", metrics, []Assertion{
			{Kind: AssertMaxLatencyMS, Max: 400},
			{Kind: AssertMaxTokens, Max: 400},
		}, nil)
		if passed || score != 0 {
			t.Fatalf("expected budget fail, got passed=%v score=%v", passed, score)
		}
	})

	t.Run("min_length, max_length, word_count_range", func(t *testing.T) {
		passed, score, _ := EvaluateAssertions(ctx, "one two three four", CaseMetrics{}, []Assertion{
			{Kind: AssertMinLength, Min: 10},
			{Kind: AssertMaxLength, Max: 30},
			{Kind: AssertWordCountRange, Min: 3, Max: 5},
		}, nil)
		if !passed || score != 1.0 {
			t.Fatalf("expected length/word checks to pass, got passed=%v score=%v", passed, score)
		}

		passed, _, _ = EvaluateAssertions(ctx, "too short", CaseMetrics{}, []Assertion{
			{Kind: AssertWordCountRange, Min: 5, Max: 10},
		}, nil)
		if passed {
			t.Fatalf("expected word_count_range fail")
		}
	})

	t.Run("rubric without judge skips cleanly", func(t *testing.T) {
		passed, score, res := EvaluateAssertions(ctx, "clear answer", CaseMetrics{}, []Assertion{
			{Kind: AssertContains, Value: "clear", Weight: 1},
			{Kind: AssertRubric, Value: "Be concise and accurate", Weight: 3},
		}, nil)
		if !passed || !almostEqual(score, 1.0, 1e-9) {
			t.Fatalf("expected pass=true score=1.0 when rubric skipped, got passed=%v score=%v", passed, score)
		}
		if !res[1].Skipped {
			t.Fatalf("expected rubric result to be marked skipped: %+v", res[1])
		}
	})

	t.Run("rubric with judge and weighted scoring", func(t *testing.T) {
		judge := func(_ context.Context, _ string, _ Assertion) (bool, float64, string, error) {
			return true, 0.75, "good explanation", nil
		}
		passed, score, _ := EvaluateAssertions(ctx, "hello", CaseMetrics{}, []Assertion{
			{Kind: AssertContains, Value: "hello", Weight: 1}, // 1.0 * 1
			{Kind: AssertRubric, Value: "helpful", Weight: 3}, // 0.75 * 3
		}, judge)
		// (1.0 + 2.25) / 4 = 0.8125
		if !passed || !almostEqual(score, 0.8125, 1e-9) {
			t.Fatalf("expected passed=true score=0.8125, got passed=%v score=%v", passed, score)
		}

		errJudge := func(_ context.Context, _ string, _ Assertion) (bool, float64, string, error) {
			return false, 0, "", errors.New("timeout")
		}
		passed, score, res := EvaluateAssertions(ctx, "hello", CaseMetrics{}, []Assertion{
			{Kind: AssertRubric, Value: "helpful"},
		}, errJudge)
		if passed || score != 0 || res[0].Detail == "" {
			t.Fatalf("expected judge error to fail assertion: %+v", res[0])
		}
	})

	t.Run("empty assertions pass with 1.0", func(t *testing.T) {
		passed, score, res := EvaluateAssertions(ctx, "", CaseMetrics{}, nil, nil)
		if !passed || score != 1.0 || len(res) != 0 {
			t.Fatalf("unexpected empty assertion result: passed=%v score=%v res=%v", passed, score, res)
		}
	})
}

func TestEstimateCostUSD(t *testing.T) {
	if c := EstimateCostUSD("local", "llama3.3", 10000, 5000, 2000); c != 0 {
		t.Fatalf("local harness should cost $0, got %v", c)
	}
	if c := EstimateCostUSD("dry-run", "claude-sonnet-4", 10000, 5000, 0); c != 0 {
		t.Fatalf("dry-run harness should cost $0, got %v", c)
	}

	// claude-sonnet-4: $3/M input, $15/M output, $0.30/M cache read
	// 1M input + 1M output + 1M cache = $18.30
	c := EstimateCostUSD("claude", "claude-sonnet-4-20250514", 1_000_000, 1_000_000, 1_000_000)
	if !almostEqual(c, 18.30, 1e-6) {
		t.Fatalf("expected 18.30, got %v", c)
	}

	// gemini-2.5-flash: $0.15/M input, $0.60/M output
	cFlash := EstimateCostUSD("agy", "gemini-2.5-flash", 2_000_000, 1_000_000, 0)
	if !almostEqual(cFlash, 0.90, 1e-6) {
		t.Fatalf("expected 0.90, got %v", cFlash)
	}
}

func TestCompareRunResults(t *testing.T) {
	baseResults := []CaseResult{
		{CaseID: "c1", CaseName: "Auth check", Passed: true, Score: 1.0, LatencyMS: 200, InputTokens: 100, OutputTokens: 50, CacheReadTokens: 100, EstCostUSD: 0.002},
		{CaseID: "c2", CaseName: "JSON format", Passed: false, Score: 0.5, LatencyMS: 300, InputTokens: 200, OutputTokens: 100, CacheReadTokens: 0, EstCostUSD: 0.004},
		{CaseID: "c3", CaseName: "Concise", Passed: true, Score: 1.0, LatencyMS: 100, InputTokens: 50, OutputTokens: 50, CacheReadTokens: 50, EstCostUSD: 0.001},
	}
	candResults := []CaseResult{
		{CaseID: "c1", CaseName: "Auth check", Passed: false, Score: 0.25, LatencyMS: 250, InputTokens: 120, OutputTokens: 80, CacheReadTokens: 200, EstCostUSD: 0.003}, // regressed
		{CaseID: "c2", CaseName: "JSON format", Passed: true, Score: 1.0, LatencyMS: 220, InputTokens: 180, OutputTokens: 90, CacheReadTokens: 180, EstCostUSD: 0.003},  // improved
		{CaseID: "c3", CaseName: "Concise", Passed: true, Score: 1.0, LatencyMS: 100, InputTokens: 50, OutputTokens: 50, CacheReadTokens: 50, EstCostUSD: 0.001},        // unchanged
		{CaseID: "c4", CaseName: "New edge case", Passed: true, Score: 1.0, LatencyMS: 150, InputTokens: 80, OutputTokens: 40, CacheReadTokens: 0, EstCostUSD: 0.001},   // new_case
	}

	base := RunDetail{
		Run:         Run{Harness: "claude", Model: "claude-sonnet-4", Summary: ComputeRunSummary(baseResults)},
		CaseResults: baseResults,
	}
	cand := RunDetail{
		Run:         Run{Harness: "codex", Model: "gpt-5", Summary: ComputeRunSummary(candResults)},
		CaseResults: candResults,
	}

	diff := CompareRunResults(base, cand)
	if diff.RegressedCount != 1 || diff.ImprovedCount != 1 || diff.UnchangedCount != 1 || diff.NewCaseCount != 1 {
		t.Fatalf("unexpected counts: reg=%d imp=%d unch=%d new=%d",
			diff.RegressedCount, diff.ImprovedCount, diff.UnchangedCount, diff.NewCaseCount)
	}
	if len(diff.Cases) != 4 {
		t.Fatalf("expected 4 case comparisons, got %d", len(diff.Cases))
	}
	if diff.Cases[0].Status != StatusRegressed || !almostEqual(diff.Cases[0].ScoreDelta, -0.75, 1e-9) {
		t.Fatalf("unexpected c1 diff: %+v", diff.Cases[0])
	}
	if diff.Cases[1].Status != StatusImproved || !almostEqual(diff.Cases[1].ScoreDelta, 0.5, 1e-9) {
		t.Fatalf("unexpected c2 diff: %+v", diff.Cases[1])
	}
	if diff.Cases[2].Status != StatusUnchanged {
		t.Fatalf("unexpected c3 diff: %+v", diff.Cases[2])
	}
	if diff.Cases[3].Status != StatusNewCase {
		t.Fatalf("unexpected c4 diff: %+v", diff.Cases[3])
	}
	// Pass rate: base 2/3, cand 3/4 -> delta = 0.75 - 0.6666667 = +0.0833333
	if !almostEqual(diff.PassRateDelta, 0.75-(2.0/3.0), 1e-6) {
		t.Fatalf("unexpected PassRateDelta: %v", diff.PassRateDelta)
	}
	if diff.CacheHitRateDelta <= 0 {
		t.Fatalf("expected positive CacheHitRateDelta, got %v", diff.CacheHitRateDelta)
	}
	if !almostEqual(diff.EstCostUSDDelta, 0.001, 1e-8) {
		t.Fatalf("expected EstCostUSDDelta=0.001, got %v", diff.EstCostUSDDelta)
	}
}
