package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type resolvedChatVMDeps struct {
	workspace vmdeps.WorkspaceConfig
	persona   vmdeps.PersonaConfig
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
// (prewarm_package, prune_cache) queued from Settings -> Runners.
func (r *Runner) tickRunnerCacheJobs(ctx context.Context) {
	for {
		cctx, cancel := context.WithTimeout(ctx, controlTimeout)
		job, err := r.q().ClaimRunnerCacheJob(cctx)
		cancel()
		if err != nil {
			if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
				r.Log.Warn("claim runner cache job", "err", err)
			}
			return
		}
		r.wg.Add(1)
		go func(job store.RunnerCacheJob) {
			defer r.wg.Done()
			r.executeRunnerCacheJob(ctx, job)
		}(job)
	}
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
		pkgProg, err := db.PrewarmNixPackage(ctx, job.FlakeRef, job.Target)
		if err != nil {
			finish("failed", pkgProg, err.Error())
			return
		}
		finish("completed", pkgProg, "")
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
