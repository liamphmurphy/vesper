package httpapi

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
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
		s.enqueueRollbackSkillMining(r.Context(), ws, cp, in.SelectedFiles)
		writeSemanticJSON(w, map[string]any{"rolled_back": true, "checkpoint_id": cp.ID})
	})
}

func (s *Server) enqueueRollbackSkillMining(ctx context.Context, ws uuid.UUID, cp checkpoints.Checkpoint, selectedFiles []string) {
	if s.Pool == nil || s.Q == nil || cp.ChatID == uuid.Nil {
		return
	}
	chat, err := s.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: cp.ChatID, WorkspaceID: ws})
	if err != nil || chat.Temporary {
		return
	}
	personaID := chat.PersonaID
	if chat.SpeakerPersonaID != nil {
		personaID = chat.SpeakerPersonaID
	}
	var personaName, spaceName string
	localOnly := chat.LocalOnly
	if personaID != nil {
		if p, perr := s.Q.GetPersona(ctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: ws, UserID: chat.CreatedBy}); perr == nil {
			personaName = p.Name
			if p.LocalOnly {
				localOnly = true
			}
		}
	}
	if chat.SpaceID != nil {
		if sp, serr := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *chat.SpaceID, WorkspaceID: ws, UserID: chat.CreatedBy}); serr == nil {
			spaceName = sp.Name
		}
	}
	harnessName := strings.TrimSpace(chat.Harness)
	modelName := strings.TrimSpace(chat.Model)
	if chat.CurrentRunID != nil {
		if run, rerr := s.Q.GetRun(ctx, store.GetRunParams{ID: *chat.CurrentRunID, WorkspaceID: ws}); rerr == nil {
			if run.Harness != "" {
				harnessName = run.Harness
			}
			if run.Model != "" {
				modelName = run.Model
			}
		}
	}
	failureDetail := fmt.Sprintf("Rolled back turn #%d (%s)", cp.TurnIndex, cp.Kind)
	if len(selectedFiles) > 0 {
		failureDetail += "; files reverted: " + strings.Join(selectedFiles, ", ")
	}
	chatID := chat.ID
	if _, _, err := s.skillProposalsService().EnqueueMiningJob(ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   ws,
		ChatID:        &chatID,
		RunID:         chat.CurrentRunID,
		PersonaID:     personaID,
		SpaceID:       chat.SpaceID,
		Harness:       harnessName,
		Model:         modelName,
		LocalOnly:     localOnly,
		SourceKind:    "turn_rollback",
		SourceEventID: "rollback:" + cp.ID.String(),
		RunAfter:      time.Now().Add(skillproposals.RollbackWaitDelay),
		Payload: skillproposals.MiningPayload{
			TriggerSummary: fmt.Sprintf("Turn #%d rolled back", cp.TurnIndex),
			FailureContext: failureDetail,
			ChangedFiles:   selectedFiles,
			ChatTitle:      chat.Title,
			SpaceName:      spaceName,
			PersonaName:    personaName,
		},
	}); err != nil && s.Log != nil {
		s.Log.Warn("enqueue rollback skill mining", "chat", chat.ID, "err", err)
	}
}
