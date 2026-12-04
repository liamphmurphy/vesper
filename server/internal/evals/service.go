package evals

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const defaultCaseTimeout = 60 * time.Second

// ExecRequest is passed to a CaseExecutor for each case in an eval run.
type ExecRequest struct {
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SuiteID     uuid.UUID  `json:"suite_id"`
	RunID       uuid.UUID  `json:"run_id"`
	Harness     string     `json:"harness"`
	Model       string     `json:"model"`
	Effort      string     `json:"effort"`
	PersonaID   *uuid.UUID `json:"persona_id,omitempty"`
	CodeMode    *bool      `json:"code_mode,omitempty"`
	Case        EvalCase   `json:"case"`
}

// ExecResponse is returned by a CaseExecutor for a single case execution.
type ExecResponse struct {
	Output          string `json:"output"`
	InputTokens     int64  `json:"input_tokens"`
	OutputTokens    int64  `json:"output_tokens"`
	CacheReadTokens int64  `json:"cache_read_tokens"`
	LatencyMS       int64  `json:"latency_ms,omitempty"`
}

// CaseExecutor runs a single eval case against a target harness/model.
type CaseExecutor func(ctx context.Context, req ExecRequest) (ExecResponse, error)

// Suite represents a persisted eval_suites row.
type Suite struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	Name        string     `json:"name"`
	Description string     `json:"description"`
	Cases       []EvalCase `json:"cases"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`
}

// CreateSuiteInput is the payload for creating a new eval suite.
type CreateSuiteInput struct {
	Name        string     `json:"name"`
	Description string     `json:"description"`
	Cases       []EvalCase `json:"cases"`
}

// UpdateSuiteInput is the partial-update payload for modifying an eval suite.
type UpdateSuiteInput struct {
	Name        *string     `json:"name,omitempty"`
	Description *string     `json:"description,omitempty"`
	Cases       *[]EvalCase `json:"cases,omitempty"`
}

// RunInput configures an eval benchmark run over a suite.
type RunInput struct {
	Label     string     `json:"label"`
	Harness   string     `json:"harness"`
	Model     string     `json:"model"`
	Effort    string     `json:"effort"`
	PersonaID *uuid.UUID `json:"persona_id,omitempty"`
	CodeMode  *bool      `json:"code_mode,omitempty"`
}

// Service manages eval suites, chat capture, benchmark runs, and comparisons.
type Service struct {
	Pool          *pgxpool.Pool
	Executor      CaseExecutor
	Judge         JudgeFunc
	CaseTimeout   time.Duration
	LocalModelURL string
	HTTPClient    *http.Client
}

// ListSuites returns all eval suites owned by user in workspace, newest updated first.
func (s *Service) ListSuites(ctx context.Context, ws, user uuid.UUID) ([]Suite, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
		FROM eval_suites
		WHERE workspace_id = $1 AND user_id = $2
		ORDER BY updated_at DESC, id DESC`, ws, user)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	suites := make([]Suite, 0)
	for rows.Next() {
		su, err := scanSuite(rows)
		if err != nil {
			return nil, err
		}
		suites = append(suites, su)
	}
	return suites, rows.Err()
}

// CreateSuite creates a new eval suite.
func (s *Service) CreateSuite(ctx context.Context, ws, user uuid.UUID, in CreateSuiteInput) (Suite, error) {
	name := strings.TrimSpace(in.Name)
	if name == "" {
		return Suite{}, apperr.Invalid("name", "is required")
	}
	cases := normalizeCases(in.Cases)
	casesRaw, err := json.Marshal(cases)
	if err != nil {
		return Suite{}, err
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO eval_suites (workspace_id, user_id, name, description, cases_json)
		VALUES ($1, $2, $3, $4, $5::jsonb)
		RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at`,
		ws, user, name, strings.TrimSpace(in.Description), casesRaw)
	return scanSuite(row)
}

// GetSuite fetches a single eval suite by ID.
func (s *Service) GetSuite(ctx context.Context, ws, user, suiteID uuid.UUID) (Suite, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
		FROM eval_suites
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, suiteID, ws, user)
	su, err := scanSuite(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Suite{}, apperr.ErrNotFound
	}
	return su, err
}

// UpdateSuite updates name, description, and/or cases on an existing eval suite.
func (s *Service) UpdateSuite(ctx context.Context, ws, user, suiteID uuid.UUID, in UpdateSuiteInput) (Suite, error) {
	cur, err := s.GetSuite(ctx, ws, user, suiteID)
	if err != nil {
		return Suite{}, err
	}
	if in.Name != nil {
		trimmed := strings.TrimSpace(*in.Name)
		if trimmed == "" {
			return Suite{}, apperr.Invalid("name", "cannot be empty")
		}
		cur.Name = trimmed
	}
	if in.Description != nil {
		cur.Description = strings.TrimSpace(*in.Description)
	}
	if in.Cases != nil {
		cur.Cases = normalizeCases(*in.Cases)
	}
	casesRaw, err := json.Marshal(cur.Cases)
	if err != nil {
		return Suite{}, err
	}

	row := s.Pool.QueryRow(ctx, `
		UPDATE eval_suites
		SET name = $1, description = $2, cases_json = $3::jsonb, updated_at = now()
		WHERE id = $4 AND workspace_id = $5 AND user_id = $6
		RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at`,
		cur.Name, cur.Description, casesRaw, suiteID, ws, user)
	su, err := scanSuite(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Suite{}, apperr.ErrNotFound
	}
	return su, err
}

// DeleteSuite deletes an eval suite and its cascading runs/results.
func (s *Service) DeleteSuite(ctx context.Context, ws, user, suiteID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM eval_suites
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, suiteID, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// CaptureFromChat reads a user prompt and assistant reply from chat_messages
// and appends a reproducible EvalCase to the specified suite.
// If messageSeq > 0, it anchors on that sequence number (matching the paired
// user/assistant turn). If messageSeq <= 0, it captures the latest turn.
func (s *Service) CaptureFromChat(
	ctx context.Context,
	ws, user, suiteID, chatID uuid.UUID,
	messageSeq int,
	name string,
	assertions []Assertion,
) (Suite, EvalCase, error) {
	su, err := s.GetSuite(ctx, ws, user, suiteID)
	if err != nil {
		return Suite{}, EvalCase{}, err
	}

	// Verify chat session belongs to this workspace.
	var sessionExists bool
	err = s.Pool.QueryRow(ctx, `
		SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id = $1 AND workspace_id = $2)`,
		chatID, ws).Scan(&sessionExists)
	if err != nil {
		return Suite{}, EvalCase{}, err
	}
	if !sessionExists {
		return Suite{}, EvalCase{}, apperr.ErrNotFound
	}

	type chatMsg struct {
		seq    int
		role   string
		bodyMD string
	}

	var userMsg, assistantMsg *chatMsg
	var systemPrompt string

	if messageSeq > 0 {
		var anchor chatMsg
		err = s.Pool.QueryRow(ctx, `
			SELECT seq, role, body_md FROM chat_messages
			WHERE session_id = $1 AND seq = $2`, chatID, messageSeq).Scan(&anchor.seq, &anchor.role, &anchor.bodyMD)
		if errors.Is(err, pgx.ErrNoRows) {
			return Suite{}, EvalCase{}, apperr.ErrNotFound
		}
		if err != nil {
			return Suite{}, EvalCase{}, err
		}

		switch anchor.role {
		case "assistant":
			assistantMsg = &anchor
			var prev chatMsg
			err = s.Pool.QueryRow(ctx, `
				SELECT seq, role, body_md FROM chat_messages
				WHERE session_id = $1 AND role = 'user' AND seq < $2
				ORDER BY seq DESC LIMIT 1`, chatID, anchor.seq).Scan(&prev.seq, &prev.role, &prev.bodyMD)
			if err == nil {
				userMsg = &prev
			} else if !errors.Is(err, pgx.ErrNoRows) {
				return Suite{}, EvalCase{}, err
			}
		case "user":
			userMsg = &anchor
			var next chatMsg
			err = s.Pool.QueryRow(ctx, `
				SELECT seq, role, body_md FROM chat_messages
				WHERE session_id = $1 AND role = 'assistant' AND seq > $2
				ORDER BY seq ASC LIMIT 1`, chatID, anchor.seq).Scan(&next.seq, &next.role, &next.bodyMD)
			if err == nil {
				assistantMsg = &next
			} else if !errors.Is(err, pgx.ErrNoRows) {
				return Suite{}, EvalCase{}, err
			}
		default:
			return Suite{}, EvalCase{}, apperr.Invalid("message_seq", "must reference a user or assistant message")
		}
	} else {
		// Latest assistant reply + preceding user prompt, or fallback to latest user message.
		var latestAssistant chatMsg
		err = s.Pool.QueryRow(ctx, `
			SELECT seq, role, body_md FROM chat_messages
			WHERE session_id = $1 AND role = 'assistant'
			ORDER BY seq DESC LIMIT 1`, chatID).Scan(&latestAssistant.seq, &latestAssistant.role, &latestAssistant.bodyMD)
		if err == nil {
			assistantMsg = &latestAssistant
			var prev chatMsg
			err = s.Pool.QueryRow(ctx, `
				SELECT seq, role, body_md FROM chat_messages
				WHERE session_id = $1 AND role = 'user' AND seq < $2
				ORDER BY seq DESC LIMIT 1`, chatID, latestAssistant.seq).Scan(&prev.seq, &prev.role, &prev.bodyMD)
			if err == nil {
				userMsg = &prev
			} else if !errors.Is(err, pgx.ErrNoRows) {
				return Suite{}, EvalCase{}, err
			}
		} else if errors.Is(err, pgx.ErrNoRows) {
			var latestUser chatMsg
			err = s.Pool.QueryRow(ctx, `
				SELECT seq, role, body_md FROM chat_messages
				WHERE session_id = $1 AND role = 'user'
				ORDER BY seq DESC LIMIT 1`, chatID).Scan(&latestUser.seq, &latestUser.role, &latestUser.bodyMD)
			if errors.Is(err, pgx.ErrNoRows) {
				return Suite{}, EvalCase{}, apperr.Invalid("chat_id", "chat has no user messages to capture")
			}
			if err != nil {
				return Suite{}, EvalCase{}, err
			}
			userMsg = &latestUser
		} else {
			return Suite{}, EvalCase{}, err
		}
	}

	if userMsg == nil || strings.TrimSpace(userMsg.bodyMD) == "" {
		return Suite{}, EvalCase{}, apperr.Invalid("message_seq", "no user prompt found for the selected message")
	}

	// Optionally grab the latest system message before this turn.
	_ = s.Pool.QueryRow(ctx, `
		SELECT body_md FROM chat_messages
		WHERE session_id = $1 AND role = 'system' AND seq < $2
		ORDER BY seq DESC LIMIT 1`, chatID, userMsg.seq).Scan(&systemPrompt)

	capturedSeq := userMsg.seq
	expected := ""
	if assistantMsg != nil {
		capturedSeq = assistantMsg.seq
		expected = assistantMsg.bodyMD
	}

	caseName := strings.TrimSpace(name)
	if caseName == "" {
		caseName = truncatePreview(userMsg.bodyMD, 64)
		if caseName == "" {
			caseName = fmt.Sprintf("Chat turn #%d", capturedSeq)
		}
	}

	if assertions == nil {
		assertions = []Assertion{}
	}

	chatIDCopy := chatID
	newCase := EvalCase{
		ID:               "case_" + uuid.NewString()[:8],
		Name:             caseName,
		Prompt:           userMsg.bodyMD,
		SystemPrompt:     systemPrompt,
		SourceChatID:     &chatIDCopy,
		SourceMessageSeq: capturedSeq,
		ExpectedOutput:   expected,
		Assertions:       assertions,
	}

	su.Cases = append(su.Cases, newCase)
	casesRaw, err := json.Marshal(su.Cases)
	if err != nil {
		return Suite{}, EvalCase{}, err
	}

	row := s.Pool.QueryRow(ctx, `
		UPDATE eval_suites
		SET cases_json = $1::jsonb, updated_at = now()
		WHERE id = $2 AND workspace_id = $3 AND user_id = $4
		RETURNING id, workspace_id, user_id, name, description, cases_json, created_at, updated_at`,
		casesRaw, suiteID, ws, user)
	updated, err := scanSuite(row)
	if err != nil {
		return Suite{}, EvalCase{}, err
	}
	return updated, newCase, nil
}

// ListRuns returns all eval runs for a suite, newest first.
func (s *Service) ListRuns(ctx context.Context, ws, user, suiteID uuid.UUID) ([]Run, error) {
	if _, err := s.GetSuite(ctx, ws, user, suiteID); err != nil {
		return nil, err
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, suite_id, label, harness, model, effort,
		       persona_id, code_mode, status, summary_json, error_text, started_at, completed_at, created_at
		FROM eval_runs
		WHERE suite_id = $1 AND workspace_id = $2 AND user_id = $3
		ORDER BY created_at DESC, id DESC`, suiteID, ws, user)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	runs := make([]Run, 0)
	for rows.Next() {
		r, err := scanRun(rows)
		if err != nil {
			return nil, err
		}
		runs = append(runs, r)
	}
	return runs, rows.Err()
}

// GetRun returns a single eval run along with all of its per-case results.
func (s *Service) GetRun(ctx context.Context, ws, user, runID uuid.UUID) (RunDetail, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, suite_id, label, harness, model, effort,
		       persona_id, code_mode, status, summary_json, error_text, started_at, completed_at, created_at
		FROM eval_runs
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, runID, ws, user)
	run, err := scanRun(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return RunDetail{}, apperr.ErrNotFound
	}
	if err != nil {
		return RunDetail{}, err
	}

	rows, err := s.Pool.Query(ctx, `
		SELECT id, run_id, case_id, case_name, output_text, passed, score,
		       assertion_results_json, latency_ms, input_tokens, output_tokens,
		       cache_read_tokens, est_cost_usd, error_text, created_at
		FROM eval_case_results
		WHERE run_id = $1
		ORDER BY created_at ASC, id ASC`, runID)
	if err != nil {
		return RunDetail{}, err
	}
	defer rows.Close()

	results := make([]CaseResult, 0)
	for rows.Next() {
		cr, err := scanCaseResult(rows)
		if err != nil {
			return RunDetail{}, err
		}
		results = append(results, cr)
	}
	if err := rows.Err(); err != nil {
		return RunDetail{}, err
	}

	return RunDetail{Run: run, CaseResults: results}, nil
}

// DeleteRun removes an eval run and its cascading case results.
func (s *Service) DeleteRun(ctx context.Context, ws, user, runID uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM eval_runs
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, runID, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ExecuteRun creates an eval_runs record, executes every case in the suite
// sequentially with per-case timeouts and latency measurement, evaluates
// assertions, persists eval_case_results, and updates the aggregate RunSummary.
func (s *Service) ExecuteRun(ctx context.Context, ws, user, suiteID uuid.UUID, in RunInput) (RunDetail, error) {
	su, err := s.GetSuite(ctx, ws, user, suiteID)
	if err != nil {
		return RunDetail{}, err
	}

	harness := strings.TrimSpace(in.Harness)
	if harness == "" {
		harness = "dry-run"
	}
	model := strings.TrimSpace(in.Model)
	effort := strings.TrimSpace(in.Effort)
	label := strings.TrimSpace(in.Label)

	now := time.Now().UTC()
	row := s.Pool.QueryRow(ctx, `
		INSERT INTO eval_runs (
			workspace_id, user_id, suite_id, label, harness, model, effort,
			persona_id, code_mode, status, started_at
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'running', $10)
		RETURNING id, workspace_id, user_id, suite_id, label, harness, model, effort,
		          persona_id, code_mode, status, summary_json, error_text, started_at, completed_at, created_at`,
		ws, user, suiteID, label, harness, model, effort, in.PersonaID, in.CodeMode, now)
	run, err := scanRun(row)
	if err != nil {
		return RunDetail{}, err
	}

	execFn := s.Executor
	if execFn == nil {
		execFn = s.defaultExecutor
	}
	timeout := s.CaseTimeout
	if timeout <= 0 {
		timeout = defaultCaseTimeout
	}

	results := make([]CaseResult, 0, len(su.Cases))
	var runErrText string
	runFailed := false

	for _, c := range su.Cases {
		if ctx.Err() != nil {
			runFailed = true
			runErrText = ctx.Err().Error()
			break
		}

		caseCtx, cancel := context.WithTimeout(ctx, timeout)
		start := time.Now()
		resp, execErr := execFn(caseCtx, ExecRequest{
			WorkspaceID: ws,
			UserID:      user,
			SuiteID:     suiteID,
			RunID:       run.ID,
			Harness:     harness,
			Model:       model,
			Effort:      effort,
			PersonaID:   in.PersonaID,
			CodeMode:    in.CodeMode,
			Case:        c,
		})
		elapsedMS := time.Since(start).Milliseconds()
		cancel()

		latencyMS := elapsedMS
		if resp.LatencyMS > 0 {
			latencyMS = resp.LatencyMS
		}

		var passed bool
		var score float64
		var assertResults []AssertionResult
		var errText string

		if execErr != nil {
			errText = execErr.Error()
			passed = false
			score = 0
			assertResults = []AssertionResult{}
		} else {
			metrics := CaseMetrics{
				LatencyMS:       latencyMS,
				InputTokens:     resp.InputTokens,
				OutputTokens:    resp.OutputTokens,
				CacheReadTokens: resp.CacheReadTokens,
			}
			passed, score, assertResults = EvaluateAssertions(ctx, resp.Output, metrics, c.Assertions, s.Judge)
		}

		costUSD := EstimateCostUSD(harness, model, resp.InputTokens, resp.OutputTokens, resp.CacheReadTokens)
		assertRaw, err := json.Marshal(assertResults)
		if err != nil {
			return RunDetail{}, err
		}

		crRow := s.Pool.QueryRow(ctx, `
			INSERT INTO eval_case_results (
				run_id, case_id, case_name, output_text, passed, score,
				assertion_results_json, latency_ms, input_tokens, output_tokens,
				cache_read_tokens, est_cost_usd, error_text
			)
			VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9, $10, $11, $12, $13)
			RETURNING id, run_id, case_id, case_name, output_text, passed, score,
			          assertion_results_json, latency_ms, input_tokens, output_tokens,
			          cache_read_tokens, est_cost_usd, error_text, created_at`,
			run.ID, c.ID, c.Name, resp.Output, passed, score, assertRaw,
			latencyMS, resp.InputTokens, resp.OutputTokens, resp.CacheReadTokens, costUSD, errText)
		cr, err := scanCaseResult(crRow)
		if err != nil {
			return RunDetail{}, err
		}
		results = append(results, cr)
	}

	summary := ComputeRunSummary(results)
	summaryRaw, err := json.Marshal(summary)
	if err != nil {
		return RunDetail{}, err
	}
	finalStatus := "completed"
	if runFailed {
		finalStatus = "failed"
	}
	completedAt := time.Now().UTC()

	// Use context.WithoutCancel so a canceled parent ctx still marks the run row cleanly.
	updateCtx := context.WithoutCancel(ctx)
	updRow := s.Pool.QueryRow(updateCtx, `
		UPDATE eval_runs
		SET status = $1, summary_json = $2::jsonb, error_text = $3, completed_at = $4
		WHERE id = $5
		RETURNING id, workspace_id, user_id, suite_id, label, harness, model, effort,
		          persona_id, code_mode, status, summary_json, error_text, started_at, completed_at, created_at`,
		finalStatus, summaryRaw, runErrText, completedAt, run.ID)
	finalRun, err := scanRun(updRow)
	if err != nil {
		return RunDetail{}, err
	}

	return RunDetail{Run: finalRun, CaseResults: results}, nil
}

// CompareRuns loads baseline and candidate runs and returns their regression diff.
func (s *Service) CompareRuns(ctx context.Context, ws, user, baselineID, candidateID uuid.UUID) (RunComparison, error) {
	baseline, err := s.GetRun(ctx, ws, user, baselineID)
	if err != nil {
		return RunComparison{}, err
	}
	candidate, err := s.GetRun(ctx, ws, user, candidateID)
	if err != nil {
		return RunComparison{}, err
	}
	return CompareRunResults(baseline, candidate), nil
}

// defaultExecutor handles "local" (via an OpenAI-compatible LocalModelURL if
// configured) and falls back to recorded-baseline / dry-run mode when no live
// provider is attached so tests and the UI work out of the box.
func (s *Service) defaultExecutor(ctx context.Context, req ExecRequest) (ExecResponse, error) {
	if strings.EqualFold(req.Harness, "local") && strings.TrimSpace(s.LocalModelURL) != "" {
		return s.execLocalOpenAI(ctx, req)
	}

	output := req.Case.ExpectedOutput
	if strings.TrimSpace(output) == "" {
		output = fmt.Sprintf("[dry-run %s/%s] %s", req.Harness, req.Model, req.Case.Prompt)
	}
	inTok := estimateTokens(req.Case.SystemPrompt) + estimateTokens(req.Case.Prompt)
	outTok := estimateTokens(output)
	return ExecResponse{
		Output:       output,
		InputTokens:  inTok,
		OutputTokens: outTok,
	}, nil
}

func (s *Service) execLocalOpenAI(ctx context.Context, req ExecRequest) (ExecResponse, error) {
	type chatMessage struct {
		Role    string `json:"role"`
		Content string `json:"content"`
	}
	msgs := make([]chatMessage, 0, 2)
	if strings.TrimSpace(req.Case.SystemPrompt) != "" {
		msgs = append(msgs, chatMessage{Role: "system", Content: req.Case.SystemPrompt})
	}
	msgs = append(msgs, chatMessage{Role: "user", Content: req.Case.Prompt})

	body, err := json.Marshal(map[string]any{
		"model":    req.Model,
		"messages": msgs,
	})
	if err != nil {
		return ExecResponse{}, err
	}
	endpoint := strings.TrimRight(s.LocalModelURL, "/") + "/v1/chat/completions"
	httpReq, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(body))
	if err != nil {
		return ExecResponse{}, err
	}
	httpReq.Header.Set("Content-Type", "application/json")

	client := s.HTTPClient
	if client == nil {
		client = http.DefaultClient
	}
	httpResp, err := client.Do(httpReq)
	if err != nil {
		return ExecResponse{}, err
	}
	defer httpResp.Body.Close()

	respBytes, err := io.ReadAll(io.LimitReader(httpResp.Body, 4<<20))
	if err != nil {
		return ExecResponse{}, err
	}
	if httpResp.StatusCode >= 300 {
		return ExecResponse{}, fmt.Errorf("local model HTTP %d: %s", httpResp.StatusCode, strings.TrimSpace(string(respBytes)))
	}

	var parsed struct {
		Choices []struct {
			Message struct {
				Content string `json:"content"`
			} `json:"message"`
		} `json:"choices"`
		Usage struct {
			PromptTokens     int64 `json:"prompt_tokens"`
			CompletionTokens int64 `json:"completion_tokens"`
		} `json:"usage"`
	}
	if err := json.Unmarshal(respBytes, &parsed); err != nil {
		return ExecResponse{}, err
	}
	content := ""
	if len(parsed.Choices) > 0 {
		content = parsed.Choices[0].Message.Content
	}
	return ExecResponse{
		Output:       content,
		InputTokens:  parsed.Usage.PromptTokens,
		OutputTokens: parsed.Usage.CompletionTokens,
	}, nil
}

func estimateTokens(s string) int64 {
	if s == "" {
		return 0
	}
	n := int64(len(s)+3) / 4
	if n < 1 {
		return 1
	}
	return n
}

func normalizeCases(in []EvalCase) []EvalCase {
	if len(in) == 0 {
		return []EvalCase{}
	}
	out := make([]EvalCase, len(in))
	for i, c := range in {
		if strings.TrimSpace(c.ID) == "" {
			c.ID = "case_" + uuid.NewString()[:8]
		}
		if c.Assertions == nil {
			c.Assertions = []Assertion{}
		}
		out[i] = c
	}
	return out
}

func truncatePreview(s string, maxLen int) string {
	s = strings.TrimSpace(strings.ReplaceAll(s, "\n", " "))
	if len(s) <= maxLen {
		return s
	}
	return strings.TrimSpace(s[:maxLen-1]) + "…"
}

type rowScanner interface {
	Scan(dest ...any) error
}

func scanSuite(r rowScanner) (Suite, error) {
	var su Suite
	var casesRaw []byte
	if err := r.Scan(
		&su.ID, &su.WorkspaceID, &su.UserID, &su.Name, &su.Description,
		&casesRaw, &su.CreatedAt, &su.UpdatedAt,
	); err != nil {
		return Suite{}, err
	}
	if len(casesRaw) > 0 {
		if err := json.Unmarshal(casesRaw, &su.Cases); err != nil {
			return Suite{}, err
		}
	}
	if su.Cases == nil {
		su.Cases = []EvalCase{}
	}
	return su, nil
}

func scanRun(r rowScanner) (Run, error) {
	var run Run
	var summaryRaw []byte
	if err := r.Scan(
		&run.ID, &run.WorkspaceID, &run.UserID, &run.SuiteID, &run.Label,
		&run.Harness, &run.Model, &run.Effort, &run.PersonaID, &run.CodeMode, &run.Status,
		&summaryRaw, &run.ErrorText, &run.StartedAt, &run.CompletedAt, &run.CreatedAt,
	); err != nil {
		return Run{}, err
	}
	if len(summaryRaw) > 0 {
		if err := json.Unmarshal(summaryRaw, &run.Summary); err != nil {
			return Run{}, err
		}
	}
	return run, nil
}

func scanCaseResult(r rowScanner) (CaseResult, error) {
	var cr CaseResult
	var assertRaw []byte
	if err := r.Scan(
		&cr.ID, &cr.RunID, &cr.CaseID, &cr.CaseName, &cr.OutputText,
		&cr.Passed, &cr.Score, &assertRaw, &cr.LatencyMS, &cr.InputTokens,
		&cr.OutputTokens, &cr.CacheReadTokens, &cr.EstCostUSD, &cr.ErrorText, &cr.CreatedAt,
	); err != nil {
		return CaseResult{}, err
	}
	if len(assertRaw) > 0 {
		if err := json.Unmarshal(assertRaw, &cr.AssertionResults); err != nil {
			return CaseResult{}, err
		}
	}
	if cr.AssertionResults == nil {
		cr.AssertionResults = []AssertionResult{}
	}
	return cr, nil
}
