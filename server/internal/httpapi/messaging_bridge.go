package httpapi

import (
	"encoding/json"
	"net/http"

	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

func (s *Server) msgBridgeService() *msgbridge.Service {
	s.msgBridgeOnce.Do(func() {
		if s.MsgBridge != nil {
			s.msgBridgeSvc = s.MsgBridge
			return
		}
		s.msgBridgeSvc = msgbridge.NewService(s.Pool)
	})
	return s.msgBridgeSvc
}

func (s *Server) messagingBridgeRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/messaging-bridge/config", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		cfg, err := s.msgBridgeService().GetConfig(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"config":     cfg,
			"transports": s.msgBridgeService().Health(r.Context()),
		})
	})

	mux.HandleFunc("PUT /api/v1/messaging-bridge/config", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var in msgbridge.Config
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid json", "")
			return
		}
		in.WorkspaceID = ws
		cfg, err := s.msgBridgeService().UpdateConfig(r.Context(), in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"config":     cfg,
			"transports": s.msgBridgeService().Health(r.Context()),
		})
	})

	mux.HandleFunc("GET /api/v1/messaging-bridge/status", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		cfg, err := s.msgBridgeService().GetConfig(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		pending, err := s.msgBridgeService().ListPendingTriage(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"enabled":        cfg.Enabled,
			"transport":      cfg.Transport,
			"transports":     s.msgBridgeService().Health(r.Context()),
			"pending_triage": pending,
		})
	})

	mux.HandleFunc("POST /api/v1/messaging-bridge/test", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		extID, err := s.msgBridgeService().SendTestAlert(r.Context(), ws)
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", err.Error(), "")
			return
		}
		writeSemanticJSON(w, map[string]any{"sent": true, "external_id": extID})
	})

	mux.HandleFunc("GET /api/v1/messaging-bridge/triage", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		items, err := s.msgBridgeService().ListPendingTriage(r.Context(), ws)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"items": items})
	})

	mux.HandleFunc("POST /api/v1/messaging-bridge/inbound", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		var in msgbridge.InboundMessage
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid json", "")
			return
		}
		res, err := s.msgBridgeService().HandleInbound(r.Context(), ws, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, res)
	})
}
