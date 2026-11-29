package httpapi

import (
	"encoding/json"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// semanticRoutes mounts local private semantic search endpoints:
//   - GET    /api/v1/search/related?kind=page|chat&id=<uuid>&limit=10
//   - GET    /api/v1/search/status
//   - POST   /api/v1/search/power-state  ({"throttled": true|false})
//   - GET    /api/v1/search/context-preferences?chat_id=<uuid>
//   - PUT    /api/v1/search/context-preferences
//   - DELETE /api/v1/search/context-preferences?kind=...&id=<uuid>&chat_id=<uuid>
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

	mux.HandleFunc("GET /api/v1/search/context-preferences", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var chatID *uuid.UUID
		if raw := strings.TrimSpace(r.URL.Query().Get("chat_id")); raw != "" {
			parsed, err := uuid.Parse(raw)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("chat_id", "must be a UUID"))
				return
			}
			chatID = &parsed
		}
		if s.Semantic == nil {
			writeSemanticJSON(w, map[string]any{"preferences": []semantic.ContextPrefView{}})
			return
		}
		prefs, err := s.Semantic.ListContextPreferences(r.Context(), ws, u.ID, chatID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"preferences": prefs})
	})

	mux.HandleFunc("PUT /api/v1/search/context-preferences", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body struct {
			ChatID *string `json:"chat_id"`
			Kind   string  `json:"kind"`
			ID     string  `json:"id"`
			Mode   string  `json:"mode"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		kind := strings.TrimSpace(body.Kind)
		if !validContextSourceKind(kind) {
			s.responseError(w, r, apperr.Invalid("kind", "must be page, memory, chat, or library"))
			return
		}
		sourceID, err := uuid.Parse(strings.TrimSpace(body.ID))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		mode := strings.TrimSpace(body.Mode)
		if mode != "pin" && mode != "mute" {
			s.responseError(w, r, apperr.Invalid("mode", "must be pin or mute"))
			return
		}
		var chatID *uuid.UUID
		if body.ChatID != nil && strings.TrimSpace(*body.ChatID) != "" {
			parsed, perr := uuid.Parse(strings.TrimSpace(*body.ChatID))
			if perr != nil {
				s.responseError(w, r, apperr.Invalid("chat_id", "must be a UUID"))
				return
			}
			chatID = &parsed
		}
		row, err := s.Q.UpsertChatContextPreference(r.Context(), store.UpsertChatContextPreferenceParams{
			WorkspaceID: ws,
			UserID:      u.ID,
			ChatID:      chatID,
			SourceKind:  kind,
			SourceID:    sourceID,
			Mode:        mode,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"id":        row.ID,
			"chat_id":   row.ChatID,
			"kind":      row.SourceKind,
			"source_id": row.SourceID,
			"mode":      row.Mode,
		})
	})

	mux.HandleFunc("DELETE /api/v1/search/context-preferences", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		kind := strings.TrimSpace(r.URL.Query().Get("kind"))
		if !validContextSourceKind(kind) {
			s.responseError(w, r, apperr.Invalid("kind", "must be page, memory, chat, or library"))
			return
		}
		sourceID, err := uuid.Parse(strings.TrimSpace(r.URL.Query().Get("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var chatID *uuid.UUID
		if raw := strings.TrimSpace(r.URL.Query().Get("chat_id")); raw != "" {
			parsed, perr := uuid.Parse(raw)
			if perr != nil {
				s.responseError(w, r, apperr.Invalid("chat_id", "must be a UUID"))
				return
			}
			chatID = &parsed
		}
		if err := s.Q.DeleteChatContextPreference(r.Context(), store.DeleteChatContextPreferenceParams{
			WorkspaceID: ws,
			UserID:      u.ID,
			ChatID:      chatID,
			SourceKind:  kind,
			SourceID:    sourceID,
		}); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
}

func validContextSourceKind(kind string) bool {
	switch kind {
	case semantic.KindPage, semantic.KindMemory, semantic.KindChat, semantic.KindLibrary:
		return true
	}
	return false
}

func writeSemanticJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	_ = json.NewEncoder(w).Encode(v)
}
