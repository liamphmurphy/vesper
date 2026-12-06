package runner_test

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/httpapi"
	"github.com/liamphmurphy/vesper/server/internal/runner"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type env struct {
	t      *testing.T
	ctx    context.Context
	pool   *pgxpool.Pool
	q      *store.Queries
	ws     uuid.UUID
	me     store.User
	runs   *runs.Service
	runner *runner.Runner
	dir    string
	// harness holds this test's fake-harness settings (FAKE_HARNESS_MODE
	// and the like) and its PATH; see setenv.
	harness *harnessEnv
}

func setup(t *testing.T) env { return setupWith(t, nil) }

// backendFor builds a backend given the fake harness binary path and the
// test server's URL; nil means the fake backend.
type backendFor func(t *testing.T, dir, bin, url string) (runner.Backend, string)

func setupWith(t *testing.T, mk backendFor) env {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	k := make([]byte, 32)
	_, _ = rand.Read(k)
	box, _ := secrets.NewBox(base64.StdEncoding.EncodeToString(k))
	sec := &secrets.Service{Q: q, Box: box}
	rs := &runs.Service{Pool: pool, Secrets: sec, Artifacts: arts, Poll: 20 * time.Millisecond}
	logger := slog.New(slog.NewTextHandler(io.Discard, nil))
	srv := &httpapi.Server{Version: "test", Pool: pool, Q: q, Artifacts: arts, Secrets: sec,
		Agents: &agents.Service{Pool: pool}, Runs: rs, Wiki: &wiki.Service{Pool: pool, Artifacts: arts}, Log: logger}
	ts := httptest.NewUnstartedServer(srv.Handler())
	if mk != nil {
		// Containers call in as host.docker.internal; the MCP server refuses
		// non-local Host headers on a loopback listener (DNS rebinding).
		l, err := net.Listen("tcp", "0.0.0.0:0")
		if err != nil {
			t.Fatal(err)
		}
		ts.Listener.Close()
		ts.Listener = l
	}
	ts.Start()
	releaseOnCleanup(t, ts.Close)

	dir := t.TempDir()
	bin := filepath.Join(dir, "fake-claude")
	built := hostHarness
	if mk != nil { // the binary runs inside a Linux container
		built = linuxHarness
	}
	src, err := built()
	if err != nil {
		t.Fatal(err)
	}
	if err := linkOrCopy(src, bin); err != nil {
		t.Fatal(err)
	}
	// Belt and braces: only the fake can be found as claude or codex, so a
	// bug in binary substitution can't reach a real, logged-in CLI.
	for _, name := range []string{"claude", "codex", "agy"} {
		if err := os.Symlink(bin, filepath.Join(dir, name)); err != nil {
			t.Fatal(err)
		}
	}
	git, err := exec.LookPath("git")
	if err != nil {
		t.Skip("git not installed")
	}
	// Only git itself is linked in; its directory may hold real CLIs too.
	if err := os.Symlink(git, filepath.Join(dir, "git")); err != nil {
		t.Fatal(err)
	}
	safe := dir + ":/usr/bin:/bin"
	for _, p := range filepath.SplitList(safe)[1:] {
		for _, name := range []string{"claude", "codex", "agy"} {
			if _, err := os.Stat(filepath.Join(p, name)); err == nil {
				t.Fatalf("a real %s is on the test PATH (%s); refusing to run", name, p)
			}
		}
	}
	henv := &harnessEnv{vars: map[string]string{"PATH": safe}}
	var backend runner.Backend = &runner.Fake{Dir: filepath.Join(dir, "work"), Bins: map[string]string{"claude": bin, "codex": bin, "agy": filepath.Join(dir, "agy")}, Env: henv.environ}
	mcpURL := ts.URL + "/mcp"
	if mk != nil {
		// Other backends take their environment from this process.
		t.Setenv("PATH", safe)
		backend, mcpURL = mk(t, dir, bin, ts.URL)
	}
	r := &runner.Runner{
		Cfg:     runner.Config{ID: "test-runner", MaxConcurrent: 2, MCPURL: mcpURL, Grace: 3 * time.Second, Version: "test"},
		Pool:    pool,
		Backend: backend,
		Secrets: sec, Log: logger,
	}
	// Let in-flight turns finish before their workspaces are removed: a turn
	// still writing there fails TempDir's cleanup.
	releaseOnCleanup(t, func() {
		done := make(chan struct{})
		go func() { r.Wait(); close(done) }()
		select {
		case <-done:
		case <-time.After(30 * time.Second):
			t.Error("runner work still running 30s after the test ended")
		}
	})
	return env{t, ctx, pool, q, ws, me, rs, r, dir, henv}
}

// releaseOnCleanup is t.Cleanup(f), but drops f once it has run. A parallel
// test's *testing.T stays reachable until every parallel test in the package
// has finished, and so do the cleanups it ran, so a plain t.Cleanup(ts.Close)
// would keep each test's API server and runner alive for the whole run.
func releaseOnCleanup(t testing.TB, f func()) {
	t.Helper()
	t.Cleanup(func() {
		f()
		f = nil
	})
}

// harnessEnv is one test's environment for the processes its fake backend
// starts. It replaces t.Setenv, which can't be used in parallel tests: the
// process environment is shared by every test in the binary.
type harnessEnv struct {
	mu   sync.Mutex
	vars map[string]string
}

func (h *harnessEnv) set(k, v string) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.vars[k] = v
}

func (h *harnessEnv) environ() []string {
	h.mu.Lock()
	defer h.mu.Unlock()
	out := make([]string, 0, len(h.vars))
	for k, v := range h.vars {
		out = append(out, k+"="+v)
	}
	return out
}

// setenv sets a variable for the harness processes this test starts from
// now on, such as FAKE_HARNESS_MODE, for the rest of the test.
func (e env) setenv(k, v string) {
	e.t.Helper()
	e.harness.set(k, v)
}

// fakeHarnessDir holds the fake harness, built once per test binary for each
// platform; TestMain removes it.
var fakeHarnessDir string

var (
	hostHarness  = sync.OnceValues(func() (string, error) { return buildFakeHarness("host") })
	linuxHarness = sync.OnceValues(func() (string, error) { return buildFakeHarness("linux") })
)

func TestMain(m *testing.M) {
	dir, err := os.MkdirTemp("", "vesper-fake-harness-")
	if err != nil {
		panic(err)
	}
	fakeHarnessDir = dir
	code := m.Run()
	_ = os.RemoveAll(dir)
	os.Exit(code)
}

func buildFakeHarness(platform string) (string, error) {
	bin := filepath.Join(fakeHarnessDir, "fake-harness-"+platform)
	build := exec.Command("go", "build", "-o", bin, "github.com/liamphmurphy/vesper/server/cmd/fake-harness")
	if platform == "linux" {
		build.Env = append(os.Environ(), "GOOS=linux", "CGO_ENABLED=0")
	}
	if out, err := build.CombinedOutput(); err != nil {
		return "", fmt.Errorf("build fake harness: %v\n%s", err, out)
	}
	return bin, nil
}

// linkOrCopy puts the shared fake harness at dst, hard-linked when it can be.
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
		out.Close()
		return err
	}
	return out.Close()
}

// until ticks the runner until cond holds.
func (e env) until(what string, cond func() bool) {
	e.t.Helper()
	for i := 0; i < 300; i++ {
		e.runner.Tick(e.ctx)
		e.runner.Wait()
		if cond() {
			return
		}
		time.Sleep(30 * time.Millisecond)
	}
	rows, _ := e.pool.Query(e.ctx, "SELECT r.kind, r.state, coalesce(r.outcome,''), r.id FROM runs r WHERE r.mode = 'managed'")
	for rows.Next() {
		var k, st, out string
		var id uuid.UUID
		_ = rows.Scan(&k, &st, &out, &id)
		e.t.Logf("%s %s %q events: %s", k, st, out, e.eventTypes(id))
	}
	rows.Close()
	e.t.Fatalf("timed out waiting for %s", what)
}

func (e env) eventTypes(runID uuid.UUID) string {
	evs, _ := e.q.ListRunEvents(e.ctx, store.ListRunEventsParams{RunID: runID, Seq: 0})
	var out []string
	for _, ev := range evs {
		var p map[string]any
		_ = json.Unmarshal(ev.Payload, &p)
		s := ev.Type
		if st, ok := p["state"].(string); ok {
			s += ":" + st
		}
		if tool, ok := p["tool"].(string); ok {
			tool = strings.TrimPrefix(tool, "mcp__vesper__")
			tool = strings.TrimPrefix(tool, "mcp__lazyagents__")
			s += ":" + tool
		}
		out = append(out, s)
	}
	return strings.Join(out, " ")
}

func deref(s *string) string {
	if s == nil {
		return "<nil>"
	}
	return *s
}

func readLog(t *testing.T, path string) []map[string]string {
	t.Helper()
	var out []map[string]string
	raw, _ := os.ReadFile(path)
	for _, l := range strings.Split(strings.TrimSpace(string(raw)), "\n") {
		var m map[string]string
		if json.Unmarshal([]byte(l), &m) == nil {
			out = append(out, m)
		}
	}
	return out
}

// tickUntil doesn't wait for held fake processes to exit.
func (e env) tickUntil(what string, ready func() bool) {
	e.t.Helper()
	deadline := time.Now().Add(15 * time.Second)
	for time.Now().Before(deadline) {
		e.runner.Tick(e.ctx)
		if ready() {
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	e.t.Fatalf("timed out waiting for %s", what)
}

func TestHarnessKeyMapping(t *testing.T) {
	t.Parallel()
	if k, err := runner.HarnessKey(agentdef.Resolved{Harness: agentdef.HarnessClaudeCode}); err != nil || k.Secret != "harness:anthropic" {
		t.Errorf("claude mapping changed: %+v %v", k, err)
	}
	if k, err := runner.HarnessKey(agentdef.Resolved{Harness: agentdef.HarnessCodex}); err != nil || k.Secret != "harness:openai" || len(k.Env) != 2 {
		t.Errorf("codex mapping changed: %+v %v", k, err)
	}
	if k, err := runner.HarnessKey(agentdef.Resolved{Harness: "mystery", Model: "x"}); err == nil {
		t.Errorf("unknown harness resolved to %+v instead of failing", k)
	}
}

func TestHeartbeatAppliesAndLiftsSlotLimit(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.runner.Heartbeat(e.ctx)
	if got := e.runner.Capacity(); got != 2 {
		t.Fatalf("uncapped capacity %d, want MaxConcurrent 2", got)
	}
	one := int32(1)
	if err := e.q.SetRunnerSlotLimit(e.ctx, &one); err != nil {
		t.Fatal(err)
	}
	e.runner.Heartbeat(e.ctx)
	if got := e.runner.Capacity(); got != 1 {
		t.Fatalf("capped capacity %d, want 1", got)
	}
	// A cap above MaxConcurrent never raises it.
	ten := int32(10)
	if err := e.q.SetRunnerSlotLimit(e.ctx, &ten); err != nil {
		t.Fatal(err)
	}
	e.runner.Heartbeat(e.ctx)
	if got := e.runner.Capacity(); got != 2 {
		t.Fatalf("cap above max: capacity %d, want 2", got)
	}
	if err := e.q.SetRunnerSlotLimit(e.ctx, nil); err != nil {
		t.Fatal(err)
	}
	e.runner.Heartbeat(e.ctx)
	if got := e.runner.Capacity(); got != 2 {
		t.Fatalf("lifted capacity %d, want 2", got)
	}
}
