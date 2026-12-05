package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

// Work-mode MCP tools (including reply_to_run) were removed from chat runs
// (commit ef4e2968), so a chat token invoking reply_to_run must be refused by
// the chat allowlist.
func TestReplyToRunRefusedInChats(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := context.Background()
	ws := e.me.WorkspaceID
	id := e.newChat(nil)["id"].(string)
	atlas, err := e.q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "atlas"})
	if err != nil {
		t.Fatal(err)
	}
	ticket, err := (&tracker.Service{Pool: e.pool}).Create(ctx, ws, tracker.UserActor(e.me.ID), tracker.NewTicket{ProjectKey: "MOB", Title: "Round payouts half-even", AssigneeAgentID: &atlas.ID})
	if err != nil {
		t.Fatal(err)
	}
	runID := e.want("POST", "/chats/"+id+"/runs", map[string]any{"ticket": ticket.Key}, http.StatusCreated)["run_id"].(string)

	if _, err := e.pool.Exec(ctx, `UPDATE runs SET state = 'waiting', wait_reason = 'human_reply' WHERE id = $1`, runID); err != nil {
		t.Fatal(err)
	}
	if err := tracker.Record(ctx, e.q, ws, ticket.ID, nil, tracker.AgentActor(atlas.ID), runs.VerbWaitingForHuman, map[string]any{"run_id": runID, "reason": "Half-even or half-up?"}, nil); err != nil {
		t.Fatal(err)
	}
	if err := runs.AdvanceChatTicketRuns(ctx, e.pool); err != nil {
		t.Fatal(err)
	}
	chat, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: uuid.MustParse(id), WorkspaceID: ws})
	if err != nil || chat.CurrentRunID == nil {
		t.Fatalf("follow-up turn: %+v, %v", chat.CurrentRunID, err)
	}
	token, _, err := agents.IssueToken(ctx, e.q, chat.AgentID, "run", "chat", chat.CurrentRunID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}

	raw, _ := json.Marshal(map[string]any{"ticket": strings.ToLower(ticket.Key), "answer": "Half-even, like the ledger."})
	req, _ := http.NewRequest("POST", e.srv.URL+"/api/v1/agent/tools/reply_to_run", bytes.NewReader(raw))
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Content-Type", "application/json")
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	var out map[string]any
	_ = json.NewDecoder(res.Body).Decode(&out)
	if res.StatusCode != http.StatusConflict || !strings.Contains(fmt.Sprint(out["message"]), "reply_to_run isn't available in chats") {
		t.Fatalf("chat reply_to_run = %d %v, want 409 reply_to_run isn't available in chats", res.StatusCode, out)
	}
}
