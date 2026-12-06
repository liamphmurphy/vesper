package push

import (
	"context"
	"errors"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type fakeNotifier struct {
	mu       sync.Mutex
	failOnce map[string]bool
	sentIDs  []string
	calls    atomic.Int32
}

func (f *fakeNotifier) Send(_ context.Context, _ DeviceTarget, alert Alert) error {
	f.calls.Add(1)
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.failOnce[alert.Target.ItemID] {
		delete(f.failOnce, alert.Target.ItemID)
		return errors.New("transient apns 503")
	}
	f.sentIDs = append(f.sentIDs, alert.Target.ItemID)
	return nil
}

func (f *fakeNotifier) SendLiveActivity(_ context.Context, _ DeviceTarget, _ LiveActivityPush) error {
	return nil
}

func (f *fakeNotifier) snapshotSent() []string {
	f.mu.Lock()
	defer f.mu.Unlock()
	out := make([]string, len(f.sentIDs))
	copy(out, f.sentIDs)
	return out
}

func TestDispatcherListenStopsDebounceGoroutineOnReconnect(t *testing.T) {
	pool := testdb.New(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}

	// Register a companion device so SyncAll would actually attempt delivery if triggered.
	var devID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO companion_devices (user_id, name, platform, token_hash, apns_token, apns_environment)
		VALUES ($1, 'Test iPhone', 'ios', '\x01020304', $2, 'sandbox')
		RETURNING id
	`, u.ID, strings.Repeat("aa", 32)).Scan(&devID); err != nil {
		t.Fatalf("insert companion_devices: %v", err)
	}

	// Seed a pending push request and mark baseline done so any unexpected SyncAll triggers Send.
	var agentID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO agents (workspace_id, name, handle)
		VALUES ($1, 'Push Agent', 'push-agent')
		RETURNING id
	`, u.WorkspaceID).Scan(&agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
		VALUES ($1, 'Listen test', $2, $3, 'codex', 'test')
		RETURNING id
	`, u.WorkspaceID, u.ID, agentID).Scan(&chatID); err != nil {
		t.Fatalf("insert chat_sessions: %v", err)
	}

	notifier := &fakeNotifier{failOnce: map[string]bool{}}
	svc := &Service{Pool: pool, Q: q, NotifierOverride: notifier}
	disp := NewDispatcher(pool, q, svc, nil)
	// Establish baseline first.
	if err := disp.SyncUser(ctx, u.WorkspaceID, u.ID); err != nil {
		t.Fatalf("baseline SyncUser: %v", err)
	}

	// Insert a new pending push request that WOULD be sent if the leaked debounce goroutine fired.
	if _, err := pool.Exec(ctx, `
		INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
		VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/reconnect', 'Reconnect PR', 'pending')
	`, u.WorkspaceID, u.ID, chatID, agentID); err != nil {
		t.Fatalf("insert push_requests: %v", err)
	}

	listenDone := make(chan struct{})
	go func() {
		defer close(listenDone)
		disp.listen(ctx)
	}()

	// Wait until the LISTEN connection appears in pg_stat_activity.
	var listenerPID int32
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		err := pool.QueryRow(ctx, `
			SELECT pid FROM pg_stat_activity
			WHERE datname = current_database()
			  AND pid <> pg_backend_pid()
			  AND query ILIKE '%LISTEN vesper_changes%'
			LIMIT 1
		`).Scan(&listenerPID)
		if err == nil && listenerPID > 0 {
			break
		}
		time.Sleep(25 * time.Millisecond)
	}
	if listenerPID == 0 {
		t.Fatalf("timed out waiting for LISTEN vesper_changes backend")
	}

	// Arm the debounce timer (500ms) via NOTIFY, then immediately drop the backend while parent ctx stays alive.
	if _, err := pool.Exec(ctx, `SELECT pg_notify('vesper_changes', '{"type":"push_request.created"}')`); err != nil {
		t.Fatalf("pg_notify: %v", err)
	}
	time.Sleep(50 * time.Millisecond)

	if _, err := pool.Exec(ctx, `SELECT pg_terminate_backend($1)`, listenerPID); err != nil {
		t.Fatalf("pg_terminate_backend: %v", err)
	}

	select {
	case <-listenDone:
	case <-time.After(5 * time.Second):
		t.Fatalf("listen did not return after backend termination")
	}

	// Wait past dispatcherDebounce (500ms); if the debounce goroutine leaked, it would fire SyncAll now.
	time.Sleep(dispatcherDebounce + 150*time.Millisecond)
	if got := notifier.calls.Load(); got != 0 {
		t.Fatalf("expected leaked debounce goroutine NOT to fire after listen returned, got %d send(s)", got)
	}
}

func TestDispatcherSyncUserRetriesFailedContinuesAndPrunes(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()

	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}

	if _, err := pool.Exec(ctx, `
		INSERT INTO companion_devices (user_id, name, platform, token_hash, apns_token, apns_environment)
		VALUES ($1, 'Test iPhone', 'ios', '\x05060708', $2, 'sandbox')
	`, u.ID, strings.Repeat("bb", 32)); err != nil {
		t.Fatalf("insert companion_devices: %v", err)
	}

	var agentID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO agents (workspace_id, name, handle)
		VALUES ($1, 'Push Agent', 'push-agent')
		RETURNING id
	`, u.WorkspaceID).Scan(&agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
		VALUES ($1, 'Retry test', $2, $3, 'codex', 'test')
		RETURNING id
	`, u.WorkspaceID, u.ID, agentID).Scan(&chatID); err != nil {
		t.Fatalf("insert chat_sessions: %v", err)
	}

	// Insert a pre-existing baseline item before first SyncUser.
	var baselineID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
		VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/baseline', 'Baseline PR', 'pending')
		RETURNING id
	`, u.WorkspaceID, u.ID, chatID, agentID).Scan(&baselineID); err != nil {
		t.Fatalf("insert baseline push_request: %v", err)
	}

	notifier := &fakeNotifier{failOnce: map[string]bool{}}
	svc := &Service{Pool: pool, Q: q, NotifierOverride: notifier}
	disp := NewDispatcher(pool, q, svc, nil)

	// 1. Baseline sync must record initial item without sending.
	if err := disp.SyncUser(ctx, u.WorkspaceID, u.ID); err != nil {
		t.Fatalf("baseline SyncUser: %v", err)
	}
	if got := notifier.snapshotSent(); len(got) != 0 {
		t.Fatalf("expected 0 sends on baseline pass, got %v", got)
	}

	// 2. Insert two new push requests; make pr1 fail once while pr2 succeeds.
	var pr1ID, pr2ID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
		VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/one', 'PR One', 'pending')
		RETURNING id
	`, u.WorkspaceID, u.ID, chatID, agentID).Scan(&pr1ID); err != nil {
		t.Fatalf("insert pr1: %v", err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
		VALUES ($1, $2, $3, $4, 'https://example.com/repo.git', 'feat/two', 'PR Two', 'pending')
		RETURNING id
	`, u.WorkspaceID, u.ID, chatID, agentID).Scan(&pr2ID); err != nil {
		t.Fatalf("insert pr2: %v", err)
	}

	pr1ItemID := "push_request:" + pr1ID.String()
	pr2ItemID := "push_request:" + pr2ID.String()
	notifier.mu.Lock()
	notifier.failOnce[pr1ItemID] = true
	notifier.mu.Unlock()

	err = disp.SyncUser(ctx, u.WorkspaceID, u.ID)
	if err == nil {
		t.Fatalf("expected SyncUser to return error when pr1 delivery failed")
	}
	// pr2 must still have been delivered despite pr1 failing!
	sentAfterFirst := notifier.snapshotSent()
	if len(sentAfterFirst) != 1 || sentAfterFirst[0] != pr2ItemID {
		t.Fatalf("expected only pr2 (%s) delivered on first pass, got %v", pr2ItemID, sentAfterFirst)
	}

	// 3. Next SyncUser must retry pr1 (and NOT re-send pr2).
	if err := disp.SyncUser(ctx, u.WorkspaceID, u.ID); err != nil {
		t.Fatalf("retry SyncUser: %v", err)
	}
	sentAfterRetry := notifier.snapshotSent()
	if len(sentAfterRetry) != 2 || sentAfterRetry[1] != pr1ItemID {
		t.Fatalf("expected pr1 (%s) retried on second pass without re-sending pr2, got %v", pr1ItemID, sentAfterRetry)
	}

	// 4. Resolve all push requests and verify seen-set is pruned.
	if _, err := pool.Exec(ctx, `
		UPDATE push_requests SET state = 'pushed' WHERE workspace_id = $1 AND user_id = $2
	`, u.WorkspaceID, u.ID); err != nil {
		t.Fatalf("resolve push_requests: %v", err)
	}
	if err := disp.SyncUser(ctx, u.WorkspaceID, u.ID); err != nil {
		t.Fatalf("prune SyncUser: %v", err)
	}
	disp.mu.Lock()
	remainingSeen := len(disp.seen[u.ID])
	disp.mu.Unlock()
	if remainingSeen != 0 {
		t.Fatalf("expected seen map to be pruned to 0 entries, got %d", remainingSeen)
	}
}
