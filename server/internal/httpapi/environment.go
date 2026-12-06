package httpapi

import (
	"context"
	"encoding/json"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (s *Server) runnerStatus(ctx context.Context) (api.RunnerStatus, error) {
	out := api.RunnerStatus{Runners: []api.RunnerInfo{}}
	_, _, ws := me(ctx)
	cfg, err := s.Q.WorkspaceRunnerSettings(ctx, ws)
	if err != nil {
		return out, err
	}
	out.HostFolderWorkspaces = cfg.HostFolderWorkspaces
	out.MaxConcurrentSubagents = runs.ClampConcurrentSubagents(int(cfg.MaxConcurrentSubagents))
	routing := cfg.SubagentTierRouting
	out.SubagentTierRouting = &routing
	tierModels := map[string]api.SubagentTierModels{}
	for h, m := range chatmodels.DecodeSubagentTierRules(cfg.SubagentTierModels) {
		tierModels[h] = toAPISubagentTierModels(m)
	}
	out.SubagentTierModels = &tierModels
	if cfg.DefaultAutoRolloverTokens != nil {
		out.DefaultAutoRolloverTokens = nullableOf(cfg.DefaultAutoRolloverTokens)
	}
	var serverRollover int64
	if s.Runs != nil {
		serverRollover = s.Runs.RolloverContextTokens
	}
	effDefaultRollover := runs.EffectiveWorkspaceAutoRollover(cfg.DefaultAutoRolloverTokens, serverRollover)
	out.EffectiveDefaultAutoRolloverTokens = &effDefaultRollover
	rs, err := s.Q.LiveRunners(ctx)
	if err != nil {
		return out, err
	}
	for _, r := range rs {
		info := api.RunnerInfo{Id: r.ID, Backend: api.RunnerInfoBackend(r.Backend), MaxConcurrent: int(r.MaxConcurrent),
			Running: int(r.Running), Version: &r.Version, HeartbeatAt: r.HeartbeatAt}
		if r.HostWorkspacesDir != "" {
			info.HostWorkspacesDir = &r.HostWorkspacesDir
		}
		slots := int(r.MaxConcurrent)
		if r.SlotLimit != nil {
			limit := int(*r.SlotLimit)
			info.SlotLimit = &limit
			slots = min(slots, limit)
		}
		out.Runners = append(out.Runners, info)
		out.Slots += slots
		out.Busy += int(r.Running)
	}
	out.Online = len(rs) > 0
	if !out.Online && s.RunnerStarting != nil && s.RunnerStarting() {
		starting := true
		out.Starting = &starting
	}
	live, err := s.Q.LiveWorkRunsCount(ctx)
	if err != nil {
		return out, err
	}
	out.Live = int(live)
	n, err := s.Q.QueuedRunsCount(ctx)
	out.Queued = int(n)
	return out, err
}

func (s *Server) GetRunnerStatus(ctx context.Context, _ api.GetRunnerStatusRequestObject) (api.GetRunnerStatusResponseObject, error) {
	st, err := s.runnerStatus(ctx)
	return api.GetRunnerStatus200JSONResponse(st), err
}

func toAPISubagentTierModels(m chatmodels.SubagentTierModels) api.SubagentTierModels {
	out := api.SubagentTierModels{}
	if m.Fast != "" {
		v := m.Fast
		out.Fast = &v
	}
	if m.Standard != "" {
		v := m.Standard
		out.Standard = &v
	}
	if m.Deep != "" {
		v := m.Deep
		out.Deep = &v
	}
	return out
}

func (s *Server) UpdateRunnerSettings(ctx context.Context, req api.UpdateRunnerSettingsRequestObject) (api.UpdateRunnerSettingsResponseObject, error) {
	_, _, ws := me(ctx)
	params := store.SetWorkspaceRunnerSettingsParams{
		ID:                   ws,
		HostFolderWorkspaces: req.Body.HostFolderWorkspaces,
		SubagentTierRouting:  req.Body.SubagentTierRouting,
	}
	if req.Body.MaxConcurrentSubagents != nil {
		n := *req.Body.MaxConcurrentSubagents
		if n < runs.MinConcurrentSubagents || n > runs.MaxConcurrentSubagentsCap {
			return nil, apperr.Invalid("max_concurrent_subagents", "must be between %d and %d", runs.MinConcurrentSubagents, runs.MaxConcurrentSubagentsCap)
		}
		v := int32(n)
		params.MaxConcurrentSubagents = &v
	}
	if req.Body.SubagentTierModels != nil {
		raw := chatmodels.SubagentTierRules{}
		for h, entry := range *req.Body.SubagentTierModels {
			var m chatmodels.SubagentTierModels
			if entry.Fast != nil {
				m.Fast = *entry.Fast
			}
			if entry.Standard != nil {
				m.Standard = *entry.Standard
			}
			if entry.Deep != nil {
				m.Deep = *entry.Deep
			}
			raw[h] = m
		}
		norm, err := chatmodels.NormalizeSubagentTierRules(raw)
		if err != nil {
			return nil, apperr.Invalid("subagent_tier_models", "%s", err.Error())
		}
		b, err := json.Marshal(norm)
		if err != nil {
			return nil, err
		}
		params.SubagentTierModels = b
	}
	var rolloverVal *int64
	rolloverSet := req.Body.DefaultAutoRolloverTokens.IsSpecified()
	if rolloverSet && !req.Body.DefaultAutoRolloverTokens.IsNull() {
		v := req.Body.DefaultAutoRolloverTokens.MustGet()
		if v < 0 {
			return nil, apperr.Invalid("default_auto_rollover_tokens", "must be 0 or positive")
		}
		rolloverVal = &v
	}
	if params.HostFolderWorkspaces != nil || params.MaxConcurrentSubagents != nil || params.SubagentTierRouting != nil || params.SubagentTierModels != nil {
		if err := s.Q.SetWorkspaceRunnerSettings(ctx, params); err != nil {
			return nil, err
		}
	}
	if rolloverSet {
		if err := s.Q.SetWorkspaceDefaultAutoRollover(ctx, store.SetWorkspaceDefaultAutoRolloverParams{
			ID:                        ws,
			DefaultAutoRolloverTokens: rolloverVal,
		}); err != nil {
			return nil, err
		}
	}
	st, err := s.runnerStatus(ctx)
	return api.UpdateRunnerSettings200JSONResponse(st), err
}

func (s *Server) SetRunnerSlotLimit(ctx context.Context, req api.SetRunnerSlotLimitRequestObject) (api.SetRunnerSlotLimitResponseObject, error) {
	if !req.Body.Limit.IsSpecified() {
		return nil, apperr.Invalid("limit", "required: a number from 1 to 32, or null")
	}
	var limit *int32
	if !req.Body.Limit.IsNull() {
		n := req.Body.Limit.MustGet()
		if n < 1 || n > 32 {
			return nil, apperr.Invalid("limit", "must be between 1 and 32, or null")
		}
		v := int32(n)
		limit = &v
	}
	if err := s.Q.SetRunnerSlotLimit(ctx, limit); err != nil {
		return nil, err
	}
	st, err := s.runnerStatus(ctx)
	return api.SetRunnerSlotLimit200JSONResponse(st), err
}

func (s *Server) GetRunnerEnvironment(ctx context.Context, req api.GetRunnerEnvironmentRequestObject) (api.GetRunnerEnvironmentResponseObject, error) {
	_, _, workspace := me(ctx)
	status, err := s.runnerStatus(ctx)
	if err != nil {
		return nil, err
	}
	rows, err := s.Q.RunnerEnvironments(ctx, store.RunnerEnvironmentsParams{WorkspaceID: workspace, RunID: req.Params.RunId})
	if err != nil {
		return nil, err
	}
	out := api.RunnerEnvironment{Runner: status, Snapshots: []api.EnvironmentSnapshot{}}
	for _, row := range rows {
		var payload struct {
			Backend string                `json:"backend"`
			Report  api.EnvironmentReport `json:"report"`
		}
		if json.Unmarshal(row.Payload, &payload) != nil {
			continue
		}
		report := payload.Report
		if report.Status != "ready" && report.Status != "failed" && report.Status != "unconfigured" {
			continue
		}
		if report.Tools == nil {
			report.Tools = []api.EnvironmentTool{}
		}
		if report.Caches == nil {
			report.Caches = []api.EnvironmentCache{}
		}
		if report.Packages == nil {
			report.Packages = []api.EnvironmentPackage{}
		}
		if report.GoModules == nil {
			report.GoModules = []string{}
		}
		if report.NpmProjects == nil {
			report.NpmProjects = []string{}
		}
		if report.Playwright == nil {
			report.Playwright = []string{}
		}
		out.Snapshots = append(out.Snapshots, api.EnvironmentSnapshot{
			RunId: row.RunID, RunnerId: row.RunnerID, Backend: payload.Backend, RecordedAt: row.RecordedAt,
			Report: report,
		})
	}
	return api.GetRunnerEnvironment200JSONResponse(out), nil
}
