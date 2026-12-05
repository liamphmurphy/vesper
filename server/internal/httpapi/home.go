package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/home"
)

func (s *Server) homeService() *home.Service {
	return &home.Service{
		Pool:       s.Pool,
		Q:          s.Q,
		CustomApps: s.customApps(),
		Calendar:   s.calendarService(),
		Mail:       s.mailService(),
	}
}

// homeRoutes mounts the native Vesper Home Screen API:
//   - GET  /api/v1/home/summary?lens=all|personal|engineering
//   - GET  /api/v1/home/cards?lens=all|personal|engineering
//   - POST /api/v1/home/cards
//   - POST /api/v1/home/cards/{id}/dismiss
func (s *Server) homeRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	mux.HandleFunc("GET /api/v1/home/summary", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		lens := home.NormalizeLens(r.URL.Query().Get("lens"))
		summary, err := s.homeService().Summary(r.Context(), ws, u.ID, u.Name, lens, time.Now())
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, summary)
	})

	mux.HandleFunc("GET /api/v1/home/cards", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		lens := home.NormalizeLens(r.URL.Query().Get("lens"))
		cards, apps, err := s.homeService().ListCards(r.Context(), ws, u.ID, lens)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"lens":      lens,
			"cards":     cards,
			"home_apps": apps,
		})
	})

	mux.HandleFunc("POST /api/v1/home/cards", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body home.PostCardInput
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON body"))
			return
		}
		if strings.TrimSpace(body.Source) == "" {
			body.Source = "custom_app"
		}
		card, err := s.homeService().PostCard(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, card)
	})

	mux.HandleFunc("POST /api/v1/home/cards/{id}/dismiss", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "invalid home card id"))
			return
		}
		if err := s.homeService().DismissCard(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"dismissed": true, "id": id.String()})
	})
}
