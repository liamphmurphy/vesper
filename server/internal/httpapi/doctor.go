package httpapi

import (
	"encoding/json"
	"net/http"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/doctor"
)

func (s *Server) doctorService() *doctor.Service {
	return doctor.NewService(s.Pool, s.msgBridgeService(), s.heartbeatService())
}

func (s *Server) doctorRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/doctor", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		rep := s.doctorService().Run(r.Context(), ws)
		writeSemanticJSON(w, rep)
	})

	mux.HandleFunc("POST /api/v1/doctor/repair", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var body struct {
			Action string `json:"action"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 16<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rep, message, err := s.doctorService().Repair(r.Context(), ws, body.Action)
		if err != nil {
			s.responseError(w, r, apperr.Invalid("action", "%s", err.Error()))
			return
		}
		writeSemanticJSON(w, map[string]any{
			"message": message,
			"report":  rep,
		})
	})
}
