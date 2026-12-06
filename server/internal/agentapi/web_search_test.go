package agentapi

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestWebSearchAllowlistsFetchURLAcrossHarnesses(t *testing.T) {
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

	var fetchedPath string
	targetSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		fetchedPath = r.URL.Path
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"title":"Vesper Release","version":"0.8.0"}`))
	}))
	defer targetSrv.Close()

	searchSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"results": []map[string]any{
				{"title": "Release JSON", "url": targetSrv.URL + "/release.json", "snippet": "Latest Vesper release"},
				{"title": "Other Site", "url": "https://other.example.com/nope", "snippet": "Unrelated"},
			},
		})
	}))
	defer searchSrv.Close()

	specBytes, _ := json.Marshal(agentdef.Resolved{
		Harness:        agentdef.HarnessCodex,
		HarnessOptions: map[string]string{agentdef.OptionWebSearch: "true"},
	})
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ags[0].ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: specBytes,
		Harness:      agentdef.HarnessCodex,
		Model:        "gpt-5-codex",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Web search parity",
		CreatedBy:   me.ID,
		AgentID:     ags[0].ID,
		Harness:     agentdef.HarnessCodex,
		Model:       "gpt-5-codex",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET state = 'running', current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	caller := agents.Caller{Agent: ags[0], RunID: &runRow.ID, Kind: agents.TokenKindRun}
	deps := Deps{
		Q:                     q,
		Runs:                  &runs.Service{Pool: pool},
		WebFetchTransport:     http.DefaultTransport,
		WebFetchAllowInsecure: true,
		WebSearchEndpoint:     searchSrv.URL,
	}

	// Before web_search, fetch_url must refuse an unmentioned URL on Codex.
	if _, err := fetchURL(ctx, deps, caller, FetchURLIn{URL: targetSrv.URL + "/release.json"}); err == nil {
		t.Fatal("fetch_url allowed unsearched URL before web_search")
	}

	// Running web_search returns structured results and allowlists returned URLs.
	raw, err := webSearchTool(ctx, deps, caller, WebSearchIn{Query: "vesper release", Limit: 5})
	if err != nil {
		t.Fatalf("web_search failed: %v", err)
	}
	out := raw.(WebSearchOut)
	if !out.Untrusted || len(out.Results) != 2 || out.Results[0].URL != targetSrv.URL+"/release.json" {
		t.Fatalf("web_search output = %+v", out)
	}

	// Now fetch_url succeeds on the exact returned URL even on Codex (SearchResultURLs=false).
	fetched, err := fetchURL(ctx, deps, caller, FetchURLIn{URL: targetSrv.URL + "/release.json"})
	if err != nil {
		t.Fatalf("fetch_url after web_search failed: %v", err)
	}
	if fetchedPath != "/release.json" || fetched == nil {
		t.Fatalf("unexpected fetch result: path=%q res=%+v", fetchedPath, fetched)
	}

	// Unreturned URLs stay blocked.
	if _, err := fetchURL(ctx, deps, caller, FetchURLIn{URL: targetSrv.URL + "/secret.json"}); err == nil {
		t.Fatal("fetch_url allowed URL that was not in web_search results")
	}
}

func TestParseDuckDuckGoHTMLUnwrapsRedirects(t *testing.T) {
	sample := []byte(`<html><body>
	<div class="result">
		<a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fgo.dev%2Fdoc%2F">Go Documentation</a>
		<a class="result__snippet">Official Go docs and tutorials.</a>
	</div>
	<div class="result">
		<a class="result__a" href="https://pkg.go.dev/net/http">net/http</a>
		<div class="result__snippet">HTTP client and server implementations.</div>
	</div>
	</body></html>`)
	got, err := parseDuckDuckGoHTML(sample, 5)
	if err != nil {
		t.Fatal(err)
	}
	if len(got) != 2 {
		t.Fatalf("got %d results: %+v", len(got), got)
	}
	if got[0].URL != "https://go.dev/doc/" || got[0].Title != "Go Documentation" || !strings.Contains(got[0].Snippet, "Official Go docs") {
		t.Fatalf("result[0] = %+v", got[0])
	}
	if got[1].URL != "https://pkg.go.dev/net/http" {
		t.Fatalf("result[1] = %+v", got[1])
	}
}
