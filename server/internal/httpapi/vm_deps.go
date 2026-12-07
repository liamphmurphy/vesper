package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testenv"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

func toAPIPersonaVMDeps(raw []byte, canCode bool) *api.PersonaVMDeps {
	cfg := vmdeps.ParsePersonaConfig(raw, canCode)
	pkgs := cfg.PreinstalledPackages
	if pkgs == nil {
		pkgs = []string{}
	}
	return &api.PersonaVMDeps{
		NixPolicy:            api.PersonaNixPolicy(cfg.NixPolicy),
		Docker:               api.PersonaVMCapMode(cfg.Docker),
		Unfree:               api.PersonaVMCapMode(cfg.Unfree),
		Mac:                  api.PersonaVMCapMode(cfg.Mac),
		PreinstalledPackages: pkgs,
	}
}

func fromAPIPersonaVMDeps(in *api.PersonaVMDeps) *vmdeps.PersonaConfig {
	if in == nil {
		return nil
	}
	return &vmdeps.PersonaConfig{
		NixPolicy:            string(in.NixPolicy),
		Docker:               string(in.Docker),
		Unfree:               string(in.Unfree),
		Mac:                  string(in.Mac),
		PreinstalledPackages: in.PreinstalledPackages,
	}
}

func toAPISpaceVMDeps(raw []byte) *api.SpaceVMDeps {
	cfg := vmdeps.ParseSpaceConfig(raw)
	pkgs := cfg.NixPackages
	if pkgs == nil {
		pkgs = []string{}
	}
	return &api.SpaceVMDeps{NixPackages: pkgs}
}

func fromAPISpaceVMDeps(in *api.SpaceVMDeps) *vmdeps.SpaceConfig {
	if in == nil {
		return nil
	}
	return &vmdeps.SpaceConfig{NixPackages: in.NixPackages}
}

func toAPIVMDependencyRequest(ctx context.Context, s *Server, ws, userID uuid.UUID, r store.VmDependencyRequest) api.VMDependencyRequest {
	var prog vmdeps.RequestProgress
	if len(r.Progress) > 0 {
		_ = json.Unmarshal(r.Progress, &prog)
	}
	apiProg := api.VMDependencyProgress{}
	if len(prog.Packages) > 0 {
		pkgs := make([]api.VMDependencyPackageProgress, 0, len(prog.Packages))
		for _, p := range prog.Packages {
			item := api.VMDependencyPackageProgress{
				Name:   p.Name,
				Status: p.Status,
			}
			if p.Version != "" {
				v := p.Version
				item.Version = &v
			}
			if p.CacheState != "" {
				v := p.CacheState
				item.CacheState = &v
			}
			if p.StorePath != "" {
				v := p.StorePath
				item.StorePath = &v
			}
			if p.DurationMs > 0 {
				v := p.DurationMs
				item.DurationMs = &v
			}
			if p.Error != "" {
				v := p.Error
				item.Error = &v
			}
			pkgs = append(pkgs, item)
		}
		apiProg.Packages = &pkgs
	}
	if prog.DurationMs > 0 {
		v := prog.DurationMs
		apiProg.DurationMs = &v
	}
	if prog.CacheHits > 0 {
		v := prog.CacheHits
		apiProg.CacheHits = &v
	}
	if prog.CacheMiss > 0 {
		v := prog.CacheMiss
		apiProg.CacheMisses = &v
	}
	if prog.Message != "" {
		v := prog.Message
		apiProg.Message = &v
	}
	if prog.Error != "" {
		v := prog.Error
		apiProg.Error = &v
	}

	pkgs := r.Packages
	if pkgs == nil {
		pkgs = []string{}
	}
	out := api.VMDependencyRequest{
		Id:            r.ID,
		ChatId:        r.ChatID,
		RunId:         r.RunID,
		SpaceId:       r.SpaceID,
		Kind:          api.VMDependencyKind(r.Kind),
		Packages:      pkgs,
		Capability:    r.Capability,
		FlakeRef:      r.FlakeRef,
		RepoKey:       r.RepoKey,
		Reason:        r.Reason,
		State:         api.VMDependencyState(r.State),
		DecisionScope: r.DecisionScope,
		Progress:      apiProg,
		CreatedAt:     r.CreatedAt,
		DecidedAt:     r.DecidedAt,
		CompletedAt:   r.CompletedAt,
	}
	if len(r.RemovePackages) > 0 {
		rm := append([]string(nil), r.RemovePackages...)
		out.RemovePackages = &rm
	}
	if r.ReplacePackages {
		rep := true
		out.ReplacePackages = &rep
	}
	if r.SpaceID != nil {
		if sp, err := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *r.SpaceID, WorkspaceID: ws, UserID: userID}); err == nil {
			name := sp.Name
			out.SpaceName = &name
		}
	}
	if r.Kind == vmdeps.KindCapability && r.Capability != "" {
		_, notes := vmdeps.CapabilityBoundaryNotes(r.Capability)
		if len(notes) > 0 {
			out.BoundaryNotes = &notes
		}
	}
	if r.PersonaID != nil {
		if p, err := s.Q.GetPersona(ctx, store.GetPersonaParams{ID: *r.PersonaID, WorkspaceID: ws, UserID: userID}); err == nil {
			out.Persona = toPersonaSummary(p)
		}
	}
	return out
}

func (s *Server) ListChatVMDependencies(ctx context.Context, req api.ListChatVMDependenciesRequestObject) (api.ListChatVMDependenciesResponseObject, error) {
	u, _, ws := me(ctx)
	chat, err := s.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: req.Id, WorkspaceID: ws})
	if errors.Is(err, pgx.ErrNoRows) || (err == nil && chat.CreatedBy != u.ID) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	wsCfg := vmdeps.ParseWorkspaceConfig(rawCfg)

	rows, err := s.Q.ListChatVMDependencyRequests(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	reqs := make([]api.VMDependencyRequest, 0, len(rows))
	for _, r := range rows {
		reqs = append(reqs, toAPIVMDependencyRequest(ctx, s, ws, u.ID, r))
	}

	grantRows, err := s.Q.ListChatVMGrants(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	grants := make([]api.ChatVMGrant, 0, len(grantRows))
	for _, g := range grantRows {
		grants = append(grants, api.ChatVMGrant{
			Kind:      api.ChatVMGrantKind(g.Kind),
			Value:     g.Value,
			Scope:     g.Scope,
			GrantedAt: g.GrantedAt,
		})
	}

	toolbox := wsCfg.ApprovedToolbox
	if toolbox == nil {
		toolbox = []string{}
	}
	var spacePkgs *[]string
	if chat.SpaceID != nil {
		if sp, serr := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *chat.SpaceID, WorkspaceID: ws, UserID: u.ID}); serr == nil {
			pkgs := vmdeps.ParseSpaceConfig(sp.VmDeps).NixPackages
			if pkgs == nil {
				pkgs = []string{}
			}
			spacePkgs = &pkgs
		}
	}
	return api.ListChatVMDependencies200JSONResponse{
		Requests:      reqs,
		Grants:        grants,
		FlakeRef:      wsCfg.FlakeRef(),
		ShortRev:      wsCfg.ShortRev(),
		Toolbox:       toolbox,
		SpacePackages: spacePkgs,
	}, nil
}

func (s *Server) DecideVMDependencyRequest(ctx context.Context, req api.DecideVMDependencyRequestRequestObject) (api.DecideVMDependencyRequestResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	decision := string(req.Body.Decision)
	cur, err := s.Q.GetVMDependencyRequestForUser(ctx, store.GetVMDependencyRequestForUserParams{
		ID:          req.Id,
		WorkspaceID: ws,
		UserID:      u.ID,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if cur.State != vmdeps.StatePending {
		return nil, apperr.Conflict("this request is no longer waiting")
	}

	nextState := vmdeps.StateApproved
	if decision == vmdeps.ScopeDeny {
		nextState = vmdeps.StateDenied
	} else {
		switch cur.Kind {
		case vmdeps.KindNixPackages:
			if decision != vmdeps.ScopeOnce && decision != vmdeps.ScopeRepo && decision != vmdeps.ScopeSpace && decision != vmdeps.ScopeAlways {
				return nil, apperr.Invalid("decision", "must be once, repo, space, always, or deny for Nix packages")
			}
			if decision == vmdeps.ScopeSpace && cur.SpaceID == nil {
				return nil, apperr.Invalid("decision", "this chat is not in a space")
			}
		case vmdeps.KindSpacePackages:
			if decision != vmdeps.ScopeSpace {
				return nil, apperr.Invalid("decision", "must be space or deny for space package proposals")
			}
			if cur.SpaceID == nil {
				return nil, apperr.Invalid("decision", "this proposal is not associated with a space")
			}
		case vmdeps.KindCapability:
			if decision != vmdeps.ScopeChat && decision != vmdeps.ScopePersona && decision != vmdeps.ScopeOnce {
				return nil, apperr.Invalid("decision", "must be chat, persona, or deny for capabilities")
			}
		}
	}

	var updated store.VmDependencyRequest
	err = pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		if cur.Kind == vmdeps.KindSpacePackages && nextState != vmdeps.StateDenied {
			sp, serr := q.GetChatSpace(ctx, store.GetChatSpaceParams{
				ID:          *cur.SpaceID,
				WorkspaceID: ws,
				UserID:      u.ID,
			})
			if errors.Is(serr, pgx.ErrNoRows) {
				return apperr.ErrNotFound
			}
			if serr != nil {
				return serr
			}
			spaceCfg := vmdeps.ParseSpaceConfig(sp.VmDeps)
			nextCfg, newlyAdded, _, perr := spaceCfg.ApplyPatch(cur.Packages, cur.RemovePackages, cur.ReplacePackages)
			if perr != nil {
				return perr
			}
			rawCfg, merr := json.Marshal(nextCfg)
			if merr != nil {
				return merr
			}
			if _, uerr := q.SetChatSpaceVMDeps(ctx, store.SetChatSpaceVMDepsParams{
				ID:          sp.ID,
				WorkspaceID: ws,
				UserID:      u.ID,
				VmDeps:      rawCfg,
			}); uerr != nil {
				return uerr
			}
			if len(newlyAdded) > 0 {
				rawWsCfg, werr := q.GetWorkspaceVMDepsConfig(ctx, ws)
				if werr != nil {
					return werr
				}
				wsCfg := vmdeps.ParseWorkspaceConfig(rawWsCfg)
				flakeRef := cur.FlakeRef
				if flakeRef == "" {
					flakeRef = wsCfg.FlakeRef()
				}
				if _, jerr := q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
					WorkspaceID: ws,
					Op:          "prewarm_package",
					Target:      strings.Join(newlyAdded, ","),
					FlakeRef:    flakeRef,
				}); jerr != nil {
					return jerr
				}
			}
			msg := fmt.Sprintf("Saved %d package(s) to %s", len(nextCfg.NixPackages), sp.Name)
			if len(nextCfg.NixPackages) == 0 {
				msg = fmt.Sprintf("Cleared VM packages for %s", sp.Name)
			}
			progBytes, merr := json.Marshal(vmdeps.RequestProgress{Message: msg})
			if merr != nil {
				return merr
			}
			var cerr error
			updated, cerr = q.CompleteVMDependencyRequest(ctx, store.CompleteVMDependencyRequestParams{
				ID:            req.Id,
				State:         vmdeps.StateInstalled,
				DecisionScope: decision,
				Progress:      progBytes,
				WorkspaceID:   ws,
				UserID:        u.ID,
			})
			if errors.Is(cerr, pgx.ErrNoRows) {
				return apperr.Conflict("this request is no longer waiting")
			}
			return cerr
		}

		var derr error
		updated, derr = q.DecideVMDependencyRequest(ctx, store.DecideVMDependencyRequestParams{
			ID:            req.Id,
			State:         nextState,
			DecisionScope: decision,
			WorkspaceID:   ws,
			UserID:        u.ID,
		})
		if errors.Is(derr, pgx.ErrNoRows) {
			return apperr.Conflict("this request is no longer waiting")
		}
		if derr != nil {
			return derr
		}
		if nextState == vmdeps.StateDenied {
			return nil
		}

		switch updated.Kind {
		case vmdeps.KindNixPackages:
			if decision == vmdeps.ScopeSpace && updated.SpaceID != nil {
				sp, serr := q.GetChatSpace(ctx, store.GetChatSpaceParams{
					ID:          *updated.SpaceID,
					WorkspaceID: ws,
					UserID:      u.ID,
				})
				if errors.Is(serr, pgx.ErrNoRows) {
					return apperr.ErrNotFound
				}
				if serr != nil {
					return serr
				}
				spaceCfg := vmdeps.ParseSpaceConfig(sp.VmDeps)
				nextCfg, added, aerr := spaceCfg.AddPackages(updated.Packages)
				if aerr != nil {
					return aerr
				}
				if len(added) > 0 {
					b, merr := json.Marshal(nextCfg)
					if merr != nil {
						return merr
					}
					if _, uerr := q.SetChatSpaceVMDeps(ctx, store.SetChatSpaceVMDepsParams{
						ID:          sp.ID,
						WorkspaceID: ws,
						UserID:      u.ID,
						VmDeps:      b,
					}); uerr != nil {
						return uerr
					}
				}
			}
			if decision == vmdeps.ScopeRepo && strings.TrimSpace(updated.RepoKey) != "" {
				var rec testenv.Recipe
				row, terr := q.LockTestEnvironment(ctx, store.LockTestEnvironmentParams{WorkspaceID: ws, Repo: updated.RepoKey})
				switch {
				case terr == nil:
					_ = json.Unmarshal(row.Recipe, &rec)
				case !errors.Is(terr, pgx.ErrNoRows):
					return terr
				}
				installables := make([]string, 0, len(updated.Packages))
				for _, pkg := range updated.Packages {
					installables = append(installables, "nixpkgs#"+pkg)
				}
				next, changed := rec.AddNixPackages(installables)
				if changed {
					b, merr := json.Marshal(next)
					if merr != nil {
						return merr
					}
					if serr := q.SaveLearnedTestEnvironment(ctx, store.SaveLearnedTestEnvironmentParams{
						WorkspaceID:      ws,
						Repo:             updated.RepoKey,
						Recipe:           b,
						LearnedFromRunID: updated.RunID,
					}); serr != nil {
						return serr
					}
				}
			}
			if decision == vmdeps.ScopeAlways {
				rawCfg, cerr := q.GetWorkspaceVMDepsConfig(ctx, ws)
				if cerr != nil {
					return cerr
				}
				wsCfg := vmdeps.ParseWorkspaceConfig(rawCfg)
				changed := false
				for _, pkg := range updated.Packages {
					nextCfg, _, added, aerr := wsCfg.AddToolboxPackage(pkg)
					if aerr != nil {
						return aerr
					}
					wsCfg = nextCfg
					if added {
						changed = true
					}
				}
				if changed {
					b, merr := json.Marshal(wsCfg)
					if merr != nil {
						return merr
					}
					if _, serr := q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
						ID:           ws,
						VmDepsConfig: b,
					}); serr != nil {
						return serr
					}
				}
			}
		case vmdeps.KindCapability:
			if err := q.UpsertChatVMGrant(ctx, store.UpsertChatVMGrantParams{
				ChatID: updated.ChatID,
				Kind:   "capability",
				Value:  updated.Capability,
				Scope:  decision,
			}); err != nil {
				return err
			}
			if decision == vmdeps.ScopePersona && updated.PersonaID != nil {
				p, perr := q.GetPersona(ctx, store.GetPersonaParams{ID: *updated.PersonaID, WorkspaceID: ws, UserID: u.ID})
				if perr == nil {
					nextCfg := vmdeps.ParsePersonaConfig(p.VmDeps, p.CanCode).WithCapabilityAllowed(updated.Capability)
					b, merr := json.Marshal(nextCfg)
					if merr != nil {
						return merr
					}
					if _, serr := q.SetPersonaVMDeps(ctx, store.SetPersonaVMDepsParams{
						ID:          p.ID,
						WorkspaceID: ws,
						UserID:      u.ID,
						VmDeps:      b,
					}); serr != nil {
						return serr
					}
				}
			}
		}
		return nil
	})
	if err != nil {
		return nil, err
	}

	if updated.ChatID != uuid.Nil {
		if err := runs.SyncCoordinatorChildState(ctx, s.Q, updated.ChatID); err != nil {
			s.Log.Warn("sync coordinator child state after vm dep decision", "chat", updated.ChatID, "err", err)
		}
	}
	return api.DecideVMDependencyRequest200JSONResponse(toAPIVMDependencyRequest(ctx, s, ws, u.ID, updated)), nil
}

// SetNixpkgsRevHook registers an optional callback (used by in-process vesper
// app) that pushes updated nixpkgs revisions directly into the live MicroVM
// backend without waiting for the next runner tick.
func (s *Server) SetNixpkgsRevHook(fn func(rev string)) {
	s.nixpkgsRevHookMu.Lock()
	s.onNixpkgsRevChanged = fn
	s.nixpkgsRevHookMu.Unlock()
}

func (s *Server) notifyNixpkgsRevChanged(rev string) {
	s.nixpkgsRevHookMu.RLock()
	fn := s.onNixpkgsRevChanged
	s.nixpkgsRevHookMu.RUnlock()
	if fn != nil && strings.TrimSpace(rev) != "" {
		fn(rev)
	}
}

func (s *Server) buildVMDepsWorkspaceConfig(ctx context.Context, ws uuid.UUID) (api.VMDepsWorkspaceConfig, error) {
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return api.VMDepsWorkspaceConfig{}, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)

	var stats microvm.CacheStats
	runners, err := s.Q.LiveRunners(ctx)
	if err != nil {
		return api.VMDepsWorkspaceConfig{}, err
	}
	for _, r := range runners {
		if len(r.CacheStats) > 2 {
			var parsed microvm.CacheStats
			if json.Unmarshal(r.CacheStats, &parsed) == nil && (parsed.TotalBytes > 0 || len(parsed.Buckets) > 0 || parsed.NixPublicKey != "") {
				stats = parsed
				break
			}
		}
	}
	apiBuckets := make([]api.RunnerCacheBucket, 0, len(stats.Buckets))
	for _, b := range stats.Buckets {
		apiBuckets = append(apiBuckets, api.RunnerCacheBucket{
			Kind:      b.Kind,
			Bytes:     b.Bytes,
			Objects:   b.Objects,
			Hits:      b.Hits,
			Misses:    b.Misses,
			HitRate:   b.HitRate,
			RoutePath: b.RoutePath,
		})
	}
	apiStats := api.RunnerCacheStats{
		TotalBytes:  stats.TotalBytes,
		NixClosures: stats.NixClosures,
		Buckets:     apiBuckets,
	}
	if stats.NixPublicKey != "" {
		k := stats.NixPublicKey
		apiStats.NixPublicKey = &k
	}

	jobRows, err := s.Q.ListRecentRunnerCacheJobs(ctx, ws)
	if err != nil {
		return api.VMDepsWorkspaceConfig{}, err
	}
	jobs := make([]api.RunnerCacheJob, 0, len(jobRows))
	for _, j := range jobRows {
		jobs = append(jobs, toAPIRunnerCacheJob(j))
	}

	toolbox := cfg.ApprovedToolbox
	if toolbox == nil {
		toolbox = []string{}
	}
	out := api.VMDepsWorkspaceConfig{
		NixpkgsChannel:      cfg.NixpkgsChannel,
		NixpkgsRev:          cfg.NixpkgsRev,
		ShortRev:            cfg.ShortRev(),
		FlakeRef:            cfg.FlakeRef(),
		PinnedAt:            cfg.PinnedAt,
		AutoUpdate:          cfg.AutoUpdate,
		RefreshIntervalDays: cfg.RefreshIntervalDays,
		ApprovedToolbox:     toolbox,
		CacheStats:          apiStats,
		RecentJobs:          jobs,
	}
	if cfg.PreviousNixpkgsRev != "" {
		prev := cfg.PreviousNixpkgsRev
		prevShort := cfg.PreviousShortRev()
		out.PreviousNixpkgsRev = &prev
		out.PreviousShortRev = &prevShort
	}
	return out, nil
}

func toAPIRunnerCacheJob(j store.RunnerCacheJob) api.RunnerCacheJob {
	out := api.RunnerCacheJob{
		Id:          j.ID,
		Op:          j.Op,
		Target:      j.Target,
		Status:      j.Status,
		Error:       j.Error,
		CreatedAt:   j.CreatedAt,
		CompletedAt: j.CompletedAt,
	}
	if j.FlakeRef != "" {
		ref := j.FlakeRef
		out.FlakeRef = &ref
	}
	return out
}

func (s *Server) GetVMDepsConfig(ctx context.Context, _ api.GetVMDepsConfigRequestObject) (api.GetVMDepsConfigResponseObject, error) {
	_, _, ws := me(ctx)
	out, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	return api.GetVMDepsConfig200JSONResponse(out), nil
}

func (s *Server) UpdateVMDepsConfig(ctx context.Context, req api.UpdateVMDepsConfigRequestObject) (api.UpdateVMDepsConfigResponseObject, error) {
	_, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)
	if req.Body.NixpkgsChannel != nil {
		ch, verr := vmdeps.ValidateNixpkgsChannel(*req.Body.NixpkgsChannel)
		if verr != nil {
			return nil, verr
		}
		cfg.NixpkgsChannel = ch
	}
	if req.Body.RefreshIntervalDays != nil {
		days, verr := vmdeps.ValidateRefreshIntervalDays(*req.Body.RefreshIntervalDays)
		if verr != nil {
			return nil, verr
		}
		cfg.RefreshIntervalDays = days
	}
	if req.Body.AutoUpdate != nil {
		cfg.AutoUpdate = *req.Body.AutoUpdate
	}
	if req.Body.NixpkgsRev != nil {
		rev, verr := vmdeps.ValidateNixpkgsRev(*req.Body.NixpkgsRev)
		if verr != nil {
			return nil, verr
		}
		if rev != cfg.NixpkgsRev {
			if cfg.NixpkgsRev != "" && cfg.NixpkgsRev != vmdeps.LegacyInvalidNixpkgsRev {
				cfg.PreviousNixpkgsRev = cfg.NixpkgsRev
			}
			now := time.Now().UTC()
			cfg.PinnedAt = &now
		} else if cfg.PinnedAt == nil {
			now := time.Now().UTC()
			cfg.PinnedAt = &now
		}
		cfg.NixpkgsRev = rev
		// Explicitly pasting a manual SHA pauses automatic updates unless the
		// caller also turned auto_update on in the same patch.
		if req.Body.AutoUpdate == nil {
			cfg.AutoUpdate = false
		}
	}
	if req.Body.ApprovedToolbox != nil {
		clean, verr := vmdeps.NormalizeNixPackageList(*req.Body.ApprovedToolbox, vmdeps.MaxToolboxPackages)
		if verr != nil {
			return nil, verr
		}
		cfg.ApprovedToolbox = clean
	}
	b, err := json.Marshal(cfg)
	if err != nil {
		return nil, err
	}
	if _, err := s.Q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           ws,
		VmDepsConfig: b,
	}); err != nil {
		return nil, err
	}
	s.notifyNixpkgsRevChanged(cfg.NixpkgsRev)
	out, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	return api.UpdateVMDepsConfig200JSONResponse(out), nil
}

func (s *Server) RefreshVMDepsPin(ctx context.Context, req api.RefreshVMDepsPinRequestObject) (api.RefreshVMDepsPinResponseObject, error) {
	_, _, ws := me(ctx)
	if s.NixpkgsResolver == nil {
		return nil, apperr.Conflict("nixpkgs channel resolver is not configured")
	}
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)
	if req.Body != nil && req.Body.Channel != nil && strings.TrimSpace(*req.Body.Channel) != "" {
		ch, verr := vmdeps.ValidateNixpkgsChannel(*req.Body.Channel)
		if verr != nil {
			return nil, verr
		}
		cfg.NixpkgsChannel = ch
	}

	resolvedRev, err := s.NixpkgsResolver.ResolveChannel(ctx, cfg.NixpkgsChannel)
	if err != nil {
		return nil, apperr.Conflict("failed to resolve %s from channels.nixos.org: %v", cfg.NixpkgsChannel, err)
	}
	prevRev := cfg.NixpkgsRev
	next, updated, err := cfg.ApplyResolvedRev(resolvedRev, time.Now().UTC())
	if err != nil {
		return nil, err
	}
	b, err := json.Marshal(next)
	if err != nil {
		return nil, err
	}
	if _, err := s.Q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           ws,
		VmDepsConfig: b,
	}); err != nil {
		return nil, err
	}
	s.notifyNixpkgsRevChanged(next.NixpkgsRev)

	prewarm := req.Body == nil || req.Body.PrewarmToolbox == nil || *req.Body.PrewarmToolbox
	if updated && prewarm && len(next.ApprovedToolbox) > 0 {
		if _, err := s.Q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
			WorkspaceID: ws,
			Op:          "prewarm_package",
			Target:      strings.Join(next.ApprovedToolbox, ","),
			FlakeRef:    next.FlakeRef(),
		}); err != nil {
			return nil, err
		}
	}

	outCfg, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	resp := api.VMDepsPinRefreshResponse{
		Config:      outCfg,
		Updated:     updated,
		ResolvedRev: resolvedRev,
	}
	if updated && prevRev != "" && prevRev != vmdeps.LegacyInvalidNixpkgsRev {
		resp.PreviousRev = &prevRev
	}
	return api.RefreshVMDepsPin200JSONResponse(resp), nil
}

func (s *Server) RollbackVMDepsPin(ctx context.Context, _ api.RollbackVMDepsPinRequestObject) (api.RollbackVMDepsPinResponseObject, error) {
	_, _, ws := me(ctx)
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)
	rolled, err := cfg.Rollback(time.Now().UTC())
	if err != nil {
		return nil, err
	}
	b, err := json.Marshal(rolled)
	if err != nil {
		return nil, err
	}
	if _, err := s.Q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           ws,
		VmDepsConfig: b,
	}); err != nil {
		return nil, err
	}
	s.notifyNixpkgsRevChanged(rolled.NixpkgsRev)
	out, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	return api.RollbackVMDepsPin200JSONResponse(out), nil
}

func (s *Server) AddVMDepsToolboxPackage(ctx context.Context, req api.AddVMDepsToolboxPackageRequestObject) (api.AddVMDepsToolboxPackageResponseObject, error) {
	_, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)
	nextCfg, pkg, _, err := cfg.AddToolboxPackage(req.Body.Package)
	if err != nil {
		return nil, err
	}
	b, err := json.Marshal(nextCfg)
	if err != nil {
		return nil, err
	}
	if _, err := s.Q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           ws,
		VmDepsConfig: b,
	}); err != nil {
		return nil, err
	}
	if req.Body.Prewarm == nil || *req.Body.Prewarm {
		if _, err := s.Q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
			WorkspaceID: ws,
			Op:          "prewarm_package",
			Target:      pkg,
			FlakeRef:    nextCfg.FlakeRef(),
		}); err != nil {
			return nil, err
		}
	}
	out, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	return api.AddVMDepsToolboxPackage200JSONResponse(out), nil
}

func (s *Server) RemoveVMDepsToolboxPackage(ctx context.Context, req api.RemoveVMDepsToolboxPackageRequestObject) (api.RemoveVMDepsToolboxPackageResponseObject, error) {
	_, _, ws := me(ctx)
	decoded, err := url.PathUnescape(req.Pkg)
	if err != nil {
		decoded = req.Pkg
	}
	rawCfg, err := s.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	cfg := vmdeps.ParseWorkspaceConfig(rawCfg)
	nextCfg, _ := cfg.RemoveToolboxPackage(decoded)
	b, err := json.Marshal(nextCfg)
	if err != nil {
		return nil, err
	}
	if _, err := s.Q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           ws,
		VmDepsConfig: b,
	}); err != nil {
		return nil, err
	}
	out, err := s.buildVMDepsWorkspaceConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	return api.RemoveVMDepsToolboxPackage200JSONResponse(out), nil
}

func (s *Server) PruneVMDepsCache(ctx context.Context, req api.PruneVMDepsCacheRequestObject) (api.PruneVMDepsCacheResponseObject, error) {
	_, _, ws := me(ctx)
	kind := "all"
	if req.Body != nil && req.Body.Kind != nil && strings.TrimSpace(*req.Body.Kind) != "" {
		k := strings.ToLower(strings.TrimSpace(*req.Body.Kind))
		switch k {
		case "all", microvm.CacheKindNix, microvm.CacheKindOCI, microvm.CacheKindGoMod, microvm.CacheKindNPM:
			kind = k
		default:
			return nil, apperr.Invalid("kind", "must be all, nix, oci, gomod, or npm")
		}
	}
	job, err := s.Q.CreateRunnerCacheJob(ctx, store.CreateRunnerCacheJobParams{
		WorkspaceID: ws,
		Op:          "prune_cache",
		Target:      kind,
		FlakeRef:    "",
	})
	if err != nil {
		return nil, err
	}
	return api.PruneVMDepsCache202JSONResponse(toAPIRunnerCacheJob(job)), nil
}
