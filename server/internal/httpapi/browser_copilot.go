package httpapi

import (
	"encoding/json"
	"errors"
	"net/http"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/browserext"
)

func (s *Server) publishCoPilotEvent(chatID uuid.UUID, ids ...uuid.UUID) {
	if s.Events == nil {
		return
	}
	idStrs := make([]string, 0, len(ids))
	for _, id := range ids {
		if id != uuid.Nil {
			idStrs = append(idStrs, id.String())
		}
	}
	s.Events.Publish(map[string]any{
		"type":    "browser_copilot.updated",
		"chat_id": chatID.String(),
		"ids":     idStrs,
	})
}

func (s *Server) browserCoPilotRoutes(mux *http.ServeMux) {
	reply := func(w http.ResponseWriter, r *http.Request, result any, status int, err error) {
		if err != nil {
			if errors.Is(err, pgx.ErrNoRows) {
				err = apperr.ErrNotFound
			}
			s.responseError(w, r, browserPageError(err))
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(result)
	}
	person := func(pattern string, fn func(*http.Request) (any, int, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			result, status, err := fn(r)
			reply(w, r, result, status, err)
		})
	}

	person("POST /api/v1/chats/{id}/browser-copilot", func(r *http.Request) (any, int, error) {
		u, _, ws := me(r.Context())
		chat, err := s.browserShareChat(r)
		if err != nil {
			return nil, 0, err
		}
		var in struct {
			Enabled     bool       `json:"enabled"`
			Paused      bool       `json:"paused"`
			PauseReason string     `json:"pause_reason"`
			ShareID     *uuid.UUID `json:"share_id"`
			TabID       string     `json:"tab_id"`
			URL         string     `json:"url"`
			Title       string     `json:"title"`
		}
		if err := httpClientJSON(r, &in, 64<<10); err != nil {
			return nil, 0, err
		}
		st, err := s.browserExt().SetCoPilot(r.Context(), ws, u.ID, chat.ID, in.Enabled, in.Paused, in.PauseReason, in.ShareID, in.TabID, in.URL, in.Title)
		if err != nil {
			return nil, 0, err
		}
		s.publishCoPilotEvent(chat.ID, st.ShareID)
		return map[string]any{"copilot": st}, http.StatusOK, nil
	})

	person("GET /api/v1/browser-copilot/pending", func(r *http.Request) (any, int, error) {
		u, _, ws := me(r.Context())
		tabID := r.URL.Query().Get("tab_id")
		sessions, commands, err := s.browserExt().ListPendingCoPilot(r.Context(), ws, u.ID, tabID)
		if err != nil {
			return nil, 0, err
		}
		return map[string]any{"sessions": sessions, "commands": commands}, http.StatusOK, nil
	})

	person("POST /api/v1/browser-copilot/commands/{id}/result", func(r *http.Request) (any, int, error) {
		u, _, _ := me(r.Context())
		cmdID, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in browserext.CoPilotCommandResultInput
		if err := httpClientJSON(r, &in, 3<<20); err != nil {
			return nil, 0, err
		}
		cmd, err := s.browserExt().SubmitCoPilotResult(r.Context(), u.ID, cmdID, in)
		if err != nil {
			return nil, 0, err
		}
		s.publishCoPilotEvent(cmd.ChatID, cmd.ID)
		return map[string]any{"command": cmd}, http.StatusOK, nil
	})

	person("POST /api/v1/browser-copilot/commands/{id}/decision", func(r *http.Request) (any, int, error) {
		u, _, _ := me(r.Context())
		cmdID, err := httpClientID(r, "id")
		if err != nil {
			return nil, 0, err
		}
		var in struct {
			Approved bool   `json:"approved"`
			Note     string `json:"note"`
		}
		if err := httpClientJSON(r, &in, 16<<10); err != nil {
			return nil, 0, err
		}
		cmd, err := s.browserExt().DecideCoPilotCommand(r.Context(), u.ID, cmdID, in.Approved, in.Note)
		if err != nil {
			return nil, 0, err
		}
		s.publishCoPilotEvent(cmd.ChatID, cmd.ID)
		return map[string]any{"command": cmd}, http.StatusOK, nil
	})

	person("POST /api/v1/browser-copilot/takeover", func(r *http.Request) (any, int, error) {
		u, _, ws := me(r.Context())
		var in struct {
			ShareID *uuid.UUID `json:"share_id"`
			ChatID  *uuid.UUID `json:"chat_id"`
			TabID   string     `json:"tab_id"`
			Resume  bool       `json:"resume"`
		}
		if err := httpClientJSON(r, &in, 16<<10); err != nil {
			return nil, 0, err
		}
		st, err := s.browserExt().TakeOverCoPilot(r.Context(), ws, u.ID, in.ShareID, in.ChatID, in.TabID, in.Resume)
		if err != nil {
			return nil, 0, err
		}
		s.publishCoPilotEvent(st.ChatID, st.ShareID)
		return map[string]any{"copilot": st}, http.StatusOK, nil
	})
}
