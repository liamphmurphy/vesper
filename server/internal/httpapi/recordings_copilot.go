package httpapi

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
)

func (s *Server) recordingsCopilotService() *recordings.Service {
	return &recordings.Service{
		Pool:             s.Pool,
		Blobs:            s.Blobs,
		Bucket:           s.ArtifactBucket,
		Wiki:             s.Wiki,
		Semantic:         s.Semantic,
		Calendar:         s.calendarService(),
		OnRecordingReady: s.onRecordingReadyHook,
	}
}

func (s *Server) recordingsCopilotRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	parseID := func(r *http.Request) (uuid.UUID, error) {
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return uuid.Nil, apperr.Invalid("id", "must be a UUID")
		}
		return id, nil
	}

	// Voiceprint CRUD routes (registered alongside /api/v1/recordings/{id} routes).
	mux.HandleFunc("GET /api/v1/recordings/voiceprints", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		items, err := s.recordingsCopilotService().ListVoiceprints(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"voiceprints": items})
	})

	mux.HandleFunc("POST /api/v1/recordings/voiceprints", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var in recordings.UpsertVoiceprintInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&in); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		vp, err := s.recordingsCopilotService().UpsertVoiceprint(r.Context(), ws, u.ID, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, vp)
	})

	mux.HandleFunc("DELETE /api/v1/recordings/voiceprints/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if err := s.recordingsCopilotService().DeleteVoiceprint(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// Private Granola-style scratchpad notes.
	mux.HandleFunc("PATCH /api/v1/recordings/{id}/notes", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			NotesMD string `json:"notes_md"`
			Append  bool   `json:"append"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&in); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rec, err := s.recordingsCopilotService().UpsertNotes(r.Context(), ws, u.ID, id, in.NotesMD, in.Append)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rec)
	})

	// Live Universal Context Fabric whisperer.
	mux.HandleFunc("POST /api/v1/recordings/{id}/copilot-context", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			Query            string `json:"query"`
			RecentTranscript string `json:"recent_transcript"`
			Limit            int    `json:"limit"`
		}
		if r.Body != nil {
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&in); err != nil && !errors.Is(err, io.EOF) {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
		}
		res, err := s.recordingsCopilotService().LiveCopilotContext(r.Context(), ws, u.ID, id, in.Query, in.RecentTranscript, in.Limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// On-device speaker diarization matching & voiceprint enrollment.
	mux.HandleFunc("POST /api/v1/recordings/{id}/match-speakers", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in recordings.MatchSpeakersInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&in); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.recordingsCopilotService().MatchSpeakers(r.Context(), ws, u.ID, id, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// Deterministic commitment extraction + optional Reminders sync.
	mux.HandleFunc("POST /api/v1/recordings/{id}/extract-commitments", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			CreateReminders bool `json:"create_reminders"`
		}
		if r.Body != nil {
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&in); err != nil && !errors.Is(err, io.EOF) {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
		}
		res, err := s.recordingsCopilotService().ExtractCommitments(r.Context(), ws, u.ID, id, in.CreateReminders)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// Fused Knowledge export + optional Reminders sync.
	mux.HandleFunc("POST /api/v1/recordings/{id}/fuse-export", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			TargetPath    string `json:"target_path"`
			Folder        string `json:"folder"`
			SyncReminders bool   `json:"sync_reminders"`
		}
		if r.Body != nil {
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&in); err != nil && !errors.Is(err, io.EOF) {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
		}
		target := strings.TrimSpace(in.TargetPath)
		if target == "" {
			target = strings.TrimSpace(in.Folder)
		}
		res, err := s.recordingsCopilotService().FuseAndExportToKnowledge(r.Context(), ws, u.ID, id, target, in.SyncReminders)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})
}
