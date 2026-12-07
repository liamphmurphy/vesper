package runner

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type stubDepBackend struct {
	*Fake

	mu              sync.Mutex
	installedCalls  []stubInstallCall
	prewarmed       []string
	batchedPrewarms [][]string
	pruned          []string
	lruPruneCalls   int
	lruMaxAge       time.Duration
	lruMaxBytes     int64
	dockerProxies   []string
	nixpkgsRev      string
	stats           microvm.CacheStats
	activeCacheJobs atomic.Int32
	maxCacheJobs    atomic.Int32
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
	cur := b.activeCacheJobs.Add(1)
	defer b.activeCacheJobs.Add(-1)
	for {
		prev := b.maxCacheJobs.Load()
		if cur <= prev || b.maxCacheJobs.CompareAndSwap(prev, cur) {
			break
		}
	}
	b.mu.Lock()
	b.prewarmed = append(b.prewarmed, attr)
	b.stats.NixClosures++
	b.mu.Unlock()
	return vmdeps.PackageProgress{Name: attr, Status: "installed", CacheState: "miss"}, nil
}

func (b *stubDepBackend) PrewarmNixPackages(_ context.Context, _ string, pkgs []string) (vmdeps.RequestProgress, error) {
	cur := b.activeCacheJobs.Add(1)
	defer b.activeCacheJobs.Add(-1)
	for {
		prev := b.maxCacheJobs.Load()
		if cur <= prev || b.maxCacheJobs.CompareAndSwap(prev, cur) {
			break
		}
	}
	b.mu.Lock()
	b.batchedPrewarms = append(b.batchedPrewarms, append([]string(nil), pkgs...))
	b.stats.NixClosures += len(pkgs)
	b.mu.Unlock()
	out := make([]vmdeps.PackageProgress, 0, len(pkgs))
	for _, p := range pkgs {
		out = append(out, vmdeps.PackageProgress{Name: p, Status: "installed", CacheState: "miss"})
	}
	return vmdeps.RequestProgress{Packages: out, Message: "batched prewarm"}, nil
}

func (b *stubDepBackend) PruneCacheLRU(_ string, maxAge time.Duration, maxBytes int64) (int64, int, error) {
	b.mu.Lock()
	b.lruPruneCalls++
	b.lruMaxAge = maxAge
	b.lruMaxBytes = maxBytes
	b.mu.Unlock()
	return 1024, 2, nil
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
	assistant, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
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
		AgentID:     assistant.ID,
		Harness:     "claude-code",
		Model:       "test",
		PersonaID:   &persona.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      assistant.ID,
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
	if stub.maxCacheJobs.Load() > 1 {
		t.Fatalf("cache jobs must run serialized, saw max concurrency %d", stub.maxCacheJobs.Load())
	}
}

type stubChannelResolver struct {
	mu      sync.Mutex
	calls   int
	channel string
	rev     string
	err     error
}

func (s *stubChannelResolver) ResolveChannel(_ context.Context, channel string) (string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.calls++
	s.channel = channel
	if s.err != nil {
		return "", s.err
	}
	return s.rev, nil
}

func TestNixpkgsAutoRefreshBootstrapCadenceAndBatchedToolboxPrewarm(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	// Seed a workspace with the legacy bogus SHA + toolbox so we verify self-heal + bootstrap.
	legacyCfg := []byte(`{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"` + vmdeps.LegacyInvalidNixpkgsRev + `","approved_toolbox":["jq","rustc"]}`)
	if _, err := q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           me.WorkspaceID,
		VmDepsConfig: legacyCfg,
	}); err != nil {
		t.Fatal(err)
	}

	const rev1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	const rev2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	clock := time.Date(2026, 12, 6, 12, 0, 0, 0, time.UTC)
	stub := &stubDepBackend{Fake: &Fake{Dir: t.TempDir()}}
	resolver := &stubChannelResolver{err: errors.New("offline")}

	r := &Runner{
		Cfg:             Config{ID: "runner-nixpkgs-test"},
		Pool:            pool,
		Backend:         stub,
		NixpkgsResolver: resolver,
		NixpkgsNow:      func() time.Time { return clock },
		Log:             slog.New(slog.NewTextHandler(io.Discard, nil)),
	}

	// 1. Startup hydration self-heals to the compiled-in real fallback before network.
	r.syncNixpkgsRevFromDB(ctx)
	if stub.nixpkgsRev != vmdeps.DefaultNixpkgsRev {
		t.Fatalf("startup sync rev = %q, want fallback %q", stub.nixpkgsRev, vmdeps.DefaultNixpkgsRev)
	}

	// 2. Offline bootstrap logs warning, keeps fallback, leaves PinnedAt nil for retry.
	r.refreshNixpkgsPins(ctx)
	if resolver.calls != 1 || resolver.channel != "nixos-unstable" {
		t.Fatalf("expected 1 offline lookup on nixos-unstable, got calls=%d ch=%q", resolver.calls, resolver.channel)
	}
	if stub.nixpkgsRev != vmdeps.DefaultNixpkgsRev {
		t.Fatalf("offline refresh changed rev to %q", stub.nixpkgsRev)
	}

	// 3. Online bootstrap resolves rev1, persists previous rev, updates backend, and queues 1 batched prewarm job.
	resolver.err = nil
	resolver.rev = rev1
	r.refreshNixpkgsPins(ctx)
	if stub.nixpkgsRev != rev1 {
		t.Fatalf("backend rev = %q, want %q", stub.nixpkgsRev, rev1)
	}
	rawCfg, err := q.GetWorkspaceVMDepsConfig(ctx, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}
	parsed := vmdeps.ParseWorkspaceConfig(rawCfg)
	if parsed.NixpkgsRev != rev1 || parsed.PreviousNixpkgsRev != vmdeps.DefaultNixpkgsRev || parsed.PinnedAt == nil {
		t.Fatalf("unexpected persisted config after bootstrap: %+v", parsed)
	}

	// Drain the queued batched toolbox prewarm job and ensure it ran in one batched call.
	r.tickRunnerCacheJobs(ctx)
	r.wg.Wait()
	if len(stub.batchedPrewarms) != 1 || !slices.Equal(stub.batchedPrewarms[0], []string{"jq", "rustc"}) {
		t.Fatalf("expected single batched prewarm [jq rustc], got %+v", stub.batchedPrewarms)
	}

	// 4. Before 14 days elapse, sweep must not hit Hydra again.
	clock = clock.Add(10 * 24 * time.Hour)
	resolver.rev = rev2
	r.refreshNixpkgsPins(ctx)
	if resolver.calls != 2 {
		t.Fatalf("expected no refresh at day 10 (calls=%d, want 2)", resolver.calls)
	}

	// 5. After 14 days elapse, sweep advances to rev2 and saves rev1 for rollback.
	clock = clock.Add(4 * 24 * time.Hour)
	r.refreshNixpkgsPins(ctx)
	if resolver.calls != 3 || stub.nixpkgsRev != rev2 {
		t.Fatalf("expected day-14 refresh to %q, got calls=%d rev=%q", rev2, resolver.calls, stub.nixpkgsRev)
	}
	rawCfg, err = q.GetWorkspaceVMDepsConfig(ctx, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}
	parsed = vmdeps.ParseWorkspaceConfig(rawCfg)
	if parsed.NixpkgsRev != rev2 || parsed.PreviousNixpkgsRev != rev1 {
		t.Fatalf("expected rev2 with previous=rev1, got %+v", parsed)
	}

	// 6. Disabling auto_update stops future sweeps even after another 30 days.
	parsed.AutoUpdate = false
	b, _ := json.Marshal(parsed)
	if _, err := q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{ID: me.WorkspaceID, VmDepsConfig: b}); err != nil {
		t.Fatal(err)
	}
	clock = clock.Add(30 * 24 * time.Hour)
	r.refreshNixpkgsPins(ctx)
	if resolver.calls != 3 {
		t.Fatalf("auto_update=false should skip Hydra lookup (calls=%d, want 3)", resolver.calls)
	}
}

func TestNixCacheLRUSweepThrottledHourly(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	clock := time.Date(2026, 12, 6, 12, 0, 0, 0, time.UTC)
	stub := &stubDepBackend{Fake: &Fake{Dir: t.TempDir()}}
	r := &Runner{
		Cfg:        Config{ID: "runner-lru-test"},
		Pool:       pool,
		Backend:    stub,
		NixpkgsNow: func() time.Time { return clock },
		Log:        slog.New(slog.NewTextHandler(io.Discard, nil)),
	}

	r.pruneNixCacheLRU(ctx)
	if stub.lruPruneCalls != 1 || stub.lruMaxAge != microvm.DefaultNixCacheMaxAge || stub.lruMaxBytes != microvm.DefaultNixCacheMaxBytes {
		t.Fatalf("first LRU sweep = calls=%d age=%v bytes=%d", stub.lruPruneCalls, stub.lruMaxAge, stub.lruMaxBytes)
	}

	// Calling again 20 minutes later is throttled.
	clock = clock.Add(20 * time.Minute)
	r.pruneNixCacheLRU(ctx)
	if stub.lruPruneCalls != 1 {
		t.Fatalf("expected hourly throttle, got calls=%d", stub.lruPruneCalls)
	}

	// Calling after 1 hour runs again.
	clock = clock.Add(45 * time.Minute)
	r.pruneNixCacheLRU(ctx)
	if stub.lruPruneCalls != 2 {
		t.Fatalf("expected second LRU sweep after 1h, got calls=%d", stub.lruPruneCalls)
	}
}

func TestChatTestEnvironmentScriptIncludesSpacePackagesWithoutRepo(t *testing.T) {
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
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}

	rawSpaceCfg, _ := json.Marshal(vmdeps.SpaceConfig{NixPackages: []string{"cargo", "rustc"}})
	space, err := q.CreateChatSpace(ctx, store.CreateChatSpaceParams{
		WorkspaceID:  me.WorkspaceID,
		UserID:       me.ID,
		Name:         "Rust Space",
		Color:        "blue",
		ConnectorIds: []uuid.UUID{},
		SpaceMemory:  true,
		VmDeps:       rawSpaceCfg,
	})
	if err != nil {
		t.Fatal(err)
	}

	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ag.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "local",
		Model:        "test",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "No Repo Space Chat",
		CreatedBy:   me.ID,
		AgentID:     ag.ID,
		Harness:     "local",
		Model:       "test",
		SpaceID:     &space.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	r := &Runner{
		Cfg:     Config{ID: "runner-space-script-test"},
		Pool:    pool,
		Backend: &Fake{Dir: t.TempDir()},
		Log:     slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	script := r.chatTestEnvironmentScript(ctx, runCtx{run: runRow})
	if !strings.Contains(script, "nixpkgs#cargo") || !strings.Contains(script, "nixpkgs#rustc") {
		t.Fatalf("expected chatTestEnvironmentScript without repo to install space packages, got:\n%s", script)
	}
}
