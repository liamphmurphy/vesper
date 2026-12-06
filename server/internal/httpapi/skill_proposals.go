package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (s *Server) skillProposalsService() *skillproposals.Service {
	s.skillProposalsOnce.Do(func() {
		if s.SkillProposals != nil {
			s.skillProposalsSvc = s.SkillProposals
			return
		}
		s.skillProposalsSvc = skillproposals.NewService(s.Pool)
	})
	return s.skillProposalsSvc
}

// mergeOverrideSkill applies a skill proposal onto an existing project override
// using read-modify-write so previously approved skills and other override
// settings are preserved.
func (s *Server) mergeOverrideSkill(ctx context.Context, ws, userID uuid.UUID, prop skillproposals.Proposal) error {
	var o agentdef.Override
	if s.Q != nil {
		ag, err := s.Q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: prop.TargetID})
		if err != nil {
			return err
		}
		pr, err := s.Q.GetProjectByKey(ctx, store.GetProjectByKeyParams{WorkspaceID: ws, Key: prop.ProjectKey})
		if err != nil {
			return err
		}
		row, err := s.Q.GetOverride(ctx, store.GetOverrideParams{AgentID: ag.ID, ProjectID: pr.ID})
		if err != nil && !errors.Is(err, pgx.ErrNoRows) {
			return err
		}
		if err == nil {
			decoded, derr := agents.DecodeOverride(row.Spec)
			if derr != nil {
				return derr
			}
			o = decoded
		}
	}

	if prop.Kind == "curator_cleanup" {
		o.SkillsAdd = slices.DeleteFunc(o.SkillsAdd, func(sk agentdef.Skill) bool {
			return sk.Name == prop.Name
		})
		if !slices.Contains(o.SkillsRemove, prop.Name) {
			o.SkillsRemove = append(o.SkillsRemove, prop.Name)
		}
	} else {
		replaces := strings.TrimSpace(prop.ReplacesSkill)
		o.SkillsAdd = slices.DeleteFunc(o.SkillsAdd, func(sk agentdef.Skill) bool {
			return sk.Name == prop.Name || (replaces != "" && sk.Name == replaces)
		})
		o.SkillsRemove = slices.DeleteFunc(o.SkillsRemove, func(name string) bool {
			return name == prop.Name
		})
		if replaces != "" && replaces != prop.Name && !slices.Contains(o.SkillsRemove, replaces) {
			o.SkillsRemove = append(o.SkillsRemove, replaces)
		}
		o.SkillsAdd = append(o.SkillsAdd, agentdef.Skill{
			Name:        prop.Name,
			Description: prop.Description,
			Body:        prop.Body,
		})
	}
	return s.Agents.SetOverride(ctx, ws, userID, prop.TargetID, prop.ProjectKey, o)
}

func (s *Server) applyApprovedSkillProposal(ctx context.Context, ws, userID uuid.UUID, prop skillproposals.Proposal) error {
	svc := s.skillProposalsService()
	if prop.Scope == "project" && prop.ProjectKey != "" && s.Agents != nil {
		if err := s.mergeOverrideSkill(ctx, ws, userID, prop); err != nil {
			return err
		}
		projectTarget := strings.TrimSpace(prop.TargetID) + ":" + strings.TrimSpace(prop.ProjectKey)
		if prop.Kind == "curator_cleanup" {
			return svc.DisableActiveSkillByName(ctx, ws, "project", projectTarget, prop.Name)
		}
		propID := prop.ID
		_, err := svc.UpsertActiveSkill(ctx, skillproposals.ActiveSkill{
			WorkspaceID:      ws,
			Scope:            "project",
			TargetID:         projectTarget,
			Name:             prop.Name,
			Description:      prop.Description,
			Body:             prop.Body,
			SourceProposalID: &propID,
		})
		return err
	}

	normScope, normTarget := skillproposals.NormalizeScope(prop.Scope, prop.TargetID)
	if prop.Kind == "curator_cleanup" {
		return svc.DisableActiveSkillByName(ctx, ws, normScope, normTarget, prop.Name)
	}
	if replaces := strings.TrimSpace(prop.ReplacesSkill); replaces != "" && replaces != prop.Name {
		if err := svc.DisableActiveSkillByName(ctx, ws, normScope, normTarget, replaces); err != nil {
			return err
		}
	}
	propID := prop.ID
	_, err := svc.UpsertActiveSkill(ctx, skillproposals.ActiveSkill{
		WorkspaceID:      ws,
		Scope:            normScope,
		TargetID:         normTarget,
		Name:             prop.Name,
		Description:      prop.Description,
		Body:             prop.Body,
		SourceProposalID: &propID,
	})
	return err
}

func (s *Server) skillProposalsRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/skill-proposals", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		status := r.URL.Query().Get("status")
		items, err := s.skillProposalsService().List(r.Context(), ws, status)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"proposals": items})
	})

	mux.HandleFunc("POST /api/v1/skill-proposals/{id}/approve", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid proposal id", "")
			return
		}
		p, err := s.skillProposalsService().Resolve(r.Context(), ws, id, true, func(prop skillproposals.Proposal) error {
			return s.applyApprovedSkillProposal(r.Context(), ws, u.ID, prop)
		})
		if err != nil {
			writeError(w, http.StatusConflict, "conflict", err.Error(), "")
			return
		}
		writeSemanticJSON(w, map[string]any{"proposal": p})
	})

	mux.HandleFunc("POST /api/v1/skill-proposals/{id}/reject", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid proposal id", "")
			return
		}
		var in struct {
			Reason string `json:"reason"`
		}
		if r.Body != nil {
			_ = json.NewDecoder(r.Body).Decode(&in)
		}
		p, err := s.skillProposalsService().ResolveWithReason(r.Context(), ws, id, false, in.Reason, nil)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"proposal": p})
	})

	mux.HandleFunc("POST /api/v1/skill-proposals/curator-pass", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var in struct {
			Scope    string           `json:"scope"`
			TargetID string           `json:"target_id"`
			Skills   []agentdef.Skill `json:"skills"`
		}
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid json", "")
			return
		}
		if in.Scope == "" {
			in.Scope = "project"
		}
		created, err := s.skillProposalsService().RunCuratorPass(r.Context(), ws, in.Scope, in.TargetID, in.Skills)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"proposals": created})
	})

	mux.HandleFunc("GET /api/v1/active-skills", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		scope := r.URL.Query().Get("scope")
		targetID := r.URL.Query().Get("target_id")
		skills, err := s.skillProposalsService().ListActiveSkills(r.Context(), ws, scope, targetID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"skills": skills})
	})

	mux.HandleFunc("DELETE /api/v1/active-skills/{id}", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid skill id", "")
			return
		}
		if err := s.skillProposalsService().DisableActiveSkillByID(r.Context(), ws, id); err != nil {
			if errors.Is(err, pgx.ErrNoRows) {
				writeError(w, http.StatusNotFound, "not_found", "active skill not found", "")
				return
			}
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"disabled": true, "id": id})
	})

	mux.HandleFunc("GET /api/v1/skill-mining-jobs", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var chatID *uuid.UUID
		if rawChat := strings.TrimSpace(r.URL.Query().Get("chat_id")); rawChat != "" {
			parsed, err := uuid.Parse(rawChat)
			if err != nil {
				writeError(w, http.StatusBadRequest, "invalid", "invalid chat_id", "")
				return
			}
			chatID = &parsed
		}
		limit := 20
		if rawLimit := strings.TrimSpace(r.URL.Query().Get("limit")); rawLimit != "" {
			if n, err := strconv.Atoi(rawLimit); err == nil && n > 0 && n <= 100 {
				limit = n
			}
		}
		jobs, err := s.skillProposalsService().ListMiningJobs(r.Context(), ws, chatID, limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"jobs": jobs})
	})

	mux.HandleFunc("POST /api/v1/skill-mining-jobs/trigger", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var in struct {
			ChatID string `json:"chat_id"`
			Note   string `json:"note"`
		}
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid json", "")
			return
		}
		chatID, err := uuid.Parse(strings.TrimSpace(in.ChatID))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid chat_id", "")
			return
		}
		chat, err := s.Q.GetChatSession(r.Context(), store.GetChatSessionParams{ID: chatID, WorkspaceID: ws})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if chat.CreatedBy != u.ID {
			writeError(w, http.StatusForbidden, "forbidden", "chat belongs to another user", "")
			return
		}
		if chat.Temporary {
			writeError(w, http.StatusConflict, "conflict", "temporary chats cannot be mined for skills", "")
			return
		}
		job, created, err := s.enqueueManualSkillMining(r.Context(), ws, chat, in.Note)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"job": job, "created": created})
	})
}

func (s *Server) enqueueManualSkillMining(ctx context.Context, ws uuid.UUID, chat store.ChatSession, note string) (skillproposals.MiningJob, bool, error) {
	personaID := chat.PersonaID
	if chat.SpeakerPersonaID != nil {
		personaID = chat.SpeakerPersonaID
	}
	var personaName, spaceName string
	localOnly := chat.LocalOnly
	if personaID != nil {
		if p, perr := s.Q.GetPersona(ctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: ws, UserID: chat.CreatedBy}); perr == nil {
			personaName = p.Name
			if p.LocalOnly {
				localOnly = true
			}
		}
	}
	if chat.SpaceID != nil {
		if sp, serr := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *chat.SpaceID, WorkspaceID: ws, UserID: chat.CreatedBy}); serr == nil {
			spaceName = sp.Name
		}
	}
	harnessName := strings.TrimSpace(chat.Harness)
	modelName := strings.TrimSpace(chat.Model)
	if chat.CurrentRunID != nil {
		if run, rerr := s.Q.GetRun(ctx, store.GetRunParams{ID: *chat.CurrentRunID, WorkspaceID: ws}); rerr == nil {
			if run.Harness != "" {
				harnessName = run.Harness
			}
			if run.Model != "" {
				modelName = run.Model
			}
		}
	}

	var excerpts []string
	if s.Pool != nil {
		rows, err := s.Pool.Query(ctx, `
			SELECT role, body_md FROM chat_messages
			WHERE session_id = $1 AND role IN ('user', 'assistant')
			ORDER BY seq DESC
			LIMIT 6
		`, chat.ID)
		if err != nil {
			return skillproposals.MiningJob{}, false, err
		}
		defer rows.Close()
		var rev []string
		for rows.Next() {
			var role, body string
			if serr := rows.Scan(&role, &body); serr != nil {
				return skillproposals.MiningJob{}, false, serr
			}
			rev = append(rev, strings.ToUpper(role)+": "+body)
		}
		if err := rows.Err(); err != nil {
			return skillproposals.MiningJob{}, false, err
		}
		for i := len(rev) - 1; i >= 0; i-- {
			excerpts = append(excerpts, rev[i])
		}
	}
	chatID := chat.ID
	triggerSummary := "Manual skill extraction from chat"
	if n := strings.TrimSpace(note); n != "" {
		triggerSummary = "Manual extraction: " + n
	}
	return s.skillProposalsService().EnqueueMiningJob(ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   ws,
		ChatID:        &chatID,
		RunID:         chat.CurrentRunID,
		PersonaID:     personaID,
		SpaceID:       chat.SpaceID,
		Harness:       harnessName,
		Model:         modelName,
		LocalOnly:     localOnly,
		SourceKind:    "manual",
		SourceEventID: "manual:" + chat.ID.String() + ":" + uuid.NewString(),
		RunAfter:      time.Now().UTC(),
		Payload: skillproposals.MiningPayload{
			TriggerSummary:    triggerSummary,
			UserCorrection:    note,
			ResolutionSummary: strings.Join(excerpts, "\n\n"),
			ChatTitle:         chat.Title,
			SpaceName:         spaceName,
			PersonaName:       personaName,
		},
	})
}
