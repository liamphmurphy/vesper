package runner

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"slices"
	"sync"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type stubDepBackend struct {
	*Fake

	mu             sync.Mutex
	installedCalls []stubInstallCall
	prewarmed      []string
	pruned         []string
	dockerProxies  []string
	nixpkgsRev     string
	stats          microvm.CacheStats
}

type stubInstallCall struct {
	runID       string
	flakeRef    string
	packages    []string
	allowUnfree bool
}

func (b *stubDepBackend) InstallNixPackages(_ context.Context, runID, flakeRef string, packages []string, allowUnfree bool) (vmdeps.RequestProgress, error) {
	b.mu.Lock()
	b.installedCalls = append(b.installedCalls, stubInstallCall{
		runID:       runID,
		flakeRef:    flakeRef,
		packages:    append([]string(nil), packages...),
		allowUnfree: allowUnfree,
	})
	b.mu.Unlock()
	pkgs := make([]vmdeps.PackageProgress, 0, len(packages))
	for _, p := range packages {
		pkgs = append(pkgs, vmdeps.PackageProgress{Name: p, Status: "installed", CacheState: "hit"})
	}
	return vmdeps.RequestProgress{Packages: pkgs, DurationMs: 42, Message: "Installed from stub cache"}, nil
}

func (b *stubDepBackend) ListRunNixPackages(_ context.Context, _ string) ([]string, error) {
	return nil, nil
}

func (b *stubDepBackend) PrewarmNixPackage(_ context.Context, _, attr string) (vmdeps.PackageProgress, error) {
	b.mu.Lock()
	b.prewarmed = append(b.prewarmed, attr)
	b.stats.NixClosures++
	b.mu.Unlock()
	return vmdeps.PackageProgress{Name: attr, Status: "installed", CacheState: "miss"}, nil
}

func (b *stubDepBackend) CacheStats() microvm.CacheStats {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.stats
}

func (b *stubDepBackend) PruneCache(kind string) (int64, int, error) {
	b.mu.Lock()
	b.pruned = append(b.pruned, kind)
	b.mu.Unlock()
	return 4096, 3, nil
}

func (b *stubDepBackend) SetNixpkgsRev(rev string) {
	b.mu.Lock()
	b.nixpkgsRev = rev
	b.mu.Unlock()
}

func (b *stubDepBackend) StartDockerProxy(_ context.Context, runID, _, _ string) (*TurnDocker, error) {
	b.mu.Lock()
	b.dockerProxies = append(b.dockerProxies, runID)
	b.mu.Unlock()
	return &TurnDocker{
		Env:  map[string]string{"DOCKER_HOST": "tcp://127.0.0.1:2375"},
		Stop: func() {},
	}, nil
}

func TestVMDepsTickInstallsApprovedPackagesAndCapability(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ag, err := q.ListAgents(ctx, me.WorkspaceID)
	if err != nil || len(ag) == 0 {
		t.Fatalf("list agents: %v (len=%d)", err, len(ag))
	}
	rawVMDeps, _ := json.Marshal(vmdeps.PersonaConfig{
		NixPolicy: vmdeps.NixPolicyAsk,
		Docker:    vmdeps.CapModeAsk,
		Unfree:    vmdeps.CapModeAllow,
		Mac:       vmdeps.CapModeOff,
	})
	persona, err := q.CreatePersona(ctx, store.CreatePersonaParams{
		WorkspaceID: me.WorkspaceID,
		UserID:      me.ID,
		Name:        "Rusty",
		Tone:        "concise",
		Color:       "#5b8def",
		CanCode:     true,
		Repos:       []string{},
		VmDeps:      rawVMDeps,
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "VM Deps Runner Test",
		CreatedBy:   me.ID,
		AgentID:     ag[0].ID,
		Harness:     "claude-code",
		Model:       "test",
		PersonaID:   &persona.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ag[0].ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "claude-code",
		Model:        "test",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	runID := runRow.ID

	stub := &stubDepBackend{
		Fake:  &Fake{Dir: t.TempDir()},
		stats: microvm.CacheStats{TotalBytes: 1024, NixClosures: 2, Buckets: []microvm.CacheBucketStats{{Kind: "nix", Bytes: 1024, Hits: 4, Misses: 1}}},
	}
	r := &Runner{
		Cfg:     Config{ID: "runner-vmdeps-test"},
		Pool:    pool,
		Backend: stub,
		Log:     slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	r.heartbeat(ctx)

	// 1. Approved Nix package install request.
	pkgReq, err := q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID:   me.WorkspaceID,
		UserID:        me.ID,
		ChatID:        chat.ID,
		RunID:         &runID,
		PersonaID:     &persona.ID,
		Kind:          vmdeps.KindNixPackages,
		Packages:      []string{"rustc", "cargo"},
		FlakeRef:      "github:NixOS/nixpkgs/" + vmdeps.DefaultNixpkgsRev,
		Reason:        "Run cargo test",
		State:         vmdeps.StateApproved,
		DecisionScope: vmdeps.ScopeOnce,
		Progress:      []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}
	// 2. Approved vm:docker capability request.
	capReq, err := q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID:   me.WorkspaceID,
		UserID:        me.ID,
		ChatID:        chat.ID,
		RunID:         &runID,
		PersonaID:     &persona.ID,
		Kind:          vmdeps.KindCapability,
		Packages:      []string{},
		Capability:    vmdeps.CapDocker,
		Reason:        "Run Testcontainers",
		State:         vmdeps.StateApproved,
		DecisionScope: vmdeps.ScopeChat,
		Progress:      []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}

	r.tickVMDependencies(ctx)
	r.wg.Wait()

	gotPkg, err := q.GetVMDependencyRequest(ctx, pkgReq.ID)
	if err != nil {
		t.Fatal(err)
	}
	if gotPkg.State != vmdeps.StateInstalled {
		t.Fatalf("pkg request state = %q, want installed (progress=%s)", gotPkg.State, string(gotPkg.Progress))
	}
	if len(stub.installedCalls) != 1 || !slices.Equal(stub.installedCalls[0].packages, []string{"rustc", "cargo"}) {
		t.Fatalf("unexpected InstallNixPackages calls: %+v", stub.installedCalls)
	}
	if !stub.installedCalls[0].allowUnfree {
		t.Fatalf("expected allowUnfree=true from persona config")
	}

	gotCap, err := q.GetVMDependencyRequest(ctx, capReq.ID)
	if err != nil {
		t.Fatal(err)
	}
	if gotCap.State != vmdeps.StateInstalled {
		t.Fatalf("cap request state = %q, want installed (progress=%s)", gotCap.State, string(gotCap.Progress))
	}
	if len(stub.dockerProxies) != 1 || stub.dockerProxies[0] != runID.String() {
		t.Fatalf("expected StartDockerProxy for %s, got %+v", runID, stub.dockerProxies)
	}

	grants, err := q.ListChatVMGrants(ctx, chat.ID)
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, g := range grants {
		seen[g.Kind+":"+g.Value] = true
	}
	for _, want := range []string{"nix_package:rustc", "nix_package:cargo", "capability:vm:docker"} {
		if !seen[want] {
			t.Fatalf("missing grant %q in %+v", want, grants)
		}
	}

	// Verify resolveChatVMDeps sees the grants and persona capability gates.
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runID, chat.ID); err != nil {
		t.Fatal(err)
	}
	resolved := r.resolveChatVMDeps(ctx, runCtx{run: store.Run{ID: runID, WorkspaceID: me.WorkspaceID, Purpose: "chat"}})
	if !resolved.hasCapability(vmdeps.CapDocker) {
		t.Fatalf("expected vm:docker active after chat grant")
	}
	if !resolved.hasCapability(vmdeps.CapUnfree) {
		t.Fatalf("expected vm:unfree active from persona allow")
	}
	if resolved.hasCapability(vmdeps.CapMac) {
		t.Fatalf("expected vm:mac inactive when persona has off")
	}
}

func TestVMDepsTickRunsCacheJobsAndUpdatesHeartbeat(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	stub := &stubDepBackend{
		Fake:  &Fake{Dir: t.TempDir()},
		stats: microvm.CacheStats{TotalBytes: 2048, NixClosures: 1, Buckets: []microvm.CacheBucketStats{{Kind: "nix", Bytes: 2048, Hits: 2, Misses: 1}}},
	}
	r := &Runner{
		Cfg:     Config{ID: "runner-cache-test"},
		Pool:    pool,
		Backend: stub,
		Log:     slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	r.heartbeat(ctx)

	prewarmJob, err := q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
		WorkspaceID: me.WorkspaceID,
		Op:          "prewarm_package",
		Target:      "ffmpeg",
		FlakeRef:    "github:NixOS/nixpkgs/" + vmdeps.DefaultNixpkgsRev,
	})
	if err != nil {
		t.Fatal(err)
	}
	pruneJob, err := q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
		WorkspaceID: me.WorkspaceID,
		Op:          "prune_cache",
		Target:      "nix",
		FlakeRef:    "",
	})
	if err != nil {
		t.Fatal(err)
	}

	r.tickRunnerCacheJobs(ctx)
	r.wg.Wait()

	if !slices.Equal(stub.prewarmed, []string{"ffmpeg"}) {
		t.Fatalf("prewarmed = %v, want [ffmpeg]", stub.prewarmed)
	}
	if !slices.Equal(stub.pruned, []string{"nix"}) {
		t.Fatalf("pruned = %v, want [nix]", stub.pruned)
	}

	jobs, err := q.ListRecentRunnerCacheJobs(ctx, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}
	statuses := map[uuid.UUID]string{}
	for _, j := range jobs {
		statuses[j.ID] = j.Status
	}
	if statuses[prewarmJob.ID] != "completed" || statuses[pruneJob.ID] != "completed" {
		t.Fatalf("unexpected job statuses: %+v", statuses)
	}

	// Verify heartbeat persisted cache_stats into runners table.
	var rawStats []byte
	if err := pool.QueryRow(ctx, `SELECT cache_stats FROM runners WHERE id = $1`, r.Cfg.ID).Scan(&rawStats); err != nil {
		t.Fatal(err)
	}
	var got microvm.CacheStats
	if err := json.Unmarshal(rawStats, &got); err != nil {
		t.Fatalf("unmarshal cache_stats %s: %v", string(rawStats), err)
	}
	if got.NixClosures != 2 || got.TotalBytes != 2048 {
		t.Fatalf("unexpected heartbeat cache_stats: %+v", got)
	}
}
