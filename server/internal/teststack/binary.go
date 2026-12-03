package teststack

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/cookiejar"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/httpapi"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

var (
	binDirOnce sync.Once
	binDirPath string
	binDirErr  error

	buildVesperOnce = sync.OnceValues(func() (string, error) {
		return buildBinary("vesper", "github.com/liamphmurphy/vesper/server/cmd/vesper")
	})
	buildHarnessOnce = sync.OnceValues(func() (string, error) {
		return buildBinary("fake-harness", "github.com/liamphmurphy/vesper/server/cmd/fake-harness")
	})
)

func sharedBinDir() (string, error) {
	binDirOnce.Do(func() {
		binDirPath, binDirErr = os.MkdirTemp("", "vesper-teststack-bins-")
	})
	return binDirPath, binDirErr
}

// CleanupBinaries removes the shared temp directory created by BuildVesper /
// BuildFakeHarness. Call from TestMain after m.Run().
func CleanupBinaries() {
	if binDirPath != "" {
		_ = os.RemoveAll(binDirPath)
	}
}

func buildBinary(name, pkg string) (string, error) {
	dir, err := sharedBinDir()
	if err != nil {
		return "", err
	}
	outPath := filepath.Join(dir, name)
	cmd := exec.Command("go", "build", "-o", outPath, pkg)
	if out, err := cmd.CombinedOutput(); err != nil {
		return "", fmt.Errorf("build %s (%s): %v\n%s", name, pkg, err, string(out))
	}
	return outPath, nil
}

// BuildVesper compiles cmd/vesper once per test binary and returns its path.
func BuildVesper() (string, error) { return buildVesperOnce() }

// BuildFakeHarness compiles cmd/fake-harness once per test binary and returns its path.
func BuildFakeHarness() (string, error) { return buildHarnessOnce() }

// BinaryOptions configures a real multi-process Vesper stack (vesper serve +
// optional vesper runner) backed by throwaway Postgres 17.
type BinaryOptions struct {
	// NoSignIn sets VESPER_NO_SIGNIN=true when true; default false enforces cookie auth.
	NoSignIn bool
	// WithRunner launches a real `vesper runner` subprocess with RUNNER_BACKEND=fake.
	WithRunner bool
	// FakeHarnessMode sets FAKE_HARNESS_MODE on the runner subprocess (default "chat").
	FakeHarnessMode string
	// ExtraEnv appends extra KEY=VALUE entries to both serve and runner subprocesses.
	ExtraEnv []string
}

// BinaryStack manages live `vesper serve` and optional `vesper runner` OS
// processes backed by a real throwaway Postgres 17 database.
type BinaryStack struct {
	T           testing.TB
	VesperBin   string
	HarnessBin  string
	BaseURL     string
	Addr        string
	DatabaseURL string
	BlobDir     string
	SecretsKey  string
	Pool        *pgxpool.Pool
	Q           *store.Queries
	Client      *http.Client

	serveLogs  *lockedBuffer
	runnerLogs *lockedBuffer
	baseEnv    []string
}

type lockedBuffer struct {
	mu  sync.Mutex
	buf bytes.Buffer
}

func (b *lockedBuffer) Write(p []byte) (int, error) {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.buf.Write(p)
}

func (b *lockedBuffer) String() string {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.buf.String()
}

// StartBinary compiles cmd/vesper and cmd/fake-harness (cached per test binary),
// launches `vesper serve` (and optionally `vesper runner`) against a throwaway
// Postgres 17 database, and waits until `/api/v1/health` returns 200 OK.
func StartBinary(t testing.TB, opts BinaryOptions) *BinaryStack {
	t.Helper()
	vesperBin, err := BuildVesper()
	if err != nil {
		t.Fatalf("teststack: %v", err)
	}
	harnessBin, err := BuildFakeHarness()
	if err != nil {
		t.Fatalf("teststack: %v", err)
	}

	pool := testdb.New(t)
	dbURL := pool.Config().ConnString()

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("teststack: reserve loopback port: %v", err)
	}
	addr := ln.Addr().String()
	_ = ln.Close()
	baseURL := "http://" + addr

	rootDir := t.TempDir()
	blobDir := filepath.Join(rootDir, "blobs")
	runDir := filepath.Join(rootDir, "runs")
	binShimDir := filepath.Join(rootDir, "shims")
	if err := os.MkdirAll(binShimDir, 0o755); err != nil {
		t.Fatalf("teststack: mkdir shims: %v", err)
	}
	for _, name := range []string{"claude", "codex", "agy"} {
		if err := os.Symlink(harnessBin, filepath.Join(binShimDir, name)); err != nil {
			t.Fatalf("teststack: symlink %s: %v", name, err)
		}
	}

	rawKey := make([]byte, 32)
	if _, err := rand.Read(rawKey); err != nil {
		t.Fatalf("teststack: secrets key: %v", err)
	}
	secretsKey := base64.StdEncoding.EncodeToString(rawKey)

	mode := opts.FakeHarnessMode
	if mode == "" {
		mode = "chat"
	}

	baseEnv := append(os.Environ(),
		"DATABASE_URL="+dbURL,
		"API_ADDR="+addr,
		"PUBLIC_URL="+baseURL,
		"WEB_URL="+baseURL,
		"BLOB_DIR="+blobDir,
		"SECRETS_KEY="+secretsKey,
		"SEED=false",
		fmt.Sprintf("VESPER_NO_SIGNIN=%t", opts.NoSignIn),
		"RUNNER_BACKEND=fake",
		"RUNNER_MCP_URL="+baseURL+"/mcp",
		"RUNNER_DATA_DIR="+runDir,
		"RUNNER_CLAUDE_BIN="+filepath.Join(binShimDir, "claude"),
		"RUNNER_CODEX_BIN="+filepath.Join(binShimDir, "codex"),
		"RUNNER_ANTIGRAVITY_BIN="+filepath.Join(binShimDir, "agy"),
		"FAKE_HARNESS_MODE="+mode,
		"PR_SYNC_INTERVAL=0",
		"MEMORY_CONSOLIDATE_INTERVAL=0",
	)
	baseEnv = append(baseEnv, opts.ExtraEnv...)

	serveLogs := &lockedBuffer{}
	serveCmd := exec.Command(vesperBin, "serve")
	serveCmd.Env = baseEnv
	serveCmd.Stdout = serveLogs
	serveCmd.Stderr = serveLogs
	if err := serveCmd.Start(); err != nil {
		t.Fatalf("teststack: start vesper serve: %v", err)
	}
	serveDone := make(chan error, 1)
	go func() { serveDone <- serveCmd.Wait() }()
	t.Cleanup(func() { stopProcess(serveCmd, serveDone) })

	jar, err := cookiejar.New(nil)
	if err != nil {
		t.Fatalf("teststack: cookiejar: %v", err)
	}
	client := &http.Client{Jar: jar, Timeout: 10 * time.Second}

	// Wait for vesper serve healthcheck to report 200 OK.
	deadline := time.Now().Add(30 * time.Second)
	healthy := false
	for time.Now().Before(deadline) {
		select {
		case err := <-serveDone:
			t.Fatalf("teststack: vesper serve exited early (%v)\nlogs:\n%s", err, serveLogs.String())
		default:
		}
		resp, err := client.Get(baseURL + "/api/v1/health")
		if err == nil {
			_ = resp.Body.Close()
			if resp.StatusCode == http.StatusOK {
				healthy = true
				break
			}
		}
		time.Sleep(100 * time.Millisecond)
	}
	if !healthy {
		t.Fatalf("teststack: vesper serve never became healthy at %s\nlogs:\n%s", baseURL, serveLogs.String())
	}

	runnerLogs := &lockedBuffer{}
	if opts.WithRunner {
		runnerCmd := exec.Command(vesperBin, "runner")
		runnerCmd.Env = baseEnv
		runnerCmd.Stdout = runnerLogs
		runnerCmd.Stderr = runnerLogs
		if err := runnerCmd.Start(); err != nil {
			t.Fatalf("teststack: start vesper runner: %v", err)
		}
		runnerDone := make(chan error, 1)
		go func() { runnerDone <- runnerCmd.Wait() }()
		t.Cleanup(func() { stopProcess(runnerCmd, runnerDone) })

		// Wait until the runner registers its heartbeat in runners.
		rDeadline := time.Now().Add(15 * time.Second)
		registered := false
		for time.Now().Before(rDeadline) {
			select {
			case err := <-runnerDone:
				t.Fatalf("teststack: vesper runner exited early (%v)\nlogs:\n%s", err, runnerLogs.String())
			default:
			}
			var n int
			if err := pool.QueryRow(context.Background(), `SELECT count(*) FROM runners`).Scan(&n); err == nil && n > 0 {
				registered = true
				break
			}
			time.Sleep(100 * time.Millisecond)
		}
		if !registered {
			t.Fatalf("teststack: vesper runner never registered heartbeat\nrunner logs:\n%s\nserve logs:\n%s", runnerLogs.String(), serveLogs.String())
		}
	}

	return &BinaryStack{
		T:           t,
		VesperBin:   vesperBin,
		HarnessBin:  harnessBin,
		BaseURL:     baseURL,
		Addr:        addr,
		DatabaseURL: dbURL,
		BlobDir:     blobDir,
		SecretsKey:  secretsKey,
		Pool:        pool,
		Q:           store.New(pool),
		Client:      client,
		serveLogs:   serveLogs,
		runnerLogs:  runnerLogs,
		baseEnv:     baseEnv,
	}
}

// RunCLI executes a compiled `vesper <args...>` subcommand configured against
// this BinaryStack's database, API address, and blob directory.
func (b *BinaryStack) RunCLI(args ...string) (string, string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, b.VesperBin, args...)
	cmd.Env = b.baseEnv
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	return stdout.String(), stderr.String(), err
}

// ServeLogs returns captured stdout/stderr from the vesper serve subprocess.
func (b *BinaryStack) ServeLogs() string { return b.serveLogs.String() }

// RunnerLogs returns captured stdout/stderr from the vesper runner subprocess.
func (b *BinaryStack) RunnerLogs() string { return b.runnerLogs.String() }

// DoJSON sends an HTTP request to b.BaseURL + path using b.Client (carrying session cookies).
func (b *BinaryStack) DoJSON(method, path string, body any) (int, []byte) {
	b.T.Helper()
	var rd io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			b.T.Fatalf("teststack: marshal body: %v", err)
		}
		rd = bytes.NewReader(raw)
	}
	req, err := http.NewRequest(method, b.BaseURL+path, rd)
	if err != nil {
		b.T.Fatalf("teststack: new request: %v", err)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	resp, err := b.Client.Do(req)
	if err != nil {
		b.T.Fatalf("teststack: %s %s: %v", method, path, err)
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(resp.Body)
	if err != nil {
		b.T.Fatalf("teststack: read response: %v", err)
	}
	return resp.StatusCode, raw
}

// SignInViaCLI runs `vesper sign-in-link -code` and redeems the one-time code
// into b.Client's cookie jar.
func (b *BinaryStack) SignInViaCLI() string {
	b.T.Helper()
	stdout, stderr, err := b.RunCLI("sign-in-link", "-code")
	if err != nil {
		b.T.Fatalf("vesper sign-in-link -code failed: %v\nstdout: %s\nstderr: %s", err, stdout, stderr)
	}
	code := strings.TrimSpace(stdout)
	if code == "" {
		b.T.Fatalf("vesper sign-in-link -code returned empty code")
	}
	noRedirect := &http.Client{
		Jar:     b.Client.Jar,
		Timeout: b.Client.Timeout,
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	resp, err := noRedirect.Get(b.BaseURL + httpapi.SignInPath + "?code=" + code)
	if err != nil {
		b.T.Fatalf("redeem sign-in code: %v", err)
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusSeeOther || resp.Header.Get("Location") != "/" {
		b.T.Fatalf("redeem sign-in code status = %d (Location=%q), want 303 -> /", resp.StatusCode, resp.Header.Get("Location"))
	}
	return code
}

func stopProcess(cmd *exec.Cmd, done <-chan error) {
	if cmd == nil || cmd.Process == nil {
		return
	}
	_ = cmd.Process.Signal(syscall.SIGTERM)
	select {
	case <-done:
	case <-time.After(5 * time.Second):
		_ = cmd.Process.Kill()
		<-done
	}
}
