package runner_test

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

// A persona with suggest_followups enabled receives the followups guidance in
// AGENTS.md; turning the toggle off omits it on the very next turn.
func TestChatFollowupPromptGuidanceRespectsPersonaToggle(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")
	if err := e.setOverride(agentdef.Override{Harness: agentdef.HarnessClaudeCode, Model: "opus-5.5"}); err != nil {
		t.Fatal(err)
	}
	pSvc := &personas.Service{Pool: e.pool}
	owner := personas.Owner{WorkspaceID: e.ws, UserID: e.me.ID}

	p, err := pSvc.Create(e.ctx, owner, personas.NewInput{Name: "Guide"})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{Title: "Followups", PersonaID: &p.ID})
	if err != nil {
		t.Fatal(err)
	}
	e.say(chat.ID, "hello")
	wsDir := e.runner.Backend.WorkspaceDir(e.chatRun(chat.ID).ID.String())
	md, err := os.ReadFile(filepath.Join(wsDir, "AGENTS.md"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(md), "## Suggested follow-up prompts") {
		t.Fatalf("expected follow-up prompt guidance when enabled:\n%s", string(md))
	}

	off := false
	if _, err := pSvc.Update(e.ctx, owner, p.ID, personas.Patch{Revision: p.Revision, SuggestFollowups: &off}); err != nil {
		t.Fatal(err)
	}
	e.say(chat.ID, "hello again")
	md, err = os.ReadFile(filepath.Join(wsDir, "AGENTS.md"))
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(md), "## Suggested follow-up prompts") {
		t.Fatalf("expected follow-up prompt guidance omitted when disabled:\n%s", string(md))
	}
}
