package agentapi

import (
	"context"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/browserext"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestProjectElementsIncludesCheckedAndExpandedState(t *testing.T) {
	yes, no := true, false
	out := projectElements([]browserext.CoPilotElement{
		{ID: 1, Tag: "label", Role: "checkbox", Type: "checkbox", Label: "Requires Attunement", Checked: &yes},
		{ID: 2, Tag: "div", Role: "button", Label: "BASIC INFORMATION", Expanded: &no},
		{ID: 3, Tag: "button", Label: "Extra"},
	}, 2)
	if len(out) != 2 {
		t.Fatalf("len(out) = %d, want 2", len(out))
	}
	if out[0].Checked == nil || !*out[0].Checked {
		t.Fatalf("out[0].Checked = %v, want true", out[0].Checked)
	}
	if out[1].Expanded == nil || *out[1].Expanded {
		t.Fatalf("out[1].Expanded = %v, want false", out[1].Expanded)
	}
}

func TestClampCoPilotMaxElements(t *testing.T) {
	if got := clampCoPilotMaxElements(0); got != defaultCoPilotMaxElements {
		t.Fatalf("clampCoPilotMaxElements(0) = %d, want %d", got, defaultCoPilotMaxElements)
	}
	if got := clampCoPilotMaxElements(-5); got != defaultCoPilotMaxElements {
		t.Fatalf("clampCoPilotMaxElements(-5) = %d, want %d", got, defaultCoPilotMaxElements)
	}
	if got := clampCoPilotMaxElements(150); got != 150 {
		t.Fatalf("clampCoPilotMaxElements(150) = %d, want 150", got)
	}
	if got := clampCoPilotMaxElements(999); got != maxCoPilotElements {
		t.Fatalf("clampCoPilotMaxElements(999) = %d, want %d", got, maxCoPilotElements)
	}
}

func TestWaitForCoPilotCommandCancelsStaleCommandsOnTimeoutAndCancel(t *testing.T) {
	pool := testdb.New(t)
	q := store.New(pool)
	ctx := context.Background()

	var wsID, userID, agentID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (name, slug) VALUES ('Test', 'test-' || gen_random_uuid()::text) RETURNING id`).Scan(&wsID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Liam', 'liam@example.com', 'LM', 'x') RETURNING id`, wsID).Scan(&userID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id`, wsID).Scan(&agentID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Timeout Test', $2, $3, 'codex', 'm', 'high') RETURNING id`, wsID, userID, agentID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}

	svc := &browserext.Service{Pool: pool, Q: q}
	if _, err := svc.SetCoPilot(ctx, wsID, userID, chatID, true, false, "", nil, "tab-timeout", "https://example.com/form", "Form"); err != nil {
		t.Fatalf("SetCoPilot: %v", err)
	}

	// 1. Timeout must cancel a lingering awaiting_approval command.
	cmd1, err := svc.EnqueueCoPilotCommand(ctx, wsID, userID, chatID, nil, "click", map[string]any{"mark_id": 1}, browserext.GateFormSubmit, "Submit")
	if err != nil {
		t.Fatalf("enqueue cmd1: %v", err)
	}
	if _, err := waitForCoPilotCommand(ctx, Deps{Q: q}, svc, userID, chatID, cmd1.ID, 80*time.Millisecond); err == nil {
		t.Fatalf("expected timeout error for cmd1")
	}
	got1, err := svc.GetCoPilotCommand(ctx, userID, cmd1.ID)
	if err != nil || got1.Status != browserext.CmdCanceled {
		t.Fatalf("cmd1 after timeout = (%+v, %v), want canceled", got1, err)
	}

	// 2. Context cancellation must cancel a lingering pending command.
	cmd2, err := svc.EnqueueCoPilotCommand(ctx, wsID, userID, chatID, nil, "observe", map[string]any{"max_elements": 120}, "", "")
	if err != nil {
		t.Fatalf("enqueue cmd2: %v", err)
	}
	cancelCtx, cancel := context.WithCancel(ctx)
	go func() {
		time.Sleep(40 * time.Millisecond)
		cancel()
	}()
	if _, err := waitForCoPilotCommand(cancelCtx, Deps{Q: q}, svc, userID, chatID, cmd2.ID, 5*time.Second); err == nil {
		t.Fatalf("expected context cancel error for cmd2")
	}
	got2, err := svc.GetCoPilotCommand(ctx, userID, cmd2.ID)
	if err != nil || got2.Status != browserext.CmdCanceled {
		t.Fatalf("cmd2 after context cancel = (%+v, %v), want canceled", got2, err)
	}
}
