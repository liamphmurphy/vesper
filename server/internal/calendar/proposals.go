package calendar

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// --- Approval-gated Proposals ---

// CreateProposal records a pending approval-gated calendar/reminder mutation.
func (s *Service) CreateProposal(ctx context.Context, ws, user uuid.UUID, in CreateProposalInput) (Proposal, error) {
	var zero Proposal
	kind := strings.TrimSpace(in.Kind)
	switch kind {
	case "create_event", "update_event", "delete_event", "create_reminder", "complete_reminder":
	default:
		return zero, apperr.Invalid("kind", "unsupported proposal kind %q", kind)
	}
	payload := in.Payload
	if len(payload) == 0 {
		payload = json.RawMessage(`{}`)
	}
	if !json.Valid(payload) {
		return zero, apperr.Invalid("payload", "must be valid JSON")
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO calendar_proposals (workspace_id, user_id, session_id, persona_id, kind, payload_json, reason)
		VALUES ($1, $2, $3, $4, $5, $6, $7)
		RETURNING id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
		          reason, status, applied_event_id, applied_reminder_id, created_at, decided_at`,
		ws, user, in.SessionID, in.PersonaID, kind, []byte(payload), strings.TrimSpace(in.Reason),
	)
	return scanProposal(row)
}

// ListProposals lists proposals optionally filtered by status ('pending', 'approved', 'rejected').
func (s *Service) ListProposals(ctx context.Context, ws, user uuid.UUID, status string, limit int) ([]Proposal, error) {
	return s.ListProposalsForSession(ctx, ws, user, status, nil, limit)
}

// ListProposalsForSession lists proposals optionally filtered by status and chat session_id.
func (s *Service) ListProposalsForSession(ctx context.Context, ws, user uuid.UUID, status string, sessionID *uuid.UUID, limit int) ([]Proposal, error) {
	if limit <= 0 {
		limit = defaultProposalLimit
	}
	if limit > maxProposalLimit {
		limit = maxProposalLimit
	}

	var (
		clauses = []string{"workspace_id = $1", "user_id = $2"}
		args    = []any{ws, user}
	)
	if st := strings.ToLower(strings.TrimSpace(status)); st != "" {
		args = append(args, st)
		clauses = append(clauses, fmt.Sprintf("status = $%d", len(args)))
	}
	if sessionID != nil && *sessionID != uuid.Nil {
		args = append(args, *sessionID)
		clauses = append(clauses, fmt.Sprintf("session_id = $%d", len(args)))
	}
	args = append(args, limit)
	query := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
		       reason, status, applied_event_id, applied_reminder_id, created_at, decided_at
		FROM calendar_proposals
		WHERE %s
		ORDER BY created_at DESC
		LIMIT $%d`, strings.Join(clauses, " AND "), len(args))

	rows, err := s.Pool.Query(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Proposal{}
	for rows.Next() {
		p, err := scanProposal(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, p)
	}
	return out, rows.Err()
}

// BatchProposalError records a single proposal failure during a batch approval.
type BatchProposalError struct {
	ID    uuid.UUID `json:"id"`
	Error string    `json:"error"`
}

// BatchApproveProposalsResult summarizes a multi-proposal approval request.
type BatchApproveProposalsResult struct {
	Approved []ApproveProposalResult `json:"approved"`
	Failed   []BatchProposalError    `json:"failed"`
}

// ApproveProposalsBatch approves each requested pending proposal in order.
// Individual failures (for example, a proposal already decided elsewhere) are
// captured in Failed rather than rolling back earlier approvals.
func (s *Service) ApproveProposalsBatch(ctx context.Context, ws, user uuid.UUID, ids []uuid.UUID) (BatchApproveProposalsResult, error) {
	if len(ids) == 0 {
		return BatchApproveProposalsResult{}, apperr.Invalid("ids", "at least one proposal id is required")
	}
	if len(ids) > maxProposalLimit {
		return BatchApproveProposalsResult{}, apperr.Invalid("ids", "at most %d proposals may be approved at once", maxProposalLimit)
	}

	res := BatchApproveProposalsResult{
		Approved: []ApproveProposalResult{},
		Failed:   []BatchProposalError{},
	}
	seen := make(map[uuid.UUID]struct{}, len(ids))
	for _, id := range ids {
		if id == uuid.Nil {
			continue
		}
		if _, dup := seen[id]; dup {
			continue
		}
		seen[id] = struct{}{}
		approved, err := s.ApproveProposal(ctx, ws, user, id)
		if err != nil {
			res.Failed = append(res.Failed, BatchProposalError{
				ID:    id,
				Error: err.Error(),
			})
			continue
		}
		res.Approved = append(res.Approved, approved)
	}
	return res, nil
}

// ApproveProposal atomically executes a pending proposal's mutation and marks it approved.
func (s *Service) ApproveProposal(ctx context.Context, ws, user, id uuid.UUID) (ApproveProposalResult, error) {
	var zero ApproveProposalResult
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return zero, err
	}
	defer tx.Rollback(ctx)

	p, err := scanProposal(tx.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
		       reason, status, applied_event_id, applied_reminder_id, created_at, decided_at
		FROM calendar_proposals
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		FOR UPDATE`, id, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}
	if p.Status != "pending" {
		return zero, apperr.Conflict("proposal is already %s", p.Status)
	}

	var (
		appliedEventID    *uuid.UUID
		appliedReminderID *uuid.UUID
		createdEvent      *Event
		createdReminder   *Reminder
	)

	switch p.Kind {
	case "create_event":
		var in CreateEventInput
		if err := json.Unmarshal(p.Payload, &in); err != nil {
			return zero, apperr.Invalid("payload", "invalid create_event payload: %v", err)
		}
		ev, err := s.createEventQ(ctx, tx, ws, user, in)
		if err != nil {
			return zero, err
		}
		appliedEventID = &ev.ID
		createdEvent = &ev

	case "update_event":
		var raw struct {
			EventID uuid.UUID `json:"event_id"`
			UpdateEventInput
		}
		if err := json.Unmarshal(p.Payload, &raw); err != nil {
			return zero, apperr.Invalid("payload", "invalid update_event payload: %v", err)
		}
		if raw.EventID == uuid.Nil {
			return zero, apperr.Invalid("event_id", "is required in update_event payload")
		}
		ev, err := s.updateEventQ(ctx, tx, ws, user, raw.EventID, raw.UpdateEventInput)
		if err != nil {
			return zero, err
		}
		appliedEventID = &ev.ID
		createdEvent = &ev

	case "delete_event":
		var raw struct {
			EventID uuid.UUID `json:"event_id"`
		}
		if err := json.Unmarshal(p.Payload, &raw); err != nil {
			return zero, apperr.Invalid("payload", "invalid delete_event payload: %v", err)
		}
		if raw.EventID == uuid.Nil {
			return zero, apperr.Invalid("event_id", "is required in delete_event payload")
		}
		tag, err := tx.Exec(ctx, `
			DELETE FROM calendar_events
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, raw.EventID, ws, user)
		if err != nil {
			return zero, err
		}
		if tag.RowsAffected() == 0 {
			return zero, apperr.ErrNotFound
		}
		appliedEventID = &raw.EventID

	case "create_reminder":
		var in CreateReminderInput
		if err := json.Unmarshal(p.Payload, &in); err != nil {
			return zero, apperr.Invalid("payload", "invalid create_reminder payload: %v", err)
		}
		r, err := s.createReminderQ(ctx, tx, ws, user, in)
		if err != nil {
			return zero, err
		}
		appliedReminderID = &r.ID
		createdReminder = &r

	case "complete_reminder":
		var raw struct {
			ReminderID uuid.UUID `json:"reminder_id"`
			Completed  *bool     `json:"completed,omitempty"`
		}
		if err := json.Unmarshal(p.Payload, &raw); err != nil {
			return zero, apperr.Invalid("payload", "invalid complete_reminder payload: %v", err)
		}
		if raw.ReminderID == uuid.Nil {
			return zero, apperr.Invalid("reminder_id", "is required in complete_reminder payload")
		}
		completed := true
		if raw.Completed != nil {
			completed = *raw.Completed
		}
		r, err := s.completeReminderQ(ctx, tx, ws, user, raw.ReminderID, completed)
		if err != nil {
			return zero, err
		}
		appliedReminderID = &r.ID
		createdReminder = &r

	default:
		return zero, apperr.Invalid("kind", "unsupported proposal kind %q", p.Kind)
	}

	updated, err := scanProposal(tx.QueryRow(ctx, `
		UPDATE calendar_proposals
		SET status = 'approved', applied_event_id = $4, applied_reminder_id = $5, decided_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
		          reason, status, applied_event_id, applied_reminder_id, created_at, decided_at`,
		id, ws, user, appliedEventID, appliedReminderID))
	if err != nil {
		return zero, err
	}

	if err := tx.Commit(ctx); err != nil {
		return zero, err
	}

	return ApproveProposalResult{
		Proposal: updated,
		Event:    createdEvent,
		Reminder: createdReminder,
	}, nil
}

// RejectProposal marks a pending proposal as rejected.
func (s *Service) RejectProposal(ctx context.Context, ws, user, id uuid.UUID) (Proposal, error) {
	var zero Proposal
	p, err := scanProposal(s.Pool.QueryRow(ctx, `
		UPDATE calendar_proposals
		SET status = 'rejected', decided_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status = 'pending'
		RETURNING id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
		          reason, status, applied_event_id, applied_reminder_id, created_at, decided_at`,
		id, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		// Distinguish missing vs already decided.
		var curStatus string
		if qerr := s.Pool.QueryRow(ctx, `
			SELECT status FROM calendar_proposals
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user).Scan(&curStatus); errors.Is(qerr, pgx.ErrNoRows) {
			return zero, apperr.ErrNotFound
		} else if qerr != nil {
			return zero, qerr
		}
		return zero, apperr.Conflict("proposal is already %s", curStatus)
	}
	return p, err
}

// --- Focus State ---

// GetFocusState returns the user's current Focus state (inactive default if never set).
func (s *Service) GetFocusState(ctx context.Context, ws, user uuid.UUID) (FocusState, error) {
	var fs FocusState
	err := s.Pool.QueryRow(ctx, `
		SELECT workspace_id, user_id, mode, active, suppress_notifications, updated_at
		FROM focus_state
		WHERE workspace_id = $1 AND user_id = $2`, ws, user,
	).Scan(&fs.WorkspaceID, &fs.UserID, &fs.Mode, &fs.Active, &fs.SuppressNotifications, &fs.UpdatedAt)
	if errors.Is(err, pgx.ErrNoRows) {
		return FocusState{
			WorkspaceID: ws,
			UserID:      user,
		}, nil
	}
	return fs, err
}

// SetFocusState upserts the user's Focus state.
func (s *Service) SetFocusState(ctx context.Context, ws, user uuid.UUID, in SetFocusStateInput) (FocusState, error) {
	var fs FocusState
	err := s.Pool.QueryRow(ctx, `
		INSERT INTO focus_state (workspace_id, user_id, mode, active, suppress_notifications, updated_at)
		VALUES ($1, $2, $3, $4, $5, now())
		ON CONFLICT (workspace_id, user_id)
		DO UPDATE SET
			mode = EXCLUDED.mode,
			active = EXCLUDED.active,
			suppress_notifications = EXCLUDED.suppress_notifications,
			updated_at = now()
		RETURNING workspace_id, user_id, mode, active, suppress_notifications, updated_at`,
		ws, user, strings.TrimSpace(in.Mode), in.Active, in.SuppressNotifications,
	).Scan(&fs.WorkspaceID, &fs.UserID, &fs.Mode, &fs.Active, &fs.SuppressNotifications, &fs.UpdatedAt)
	return fs, err
}

// --- Daily Briefing ---

// DailyBriefing aggregates the day's non-cancelled events, overdue and due-today
// reminders, pending proposals count, and current Focus state.
func (s *Service) DailyBriefing(ctx context.Context, ws, user uuid.UUID, day time.Time) (DailyBriefingResult, error) {
	if day.IsZero() {
		day = time.Now().UTC()
	}
	loc := day.Location()
	dayStart := time.Date(day.Year(), day.Month(), day.Day(), 0, 0, 0, 0, loc)
	dayEnd := dayStart.AddDate(0, 0, 1)

	evRows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
		       title, notes, location, location_title, location_lat, location_lng,
		       url, start_at, end_at, all_day, timezone,
		       status, attendees_json, recurrence_rule, created_at, updated_at
		FROM calendar_events
		WHERE workspace_id = $1 AND user_id = $2
		  AND status <> 'cancelled'
		  AND end_at > $3 AND start_at < $4
		ORDER BY start_at ASC, id ASC`,
		ws, user, dayStart.UTC(), dayEnd.UTC(),
	)
	if err != nil {
		return DailyBriefingResult{}, err
	}
	defer evRows.Close()

	events := []Event{}
	for evRows.Next() {
		ev, err := scanEvent(evRows)
		if err != nil {
			return DailyBriefingResult{}, err
		}
		events = append(events, ev)
	}
	if err := evRows.Err(); err != nil {
		return DailyBriefingResult{}, err
	}

	remRows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, source_id, external_id, list_name,
		       title, notes, due_at, priority, completed, completed_at, created_at, updated_at
		FROM reminders
		WHERE workspace_id = $1 AND user_id = $2
		  AND completed = false
		  AND due_at IS NOT NULL AND due_at < $3
		ORDER BY due_at ASC, priority DESC`,
		ws, user, dayEnd.UTC(),
	)
	if err != nil {
		return DailyBriefingResult{}, err
	}
	defer remRows.Close()

	overdue := []Reminder{}
	dueToday := []Reminder{}
	for remRows.Next() {
		r, err := scanReminder(remRows)
		if err != nil {
			return DailyBriefingResult{}, err
		}
		if r.DueAt != nil && r.DueAt.Before(dayStart) {
			overdue = append(overdue, r)
		} else {
			dueToday = append(dueToday, r)
		}
	}
	if err := remRows.Err(); err != nil {
		return DailyBriefingResult{}, err
	}

	var pendingCount int
	if err := s.Pool.QueryRow(ctx, `
		SELECT COUNT(*) FROM calendar_proposals
		WHERE workspace_id = $1 AND user_id = $2 AND status = 'pending'`, ws, user).Scan(&pendingCount); err != nil {
		return DailyBriefingResult{}, err
	}

	focus, err := s.GetFocusState(ctx, ws, user)
	if err != nil {
		return DailyBriefingResult{}, err
	}

	return DailyBriefingResult{
		Date:                  dayStart.Format("2006-01-02"),
		Events:                events,
		OverdueReminders:      overdue,
		DueTodayReminders:     dueToday,
		PendingProposalsCount: pendingCount,
		Focus:                 focus,
	}, nil
}

// --- Scan & utility helpers ---

type queryRower interface {
	QueryRow(ctx context.Context, sql string, args ...any) pgx.Row
}

type rowScanner interface {
	Scan(dest ...any) error
}

func scanEvent(r rowScanner) (Event, error) {
	var (
		ev     Event
		attRaw []byte
	)
	err := r.Scan(
		&ev.ID, &ev.WorkspaceID, &ev.UserID, &ev.SourceID, &ev.ExternalID,
		&ev.CalendarName, &ev.CalendarColor, &ev.Title, &ev.Notes, &ev.Location,
		&ev.LocationTitle, &ev.LocationLat, &ev.LocationLng,
		&ev.URL, &ev.StartAt, &ev.EndAt, &ev.AllDay, &ev.Timezone,
		&ev.Status, &attRaw, &ev.RecurrenceRule, &ev.CreatedAt, &ev.UpdatedAt,
	)
	if err != nil {
		return Event{}, err
	}
	ev.Attendees = []Attendee{}
	if len(attRaw) > 0 {
		_ = json.Unmarshal(attRaw, &ev.Attendees)
		if ev.Attendees == nil {
			ev.Attendees = []Attendee{}
		}
	}
	return ev, nil
}

func scanReminder(r rowScanner) (Reminder, error) {
	var rem Reminder
	err := r.Scan(
		&rem.ID, &rem.WorkspaceID, &rem.UserID, &rem.SourceID, &rem.ExternalID,
		&rem.ListName, &rem.Title, &rem.Notes, &rem.DueAt, &rem.Priority,
		&rem.Completed, &rem.CompletedAt, &rem.CreatedAt, &rem.UpdatedAt,
	)
	if err != nil {
		return Reminder{}, err
	}
	return rem, nil
}

func scanProposal(r rowScanner) (Proposal, error) {
	var (
		p          Proposal
		payloadRaw []byte
	)
	err := r.Scan(
		&p.ID, &p.WorkspaceID, &p.UserID, &p.SessionID, &p.PersonaID,
		&p.Kind, &payloadRaw, &p.Reason, &p.Status,
		&p.AppliedEventID, &p.AppliedReminderID, &p.CreatedAt, &p.DecidedAt,
	)
	if err != nil {
		return Proposal{}, err
	}
	if len(payloadRaw) == 0 {
		p.Payload = json.RawMessage(`{}`)
	} else {
		p.Payload = json.RawMessage(payloadRaw)
	}
	return p, nil
}

func nonNilAttendees(a []Attendee) []Attendee {
	if a == nil {
		return []Attendee{}
	}
	return a
}

func clampPriority(p int) int {
	if p < 0 {
		return 0
	}
	if p > 9 {
		return 9
	}
	return p
}
