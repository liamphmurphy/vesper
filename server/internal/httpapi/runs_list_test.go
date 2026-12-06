package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http/httptest"
	"net/url"
	"strconv"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

// The Runs index lists top-level ticket and planning runs with their work and
// project, and filters by state, agent, project and purpose. Personal
// Assistant chat runs are never listed: they belong to Chat.
func TestListRuns(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	s := &Server{AnonymousAPI: true, Pool: pool, Q: q, Runs: &runs.Service{Pool: pool}}
	handler := s.Handler()
	list := func(query string, intended int) api.ListRuns200JSONResponse {
		t.Helper()
		r := httptest.NewRecorder()
		handler.ServeHTTP(r, httptest.NewRequest("GET", "/api/v1/runs"+query, nil))
		if r.Code != intended {
			t.Fatalf("%s: %d %s", query, r.Code, r.Body.String())
		}
		var out api.ListRuns200JSONResponse
		if intended == 200 {
			if err := json.Unmarshal(r.Body.Bytes(), &out); err != nil {
				t.Fatal(err)
			}
		}
		return out
	}
	ids := func(out api.ListRuns200JSONResponse) map[uuid.UUID]api.Run {
		m := map[uuid.UUID]api.Run{}
		for _, r := range out.Runs {
			m[r.Id] = r
		}
		return m
	}

	user, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := user.WorkspaceID
	atlas, err := q.CreateAgent(ctx, store.CreateAgentParams{WorkspaceID: ws, Name: "Atlas", Handle: "atlas", Role: "Engineer", Status: "active", Kind: "agent"})
	if err != nil {
		t.Fatal(err)
	}
	newRun := func(a store.Agent, state, purpose string) store.Run {
		t.Helper()
		r, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: a.ID, Mode: "managed", State: state, ResolvedSpec: json.RawMessage(`{}`), Harness: "codex", Model: "m", Purpose: purpose})
		if err != nil {
			t.Fatal(err)
		}
		return r
	}
	wfWaiting := newRun(atlas, "waiting", "workflow")
	wfDone := newRun(atlas, "completed", "workflow")
	// A chat's earlier segment is found through its messages, not current_run_id.
	chatOld := newRun(atlas, "completed", "chat")
	chatRun := newRun(atlas, "running", "chat")
	var chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id) VALUES ($1, 'Refund questions', $2, $3, 'codex', 'm', $4) RETURNING id`, ws, user.ID, atlas.ID, chatRun.ID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) VALUES ($1, 1, 'user', 'hi', $2)`, chatID, chatOld.ID); err != nil {
		t.Fatal(err)
	}

	var foreignWS uuid.UUID
	if err := pool.QueryRow(ctx, "INSERT INTO workspaces (name,slug) VALUES ('Other','other-runs') RETURNING id").Scan(&foreignWS); err != nil {
		t.Fatal(err)
	}
	foreign, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: foreignWS, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{}`), Harness: "codex", Model: "m", Purpose: "workflow"})
	if err != nil {
		t.Fatal(err)
	}
	live := ids(list("", 200))
	if _, ok := live[foreign.ID]; ok {
		t.Fatal("cross-workspace run leaked")
	}
	if _, ok := live[wfDone.ID]; ok {
		t.Fatal("live filter leaked a completed run")
	}
	if _, ok := live[wfWaiting.ID]; !ok {
		t.Fatalf("live runs missing workflow run: %+v", live)
	}
	if _, ok := live[chatRun.ID]; ok {
		t.Fatal("a chat run leaked into the Runs index")
	}

	all := ids(list("?state=all", 200))
	if _, ok := all[wfDone.ID]; !ok {
		t.Fatalf("all runs missing completed workflow run: %+v", all)
	}
	if _, ok := all[chatOld.ID]; ok {
		t.Fatal("an ended chat segment leaked into the Runs index")
	}

	if got := ids(list("?state=all&purpose=chat", 200)); len(got) != 0 {
		t.Fatalf("purpose=chat must list nothing: %+v", got)
	}
	if got := ids(list("?state=waiting", 200)); got[wfWaiting.ID].Id == uuid.Nil || got[chatRun.ID].Id != uuid.Nil {
		t.Fatalf("single state filter: %+v", got)
	}
	if got := list("?state=all&agent=atlas", 200); len(got.Runs) < 2 {
		t.Fatalf("agent filter dropped runs: %d", len(got.Runs))
	}
	if got := list("?agent=nobody", 200); len(got.Runs) != 0 {
		t.Fatal("unknown agent must match nothing")
	}
	list("?state=bogus", 422)
	list("?purpose=bogus", 422)
	list("?offset=-1", 422)
}

func TestListRunEventsAndBatchHydration(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	s := &Server{AnonymousAPI: true, Pool: pool, Q: q, Runs: &runs.Service{Pool: pool}}
	handler := s.Handler()

	user, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := user.WorkspaceID
	atlas, err := q.CreateAgent(ctx, store.CreateAgentParams{WorkspaceID: ws, Name: "Atlas", Handle: "atlas", Role: "Engineer", Status: "active", Kind: "agent"})
	if err != nil {
		t.Fatal(err)
	}

	parentRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running",
		ResolvedSpec: json.RawMessage(`{}`), Harness: "codex", Model: "m", Purpose: "workflow",
	})
	if err != nil {
		t.Fatal(err)
	}

	chatOld, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "completed",
		ResolvedSpec: json.RawMessage(`{}`), Harness: "codex", Model: "m", Purpose: "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	var chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id) VALUES ($1, 'Private chat', $2, $3, 'codex', 'm', $4) RETURNING id`, ws, user.ID, atlas.ID, chatOld.ID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) VALUES ($1, 1, 'assistant', 'hello', $2)`, chatID, chatOld.ID); err != nil {
		t.Fatal(err)
	}

	if err := q.AddRunEvents(ctx, store.AddRunEventsParams{
		RunID:    chatOld.ID,
		Types:    []string{"message", "tool_call", "tool_result"},
		Payloads: []string{`{"role":"assistant","text":"one"}`, `{"id":"t1","tool":"Bash"}`, `{"id":"t1","output":"ok"}`},
	}); err != nil {
		t.Fatal(err)
	}

	// GET /runs/{id}/events fetches events and respects ?after=seq.
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, httptest.NewRequest("GET", "/api/v1/runs/"+chatOld.ID.String()+"/events", nil))
	if rec.Code != 200 {
		t.Fatalf("events status=%d body=%s", rec.Code, rec.Body.String())
	}
	var all api.RunEventList
	if err := json.Unmarshal(rec.Body.Bytes(), &all); err != nil {
		t.Fatal(err)
	}
	if len(all.Events) != 3 {
		t.Fatalf("got %d events, want 3", len(all.Events))
	}

	rec2 := httptest.NewRecorder()
	handler.ServeHTTP(rec2, httptest.NewRequest("GET", "/api/v1/runs/"+chatOld.ID.String()+"/events?after="+strconv.FormatInt(all.Events[1].Seq, 10), nil))
	if rec2.Code != 200 {
		t.Fatalf("events after status=%d body=%s", rec2.Code, rec2.Body.String())
	}
	var tail api.RunEventList
	if err := json.Unmarshal(rec2.Body.Bytes(), &tail); err != nil {
		t.Fatal(err)
	}
	if len(tail.Events) != 1 || tail.Events[0].Seq != all.Events[2].Seq {
		t.Fatalf("tail=%+v want seq=%d", tail.Events, all.Events[2].Seq)
	}

	// Private chat runs reject another user in the same workspace.
	var otherID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, email, name, initials, password_hash) VALUES ($1, 'other-events@example.com', 'Other', 'O', 'x') RETURNING id`, ws).Scan(&otherID); err != nil {
		t.Fatal(err)
	}
	_, err = s.ListRunEvents(auth.WithUser(ctx, store.User{ID: otherID, WorkspaceID: ws}), api.ListRunEventsRequestObject{Id: chatOld.ID})
	if !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound for another user's private chat run, got %v", err)
	}

	// GetRun hydrates subagent_jobs with spawn decision metadata (reason, tiers, model, effort, batch_id, tokens).
	batchID := uuid.New()
	sj, err := q.CreateSubagentJob(ctx, store.CreateSubagentJobParams{
		RunID:         parentRun.ID,
		AgentType:     "explorer",
		Role:          "Code Seeker",
		Prompt:        "find handlers",
		Tier:          "fast",
		Model:         "gemini-3.8-flash",
		Effort:        "low",
		RequestedTier: "deep",
		Reason:        "Locate auth call sites before modifying middleware.",
		BatchID:       &batchID,
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := q.CompleteSubagentJob(ctx, store.CompleteSubagentJobParams{
		ID:           sj.ID,
		ResultText:   "Found 3 call sites",
		InputTokens:  1200,
		OutputTokens: 150,
		CachedTokens: 400,
		ToolCalls:    4,
	}); err != nil {
		t.Fatal(err)
	}

	// GetRun hydrates subagent_jobs.
	getRec := httptest.NewRecorder()
	handler.ServeHTTP(getRec, httptest.NewRequest("GET", "/api/v1/runs/"+parentRun.ID.String(), nil))
	if getRec.Code != 200 {
		t.Fatalf("getRun status=%d body=%s", getRec.Code, getRec.Body.String())
	}
	var detail api.RunDetail
	if err := json.Unmarshal(getRec.Body.Bytes(), &detail); err != nil {
		t.Fatal(err)
	}
	if detail.SubagentJobs == nil || len(*detail.SubagentJobs) != 1 {
		t.Fatalf("subagent_jobs = %+v, want 1", detail.SubagentJobs)
	}
	gotSJ := (*detail.SubagentJobs)[0]
	if gotSJ.Id != sj.ID || gotSJ.Role != "Code Seeker" || gotSJ.Reason != "Locate auth call sites before modifying middleware." ||
		gotSJ.RequestedTier != "deep" || gotSJ.Tier != "fast" || gotSJ.Model != "gemini-3.8-flash" || gotSJ.Effort != "low" ||
		!gotSJ.BatchId.IsSpecified() || gotSJ.BatchId.MustGet() != batchID || gotSJ.Status != "completed" ||
		gotSJ.ToolCalls != 4 || gotSJ.InputTokens != 1200 || gotSJ.OutputTokens != 150 || gotSJ.CachedTokens != 400 {
		t.Fatalf("subagent job hydration wrong: %+v", gotSJ)
	}
}

// Long multi-turn chats reuse one run_id across turns (and auto-compaction), so
// run_events grows past 1000 rows. Without a cursor, GET /runs/{id}/events and
// GET /runs/{id} must return the newest 1000 events (ascending by seq), while
// ?since=<RFC3339> returns only the active turn's window and ?after=<seq> keeps
// paginating forward from the cursor.
func TestListRunEventsLongRunAndSince(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	s := &Server{AnonymousAPI: true, Pool: pool, Q: q, Runs: &runs.Service{Pool: pool}}
	handler := s.Handler()

	user, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := user.WorkspaceID
	atlas, err := agents.EnsureAssistant(ctx, q, ws)
	if err != nil {
		t.Fatal(err)
	}
	chatRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running",
		ResolvedSpec: json.RawMessage(`{}`), Harness: "antigravity", Model: "m", Purpose: "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	var chatID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id) VALUES ($1, 'Long chat', $2, $3, 'antigravity', 'm', $4) RETURNING id`, ws, user.ID, atlas.ID, chatRun.ID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}

	const oldCount = 1015
	const liveCount = 12
	turnStart := time.Date(2026, 11, 25, 4, 55, 13, 123456000, time.UTC)
	oldBase := turnStart.Add(-10 * time.Minute)

	// Insert 1015 older events followed by 12 live-turn events (1027 total > 1000).
	if _, err := pool.Exec(ctx, `
		INSERT INTO run_events (run_id, type, payload, at)
		SELECT $1, 'tool_call', jsonb_build_object('id', 'old-' || g, 'tool', 'Bash'), $2::timestamptz + (g * interval '1 millisecond')
		FROM generate_series(1, $3) AS g
	`, chatRun.ID, oldBase, oldCount); err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `
		INSERT INTO run_events (run_id, type, payload, at)
		SELECT $1,
			CASE WHEN g = 1 THEN 'message' WHEN g = 2 THEN 'lifecycle' ELSE 'tool_call' END,
			CASE
				WHEN g = 1 THEN jsonb_build_object('role', 'assistant', 'text', 'On it.')
				WHEN g = 2 THEN jsonb_build_object('state', 'plan', 'steps', jsonb_build_array(jsonb_build_object('id', '1', 'title', 'Fix bug', 'status', 'in_progress')))
				ELSE jsonb_build_object('id', 'live-' || g, 'tool', 'Read')
			END,
			$2::timestamptz + ((g - 1) * interval '10 millisecond')
		FROM generate_series(1, $3) AS g
	`, chatRun.ID, turnStart, liveCount); err != nil {
		t.Fatal(err)
	}

	fetch := func(query string) api.RunEventList {
		t.Helper()
		rec := httptest.NewRecorder()
		handler.ServeHTTP(rec, httptest.NewRequest("GET", "/api/v1/runs/"+chatRun.ID.String()+"/events"+query, nil))
		if rec.Code != 200 {
			t.Fatalf("GET %s status=%d body=%s", query, rec.Code, rec.Body.String())
		}
		var out api.RunEventList
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}

	// 1. Default (no after, no since) returns the newest 1000 events, ascending by seq,
	// so live-turn events past seq 1000 are visible.
	latest := fetch("")
	if len(latest.Events) != 1000 {
		t.Fatalf("latest len=%d, want 1000", len(latest.Events))
	}
	for i := 1; i < len(latest.Events); i++ {
		if latest.Events[i].Seq <= latest.Events[i-1].Seq {
			t.Fatalf("latest not ascending at %d: %d <= %d", i, latest.Events[i].Seq, latest.Events[i-1].Seq)
		}
	}
	if got := latest.Events[len(latest.Events)-1].Payload["id"]; got != fmt.Sprintf("live-%d", liveCount) {
		t.Fatalf("latest last event id=%v, want live-%d", got, liveCount)
	}
	if got := latest.Events[0].Payload["id"]; got != "old-28" {
		t.Fatalf("latest first event id=%v, want old-28", got)
	}

	// 2. ?since=<RFC3339Nano> returns only the 12 current-turn events (opening line + plan + tools).
	sinceQ := "?since=" + url.QueryEscape(turnStart.Format(time.RFC3339Nano))
	live := fetch(sinceQ)
	if len(live.Events) != liveCount {
		t.Fatalf("since len=%d, want %d", len(live.Events), liveCount)
	}
	if live.Events[0].Type != "message" || live.Events[0].Payload["text"] != "On it." {
		t.Fatalf("since[0]=%+v, want opening message", live.Events[0])
	}
	if live.Events[1].Type != "lifecycle" || live.Events[1].Payload["state"] != "plan" {
		t.Fatalf("since[1]=%+v, want plan lifecycle", live.Events[1])
	}

	// 3. Explicit ?after=0 still paginates forward from the beginning of the run
	// (and takes precedence over ?since).
	fromStart := fetch("?after=0&since=" + url.QueryEscape(turnStart.Format(time.RFC3339Nano)))
	if len(fromStart.Events) != 1000 {
		t.Fatalf("after=0 len=%d, want 1000", len(fromStart.Events))
	}
	if got := fromStart.Events[0].Payload["id"]; got != "old-1" {
		t.Fatalf("after=0 first event id=%v, want old-1", got)
	}
	if got := fromStart.Events[999].Payload["id"]; got != "old-1000" {
		t.Fatalf("after=0 last event id=%v, want old-1000", got)
	}
	rest := fetch("?after=" + strconv.FormatInt(fromStart.Events[999].Seq, 10))
	if len(rest.Events) != (oldCount+liveCount)-1000 {
		t.Fatalf("after=1000th len=%d, want %d", len(rest.Events), (oldCount+liveCount)-1000)
	}

	// 4. GET /runs/{id} without ?after also returns the newest 1000 events.
	getRec := httptest.NewRecorder()
	handler.ServeHTTP(getRec, httptest.NewRequest("GET", "/api/v1/runs/"+chatRun.ID.String(), nil))
	if getRec.Code != 200 {
		t.Fatalf("getRun status=%d body=%s", getRec.Code, getRec.Body.String())
	}
	var detail api.RunDetail
	if err := json.Unmarshal(getRec.Body.Bytes(), &detail); err != nil {
		t.Fatal(err)
	}
	if len(detail.Events) != 1000 || detail.Events[len(detail.Events)-1].Payload["id"] != fmt.Sprintf("live-%d", liveCount) {
		t.Fatalf("getRun events tail wrong: len=%d last=%+v", len(detail.Events), detail.Events[len(detail.Events)-1])
	}

	// 5. Invalid ?since is rejected with 400.
	badRec := httptest.NewRecorder()
	handler.ServeHTTP(badRec, httptest.NewRequest("GET", "/api/v1/runs/"+chatRun.ID.String()+"/events?since=not-a-timestamp", nil))
	if badRec.Code != 400 {
		t.Fatalf("invalid since status=%d, want 400 (body=%s)", badRec.Code, badRec.Body.String())
	}

	// 6. A single mega-turn with >1000 events after since still returns the newest 1000 (ascending)
	// rather than stalling at event 1000.
	megaStart := turnStart.Add(5 * time.Minute)
	if _, err := pool.Exec(ctx, `
		INSERT INTO run_events (run_id, type, payload, at)
		SELECT $1, 'tool_call', jsonb_build_object('id', 'mega-' || g, 'tool', 'Read'), $2::timestamptz + (g * interval '1 millisecond')
		FROM generate_series(1, 1020) AS g
	`, chatRun.ID, megaStart); err != nil {
		t.Fatal(err)
	}
	mega := fetch("?since=" + url.QueryEscape(megaStart.Format(time.RFC3339Nano)))
	if len(mega.Events) != 1000 {
		t.Fatalf("mega len=%d, want 1000", len(mega.Events))
	}
	if mega.Events[0].Payload["id"] != "mega-21" || mega.Events[999].Payload["id"] != "mega-1020" {
		t.Fatalf("mega window=[%v .. %v], want [mega-21 .. mega-1020]", mega.Events[0].Payload["id"], mega.Events[999].Payload["id"])
	}
}
