package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/capprofile"
)

func (s *Server) capabilityProfileRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/capability-profiles", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		type assignment struct {
			TargetType string `json:"target_type"`
			TargetID   string `json:"target_id"`
			TargetName string `json:"target_name"`
			Profile    string `json:"profile"`
		}
		assignments := []assignment{}

		if s.Pool != nil {
			appendTargetRows := func(targetType, query string) error {
				rows, err := s.Pool.Query(r.Context(), query, ws)
				if err != nil {
					return err
				}
				defer rows.Close()
				for rows.Next() {
					var id uuid.UUID
					var name, prof string
					if err := rows.Scan(&id, &name, &prof); err != nil {
						return err
					}
					assignments = append(assignments, assignment{
						TargetType: targetType,
						TargetID:   id.String(),
						TargetName: name,
						Profile:    prof,
					})
				}
				return rows.Err()
			}

			if err := appendTargetRows("space", `
				SELECT id, name, capability_profile
				FROM chat_spaces
				WHERE workspace_id = $1
				ORDER BY name ASC
			`); err != nil {
				s.responseError(w, r, err)
				return
			}
			if err := appendTargetRows("trigger", `
				SELECT id, name, capability_profile
				FROM workflow_triggers
				WHERE workspace_id = $1
				ORDER BY name ASC
			`); err != nil {
				s.responseError(w, r, err)
				return
			}

			var bridgeProf string
			err := s.Pool.QueryRow(r.Context(), `
				SELECT capability_profile FROM messaging_bridge_configs WHERE workspace_id = $1
			`, ws).Scan(&bridgeProf)
			if err == nil {
				assignments = append(assignments, assignment{
					TargetType: "messaging_bridge",
					TargetID:   ws.String(),
					TargetName: "Messaging Bridge",
					Profile:    bridgeProf,
				})
			} else if !errors.Is(err, pgx.ErrNoRows) {
				s.responseError(w, r, err)
				return
			}
		}

		writeSemanticJSON(w, map[string]any{
			"profiles":    capprofile.List(),
			"assignments": assignments,
		})
	})

	mux.HandleFunc("PUT /api/v1/capability-profiles/assign", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var body struct {
			TargetType string `json:"target_type"` // "space" | "trigger" | "messaging_bridge"
			TargetID   string `json:"target_id"`
			Profile    string `json:"profile"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		if !capprofile.Valid(body.Profile) {
			s.responseError(w, r, apperr.Invalid("profile", "must be one of read_only, propose_only, sandboxed_repo, full_workbench"))
			return
		}
		prof := strings.ToLower(strings.TrimSpace(body.Profile))
		switch strings.ToLower(strings.TrimSpace(body.TargetType)) {
		case "space":
			id, err := uuid.Parse(strings.TrimSpace(body.TargetID))
			if err != nil {
				s.responseError(w, r, apperr.Invalid("target_id", "must be a UUID"))
				return
			}
			tag, err := s.Pool.Exec(r.Context(), `
				UPDATE chat_spaces SET capability_profile = $3
				WHERE id = $1 AND workspace_id = $2
			`, id, ws, prof)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			if tag.RowsAffected() == 0 {
				s.responseError(w, r, apperr.ErrNotFound)
				return
			}
		case "trigger":
			id, err := uuid.Parse(strings.TrimSpace(body.TargetID))
			if err != nil {
				s.responseError(w, r, apperr.Invalid("target_id", "must be a UUID"))
				return
			}
			tag, err := s.Pool.Exec(r.Context(), `
				UPDATE workflow_triggers SET capability_profile = $3
				WHERE id = $1 AND workspace_id = $2
			`, id, ws, prof)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			if tag.RowsAffected() == 0 {
				s.responseError(w, r, apperr.ErrNotFound)
				return
			}
		case "messaging_bridge":
			_, err := s.Pool.Exec(r.Context(), `
				INSERT INTO messaging_bridge_configs (workspace_id, capability_profile)
				VALUES ($1, $2)
				ON CONFLICT (workspace_id) DO UPDATE SET capability_profile = EXCLUDED.capability_profile, updated_at = now()
			`, ws, prof)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
		default:
			s.responseError(w, r, apperr.Invalid("target_type", "must be space, trigger, or messaging_bridge"))
			return
		}

		p, _ := capprofile.Lookup(prof)
		writeSemanticJSON(w, map[string]any{
			"ok":      true,
			"profile": p,
		})
	})
}
