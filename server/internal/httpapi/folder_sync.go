package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func (s *Server) folderSyncService() *wiki.FolderSyncService {
	if s.FolderSync != nil {
		return s.FolderSync
	}
	if s.Wiki == nil {
		return nil
	}
	s.folderSyncOnce.Do(func() {
		s.defaultFolderSync = wiki.NewFolderSyncService(s.Wiki, s.Log)
	})
	return s.defaultFolderSync
}

// folderSyncRoutes mounts Live Two-Way Local Folder Sync endpoints:
//   - GET    /api/v1/knowledge/folder-syncs
//   - POST   /api/v1/knowledge/folder-syncs
//   - PATCH  /api/v1/knowledge/folder-syncs/{id}
//   - DELETE /api/v1/knowledge/folder-syncs/{id}
//   - POST   /api/v1/knowledge/folder-syncs/{id}/sync
//   - GET    /api/v1/knowledge/folder-syncs/{id}/conflicts
//   - POST   /api/v1/knowledge/folder-syncs/conflicts/{conflict_id}/resolve
func (s *Server) folderSyncRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/knowledge/folder-syncs", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			writeSemanticJSON(w, map[string]any{"syncs": []wiki.FolderSyncView{}})
			return
		}
		items, err := svc.ListSyncs(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"syncs": items})
	})

	mux.HandleFunc("POST /api/v1/knowledge/folder-syncs", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			s.responseError(w, r, apperr.Conflict("folder sync is not available"))
			return
		}
		var body wiki.FolderSyncCreateInput
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		created, err := svc.CreateSync(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		// Run an initial sync pass right away when enabled so files appear immediately.
		var report *wiki.FolderSyncReport
		if created.Enabled {
			if synced, rep, serr := svc.SyncNow(r.Context(), ws, u.ID, created.ID); serr == nil {
				created = synced
				report = &rep
			}
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusCreated)
		_ = json.NewEncoder(w).Encode(map[string]any{
			"sync":   created,
			"report": report,
		})
	})

	mux.HandleFunc("PATCH /api/v1/knowledge/folder-syncs/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			s.responseError(w, r, apperr.Conflict("folder sync is not available"))
			return
		}
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body wiki.FolderSyncUpdateInput
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		updated, err := svc.UpdateSync(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, updated)
	})

	mux.HandleFunc("DELETE /api/v1/knowledge/folder-syncs/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			s.responseError(w, r, apperr.Conflict("folder sync is not available"))
			return
		}
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := svc.DeleteSync(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("POST /api/v1/knowledge/folder-syncs/{id}/sync", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			s.responseError(w, r, apperr.Conflict("folder sync is not available"))
			return
		}
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		updated, report, err := svc.SyncNow(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{
			"sync":   updated,
			"report": report,
		})
	})

	mux.HandleFunc("GET /api/v1/knowledge/folder-syncs/{id}/conflicts", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			writeSemanticJSON(w, map[string]any{"conflicts": []wiki.FolderSyncConflictView{}})
			return
		}
		id, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		status := strings.TrimSpace(r.URL.Query().Get("status"))
		items, err := svc.ListConflicts(r.Context(), ws, u.ID, id, status)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, map[string]any{"conflicts": items})
	})

	mux.HandleFunc("POST /api/v1/knowledge/folder-syncs/conflicts/{conflict_id}/resolve", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		svc := s.folderSyncService()
		if svc == nil {
			s.responseError(w, r, apperr.Conflict("folder sync is not available"))
			return
		}
		cid, err := uuid.Parse(strings.TrimSpace(r.PathValue("conflict_id")))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("conflict_id", "must be a UUID"))
			return
		}
		var body struct {
			Resolution string `json:"resolution"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		resolved, err := svc.ResolveConflict(r.Context(), ws, u.ID, cid, body.Resolution)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeSemanticJSON(w, resolved)
	})
}
