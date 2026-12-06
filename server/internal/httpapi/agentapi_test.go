package httpapi

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type bearer struct {
	token string
	base  http.RoundTripper
}

func (b bearer) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	r.Header.Set("Authorization", "Bearer "+b.token)
	return b.base.RoundTrip(r)
}

// TestAgentAPIOverMCP drives PAY-214 the way an unmanaged Claude Code
// session would: through a real MCP client against the full HTTP handler.
func TestAgentAPIOverMCP(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	staging := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	k := make([]byte, 32)
	_, _ = rand.Read(k)
	box, _ := secrets.NewBox(base64.StdEncoding.EncodeToString(k))
	sec := &secrets.Service{Q: q, Box: box}
	if _, err := sec.Set(ctx, ws, me.ID, secrets.SetInput{Name: "db:staging", Value: staging.Config().ConnString()}); err != nil {
		t.Fatal(err)
	}
	arts := &artifacts.Service{Pool: pool}
	srv := &Server{
		AnonymousAPI: true,
		Version:      "test", Pool: pool, Q: q, Artifacts: arts, Secrets: sec,
		Agents: &agents.Service{Pool: pool}, Log: slog.New(slog.NewTextHandler(io.Discard, nil)),
		Runs: &runs.Service{Pool: pool, Secrets: sec, Artifacts: arts, Poll: 20 * time.Millisecond},
		Wiki: &wiki.Service{Pool: pool, Artifacts: arts},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	atlas, err := q.CreateAgent(ctx, store.CreateAgentParams{WorkspaceID: ws, Name: "Atlas", Handle: "atlas", Role: "Engineer", Status: "idle", Kind: "main"})
	if err != nil {
		t.Fatal(err)
	}
	tok, _, err := agents.IssueToken(ctx, q, atlas.ID, "unmanaged", "test", nil, nil, nil)
	if err != nil {
		t.Fatal(err)
	}

	// No token → 401, before any MCP handshake.
	if res, _ := http.Post(ts.URL+"/mcp", "application/json", strings.NewReader(`{}`)); res.StatusCode != http.StatusUnauthorized {
		t.Fatalf("no token: %d", res.StatusCode)
	}

	client := mcp.NewClient(&mcp.Implementation{Name: "test-agent", Version: "1"}, nil)
	sess, err := client.Connect(ctx, &mcp.StreamableClientTransport{
		Endpoint: ts.URL + "/mcp", HTTPClient: &http.Client{Transport: bearer{tok, http.DefaultTransport}}, DisableStandaloneSSE: true,
	}, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()

	tools, err := sess.ListTools(ctx, nil)
	if err != nil || len(tools.Tools) < 20 {
		t.Fatalf("tools: %d %v", len(tools.Tools), err)
	}

	for _, tl := range tools.Tools {
		if raw, _ := json.Marshal(tl.InputSchema); strings.Contains(string(raw), `"maxItems":16`) {
			t.Errorf("%s describes a UUID as a byte array: %s", tl.Name, raw)
		}
	}

	call := func(name string, args map[string]any) map[string]any {
		t.Helper()
		res, err := sess.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if res.IsError {
			t.Fatalf("%s returned error: %v", name, res.Content[0].(*mcp.TextContent).Text)
		}
		out := map[string]any{}
		raw, _ := json.Marshal(res.StructuredContent)
		_ = json.Unmarshal(raw, &out)
		return out
	}
	callErr := func(name string, args map[string]any) string {
		t.Helper()
		res, err := sess.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if !res.IsError {
			t.Fatalf("%s should have failed", name)
		}
		return res.Content[0].(*mcp.TextContent).Text
	}

	who := call("whoami", nil)
	if who["handle"] != "atlas" || who["session"] != "unmanaged" {
		t.Fatalf("whoami = %v", who)
	}

	// Memory (docs/dev/plan.md §12): Atlas writes what it learned; shared pages
	// become suggestions.
	if w := call("write_note", map[string]any{"path": "agents/atlas/Partition rollback gotchas",
		"body": "Detaching a partition locks the parent; see [[Payments/Runbooks/Partitions]]."}); w["state"] != "published" {
		t.Fatalf("write_note = %v", w)
	}
	if w := call("write_note", map[string]any{"path": "Payments/Runbooks/Partitions", "body": "Draft"}); w["state"] != "suggested" {
		t.Fatalf("shared write_note = %v", w)
	}
	if msg := callErr("write_note", map[string]any{"path": "agents/echo/x", "body": "x"}); !strings.Contains(msg, "only write under agents/atlas/") {
		t.Fatalf("cross-namespace = %q", msg)
	}
	if pg := call("read_page", map[string]any{"ref": "[[Partition rollback gotchas]]"}); pg["path"] != "agents/atlas/Partition rollback gotchas" || len(pg["links"].([]any)) != 1 {
		t.Fatalf("read_page = %v", pg)
	}
	if hits := call("search_knowledge", map[string]any{"q": "partition", "kinds": []string{"note"}}); len(hits["results"].([]any)) == 0 {
		t.Fatalf("search_knowledge = %v", hits)
	}

	// The REST mirror works with the same token; a revoked token stops at once.
	req, _ := http.NewRequest("POST", ts.URL+"/api/v1/agent/tools/whoami", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	if res, _ := http.DefaultClient.Do(req); res.StatusCode != http.StatusOK {
		t.Fatalf("REST mirror: %d", res.StatusCode)
	}
	tid := mustTokenID(t, q, atlas.ID)
	if err := agents.RevokeToken(ctx, q, atlas.ID, tid); err != nil {
		t.Fatal(err)
	}
	req, _ = http.NewRequest("POST", ts.URL+"/api/v1/agent/tools/whoami", nil)
	req.Header.Set("Authorization", "Bearer "+tok)
	if res, _ := http.DefaultClient.Do(req); res.StatusCode != http.StatusUnauthorized {
		t.Fatalf("revoked REST: %d", res.StatusCode)
	}
	if _, err := sess.CallTool(ctx, &mcp.CallToolParams{Name: "whoami"}); err == nil {
		t.Fatal("revoked token still works over MCP")
	}
}

func mustTokenID(t *testing.T, q *store.Queries, agentID [16]byte) [16]byte {
	t.Helper()
	toks, err := q.ListAgentTokens(context.Background(), agentID)
	if err != nil || len(toks) == 0 {
		t.Fatal("no token")
	}
	return toks[0].ID
}
