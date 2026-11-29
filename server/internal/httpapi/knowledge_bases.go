package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"
	"strings"

	"github.com/jackc/pgx/v5"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type knowledgeBasePayload struct {
	Name        string         `json:"name"`
	Description string         `json:"description"`
	Folder      string         `json:"folder"`
	ViewType    string         `json:"view_type"`
	Spec        *wiki.BaseSpec `json:"spec"`
	Raw         string         `json:"raw"`
}

func (p knowledgeBasePayload) toInput() (wiki.BaseInput, error) {
	var spec wiki.BaseSpec
	if strings.TrimSpace(p.Raw) != "" {
		parsed, err := wiki.ParseBaseSpec(p.Raw)
		if err != nil {
			return wiki.BaseInput{}, err
		}
		spec = parsed
	} else if p.Spec != nil {
		spec = *p.Spec
	}
	return wiki.BaseInput{
		Name:        p.Name,
		Description: p.Description,
		Folder:      p.Folder,
		ViewType:    p.ViewType,
		Spec:        spec,
	}, nil
}

func (s *Server) knowledgeBaseRoutes(mux *http.ServeMux) {
	handle := func(pattern string, fn func(*http.Request) (any, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			result, err := fn(r)
			if err != nil {
				if errors.Is(err, pgx.ErrNoRows) {
					err = apperr.ErrNotFound
				}
				s.responseError(w, r, err)
				return
			}
			w.Header().Set("Content-Type", "application/json")
			w.Header().Set("Cache-Control", "no-store")
			_ = json.NewEncoder(w).Encode(result)
		})
	}

	handle("GET /api/v1/knowledge/bases", func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		bases, err := s.Wiki.ListBases(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		return map[string]any{"bases": bases}, nil
	})

	handle("POST /api/v1/knowledge/bases", func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in knowledgeBasePayload
		if err := knowledgeJSON(r, &in); err != nil {
			return nil, err
		}
		baseIn, err := in.toInput()
		if err != nil {
			return nil, err
		}
		return s.Wiki.CreateBase(r.Context(), ws, &u.ID, baseIn)
	})

	handle("POST /api/v1/knowledge/bases/query", func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in struct {
			Spec *wiki.BaseSpec `json:"spec"`
			Raw  string         `json:"raw"`
		}
		if err := knowledgeJSON(r, &in); err != nil {
			return nil, err
		}
		var spec wiki.BaseSpec
		if strings.TrimSpace(in.Raw) != "" {
			parsed, err := wiki.ParseBaseSpec(in.Raw)
			if err != nil {
				return nil, err
			}
			spec = parsed
		} else if in.Spec != nil {
			spec = *in.Spec
		}
		ctx := pageview.Person(r.Context(), u.ID)
		return wiki.EvaluateBase(ctx, s.Pool, s.Q, ws, spec)
	})

	handle("PATCH /api/v1/knowledge/bases/cells", func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		var in struct {
			Updates []wiki.BasePropertyUpdate `json:"updates"`
		}
		if err := knowledgeJSON(r, &in); err != nil {
			return nil, err
		}
		updated, err := wiki.BulkUpdateBasePropertiesAsUser(r.Context(), s.Wiki, ws, u.ID, in.Updates)
		if err != nil {
			return nil, err
		}
		return map[string]any{"updated": updated}, nil
	})

	handle("GET /api/v1/knowledge/bases/{id}", func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		id, err := knowledgeID(r, "id")
		if err != nil {
			return nil, err
		}
		return s.Wiki.GetBase(r.Context(), ws, id)
	})

	handle("PUT /api/v1/knowledge/bases/{id}", func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		id, err := knowledgeID(r, "id")
		if err != nil {
			return nil, err
		}
		var in knowledgeBasePayload
		if err := knowledgeJSON(r, &in); err != nil {
			return nil, err
		}
		baseIn, err := in.toInput()
		if err != nil {
			return nil, err
		}
		return s.Wiki.UpdateBase(r.Context(), ws, id, baseIn)
	})

	handle("DELETE /api/v1/knowledge/bases/{id}", func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		id, err := knowledgeID(r, "id")
		if err != nil {
			return nil, err
		}
		if err := s.Wiki.DeleteBase(r.Context(), ws, id); err != nil {
			return nil, err
		}
		return map[string]any{"deleted": true, "id": id}, nil
	})

	handle("GET /api/v1/knowledge/bases/{id}/rows", func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		id, err := knowledgeID(r, "id")
		if err != nil {
			return nil, err
		}
		base, err := s.Wiki.GetBase(r.Context(), ws, id)
		if err != nil {
			return nil, err
		}
		spec := base.Spec
		if spec.Folder == "" && base.Folder != "" {
			spec.Folder = base.Folder
		}
		if spec.View == "" {
			spec.View = base.ViewType
		}
		ctx := pageview.Person(r.Context(), u.ID)
		res, err := wiki.EvaluateBase(ctx, s.Pool, s.Q, ws, spec)
		if err != nil {
			return nil, err
		}
		res.BaseID = &base.ID
		res.Name = base.Name
		res.ViewType = base.ViewType
		return res, nil
	})
}
