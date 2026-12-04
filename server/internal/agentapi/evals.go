package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/evals"
)

func requireEvals(d Deps) (*evals.Service, error) {
	if d.Evals == nil {
		return nil, apperr.Conflict("Agent Eval Lab service is not configured")
	}
	return d.Evals, nil
}

func listEvalSuitesTool(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_eval_suites")
	if err != nil {
		return nil, err
	}
	svc, err := requireEvals(d)
	if err != nil {
		return nil, err
	}
	suites, err := svc.ListSuites(ctx, c.Agent.WorkspaceID, s.UserID)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"suites":  suites,
		"count":   len(suites),
		"presets": evals.BuiltinPresetSummaries(),
		"url":     "/evals",
	}, nil
}

type CreateEvalSuiteIn struct {
	Preset      string           `json:"preset,omitempty" jsonschema:"Optional built-in preset ID to install idempotently (e.g. 'code-mode-cross-source'). When set, name/description/cases are omitted."`
	Name        string           `json:"name,omitempty" jsonschema:"Eval suite name, e.g. 'Go Refactoring Benchmarks' (required unless preset is set)"`
	Description string           `json:"description,omitempty" jsonschema:"Optional description of what this benchmark tests"`
	Cases       []evals.EvalCase `json:"cases,omitempty" jsonschema:"Initial benchmark cases with prompts, expected outputs, and deterministic/rubric assertions"`
}

func createEvalSuiteTool(ctx context.Context, d Deps, c agents.Caller, in CreateEvalSuiteIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "create_eval_suite")
	if err != nil {
		return nil, err
	}
	svc, err := requireEvals(d)
	if err != nil {
		return nil, err
	}
	if presetID := strings.TrimSpace(in.Preset); presetID != "" {
		suite, created, err := svc.InstallPreset(ctx, c.Agent.WorkspaceID, s.UserID, presetID)
		if err != nil {
			return nil, err
		}
		return map[string]any{
			"id":      suite.ID,
			"suite":   suite,
			"created": created,
			"preset":  presetID,
			"url":     "/evals",
		}, nil
	}
	suite, err := svc.CreateSuite(ctx, c.Agent.WorkspaceID, s.UserID, evals.CreateSuiteInput{
		Name:        in.Name,
		Description: in.Description,
		Cases:       in.Cases,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"id": suite.ID, "suite": suite, "url": "/evals"}, nil
}

type RunEvalIn struct {
	SuiteID  string `json:"suite_id" jsonschema:"Eval suite UUID from list_eval_suites or create_eval_suite"`
	Label    string `json:"label,omitempty" jsonschema:"Optional human-readable label for this benchmark run"`
	Harness  string `json:"harness" jsonschema:"Target harness: claude-code, codex, antigravity, local, or dry-run"`
	Model    string `json:"model,omitempty" jsonschema:"Optional model identifier"`
	Effort   string `json:"effort,omitempty" jsonschema:"Optional reasoning effort (low, medium, high)"`
	CodeMode *bool  `json:"code_mode,omitempty" jsonschema:"Optional per-run Code Mode override (true enables run_script, false disables it for sequential MCP baseline; omit for persona default)"`
}

func runEvalTool(ctx context.Context, d Deps, c agents.Caller, in RunEvalIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "run_eval")
	if err != nil {
		return nil, err
	}
	svc, err := requireEvals(d)
	if err != nil {
		return nil, err
	}
	suiteID, err := uuid.Parse(strings.TrimSpace(in.SuiteID))
	if err != nil {
		return nil, apperr.Invalid("suite_id", "must be a UUID")
	}
	detail, err := svc.ExecuteRun(ctx, c.Agent.WorkspaceID, s.UserID, suiteID, evals.RunInput{
		Label:     in.Label,
		Harness:   in.Harness,
		Model:     in.Model,
		Effort:    in.Effort,
		PersonaID: s.PersonaID,
		CodeMode:  in.CodeMode,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"run_id": detail.Run.ID, "detail": detail, "url": "/evals"}, nil
}

type CompareEvalRunsIn struct {
	BaselineRunID  string `json:"baseline_run_id" jsonschema:"Baseline eval run UUID"`
	CandidateRunID string `json:"candidate_run_id" jsonschema:"Candidate eval run UUID to compare against the baseline"`
}

func compareEvalRunsTool(ctx context.Context, d Deps, c agents.Caller, in CompareEvalRunsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "compare_eval_runs")
	if err != nil {
		return nil, err
	}
	svc, err := requireEvals(d)
	if err != nil {
		return nil, err
	}
	baseID, err := uuid.Parse(strings.TrimSpace(in.BaselineRunID))
	if err != nil {
		return nil, apperr.Invalid("baseline_run_id", "must be a UUID")
	}
	candID, err := uuid.Parse(strings.TrimSpace(in.CandidateRunID))
	if err != nil {
		return nil, apperr.Invalid("candidate_run_id", "must be a UUID")
	}
	cmp, err := svc.CompareRuns(ctx, c.Agent.WorkspaceID, s.UserID, baseID, candID)
	if err != nil {
		return nil, err
	}
	return cmp, nil
}
