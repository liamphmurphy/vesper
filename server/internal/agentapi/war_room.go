package agentapi

import (
	"context"
	"fmt"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

func requireWarRoomService(d Deps) (*warroom.Service, error) {
	if d.WarRoom != nil {
		return d.WarRoom, nil
	}
	if d.Runs != nil && d.Runs.Pool != nil {
		return &warroom.Service{Pool: d.Runs.Pool, Artifacts: d.Runs.Artifacts, Calendar: d.Calendar}, nil
	}
	return nil, apperr.Conflict("War Room service is unavailable")
}

// resolvePersonaIDs maps explicit UUIDs or case-insensitive persona names to valid persona IDs.
// When neither is provided, selects up to 3 distinct personas in the workspace.
func resolveWarRoomPersonaIDs(ctx context.Context, d Deps, ws, userID uuid.UUID, rawIDs, rawNames []string) ([]uuid.UUID, error) {
	if d.Runs == nil || d.Runs.Pool == nil {
		return nil, apperr.Conflict("persona lookup unavailable")
	}
	rows, err := d.Runs.Pool.Query(ctx,
		`SELECT id, name FROM personas WHERE workspace_id = $1 AND user_id = $2 ORDER BY created_at ASC`,
		ws, userID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	type pRow struct {
		id   uuid.UUID
		name string
	}
	var all []pRow
	byID := map[uuid.UUID]bool{}
	byName := map[string]uuid.UUID{}
	for rows.Next() {
		var r pRow
		if err := rows.Scan(&r.id, &r.name); err != nil {
			return nil, err
		}
		all = append(all, r)
		byID[r.id] = true
		byName[strings.ToLower(strings.TrimSpace(r.name))] = r.id
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}

	seen := map[uuid.UUID]bool{}
	out := make([]uuid.UUID, 0, len(rawIDs)+len(rawNames))
	add := func(id uuid.UUID) {
		if !seen[id] {
			seen[id] = true
			out = append(out, id)
		}
	}
	for _, s := range rawIDs {
		id, err := uuid.Parse(strings.TrimSpace(s))
		if err != nil || !byID[id] {
			return nil, apperr.Invalid("persona_ids", "unknown persona id %q", s)
		}
		add(id)
	}
	for _, name := range rawNames {
		key := strings.ToLower(strings.TrimSpace(name))
		if key == "" {
			continue
		}
		id, ok := byName[key]
		if !ok {
			return nil, apperr.Invalid("persona_names", "unknown persona %q", name)
		}
		add(id)
	}
	if len(out) == 0 {
		for _, p := range all {
			add(p.id)
			if len(out) >= 3 {
				break
			}
		}
	}
	if len(out) < warroom.MinPersonas {
		return nil, apperr.Invalid("persona_ids", "War Room requires at least %d personas", warroom.MinPersonas)
	}
	if len(out) > warroom.MaxPersonas {
		out = out[:warroom.MaxPersonas]
	}
	return out, nil
}

// ---- start_war_room ----

type StartWarRoomIn struct {
	Title             string                          `json:"title" jsonschema:"Short decision title"`
	Prompt            string                          `json:"prompt" jsonschema:"The architectural, product, or personal decision question to deliberate"`
	ContextSummary    string                          `json:"context_summary,omitempty" jsonschema:"Shared facts, constraints, and goals visible to all personas"`
	PersonaIDs        []string                        `json:"persona_ids,omitempty" jsonschema:"Optional saved persona UUIDs to participate (can be combined with ephemeral_personas)"`
	PersonaNames      []string                        `json:"persona_names,omitempty" jsonschema:"Optional saved persona names (e.g. Judy, Tech Lead, Mastermind)"`
	EphemeralPersonas []warroom.EphemeralPersonaInput `json:"ephemeral_personas,omitempty" jsonschema:"Optional session-scoped temporary personas (name, role, instructions) created just for this War Room"`
	AutoGeneratePanel bool                            `json:"auto_generate_panel,omitempty" jsonschema:"When true, automatically generate a tailored panel of temporary personas for this prompt"`
	PanelCount        int                             `json:"panel_count,omitempty" jsonschema:"Number of temporary personas to generate when auto_generate_panel is true (2-6, default 4)"`
	PanelPreset       string                          `json:"panel_preset,omitempty" jsonschema:"Optional preset for auto_generate_panel: general, architecture, product, or red_team"`
	LinkedPaths       []string                        `json:"linked_paths,omitempty" jsonschema:"Optional Knowledge page paths for reference"`
	RepoURL           string                          `json:"repo_url,omitempty" jsonschema:"Optional GitHub repository URL"`
	SpaceID           string                          `json:"space_id,omitempty" jsonschema:"Optional Space UUID"`
	DefaultModel      string                          `json:"default_model,omitempty" jsonschema:"Optional default harness:model spec for the panel and synthesizer (e.g. claude_code:claude-sonnet-4-6)"`
	PersonaModels     map[string]string               `json:"persona_models,omitempty" jsonschema:"Optional map of saved persona UUID to harness:model override"`
}

func startWarRoomTool(ctx context.Context, d Deps, c agents.Caller, in StartWarRoomIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "start_war_room")
	if err != nil {
		return nil, err
	}
	svc, err := requireWarRoomService(d)
	if err != nil {
		return nil, err
	}
	ephemerals := append([]warroom.EphemeralPersonaInput(nil), in.EphemeralPersonas...)
	if in.AutoGeneratePanel && len(ephemerals) == 0 {
		suggested, serr := svc.SuggestPanel(ctx, c.Agent.WorkspaceID, scope.UserID, warroom.SuggestPanelInput{
			Title:          in.Title,
			Prompt:         in.Prompt,
			ContextSummary: in.ContextSummary,
			Count:          in.PanelCount,
			Preset:         in.PanelPreset,
		})
		if serr != nil {
			return nil, serr
		}
		for _, p := range suggested.Personas {
			id := p.ID
			ephemerals = append(ephemerals, warroom.EphemeralPersonaInput{
				ID:           &id,
				Name:         p.Name,
				Role:         p.Role,
				Instructions: p.Instructions,
				Color:        p.Color,
				Model:        p.Model,
			})
		}
	}
	var pids []uuid.UUID
	if len(in.PersonaIDs) > 0 || len(in.PersonaNames) > 0 || len(ephemerals) == 0 {
		pids, err = resolveWarRoomPersonaIDs(ctx, d, c.Agent.WorkspaceID, scope.UserID, in.PersonaIDs, in.PersonaNames)
		if err != nil {
			// If explicit personas were requested, return the error; if none were
			// specified and the user has fewer than MinPersonas saved personas,
			// fall back to generating a temporary panel automatically.
			if len(in.PersonaIDs) > 0 || len(in.PersonaNames) > 0 {
				return nil, err
			}
			suggested, serr := svc.SuggestPanel(ctx, c.Agent.WorkspaceID, scope.UserID, warroom.SuggestPanelInput{
				Title:          in.Title,
				Prompt:         in.Prompt,
				ContextSummary: in.ContextSummary,
				Count:          in.PanelCount,
				Preset:         in.PanelPreset,
			})
			if serr != nil {
				return nil, err
			}
			for _, p := range suggested.Personas {
				id := p.ID
				ephemerals = append(ephemerals, warroom.EphemeralPersonaInput{
					ID:           &id,
					Name:         p.Name,
					Role:         p.Role,
					Instructions: p.Instructions,
					Color:        p.Color,
					Model:        p.Model,
				})
			}
		}
	}
	var spaceID *uuid.UUID
	if strings.TrimSpace(in.SpaceID) != "" {
		parsed, perr := uuid.Parse(strings.TrimSpace(in.SpaceID))
		if perr != nil {
			return nil, apperr.Invalid("space_id", "must be a UUID")
		}
		spaceID = &parsed
	} else if scope.SpaceID != nil {
		spaceID = scope.SpaceID
	}
	sess, err := svc.CreateSession(ctx, c.Agent.WorkspaceID, scope.UserID, warroom.CreateSessionInput{
		SpaceID:           spaceID,
		Title:             in.Title,
		Prompt:            in.Prompt,
		ContextSummary:    in.ContextSummary,
		LinkedPaths:       in.LinkedPaths,
		RepoURL:           in.RepoURL,
		DefaultModel:      in.DefaultModel,
		PersonaModels:     in.PersonaModels,
		PersonaIDs:        pids,
		EphemeralPersonas: ephemerals,
	})
	if err != nil {
		return nil, err
	}
	var detail warroom.SessionDetail
	if svc.Runner != nil {
		detail, err = svc.RunDeliberation(ctx, c.Agent.WorkspaceID, scope.UserID, sess.ID, warroom.PhaseAll)
	} else {
		detail, err = svc.EnqueueDeliberation(ctx, c.Agent.WorkspaceID, scope.UserID, sess.ID, warroom.PhaseAll)
	}
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"session_id":       detail.Session.ID,
		"url":              fmt.Sprintf("/war-room/%s", detail.Session.ID),
		"status":           detail.Session.Status,
		"blind_count":      len(detail.BlindEntries),
		"red_team_count":   len(detail.RedTeamEntries),
		"synthesis":        detail.Session.Synthesis,
		"blind_entries":    detail.BlindEntries,
		"red_team_entries": detail.RedTeamEntries,
	}, nil
}

// ---- get_war_room_synthesis ----

type GetWarRoomSynthesisIn struct {
	SessionID string `json:"session_id,omitempty" jsonschema:"War Room session UUID; omit to list recent War Room sessions"`
}

func getWarRoomSynthesisTool(ctx context.Context, d Deps, c agents.Caller, in GetWarRoomSynthesisIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "get_war_room_synthesis")
	if err != nil {
		return nil, err
	}
	svc, err := requireWarRoomService(d)
	if err != nil {
		return nil, err
	}
	if strings.TrimSpace(in.SessionID) == "" {
		sessions, err := svc.ListSessions(ctx, c.Agent.WorkspaceID, scope.UserID, 20)
		if err != nil {
			return nil, err
		}
		return map[string]any{"sessions": sessions}, nil
	}
	id, err := uuid.Parse(strings.TrimSpace(in.SessionID))
	if err != nil {
		return nil, apperr.Invalid("session_id", "must be a UUID")
	}
	detail, err := svc.GetSession(ctx, c.Agent.WorkspaceID, scope.UserID, id)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"url":              fmt.Sprintf("/war-room/%s", detail.Session.ID),
		"session":          detail.Session,
		"blind_entries":    detail.BlindEntries,
		"red_team_entries": detail.RedTeamEntries,
		"linked_decisions": detail.LinkedDecisions,
	}, nil
}

// ---- record_decision_outcome ----

type RecordDecisionOutcomeIn struct {
	DecisionID            string   `json:"decision_id" jsonschema:"Decision Ledger entry UUID"`
	Outcome               string   `json:"outcome" jsonschema:"Outcome grade: succeeded, mixed, or failed"`
	OutcomeNotes          string   `json:"outcome_notes,omitempty" jsonschema:"What actually happened and key lessons learned"`
	PrescientPersonaIDs   []string `json:"prescient_persona_ids,omitempty" jsonschema:"Optional UUIDs of personas whose blind stance or red-team warning proved prescient"`
	PrescientPersonaNames []string `json:"prescient_persona_names,omitempty" jsonschema:"Optional names of prescient personas"`
}

func recordDecisionOutcomeTool(ctx context.Context, d Deps, c agents.Caller, in RecordDecisionOutcomeIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "record_decision_outcome")
	if err != nil {
		return nil, err
	}
	svc, err := requireWarRoomService(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.DecisionID))
	if err != nil {
		return nil, apperr.Invalid("decision_id", "must be a UUID")
	}
	var prescient []uuid.UUID
	if len(in.PrescientPersonaIDs) > 0 || len(in.PrescientPersonaNames) > 0 {
		// Resolve names/IDs cleanly even if only 1 persona was prescient.
		if d.Runs != nil && d.Runs.Pool != nil {
			rows, qerr := d.Runs.Pool.Query(ctx, `SELECT id, name FROM personas WHERE workspace_id = $1 AND user_id = $2`, c.Agent.WorkspaceID, scope.UserID)
			if qerr == nil {
				byName := map[string]uuid.UUID{}
				for rows.Next() {
					var pid uuid.UUID
					var pname string
					if rows.Scan(&pid, &pname) == nil {
						byName[strings.ToLower(strings.TrimSpace(pname))] = pid
					}
				}
				rows.Close()
				seen := map[uuid.UUID]bool{}
				for _, raw := range in.PrescientPersonaIDs {
					if pid, perr := uuid.Parse(strings.TrimSpace(raw)); perr == nil && !seen[pid] {
						seen[pid] = true
						prescient = append(prescient, pid)
					}
				}
				for _, name := range in.PrescientPersonaNames {
					if pid, ok := byName[strings.ToLower(strings.TrimSpace(name))]; ok && !seen[pid] {
						seen[pid] = true
						prescient = append(prescient, pid)
					}
				}
			}
		}
	}
	entry, err := svc.RecordOutcome(ctx, c.Agent.WorkspaceID, scope.UserID, id, warroom.RecordOutcomeInput{
		Outcome:             in.Outcome,
		OutcomeNotes:        in.OutcomeNotes,
		PrescientPersonaIDs: prescient,
	})
	if err != nil {
		return nil, err
	}
	stats, _ := svc.GetCalibrationStats(ctx, c.Agent.WorkspaceID, scope.UserID)
	return map[string]any{
		"decision":    entry,
		"calibration": stats,
	}, nil
}

// ---- list_due_decision_reviews ----

type ListDueDecisionReviewsIn struct {
	IncludeAll bool `json:"include_all,omitempty" jsonschema:"When true, include all decisions in addition to due reviews"`
}

func listDueDecisionReviewsTool(ctx context.Context, d Deps, c agents.Caller, in ListDueDecisionReviewsIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "list_due_decision_reviews")
	if err != nil {
		return nil, err
	}
	svc, err := requireWarRoomService(d)
	if err != nil {
		return nil, err
	}
	due, err := svc.ListDueDecisions(ctx, c.Agent.WorkspaceID, scope.UserID)
	if err != nil {
		return nil, err
	}
	stats, err := svc.GetCalibrationStats(ctx, c.Agent.WorkspaceID, scope.UserID)
	if err != nil {
		return nil, err
	}
	out := map[string]any{
		"due_decisions": due,
		"calibration":   stats,
	}
	if in.IncludeAll {
		all, err := svc.ListDecisions(ctx, c.Agent.WorkspaceID, scope.UserID, "all")
		if err != nil {
			return nil, err
		}
		out["all_decisions"] = all
	}
	return out, nil
}
