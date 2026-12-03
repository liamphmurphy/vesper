package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/packs"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
)

func (s *Server) packsRoutes(mux *http.ServeMux) {
	loadExisting := func(r *http.Request) (packs.ExistingInventory, error) {
		_, _, ws := me(r.Context())
		inv := packs.ExistingInventory{
			CustomAppSlugs: map[string]bool{},
			BaseNames:      map[string]bool{},
			WorkflowNames:  map[string]bool{},
			SkillNames:     map[string]bool{},
		}
		if s.Pool == nil {
			return inv, nil
		}
		scanSet := func(query string, dst map[string]bool) error {
			rows, err := s.Pool.Query(r.Context(), query, ws)
			if err != nil {
				return err
			}
			defer rows.Close()
			for rows.Next() {
				var v string
				if err := rows.Scan(&v); err != nil {
					return err
				}
				dst[v] = true
			}
			return rows.Err()
		}
		if err := scanSet(`SELECT slug FROM custom_apps WHERE workspace_id = $1`, inv.CustomAppSlugs); err != nil {
			return inv, err
		}
		if err := scanSet(`SELECT name FROM knowledge_bases WHERE workspace_id = $1`, inv.BaseNames); err != nil {
			return inv, err
		}
		if err := scanSet(`SELECT name FROM workflows WHERE workspace_id = $1`, inv.WorkflowNames); err != nil {
			return inv, err
		}
		return inv, nil
	}

	mux.HandleFunc("POST /api/v1/packs/inspect", func(w http.ResponseWriter, r *http.Request) {
		var p packs.Pack
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4<<20)).Decode(&p); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid Vesper Pack JSON"))
			return
		}
		existing, err := loadExisting(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		rep := packs.Inspect(p, existing)
		writeSemanticJSON(w, rep)
	})

	mux.HandleFunc("POST /api/v1/packs/install", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var p packs.Pack
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4<<20)).Decode(&p); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid Vesper Pack JSON"))
			return
		}
		existing, err := loadExisting(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		rep := packs.Inspect(p, existing)
		if !rep.SafeToInstall {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusUnprocessableEntity)
			_ = json.NewEncoder(w).Encode(map[string]any{
				"error":  "pack failed static safety or validation inspection",
				"report": rep,
			})
			return
		}

		// Stage bundled skills via the proposal gate (never bypassing approval).
		stagedSkills := []skillproposals.Proposal{}
		spSvc := s.skillProposalsService()
		for _, sk := range p.Skills {
			target := strings.TrimSpace(sk.TargetHandle)
			if target == "" {
				target = "default"
			}
			prop, err := spSvc.Propose(r.Context(), skillproposals.ProposeRequest{
				WorkspaceID: ws,
				Kind:        "propose",
				Scope:       "global",
				TargetID:    target,
				Name:        sk.Name,
				Description: sk.Description,
				Body:        sk.Body,
				Rationale:   "Imported from Vesper Pack " + p.Slug + " (" + p.Version + ")",
			})
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			stagedSkills = append(stagedSkills, prop)
		}

		writeSemanticJSON(w, map[string]any{
			"installed":       true,
			"pack":            p.Slug,
			"report":          rep,
			"staged_skills":   stagedSkills,
			"planned_changes": rep.Diff,
		})
	})

	mux.HandleFunc("GET /api/v1/packs/export", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		slug := strings.TrimSpace(r.URL.Query().Get("slug"))
		if slug == "" {
			slug = "workspace-pack"
		}
		name := strings.TrimSpace(r.URL.Query().Get("name"))
		if name == "" {
			name = "Workspace Pack"
		}
		out := packs.Pack{
			SchemaVersion:     packs.SchemaVersionV1,
			Slug:              slug,
			Name:              name,
			Version:           "1.0.0",
			CapabilityProfile: "propose_only",
		}
		if s.Pool != nil {
			rows, err := s.Pool.Query(r.Context(), `
				SELECT slug, name, description
				FROM custom_apps
				WHERE workspace_id = $1
				ORDER BY slug ASC
				LIMIT 50
			`, ws)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			defer rows.Close()
			for rows.Next() {
				var app packs.PackCustomApp
				if err := rows.Scan(&app.Slug, &app.Name, &app.Description); err != nil {
					s.responseError(w, r, err)
					return
				}
				out.CustomApps = append(out.CustomApps, app)
			}
			if err := rows.Err(); err != nil {
				s.responseError(w, r, err)
				return
			}
		}
		writeSemanticJSON(w, out)
	})
}
