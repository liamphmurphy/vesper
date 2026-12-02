package httpapi

import (
	"encoding/json"
	"net/http"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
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
			if prop.Scope == "project" && prop.ProjectKey != "" && s.Agents != nil {
				var o agentdef.Override
				if prop.Kind == "curator_cleanup" {
					o.SkillsRemove = []string{prop.Name}
				} else {
					o.SkillsAdd = []agentdef.Skill{{Name: prop.Name, Description: prop.Description, Body: prop.Body}}
				}
				return s.Agents.SetOverride(r.Context(), ws, u.ID, prop.TargetID, prop.ProjectKey, o)
			}
			return nil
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
		p, err := s.skillProposalsService().Resolve(r.Context(), ws, id, false, nil)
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
}
