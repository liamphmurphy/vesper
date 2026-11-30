package prsync_test

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/prsync"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

func TestOnPREventFiresOnNewCIFailedAndReviewCommentWithoutDuplicates(t *testing.T) {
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
	agents, err := q.ListAgents(ctx, ws)
	if err != nil || len(agents) == 0 {
		t.Fatalf("list agents: %v %d", err, len(agents))
	}
	ag := agents[0]
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: ws, CreatedBy: me.ID, AgentID: ag.ID, Title: "PR trigger test", Harness: "claude", Model: "claude-sonnet-4-6", Effort: "medium",
	})
	if err != nil {
		t.Fatal(err)
	}

	prURL := "https://github.com/northwind/payments/pull/777"
	prNum := int32(777)
	prState := "open"
	reqRow, err := q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws, UserID: me.ID, ChatID: chat.ID, AgentID: ag.ID,
		RepoUrl: "https://github.com/northwind/payments.git", Branch: "fix/ci-loop", Title: "fix ci loop", Draft: false,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := q.FinishPushRequest(ctx, store.FinishPushRequestParams{
		ID: reqRow.ID, State: "pushed", PrUrl: &prURL, PrNumber: &prNum, PrState: &prState,
	}); err != nil {
		t.Fatal(err)
	}

	var (
		mu           sync.Mutex
		failedChecks = []map[string]any{{
			"id": 101, "name": "go-test", "status": "completed", "conclusion": "failure",
			"completed_at": "2026-11-30T05:00:00Z",
			"output":       map[string]any{"title": "Tests failed", "summary": "FAIL TestFoo"},
		}}
		reviewComments = []map[string]any{{
			"id": 201, "path": "server/main.go", "line": 42, "body": "Please handle nil error",
			"html_url":   "https://github.com/northwind/payments/pull/777#discussion_r201",
			"created_at": "2026-11-30T05:01:00Z",
			"user":       map[string]any{"login": "reviewer1"},
		}}
	)

	gh := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		checksSnap := append([]map[string]any(nil), failedChecks...)
		commentsSnap := append([]map[string]any(nil), reviewComments...)
		mu.Unlock()

		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.URL.Path == "/repos/northwind/payments/pulls/777":
			_, _ = io.WriteString(w, `{"state":"open","merged":false,"draft":false,"head":{"sha":"sha111","ref":"fix/ci-loop"}}`)
		case r.URL.Path == "/repos/northwind/payments/commits/sha111/check-runs":
			_ = json.NewEncoder(w).Encode(map[string]any{"check_runs": checksSnap})
		case r.URL.Path == "/repos/northwind/payments/pulls/777/comments":
			_ = json.NewEncoder(w).Encode(commentsSnap)
		case r.URL.Path == "/graphql":
			// Force fallback to REST comments so test stays concise.
			w.WriteHeader(http.StatusNotFound)
		default:
			http.NotFound(w, r)
		}
	}))
	defer gh.Close()

	evCh := make(chan prsync.PREvent, 16)
	syncer := &prsync.Syncer{
		Pool:    pool,
		Tracker: &tracker.Service{Pool: pool},
		Log:     slog.New(slog.NewTextHandler(io.Discard, nil)),
		BaseURL: gh.URL,
		MinAge:  0,
		OnPREvent: func(_ context.Context, ev prsync.PREvent) {
			evCh <- ev
		},
	}

	// First sync: should emit both ci_failed and review_comment.
	if _, err := syncer.Once(ctx); err != nil {
		t.Fatalf("first Once: %v", err)
	}
	gotTypes := map[string]int{}
	deadline := time.After(2 * time.Second)
	for len(gotTypes) < 2 {
		select {
		case ev := <-evCh:
			if ev.Repo != "northwind/payments" || ev.PRNumber != 777 || ev.HeadSHA != "sha111" {
				t.Fatalf("unexpected event payload: %+v", ev)
			}
			gotTypes[ev.EventType]++
		case <-deadline:
			t.Fatalf("timed out waiting for initial events, got %v", gotTypes)
		}
	}
	if gotTypes["ci_failed"] != 1 || gotTypes["review_comment"] != 1 {
		t.Fatalf("expected 1 ci_failed and 1 review_comment, got %v", gotTypes)
	}

	// Second sync with identical state: should emit NOTHING.
	if _, err := syncer.Once(ctx); err != nil {
		t.Fatalf("second Once: %v", err)
	}
	select {
	case ev := <-evCh:
		t.Fatalf("unexpected duplicate event on unchanged state: %+v", ev)
	case <-time.After(150 * time.Millisecond):
	}

	// Third sync with a NEW failing check and a NEW review thread: should emit both again.
	mu.Lock()
	failedChecks = append(failedChecks, map[string]any{
		"id": 102, "name": "lint", "status": "completed", "conclusion": "failure",
		"completed_at": "2026-11-30T05:05:00Z",
		"output":       map[string]any{"title": "Lint failed", "summary": "unused var"},
	})
	reviewComments = append(reviewComments, map[string]any{
		"id": 202, "path": "server/other.go", "line": 10, "body": "Add a unit test here",
		"html_url":   "https://github.com/northwind/payments/pull/777#discussion_r202",
		"created_at": "2026-11-30T05:06:00Z",
		"user":       map[string]any{"login": "reviewer2"},
	})
	mu.Unlock()

	if _, err := syncer.Once(ctx); err != nil {
		t.Fatalf("third Once: %v", err)
	}
	secondBatch := map[string]int{}
	deadline = time.After(2 * time.Second)
	for len(secondBatch) < 2 {
		select {
		case ev := <-evCh:
			secondBatch[ev.EventType]++
		case <-deadline:
			t.Fatalf("timed out waiting for new events, got %v", secondBatch)
		}
	}
	if secondBatch["ci_failed"] != 1 || secondBatch["review_comment"] != 1 {
		t.Fatalf("expected 1 ci_failed and 1 review_comment on new state, got %v", secondBatch)
	}

	// Ensure no stray events remain.
	select {
	case ev := <-evCh:
		if strings.TrimSpace(ev.EventType) != "" {
			t.Fatalf("unexpected extra event: %+v", ev)
		}
	case <-time.After(100 * time.Millisecond):
	}
}
