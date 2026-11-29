package httpapi

import (
	"encoding/json"
	"net/http"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

type missionPushRequestItem struct {
	api.PushRequest
	ChatID    uuid.UUID  `json:"chat_id"`
	ChatTitle string     `json:"chat_title"`
	SpaceID   *uuid.UUID `json:"space_id,omitempty"`
}

// missionRoutes mounts read endpoints used by the cross-space Mission Control
// cockpit (pending PR push requests across all chats, whether inside a Space or not).
func (s *Server) missionRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/mission/push-requests", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		rows, err := s.Q.ListPendingPushRequests(r.Context(), store.ListPendingPushRequestsParams{
			WorkspaceID: ws,
			UserID:      u.ID,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		base := make([]store.PushRequest, len(rows))
		for i, row := range rows {
			base[i] = store.PushRequest{
				ID:          row.ID,
				WorkspaceID: row.WorkspaceID,
				UserID:      row.UserID,
				ChatID:      row.ChatID,
				RunID:       row.RunID,
				TurnID:      row.TurnID,
				MessageID:   row.MessageID,
				PersonaID:   row.PersonaID,
				AgentID:     row.AgentID,
				RepoUrl:     row.RepoUrl,
				Branch:      row.Branch,
				BaseBranch:  row.BaseBranch,
				BaseSha:     row.BaseSha,
				HeadSha:     row.HeadSha,
				StagingRef:  row.StagingRef,
				Title:       row.Title,
				Body:        row.Body,
				Draft:       row.Draft,
				State:       row.State,
				Auto:        row.Auto,
				PrUrl:       row.PrUrl,
				PrNumber:    row.PrNumber,
				PrState:     row.PrState,
				Error:       row.Error,
				Commits:     row.Commits,
				Files:       row.Files,
				CreatedAt:   row.CreatedAt,
				DecidedAt:   row.DecidedAt,
			}
		}
		converted, err := s.toPushRequests(r.Context(), ws, base)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		items := make([]missionPushRequestItem, len(rows))
		for i, row := range rows {
			items[i] = missionPushRequestItem{
				PushRequest: converted[i],
				ChatID:      row.ChatID,
				ChatTitle:   row.ChatTitle,
				SpaceID:     row.SpaceID,
			}
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		_ = json.NewEncoder(w).Encode(map[string]any{"requests": items})
	})
}
