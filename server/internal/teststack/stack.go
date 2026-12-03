package teststack

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/cookiejar"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/config"
	"github.com/liamphmurphy/vesper/server/internal/httpapi"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
	"github.com/liamphmurphy/vesper/server/internal/runner"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// Options configures an in-process full-stack integration test environment.
type Options struct {
	// Demo seeds the demo projects/agents/tickets when true; false seeds only the local workspace/user.
	Demo bool
	// RequireAuth enforces real browser session cookies (AnonymousAPI=false).
	RequireAuth bool
	// WithRunner wires an in-process Runner backed by runner.Fake and cmd/fake-harness.
	WithRunner bool
	// ConfigureServer runs before srv.Handler() is mounted.
	ConfigureServer func(*httpapi.Server)
}

// Stack is a live, isolated in-process Vesper stack wired to a real throwaway
// Postgres 17 database, local blob store, SSE hub, HTTP + MCP server, and
// optional Runner.
type Stack struct {
	T              testing.TB
	Ctx            context.Context
	Pool           *pgxpool.Pool
	Q              *store.Queries
	WorkspaceID    uuid.UUID
	User           store.User
	Blobs          *blob.Store
	Bucket         string
	Secrets        *secrets.Service
	Hub            *realtime.Hub
	Agents         *agents.Service
	Tracker        *tracker.Service
	Artifacts      *artifacts.Service
	Runs           *runs.Service
	Wiki           *wiki.Service
	Semantic       *semantic.Service
	MsgBridge      *msgbridge.Service
	Transport      *RecordingTransport
	Checkpoints    *checkpoints.Service
	SkillProposals *skillproposals.Service
	Server         *httpapi.Server
	HTTP           *httptest.Server
	Client         *http.Client
	Runner         *runner.Runner
	WorkDir        string
}

// Start boots an isolated in-process Vesper stack for integration testing.
func Start(t testing.TB, opts Options) *Stack {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)

	blobDir := filepath.Join(t.TempDir(), "blobs")
	blobCfg := config.Blob{
		Dir:            blobDir,
		Buckets:        []string{"artifacts", "run-logs"},
		ArtifactBucket: "artifacts",
	}
	blobs := blob.New(blobCfg)
	if err := blobs.EnsureBuckets(ctx); err != nil {
		t.Fatalf("teststack: ensure blob buckets: %v", err)
	}

	arts := &artifacts.Service{Pool: pool, Blobs: blobs, Bucket: blobCfg.ArtifactBucket}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: opts.Demo, Artifacts: arts}); err != nil {
		t.Fatalf("teststack: seed: %v", err)
	}
	if opts.RequireAuth {
		if _, err := pool.Exec(ctx, `UPDATE users SET claimed_at = COALESCE(claimed_at, now())`); err != nil {
			t.Fatalf("teststack: seal local user claim: %v", err)
		}
	}
	if opts.Demo {
		// Offline tests should never clone external demo repository URLs.
		if _, err := pool.Exec(ctx, `UPDATE projects SET repo_url = NULL`); err != nil {
			t.Fatalf("teststack: clear demo repo_url: %v", err)
		}
	}

	user, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("teststack: get local user: %v", err)
	}
	ws := user.WorkspaceID

	rawKey := make([]byte, 32)
	if _, err := rand.Read(rawKey); err != nil {
		t.Fatalf("teststack: rand key: %v", err)
	}
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("teststack: secrets box: %v", err)
	}
	sec := &secrets.Service{Q: q, Box: box}
	tr := &tracker.Service{Pool: pool}
	ag := &agents.Service{Pool: pool}
	wk := &wiki.Service{Pool: pool, Artifacts: arts, Tracker: tr}
	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	t.Cleanup(func() { sem.Close() })

	hub := realtime.New()
	hctx, cancelHub := context.WithCancel(ctx)
	hubDone := make(chan struct{})
	go func() {
		defer close(hubDone)
		hub.Run(hctx, pool)
	}()
	t.Cleanup(func() {
		cancelHub()
		hub.Close()
		<-hubDone
	})

	transport := NewRecordingTransport("imessage")
	bridge := msgbridge.NewService(pool, transport)
	cpSvc := checkpoints.NewService(pool, filepath.Join(t.TempDir(), "checkpoints"))
	spSvc := skillproposals.NewService(pool)

	rs := &runs.Service{
		Pool:           pool,
		Secrets:        sec,
		Tracker:        tr,
		Artifacts:      arts,
		Poll:           20 * time.Millisecond,
		ModelDiscovery: testModels,
	}

	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	srv := &httpapi.Server{
		AnonymousAPI:   !opts.RequireAuth,
		Events:         hub,
		Version:        "test",
		Checks:         map[string]httpapi.Pinger{"postgres": pool, "blobs": blobs},
		Pool:           pool,
		Q:              q,
		Tracker:        tr,
		Artifacts:      arts,
		Agents:         ag,
		Secrets:        sec,
		Runs:           rs,
		Wiki:           wk,
		Blobs:          blobs,
		ArtifactBucket: blobCfg.ArtifactBucket,
		Semantic:       sem,
		MsgBridge:      bridge,
		Checkpoints:    cpSvc,
		SkillProposals: spSvc,
		Log:            logger,
	}
	if opts.ConfigureServer != nil {
		opts.ConfigureServer(srv)
	}

	ts := httptest.NewServer(srv.Handler())
	t.Cleanup(ts.Close)
	srv.PublicURL = ts.URL

	jar, err := cookiejar.New(nil)
	if err != nil {
		t.Fatalf("teststack: cookiejar: %v", err)
	}
	client := &http.Client{Jar: jar, Timeout: 15 * time.Second}

	st := &Stack{
		T:              t,
		Ctx:            ctx,
		Pool:           pool,
		Q:              q,
		WorkspaceID:    ws,
		User:           user,
		Blobs:          blobs,
		Bucket:         blobCfg.ArtifactBucket,
		Secrets:        sec,
		Hub:            hub,
		Agents:         ag,
		Tracker:        tr,
		Artifacts:      arts,
		Runs:           rs,
		Wiki:           wk,
		Semantic:       sem,
		MsgBridge:      bridge,
		Transport:      transport,
		Checkpoints:    cpSvc,
		SkillProposals: spSvc,
		Server:         srv,
		HTTP:           ts,
		Client:         client,
	}

	if opts.WithRunner {
		st.wireFakeRunner()
	}
	return st
}

func (s *Stack) wireFakeRunner() {
	s.T.Helper()
	fakeBin, err := BuildFakeHarness()
	if err != nil {
		s.T.Fatalf("teststack: %v", err)
	}
	dir := s.T.TempDir()
	bin := filepath.Join(dir, "fake-claude")
	if err := linkOrCopy(fakeBin, bin); err != nil {
		s.T.Fatalf("teststack: link fake-harness: %v", err)
	}
	for _, name := range []string{"claude", "codex", "agy"} {
		if err := os.Symlink(bin, filepath.Join(dir, name)); err != nil {
			s.T.Fatalf("teststack: symlink %s: %v", name, err)
		}
	}
	gitBin, err := exec.LookPath("git")
	if err != nil {
		s.T.Fatalf("teststack: git not installed: %v", err)
	}
	if err := os.Symlink(gitBin, filepath.Join(dir, "git")); err != nil {
		s.T.Fatalf("teststack: symlink git: %v", err)
	}
	safePath := dir + ":/usr/bin:/bin"
	for _, p := range filepath.SplitList(safePath)[1:] {
		for _, name := range []string{"claude", "codex", "agy"} {
			if _, err := os.Stat(filepath.Join(p, name)); err == nil {
				s.T.Fatalf("teststack: real %s found on safe test PATH (%s); refusing to run", name, p)
			}
		}
	}
	s.T.Setenv("PATH", safePath)

	workDir := filepath.Join(dir, "work")
	s.WorkDir = workDir
	backend := &runner.Fake{
		Dir: workDir,
		Bins: map[string]string{
			"claude": bin,
			"codex":  bin,
			"agy":    filepath.Join(dir, "agy"),
		},
	}
	r := &runner.Runner{
		Cfg: runner.Config{
			ID:               "teststack-runner",
			MaxConcurrent:    2,
			MCPURL:           s.HTTP.URL + "/mcp",
			Grace:            3 * time.Second,
			LogBucket:        "run-logs",
			AttachmentBucket: s.Bucket,
			Version:          "test",
		},
		Pool:        s.Pool,
		Backend:     backend,
		Secrets:     s.Secrets,
		Tracker:     s.Tracker,
		Blobs:       s.Blobs,
		Attachments: s.Blobs,
		Checkpoints: s.Checkpoints,
		Events:      s.Hub,
		Log:         slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	s.Runner = r
	s.T.Cleanup(func() {
		done := make(chan struct{})
		go func() {
			r.Wait()
			close(done)
		}()
		select {
		case <-done:
		case <-time.After(30 * time.Second):
			s.T.Error("teststack: runner work still running 30s after test ended")
		}
	})
}

// SignIn mints a real one-time sign-in code in Postgres and redeems it against
// /api/v1/sign-in so s.Client holds a real session cookie.
func (s *Stack) SignIn() string {
	s.T.Helper()
	code, err := auth.NewSignInCode(s.Ctx, s.Q)
	if err != nil {
		s.T.Fatalf("teststack: NewSignInCode: %v", err)
	}
	noRedirect := &http.Client{
		Jar:     s.Client.Jar,
		Timeout: s.Client.Timeout,
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	resp, err := noRedirect.Get(s.HTTP.URL + httpapi.SignInPath + "?code=" + code)
	if err != nil {
		s.T.Fatalf("teststack: redeem sign-in code: %v", err)
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusSeeOther || resp.Header.Get("Location") != "/" {
		s.T.Fatalf("teststack: sign-in returned %d (Location=%q), want 303 -> /", resp.StatusCode, resp.Header.Get("Location"))
	}
	return code
}

// Do sends an HTTP request to /api/v1 + path (or an absolute path starting with
// "/api/" or "/events") using s.Client.
func (s *Stack) Do(method, path string, body any, headers ...map[string]string) (int, []byte) {
	s.T.Helper()
	var rd io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			s.T.Fatalf("teststack: marshal request body: %v", err)
		}
		rd = bytes.NewReader(raw)
	}
	urlPath := path
	if len(path) == 0 || path[0] != '/' {
		urlPath = "/api/v1/" + path
	} else if path != "/events" && (len(path) < 5 || path[:5] != "/api/") {
		urlPath = "/api/v1" + path
	}
	req, err := http.NewRequestWithContext(s.Ctx, method, s.HTTP.URL+urlPath, rd)
	if err != nil {
		s.T.Fatalf("teststack: new request %s %s: %v", method, urlPath, err)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	for _, h := range headers {
		for k, v := range h {
			req.Header.Set(k, v)
		}
	}
	resp, err := s.Client.Do(req)
	if err != nil {
		s.T.Fatalf("teststack: %s %s: %v", method, urlPath, err)
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(resp.Body)
	if err != nil {
		s.T.Fatalf("teststack: read %s %s body: %v", method, urlPath, err)
	}
	return resp.StatusCode, raw
}

// WantJSON executes an HTTP request, asserts the status code, and decodes the
// JSON body into dst (when dst != nil).
func (s *Stack) WantJSON(method, path string, body any, wantCode int, dst any) []byte {
	s.T.Helper()
	code, raw := s.Do(method, path, body)
	if code != wantCode {
		s.T.Fatalf("%s %s = %d, want %d: %s", method, path, code, wantCode, string(raw))
	}
	if dst != nil {
		if err := json.Unmarshal(raw, dst); err != nil {
			s.T.Fatalf("decode %s %s (%T): %v\nbody: %s", method, path, dst, err, string(raw))
		}
	}
	return raw
}

// IssueChatToken creates a running chat run token for chatID (creating a
// running chat run when the chat does not yet have one).
func (s *Stack) IssueChatToken(chatID uuid.UUID) string {
	s.T.Helper()
	chat, err := s.Q.GetChatSession(s.Ctx, store.GetChatSessionParams{ID: chatID, WorkspaceID: s.WorkspaceID})
	if err != nil {
		s.T.Fatalf("teststack: get chat %s: %v", chatID, err)
	}
	var runID uuid.UUID
	if chat.CurrentRunID != nil {
		runID = *chat.CurrentRunID
	} else {
		r, err := s.Q.CreateRun(s.Ctx, store.CreateRunParams{
			WorkspaceID:  s.WorkspaceID,
			AgentID:      chat.AgentID,
			Mode:         "managed",
			State:        "running",
			ResolvedSpec: json.RawMessage(`{}`),
			Harness:      "claude-code",
			Model:        "test",
			Purpose:      "chat",
		})
		if err != nil {
			s.T.Fatalf("teststack: create chat run: %v", err)
		}
		runID = r.ID
		if _, err := s.Pool.Exec(s.Ctx, `UPDATE chat_sessions SET current_run_id = $2 WHERE id = $1`, chat.ID, runID); err != nil {
			s.T.Fatalf("teststack: attach current_run_id: %v", err)
		}
	}
	if _, err := s.Q.SetRunState(s.Ctx, store.SetRunStateParams{ID: runID, State: "running"}); err != nil {
		s.T.Fatalf("teststack: set run running: %v", err)
	}
	tok, _, err := agents.IssueToken(s.Ctx, s.Q, chat.AgentID, "run", "teststack-chat", &runID, nil, nil)
	if err != nil {
		s.T.Fatalf("teststack: issue chat token: %v", err)
	}
	return tok
}

// MCPClient wraps a real Streamable HTTP MCP client connected to /mcp.
type MCPClient struct {
	t    testing.TB
	ctx  context.Context
	sess *mcp.ClientSession
}

type bearerRoundTripper struct {
	token string
	base  http.RoundTripper
}

func (b bearerRoundTripper) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	r.Header.Set("Authorization", "Bearer "+b.token)
	return b.base.RoundTrip(r)
}

// ConnectMCP opens a live MCP client session against s.HTTP.URL + "/mcp".
func (s *Stack) ConnectMCP(token string) *MCPClient {
	s.T.Helper()
	client := mcp.NewClient(&mcp.Implementation{Name: "vesper-teststack", Version: "1"}, nil)
	sess, err := client.Connect(s.Ctx, &mcp.StreamableClientTransport{
		Endpoint:             s.HTTP.URL + "/mcp",
		HTTPClient:           &http.Client{Transport: bearerRoundTripper{token: token, base: http.DefaultTransport}},
		DisableStandaloneSSE: true,
	}, nil)
	if err != nil {
		s.T.Fatalf("teststack: connect MCP: %v", err)
	}
	s.T.Cleanup(func() { _ = sess.Close() })
	return &MCPClient{t: s.T, ctx: s.Ctx, sess: sess}
}

// ToolNames returns the sorted tool names exposed to this MCP session.
func (m *MCPClient) ToolNames() []string {
	m.t.Helper()
	res, err := m.sess.ListTools(m.ctx, nil)
	if err != nil {
		m.t.Fatalf("mcp ListTools: %v", err)
	}
	names := make([]string, 0, len(res.Tools))
	for _, tl := range res.Tools {
		names = append(names, tl.Name)
	}
	slices.Sort(names)
	return names
}

// Call invokes an MCP tool and asserts it succeeds, returning the structured JSON object.
func (m *MCPClient) Call(name string, args map[string]any) map[string]any {
	m.t.Helper()
	res, err := m.sess.CallTool(m.ctx, &mcp.CallToolParams{Name: name, Arguments: args})
	if err != nil {
		m.t.Fatalf("mcp CallTool(%s): %v", name, err)
	}
	if res.IsError {
		var msg string
		if len(res.Content) > 0 {
			if tc, ok := res.Content[0].(*mcp.TextContent); ok {
				msg = tc.Text
			}
		}
		m.t.Fatalf("mcp CallTool(%s) returned error: %s", name, msg)
	}
	out := map[string]any{}
	if res.StructuredContent != nil {
		raw, _ := json.Marshal(res.StructuredContent)
		_ = json.Unmarshal(raw, &out)
	}
	return out
}

// CallErr invokes an MCP tool and asserts it returns an MCP tool error,
// returning the error text.
func (m *MCPClient) CallErr(name string, args map[string]any) string {
	m.t.Helper()
	res, err := m.sess.CallTool(m.ctx, &mcp.CallToolParams{Name: name, Arguments: args})
	if err != nil {
		m.t.Fatalf("mcp CallTool(%s) transport error: %v", name, err)
	}
	if !res.IsError {
		m.t.Fatalf("mcp CallTool(%s) succeeded unexpectedly: %+v", name, res.StructuredContent)
	}
	if len(res.Content) > 0 {
		if tc, ok := res.Content[0].(*mcp.TextContent); ok {
			return tc.Text
		}
	}
	return ""
}

// TickUntil advances the in-process Runner until cond returns true or times out.
func (s *Stack) TickUntil(desc string, cond func() bool) {
	s.T.Helper()
	if s.Runner == nil {
		s.T.Fatal("teststack: TickUntil requires Options{WithRunner: true}")
	}
	for i := 0; i < 300; i++ {
		s.Runner.Tick(s.Ctx)
		s.Runner.Wait()
		if cond() {
			return
		}
		time.Sleep(30 * time.Millisecond)
	}
	s.T.Fatalf("teststack: timed out waiting for %s", desc)
}

// InitBareGitRepo creates a local bare git origin repository with an initial commit.
func InitBareGitRepo(t testing.TB, files map[string]string) string {
	t.Helper()
	seedDir := t.TempDir()
	bareDir := filepath.Join(t.TempDir(), "origin.git")
	runGitIn(t, seedDir, "init", "-q", "-b", "main")
	for name, body := range files {
		full := filepath.Join(seedDir, name)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", full, err)
		}
		if err := os.WriteFile(full, []byte(body), 0o644); err != nil {
			t.Fatalf("write %s: %v", full, err)
		}
	}
	runGitIn(t, seedDir, "add", ".")
	runGitIn(t, seedDir, "commit", "-qm", "initial commit")
	runGitIn(t, filepath.Dir(bareDir), "clone", "-q", "--bare", seedDir, bareDir)
	return bareDir
}

func runGitIn(t testing.TB, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	cmd.Env = append(os.Environ(),
		"GIT_AUTHOR_NAME=Test",
		"GIT_AUTHOR_EMAIL=test@example.com",
		"GIT_COMMITTER_NAME=Test",
		"GIT_COMMITTER_EMAIL=test@example.com",
	)
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v in %s: %v\n%s", args, dir, err, out)
	}
	return string(out)
}

func testModels(_ context.Context, harness, _ string) ([]chatmodels.Model, error) {
	switch harness {
	case agentdef.HarnessClaudeCode:
		return []chatmodels.Model{{ID: "opus-5.5", Default: true, Efforts: slices.Clone(agentdef.Efforts)}}, nil
	case agentdef.HarnessCodex:
		return []chatmodels.Model{{ID: "gpt-5.4", Default: true, Efforts: slices.Clone(agentdef.Efforts)}}, nil
	default:
		return []chatmodels.Model{{ID: "gemini-3-pro", Default: true}}, nil
	}
}

func linkOrCopy(src, dst string) error {
	if os.Link(src, dst) == nil {
		return nil
	}
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.OpenFile(dst, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o755)
	if err != nil {
		return err
	}
	if _, err := io.Copy(out, in); err != nil {
		_ = out.Close()
		return err
	}
	return out.Close()
}
