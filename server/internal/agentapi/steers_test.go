package agentapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestSteersClaimEndpointAndMCPPiggyback(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}
	ags := []store.Agent{ag}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ags[0].ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "antigravity",
		Model:        "gemini-3.8-flash",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Steer hook test",
		CreatedBy:   me.ID,
		AgentID:     ags[0].ID,
		Harness:     "antigravity",
		Model:       "gemini-3.8-flash",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET state = 'running', current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	runsSvc := &runs.Service{Pool: pool}
	deps := Deps{Q: q, Runs: runsSvc}

	// Mint a run-scoped agent token for REST /api/v1/agent/steers/claim.
	exp := time.Now().Add(time.Hour)
	rawTok, _, err := agents.IssueToken(ctx, q, ags[0].ID, agents.TokenKindRun, "steer-test", &runRow.ID, nil, &exp)
	if err != nil {
		t.Fatal(err)
	}

	// Queue a line-anchored steer.
	steer, _, err := runsSvc.SteerChatAnchored(ctx, me.WorkspaceID, me.ID, chat.ID, "Keep this lock short", &runs.SteerAnchor{
		FilePath:   "server/internal/runner/process.go",
		LineNumber: 280,
	})
	if err != nil {
		t.Fatal(err)
	}

	handler := RESTHandler(deps)

	// Subagent header must never claim parent steers.
	req := httptest.NewRequest(http.MethodPost, "/api/v1/agent/steers/claim", bytes.NewReader([]byte(`{}`)))
	req.Header.Set("Authorization", "Bearer "+rawTok)
	req.Header.Set("X-Vesper-Subagent-Job", "sub-job-1")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("subagent steer claim status=%d body=%s", rec.Code, rec.Body.String())
	}
	var subResp struct {
		Combined string `json:"combined"`
	}
	_ = json.Unmarshal(rec.Body.Bytes(), &subResp)
	if subResp.Combined != "" {
		t.Fatalf("subagent claimed parent steer: %q", subResp.Combined)
	}

	// Real parent hook claim drains the steer and emits a chat_steered event.
	req = httptest.NewRequest(http.MethodPost, "/api/v1/agent/steers/claim", bytes.NewReader([]byte(`{}`)))
	req.Header.Set("Authorization", "Bearer "+rawTok)
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("steer claim status=%d body=%s", rec.Code, rec.Body.String())
	}
	var claimResp struct {
		Steers   []runs.ClaimedSteer `json:"steers"`
		Combined string              `json:"combined"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &claimResp); err != nil {
		t.Fatal(err)
	}
	if len(claimResp.Steers) != 1 || claimResp.Steers[0].ID != steer.ID || !strings.Contains(claimResp.Combined, "server/internal/runner/process.go:280") {
		t.Fatalf("unexpected claim response: %+v", claimResp)
	}

	// Second claim returns empty.
	req = httptest.NewRequest(http.MethodPost, "/api/v1/agent/steers/claim", bytes.NewReader([]byte(`{}`)))
	req.Header.Set("Authorization", "Bearer "+rawTok)
	rec = httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	var emptyResp struct {
		Combined string `json:"combined"`
	}
	_ = json.Unmarshal(rec.Body.Bytes(), &emptyResp)
	if emptyResp.Combined != "" {
		t.Fatalf("expected empty second claim, got %q", emptyResp.Combined)
	}

	// Universal MCP piggyback claims pending steers and wraps them in a notice.
	if _, _, err := runsSvc.SteerChat(ctx, me.WorkspaceID, me.ID, chat.ID, "Prefer table-driven tests"); err != nil {
		t.Fatal(err)
	}
	caller := agents.Caller{Agent: ags[0], RunID: &runRow.ID, Kind: agents.TokenKindRun}
	notice := claimMCPChatSteers(ctx, deps, caller)
	if !strings.Contains(notice, "<vesper_mid_turn_steer>") || !strings.Contains(notice, "Prefer table-driven tests") {
		t.Fatalf("MCP piggyback notice = %q", notice)
	}

	// Verify both chat_steered lifecycle events were recorded.
	evs, err := q.ListRunEvents(ctx, store.ListRunEventsParams{RunID: runRow.ID, Seq: 0})
	if err != nil {
		t.Fatal(err)
	}
	var channels []string
	for _, ev := range evs {
		if ev.Type == "lifecycle" {
			var p map[string]any
			if json.Unmarshal(ev.Payload, &p) == nil && p["state"] == "chat_steered" {
				if ch, _ := p["channel"].(string); ch != "" {
					channels = append(channels, ch)
				}
			}
		}
	}
	if strings.Join(channels, ",") != "hook,mcp" {
		t.Fatalf("chat_steered channels = %v, want [hook mcp]", channels)
	}
}
