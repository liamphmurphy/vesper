package httpapi

import (
	"encoding/json"
	"net/http"
	"strconv"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/heartbeat"
)

func (s *Server) heartbeatService() *heartbeat.Service {
	return heartbeat.NewService(s.Pool, s.msgBridgeService())
}

func (s *Server) heartbeatRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/heartbeat/config", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		cfg, err := s.heartbeatService().GetConfig(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, cfg)
	})

	mux.HandleFunc("PUT /api/v1/heartbeat/config", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var cfg heartbeat.Config
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&cfg); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		cfg.WorkspaceID = ws
		updated, err := s.heartbeatService().UpdateConfig(r.Context(), cfg)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, updated)
	})

	mux.HandleFunc("POST /api/v1/heartbeat/run", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		digest, err := s.heartbeatService().RunCheck(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, digest)
	})

	mux.HandleFunc("GET /api/v1/heartbeat/digests", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
		digests, err := s.heartbeatService().ListDigests(r.Context(), ws, limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"digests": digests})
	})
}
