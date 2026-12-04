// Package evals implements the Agent Eval, Replay & Harness Benchmark Lab:
// deterministic and rubric-based assertion scoring, model cost estimation,
// regression comparison across runs, and Postgres-backed suite/run execution.
package evals

import (
	"context"
	"encoding/json"
	"fmt"
	"math"
	"regexp"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
)

// Assertion kind constants.
const (
	AssertContains       = "contains"
	AssertNotContains    = "not_contains"
	AssertRegex          = "regex"
	AssertExact          = "exact"
	AssertJSONValid      = "json_valid"
	AssertJSONPathEquals = "json_path_equals"
	AssertMaxLatencyMS   = "max_latency_ms"
	AssertMaxTokens      = "max_tokens"
	AssertMinLength      = "min_length"
	AssertMaxLength      = "max_length"
	AssertWordCountRange = "word_count_range"
	AssertRubric         = "rubric"
)

// Comparison status constants.
const (
	StatusRegressed   = "regressed"
	StatusImproved    = "improved"
	StatusUnchanged   = "unchanged"
	StatusNewCase     = "new_case"
	StatusRemovedCase = "removed_case"
)

// EvalCase is a single reproducible evaluation prompt with expected output and assertions.
type EvalCase struct {
	ID               string      `json:"id"`
	Name             string      `json:"name"`
	Prompt           string      `json:"prompt"`
	SystemPrompt     string      `json:"system_prompt,omitempty"`
	SourceChatID     *uuid.UUID  `json:"source_chat_id,omitempty"`
	SourceMessageSeq int         `json:"source_message_seq,omitempty"`
	ExpectedOutput   string      `json:"expected_output,omitempty"`
	Assertions       []Assertion `json:"assertions"`
}

// Assertion defines one check to evaluate against a case's output and metrics.
type Assertion struct {
	Kind   string  `json:"kind"`
	Value  string  `json:"value,omitempty"`
	Min    float64 `json:"min,omitempty"`
	Max    float64 `json:"max,omitempty"`
	Path   string  `json:"path,omitempty"`
	Weight float64 `json:"weight,omitempty"`
}

// AssertionResult is the outcome of evaluating a single Assertion.
type AssertionResult struct {
	Kind    string  `json:"kind"`
	Passed  bool    `json:"passed"`
	Score   float64 `json:"score"`
	Detail  string  `json:"detail,omitempty"`
	Weight  float64 `json:"weight"`
	Skipped bool    `json:"skipped,omitempty"`
}

// CaseMetrics captures execution latency and token accounting for a single case run.
type CaseMetrics struct {
	LatencyMS       int64 `json:"latency_ms"`
	InputTokens     int64 `json:"input_tokens"`
	OutputTokens    int64 `json:"output_tokens"`
	CacheReadTokens int64 `json:"cache_read_tokens"`
}

// JudgeFunc evaluates an output against a rubric assertion, returning whether it
// passed, a score in [0.0, 1.0], a human-readable explanation, and any error.
type JudgeFunc func(ctx context.Context, output string, assertion Assertion) (passed bool, score float64, detail string, err error)

// RunSummary aggregates pass/score/latency/token/cost metrics across all cases in a run.
type RunSummary struct {
	TotalCases           int     `json:"total_cases"`
	PassedCases          int     `json:"passed_cases"`
	FailedCases          int     `json:"failed_cases"`
	PassRate             float64 `json:"pass_rate"`
	AvgScore             float64 `json:"avg_score"`
	AvgLatencyMS         float64 `json:"avg_latency_ms"`
	TotalLatencyMS       int64   `json:"total_latency_ms"`
	TotalInputTokens     int64   `json:"total_input_tokens"`
	TotalOutputTokens    int64   `json:"total_output_tokens"`
	TotalCacheReadTokens int64   `json:"total_cache_read_tokens"`
	TotalTokens          int64   `json:"total_tokens"`
	CacheHitRate         float64 `json:"cache_hit_rate"`
	TotalEstCostUSD      float64 `json:"total_est_cost_usd"`
}

// Run represents a persisted eval_runs row.
type Run struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SuiteID     uuid.UUID  `json:"suite_id"`
	Label       string     `json:"label"`
	Harness     string     `json:"harness"`
	Model       string     `json:"model"`
	Effort      string     `json:"effort"`
	PersonaID   *uuid.UUID `json:"persona_id,omitempty"`
	CodeMode    *bool      `json:"code_mode,omitempty"`
	Status      string     `json:"status"`
	Summary     RunSummary `json:"summary"`
	ErrorText   string     `json:"error_text,omitempty"`
	StartedAt   *time.Time `json:"started_at,omitempty"`
	CompletedAt *time.Time `json:"completed_at,omitempty"`
	CreatedAt   time.Time  `json:"created_at"`
}

// CaseResult represents a persisted eval_case_results row.
type CaseResult struct {
	ID               uuid.UUID         `json:"id"`
	RunID            uuid.UUID         `json:"run_id"`
	CaseID           string            `json:"case_id"`
	CaseName         string            `json:"case_name"`
	OutputText       string            `json:"output_text"`
	Passed           bool              `json:"passed"`
	Score            float64           `json:"score"`
	AssertionResults []AssertionResult `json:"assertion_results"`
	LatencyMS        int64             `json:"latency_ms"`
	InputTokens      int64             `json:"input_tokens"`
	OutputTokens     int64             `json:"output_tokens"`
	CacheReadTokens  int64             `json:"cache_read_tokens"`
	EstCostUSD       float64           `json:"est_cost_usd"`
	ErrorText        string            `json:"error_text,omitempty"`
	CreatedAt        time.Time         `json:"created_at"`
}

// RunDetail combines a Run with all of its per-case results.
type RunDetail struct {
	Run         Run          `json:"run"`
	CaseResults []CaseResult `json:"case_results"`
}

// CaseComparison compares one case between a baseline run and a candidate run.
type CaseComparison struct {
	CaseID          string  `json:"case_id"`
	CaseName        string  `json:"case_name"`
	Status          string  `json:"status"`
	BaselinePassed  *bool   `json:"baseline_passed,omitempty"`
	CandidatePassed *bool   `json:"candidate_passed,omitempty"`
	BaselineScore   float64 `json:"baseline_score"`
	CandidateScore  float64 `json:"candidate_score"`
	ScoreDelta      float64 `json:"score_delta"`
	LatencyDeltaMS  int64   `json:"latency_delta_ms"`
	TokensDelta     int64   `json:"tokens_delta"`
	EstCostDeltaUSD float64 `json:"est_cost_delta_usd"`
}

// RunComparison holds aggregate and per-case regression diffs between two runs.
type RunComparison struct {
	BaselineRun       Run              `json:"baseline_run"`
	CandidateRun      Run              `json:"candidate_run"`
	BaselineSummary   RunSummary       `json:"baseline_summary"`
	CandidateSummary  RunSummary       `json:"candidate_summary"`
	PassRateDelta     float64          `json:"pass_rate_delta"`
	AvgScoreDelta     float64          `json:"avg_score_delta"`
	AvgLatencyMSDelta float64          `json:"avg_latency_ms_delta"`
	TotalTokensDelta  int64            `json:"total_tokens_delta"`
	CacheHitRateDelta float64          `json:"cache_hit_rate_delta"`
	EstCostUSDDelta   float64          `json:"est_cost_usd_delta"`
	RegressedCount    int              `json:"regressed_count"`
	ImprovedCount     int              `json:"improved_count"`
	UnchangedCount    int              `json:"unchanged_count"`
	NewCaseCount      int              `json:"new_case_count"`
	RemovedCaseCount  int              `json:"removed_case_count"`
	Cases             []CaseComparison `json:"cases"`
}

// EvaluateAssertions runs all assertions against output and metrics, returning
// overall pass status, weighted average score in [0.0, 1.0], and per-assertion
// results. Skipped assertions (e.g., rubric when judge is nil) are excluded
// from the weighted average and do not fail the case.
func EvaluateAssertions(ctx context.Context, output string, metrics CaseMetrics, assertions []Assertion, judge JudgeFunc) (bool, float64, []AssertionResult) {
	if len(assertions) == 0 {
		return true, 1.0, []AssertionResult{}
	}

	results := make([]AssertionResult, 0, len(assertions))
	allPassed := true
	var weightedSum, totalWeight float64

	for _, a := range assertions {
		w := a.Weight
		if w <= 0 {
			w = 1.0
		}
		res := evaluateOne(ctx, output, metrics, a, w, judge)
		results = append(results, res)
		if res.Skipped {
			continue
		}
		if !res.Passed {
			allPassed = false
		}
		weightedSum += res.Score * w
		totalWeight += w
	}

	if totalWeight == 0 {
		// All assertions were skipped (unscored).
		return true, 0.0, results
	}
	return allPassed, clamp01(weightedSum / totalWeight), results
}

func evaluateOne(ctx context.Context, output string, metrics CaseMetrics, a Assertion, weight float64, judge JudgeFunc) AssertionResult {
	kind := strings.TrimSpace(strings.ToLower(a.Kind))
	res := AssertionResult{
		Kind:   kind,
		Weight: weight,
	}

	switch kind {
	case AssertContains:
		if strings.Contains(output, a.Value) {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("output contains %q", a.Value)
		} else {
			res.Detail = fmt.Sprintf("output does not contain %q", a.Value)
		}

	case AssertNotContains:
		if !strings.Contains(output, a.Value) {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("output omits %q", a.Value)
		} else {
			res.Detail = fmt.Sprintf("output unexpectedly contains %q", a.Value)
		}

	case AssertRegex:
		re, err := regexp.Compile(a.Value)
		if err != nil {
			res.Detail = fmt.Sprintf("invalid regex %q: %v", a.Value, err)
			return res
		}
		if re.MatchString(output) {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("output matched /%s/", a.Value)
		} else {
			res.Detail = fmt.Sprintf("output did not match /%s/", a.Value)
		}

	case AssertExact:
		got := strings.TrimSpace(output)
		want := strings.TrimSpace(a.Value)
		if got == want {
			res.Passed = true
			res.Score = 1.0
			res.Detail = "output matched expected text exactly"
		} else {
			res.Detail = fmt.Sprintf("exact mismatch: got %d chars, want %d chars", len(got), len(want))
		}

	case AssertJSONValid:
		trimmed := strings.TrimSpace(output)
		if trimmed != "" && json.Valid([]byte(trimmed)) {
			res.Passed = true
			res.Score = 1.0
			res.Detail = "valid JSON"
		} else {
			res.Detail = "output is not valid JSON"
		}

	case AssertJSONPathEquals:
		var doc any
		if err := json.Unmarshal([]byte(strings.TrimSpace(output)), &doc); err != nil {
			res.Detail = fmt.Sprintf("invalid JSON: %v", err)
			return res
		}
		val, ok, errMsg := resolveJSONPath(doc, a.Path)
		if !ok {
			res.Detail = errMsg
			return res
		}
		gotStr := stringifyJSONValue(val)
		if gotStr == a.Value {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("%s == %q", a.Path, a.Value)
		} else {
			res.Detail = fmt.Sprintf("%s: got %q, want %q", a.Path, gotStr, a.Value)
		}

	case AssertMaxLatencyMS:
		limit, ok := effectiveNumber(a.Max, a.Value)
		if !ok {
			res.Detail = "max_latency_ms requires max > 0 or numeric value"
			return res
		}
		if float64(metrics.LatencyMS) <= limit {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("latency %dms <= %.0fms", metrics.LatencyMS, limit)
		} else {
			res.Detail = fmt.Sprintf("latency %dms exceeded %.0fms", metrics.LatencyMS, limit)
		}

	case AssertMaxTokens:
		limit, ok := effectiveNumber(a.Max, a.Value)
		if !ok {
			res.Detail = "max_tokens requires max > 0 or numeric value"
			return res
		}
		total := metrics.InputTokens + metrics.OutputTokens
		if float64(total) <= limit {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("tokens %d <= %.0f", total, limit)
		} else {
			res.Detail = fmt.Sprintf("tokens %d exceeded %.0f", total, limit)
		}

	case AssertMinLength:
		threshold, ok := effectiveNumber(a.Min, a.Value)
		if !ok {
			res.Detail = "min_length requires min or numeric value"
			return res
		}
		n := utf8.RuneCountInString(output)
		if float64(n) >= threshold {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("length %d >= %.0f", n, threshold)
		} else {
			res.Detail = fmt.Sprintf("length %d < %.0f", n, threshold)
		}

	case AssertMaxLength:
		threshold, ok := effectiveNumber(a.Max, a.Value)
		if !ok {
			res.Detail = "max_length requires max or numeric value"
			return res
		}
		n := utf8.RuneCountInString(output)
		if float64(n) <= threshold {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("length %d <= %.0f", n, threshold)
		} else {
			res.Detail = fmt.Sprintf("length %d > %.0f", n, threshold)
		}

	case AssertWordCountRange:
		words := len(strings.Fields(output))
		minOK := a.Min <= 0 || float64(words) >= a.Min
		maxOK := a.Max <= 0 || float64(words) <= a.Max
		if minOK && maxOK {
			res.Passed = true
			res.Score = 1.0
			res.Detail = fmt.Sprintf("word count %d within [%.0f, %.0f]", words, a.Min, a.Max)
		} else {
			res.Detail = fmt.Sprintf("word count %d outside [%.0f, %.0f]", words, a.Min, a.Max)
		}

	case AssertRubric:
		if judge == nil {
			res.Skipped = true
			res.Passed = true
			res.Score = 0
			res.Detail = "skipped: no rubric judge configured"
			return res
		}
		passed, score, detail, err := judge(ctx, output, a)
		if err != nil {
			res.Passed = false
			res.Score = 0
			res.Detail = fmt.Sprintf("judge error: %v", err)
			return res
		}
		res.Passed = passed
		res.Score = clamp01(score)
		res.Detail = detail

	default:
		res.Detail = fmt.Sprintf("unknown assertion kind %q", a.Kind)
	}

	return res
}

// resolveJSONPath traverses a dot-separated path (optionally prefixed with "$.")
// over decoded JSON maps and slices.
func resolveJSONPath(doc any, rawPath string) (any, bool, string) {
	path := strings.TrimSpace(rawPath)
	path = strings.TrimPrefix(path, "$.")
	path = strings.TrimPrefix(path, "$")
	path = strings.TrimPrefix(path, ".")
	if path == "" {
		return doc, true, ""
	}
	parts := strings.Split(path, ".")
	cur := doc
	for _, seg := range parts {
		switch node := cur.(type) {
		case map[string]any:
			next, exists := node[seg]
			if !exists {
				return nil, false, fmt.Sprintf("path %q: missing key %q", rawPath, seg)
			}
			cur = next
		case []any:
			idx, err := strconv.Atoi(seg)
			if err != nil || idx < 0 || idx >= len(node) {
				return nil, false, fmt.Sprintf("path %q: invalid array index %q", rawPath, seg)
			}
			cur = node[idx]
		default:
			return nil, false, fmt.Sprintf("path %q: cannot traverse segment %q on %T", rawPath, seg, cur)
		}
	}
	return cur, true, ""
}

func stringifyJSONValue(v any) string {
	switch x := v.(type) {
	case nil:
		return "null"
	case string:
		return x
	case bool:
		return strconv.FormatBool(x)
	case float64:
		if math.Trunc(x) == x && !math.IsInf(x, 0) && !math.IsNaN(x) {
			return strconv.FormatInt(int64(x), 10)
		}
		return strconv.FormatFloat(x, 'f', -1, 64)
	default:
		b, err := json.Marshal(x)
		if err != nil {
			return fmt.Sprint(x)
		}
		return string(b)
	}
}

func effectiveNumber(num float64, fallback string) (float64, bool) {
	if num > 0 {
		return num, true
	}
	if strings.TrimSpace(fallback) != "" {
		parsed, err := strconv.ParseFloat(strings.TrimSpace(fallback), 64)
		if err == nil && parsed >= 0 {
			return parsed, true
		}
	}
	return 0, false
}

func clamp01(v float64) float64 {
	if math.IsNaN(v) || v < 0 {
		return 0
	}
	if v > 1 {
		return 1
	}
	return v
}

// modelPricing holds USD per 1,000,000 tokens.
type modelPricing struct {
	prefix        string
	inputPerM     float64
	outputPerM    float64
	cacheReadPerM float64
}

var pricingTable = []modelPricing{
	// Anthropic Claude
	{prefix: "claude-opus-4", inputPerM: 15.0, outputPerM: 75.0, cacheReadPerM: 1.50},
	{prefix: "claude-3-opus", inputPerM: 15.0, outputPerM: 75.0, cacheReadPerM: 1.50},
	{prefix: "claude-sonnet-4", inputPerM: 3.0, outputPerM: 15.0, cacheReadPerM: 0.30},
	{prefix: "claude-3-7-sonnet", inputPerM: 3.0, outputPerM: 15.0, cacheReadPerM: 0.30},
	{prefix: "claude-3-5-sonnet", inputPerM: 3.0, outputPerM: 15.0, cacheReadPerM: 0.30},
	{prefix: "claude-haiku-4", inputPerM: 0.80, outputPerM: 4.0, cacheReadPerM: 0.08},
	{prefix: "claude-3-5-haiku", inputPerM: 0.80, outputPerM: 4.0, cacheReadPerM: 0.08},
	// OpenAI / Codex
	{prefix: "gpt-5", inputPerM: 2.50, outputPerM: 10.0, cacheReadPerM: 0.625},
	{prefix: "gpt-4.1-mini", inputPerM: 0.40, outputPerM: 1.60, cacheReadPerM: 0.10},
	{prefix: "gpt-4.1", inputPerM: 2.00, outputPerM: 8.00, cacheReadPerM: 0.50},
	{prefix: "gpt-4o-mini", inputPerM: 0.15, outputPerM: 0.60, cacheReadPerM: 0.075},
	{prefix: "gpt-4o", inputPerM: 2.50, outputPerM: 10.0, cacheReadPerM: 1.25},
	{prefix: "o4-mini", inputPerM: 1.10, outputPerM: 4.40, cacheReadPerM: 0.275},
	{prefix: "o3-mini", inputPerM: 1.10, outputPerM: 4.40, cacheReadPerM: 0.55},
	{prefix: "o3", inputPerM: 2.00, outputPerM: 8.00, cacheReadPerM: 0.50},
	{prefix: "codex", inputPerM: 2.00, outputPerM: 8.00, cacheReadPerM: 0.50},
	// Google Gemini / Antigravity
	{prefix: "gemini-3", inputPerM: 1.25, outputPerM: 10.0, cacheReadPerM: 0.3125},
	{prefix: "gemini-2.5-pro", inputPerM: 1.25, outputPerM: 10.0, cacheReadPerM: 0.3125},
	{prefix: "gemini-2.5-flash", inputPerM: 0.15, outputPerM: 0.60, cacheReadPerM: 0.0375},
	{prefix: "gemini-2.0-flash", inputPerM: 0.10, outputPerM: 0.40, cacheReadPerM: 0.025},
}

// EstimateCostUSD estimates the API cost in USD for a single eval case execution.
// Local, dry-run, and recorded harnesses always cost $0.
func EstimateCostUSD(harness, model string, inputTok, outputTok, cacheReadTok int64) float64 {
	h := strings.ToLower(strings.TrimSpace(harness))
	if h == "local" || h == "dry-run" || h == "recorded" {
		return 0
	}
	if inputTok < 0 {
		inputTok = 0
	}
	if outputTok < 0 {
		outputTok = 0
	}
	if cacheReadTok < 0 {
		cacheReadTok = 0
	}
	if inputTok == 0 && outputTok == 0 && cacheReadTok == 0 {
		return 0
	}

	m := strings.ToLower(strings.TrimSpace(model))
	p := lookupPricing(h, m)
	cost := (float64(inputTok)*p.inputPerM + float64(outputTok)*p.outputPerM + float64(cacheReadTok)*p.cacheReadPerM) / 1_000_000.0
	return math.Round(cost*1e8) / 1e8
}

func lookupPricing(harness, model string) modelPricing {
	for _, p := range pricingTable {
		if strings.HasPrefix(model, p.prefix) || strings.Contains(model, p.prefix) {
			return p
		}
	}
	switch harness {
	case "claude":
		return modelPricing{inputPerM: 3.0, outputPerM: 15.0, cacheReadPerM: 0.30}
	case "codex", "openai":
		return modelPricing{inputPerM: 2.0, outputPerM: 8.0, cacheReadPerM: 0.50}
	case "agy", "antigravity", "gemini":
		return modelPricing{inputPerM: 1.25, outputPerM: 10.0, cacheReadPerM: 0.3125}
	default:
		return modelPricing{inputPerM: 3.0, outputPerM: 15.0, cacheReadPerM: 0.30}
	}
}

// ComputeRunSummary computes aggregate statistics across a slice of case results.
func ComputeRunSummary(results []CaseResult) RunSummary {
	var s RunSummary
	s.TotalCases = len(results)
	if len(results) == 0 {
		return s
	}

	var scoreSum float64
	for _, r := range results {
		if r.Passed {
			s.PassedCases++
		} else {
			s.FailedCases++
		}
		scoreSum += r.Score
		s.TotalLatencyMS += r.LatencyMS
		s.TotalInputTokens += r.InputTokens
		s.TotalOutputTokens += r.OutputTokens
		s.TotalCacheReadTokens += r.CacheReadTokens
		s.TotalEstCostUSD += r.EstCostUSD
	}

	n := float64(s.TotalCases)
	s.PassRate = float64(s.PassedCases) / n
	s.AvgScore = scoreSum / n
	s.AvgLatencyMS = float64(s.TotalLatencyMS) / n
	s.TotalTokens = s.TotalInputTokens + s.TotalOutputTokens
	if denom := s.TotalInputTokens + s.TotalCacheReadTokens; denom > 0 {
		s.CacheHitRate = float64(s.TotalCacheReadTokens) / float64(denom)
	}
	s.TotalEstCostUSD = math.Round(s.TotalEstCostUSD*1e8) / 1e8
	return s
}

// CompareRunResults computes per-case regression/improvement diffs and overall
// metric deltas (candidate minus baseline) between two runs.
func CompareRunResults(baseline, candidate RunDetail) RunComparison {
	baseSum := baseline.Run.Summary
	if baseSum.TotalCases == 0 && len(baseline.CaseResults) > 0 {
		baseSum = ComputeRunSummary(baseline.CaseResults)
	}
	candSum := candidate.Run.Summary
	if candSum.TotalCases == 0 && len(candidate.CaseResults) > 0 {
		candSum = ComputeRunSummary(candidate.CaseResults)
	}

	comp := RunComparison{
		BaselineRun:       baseline.Run,
		CandidateRun:      candidate.Run,
		BaselineSummary:   baseSum,
		CandidateSummary:  candSum,
		PassRateDelta:     candSum.PassRate - baseSum.PassRate,
		AvgScoreDelta:     candSum.AvgScore - baseSum.AvgScore,
		AvgLatencyMSDelta: candSum.AvgLatencyMS - baseSum.AvgLatencyMS,
		TotalTokensDelta:  candSum.TotalTokens - baseSum.TotalTokens,
		CacheHitRateDelta: candSum.CacheHitRate - baseSum.CacheHitRate,
		EstCostUSDDelta:   math.Round((candSum.TotalEstCostUSD-baseSum.TotalEstCostUSD)*1e8) / 1e8,
		Cases:             make([]CaseComparison, 0, len(candidate.CaseResults)),
	}

	baseByID := make(map[string]CaseResult, len(baseline.CaseResults))
	for _, r := range baseline.CaseResults {
		baseByID[r.CaseID] = r
	}
	seen := make(map[string]bool, len(candidate.CaseResults))

	const eps = 1e-9

	for _, c := range candidate.CaseResults {
		seen[c.CaseID] = true
		candPassed := c.Passed
		b, ok := baseByID[c.CaseID]
		if !ok {
			comp.NewCaseCount++
			comp.Cases = append(comp.Cases, CaseComparison{
				CaseID:          c.CaseID,
				CaseName:        c.CaseName,
				Status:          StatusNewCase,
				CandidatePassed: &candPassed,
				CandidateScore:  c.Score,
				ScoreDelta:      c.Score,
				LatencyDeltaMS:  c.LatencyMS,
				TokensDelta:     c.InputTokens + c.OutputTokens,
				EstCostDeltaUSD: c.EstCostUSD,
			})
			continue
		}

		basePassed := b.Passed
		scoreDelta := c.Score - b.Score
		status := StatusUnchanged
		switch {
		case b.Passed && !c.Passed:
			status = StatusRegressed
			comp.RegressedCount++
		case !b.Passed && c.Passed:
			status = StatusImproved
			comp.ImprovedCount++
		case scoreDelta < -eps:
			status = StatusRegressed
			comp.RegressedCount++
		case scoreDelta > eps:
			status = StatusImproved
			comp.ImprovedCount++
		default:
			comp.UnchangedCount++
		}

		comp.Cases = append(comp.Cases, CaseComparison{
			CaseID:          c.CaseID,
			CaseName:        c.CaseName,
			Status:          status,
			BaselinePassed:  &basePassed,
			CandidatePassed: &candPassed,
			BaselineScore:   b.Score,
			CandidateScore:  c.Score,
			ScoreDelta:      scoreDelta,
			LatencyDeltaMS:  c.LatencyMS - b.LatencyMS,
			TokensDelta:     (c.InputTokens + c.OutputTokens) - (b.InputTokens + b.OutputTokens),
			EstCostDeltaUSD: math.Round((c.EstCostUSD-b.EstCostUSD)*1e8) / 1e8,
		})
	}

	for _, b := range baseline.CaseResults {
		if seen[b.CaseID] {
			continue
		}
		basePassed := b.Passed
		comp.RemovedCaseCount++
		comp.Cases = append(comp.Cases, CaseComparison{
			CaseID:          b.CaseID,
			CaseName:        b.CaseName,
			Status:          StatusRemovedCase,
			BaselinePassed:  &basePassed,
			BaselineScore:   b.Score,
			ScoreDelta:      -b.Score,
			LatencyDeltaMS:  -b.LatencyMS,
			TokensDelta:     -(b.InputTokens + b.OutputTokens),
			EstCostDeltaUSD: -b.EstCostUSD,
		})
	}

	return comp
}
