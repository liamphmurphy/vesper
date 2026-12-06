package runner

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

// slowStartBackend delays Backend.Start past controlTimeout (3s) to reproduce
// premature finalize-context expiration on long-running runner worker jobs.
type slowStartBackend struct {
	Backend
	delay   time.Duration
	failErr error
}

func (b *slowStartBackend) Start(ctx context.Context, runID string, spec ExecSpec) (Process, error) {
	if b.delay > 0 {
		select {
		case <-time.After(b.delay):
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
	if b.failErr != nil {
		return nil, b.failErr
	}
	return b.Backend.Start(ctx, runID, spec)
}

func TestJobFinalizeSurvivesSlowExecution(t *testing.T) {
	// Wait just past controlTimeout (3s) so an entry-scoped finCtx expires
	// before Complete*/Fail* writes back to Postgres.
	slowDuration := controlTimeout + 300*time.Millisecond

	seedRun := func(t *testing.T) (*store.Queries, *Runner, store.Run) {
		t.Helper()
		pool := testdb.New(t)
		ctx := t.Context()
		if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
			t.Fatal(err)
		}
		q := store.New(pool)
		me, err := q.GetLocalUser(ctx)
		if err != nil {
			t.Fatal(err)
		}
		assistant, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
		if err != nil {
			t.Fatal(err)
		}
		run, err := q.CreateRun(ctx, store.CreateRunParams{
			WorkspaceID:  me.WorkspaceID,
			AgentID:      assistant.ID,
			Mode:         "managed",
			State:        "running",
			ResolvedSpec: json.RawMessage(`{}`),
			Harness:      "claude-code",
			Model:        "test",
			Purpose:      "chat",
		})
		if err != nil {
			t.Fatal(err)
		}
		r := &Runner{
			Pool: pool,
			Log:  slog.New(slog.NewTextHandler(io.Discard, nil)),
		}
		return q, r, run
	}

	t.Run("pr_gate_job_completes_after_control_timeout", func(t *testing.T) {
		t.Parallel()
		q, r, run := seedRun(t)
		fake := &Fake{Dir: t.TempDir()}
		r.Backend = fake

		ws := wsID(run)
		repoDir := fake.WorkspaceDir(ws)
		initCodeGraphTestRepo(t, repoDir, map[string]string{
			".vesper/gates.yaml": "version: 1\ncommands:\n  build:\n    - name: Slow build\n      run: sleep 3.3\n",
			"main.go":            "package main\n\nfunc main() {}\n",
		})
		if err := os.WriteFile(filepath.Join(repoDir, "main.go"), []byte("package main\n\nfunc main() { println(\"hi\") }\n"), 0o644); err != nil {
			t.Fatal(err)
		}

		params, err := json.Marshal(agentapi.PRGateRunJobParams{
			Repository:  "https://github.com/acme/demo.git",
			Directory:   ".",
			Branch:      "feat/slow-gate",
			Policy:      prgates.Policy{Preset: prgates.PresetCustom, Build: true},
			PersonaName: "Judy",
		})
		if err != nil {
			t.Fatal(err)
		}
		created, err := q.CreatePRGateJob(t.Context(), store.CreatePRGateJobParams{
			RunID:  run.ID,
			Op:     "run",
			Params: params,
		})
		if err != nil {
			t.Fatal(err)
		}
		claimed, err := q.ClaimNextPRGateJob(t.Context(), run.ID)
		if err != nil {
			t.Fatal(err)
		}
		if claimed.ID != created.ID {
			t.Fatalf("claimed %s, want %s", claimed.ID, created.ID)
		}

		r.runPRGateJob(t.Context(), runCtx{run: run}, claimed, ".")

		got, err := q.GetPRGateJob(t.Context(), created.ID)
		if err != nil {
			t.Fatal(err)
		}
		if got.Status != "completed" {
			t.Fatalf("pr_gate_job status = %q (err=%q), want completed after >controlTimeout execution", got.Status, got.Error)
		}
		var rep prgates.Report
		if err := json.Unmarshal(got.Result, &rep); err != nil {
			t.Fatalf("unmarshal report: %v", err)
		}
		if rep.Status != prgates.StatusPassed {
			t.Fatalf("report status = %q, want passed (%+v)", rep.Status, rep)
		}
	})

	t.Run("codegraph_query_completes_after_control_timeout", func(t *testing.T) {
		t.Parallel()
		q, r, run := seedRun(t)
		fake := &Fake{Dir: t.TempDir()}
		ws := wsID(run)
		initCodeGraphTestRepo(t, fake.WorkspaceDir(ws), map[string]string{
			"hello.go": "package demo\n\nfunc HelloSlow() {}\n",
		})
		// Wrap Fake without exposing *Fake so runCodeGraphGrep exercises Backend.Start.
		r.Backend = &slowStartBackend{Backend: &execFallbackBackend{Backend: fake}, delay: slowDuration}

		params, err := json.Marshal(codegraph.GrepQuery{Pattern: "HelloSlow"})
		if err != nil {
			t.Fatal(err)
		}
		created, err := q.CreateCodeGraphQuery(t.Context(), store.CreateCodeGraphQueryParams{
			RunID:  run.ID,
			Op:     "grep",
			Params: params,
		})
		if err != nil {
			t.Fatal(err)
		}
		claimed, err := q.ClaimNextCodeGraphQuery(t.Context(), run.ID)
		if err != nil {
			t.Fatal(err)
		}

		r.runCodeGraphQuery(t.Context(), runCtx{run: run}, claimed, nil, "")

		got, err := q.GetCodeGraphQuery(t.Context(), created.ID)
		if err != nil {
			t.Fatal(err)
		}
		if got.Status != "completed" {
			t.Fatalf("codegraph_query status = %q (err=%q), want completed after >controlTimeout execution", got.Status, got.Error)
		}
	})

	t.Run("codegraph_query_fails_cleanly_after_control_timeout", func(t *testing.T) {
		t.Parallel()
		q, r, run := seedRun(t)
		fake := &Fake{Dir: t.TempDir()}
		ws := wsID(run)
		initCodeGraphTestRepo(t, fake.WorkspaceDir(ws), map[string]string{
			"hello.go": "package demo\n\nfunc HelloFail() {}\n",
		})
		r.Backend = &slowStartBackend{
			Backend: &execFallbackBackend{Backend: fake},
			delay:   slowDuration,
			failErr: errors.New("sandbox boom"),
		}

		params, err := json.Marshal(codegraph.GrepQuery{Pattern: "HelloFail"})
		if err != nil {
			t.Fatal(err)
		}
		created, err := q.CreateCodeGraphQuery(t.Context(), store.CreateCodeGraphQueryParams{
			RunID:  run.ID,
			Op:     "grep",
			Params: params,
		})
		if err != nil {
			t.Fatal(err)
		}
		claimed, err := q.ClaimNextCodeGraphQuery(t.Context(), run.ID)
		if err != nil {
			t.Fatal(err)
		}

		r.runCodeGraphQuery(t.Context(), runCtx{run: run}, claimed, nil, "")

		got, err := q.GetCodeGraphQuery(t.Context(), created.ID)
		if err != nil {
			t.Fatal(err)
		}
		if got.Status != "failed" {
			t.Fatalf("codegraph_query status = %q (err=%q), want failed after >controlTimeout error", got.Status, got.Error)
		}
	})
}
