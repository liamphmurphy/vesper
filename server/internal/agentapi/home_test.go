package agentapi

import (
	"context"
	"encoding/json"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/home"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestHomeFeedMCPToolsRoundTrip(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("local user: %v", err)
	}
	agentList, err := q.ListAgents(ctx, u.WorkspaceID)
	if err != nil || len(agentList) == 0 {
		t.Fatalf("list agents: %v (n=%d)", err, len(agentList))
	}
	agent := agentList[0]

	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  u.WorkspaceID,
		AgentID:      agent.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "claude-code",
		Model:        "opus",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatalf("CreateRun: %v", err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: u.WorkspaceID,
		Title:       "Home test chat",
		CreatedBy:   u.ID,
		AgentID:     agent.ID,
		Harness:     "claude-code",
		Model:       "opus",
	})
	if err != nil {
		t.Fatalf("CreateChatSession: %v", err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1, state = 'running' WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatalf("bind current_run_id: %v", err)
	}

	d := Deps{
		Q:    q,
		Home: &home.Service{Pool: pool, Q: q},
	}
	caller := agents.Caller{
		Agent: agent,
		RunID: &runRow.ID,
	}

	// Post a Home card via MCP tool
	res, err := ByName["post_home_card"].call(ctx, d, caller, json.RawMessage(`{
		"source_id": "morning-brief",
		"category": "personal",
		"kind": "list",
		"title": "Morning Digest",
		"items": [{"label": "1 due decision review"}],
		"accent": "teal",
		"ttl_hours": 8
	}`))
	if err != nil {
		t.Fatalf("post_home_card: %v", err)
	}
	posted := res.(map[string]any)["card"].(home.Card)
	if posted.Title != "Morning Digest" || posted.Source != "persona" || posted.ExpiresAt == nil {
		t.Fatalf("unexpected posted card: %+v", posted)
	}

	// List Home feed via read-only MCP tool
	listed, err := ByName["list_home_feed"].call(ctx, d, caller, json.RawMessage(`{"lens":"personal"}`))
	if err != nil {
		t.Fatalf("list_home_feed: %v", err)
	}
	cards := listed.(map[string]any)["cards"].([]home.Card)
	if len(cards) != 1 || cards[0].ID != posted.ID {
		t.Fatalf("expected 1 listed card, got %+v", cards)
	}

	// Dismiss via MCP tool
	if _, err := ByName["dismiss_home_card"].call(ctx, d, caller, json.RawMessage(`{"id":"`+posted.ID+`"}`)); err != nil {
		t.Fatalf("dismiss_home_card: %v", err)
	}
	listedAfter, err := ByName["list_home_feed"].call(ctx, d, caller, json.RawMessage(`{"lens":"all"}`))
	if err != nil {
		t.Fatalf("list_home_feed after dismiss: %v", err)
	}
	if got := listedAfter.(map[string]any)["cards"].([]home.Card); len(got) != 0 {
		t.Fatalf("expected 0 cards after dismiss, got %+v", got)
	}
}
