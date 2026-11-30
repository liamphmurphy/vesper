package realtime

import (
	"context"
	"encoding/json"
	"errors"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestIdleRunnerPollingDoesNotNotify(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	var runID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO runs(workspace_id,ticket_id,agent_id,mode,state,resolved_spec,harness,model,purpose)
		SELECT t.workspace_id,t.id,a.id,'managed','completed','{}','codex','test','ticket'
		FROM tickets t JOIN agents a ON a.workspace_id=t.workspace_id
		WHERE t.key='PAY-214' AND a.handle='atlas' RETURNING id`).Scan(&runID); err != nil {
		t.Fatal(err)
	}
	// A quiet queue, including the recovery queries used at runner startup.
	if _, err := pool.Exec(ctx, "UPDATE runs SET state='completed'"); err != nil {
		t.Fatal(err)
	}
	listener, err := pool.Acquire(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Release()
	if _, err = listener.Exec(ctx, "LISTEN lazyagents_changes"); err != nil {
		t.Fatal(err)
	}
	runner := "idle-test"
	for i := 0; i < 3; i++ {
		if _, err = q.ClaimQueuedRun(ctx, store.ClaimQueuedRunParams{RunnerID: &runner}); !errors.Is(err, pgx.ErrNoRows) {
			t.Fatalf("claim queued: %v", err)
		}
		if _, err = q.ClaimPendingTurn(ctx, store.ClaimPendingTurnParams{}); !errors.Is(err, pgx.ErrNoRows) {
			t.Fatalf("claim turn: %v", err)
		}
	}
	for _, sql := range []string{
		"UPDATE runs SET state=state WHERE false", "DELETE FROM runs WHERE false",
		"UPDATE run_turns SET status=status WHERE false", "DELETE FROM run_turns WHERE false",
		"UPDATE plan_steps SET state=state WHERE false", "DELETE FROM plan_steps WHERE false",
	} {
		if _, err = pool.Exec(ctx, sql); err != nil {
			t.Fatal(err)
		}
	}
	quiet, cancel := context.WithTimeout(ctx, 150*time.Millisecond)
	notification, err := listener.Conn().WaitForNotification(quiet)
	cancel()
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("idle polling notified: %+v %v", notification, err)
	}
	// Real changes must still reach subscribers, carrying the affected run id.
	if _, err = pool.Exec(ctx, "UPDATE runs SET outcome='updated' WHERE id=$1", runID); err != nil {
		t.Fatal(err)
	}
	wait, stop := context.WithTimeout(ctx, time.Second)
	defer stop()
	notification, err = listener.Conn().WaitForNotification(wait)
	if err != nil {
		t.Fatal(err)
	}
	var message struct {
		Type string   `json:"type"`
		IDs  []string `json:"ids"`
	}
	if err = json.Unmarshal([]byte(notification.Payload), &message); err != nil {
		t.Fatal(err)
	}
	if message.Type != "run.updated" || len(message.IDs) != 1 || message.IDs[0] != runID.String() {
		t.Fatalf("%+v", message)
	}
}

func TestRunEventsNotificationScopesRunID(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	var runID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO runs(workspace_id,ticket_id,agent_id,mode,state,resolved_spec,harness,model,purpose)
		SELECT t.workspace_id,t.id,a.id,'managed','running','{}','codex','test','ticket'
		FROM tickets t JOIN agents a ON a.workspace_id=t.workspace_id
		WHERE t.key='PAY-214' AND a.handle='atlas' RETURNING id`).Scan(&runID); err != nil {
		t.Fatal(err)
	}
	listener, err := pool.Acquire(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Release()
	if _, err = listener.Exec(ctx, "LISTEN lazyagents_changes"); err != nil {
		t.Fatal(err)
	}

	// Zero-row updates/deletes on run_events must stay silent.
	if _, err = pool.Exec(ctx, "DELETE FROM run_events WHERE false"); err != nil {
		t.Fatal(err)
	}
	quiet, cancel := context.WithTimeout(ctx, 120*time.Millisecond)
	if n, err := listener.Conn().WaitForNotification(quiet); !errors.Is(err, context.DeadlineExceeded) {
		cancel()
		t.Fatalf("empty delete notified: %+v %v", n, err)
	}
	cancel()

	if err := q.AddRunEvents(ctx, store.AddRunEventsParams{
		RunID:    runID,
		Types:    []string{"message", "tool_call", "tool_result"},
		Payloads: []string{`{"role":"assistant","text":"hi"}`, `{"id":"c1","tool":"Bash"}`, `{"id":"c1","output":"ok"}`},
	}); err != nil {
		t.Fatal(err)
	}
	wait, stop := context.WithTimeout(ctx, time.Second)
	defer stop()
	notification, err := listener.Conn().WaitForNotification(wait)
	if err != nil {
		t.Fatal(err)
	}
	var message struct {
		Type string   `json:"type"`
		IDs  []string `json:"ids"`
	}
	if err = json.Unmarshal([]byte(notification.Payload), &message); err != nil {
		t.Fatal(err)
	}
	if message.Type != "run.events" || len(message.IDs) != 1 || message.IDs[0] != runID.String() {
		t.Fatalf("got %+v, want type=run.events ids=[%s]", message, runID)
	}

	stored, err := q.ListRunEvents(ctx, store.ListRunEventsParams{RunID: runID, Seq: 0})
	if err != nil || len(stored) != 3 {
		t.Fatalf("stored len=%d err=%v", len(stored), err)
	}
	if stored[0].Type != "message" || stored[1].Type != "tool_call" || stored[2].Type != "tool_result" {
		t.Fatalf("unexpected order: %+v", stored)
	}
	if !(stored[0].Seq < stored[1].Seq && stored[1].Seq < stored[2].Seq) {
		t.Fatalf("seqs not strictly increasing: %d %d %d", stored[0].Seq, stored[1].Seq, stored[2].Seq)
	}
}

func TestConnectorAndSecretApprovalsNotifyRealtime(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID

	var agentID uuid.UUID
	if err := pool.QueryRow(ctx, `SELECT id FROM agents WHERE workspace_id = $1 LIMIT 1`, ws).Scan(&agentID); err != nil {
		t.Fatal(err)
	}
	var chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, agent_id, created_by, title, harness, model) VALUES ($1, $2, $3, 'Connector test', 'codex', 'test') RETURNING id`, ws, agentID, me.ID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}
	conn, err := q.CreateConnector(ctx, store.CreateConnectorParams{
		WorkspaceID: ws, UserID: me.ID, Name: "Linear", Slug: "linear", Url: "https://mcp.linear.app/mcp", AuthKind: "none",
	})
	if err != nil {
		t.Fatal(err)
	}
	sec, err := q.CreateUserSecret(ctx, store.CreateUserSecretParams{
		ID: uuid.New(), WorkspaceID: ws, UserID: me.ID, Name: "API Key", Handle: "api-key", Placement: "bearer",
		PlacementKey: "", AllowedHosts: []string{"api.example.com"}, ReadPolicy: "ask", WritePolicy: "ask",
		Nonce: []byte("123456789012"), Ciphertext: []byte("ciphertext"), Oauth: []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}

	listener, err := pool.Acquire(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Release()
	if _, err = listener.Exec(ctx, "LISTEN lazyagents_changes"); err != nil {
		t.Fatal(err)
	}

	expectType := func(wantType, wantID string) {
		t.Helper()
		wait, stop := context.WithTimeout(ctx, time.Second)
		defer stop()
		notification, err := listener.Conn().WaitForNotification(wait)
		if err != nil {
			t.Fatalf("expected %s notification for %s: %v", wantType, wantID, err)
		}
		var msg struct {
			Type string   `json:"type"`
			IDs  []string `json:"ids"`
		}
		if err := json.Unmarshal([]byte(notification.Payload), &msg); err != nil {
			t.Fatal(err)
		}
		if msg.Type != wantType || len(msg.IDs) != 1 || msg.IDs[0] != wantID {
			t.Fatalf("got %+v, want type=%s ids=[%s]", msg, wantType, wantID)
		}
	}

	// Creating and deciding a connector approval must notify subscribers immediately.
	ca, err := q.CreateConnectorApproval(ctx, store.CreateConnectorApprovalParams{
		WorkspaceID: ws, UserID: me.ID, ConnectorID: conn.ID, ChatID: chatID, Tool: "create_issue", Arguments: []byte(`{"title":"Bug"}`),
	})
	if err != nil {
		t.Fatal(err)
	}
	expectType("approval.updated", ca.ID.String())

	if _, err := q.DecideConnectorApproval(ctx, store.DecideConnectorApprovalParams{ID: ca.ID, State: "allowed", WorkspaceID: ws, UserID: me.ID}); err != nil {
		t.Fatal(err)
	}
	expectType("approval.updated", ca.ID.String())

	// Zero-row expire after already decided must stay silent.
	if err := q.ExpireConnectorApproval(ctx, ca.ID); err != nil {
		t.Fatal(err)
	}
	quiet, cancel := context.WithTimeout(ctx, 120*time.Millisecond)
	if n, err := listener.Conn().WaitForNotification(quiet); !errors.Is(err, context.DeadlineExceeded) {
		cancel()
		t.Fatalf("zero-row expire notified: %+v %v", n, err)
	}
	cancel()

	// Creating and deciding an API secret approval must also notify subscribers immediately.
	sa, err := q.CreateUserSecretApproval(ctx, store.CreateUserSecretApprovalParams{
		WorkspaceID: ws, UserID: me.ID, SecretID: sec.ID, ChatID: chatID, Method: "POST",
		Url: "https://api.example.com/items", Headers: []byte(`{}`), Body: `{"ok":true}`,
	})
	if err != nil {
		t.Fatal(err)
	}
	expectType("approval.updated", sa.ID.String())

	if _, err := q.DecideUserSecretApproval(ctx, store.DecideUserSecretApprovalParams{ID: sa.ID, State: "denied", WorkspaceID: ws, UserID: me.ID}); err != nil {
		t.Fatal(err)
	}
	expectType("approval.updated", sa.ID.String())
}
