package realtime

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestCommitNotifications(t *testing.T) {
	pool := testdb.New(t)
	// Row triggers send nothing for statements that touch no rows, so seed a chat session.
	if _, err := pool.Exec(context.Background(), `WITH w AS (INSERT INTO workspaces(name,slug) VALUES('W','w') RETURNING id),
		u AS (INSERT INTO users(workspace_id,name,email,initials,password_hash) SELECT id,'U','u@example.com','U','x' FROM w RETURNING id, workspace_id),
		a AS (INSERT INTO agents(workspace_id,name,handle) SELECT id,'A','agent' FROM w RETURNING id, workspace_id)
		INSERT INTO chat_sessions(workspace_id,title,created_by,agent_id,harness,model) SELECT u.workspace_id,'T',u.id,a.id,'codex','test' FROM u JOIN a ON a.workspace_id=u.workspace_id`); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	h := New()
	ch := make(chan string, 32)
	h.clients[ch] = struct{}{}
	done := make(chan struct{})
	go func() { defer close(done); h.Run(ctx, pool) }()
	defer func() { cancel(); <-done }()
	select {
	case <-ch:
	case <-time.After(3 * time.Second):
		t.Fatal("listener not ready")
	}
	tx, err := pool.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if _, err = tx.Exec(ctx, "UPDATE chat_sessions SET title=title"); err != nil {
		t.Fatal(err)
	}
	select {
	case msg := <-ch:
		t.Fatalf("notification before commit: %s", msg)
	case <-time.After(80 * time.Millisecond):
	}
	if err = tx.Rollback(ctx); err != nil {
		t.Fatal(err)
	}
	select {
	case msg := <-ch:
		t.Fatalf("notification after rollback: %s", msg)
	case <-time.After(80 * time.Millisecond):
	}
	if _, err = pool.Exec(ctx, "UPDATE chat_sessions SET title=title"); err != nil {
		t.Fatal(err)
	}
	select {
	case msg := <-ch:
		if !strings.Contains(msg, "chat.updated") {
			t.Fatal(msg)
		}
	case <-time.After(time.Second):
		t.Fatal("no committed notification")
	}
}

func TestSlowSubscriberDisconnects(t *testing.T) {
	h := New()
	ch := make(chan string, 1)
	h.clients[ch] = struct{}{}
	h.publish("one")
	h.publish("two")
	if _, ok := h.clients[ch]; ok {
		t.Fatal("slow subscriber retained")
	}
	if <-ch != "one" {
		t.Fatal("first message missing")
	}
	if _, ok := <-ch; ok {
		t.Fatal("slow subscriber must reconnect")
	}
}

func TestPublishEphemeralDeliversAndDropsUnderPressure(t *testing.T) {
	h := New()
	fast := make(chan string, 8)
	slow := make(chan string, 4)
	h.clients[fast] = struct{}{}
	h.clients[slow] = struct{}{}

	// Pre-fill slow subscriber past the 75% ephemeral headroom ceiling.
	slow <- "backlog-1"
	slow <- "backlog-2"
	slow <- "backlog-3"

	h.PublishEphemeral(ChatDeltaEvent{
		Type:   "chat.delta",
		IDs:    []string{"chat-1"},
		ChatID: "chat-1",
		RunID:  "run-1",
		Seq:    1,
		Delta:  "Hello",
		Reset:  true,
	})

	// Fast subscriber received the delta frame.
	select {
	case msg := <-fast:
		if !strings.Contains(msg, `"type":"chat.delta"`) || !strings.Contains(msg, `"delta":"Hello"`) {
			t.Fatalf("unexpected delta payload: %s", msg)
		}
	default:
		t.Fatal("fast subscriber missed ephemeral delta")
	}

	// Slow subscriber skipped the ephemeral frame AND remained connected.
	if _, ok := h.clients[slow]; !ok {
		t.Fatal("slow subscriber should not be disconnected by ephemeral frames")
	}
	if len(slow) != 3 {
		t.Fatalf("slow subscriber buffer len = %d, want 3", len(slow))
	}
}
