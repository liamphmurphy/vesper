package runner

import (
	"context"
	"io"
	"log/slog"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestOversizedHarnessLineFailsWithoutBlockingWriter(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ stream, command string }{
		{"stderr", "head -c 6291456 /dev/zero >&2"},
		{"stdout", "head -c 34603008 /dev/zero"},
	} {
		t.Run(tc.stream, func(t *testing.T) {
			b := &Fake{Dir: t.TempDir()}
			id := uuid.NewString()
			if err := b.EnsureWorkspace(context.Background(), id); err != nil {
				t.Fatal(err)
			}
			p, err := b.Start(context.Background(), id, ExecSpec{Argv: []string{"sh", "-c", tc.command}})
			if err != nil {
				t.Fatal(err)
			}
			defer p.Kill()
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			r := &Runner{Log: slog.New(slog.NewTextHandler(io.Discard, nil))}
			done := make(chan error, 1)
			go func() {
				_, _, _, err := r.runSession(ctx, runCtx{run: store.Run{Purpose: "chat"}}, harness.ClaudeCode{}, p, harness.Workspace{}, harness.Turn{}, nil, 0, nil, nil, nil, false)
				done <- err
			}()
			select {
			case err := <-done:
				if err == nil || !strings.Contains(err.Error(), tc.stream) {
					t.Fatalf("oversized %s returned %v, want a stream error", tc.stream, err)
				}
			case <-time.After(2 * time.Second):
				cancel()
				<-done
				t.Fatal("oversized line stopped draining without stopping the process")
			}
		})
	}
}

type nopWriteCloser struct{}

func (nopWriteCloser) Write(p []byte) (int, error) { return len(p), nil }
func (nopWriteCloser) Close() error                { return nil }

type heldProcess struct {
	killed chan struct{}
	once   sync.Once
}

func (*heldProcess) Stdin() io.WriteCloser { return nopWriteCloser{} }
func (*heldProcess) Stdout() io.Reader     { return strings.NewReader("") }
func (*heldProcess) Stderr() io.Reader     { return strings.NewReader("") }
func (*heldProcess) Interrupt() error      { return nil }
func (p *heldProcess) Kill() error         { p.once.Do(func() { close(p.killed) }); return nil }
func (p *heldProcess) Wait() (int, error)  { <-p.killed; return 137, nil }

func TestWatchdogStopsProcessWhileDatabaseIsBlocked(t *testing.T) {
	t.Parallel()
	for _, runtime := range []bool{false, true} {
		t.Run(map[bool]string{false: "shutdown", true: "runtime"}[runtime], func(t *testing.T) {
			pool := testdb.New(t)
			tx, err := pool.Begin(context.Background())
			if err != nil {
				t.Fatal(err)
			}
			defer tx.Rollback(context.Background())
			if _, err := tx.Exec(context.Background(), "LOCK TABLE runs IN ACCESS EXCLUSIVE MODE"); err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			p := &heldProcess{killed: make(chan struct{})}
			defer p.Kill()
			r := &Runner{Pool: pool, Log: slog.New(slog.NewTextHandler(io.Discard, nil))}
			done := make(chan struct{})
			remaining := time.Duration(0)
			if runtime {
				remaining = 1500 * time.Millisecond
			}
			go func() {
				r.runSession(ctx, runCtx{run: store.Run{ID: uuid.New(), Purpose: "chat"}}, harness.ClaudeCode{}, p, harness.Workspace{}, harness.Turn{}, nil, remaining, nil, nil, nil, false)
				close(done)
			}()
			deadline := time.Now().Add(4 * time.Second)
			for {
				var blocked bool
				err := pool.QueryRow(context.Background(), `SELECT EXISTS(SELECT 1 FROM pg_stat_activity
				 WHERE datname=current_database() AND query LIKE '%-- name: GetRun :one%'
				 AND cardinality(pg_blocking_pids(pid))>0)`).Scan(&blocked)
				if err != nil {
					t.Fatal(err)
				}
				if blocked {
					break
				}
				if time.Now().After(deadline) {
					t.Fatal("watchdog did not query the database")
				}
				time.Sleep(5 * time.Millisecond)
			}
			if !runtime {
				cancel()
			}
			wait := time.Second
			if runtime {
				wait = remaining + time.Second
			}
			select {
			case <-done:
			case <-time.After(wait):
				_ = tx.Rollback(context.Background())
				cancel()
				<-done
				t.Fatal("database wait blocked process cancellation")
			}
		})
	}
}
