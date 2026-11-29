package httpapi

import (
	"encoding/json"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
)

// semanticRoutes mounts local private semantic search endpoints:
//   - GET  /api/v1/search/related?kind=page|chat&id=<uuid>&limit=10
//   - GET  /api/v1/search/status
//   - POST /api/v1/search/power-state  ({"throttled": true|false})
func (s *Server) semanticRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/search/related", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		kind := strings.TrimSpace(r.URL.Query().Get("kind"))
		if kind != semantic.KindPage && kind != semantic.KindChat {
			s.responseError(w, r, apperr.Invalid("kind", "must be page or chat"))
			return
		}
		id, err := uuid.Parse(strings.TrimSpace(r.URL.Query().Get("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
		if limit <= 0 || limit > 25 {
			limit = 10
		}
		includeAgent := r.URL.Query().Get("include_agent") == "true"

		if s.Semantic == nil {
			writeSemanticJSON(w, map[string]any{"items": []semantic.RelatedItem{}, "model": "", "enabled": false})
			return
		}
		items, err := s.Semantic.Related(r.Context(), semantic.RelatedQuery{
			WorkspaceID:  ws,
			UserID:       u.ID,
			Kind:         kind,
			SourceID:     id,
			IncludeAgent: includeAgent,
			Limit:        limit,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"items":   items,
			"model":   s.Semantic.Embedder.Model(),
			"enabled": true,
		})
	})

	mux.HandleFunc("GET /api/v1/search/status", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		if s.Semantic == nil {
			writeSemanticJSON(w, semantic.Status{Docs: map[string]int{}, Chunks: map[string]int{}})
			return
		}
		st, err := s.Semantic.Status(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, st)
	})

	mux.HandleFunc("POST /api/v1/search/power-state", func(w http.ResponseWriter, r *http.Request) {
		var body struct {
			Throttled bool `json:"throttled"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		if s.Semantic != nil {
			s.Semantic.SetThrottled(body.Throttled)
		}
		writeSemanticJSON(w, map[string]any{"throttled": body.Throttled})
	})
}

func writeSemanticJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	_ = json.NewEncoder(w).Encode(v)
}
