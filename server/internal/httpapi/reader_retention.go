package httpapi

import (
	"encoding/json"
	"io"
	"net/http"
	"strconv"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/retention"
)

func (s *Server) retentionService() *retention.Service {
	if s.Retention != nil {
		return s.Retention
	}
	s.retentionOnce.Do(func() {
		s.retentionSvc = &retention.Service{Pool: s.Pool, Q: s.Q}
	})
	return s.retentionSvc
}

func (s *Server) readerRetentionRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	// --- Deep Reader Annotations ---

	mux.HandleFunc("GET /api/v1/reader/annotations", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		items, err := s.retentionService().ListAnnotations(r.Context(), ws, u.ID, retention.AnnotationFilter{
			SourceKind: q.Get("source_kind"),
			SourceID:   q.Get("source_id"),
			Query:      q.Get("q"),
			Limit:      limit,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"annotations": items})
	})

	mux.HandleFunc("POST /api/v1/reader/annotations", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body retention.CreateAnnotationInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		ann, err := s.retentionService().CreateAnnotation(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, ann)
	})

	mux.HandleFunc("PATCH /api/v1/reader/annotations/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body retention.UpdateAnnotationInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		ann, err := s.retentionService().UpdateAnnotation(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, ann)
	})

	mux.HandleFunc("DELETE /api/v1/reader/annotations/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.retentionService().DeleteAnnotation(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// --- Deep Reader Progress ---

	mux.HandleFunc("GET /api/v1/reader/progress", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		p, err := s.retentionService().GetProgress(r.Context(), ws, u.ID, q.Get("source_kind"), q.Get("source_id"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, p)
	})

	mux.HandleFunc("PUT /api/v1/reader/progress", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body retention.UpsertProgressInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		p, err := s.retentionService().UpsertProgress(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, p)
	})

	// --- Deep Reader Article & Transcript ---

	mux.HandleFunc("GET /api/v1/reader/article", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		var itemID *uuid.UUID
		if raw := strings.TrimSpace(q.Get("item_id")); raw != "" {
			parsed, err := uuid.Parse(raw)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("item_id", "must be a UUID"))
				return
			}
			itemID = &parsed
		}
		art, err := s.retentionService().ReadArticle(r.Context(), ws, u.ID, itemID, q.Get("url"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, art)
	})

	mux.HandleFunc("GET /api/v1/reader/transcript", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		var itemID *uuid.UUID
		if raw := strings.TrimSpace(q.Get("item_id")); raw != "" {
			parsed, err := uuid.Parse(raw)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("item_id", "must be a UUID"))
				return
			}
			itemID = &parsed
		}
		tr, err := s.retentionService().ReadTranscript(r.Context(), ws, u.ID, itemID, q.Get("url"), q.Get("lang"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, tr)
	})

	// --- FSRS-5 Retention Cards & Queue ---

	mux.HandleFunc("GET /api/v1/retention/cards", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		cards, err := s.retentionService().ListCards(r.Context(), ws, u.ID, retention.CardFilter{
			Deck:             q.Get("deck"),
			State:            q.Get("state"),
			DueOnly:          q.Get("due_only") == "true" || q.Get("due_only") == "1",
			IncludeSuspended: q.Get("include_suspended") == "true" || q.Get("include_suspended") == "1",
			Query:            q.Get("q"),
			Limit:            limit,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"cards": cards})
	})

	mux.HandleFunc("POST /api/v1/retention/cards", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body retention.CreateCardInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		card, err := s.retentionService().CreateCard(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, card)
	})

	mux.HandleFunc("PATCH /api/v1/retention/cards/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body retention.UpdateCardInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		card, err := s.retentionService().UpdateCard(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, card)
	})

	mux.HandleFunc("DELETE /api/v1/retention/cards/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.retentionService().DeleteCard(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("GET /api/v1/retention/queue", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		resp, err := s.retentionService().GetQueue(r.Context(), ws, u.ID, q.Get("deck"), limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, resp)
	})

	// Go's ServeMux treats /cards/from-course/{courseId}, /cards/from-annotation/{annotationId},
	// and /cards/{id}/review as ambiguous 2-segment wildcards, so dispatch them through one handler.
	mux.HandleFunc("POST /api/v1/retention/cards/{first}/{second}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		first := r.PathValue("first")
		second := r.PathValue("second")

		switch {
		case first == "from-course":
			courseID, err := uuid.Parse(second)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("courseId", "must be a UUID"))
				return
			}
			res, err := s.retentionService().SeedCardsFromCourse(r.Context(), ws, u.ID, courseID)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			writeJSON(w, http.StatusOK, res)

		case first == "from-annotation":
			annID, err := uuid.Parse(second)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("annotationId", "must be a UUID"))
				return
			}
			var body struct {
				Front string `json:"front"`
				Back  string `json:"back"`
				Deck  string `json:"deck"`
			}
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil && err != io.EOF {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
			card, err := s.retentionService().CreateCardFromAnnotation(r.Context(), ws, u.ID, annID, body.Front, body.Back, body.Deck)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			writeJSON(w, http.StatusCreated, card)

		case second == "review":
			id, err := uuid.Parse(first)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
				return
			}
			var body struct {
				Rating     json.RawMessage `json:"rating"`
				DurationMS int             `json:"duration_ms"`
			}
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&body); err != nil {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
			rating, err := decodeFlexibleRating(body.Rating)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			res, err := s.retentionService().ReviewCard(r.Context(), ws, u.ID, id, rating, body.DurationMS)
			if err != nil {
				s.responseError(w, r, err)
				return
			}
			writeJSON(w, http.StatusOK, res)

		default:
			http.NotFound(w, r)
		}
	})
}

func decodeFlexibleRating(raw json.RawMessage) (retention.Rating, error) {
	trimmed := strings.TrimSpace(string(raw))
	if trimmed == "" || trimmed == "null" {
		return 0, apperr.Invalid("rating", "is required (again/1, hard/2, good/3, easy/4)")
	}
	var num int
	if err := json.Unmarshal(raw, &num); err == nil {
		r := retention.Rating(num)
		if !r.Valid() {
			return 0, apperr.Invalid("rating", "must be 1 (again), 2 (hard), 3 (good), or 4 (easy)")
		}
		return r, nil
	}
	var str string
	if err := json.Unmarshal(raw, &str); err == nil {
		return retention.ParseRating(str)
	}
	return 0, apperr.Invalid("rating", "must be again (1), hard (2), good (3), or easy (4)")
}
