package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
)

// memoryInsightRoutes mounts Living Memory Engine endpoints:
//   - GET  /api/v1/memories/insights?status=open&kind=...
//   - POST /api/v1/memories/insights/run
//   - POST /api/v1/memories/insights/{id}/resolve
func (s *Server) memoryInsightRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/memories/insights", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		status := strings.TrimSpace(r.URL.Query().Get("status"))
		if status == "" {
			status = "open"
		}
		if status == "all" {
			status = ""
		}
		kind := strings.TrimSpace(r.URL.Query().Get("kind"))
		if s.Semantic == nil {
			writeSemanticJSON(w, map[string]any{
				"insights":  []semantic.MemoryInsightView{},
				"counts":    semantic.InsightCounts{},
				"freshness": map[string]semantic.MemoryFreshness{},
			})
			return
		}
		insights, counts, freshness, err := s.Semantic.ListInsights(r.Context(), ws, u.ID, status, kind, 100)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"insights":  insights,
			"counts":    counts,
			"freshness": freshness,
		})
	})

	mux.HandleFunc("POST /api/v1/memories/insights/run", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		if s.Semantic == nil {
			writeSemanticJSON(w, map[string]any{
				"stats":     semantic.SleepPassStats{},
				"insights":  []semantic.MemoryInsightView{},
				"counts":    semantic.InsightCounts{},
				"freshness": map[string]semantic.MemoryFreshness{},
			})
			return
		}
		stats, err := s.Semantic.RunSleepPass(r.Context(), ws, time.Now())
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		insights, counts, freshness, err := s.Semantic.ListInsights(r.Context(), ws, u.ID, "open", "", 100)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"stats":     stats,
			"insights":  insights,
			"counts":    counts,
			"freshness": freshness,
		})
	})

	mux.HandleFunc("POST /api/v1/memories/insights/{id}/resolve", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body struct {
			Action string `json:"action"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		if s.Semantic == nil {
			s.responseError(w, r, apperr.ErrNotFound)
			return
		}
		resolved, err := s.Semantic.ResolveInsight(r.Context(), ws, u.ID, id, strings.TrimSpace(body.Action))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, resolved)
	})
}
