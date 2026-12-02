package httpapi

import (
	"encoding/json"
	"net/http"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
)

func (s *Server) checkpointsService() *checkpoints.Service {
	s.checkpointsOnce.Do(func() {
		if s.Checkpoints != nil {
			s.checkpointsSvc = s.Checkpoints
			return
		}
		s.checkpointsSvc = checkpoints.NewService(s.Pool, "")
	})
	return s.checkpointsSvc
}

func (s *Server) checkpointsRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/chats/{id}/checkpoints", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		chatID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid chat id", "")
			return
		}
		items, err := s.checkpointsService().ListByChat(r.Context(), ws, chatID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"checkpoints": items})
	})

	mux.HandleFunc("POST /api/v1/chats/{id}/checkpoints", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		chatID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid chat id", "")
			return
		}
		var in struct {
			TurnIndex           int      `json:"turn_index"`
			WorkspacePath       string   `json:"workspace_path"`
			KnowledgePageIDs    []string `json:"knowledge_page_ids"`
			KnowledgeVersionIDs []string `json:"knowledge_version_ids"`
		}
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid json", "")
			return
		}
		cp, err := s.checkpointsService().CapturePreTurn(r.Context(), checkpoints.CaptureRequest{
			WorkspaceID:         ws,
			ChatID:              chatID,
			TurnIndex:           in.TurnIndex,
			WorkspacePath:       in.WorkspacePath,
			KnowledgePageIDs:    in.KnowledgePageIDs,
			KnowledgeVersionIDs: in.KnowledgeVersionIDs,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"checkpoint": cp})
	})

	mux.HandleFunc("GET /api/v1/checkpoints/{id}/preview", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		cpID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid checkpoint id", "")
			return
		}
		cp, err := s.checkpointsService().Get(r.Context(), ws, cpID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		preview, err := s.checkpointsService().PreviewRollback(r.Context(), cp, nil)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, preview)
	})

	mux.HandleFunc("POST /api/v1/checkpoints/{id}/rollback", func(w http.ResponseWriter, r *http.Request) {
		_, _, ws := me(r.Context())
		cpID, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			writeError(w, http.StatusBadRequest, "invalid", "invalid checkpoint id", "")
			return
		}
		var in struct {
			SelectedFiles []string `json:"selected_files"`
		}
		_ = json.NewDecoder(r.Body).Decode(&in)
		cp, err := s.checkpointsService().Get(r.Context(), ws, cpID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if err := s.checkpointsService().ExecuteRollback(r.Context(), cp, in.SelectedFiles); err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"rolled_back": true, "checkpoint_id": cp.ID})
	})
}
