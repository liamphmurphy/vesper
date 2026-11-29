package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

func (s *Server) localModelsService() *localmodel.Service {
	var box *secrets.Box
	if s.Secrets != nil {
		box = s.Secrets.Box
	}
	return &localmodel.Service{
		Pool: s.Pool,
		Box:  box,
	}
}

func (s *Server) localModelsRoutes(mux *http.ServeMux) {
	reply := func(w http.ResponseWriter, r *http.Request, result any, status int, err error) {
		if err != nil {
			if errors.Is(err, pgx.ErrNoRows) {
				err = apperr.ErrNotFound
			} else if errors.Is(err, secrets.ErrNoKey) {
				err = apperr.Invalid("api_key", "SECRETS_KEY is not configured on this server")
			}
			s.responseError(w, r, err)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		if status != http.StatusNoContent && result != nil {
			_ = json.NewEncoder(w).Encode(result)
		}
	}
	person := func(pattern string, fn func(*http.Request) (any, int, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			result, status, err := fn(r)
			reply(w, r, result, status, err)
		})
	}

	person("GET /api/v1/local-models/providers", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		providers, err := s.localModelsService().ListProviders(r.Context(), ws)
		if err != nil {
			return nil, 0, err
		}
		return map[string]any{"providers": providers}, http.StatusOK, nil
	})

	person("POST /api/v1/local-models/providers", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		var in localmodel.UpsertProviderInput
		if err := httpClientJSON(r, &in, 64<<10); err != nil {
			return nil, 0, err
		}
		in.ID = nil
		provider, err := s.localModelsService().UpsertProvider(r.Context(), ws, in)
		if err != nil {
			return nil, 0, err
		}
		return map[string]any{"provider": provider}, http.StatusCreated, nil
	})

	person("PATCH /api/v1/local-models/providers/{id}", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in localmodel.PatchProviderInput
		if err := httpClientJSON(r, &in, 64<<10); err != nil {
			return nil, 0, err
		}
		provider, err := s.localModelsService().PatchProvider(r.Context(), ws, id, in)
		if err != nil {
			return nil, 0, err
		}
		return map[string]any{"provider": provider}, http.StatusOK, nil
	})

	person("DELETE /api/v1/local-models/providers/{id}", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		if err := s.localModelsService().DeleteProvider(r.Context(), ws, id); err != nil {
			return nil, 0, err
		}
		return nil, http.StatusNoContent, nil
	})

	person("POST /api/v1/local-models/providers/{id}/probe", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		provider, err := s.localModelsService().ProbeProvider(r.Context(), ws, id)
		if err != nil {
			return nil, 0, err
		}
		return map[string]any{"provider": provider}, http.StatusOK, nil
	})

	person("GET /api/v1/local-models/status", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		svc := s.localModelsService()
		providers, err := svc.ListProviders(r.Context(), ws)
		if err != nil {
			return nil, 0, err
		}
		models, err := svc.LocalModelsForCatalog(r.Context(), ws)
		if err != nil {
			return nil, 0, err
		}
		var autoFallback, backgroundTasksLocal, hasHealthy bool
		for _, p := range providers {
			if !p.Enabled {
				continue
			}
			if p.AutoFallback {
				autoFallback = true
			}
			if p.BackgroundTasksLocal {
				backgroundTasksLocal = true
			}
			if p.LastStatus == "ok" {
				hasHealthy = true
			}
		}
		return map[string]any{
			"providers":              providers,
			"models":                 models,
			"auto_fallback":          autoFallback,
			"background_tasks_local": backgroundTasksLocal,
			"has_healthy_provider":   hasHealthy,
		}, http.StatusOK, nil
	})

	person("PUT /api/v1/spaces/{id}/local-only", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in struct {
			LocalOnly bool `json:"local_only"`
		}
		if err := httpClientJSON(r, &in, 16<<10); err != nil {
			return nil, 0, err
		}
		if err := s.localModelsService().SetSpaceLocalOnly(r.Context(), ws, id, in.LocalOnly); err != nil {
			return nil, 0, err
		}
		return map[string]any{"id": id, "local_only": in.LocalOnly}, http.StatusOK, nil
	})

	person("PUT /api/v1/personas/{id}/local-only", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in struct {
			LocalOnly bool `json:"local_only"`
		}
		if err := httpClientJSON(r, &in, 16<<10); err != nil {
			return nil, 0, err
		}
		if err := s.localModelsService().SetPersonaLocalOnly(r.Context(), ws, id, in.LocalOnly); err != nil {
			return nil, 0, err
		}
		return map[string]any{"id": id, "local_only": in.LocalOnly}, http.StatusOK, nil
	})

	person("PUT /api/v1/chats/{id}/local-only", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		id, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in struct {
			LocalOnly bool `json:"local_only"`
		}
		if err := httpClientJSON(r, &in, 16<<10); err != nil {
			return nil, 0, err
		}
		if err := s.localModelsService().SetSessionLocalOnly(r.Context(), ws, id, in.LocalOnly); err != nil {
			return nil, 0, err
		}
		return map[string]any{"id": id, "local_only": in.LocalOnly}, http.StatusOK, nil
	})

	person("GET /api/v1/local-models/privacy-locks", func(r *http.Request) (any, int, error) {
		_, _, ws := me(r.Context())
		locks, err := s.localModelsService().ListPrivacyLocks(r.Context(), ws)
		if err != nil {
			return nil, 0, err
		}
		return locks, http.StatusOK, nil
	})
}
