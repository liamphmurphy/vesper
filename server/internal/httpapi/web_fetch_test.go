package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

func TestFetchURLToolAuthorizationAndParsing(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	tr := &tracker.Service{Pool: pool}
	rs := &runs.Service{Pool: pool, Tracker: tr, Artifacts: arts}

	// Upstream mock public server (JSON template endpoint, HTML page, RSS feed).
	mux := http.NewServeMux()
	mux.HandleFunc("/v1/orgs/northwind/items", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{
			"items": [
				{"title": "Alpha Spec", "url": "https://example.com/a", "remote": true, "publishedAt": "2026-11-29T12:00:00Z"},
				{"title": "Beta Draft", "url": "https://example.com/b", "remote": false, "publishedAt": "2026-11-30T12:00:00Z"},
				{"title": "Old Spec", "url": "https://example.com/old", "remote": true, "publishedAt": "2026-10-01T00:00:00Z"}
			]
		}`))
	})
	mux.HandleFunc("/article", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html")
		_, _ = w.Write([]byte(`<!doctype html><html><head><title>Release Notes</title></head><body><main><p>Version 3 shipped.</p></main></body></html>`))
	})
	mux.HandleFunc("/feed.xml", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/rss+xml")
		_, _ = w.Write([]byte(`<?xml version="1.0"?><rss version="2.0"><channel><title>News</title><item><title>New Entry</title><link>https://example.com/n1</link><pubDate>Mon, 30 Nov 2026 09:00:00 GMT</pubDate></item></channel></rss>`))
	})
	upstream := httptest.NewServer(mux)
	defer upstream.Close()

	srv := &Server{
		AnonymousAPI:          true,
		Pool:                  pool,
		Q:                     q,
		Tracker:               tr,
		Runs:                  rs,
		Artifacts:             arts,
		WebFetchTransport:     upstream.Client().Transport,
		WebFetchAllowInsecure: true,
	}
	handler := srv.Handler()

	call := func(tok string, args map[string]any) (int, map[string]any) {
		t.Helper()
		raw, _ := json.Marshal(args)
		req := httptest.NewRequest("POST", "/api/v1/agent/tools/fetch_url", bytes.NewReader(raw))
		req.Header.Set("Authorization", "Bearer "+tok)
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, req)
		var out map[string]any
		_ = json.Unmarshal(w.Body.Bytes(), &out)
		return w.Code, out
	}

	// Put one template ONLY in space instructions, and a second template + exact URL in the scheduled task prompt.
	spaceTmpl := upstream.URL + "/v1/orgs/{slug}/items"
	promptTmpl := upstream.URL + "/v1/orgs/{org}/items"
	space, err := q.CreateChatSpace(ctx, store.CreateChatSpaceParams{
		WorkspaceID:  ws,
		UserID:       me.ID,
		Name:         "Research Space",
		Color:        "green",
		Instructions: "Allowed template: `" + spaceTmpl + "`.",
		ConnectorIds: []uuid.UUID{},
	})
	if err != nil {
		t.Fatal(err)
	}
	articleURL := upstream.URL + "/article"
	sched := runs.Schedule{Frequency: "daily", AtTime: "09:00", Timezone: "UTC", MonthDay: 1, Weekdays: []int32{}}
	task, err := rs.CreateScheduledTask(ctx, ws, me.ID, runs.ScheduledTaskInput{
		Name:            "Daily Monitor",
		Kind:            "prompt",
		SpaceID:         &space.ID,
		Instructions:    "Check " + articleURL + " and poll " + promptTmpl + " for northwind.",
		FreshChatPerRun: true,
		Enabled:         true,
		Schedule:        sched,
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := rs.RunScheduledTaskNow(ctx, ws, me.ID, task.ID); err != nil {
		t.Fatal(err)
	}
	recent, err := q.RecentScheduledRuns(ctx, store.RecentScheduledRunsParams{WorkspaceID: ws, UserID: me.ID})
	if err != nil || len(recent) != 1 || recent[0].ChatID == nil {
		t.Fatalf("scheduled run: %+v %v", recent, err)
	}
	chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: *recent[0].ChatID, WorkspaceID: ws})
	if err != nil || chat.CurrentRunID == nil {
		t.Fatalf("chat: %+v %v", chat, err)
	}
	runID := *chat.CurrentRunID
	if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: runID, State: "running"}); err != nil {
		t.Fatal(err)
	}
	tok, _, err := agents.IssueToken(ctx, q, chat.AgentID, "run", "chat", &runID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}

	// 1a. Space-instructions URL template with validated slug + projection + since + where.
	code, out := call(tok, map[string]any{
		"url":         spaceTmpl,
		"params":      map[string]any{"slug": "northwind"},
		"items_path":  "items",
		"fields":      map[string]any{"title": "title", "url": "url", "remote": "remote", "published_at": "publishedAt"},
		"since_field": "published_at",
		"since":       "2026-11-25",
		"where":       []any{map[string]any{"field": "remote", "op": "eq", "value": true}},
	})
	if code != 200 {
		t.Fatalf("space template fetch_url = %d %v", code, out)
	}
	items := out["items"].([]any)
	if len(items) != 1 || items[0].(map[string]any)["title"] != "Alpha Spec" {
		t.Fatalf("template items = %v", items)
	}

	// 1b. Scheduled-task prompt URL template with validated slug.
	code, out = call(tok, map[string]any{
		"url":        promptTmpl,
		"params":     map[string]any{"org": "northwind"},
		"items_path": "items",
		"limit":      2,
	})
	if code != 200 || len(out["items"].([]any)) != 2 || out["truncated"] != true {
		t.Fatalf("prompt template fetch_url = %d %v", code, out)
	}

	// 2. Arbitrary exact URL from prompt -> HTML parser.
	code, out = call(tok, map[string]any{"url": articleURL})
	if code != 200 || out["format"] != "html" || out["title"] != "Release Notes" {
		t.Fatalf("exact HTML fetch_url = %d %v", code, out)
	}

	// 3. Exact URL returned in pre-clipping WebSearch links -> RSS parser.
	feedURL := upstream.URL + "/feed.xml"
	addEv := func(typ string, pl map[string]any) {
		raw, _ := json.Marshal(pl)
		if err := q.AddRunEvent(ctx, store.AddRunEventParams{RunID: runID, Type: typ, Payload: raw}); err != nil {
			t.Fatal(err)
		}
	}
	addEv("tool_call", map[string]any{"id": "ws1", "tool": "WebSearch", "input": map[string]any{"query": "news feed"}})
	addEv("tool_result", map[string]any{"id": "ws1", "tool": "WebSearch", "is_error": false, "output": "clipped", "links": []string{feedURL}})

	code, out = call(tok, map[string]any{"url": feedURL})
	if code != 200 || out["format"] != "feed" || len(out["items"].([]any)) != 1 {
		t.Fatalf("WebSearch RSS fetch_url = %d %v", code, out)
	}

	// 4. Security boundaries: unmentioned URL, prefix slicing, invalid slug, local-only mode.
	if code, out := call(tok, map[string]any{"url": upstream.URL + "/unmentioned"}); code != http.StatusConflict || !strings.Contains(fmt.Sprint(out["message"]), "search first") {
		t.Errorf("unmentioned URL = %d %v, want 409 pointing at search results", code, out)
	}
	// Harnesses whose built-in search doesn't expose result URLs still get Vesper's web_search MCP tool.
	if _, err := pool.Exec(ctx, "UPDATE runs SET harness = 'codex' WHERE id = $1", runID); err != nil {
		t.Fatal(err)
	}
	if code, out := call(tok, map[string]any{"url": upstream.URL + "/unmentioned"}); code != http.StatusConflict || !strings.Contains(fmt.Sprint(out["message"]), "web_search") {
		t.Errorf("unmentioned URL on codex = %d %v, want 409 pointing at web_search", code, out)
	}
	if code, _ := call(tok, map[string]any{"url": upstream.URL + "/v1/orgs/{slug}", "params": map[string]any{"slug": "northwind"}}); code != http.StatusConflict {
		t.Errorf("sliced template prefix = %d, want 409", code)
	}
	if code, _ := call(tok, map[string]any{"url": spaceTmpl, "params": map[string]any{"slug": "../evil?d=secret"}}); code != http.StatusUnprocessableEntity {
		t.Errorf("invalid slug = %d, want 422", code)
	}
	// Lock session to local-only -> fetch_url must be refused.
	if _, err := pool.Exec(ctx, "UPDATE chat_sessions SET local_only = true WHERE id = $1", chat.ID); err != nil {
		t.Fatal(err)
	}
	if code, _ := call(tok, map[string]any{"url": articleURL}); code != http.StatusConflict {
		t.Errorf("local-only fetch_url = %d, want 409", code)
	}
}
