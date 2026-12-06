package httpapi

import (
	"encoding/json"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

func (s *Server) calendarService() *calendar.Service {
	var box *secrets.Box
	if s.Secrets != nil {
		box = s.Secrets.Box
	}
	return &calendar.Service{
		Pool: s.Pool,
		Box:  box,
	}
}

func (s *Server) calendarRoutes(mux *http.ServeMux) {
	writeJSON := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}

	parseTimeParam := func(raw string) (*time.Time, error) {
		raw = strings.TrimSpace(raw)
		if raw == "" {
			return nil, nil
		}
		if t, err := time.Parse(time.RFC3339, raw); err == nil {
			return &t, nil
		}
		if t, err := time.Parse("2006-01-02", raw); err == nil {
			return &t, nil
		}
		return nil, apperr.Invalid("time", "must be RFC3339 or YYYY-MM-DD")
	}

	// --- Daily Briefing ---

	mux.HandleFunc("GET /api/v1/calendar/briefing", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		loc := time.UTC
		if tz := strings.TrimSpace(q.Get("tz")); tz != "" {
			l, err := time.LoadLocation(tz)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("tz", "invalid IANA timezone"))
				return
			}
			loc = l
		}
		day := time.Now().In(loc)
		if d := strings.TrimSpace(q.Get("date")); d != "" {
			parsed, err := time.ParseInLocation("2006-01-02", d, loc)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("date", "must be YYYY-MM-DD"))
				return
			}
			day = parsed
		}
		res, err := s.calendarService().DailyBriefing(r.Context(), ws, u.ID, day)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Sources ---

	mux.HandleFunc("GET /api/v1/calendar/sources", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		items, err := s.calendarService().ListSources(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"sources": items})
	})

	mux.HandleFunc("POST /api/v1/calendar/sources", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.UpsertSourceInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		src, err := s.calendarService().UpsertSource(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		status := http.StatusCreated
		if body.ID != nil && *body.ID != uuid.Nil {
			status = http.StatusOK
		}
		writeJSON(w, status, src)
	})

	mux.HandleFunc("DELETE /api/v1/calendar/sources/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.calendarService().DeleteSource(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	mux.HandleFunc("POST /api/v1/calendar/sources/{id}/sync", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body struct {
			Start *time.Time `json:"start,omitempty"`
			End   *time.Time `json:"end,omitempty"`
		}
		if r.Body != nil {
			if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&body); err != nil && err != io.EOF {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
				return
			}
		}
		var start, end time.Time
		if body.Start != nil {
			start = *body.Start
		}
		if body.End != nil {
			end = *body.End
		}
		res, err := s.calendarService().SyncCalDAVSource(r.Context(), ws, u.ID, id, start, end)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- EventKit Bridge Sync ---

	mux.HandleFunc("POST /api/v1/calendar/sync/eventkit", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.EventKitSyncInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 16<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.calendarService().IngestEventKitSync(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// The EventKit bridge reports how it applied the writebacks a sync returned.
	mux.HandleFunc("POST /api/v1/calendar/sync/eventkit/writebacks/ack", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.WritebackAckInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		res, err := s.calendarService().AckEventKitWritebacks(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, res)
	})

	// --- Events ---

	mux.HandleFunc("GET /api/v1/calendar/events", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		start, err := parseTimeParam(q.Get("start"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		end, err := parseTimeParam(q.Get("end"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		limit, _ := strconv.Atoi(q.Get("limit"))
		items, err := s.calendarService().ListEvents(r.Context(), ws, u.ID, calendar.EventFilter{
			Start:        start,
			End:          end,
			CalendarName: q.Get("calendar_name"),
			Query:        q.Get("q"),
			Limit:        limit,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"events": items})
	})

	mux.HandleFunc("POST /api/v1/calendar/events", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.CreateEventInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 512<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		ev, err := s.calendarService().CreateEvent(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, ev)
	})

	mux.HandleFunc("PATCH /api/v1/calendar/events/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body calendar.UpdateEventInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 512<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		ev, err := s.calendarService().UpdateEvent(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, ev)
	})

	mux.HandleFunc("DELETE /api/v1/calendar/events/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.calendarService().DeleteEvent(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// --- Free Slots ---

	mux.HandleFunc("GET /api/v1/calendar/free-slots", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		startPtr, err := parseTimeParam(q.Get("start"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		endPtr, err := parseTimeParam(q.Get("end"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		now := time.Now().UTC()
		start := now
		if startPtr != nil {
			start = *startPtr
		}
		end := start.AddDate(0, 0, 7)
		if endPtr != nil {
			end = *endPtr
		}
		durMins, _ := strconv.Atoi(q.Get("duration_mins"))
		workStart, _ := strconv.Atoi(q.Get("work_start_hour"))
		workEnd, _ := strconv.Atoi(q.Get("work_end_hour"))
		bufferMins, _ := strconv.Atoi(q.Get("buffer_mins"))
		maxSlots, _ := strconv.Atoi(q.Get("max_slots"))
		slots, err := s.calendarService().FindFreeSlots(r.Context(), ws, u.ID, calendar.FreeSlotsInput{
			Start:         start,
			End:           end,
			DurationMins:  durMins,
			WorkStartHour: workStart,
			WorkEndHour:   workEnd,
			BufferMins:    bufferMins,
			Timezone:      q.Get("timezone"),
			MaxSlots:      maxSlots,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"slots": slots})
	})

	// --- Reminders ---

	mux.HandleFunc("GET /api/v1/calendar/reminders", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		var completed *bool
		if c := strings.TrimSpace(q.Get("completed")); c != "" {
			b, err := strconv.ParseBool(c)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("completed", "must be true or false"))
				return
			}
			completed = &b
		}
		dueBefore, err := parseTimeParam(q.Get("due_before"))
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		limit, _ := strconv.Atoi(q.Get("limit"))
		items, err := s.calendarService().ListReminders(r.Context(), ws, u.ID, calendar.ReminderFilter{
			Completed: completed,
			ListName:  q.Get("list_name"),
			DueBefore: dueBefore,
			Query:     q.Get("q"),
			Limit:     limit,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"reminders": items})
	})

	mux.HandleFunc("POST /api/v1/calendar/reminders", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.CreateReminderInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rem, err := s.calendarService().CreateReminder(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusCreated, rem)
	})

	mux.HandleFunc("PATCH /api/v1/calendar/reminders/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		var body calendar.UpdateReminderInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 256<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		rem, err := s.calendarService().UpdateReminder(r.Context(), ws, u.ID, id, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, rem)
	})

	mux.HandleFunc("DELETE /api/v1/calendar/reminders/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.calendarService().DeleteReminder(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})

	// --- Proposals ---

	mux.HandleFunc("GET /api/v1/calendar/proposals", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		q := r.URL.Query()
		limit, _ := strconv.Atoi(q.Get("limit"))
		var sessionID *uuid.UUID
		if rawSession := strings.TrimSpace(q.Get("session_id")); rawSession != "" {
			parsed, err := uuid.Parse(rawSession)
			if err != nil {
				s.responseError(w, r, apperr.Invalid("session_id", "must be a UUID"))
				return
			}
			sessionID = &parsed
		}
		items, err := s.calendarService().ListProposalsForSession(r.Context(), ws, u.ID, q.Get("status"), sessionID, limit)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"proposals": items})
	})

	mux.HandleFunc("POST /api/v1/calendar/proposals/approve-batch", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body struct {
			IDs []uuid.UUID `json:"ids"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON: %v", err))
			return
		}
		res, err := s.calendarService().ApproveProposalsBatch(r.Context(), ws, u.ID, body.IDs)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		bumped := map[uuid.UUID]struct{}{}
		for _, item := range res.Approved {
			if item.Proposal.SessionID != nil {
				sid := *item.Proposal.SessionID
				if _, ok := bumped[sid]; !ok {
					bumped[sid] = struct{}{}
					if _, berr := s.Q.BumpChatRevision(r.Context(), sid); berr != nil && s.Log != nil {
						s.Log.Warn("bump chat revision after batch calendar approval", "chat", sid, "err", berr)
					}
				}
			}
		}
		writeJSON(w, http.StatusOK, res)
	})

	mux.HandleFunc("POST /api/v1/calendar/proposals/{id}/approve", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		res, err := s.calendarService().ApproveProposal(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if res.Proposal.SessionID != nil {
			if _, berr := s.Q.BumpChatRevision(r.Context(), *res.Proposal.SessionID); berr != nil && s.Log != nil {
				s.Log.Warn("bump chat revision after calendar approval", "chat", *res.Proposal.SessionID, "err", berr)
			}
		}
		writeJSON(w, http.StatusOK, res)
	})

	mux.HandleFunc("POST /api/v1/calendar/proposals/{id}/reject", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		p, err := s.calendarService().RejectProposal(r.Context(), ws, u.ID, id)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		if p.SessionID != nil {
			if _, berr := s.Q.BumpChatRevision(r.Context(), *p.SessionID); berr != nil && s.Log != nil {
				s.Log.Warn("bump chat revision after calendar rejection", "chat", *p.SessionID, "err", berr)
			}
		}
		writeJSON(w, http.StatusOK, p)
	})

	// --- Focus State ---

	mux.HandleFunc("GET /api/v1/calendar/focus", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		fs, err := s.calendarService().GetFocusState(r.Context(), ws, u.ID)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, fs)
	})

	mux.HandleFunc("PUT /api/v1/calendar/focus", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.SetFocusStateInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		fs, err := s.calendarService().SetFocusState(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, fs)
	})

	// --- Saved Places (Home, Work, favorites, dated hotel/trip stays) ---

	mux.HandleFunc("GET /api/v1/calendar/places", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		kind := strings.TrimSpace(r.URL.Query().Get("kind"))
		items, err := s.calendarService().ListSavedPlaces(r.Context(), ws, u.ID, kind)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"places": items})
	})

	mux.HandleFunc("POST /api/v1/calendar/places", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var body calendar.UpsertSavedPlaceInput
		if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 128<<10)).Decode(&body); err != nil {
			s.responseError(w, r, apperr.Invalid("body", "invalid JSON"))
			return
		}
		place, err := s.calendarService().UpsertSavedPlace(r.Context(), ws, u.ID, body)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		status := http.StatusCreated
		if body.ID != nil && *body.ID != uuid.Nil {
			status = http.StatusOK
		}
		writeJSON(w, status, place)
	})

	mux.HandleFunc("DELETE /api/v1/calendar/places/{id}", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		id, err := uuid.Parse(r.PathValue("id"))
		if err != nil {
			s.responseError(w, r, apperr.Invalid("id", "must be a UUID"))
			return
		}
		if err := s.calendarService().DeleteSavedPlace(r.Context(), ws, u.ID, id); err != nil {
			s.responseError(w, r, err)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
}
