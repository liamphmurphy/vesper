package evals

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func seedWorkspaceAndUser(t *testing.T, pool *pgxpool.Pool) (uuid.UUID, uuid.UUID) {
	t.Helper()
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{UserName: "Eval Tester", UserEmail: "eval@localhost"}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	var wsID, userID uuid.UUID
	if err := pool.QueryRow(ctx, `SELECT workspace_id, id FROM users LIMIT 1`).Scan(&wsID, &userID); err != nil {
		t.Fatalf("query user: %v", err)
	}
	return wsID, userID
}

func seedChatTurn(t *testing.T, pool *pgxpool.Pool, wsID, userID uuid.UUID, userPrompt, assistantReply string) uuid.UUID {
	t.Helper()
	ctx := context.Background()

	var projectID, agentID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO projects (workspace_id, key, name, color)
		VALUES ($1, 'EVL', 'Eval Project', '#3b82f6') RETURNING id`, wsID).Scan(&projectID); err != nil {
		t.Fatalf("insert project: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO agents (workspace_id, name, handle, role, model)
		VALUES ($1, 'Eval Agent', 'eval-agent', 'builder', 'claude-sonnet-4') RETURNING id`, wsID).Scan(&agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_sessions (workspace_id, project_id, title, created_by, agent_id, harness, model)
		VALUES ($1, $2, 'Captured Chat', $3, $4, 'claude', 'claude-sonnet-4') RETURNING id`,
		wsID, projectID, userID, agentID).Scan(&chatID); err != nil {
		t.Fatalf("insert chat_session: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO chat_messages (session_id, seq, role, body_md)
		VALUES ($1, 1, 'system', 'You are a concise assistant.'),
		       ($1, 2, 'user', $2),
		       ($1, 3, 'assistant', $3)`,
		chatID, userPrompt, assistantReply); err != nil {
		t.Fatalf("insert chat_messages: %v", err)
	}
	return chatID
}

func TestService_SuiteCRUDAndChatCapture(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx := context.Background()
	svc := &Service{Pool: pool}

	// Create
	suite, err := svc.CreateSuite(ctx, wsID, userID, CreateSuiteInput{
		Name:        "Core Reasoning Suite",
		Description: "Regression checks for reasoning prompts",
		Cases: []EvalCase{
			{
				ID:     "case_math",
				Name:   "Simple arithmetic",
				Prompt: "What is 6 * 7?",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "42"},
				},
			},
		},
	})
	if err != nil {
		t.Fatalf("CreateSuite: %v", err)
	}
	if suite.Name != "Core Reasoning Suite" || len(suite.Cases) != 1 {
		t.Fatalf("unexpected suite: %+v", suite)
	}

	// List & Get
	list, err := svc.ListSuites(ctx, wsID, userID)
	if err != nil || len(list) != 1 || list[0].ID != suite.ID {
		t.Fatalf("ListSuites: err=%v list=%+v", err, list)
	}
	got, err := svc.GetSuite(ctx, wsID, userID, suite.ID)
	if err != nil || got.ID != suite.ID {
		t.Fatalf("GetSuite: err=%v got=%+v", err, got)
	}

	// Update
	newDesc := "Updated description"
	updated, err := svc.UpdateSuite(ctx, wsID, userID, suite.ID, UpdateSuiteInput{
		Description: &newDesc,
	})
	if err != nil || updated.Description != newDesc {
		t.Fatalf("UpdateSuite: err=%v updated=%+v", err, updated)
	}

	// Capture from chat
	chatID := seedChatTurn(t, pool, wsID, userID,
		"Return JSON with status ok",
		`{"status":"ok","items":[1,2,3]}`)
	afterCap, capturedCase, err := svc.CaptureFromChat(ctx, wsID, userID, suite.ID, chatID, 3, "JSON status capture", []Assertion{
		{Kind: AssertJSONValid},
		{Kind: AssertJSONPathEquals, Path: "status", Value: "ok"},
	})
	if err != nil {
		t.Fatalf("CaptureFromChat: %v", err)
	}
	if len(afterCap.Cases) != 2 {
		t.Fatalf("expected 2 cases after capture, got %d", len(afterCap.Cases))
	}
	if capturedCase.Prompt != "Return JSON with status ok" || capturedCase.ExpectedOutput != `{"status":"ok","items":[1,2,3]}` {
		t.Fatalf("unexpected captured case: %+v", capturedCase)
	}
	if capturedCase.SystemPrompt != "You are a concise assistant." {
		t.Fatalf("expected system prompt to be captured, got %q", capturedCase.SystemPrompt)
	}
	if capturedCase.SourceChatID == nil || *capturedCase.SourceChatID != chatID || capturedCase.SourceMessageSeq != 3 {
		t.Fatalf("unexpected source metadata: %+v", capturedCase)
	}

	// Delete
	if err := svc.DeleteSuite(ctx, wsID, userID, suite.ID); err != nil {
		t.Fatalf("DeleteSuite: %v", err)
	}
	if _, err := svc.GetSuite(ctx, wsID, userID, suite.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound after delete, got %v", err)
	}
}

func TestService_MultiHarnessReplayAndCompare(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx := context.Background()

	svc := &Service{
		Pool: pool,
		Executor: func(_ context.Context, req ExecRequest) (ExecResponse, error) {
			// Baseline (claude) passes case_1 and fails case_2.
			// Candidate (codex) passes both cases with lower latency & higher cache hits.
			if req.Harness == "claude" {
				if req.Case.ID == "case_1" {
					return ExecResponse{
						Output:          `{"answer": 42}`,
						InputTokens:     500,
						OutputTokens:    100,
						CacheReadTokens: 100,
						LatencyMS:       350,
					}, nil
				}
				return ExecResponse{
					Output:          `I am not sure`,
					InputTokens:     400,
					OutputTokens:    80,
					CacheReadTokens: 0,
					LatencyMS:       450,
				}, nil
			}
			// codex candidate
			if req.Case.ID == "case_1" {
				return ExecResponse{
					Output:          `{"answer": 42}`,
					InputTokens:     450,
					OutputTokens:    90,
					CacheReadTokens: 450,
					LatencyMS:       200,
				}, nil
			}
			return ExecResponse{
				Output:          `{"answer": "paris"}`,
				InputTokens:     350,
				OutputTokens:    70,
				CacheReadTokens: 350,
				LatencyMS:       220,
			}, nil
		},
	}

	suite, err := svc.CreateSuite(ctx, wsID, userID, CreateSuiteInput{
		Name: "Multi-Harness Benchmark",
		Cases: []EvalCase{
			{
				ID:     "case_1",
				Name:   "Answer 42 JSON",
				Prompt: "Return JSON with answer 42",
				Assertions: []Assertion{
					{Kind: AssertJSONValid},
					{Kind: AssertJSONPathEquals, Path: "answer", Value: "42"},
				},
			},
			{
				ID:     "case_2",
				Name:   "Capital JSON",
				Prompt: "Return JSON with capital of France",
				Assertions: []Assertion{
					{Kind: AssertJSONValid},
					{Kind: AssertJSONPathEquals, Path: "answer", Value: "paris"},
				},
			},
		},
	})
	if err != nil {
		t.Fatalf("CreateSuite: %v", err)
	}

	baseline, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{
		Label:   "Claude baseline",
		Harness: "claude",
		Model:   "claude-sonnet-4",
		Effort:  "medium",
	})
	if err != nil {
		t.Fatalf("ExecuteRun baseline: %v", err)
	}
	if baseline.Run.Status != "completed" || baseline.Run.Summary.TotalCases != 2 || baseline.Run.Summary.PassedCases != 1 {
		t.Fatalf("unexpected baseline summary: %+v", baseline.Run.Summary)
	}
	if baseline.Run.Summary.TotalEstCostUSD <= 0 {
		t.Fatalf("expected positive estimated cost for claude, got %v", baseline.Run.Summary.TotalEstCostUSD)
	}

	candidate, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{
		Label:   "Codex candidate",
		Harness: "codex",
		Model:   "gpt-5",
		Effort:  "high",
	})
	if err != nil {
		t.Fatalf("ExecuteRun candidate: %v", err)
	}
	if candidate.Run.Status != "completed" || candidate.Run.Summary.PassedCases != 2 || !almostEqual(candidate.Run.Summary.PassRate, 1.0, 1e-9) {
		t.Fatalf("unexpected candidate summary: %+v", candidate.Run.Summary)
	}

	// ListRuns should return both
	runs, err := svc.ListRuns(ctx, wsID, userID, suite.ID)
	if err != nil || len(runs) != 2 {
		t.Fatalf("ListRuns: err=%v len=%d", err, len(runs))
	}

	// CompareRuns
	comp, err := svc.CompareRuns(ctx, wsID, userID, baseline.Run.ID, candidate.Run.ID)
	if err != nil {
		t.Fatalf("CompareRuns: %v", err)
	}
	if comp.ImprovedCount != 1 || comp.UnchangedCount != 1 || comp.RegressedCount != 0 {
		t.Fatalf("unexpected comparison counts: imp=%d unch=%d reg=%d", comp.ImprovedCount, comp.UnchangedCount, comp.RegressedCount)
	}
	if !almostEqual(comp.PassRateDelta, 0.5, 1e-9) {
		t.Fatalf("expected PassRateDelta=+0.5, got %v", comp.PassRateDelta)
	}
	if comp.AvgLatencyMSDelta >= 0 {
		t.Fatalf("expected negative AvgLatencyMSDelta (faster), got %v", comp.AvgLatencyMSDelta)
	}
	if comp.CacheHitRateDelta <= 0 {
		t.Fatalf("expected positive CacheHitRateDelta, got %v", comp.CacheHitRateDelta)
	}

	// DeleteRun
	if err := svc.DeleteRun(ctx, wsID, userID, candidate.Run.ID); err != nil {
		t.Fatalf("DeleteRun: %v", err)
	}
	if _, err := svc.GetRun(ctx, wsID, userID, candidate.Run.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound after DeleteRun, got %v", err)
	}
}

func TestService_DefaultDryRunExecutor(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx := context.Background()
	svc := &Service{Pool: pool}

	suite, err := svc.CreateSuite(ctx, wsID, userID, CreateSuiteInput{
		Name: "Dry Run Suite",
		Cases: []EvalCase{
			{
				Name:           "Recorded baseline",
				Prompt:         "Say hello",
				ExpectedOutput: "Hello world!",
				Assertions:     []Assertion{{Kind: AssertContains, Value: "Hello"}},
			},
		},
	})
	if err != nil {
		t.Fatalf("CreateSuite: %v", err)
	}

	detail, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{Harness: "dry-run"})
	if err != nil {
		t.Fatalf("ExecuteRun: %v", err)
	}
	if detail.Run.Summary.PassedCases != 1 || detail.Run.Summary.TotalEstCostUSD != 0 {
		t.Fatalf("unexpected dry-run result: %+v", detail.Run.Summary)
	}
}

func TestService_LocalOpenAIExecutorHTTP(t *testing.T) {
	pool := testdb.New(t)
	wsID, userID := seedWorkspaceAndUser(t, pool)
	ctx, status := context.Background(), http.StatusOK
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		w.WriteHeader(status)
		if status == http.StatusOK {
			_, _ = w.Write([]byte(`{"choices":[{"message":{"content":"42"}}],"usage":{"prompt_tokens":12,"completion_tokens":4}}`))
			return
		}
		_, _ = w.Write([]byte(`upstream down`))
	}))
	defer srv.Close()

	svc := &Service{Pool: pool, LocalModelURL: srv.URL, HTTPClient: srv.Client()}
	suite, err := svc.CreateSuite(ctx, wsID, userID, CreateSuiteInput{
		Name:  "Local OpenAI Suite",
		Cases: []EvalCase{{Name: "Math", SystemPrompt: "Be concise.", Prompt: "6*7?", Assertions: []Assertion{{Kind: AssertContains, Value: "42"}}}},
	})
	if err != nil {
		t.Fatal(err)
	}
	if d, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{Harness: "local", Model: "qwen"}); err != nil || d.Run.Summary.PassedCases != 1 || d.Run.Summary.TotalInputTokens != 12 || d.Run.Summary.TotalOutputTokens != 4 {
		t.Fatalf("unexpected local eval run: err=%v summary=%+v", err, d.Run.Summary)
	}
	status = http.StatusBadGateway
	if f, err := svc.ExecuteRun(ctx, wsID, userID, suite.ID, RunInput{Harness: "local", Model: "qwen"}); err != nil || f.Run.Summary.PassedCases != 0 || len(f.CaseResults) != 1 || f.CaseResults[0].ErrorText == "" {
		t.Fatalf("expected recorded case error on HTTP 502: err=%v detail=%+v", err, f)
	}
}
