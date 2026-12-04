package evals

import (
	"context"
	"errors"
	"regexp"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func boolPtr(v bool) *bool { return &v }

func TestCodeModeBenchmarkPreset_ValidDefinition(t *testing.T) {
	preset, ok := LookupPreset(PresetIDCodeModeBenchmark)
	if !ok {
		t.Fatalf("LookupPreset(%q) returned false", PresetIDCodeModeBenchmark)
	}
	if preset.Name != CodeModeBenchmarkSuiteName {
		t.Fatalf("unexpected preset name %q", preset.Name)
	}
	if len(preset.Cases) != 5 {
		t.Fatalf("expected 5 benchmark cases, got %d", len(preset.Cases))
	}

	summaries := BuiltinPresetSummaries()
	if len(summaries) == 0 || summaries[0].ID != PresetIDCodeModeBenchmark || summaries[0].CaseCount != 5 {
		t.Fatalf("unexpected BuiltinPresetSummaries: %+v", summaries)
	}

	validKinds := map[string]bool{
		AssertContains:       true,
		AssertNotContains:    true,
		AssertRegex:          true,
		AssertExact:          true,
		AssertJSONValid:      true,
		AssertJSONPathEquals: true,
		AssertMaxLatencyMS:   true,
		AssertMaxTokens:      true,
		AssertMinLength:      true,
		AssertMaxLength:      true,
		AssertWordCountRange: true,
		AssertRubric:         true,
	}

	seenIDs := make(map[string]bool, len(preset.Cases))
	for i, c := range preset.Cases {
		if strings.TrimSpace(c.ID) == "" {
			t.Fatalf("case[%d] missing ID", i)
		}
		if seenIDs[c.ID] {
			t.Fatalf("duplicate case ID %q", c.ID)
		}
		seenIDs[c.ID] = true

		if strings.TrimSpace(c.Name) == "" || strings.TrimSpace(c.Prompt) == "" || strings.TrimSpace(c.SystemPrompt) == "" {
			t.Fatalf("case %q missing name, prompt, or system_prompt", c.ID)
		}
		if strings.TrimSpace(c.ExpectedOutput) == "" {
			t.Fatalf("case %q missing expected_output", c.ID)
		}
		if len(c.Assertions) == 0 {
			t.Fatalf("case %q has no assertions", c.ID)
		}

		var hasMaxTokens, hasMaxLatency, hasContains bool
		for _, a := range c.Assertions {
			if !validKinds[a.Kind] {
				t.Fatalf("case %q has invalid assertion kind %q", c.ID, a.Kind)
			}
			switch a.Kind {
			case AssertContains:
				hasContains = true
				if a.Value == "" {
					t.Fatalf("case %q has empty contains value", c.ID)
				}
			case AssertRegex:
				if _, err := regexp.Compile(a.Value); err != nil {
					t.Fatalf("case %q has invalid regex %q: %v", c.ID, a.Value, err)
				}
			case AssertMaxTokens:
				hasMaxTokens = true
				if a.Max <= 0 {
					t.Fatalf("case %q max_tokens must be > 0, got %v", c.ID, a.Max)
				}
			case AssertMaxLatencyMS:
				hasMaxLatency = true
				if a.Max <= 0 {
					t.Fatalf("case %q max_latency_ms must be > 0, got %v", c.ID, a.Max)
				}
			}
		}
		if !hasContains || !hasMaxTokens || !hasMaxLatency {
			t.Fatalf("case %q must include contains, max_tokens, and max_latency_ms assertions", c.ID)
		}

		// ExpectedOutput must satisfy all assertions under modest token/latency budgets.
		passed, score, results := EvaluateAssertions(context.Background(), c.ExpectedOutput, CaseMetrics{
			LatencyMS:    1500,
			InputTokens:  1200,
			OutputTokens: 250,
		}, c.Assertions, nil)
		if !passed || !almostEqual(score, 1.0, 1e-9) {
			t.Fatalf("case %q expected_output failed assertions: passed=%v score=%v results=%+v", c.ID, passed, score, results)
		}
	}
}

func TestService_InstallPreset_Idempotent(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx := context.Background()
	svc := &Service{Pool: pool}

	// Unknown preset is rejected cleanly.
	if _, _, err := svc.InstallPreset(ctx, wsID, userID, "does-not-exist"); err == nil {
		t.Fatal("expected error for unknown preset")
	} else {
		var valErr *apperr.ValidationError
		if !errors.As(err, &valErr) {
			t.Fatalf("expected *apperr.ValidationError, got %T (%v)", err, err)
		}
	}

	first, created, err := svc.InstallPreset(ctx, wsID, userID, PresetIDCodeModeBenchmark)
	if err != nil {
		t.Fatalf("first InstallPreset: %v", err)
	}
	if !created {
		t.Fatal("expected created=true on first install")
	}
	if len(first.Cases) != 5 {
		t.Fatalf("expected 5 cases, got %d", len(first.Cases))
	}

	second, createdAgain, err := svc.InstallPreset(ctx, wsID, userID, PresetIDCodeModeBenchmark)
	if err != nil {
		t.Fatalf("second InstallPreset: %v", err)
	}
	if createdAgain {
		t.Fatal("expected created=false on repeated install")
	}
	if second.ID != first.ID {
		t.Fatalf("expected idempotent suite ID %s, got %s", first.ID, second.ID)
	}

	suites, err := svc.ListSuites(ctx, wsID, userID)
	if err != nil {
		t.Fatalf("ListSuites: %v", err)
	}
	if len(suites) != 1 {
		t.Fatalf("expected 1 suite after idempotent install, got %d", len(suites))
	}
}

func TestService_CodeModeBenchmark_ABComparison(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx := context.Background()

	type armProfile struct {
		inTok    int64
		outTok   int64
		cacheTok int64
		latMS    int64
	}
	// Deterministic paired profiles across the 5 cross-source cases:
	// - Sequential MCP (Code Mode OFF) re-sends raw tool payloads over multiple
	//   round-trips, exceeding max_tokens on 3 cases and max_latency_ms on 2 cases.
	// - Code Mode ON (run_script + Promise.all) filters in-sandbox and returns
	//   compact JSON, passing all 5 cases with large token, latency, and cost savings.
	seqProfiles := map[string]armProfile{
		"cm_01_knowledge_backlinks_memory": {inTok: 7800, outTok: 420, cacheTok: 1200, latMS: 16200}, // exceeds max_tokens (6000) & max_latency_ms (15000)
		"cm_02_inbox_reminders_chats":      {inTok: 6400, outTok: 380, cacheTok: 900, latMS: 12800},  // exceeds max_tokens (5500)
		"cm_03_adrs_codegraph_symbols":     {inTok: 9200, outTok: 510, cacheTok: 1500, latMS: 19500}, // exceeds max_tokens (7500) & max_latency_ms (18000)
		"cm_04_calendar_library_knowledge": {inTok: 5400, outTok: 340, cacheTok: 800, latMS: 13200},  // passes within budget
		"cm_05_base_decisions_recordings":  {inTok: 6200, outTok: 390, cacheTok: 1000, latMS: 14900}, // passes within budget
	}
	codeModeProfiles := map[string]armProfile{
		"cm_01_knowledge_backlinks_memory": {inTok: 2100, outTok: 360, cacheTok: 1400, latMS: 4200},
		"cm_02_inbox_reminders_chats":      {inTok: 1850, outTok: 310, cacheTok: 1200, latMS: 3600},
		"cm_03_adrs_codegraph_symbols":     {inTok: 2650, outTok: 430, cacheTok: 1800, latMS: 5100},
		"cm_04_calendar_library_knowledge": {inTok: 1950, outTok: 290, cacheTok: 1300, latMS: 3900},
		"cm_05_base_decisions_recordings":  {inTok: 2300, outTok: 350, cacheTok: 1500, latMS: 4500},
	}

	svc := &Service{
		Pool: pool,
		Executor: func(_ context.Context, req ExecRequest) (ExecResponse, error) {
			p := seqProfiles[req.Case.ID]
			if req.CodeMode != nil && *req.CodeMode {
				p = codeModeProfiles[req.Case.ID]
			}
			// Both arms return identical recall content so deltas isolate token/latency budgets.
			return ExecResponse{
				Output:          req.Case.ExpectedOutput,
				InputTokens:     p.inTok,
				OutputTokens:    p.outTok,
				CacheReadTokens: p.cacheTok,
				LatencyMS:       p.latMS,
			}, nil
		},
	}

	suite, created, err := svc.InstallPreset(ctx, wsID, userID, PresetIDCodeModeBenchmark)
	if err != nil || !created {
		t.Fatalf("InstallPreset: created=%v err=%v", created, err)
	}

	// Arm A: Sequential MCP baseline (CodeMode = false)
	baseline, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{
		Label:    "Sequential MCP (Code Mode OFF)",
		Harness:  "claude",
		Model:    "claude-sonnet-4",
		Effort:   "medium",
		CodeMode: boolPtr(false),
	})
	if err != nil {
		t.Fatalf("ExecuteRun baseline: %v", err)
	}
	if baseline.Run.CodeMode == nil || *baseline.Run.CodeMode {
		t.Fatalf("expected baseline CodeMode=false, got %v", baseline.Run.CodeMode)
	}
	if baseline.Run.Summary.TotalCases != 5 || baseline.Run.Summary.PassedCases != 2 || baseline.Run.Summary.FailedCases != 3 {
		t.Fatalf("unexpected baseline pass/fail counts: %+v", baseline.Run.Summary)
	}

	// Arm B: Code Mode ON (run_script)
	candidate, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{
		Label:    "Code Mode ON (run_script)",
		Harness:  "claude",
		Model:    "claude-sonnet-4",
		Effort:   "medium",
		CodeMode: boolPtr(true),
	})
	if err != nil {
		t.Fatalf("ExecuteRun candidate: %v", err)
	}
	if candidate.Run.CodeMode == nil || !*candidate.Run.CodeMode {
		t.Fatalf("expected candidate CodeMode=true, got %v", candidate.Run.CodeMode)
	}
	if candidate.Run.Summary.TotalCases != 5 || candidate.Run.Summary.PassedCases != 5 || !almostEqual(candidate.Run.Summary.PassRate, 1.0, 1e-9) {
		t.Fatalf("expected candidate to pass all 5 cases, got %+v", candidate.Run.Summary)
	}

	// Also verify nil CodeMode (persona default) round-trips cleanly.
	defaultArm, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{
		Label:   "Persona default",
		Harness: "claude",
		Model:   "claude-sonnet-4",
	})
	if err != nil {
		t.Fatalf("ExecuteRun defaultArm: %v", err)
	}
	if defaultArm.Run.CodeMode != nil {
		t.Fatalf("expected nil CodeMode for persona default, got %v", *defaultArm.Run.CodeMode)
	}

	// CompareRuns should surface token, latency, cost, and pass-rate improvements.
	comp, err := svc.CompareRuns(ctx, wsID, userID, baseline.Run.ID, candidate.Run.ID)
	if err != nil {
		t.Fatalf("CompareRuns: %v", err)
	}
	if comp.BaselineRun.CodeMode == nil || *comp.BaselineRun.CodeMode {
		t.Fatalf("expected comp.BaselineRun.CodeMode=false, got %v", comp.BaselineRun.CodeMode)
	}
	if comp.CandidateRun.CodeMode == nil || !*comp.CandidateRun.CodeMode {
		t.Fatalf("expected comp.CandidateRun.CodeMode=true, got %v", comp.CandidateRun.CodeMode)
	}
	if comp.TotalTokensDelta >= 0 {
		t.Fatalf("expected negative TotalTokensDelta (token savings), got %d", comp.TotalTokensDelta)
	}
	if comp.AvgLatencyMSDelta >= 0 {
		t.Fatalf("expected negative AvgLatencyMSDelta (faster), got %v", comp.AvgLatencyMSDelta)
	}
	if comp.EstCostUSDDelta >= 0 {
		t.Fatalf("expected negative EstCostUSDDelta (cheaper), got %v", comp.EstCostUSDDelta)
	}
	if comp.ImprovedCount != 3 || comp.UnchangedCount != 2 || comp.RegressedCount != 0 {
		t.Fatalf("unexpected comparison counts: imp=%d unch=%d reg=%d", comp.ImprovedCount, comp.UnchangedCount, comp.RegressedCount)
	}
	if !almostEqual(comp.PassRateDelta, 0.6, 1e-9) {
		t.Fatalf("expected PassRateDelta=+0.6, got %v", comp.PassRateDelta)
	}
	if len(comp.Cases) != 5 {
		t.Fatalf("expected 5 compared cases, got %d", len(comp.Cases))
	}
	for _, cc := range comp.Cases {
		if cc.TokensDelta >= 0 {
			t.Fatalf("case %q expected negative TokensDelta, got %d", cc.CaseID, cc.TokensDelta)
		}
		if cc.LatencyDeltaMS >= 0 {
			t.Fatalf("case %q expected negative LatencyDeltaMS, got %d", cc.CaseID, cc.LatencyDeltaMS)
		}
	}
}
