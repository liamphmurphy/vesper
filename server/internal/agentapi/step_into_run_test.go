package agentapi

import (
	"context"
	"encoding/json"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestSyncWorkspaceEditsTool(t *testing.T) {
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
		Harness:      "claude-code",
		Model:        "opus",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Fix race",
		CreatedBy:   me.ID,
		AgentID:     ags[0].ID,
		Harness:     "claude-code",
		Model:       "opus",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	caller := agents.Caller{Agent: ags[0], RunID: &runRow.ID}
	deps := Deps{Q: q}

	// Without a dev session row, returns clean empty state.
	raw, err := syncWorkspaceEditsTool(ctx, deps, caller, Empty{})
	if err != nil {
		t.Fatal(err)
	}
	m := raw.(map[string]any)
	if m["attached"] != false || m["state"] != "stopped" {
		t.Fatalf("initial sync_workspace_edits = %+v", m)
	}

	// After a Step Into Run hand-back, returns checkpoint SHA, edited files, and unified diff.
	filesJSON, _ := json.Marshal([]runs.DevSessionEditedFile{
		{Path: "server/internal/runner/microvm_pool.go", Additions: 4, Deletions: 1, Status: "modified"},
	})
	diff := "--- a/microvm_pool.go\n+++ b/microvm_pool.go\n+vm.leaseOwner = \"\"\n"
	if _, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
		ChatID: chat.ID, WorkspaceID: me.WorkspaceID, UserID: me.ID, RunID: &runRow.ID,
		RepoUrl: "https://github.com/liamphmurphy/vesper.git", RepoDir: ".", Branch: "fix/race",
		State: "stopped", ActionPayload: []byte("{}"),
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := q.UpdateChatDevSessionState(ctx, store.UpdateChatDevSessionStateParams{
		ChatID: chat.ID, State: "stopped", BaseSha: "8f31c2a", Branch: "fix/race",
		IncCheckpoint: true, EditedFiles: filesJSON, LastHandoffDiff: &diff, MarkHandoff: true,
	}); err != nil {
		t.Fatal(err)
	}

	raw2, err := syncWorkspaceEditsTool(ctx, deps, caller, Empty{})
	if err != nil {
		t.Fatal(err)
	}
	m2 := raw2.(map[string]any)
	if m2["base_sha"] != "8f31c2a" || m2["diff"] != diff {
		t.Fatalf("after handback sync_workspace_edits = %+v", m2)
	}
	edited := m2["edited_files"].([]runs.DevSessionEditedFile)
	if len(edited) != 1 || edited[0].Path != "server/internal/runner/microvm_pool.go" {
		t.Fatalf("edited_files = %+v", edited)
	}
}
