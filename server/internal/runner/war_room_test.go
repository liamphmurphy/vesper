package runner_test

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

func TestRunnerWarRoomExecutesRealModelAndNeverFallsBack(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.runner.Cfg.RequireHarnessKey = true

	var (
		mu       sync.Mutex
		requests []string
	)
	mockLLM := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		var req struct {
			Model    string `json:"model"`
			Messages []struct {
				Role    string `json:"role"`
				Content string `json:"content"`
			} `json:"messages"`
		}
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		var sys, user string
		for _, m := range req.Messages {
			if m.Role == "system" {
				sys = m.Content
			} else if m.Role == "user" {
				user = m.Content
			}
		}
		mu.Lock()
		requests = append(requests, user)
		mu.Unlock()

		var payload map[string]any
		switch {
		case strings.Contains(user, "Phase: blind"):
			persona := "Alpha"
			if strings.Contains(sys, "Beta") {
				persona = "Beta"
			}
			payload = map[string]any{
				"stance":         fmt.Sprintf("%s recommends keeping Postgres LISTEN/NOTIFY + SKIP LOCKED", persona),
				"confidence_pct": 78,
				"summary":        fmt.Sprintf("%s evaluated Postgres vs NATS JetStream for this workload.", persona),
				"body_markdown":  fmt.Sprintf("### %s Analysis\nKeep Postgres for now.", persona),
				"assumptions":    []string{"Queue volume stays under 2k jobs/sec"},
				"risks":          []string{"Table bloat if vacuum lags"},
			}
		case strings.Contains(user, "Phase: red_team"):
			target := "Beta"
			if strings.Contains(sys, "Beta") {
				target = "Alpha"
			}
			payload = map[string]any{
				"target_persona": target,
				"stance":         fmt.Sprintf("Challenges %s on vacuum lag under bursty retries", target),
				"confidence_pct": 72,
				"summary":        "Bursty dead-letter retries could spike Postgres autovacuum.",
				"body_markdown":  "### Red-Team\nCheck vacuum freeze age.",
				"assumptions":    []string{"Retry storms remain bounded"},
				"risks":          []string{"Autovacuum starvation during traffic spike"},
			}
		default: // synthesize
			payload = map[string]any{
				"stance":         "Stay on Postgres with SKIP LOCKED and revisit NATS JetStream only above 2k jobs/sec",
				"confidence_pct": 75,
				"summary":        "Both panelists converged on avoiding NATS operational overhead at current scale.",
				"body_markdown":  "Stay on Postgres until throughput thresholds are breached.",
				"consensus_points": []string{
					"Postgres SKIP LOCKED handles current throughput without a second stateful cluster",
				},
				"tradeoff_matrix": []map[string]any{
					{
						"option":         "Stay on Postgres SKIP LOCKED",
						"upside":         "Zero extra infra and transactional enqueue",
						"downside":       "Vacuum tuning needed under heavy retry bursts",
						"reversible":     true,
						"time_to_signal": "2 weeks",
					},
				},
				"suggested_kill_criteria": []string{
					"Migrate to NATS JetStream if sustained queue throughput exceeds 2,000 jobs/sec or p99 claim latency exceeds 250ms",
				},
			}
		}

		replyBytes, _ := json.Marshal(payload)
		w.Header().Set("Content-Type", "text/event-stream; charset=utf-8")
		chunk1, _ := json.Marshal(map[string]any{
			"id": "chatcmpl-wr", "object": "chat.completion.chunk", "model": req.Model,
			"choices": []map[string]any{{"index": 0, "delta": map[string]any{"role": "assistant", "content": string(replyBytes)}}},
		})
		chunk2, _ := json.Marshal(map[string]any{
			"id": "chatcmpl-wr", "object": "chat.completion.chunk", "model": req.Model,
			"choices": []map[string]any{{"index": 0, "delta": map[string]any{}, "finish_reason": "stop"}},
		})
		fmt.Fprintf(w, "data: %s\n\ndata: %s\n\ndata: [DONE]\n\n", chunk1, chunk2)
	}))
	defer mockLLM.Close()

	enabled := true
	lmSvc := &localmodel.Service{Pool: e.pool}
	if _, err := lmSvc.UpsertProvider(e.ctx, e.ws, localmodel.UpsertProviderInput{
		Name:         "Mock Local",
		Kind:         localmodel.KindOpenAICompat,
		BaseURL:      mockLLM.URL + "/v1",
		DefaultModel: "qwen-test",
		Enabled:      &enabled,
	}); err != nil {
		t.Fatalf("UpsertProvider: %v", err)
	}

	svc := &warroom.Service{Pool: e.pool}
	sess, err := svc.CreateSession(e.ctx, e.ws, e.me.ID, warroom.CreateSessionInput{
		Title:        "Migrate job queue from Postgres to NATS JetStream?",
		Prompt:       "Should we migrate our job queue from Postgres to NATS JetStream?",
		DefaultModel: "local:qwen-test",
		EphemeralPersonas: []warroom.EphemeralPersonaInput{
			{Name: "Alpha", Role: "Staff Architect", Instructions: "Focus on simplicity."},
			{Name: "Beta", Role: "SRE", Instructions: "Focus on tail latency and failure modes."},
		},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}
	if _, err := svc.EnqueueDeliberation(e.ctx, e.ws, e.me.ID, sess.ID, warroom.PhaseAll); err != nil {
		t.Fatalf("EnqueueDeliberation: %v", err)
	}

	e.runner.Tick(e.ctx)
	e.runner.Wait()

	detail, err := svc.GetSession(e.ctx, e.ws, e.me.ID, sess.ID)
	if err != nil {
		t.Fatalf("GetSession: %v", err)
	}
	if detail.Session.Status != warroom.StatusReady {
		t.Fatalf("status = %q (error=%q), want ready", detail.Session.Status, detail.Session.ErrorMessage)
	}
	if len(detail.BlindEntries) != 2 || len(detail.RedTeamEntries) != 2 {
		t.Fatalf("entries = (%d blind, %d red_team), want (2, 2)", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
	for _, entry := range append(detail.BlindEntries, detail.RedTeamEntries...) {
		if entry.ModelUsed != "local:qwen-test" {
			t.Fatalf("entry %s model_used = %q, want local:qwen-test", entry.PersonaName, entry.ModelUsed)
		}
	}
	if detail.Session.Synthesis == nil {
		t.Fatalf("expected synthesis")
	}
	if !strings.Contains(detail.Session.Synthesis.RecommendedBet, "SKIP LOCKED") {
		t.Fatalf("synthesis recommended_bet = %q, expected real LLM synthesis", detail.Session.Synthesis.RecommendedBet)
	}
	if len(detail.Session.Synthesis.ConsensusPoints) != 1 || !strings.Contains(detail.Session.Synthesis.ConsensusPoints[0], "SKIP LOCKED") {
		t.Fatalf("expected LLM consensus_points, got %+v", detail.Session.Synthesis.ConsensusPoints)
	}
	// 2 blind + 2 red_team + 1 synthesize = 5 real LLM calls.
	mu.Lock()
	gotReqs := len(requests)
	mu.Unlock()
	if gotReqs != 5 {
		t.Fatalf("LLM request count = %d, want 5", gotReqs)
	}
}

func TestRunnerWarRoomFailsVisiblyWhenNoHarnessConfigured(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.runner.Cfg.RequireHarnessKey = true

	svc := &warroom.Service{Pool: e.pool}
	sess, err := svc.CreateSession(e.ctx, e.ws, e.me.ID, warroom.CreateSessionInput{
		Title:  "Unconfigured harness test",
		Prompt: "Should fail visibly instead of returning stub output.",
		EphemeralPersonas: []warroom.EphemeralPersonaInput{
			{ID: ptrUUID(uuid.New()), Name: "Alpha", Role: "Architect"},
			{ID: ptrUUID(uuid.New()), Name: "Beta", Role: "Security"},
		},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}
	if _, err := svc.EnqueueDeliberation(e.ctx, e.ws, e.me.ID, sess.ID, warroom.PhaseAll); err != nil {
		t.Fatalf("EnqueueDeliberation: %v", err)
	}

	e.runner.Tick(e.ctx)
	e.runner.Wait()

	detail, err := svc.GetSession(e.ctx, e.ws, e.me.ID, sess.ID)
	if err != nil {
		t.Fatalf("GetSession: %v", err)
	}
	if detail.Session.Status != warroom.StatusFailed {
		t.Fatalf("status = %q, want failed", detail.Session.Status)
	}
	if !strings.Contains(detail.Session.ErrorMessage, "no harness configured") {
		t.Fatalf("error_message = %q, expected actionable no-harness message", detail.Session.ErrorMessage)
	}
	if len(detail.BlindEntries) != 0 || len(detail.RedTeamEntries) != 0 {
		t.Fatalf("expected 0 entries on failure, got %d blind / %d red_team", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
}

func ptrUUID(id uuid.UUID) *uuid.UUID { return &id }
