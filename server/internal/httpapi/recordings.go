package httpapi

import (
	"encoding/json"
	"errors"
	"io"
	"mime"
	"net/http"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
)

func (s *Server) recordingsService() *recordings.Service {
	return &recordings.Service{
		Pool:             s.Pool,
		Blobs:            s.Blobs,
		Bucket:           s.ArtifactBucket,
		Wiki:             s.Wiki,
		OnRecordingReady: s.onRecordingReadyHook,
	}
}

func (s *Server) recordingsRoutes(mux *http.ServeMux) {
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

	mux.HandleFunc("GET /api/v1/recordings", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		var filter recordings.ListFilter
		if rawSpace := strings.TrimSpace(q.Get("space_id")); rawSpace != "" {
			spaceID, err := uuid.Parse(rawSpace)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("space_id", "must be a UUID"))
				return
			}
			filter.SpaceID = &spaceID
		}
		filter.SourceKind = strings.TrimSpace(q.Get("source_kind"))
		filter.Query = strings.TrimSpace(q.Get("q"))
		if filter.Query == "" {
			filter.Query = strings.TrimSpace(q.Get("query"))
		}
		filter.Limit, _ = strconv.Atoi(q.Get("limit"))

		items, err := s.recordingsService().List(r.Context(), ws, u.ID, filter)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"recordings": items})
	})

	mux.HandleFunc("POST /api/v1/recordings", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var in recordings.CreateInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&in); err != nil && !errors.Is(err, io.EOF) {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rec, err := s.recordingsService().Create(r.Context(), ws, u.ID, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, rec)
	})

	mux.HandleFunc("GET /api/v1/recordings/search", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		query := strings.TrimSpace(q.Get("q"))
		if query == "" {
			query = strings.TrimSpace(q.Get("query"))
		}
		limit, _ := strconv.Atoi(q.Get("limit"))

		hits, err := s.recordingsService().SearchTranscripts(r.Context(), ws, u.ID, query, limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"hits": hits})
	})

	mux.HandleFunc("GET /api/v1/recordings/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		rec, err := s.recordingsService().Get(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rec)
	})

	mux.HandleFunc("PATCH /api/v1/recordings/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in recordings.UpdateInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2<<20)).Decode(&in); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rec, err := s.recordingsService().Update(r.Context(), ws, u.ID, id, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rec)
	})

	mux.HandleFunc("DELETE /api/v1/recordings/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if err := s.recordingsService().Delete(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("PUT /api/v1/recordings/{id}/audio", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}

		// Allow slightly over 256MB at the transport layer so PutAudio can
		// return a clean 422 validation error when the payload exceeds 256MB.
		r.Body = http.MaxBytesReader(w, r.Body, recordings.DefaultMaxAudioBytes+(1<<20))

		var (
			audioReader io.Reader = r.Body
			contentType           = strings.TrimSpace(r.Header.Get("Content-Type"))
		)

		if mediaType, _, parseErr := mime.ParseMediaType(contentType); parseErr == nil && strings.HasPrefix(mediaType, "multipart/") {
			mr, err := r.MultipartReader()
			if err != nil {
				s.responseError(w, r, apperr.Invalid("body", "invalid multipart upload"))
				return
			}
			var found io.Reader
			var partMime string
			for {
				part, err := mr.NextPart()
				if errors.Is(err, io.EOF) {
					break
				}
				if err != nil {
					s.responseError(w, r, apperr.Invalid("body", "invalid multipart part"))
					return
				}
				if part.FormName() == "audio" || part.FormName() == "file" || part.FileName() != "" {
					found = part
					partMime = strings.TrimSpace(part.Header.Get("Content-Type"))
					if partMime == "" || partMime == "application/octet-stream" {
						partMime = audioMimeFromFilename(part.FileName())
					}
					break
				}
				_ = part.Close()
			}
			if found == nil {
				s.responseError(w, r, apperr.Invalid("audio", "missing audio part in multipart upload"))
				return
			}
			audioReader = found
			contentType = partMime
		}

		rec, err := s.recordingsService().PutAudio(r.Context(), ws, u.ID, id, contentType, audioReader, recordings.DefaultMaxAudioBytes)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rec)
	})

	mux.HandleFunc("GET /api/v1/recordings/{id}/audio", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		rc, contentType, size, err := s.recordingsService().OpenAudio(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		defer rc.Close()

		if contentType != "" {
			w.Header().Set("Content-Type", contentType)
		}
		w.Header().Set("Cache-Control", "private, max-age=3600")

		if rs, ok := rc.(io.ReadSeeker); ok {
			http.ServeContent(w, r, "", time.Time{}, rs)
			return
		}

		w.Header().Set("Accept-Ranges", "none")
		if size > 0 {
			w.Header().Set("Content-Length", strconv.FormatInt(size, 10))
		}
		w.WriteHeader(http.StatusOK)
		_, _ = io.Copy(w, rc)
	})

	mux.HandleFunc("POST /api/v1/recordings/{id}/segments", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			Segments []recordings.TranscriptSegment `json:"segments"`
			Replace  bool                           `json:"replace"`
		}
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8<<20)).Decode(&in); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rec, err := s.recordingsService().AppendSegments(r.Context(), ws, u.ID, id, in.Segments, in.Replace)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rec)
	})

	mux.HandleFunc("POST /api/v1/recordings/{id}/export-knowledge", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := parseID(r)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		var in struct {
			Folder string `json:"folder"`
		}
		if r.Body != nil {
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&in); err != nil && !errors.Is(err, io.EOF) {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
		}
		rec, res, err := s.recordingsService().ExportToKnowledge(r.Context(), ws, u.ID, id, in.Folder)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"recording": rec,
			"page_id":   res.Note.ID,
			"path":      rec.KnowledgePagePath,
			"created":   res.Created,
		})
	})
}

func audioMimeFromFilename(name string) string {
	switch strings.ToLower(filepath.Ext(name)) {
	case ".m4a", ".mp4":
		return "audio/mp4"
	case ".wav":
		return "audio/wav"
	case ".mp3":
		return "audio/mpeg"
	case ".ogg", ".oga":
		return "audio/ogg"
	case ".webm":
		return "audio/webm"
	case ".aac":
		return "audio/aac"
	default:
		return ""
	}
}
