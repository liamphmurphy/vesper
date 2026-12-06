package httpapi

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// Each caller kind is served its own tool set and instructions.
func TestMCPProfiles(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	atlas, err := agents.EnsureAssistant(ctx, q, ws)
	if err != nil {
		t.Fatal(err)
	}
	srv := &Server{
		AnonymousAPI: true,
		Version:      "test", Pool: pool, Q: q, Artifacts: arts, Agents: &agents.Service{Pool: pool},
		Log:  slog.New(slog.NewTextHandler(io.Discard, nil)),
		Runs: &runs.Service{Pool: pool, Artifacts: arts},
		Wiki: &wiki.Service{Pool: pool, Artifacts: arts},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	mkRun := func(purpose string) string {
		t.Helper()
		run, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{}`), Harness: "claude", Model: "test", Purpose: purpose})
		if err != nil {
			t.Fatal(err)
		}
		tok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles", &run.ID, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		return tok
	}
	unmanaged, _, _ := agents.IssueToken(ctx, q, atlas.ID, "unmanaged", "profiles", nil, nil, nil)

	var all []string
	for _, tl := range agentapi.Tools {
		all = append(all, tl.Name)
	}
	chatTools := slices.Clone(runs.ChatTools)

	connect := func(tok string) *mcp.ClientSession {
		t.Helper()
		client := mcp.NewClient(&mcp.Implementation{Name: "test-agent", Version: "1"}, nil)
		sess, err := client.Connect(ctx, &mcp.StreamableClientTransport{
			Endpoint: ts.URL + "/mcp", HTTPClient: &http.Client{Transport: bearer{tok, http.DefaultTransport}}, DisableStandaloneSSE: true,
		}, nil)
		if err != nil {
			t.Fatal(err)
		}
		releaseOnCleanup(t, func() { _ = sess.Close() })
		return sess
	}
	names := func(sess *mcp.ClientSession) []string {
		t.Helper()
		res, err := sess.ListTools(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, tl := range res.Tools {
			out = append(out, tl.Name)
		}
		slices.Sort(out)
		return out
	}
	check := func(label string, sess *mcp.ClientSession, want []string) {
		t.Helper()
		want = slices.Sorted(slices.Values(want))
		if got := names(sess); !slices.Equal(got, want) {
			t.Errorf("%s tools = %v, want %v", label, got, want)
		}
	}

	check("chat without Code Mode", connect(mkRun("chat")), slices.DeleteFunc(slices.Clone(chatTools), func(n string) bool { return slices.Contains(agentdef.CodeModeTools, n) }))
	// Claude Code defers MCP tools behind tool search unless the server marks
	// them alwaysLoad: the tools nearly every turn starts with are marked, and
	// coding turns additionally mark code-graph search tools alwaysLoad so agents
	// call them in one shot instead of paying a discovery turn (LAZYAGENTS-254).
	alwaysLoad := func(sess *mcp.ClientSession) []string {
		t.Helper()
		res, err := sess.ListTools(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, tl := range res.Tools {
			if tl.Meta["anthropic/alwaysLoad"] == true {
				out = append(out, tl.Name)
			}
		}
		slices.Sort(out)
		return out
	}
	for _, name := range slices.Concat(agentdef.EagerVesperTools, agentdef.EagerCodeVesperTools, agentdef.EagerCoordinatorVesperTools) {
		if !slices.Contains(all, name) {
			t.Errorf("eager tool %s isn't a Vesper tool", name)
		}
	}
	if got, want := alwaysLoad(connect(mkRun("chat"))), []string{"request_push", "run_subagent", "run_subagents", "set_chat_title"}; !slices.Equal(got, want) {
		t.Errorf("non-coding chat alwaysLoad tools = %v, want %v", got, want)
	}
	codingChatRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  ws,
		AgentID:      atlas.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: json.RawMessage(`{"scopes":[{"scope":"repo:read","mode":"allowed"}]}`),
		Harness:      "claude",
		Model:        "test",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	codingChatTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-code", &codingChatRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	wantCodingChatAlways := []string{"code_callers", "code_definition", "code_grep", "code_search", "code_symbols", "request_push", "run_subagent", "run_subagents", "set_chat_title"}
	if got := alwaysLoad(connect(codingChatTok)); !slices.Equal(got, wantCodingChatAlways) {
		t.Errorf("coding chat alwaysLoad tools = %v, want %v", got, wantCodingChatAlways)
	}
	scriptRun, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{"harness_options":{"code_mode":"true"}}`), Harness: "claude", Model: "test", Purpose: "chat"})
	if err != nil {
		t.Fatal(err)
	}
	scriptTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-script", &scriptRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	scriptSess := connect(scriptTok)
	check("chat with Code Mode", scriptSess, chatTools)
	if got, want := alwaysLoad(scriptSess), []string{"request_push", "run_script", "run_subagent", "run_subagents", "search_tools", "set_chat_title"}; !slices.Equal(got, want) {
		t.Errorf("Code Mode chat alwaysLoad tools = %v, want %v", got, want)
	}
	coordRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  ws,
		AgentID:      atlas.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: json.RawMessage(`{"harness_options":{"code_mode":"true","space_coordinator":"true"}}`),
		Harness:      "claude",
		Model:        "test",
		Purpose:      runs.PurposeSpaceCoordinator,
	})
	if err != nil {
		t.Fatal(err)
	}
	coordTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-coord", &coordRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	coordSess := connect(coordTok)
	check("space_coordinator with Code Mode", coordSess, runs.CoordinatorTools)
	wantCoordAlways := []string{"list_space_threads", "propose_space_memory", "read_thread_digest", "run_script", "run_subagent", "run_subagents", "search_tools", "set_chat_title", "spawn_space_thread", "steer_space_thread", "update_space_thread_state"}
	if got := alwaysLoad(coordSess); !slices.Equal(got, wantCoordAlways) {
		t.Errorf("space_coordinator alwaysLoad tools = %v, want %v", got, wantCoordAlways)
	}
	check("space_coordinator without Code Mode", connect(mkRun(runs.PurposeSpaceCoordinator)), slices.DeleteFunc(slices.Clone(runs.CoordinatorTools), func(n string) bool { return slices.Contains(agentdef.CodeModeTools, n) }))
	check("course run", connect(mkRun("learning")), []string{"submit_outline", "submit_lesson", "submit_review"})
	check("workflow step", connect(mkRun("workflow")), []string{"submit_workflow_output", "search_knowledge", "read_page", "read_artifact", "get_backlinks"})
	// A step that reads the web gets nothing from the workspace.
	webRun, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{"harness_options":{"web_search":"true"}}`), Harness: "claude", Model: "test", Purpose: "workflow"})
	if err != nil {
		t.Fatal(err)
	}
	webTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles", &webRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	check("web workflow step", connect(webTok), []string{"submit_workflow_output"})
	check("unmanaged", connect(unmanaged), all)
}
