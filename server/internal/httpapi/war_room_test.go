package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

func TestWarRoomHTTPQueuesForRunnerAndPersistsModels(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	pSvc := &personas.Service{Pool: e.pool}
	owner := personas.Owner{WorkspaceID: e.me.WorkspaceID, UserID: e.me.ID}
	c1, i1 := "#6366f1", "Focus on shipping cleanly."
	rec1, err := pSvc.Create(ctx, owner, personas.NewInput{Name: "Judy", Color: &c1, Instructions: &i1})
	if err != nil {
		t.Fatalf("seed persona 1: %v", err)
	}
	c2, i2 := "#f59e0b", "Stress-test failure modes."
	rec2, err := pSvc.Create(ctx, owner, personas.NewInput{Name: "Tech Lead", Color: &c2, Instructions: &i2})
	if err != nil {
		t.Fatalf("seed persona 2: %v", err)
	}

	var buf bytes.Buffer
	_ = json.NewEncoder(&buf).Encode(map[string]any{
		"title":         "Migrate job queue from Postgres to NATS JetStream?",
		"prompt":        "Should we migrate our Postgres job queue to NATS JetStream?",
		"default_model": "claude_code:claude-sonnet-4-6",
		"persona_models": map[string]string{
			rec2.ID.String(): "codex:gpt-5.4",
		},
		"persona_ids": []string{rec1.ID.String(), rec2.ID.String()},
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, e.srv.URL+"/api/v1/war-room/sessions", &buf)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusCreated {
		t.Fatalf("POST /war-room/sessions = %d, want 201", resp.StatusCode)
	}
	var detail warroom.SessionDetail
	if err := json.NewDecoder(resp.Body).Decode(&detail); err != nil {
		t.Fatalf("decode: %v", err)
	}
	// Production path (WarRoomRunner == nil) MUST queue for vesper runner, never silently run the offline stub.
	if detail.Session.Status != warroom.StatusQueued {
		t.Fatalf("status = %q, want %q", detail.Session.Status, warroom.StatusQueued)
	}
	if len(detail.BlindEntries) != 0 || len(detail.RedTeamEntries) != 0 {
		t.Fatalf("expected 0 entries while queued, got %d blind / %d red_team", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
	if detail.Session.DefaultModel != "claude_code:claude-sonnet-4-6" {
		t.Fatalf("default_model = %q, want claude_code:claude-sonnet-4-6", detail.Session.DefaultModel)
	}
	modelsByID := map[uuid.UUID]string{}
	for _, p := range detail.Personas {
		modelsByID[p.ID] = p.Model
	}
	if modelsByID[rec1.ID] != "claude_code:claude-sonnet-4-6" {
		t.Fatalf("persona 1 model = %q, want session default claude_code:claude-sonnet-4-6", modelsByID[rec1.ID])
	}
	if modelsByID[rec2.ID] != "codex:gpt-5.4" {
		t.Fatalf("persona 2 model = %q, want override codex:gpt-5.4", modelsByID[rec2.ID])
	}
}

func TestWarRoomHTTPAndMCPEndToEnd(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, func(s *Server) {
		s.WarRoomRunner = warroom.DefaultPersonaRunner
	})
	ctx := t.Context()

	// Seed two distinct personas for the local user via personas.Service.
	pSvc := &personas.Service{Pool: e.pool}
	owner := personas.Owner{WorkspaceID: e.me.WorkspaceID, UserID: e.me.ID}
	c1, i1 := "#6366f1", "Focus on shipping cleanly with minimal blast radius."
	rec1, err := pSvc.Create(ctx, owner, personas.NewInput{Name: "Judy", Color: &c1, Instructions: &i1})
	if err != nil {
		t.Fatalf("seed persona 1: %v", err)
	}
	c2, i2 := "#f59e0b", "Stress-test failure modes, migrations, and operational complexity."
	rec2, err := pSvc.Create(ctx, owner, personas.NewInput{Name: "Tech Lead", Color: &c2, Instructions: &i2})
	if err != nil {
		t.Fatalf("seed persona 2: %v", err)
	}
	p1, p2 := rec1.ID, rec2.ID

	reqJSON := func(method, path string, body any) (int, []byte) {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			if err := json.NewEncoder(&buf).Encode(body); err != nil {
				t.Fatal(err)
			}
		}
		req, err := http.NewRequestWithContext(ctx, method, e.srv.URL+path, &buf)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		var out bytes.Buffer
		_, _ = out.ReadFrom(resp.Body)
		return resp.StatusCode, out.Bytes()
	}

	// 1. Create + auto-run a Blind War Room session over HTTP.
	code, raw := reqJSON(http.MethodPost, "/api/v1/war-room/sessions", map[string]any{
		"title":           "Adopt Postgres logical replication vs CDC sidecar",
		"prompt":          "Should we stream analytics via logical replication slots or a lightweight outbox table?",
		"context_summary": "Single Postgres 17 instance, 500 writes/sec, small ops footprint.",
		"persona_ids":     []string{p1.String(), p2.String()},
	})
	if code != http.StatusCreated {
		t.Fatalf("POST /war-room/sessions = %d: %s", code, raw)
	}
	var detail warroom.SessionDetail
	if err := json.Unmarshal(raw, &detail); err != nil {
		t.Fatalf("decode session detail: %v", err)
	}
	if detail.Session.Status != warroom.StatusReady {
		t.Fatalf("status = %q, want ready", detail.Session.Status)
	}
	if len(detail.BlindEntries) != 2 || len(detail.RedTeamEntries) != 2 {
		t.Fatalf("entries = (%d blind, %d red_team), want (2, 2)", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
	if detail.Session.Synthesis == nil || detail.Session.Synthesis.RecommendedBet == "" {
		t.Fatalf("expected structured synthesis")
	}

	// 2. Commit decision -> creates Knowledge page under Decisions/ + Calendar Reminder.
	code, raw = reqJSON(http.MethodPost, "/api/v1/war-room/sessions/"+detail.Session.ID.String()+"/commit", map[string]any{
		"title":                "Use transactional outbox table for analytics",
		"decision_summary":     "Avoid replication slot WAL retention risk at current write volume.",
		"chosen_option":        "Transactional outbox table with polled worker",
		"confidence_pct":       80,
		"kill_criteria":        "Revisit if write throughput exceeds 5k/sec or outbox lag > 30s.",
		"dissent_summary":      "Tech Lead flagged extra table write amplification.",
		"review_interval_days": 30,
	})
	if code != http.StatusCreated {
		t.Fatalf("POST commit = %d: %s", code, raw)
	}
	var decision warroom.DecisionEntry
	if err := json.Unmarshal(raw, &decision); err != nil {
		t.Fatalf("decode decision: %v", err)
	}
	if !strings.HasPrefix(decision.KnowledgePath, "Decisions/") {
		t.Fatalf("knowledge_path = %q, want Decisions/ prefix", decision.KnowledgePath)
	}
	if decision.ReminderID == nil {
		t.Fatalf("expected linked reminder_id")
	}

	// 3. Record outcome & verify Brier score calibration endpoint.
	code, raw = reqJSON(http.MethodPost, "/api/v1/war-room/decisions/"+decision.ID.String()+"/outcome", map[string]any{
		"outcome":               "succeeded",
		"outcome_notes":         "Zero WAL incidents and <200ms end-to-end lag.",
		"prescient_persona_ids": []string{p1.String()},
	})
	if code != http.StatusOK {
		t.Fatalf("POST outcome = %d: %s", code, raw)
	}

	code, raw = reqJSON(http.MethodGet, "/api/v1/war-room/calibration", nil)
	if code != http.StatusOK {
		t.Fatalf("GET calibration = %d: %s", code, raw)
	}
	var stats warroom.CalibrationStats
	if err := json.Unmarshal(raw, &stats); err != nil {
		t.Fatalf("decode calibration: %v", err)
	}
	if stats.ReviewedCount != 1 || stats.BrierScore == nil {
		t.Fatalf("unexpected calibration stats: %+v", stats)
	}
	// (0.80 - 1.0)^2 = 0.04
	if *stats.BrierScore < 0.039 || *stats.BrierScore > 0.041 {
		t.Fatalf("brier_score = %v, want 0.04", *stats.BrierScore)
	}

	// 4. Verify Persona MCP tools end-to-end via chat run token.
	chatID := uuid.MustParse(e.newChat(nil)["id"].(string))
	agentToken := e.canvasToken(chatID)
	code, out := e.tool(agentToken, "start_war_room", map[string]any{
		"title":         "MCP launched War Room",
		"prompt":        "Monorepo vs polyrepo for shared Swift & Go protocol types?",
		"persona_names": []string{"Judy", "Tech Lead"},
	})
	if code != http.StatusOK {
		t.Fatalf("MCP start_war_room = %d: %v", code, out)
	}
	sid, _ := out["session_id"].(string)
	if sid == "" {
		t.Fatalf("MCP start_war_room missing session_id: %v", out)
	}

	code, out = e.tool(agentToken, "get_war_room_synthesis", map[string]any{"session_id": sid})
	if code != http.StatusOK {
		t.Fatalf("MCP get_war_room_synthesis = %d: %v", code, out)
	}

	code, out = e.tool(agentToken, "list_due_decision_reviews", map[string]any{"include_all": true})
	if code != http.StatusOK {
		t.Fatalf("MCP list_due_decision_reviews = %d: %v", code, out)
	}
}
