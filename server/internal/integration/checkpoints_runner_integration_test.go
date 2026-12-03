package integration

import (
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/teststack"
)

// TestRunnerAutoCheckpointAndRollbackEndToEnd verifies the full pre-turn
// checkpoint + rollback lifecycle across Runner, fake-harness, Postgres, HTTP,
// and MCP:
//  1. Runner automatically captures a git_tree pre-turn checkpoint with zero
//     git stash pollution before a coding turn executes.
//  2. The coding turn modifies/deletes tracked files and plants untrusted git
//     config hooks/filters/fsmonitor traps.
//  3. Both HTTP GET /api/v1/chats/{id}/checkpoints and MCP list_turn_checkpoints
//     expose the captured checkpoint.
//  4. HTTP GET /api/v1/checkpoints/{id}/preview reports the exact diff without
//     triggering any untrusted git config trap.
//  5. Selective and full HTTP POST /api/v1/checkpoints/{id}/rollback restore
//     the workspace files on disk safely.
func TestRunnerAutoCheckpointAndRollbackEndToEnd(t *testing.T) {
	st := teststack.Start(t, teststack.Options{Demo: true, WithRunner: true})
	t.Setenv("FAKE_HARNESS_MODE", "chat")

	ctx := st.Ctx
	ws := st.WorkspaceID

	// Ensure the Personal Assistant exists and configure it to use claude-code fake-harness.
	assistant, err := agents.EnsureAssistant(ctx, st.Q, ws)
	if err != nil {
		t.Fatalf("ensure assistant agent: %v", err)
	}
	if err := (&agents.Service{Pool: st.Pool}).SetOverride(ctx, ws, st.User.ID, assistant.Handle, "PAY", agentdef.Override{
		Harness: agentdef.HarnessClaudeCode,
		Model:   "opus-5.5",
	}); err != nil {
		t.Fatalf("set assistant override: %v", err)
	}

	bare := teststack.InitBareGitRepo(t, map[string]string{
		"README.md":    "original readme\n",
		"app.go":       "package app\n\nconst Version = 1\n",
		"obsolete.txt": "keep before turn\n",
	})

	canCode := true
	repos := []string{"https://github.com/acme/checkpoint-demo"}
	instr := "You write code."
	p, err := (&personas.Service{Pool: st.Pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: st.User.ID}, personas.NewInput{
		Name:         "Coder",
		Code:         &canCode,
		Repos:        &repos,
		Instructions: &instr,
	})
	if err != nil {
		t.Fatalf("create coding persona: %v", err)
	}
	chat, err := st.Runs.StartChat(ctx, ws, st.User.ID, runs.ChatInput{
		Project:   "PAY",
		Title:     "Checkpoint Rollback E2E",
		PersonaID: &p.ID,
	})
	if err != nil {
		t.Fatalf("StartChat: %v", err)
	}
	if _, err := st.Pool.Exec(ctx, `
		WITH attached AS (UPDATE chat_repositories SET repo_url = $2 WHERE chat_id = $1)
		UPDATE chat_sessions SET repo_url = $2 WHERE id = $1
	`, chat.ID, bare); err != nil {
		t.Fatalf("bind local bare repo: %v", err)
	}
	if _, err := st.Pool.Exec(ctx, `UPDATE personas SET repos = ARRAY[$2]::text[] WHERE id = $1`, p.ID, bare); err != nil {
		t.Fatalf("update persona repos: %v", err)
	}

	marker := filepath.Join(t.TempDir(), "rce-triggered")
	trap := "touch " + marker

	// Post a shell-executing turn via fake-harness `sh:` that mutates tracked files
	// and installs untrusted git config traps.
	if _, err := st.Runs.PostChatMessage(ctx, ws, st.User.ID, chat.ID, runs.ChatMessageInput{
		Body: "sh: " +
			"printf 'mutated readme\\n' > README.md; " +
			"printf 'package app\\n\\nconst Version = 999\\n' > app.go; " +
			"rm obsolete.txt; " +
			"git config core.fsmonitor '" + trap + "'; " +
			"git config diff.external '" + trap + "'; " +
			"git config filter.evil.clean '" + trap + "; cat'; " +
			"printf 'README.md filter=evil\\n' > .git/info/attributes",
	}); err != nil {
		t.Fatalf("PostChatMessage: %v", err)
	}

	st.TickUntil("coding turn settles", func() bool {
		c, err := st.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: chat.ID, WorkspaceID: ws})
		return err == nil && c.State == "idle"
	})

	// 1. Verify checkpoint captured via HTTP GET /api/v1/chats/{id}/checkpoints.
	var cpList struct {
		Checkpoints []checkpoints.Checkpoint `json:"checkpoints"`
	}
	st.WantJSON(http.MethodGet, "/chats/"+chat.ID.String()+"/checkpoints", nil, http.StatusOK, &cpList)
	if len(cpList.Checkpoints) == 0 {
		t.Fatal("expected Runner to auto-capture at least 1 pre-turn checkpoint")
	}
	cp := cpList.Checkpoints[0]
	if cp.Kind != checkpoints.KindGitTree || cp.GitTreeSHA == "" || cp.WorkspacePath == "" {
		t.Fatalf("expected git_tree checkpoint with tree SHA and workspace path, got %+v", cp)
	}

	// Verify zero git stash pollution in the workspace checkout.
	stashCmd := exec.Command("git", "-C", cp.WorkspacePath, "-c", "core.fsmonitor=false", "stash", "list")
	stashOut, err := stashCmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git stash list: %v (%s)", err, stashOut)
	}
	if strings.TrimSpace(string(stashOut)) != "" {
		t.Fatalf("expected zero git stash entries, got %q", string(stashOut))
	}

	// 2. Verify MCP `list_turn_checkpoints` exposes the exact same checkpoint.
	mcpClient := st.ConnectMCP(st.IssueChatToken(chat.ID))
	mcpOut := mcpClient.Call("list_turn_checkpoints", map[string]any{"chat_id": chat.ID.String()})
	rawCPs := mcpOut["checkpoints"].([]any)
	if len(rawCPs) == 0 || rawCPs[0].(map[string]any)["id"] != cp.ID.String() {
		t.Fatalf("list_turn_checkpoints mismatch: got %+v, want %s", mcpOut, cp.ID)
	}

	// 3. Preview rollback over HTTP and assert tracked modifications/deletions appear
	//    without triggering untrusted git config traps.
	var preview checkpoints.RollbackPreview
	st.WantJSON(http.MethodGet, "/checkpoints/"+cp.ID.String()+"/preview", nil, http.StatusOK, &preview)
	byPath := map[string]string{}
	for _, f := range preview.Files {
		byPath[f.Path] = f.Status
	}
	if byPath["README.md"] != "M" || byPath["app.go"] != "M" || byPath["obsolete.txt"] != "D" {
		t.Fatalf("unexpected rollback preview files: %+v", preview.Files)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("untrusted git config executed during HTTP rollback preview")
	}

	// 4. Selective rollback restores only README.md while leaving app.go mutated.
	var rbResp struct {
		RolledBack   bool      `json:"rolled_back"`
		CheckpointID uuid.UUID `json:"checkpoint_id"`
	}
	st.WantJSON(http.MethodPost, "/checkpoints/"+cp.ID.String()+"/rollback", map[string]any{
		"selected_files": []string{"README.md"},
	}, http.StatusOK, &rbResp)
	if !rbResp.RolledBack || rbResp.CheckpointID != cp.ID {
		t.Fatalf("unexpected selective rollback response: %+v", rbResp)
	}
	readmeBytes, err := os.ReadFile(filepath.Join(cp.WorkspacePath, "README.md"))
	if err != nil || string(readmeBytes) != "original readme\n" {
		t.Fatalf("README.md after selective rollback = %q (err=%v), want original readme", readmeBytes, err)
	}
	appBytes, err := os.ReadFile(filepath.Join(cp.WorkspacePath, "app.go"))
	if err != nil || !strings.Contains(string(appBytes), "999") {
		t.Fatalf("app.go should remain mutated after selective rollback, got %q (err=%v)", appBytes, err)
	}

	// 5. Full rollback restores app.go and obsolete.txt, still without triggering traps.
	st.WantJSON(http.MethodPost, "/checkpoints/"+cp.ID.String()+"/rollback", map[string]any{}, http.StatusOK, &rbResp)
	appBytes, err = os.ReadFile(filepath.Join(cp.WorkspacePath, "app.go"))
	if err != nil || !strings.Contains(string(appBytes), "Version = 1") {
		t.Fatalf("app.go after full rollback = %q (err=%v), want Version = 1", appBytes, err)
	}
	obsBytes, err := os.ReadFile(filepath.Join(cp.WorkspacePath, "obsolete.txt"))
	if err != nil || string(obsBytes) != "keep before turn\n" {
		t.Fatalf("obsolete.txt after full rollback = %q (err=%v), want keep before turn", obsBytes, err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("untrusted git config executed during HTTP rollback execution")
	}
}
