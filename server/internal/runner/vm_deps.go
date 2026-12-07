package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type resolvedChatVMDeps struct {
	workspace vmdeps.WorkspaceConfig
	persona   vmdeps.PersonaConfig
	space     vmdeps.SpaceConfig
	hasChat   bool
	chatID    uuid.UUID
	grants    map[string]bool // "capability:<name>" or "nix_package:<attr>"
}

func (g resolvedChatVMDeps) hasCapability(capName string) bool {
	if !g.hasChat {
		// Non-chat runs (tickets/workflows) keep full runner defaults.
		return capName != vmdeps.CapUnfree
	}
	if g.grants["capability:"+capName] {
		return true
	}
	return g.persona.CapabilityModeFor(capName) == vmdeps.CapModeAllow
}

func (r *Runner) resolveChatVMDeps(ctx context.Context, c runCtx) resolvedChatVMDeps {
	out := resolvedChatVMDeps{
		workspace: vmdeps.DefaultWorkspaceConfig(),
		persona:   vmdeps.DefaultPersonaConfig(true),
		space:     vmdeps.DefaultSpaceConfig(),
		grants:    map[string]bool{},
	}
	if rawCfg, err := r.q().GetWorkspaceVMDepsConfig(ctx, c.run.WorkspaceID); err == nil {
		out.workspace = vmdeps.ParseWorkspaceConfig(rawCfg)
	}
	if db, ok := r.Backend.(RunDependencyBackend); ok {
		db.SetNixpkgsRev(out.workspace.NixpkgsRev)
	}
	if c.run.Purpose != "chat" {
		return out
	}
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return out
	}
	out.hasChat = true
	out.chatID = chat.ID
	if speaker := runs.ChatSpeakerID(chat); speaker != nil {
		if p, perr := r.q().GetPersona(ctx, store.GetPersonaParams{
			ID:          *speaker,
			WorkspaceID: chat.WorkspaceID,
			UserID:      chat.CreatedBy,
		}); perr == nil {
			out.persona = vmdeps.ParsePersonaConfig(p.VmDeps, p.CanCode)
		}
	}
	if chat.SpaceID != nil {
		if sp, serr := r.q().GetChatSpaceByID(ctx, *chat.SpaceID); serr == nil {
			out.space = vmdeps.ParseSpaceConfig(sp.VmDeps)
		}
	}
	if rows, gerr := r.q().ListChatVMGrants(ctx, chat.ID); gerr == nil {
		for _, row := range rows {
			out.grants[row.Kind+":"+row.Value] = true
		}
	}
	return out
}

// tickVMDependencies claims approved vm_dependency_requests and materializes
// Nix packages (or activates runtime capabilities) in the run's live microVM.
func (r *Runner) tickVMDependencies(ctx context.Context) {
	for {
		cctx, cancel := context.WithTimeout(ctx, controlTimeout)
		req, err := r.q().ClaimApprovedVMDependencyRequest(cctx)
		cancel()
		if err != nil {
			if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
				r.Log.Warn("claim vm dependency request", "err", err)
			}
			return
		}
		r.wg.Add(1)
		go func(req store.VmDependencyRequest) {
			defer r.wg.Done()
			r.executeVMDependencyRequest(ctx, req)
		}(req)
	}
}

func (r *Runner) executeVMDependencyRequest(ctx context.Context, req store.VmDependencyRequest) {
	q := r.q()
	started := time.Now()

	finish := func(state string, prog vmdeps.RequestProgress) {
		raw, _ := json.Marshal(prog)
		fctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		if _, err := q.FinishVMDependencyRequest(fctx, store.FinishVMDependencyRequestParams{
			ID:       req.ID,
			State:    state,
			Progress: raw,
		}); err != nil {
			r.Log.Warn("finish vm dependency request", "id", req.ID, "state", state, "err", err)
		}
		if req.ChatID != uuid.Nil {
			_ = runs.SyncCoordinatorChildState(fctx, q, req.ChatID)
		}
	}

	switch req.Kind {
	case vmdeps.KindCapability:
		if err := q.UpsertChatVMGrant(ctx, store.UpsertChatVMGrantParams{
			ChatID: req.ChatID,
			Kind:   "capability",
			Value:  req.Capability,
			Scope:  req.DecisionScope,
		}); err != nil {
			finish(vmdeps.StateFailed, vmdeps.RequestProgress{
				DurationMs: time.Since(started).Milliseconds(),
				Error:      fmt.Sprintf("record capability grant: %v", err),
			})
			return
		}
		msg := fmt.Sprintf("Enabled %s for this chat", req.Capability)
		if req.Capability == vmdeps.CapDocker && req.RunID != nil {
			if pb, ok := r.Backend.(ProxyBackend); ok {
				if td, derr := pb.StartDockerProxy(ctx, req.RunID.String(), req.RunID.String(), "cap-"+req.ID.String()[:8]); derr == nil && td != nil {
					if td.Env["DOCKER_HOST"] != "" {
						msg = fmt.Sprintf("Enabled sandboxed Docker (%s)", td.Env["DOCKER_HOST"])
					}
				}
			}
		}
		finish(vmdeps.StateInstalled, vmdeps.RequestProgress{
			DurationMs: time.Since(started).Milliseconds(),
			Message:    msg,
		})
		return

	case vmdeps.KindNixPackages:
		initPkgs := make([]vmdeps.PackageProgress, 0, len(req.Packages))
		for _, p := range req.Packages {
			initPkgs = append(initPkgs, vmdeps.PackageProgress{Name: p, Status: "syncing"})
		}
		if rawInit, merr := json.Marshal(vmdeps.RequestProgress{Packages: initPkgs, Message: "Materializing via host Nix cache…"}); merr == nil {
			if err := q.UpdateVMDependencyRequestProgress(ctx, store.UpdateVMDependencyRequestProgressParams{
				ID:       req.ID,
				Progress: rawInit,
			}); err != nil {
				r.Log.Warn("update vm dependency progress", "id", req.ID, "err", err)
			}
		}

		allowUnfree, err := q.HasChatVMGrant(ctx, store.HasChatVMGrantParams{
			ChatID: req.ChatID,
			Kind:   "capability",
			Value:  vmdeps.CapUnfree,
		})
		if err != nil {
			r.Log.Warn("check vm:unfree chat grant", "chat", req.ChatID, "err", err)
		}
		if !allowUnfree && req.PersonaID != nil {
			if p, perr := q.GetPersona(ctx, store.GetPersonaParams{
				ID:          *req.PersonaID,
				WorkspaceID: req.WorkspaceID,
				UserID:      req.UserID,
			}); perr == nil {
				allowUnfree = vmdeps.ParsePersonaConfig(p.VmDeps, p.CanCode).Unfree == vmdeps.CapModeAllow
			}
		}

		var prog vmdeps.RequestProgress
		var installErr error
		if db, ok := r.Backend.(RunDependencyBackend); ok && req.RunID != nil {
			prog, installErr = db.InstallNixPackages(ctx, req.RunID.String(), req.FlakeRef, req.Packages, allowUnfree)
		} else {
			// Non-isolating backends (e.g., fake backend in tests) record the
			// approved packages cleanly without booting a microVM.
			prog = vmdeps.RequestProgress{
				Packages:   make([]vmdeps.PackageProgress, 0, len(req.Packages)),
				DurationMs: time.Since(started).Milliseconds(),
				Message:    fmt.Sprintf("Approved %d package(s) on %s runner", len(req.Packages), r.Backend.Name()),
			}
			for _, p := range req.Packages {
				prog.Packages = append(prog.Packages, vmdeps.PackageProgress{
					Name:       p,
					Status:     "installed",
					CacheState: "hit",
				})
			}
		}
		if installErr != nil {
			if prog.Error == "" {
				prog.Error = installErr.Error()
			}
			finish(vmdeps.StateFailed, prog)
			return
		}
		for _, p := range req.Packages {
			if err := q.UpsertChatVMGrant(ctx, store.UpsertChatVMGrantParams{
				ChatID: req.ChatID,
				Kind:   "nix_package",
				Value:  p,
				Scope:  req.DecisionScope,
			}); err != nil {
				r.Log.Warn("record installed nix grant", "chat", req.ChatID, "pkg", p, "err", err)
			}
		}
		finish(vmdeps.StateInstalled, prog)
		r.heartbeat(ctx)
	default:
		finish(vmdeps.StateFailed, vmdeps.RequestProgress{
			Error: fmt.Sprintf("unknown dependency request kind %q", req.Kind),
		})
	}
}

// tickRunnerCacheJobs claims host pull-through cache maintenance jobs
// (prewarm_package, prune_cache) queued from Settings -> Runners or automatic
// nixpkgs refreshes. Jobs are drained sequentially (one at a time) so batched
// toolbox refreshes never boot-storm concurrent microVMs.
func (r *Runner) tickRunnerCacheJobs(ctx context.Context) {
	if !r.cacheJobBusy.CompareAndSwap(false, true) {
		return
	}
	cctx, cancel := context.WithTimeout(ctx, controlTimeout)
	first, err := r.q().ClaimRunnerCacheJob(cctx)
	cancel()
	if err != nil {
		r.cacheJobBusy.Store(false)
		if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
			r.Log.Warn("claim runner cache job", "err", err)
		}
		return
	}
	r.wg.Add(1)
	go func(first store.RunnerCacheJob) {
		defer r.wg.Done()
		defer r.cacheJobBusy.Store(false)
		job := first
		for {
			r.executeRunnerCacheJob(ctx, job)
			if ctx.Err() != nil {
				return
			}
			nctx, ncancel := context.WithTimeout(ctx, controlTimeout)
			next, nerr := r.q().ClaimRunnerCacheJob(nctx)
			ncancel()
			if nerr != nil {
				if !errors.Is(nerr, pgx.ErrNoRows) && ctx.Err() == nil {
					r.Log.Warn("claim next runner cache job", "err", nerr)
				}
				return
			}
			job = next
		}
	}(first)
}

func splitPrewarmTargets(raw string) []string {
	parts := strings.Split(raw, ",")
	out := make([]string, 0, len(parts))
	for _, p := range parts {
		if s := strings.TrimSpace(p); s != "" {
			out = append(out, s)
		}
	}
	return out
}

func (r *Runner) executeRunnerCacheJob(ctx context.Context, job store.RunnerCacheJob) {
	q := r.q()
	finish := func(status string, res any, errMsg string) {
		raw := []byte("{}")
		if res != nil {
			if b, err := json.Marshal(res); err == nil {
				raw = b
			}
		}
		fctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		if err := q.FinishRunnerCacheJob(fctx, store.FinishRunnerCacheJobParams{
			ID:     job.ID,
			Status: status,
			Result: raw,
			Error:  errMsg,
		}); err != nil {
			r.Log.Warn("finish runner cache job", "id", job.ID, "err", err)
		}
	}

	db, ok := r.Backend.(RunDependencyBackend)
	if !ok {
		finish("completed", map[string]any{"backend": r.Backend.Name(), "skipped": true}, "")
		return
	}

	switch job.Op {
	case "prewarm_package":
		pkgs := splitPrewarmTargets(job.Target)
		if len(pkgs) == 0 {
			finish("failed", nil, "empty prewarm target")
			return
		}
		if len(pkgs) == 1 {
			pkgProg, err := db.PrewarmNixPackage(ctx, job.FlakeRef, pkgs[0])
			if err != nil {
				finish("failed", pkgProg, err.Error())
				return
			}
			finish("completed", pkgProg, "")
			r.heartbeat(ctx)
			return
		}
		if bp, ok := r.Backend.(BatchPrewarmBackend); ok {
			prog, err := bp.PrewarmNixPackages(ctx, job.FlakeRef, pkgs)
			if err != nil {
				finish("failed", prog, err.Error())
				return
			}
			finish("completed", prog, "")
			r.heartbeat(ctx)
			return
		}
		var results []vmdeps.PackageProgress
		for _, pkg := range pkgs {
			pkgProg, err := db.PrewarmNixPackage(ctx, job.FlakeRef, pkg)
			results = append(results, pkgProg)
			if err != nil {
				finish("failed", vmdeps.RequestProgress{Packages: results, Error: err.Error()}, err.Error())
				return
			}
		}
		finish("completed", vmdeps.RequestProgress{Packages: results, Message: fmt.Sprintf("Pre-warmed %d package(s)", len(pkgs))}, "")
		r.heartbeat(ctx)
	case "prune_cache":
		freed, removed, err := db.PruneCache(job.Target)
		if err != nil {
			finish("failed", nil, err.Error())
			return
		}
		finish("completed", map[string]any{"freed_bytes": freed, "removed_files": removed, "kind": job.Target}, "")
		r.heartbeat(ctx)
	default:
		finish("failed", nil, fmt.Sprintf("unknown cache job op %q", job.Op))
	}
}

const (
	nixpkgsResolveTimeout = 20 * time.Second
	nixCacheLRUInterval   = time.Hour
)

func (r *Runner) nixpkgsNow() time.Time {
	if r.NixpkgsNow != nil {
		return r.NixpkgsNow()
	}
	return time.Now()
}

// syncNixpkgsRevFromDB loads persisted workspace nixpkgs config(s) and pushes
// the resolved (or self-healed) commit SHA to the active backend so spares,
// playgrounds, dev workspaces, and custom apps immediately use it.
func (r *Runner) syncNixpkgsRevFromDB(ctx context.Context) {
	if r.Pool == nil {
		return
	}
	db, ok := r.Backend.(RunDependencyBackend)
	if !ok {
		return
	}
	qctx, cancel := context.WithTimeout(ctx, controlTimeout)
	defer cancel()
	rows, err := r.q().ListWorkspacesVMDepsConfig(qctx)
	if err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("load workspace nixpkgs pin", "err", err)
		}
		return
	}
	for _, row := range rows {
		cfg := vmdeps.ParseWorkspaceConfig(row.VmDepsConfig)
		db.SetNixpkgsRev(cfg.NixpkgsRev)
		return
	}
}

func (r *Runner) refreshNixpkgsAsync(ctx context.Context) {
	if r.Pool == nil || r.NixpkgsResolver == nil {
		return
	}
	r.wg.Add(1)
	go func() {
		defer r.wg.Done()
		r.refreshNixpkgsPins(ctx)
	}()
}

// refreshNixpkgsPins keeps the live backend's nixpkgs rev synced with Postgres
// and, for workspaces with auto_update enabled whose pin is missing/legacy or
// older than refresh_interval_days, resolves the latest Hydra-built SHA from
// channels.nixos.org. Offline/network errors log a warning and keep the active
// fallback pin so the next sweep can retry.
func (r *Runner) refreshNixpkgsPins(ctx context.Context) {
	if r.Pool == nil {
		return
	}
	if !r.nixpkgsRefreshing.CompareAndSwap(false, true) {
		return
	}
	defer r.nixpkgsRefreshing.Store(false)

	db, hasDepBackend := r.Backend.(RunDependencyBackend)
	qctx, cancel := context.WithTimeout(ctx, controlTimeout)
	rows, err := r.q().ListWorkspacesVMDepsConfig(qctx)
	cancel()
	if err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("list workspace nixpkgs configs", "err", err)
		}
		return
	}

	now := r.nixpkgsNow().UTC()
	for i, row := range rows {
		if ctx.Err() != nil {
			return
		}
		cfg := vmdeps.ParseWorkspaceConfig(row.VmDepsConfig)
		if i == 0 && hasDepBackend {
			db.SetNixpkgsRev(cfg.NixpkgsRev)
		}
		if r.NixpkgsResolver == nil || !cfg.NeedsRefresh(now) {
			continue
		}

		rctx, rcancel := context.WithTimeout(ctx, nixpkgsResolveTimeout)
		resolvedRev, rerr := r.NixpkgsResolver.ResolveChannel(rctx, cfg.NixpkgsChannel)
		rcancel()
		if rerr != nil {
			if ctx.Err() == nil {
				r.Log.Warn("resolve nixpkgs channel; keeping current pin",
					"workspace", row.ID, "channel", cfg.NixpkgsChannel, "rev", cfg.ShortRev(), "err", rerr)
			}
			continue
		}

		// Re-read config after the network round-trip so we never overwrite a
		// manual pin or auto_update=false saved while resolution was in flight.
		wctx, wcancel := context.WithTimeout(ctx, controlTimeout)
		freshRaw, ferr := r.q().GetWorkspaceVMDepsConfig(wctx, row.ID)
		wcancel()
		if ferr != nil {
			if ctx.Err() == nil {
				r.Log.Warn("reload workspace nixpkgs config", "workspace", row.ID, "err", ferr)
			}
			continue
		}
		fresh := vmdeps.ParseWorkspaceConfig(freshRaw)
		if !fresh.AutoUpdate || fresh.NixpkgsChannel != cfg.NixpkgsChannel {
			if i == 0 && hasDepBackend {
				db.SetNixpkgsRev(fresh.NixpkgsRev)
			}
			continue
		}

		next, changed, aerr := fresh.ApplyResolvedRev(resolvedRev, now)
		if aerr != nil {
			r.Log.Warn("apply resolved nixpkgs rev", "workspace", row.ID, "err", aerr)
			continue
		}
		b, merr := json.Marshal(next)
		if merr != nil {
			continue
		}
		sctx, scancel := context.WithTimeout(ctx, controlTimeout)
		_, serr := r.q().SetWorkspaceVMDepsConfig(sctx, store.SetWorkspaceVMDepsConfigParams{
			ID:           row.ID,
			VmDepsConfig: b,
		})
		scancel()
		if serr != nil {
			if ctx.Err() == nil {
				r.Log.Warn("save refreshed nixpkgs pin", "workspace", row.ID, "err", serr)
			}
			continue
		}
		if i == 0 && hasDepBackend {
			db.SetNixpkgsRev(next.NixpkgsRev)
		}
		if changed {
			r.Log.Info("auto-refreshed nixpkgs pin from Hydra",
				"workspace", row.ID, "channel", next.NixpkgsChannel, "rev", next.ShortRev(), "previous", next.PreviousShortRev())
			if len(next.ApprovedToolbox) > 0 {
				pctx, pcancel := context.WithTimeout(ctx, controlTimeout)
				if _, perr := r.q().CreateRunnerCacheJob(pctx, store.CreateRunnerCacheJobParams{
					WorkspaceID: row.ID,
					Op:          "prewarm_package",
					Target:      strings.Join(next.ApprovedToolbox, ","),
					FlakeRef:    next.FlakeRef(),
				}); perr != nil && ctx.Err() == nil {
					r.Log.Warn("queue toolbox prewarm after nixpkgs refresh", "workspace", row.ID, "err", perr)
				}
				pcancel()
			}
		}
	}
}

// pruneNixCacheLRU periodically evicts stale and over-budget entries from the
// host pull-through Nix cache (throttled to once per hour).
func (r *Runner) pruneNixCacheLRU(ctx context.Context) {
	lruBackend, ok := r.Backend.(CacheLRUBackend)
	if !ok {
		return
	}
	now := r.nixpkgsNow()
	prev := r.lastNixLRUAt.Load()
	if prev != 0 && now.Sub(time.Unix(0, prev)) < nixCacheLRUInterval {
		return
	}
	if !r.lastNixLRUAt.CompareAndSwap(prev, now.UnixNano()) {
		return
	}

	maxAge := r.NixCacheMaxAge
	if maxAge == 0 {
		maxAge = microvm.DefaultNixCacheMaxAge
	} else if maxAge < 0 {
		maxAge = 0
	}
	maxBytes := r.NixCacheMaxBytes
	if maxBytes == 0 {
		maxBytes = microvm.DefaultNixCacheMaxBytes
	} else if maxBytes < 0 {
		maxBytes = 0
	}
	if maxAge == 0 && maxBytes == 0 {
		return
	}

	freed, removed, err := lruBackend.PruneCacheLRU(microvm.CacheKindNix, maxAge, maxBytes)
	if err != nil {
		r.Log.Warn("prune nix cache LRU", "err", err)
		return
	}
	if removed > 0 {
		r.Log.Info("pruned stale host nix cache entries", "removed", removed, "freed_bytes", freed)
		r.heartbeat(ctx)
	}
}
