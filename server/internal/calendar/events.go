package calendar

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// --- Events ---

// ListEvents queries events matching the filter, ordered chronologically.
func (s *Service) ListEvents(ctx context.Context, ws, user uuid.UUID, f EventFilter) ([]Event, error) {
	limit := f.Limit
	if limit <= 0 {
		limit = defaultEventLimit
	}
	if limit > maxEventLimit {
		limit = maxEventLimit
	}

	var (
		clauses = []string{"workspace_id = $1", "user_id = $2"}
		args    = []any{ws, user}
		argIdx  = 3
	)
	if f.Start != nil {
		clauses = append(clauses, fmt.Sprintf("end_at >= $%d", argIdx))
		args = append(args, f.Start.UTC())
		argIdx++
	}
	if f.End != nil {
		clauses = append(clauses, fmt.Sprintf("start_at <= $%d", argIdx))
		args = append(args, f.End.UTC())
		argIdx++
	}
	if cal := strings.TrimSpace(f.CalendarName); cal != "" {
		clauses = append(clauses, fmt.Sprintf("LOWER(calendar_name) = LOWER($%d)", argIdx))
		args = append(args, cal)
		argIdx++
	}
	if q := strings.TrimSpace(f.Query); q != "" {
		pattern := "%" + q + "%"
		clauses = append(clauses, fmt.Sprintf("(title ILIKE $%d OR notes ILIKE $%d OR location ILIKE $%d OR location_title ILIKE $%d)", argIdx, argIdx, argIdx, argIdx))
		args = append(args, pattern)
		argIdx++
	}
	args = append(args, limit)

	sql := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
		       title, notes, location, location_title, location_lat, location_lng,
		       url, start_at, end_at, all_day, timezone,
		       status, attendees_json, recurrence_rule, created_at, updated_at
		FROM calendar_events
		WHERE %s
		ORDER BY start_at ASC, id ASC
		LIMIT $%d`, strings.Join(clauses, " AND "), argIdx)

	rows, err := s.Pool.Query(ctx, sql, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Event{}
	for rows.Next() {
		ev, err := scanEvent(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, ev)
	}
	return out, rows.Err()
}

// CreateEvent inserts a new calendar event.
func (s *Service) CreateEvent(ctx context.Context, ws, user uuid.UUID, in CreateEventInput) (Event, error) {
	var ev Event
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		var err error
		ev, err = s.createEventQ(ctx, tx, ws, user, in)
		return err
	})
	return ev, err
}

// createEventQ inserts an event and, for a Vesper-own one, queues it for
// Apple Calendar.
func (s *Service) createEventQ(ctx context.Context, q dbtx, ws, user uuid.UUID, in CreateEventInput) (Event, error) {
	var zero Event
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return zero, apperr.Invalid("title", "is required")
	}
	if in.StartAt.IsZero() {
		return zero, apperr.Invalid("start_at", "is required")
	}
	endAt := in.EndAt
	if endAt.IsZero() {
		if in.AllDay {
			endAt = in.StartAt.Add(24 * time.Hour)
		} else {
			endAt = in.StartAt.Add(time.Hour)
		}
	}
	if endAt.Before(in.StartAt) {
		return zero, apperr.Invalid("end_at", "must not be before start_at")
	}

	calName := strings.TrimSpace(in.CalendarName)
	if calName == "" {
		calName = defaultCalendarName
	}
	calColor := strings.TrimSpace(in.CalendarColor)
	if calColor == "" {
		calColor = defaultColor
	}
	tz := strings.TrimSpace(in.Timezone)
	if tz == "" {
		tz = defaultTimezone
	}
	status := normalizeEventStatus(in.Status)
	attJSON, err := json.Marshal(nonNilAttendees(in.Attendees))
	if err != nil {
		return zero, err
	}

	row := q.QueryRow(ctx, `
		INSERT INTO calendar_events (
			workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
			title, notes, location, location_title, location_lat, location_lng,
			url, start_at, end_at, all_day, timezone,
			status, attendees_json, recurrence_rule
		) VALUES (
			$1, $2, $3, $4, $5, $6,
			$7, $8, $9, $10, $11, $12,
			$13, $14, $15, $16, $17,
			$18, $19, $20
		)
		RETURNING id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
		          title, notes, location, location_title, location_lat, location_lng,
		          url, start_at, end_at, all_day, timezone,
		          status, attendees_json, recurrence_rule, created_at, updated_at`,
		ws, user, in.SourceID, strings.TrimSpace(in.ExternalID), calName, calColor,
		title, in.Notes, in.Location, strings.TrimSpace(in.LocationTitle), in.LocationLat, in.LocationLng,
		strings.TrimSpace(in.URL), in.StartAt.UTC(), endAt.UTC(),
		in.AllDay, tz, status, attJSON, strings.TrimSpace(in.RecurrenceRule),
	)
	ev, err := scanEvent(row)
	if err != nil {
		return zero, err
	}
	if err := queueWriteback(ctx, q, ws, user, writebackKindEvent, ev.ID, ev.SourceID, ev.ExternalID); err != nil {
		return zero, err
	}
	return ev, nil
}

// UpdateEvent applies partial updates to an existing calendar event.
func (s *Service) UpdateEvent(ctx context.Context, ws, user, id uuid.UUID, in UpdateEventInput) (Event, error) {
	var ev Event
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		var err error
		ev, err = s.updateEventQ(ctx, tx, ws, user, id, in)
		return err
	})
	return ev, err
}

// updateEventQ updates an event and queues the change for Apple Calendar.
func (s *Service) updateEventQ(ctx context.Context, q dbtx, ws, user, id uuid.UUID, in UpdateEventInput) (Event, error) {
	var zero Event
	cur, err := scanEvent(q.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
		       title, notes, location, location_title, location_lat, location_lng,
		       url, start_at, end_at, all_day, timezone,
		       status, attendees_json, recurrence_rule, created_at, updated_at
		FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}

	if in.CalendarName != nil {
		cur.CalendarName = strings.TrimSpace(*in.CalendarName)
		if cur.CalendarName == "" {
			cur.CalendarName = defaultCalendarName
		}
	}
	if in.CalendarColor != nil {
		cur.CalendarColor = strings.TrimSpace(*in.CalendarColor)
		if cur.CalendarColor == "" {
			cur.CalendarColor = defaultColor
		}
	}
	if in.Title != nil {
		t := strings.TrimSpace(*in.Title)
		if t == "" {
			return zero, apperr.Invalid("title", "cannot be empty")
		}
		cur.Title = t
	}
	if in.Notes != nil {
		cur.Notes = *in.Notes
	}
	if in.Location != nil {
		cur.Location = *in.Location
	}
	if in.LocationTitle != nil {
		cur.LocationTitle = strings.TrimSpace(*in.LocationTitle)
	}
	if in.ClearCoords {
		cur.LocationLat = nil
		cur.LocationLng = nil
	} else {
		if in.LocationLat != nil {
			cur.LocationLat = in.LocationLat
		}
		if in.LocationLng != nil {
			cur.LocationLng = in.LocationLng
		}
	}
	if in.URL != nil {
		cur.URL = strings.TrimSpace(*in.URL)
	}
	if in.StartAt != nil {
		cur.StartAt = in.StartAt.UTC()
	}
	if in.EndAt != nil {
		cur.EndAt = in.EndAt.UTC()
	}
	if cur.EndAt.Before(cur.StartAt) {
		return zero, apperr.Invalid("end_at", "must not be before start_at")
	}
	if in.AllDay != nil {
		cur.AllDay = *in.AllDay
	}
	if in.Timezone != nil {
		tz := strings.TrimSpace(*in.Timezone)
		if tz == "" {
			tz = defaultTimezone
		}
		cur.Timezone = tz
	}
	if in.Status != nil {
		cur.Status = normalizeEventStatus(*in.Status)
	}
	if in.Attendees != nil {
		cur.Attendees = nonNilAttendees(*in.Attendees)
	}
	if in.RecurrenceRule != nil {
		cur.RecurrenceRule = strings.TrimSpace(*in.RecurrenceRule)
	}

	attJSON, err := json.Marshal(nonNilAttendees(cur.Attendees))
	if err != nil {
		return zero, err
	}

	row := q.QueryRow(ctx, `
		UPDATE calendar_events
		SET calendar_name = $4, calendar_color = $5, title = $6, notes = $7,
		    location = $8, location_title = $9, location_lat = $10, location_lng = $11,
		    url = $12, start_at = $13, end_at = $14, all_day = $15,
		    timezone = $16, status = $17, attendees_json = $18, recurrence_rule = $19,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
		          title, notes, location, location_title, location_lat, location_lng,
		          url, start_at, end_at, all_day, timezone,
		          status, attendees_json, recurrence_rule, created_at, updated_at`,
		id, ws, user, cur.CalendarName, cur.CalendarColor, cur.Title, cur.Notes,
		cur.Location, cur.LocationTitle, cur.LocationLat, cur.LocationLng,
		cur.URL, cur.StartAt.UTC(), cur.EndAt.UTC(), cur.AllDay,
		cur.Timezone, cur.Status, attJSON, cur.RecurrenceRule,
	)
	ev, err := scanEvent(row)
	if err != nil {
		return zero, err
	}
	if err := queueWriteback(ctx, q, ws, user, writebackKindEvent, ev.ID, ev.SourceID, ev.ExternalID); err != nil {
		return zero, err
	}
	return ev, nil
}

// DeleteEvent removes a calendar event.
func (s *Service) DeleteEvent(ctx context.Context, ws, user, id uuid.UUID) error {
	return s.inTx(ctx, func(tx pgx.Tx) error {
		return deleteEventQ(ctx, tx, ws, user, id)
	})
}

// deleteEventQ deletes an event and queues its deletion from Apple Calendar.
func deleteEventQ(ctx context.Context, q dbtx, ws, user, id uuid.UUID) error {
	var (
		sourceID   *uuid.UUID
		externalID string
	)
	err := q.QueryRow(ctx, `
		DELETE FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING source_id, external_id`, id, ws, user).Scan(&sourceID, &externalID)
	if errors.Is(err, pgx.ErrNoRows) {
		return apperr.ErrNotFound
	}
	if err != nil {
		return err
	}
	return queueWritebackDelete(ctx, q, ws, user, writebackKindEvent, id, sourceID, externalID)
}

// --- Free Slots ---

// FindFreeSlots computes conflict-free availability windows within working hours,
// skipping confirmed and tentative events (with optional buffer padding).
func (s *Service) FindFreeSlots(ctx context.Context, ws, user uuid.UUID, in FreeSlotsInput) ([]FreeSlot, error) {
	if in.Start.IsZero() || in.End.IsZero() || !in.End.After(in.Start) {
		return nil, apperr.Invalid("range", "end must be after start")
	}
	durMins := in.DurationMins
	if durMins <= 0 {
		durMins = 30
	}
	workStart := in.WorkStartHour
	workEnd := in.WorkEndHour
	if workStart == 0 && workEnd == 0 {
		workStart = 9
		workEnd = 17
	}
	if workStart < 0 || workStart > 23 {
		return nil, apperr.Invalid("work_start_hour", "must be between 0 and 23")
	}
	if workEnd <= workStart || workEnd > 24 {
		return nil, apperr.Invalid("work_end_hour", "must be greater than work_start_hour and at most 24")
	}
	if in.BufferMins < 0 {
		return nil, apperr.Invalid("buffer_mins", "must be non-negative")
	}
	tzName := strings.TrimSpace(in.Timezone)
	if tzName == "" {
		tzName = defaultTimezone
	}
	loc, err := time.LoadLocation(tzName)
	if err != nil {
		return nil, apperr.Invalid("timezone", "invalid IANA timezone %q", tzName)
	}
	maxSlots := in.MaxSlots
	if maxSlots <= 0 {
		maxSlots = defaultMaxFreeSlots
	}

	buffer := time.Duration(in.BufferMins) * time.Minute
	minDur := time.Duration(durMins) * time.Minute

	rows, err := s.Pool.Query(ctx, `
		SELECT start_at, end_at
		FROM calendar_events
		WHERE workspace_id = $1 AND user_id = $2
		  AND status IN ('confirmed', 'tentative')
		  AND end_at >= $3 AND start_at <= $4
		ORDER BY start_at ASC`,
		ws, user, in.Start.Add(-buffer).UTC(), in.End.Add(buffer).UTC(),
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	type interval struct {
		start time.Time
		end   time.Time
	}
	var busy []interval
	for rows.Next() {
		var st, en time.Time
		if err := rows.Scan(&st, &en); err != nil {
			return nil, err
		}
		if !en.After(st) {
			continue
		}
		busy = append(busy, interval{
			start: st.Add(-buffer),
			end:   en.Add(buffer),
		})
	}
	if err := rows.Err(); err != nil {
		return nil, err
	}

	// Sort and merge overlapping/adjacent busy intervals.
	sort.Slice(busy, func(i, j int) bool {
		return busy[i].start.Before(busy[j].start)
	})
	var merged []interval
	for _, iv := range busy {
		if len(merged) == 0 || iv.start.After(merged[len(merged)-1].end) {
			merged = append(merged, iv)
		} else if iv.end.After(merged[len(merged)-1].end) {
			merged[len(merged)-1].end = iv.end
		}
	}

	startLocal := in.Start.In(loc)
	endLocal := in.End.In(loc)
	curDay := time.Date(startLocal.Year(), startLocal.Month(), startLocal.Day(), 0, 0, 0, 0, loc)
	lastDay := time.Date(endLocal.Year(), endLocal.Month(), endLocal.Day(), 0, 0, 0, 0, loc)

	slots := []FreeSlot{}
	for !curDay.After(lastDay) && len(slots) < maxSlots {
		winStart := time.Date(curDay.Year(), curDay.Month(), curDay.Day(), workStart, 0, 0, 0, loc)
		var winEnd time.Time
		if workEnd == 24 {
			winEnd = curDay.AddDate(0, 0, 1)
		} else {
			winEnd = time.Date(curDay.Year(), curDay.Month(), curDay.Day(), workEnd, 0, 0, 0, loc)
		}

		if winStart.Before(in.Start) {
			winStart = in.Start.In(loc)
		}
		if winEnd.After(in.End) {
			winEnd = in.End.In(loc)
		}

		if winEnd.After(winStart) {
			cursor := winStart
			for _, b := range merged {
				if !b.end.After(cursor) {
					continue
				}
				if !b.start.Before(winEnd) {
					break
				}
				if b.start.After(cursor) {
					gapEnd := b.start.In(loc)
					if gapEnd.After(winEnd) {
						gapEnd = winEnd
					}
					if gapEnd.Sub(cursor) >= minDur {
						slots = append(slots, FreeSlot{
							StartAt:      cursor,
							EndAt:        gapEnd,
							DurationMins: int(gapEnd.Sub(cursor).Minutes()),
						})
						if len(slots) >= maxSlots {
							break
						}
					}
				}
				if b.end.After(cursor) {
					cursor = b.end.In(loc)
				}
				if !cursor.Before(winEnd) {
					break
				}
			}
			if len(slots) < maxSlots && winEnd.Sub(cursor) >= minDur {
				slots = append(slots, FreeSlot{
					StartAt:      cursor,
					EndAt:        winEnd,
					DurationMins: int(winEnd.Sub(cursor).Minutes()),
				})
			}
		}
		curDay = curDay.AddDate(0, 0, 1)
	}

	return slots, nil
}

// --- Reminders ---

// ListReminders queries reminders matching the filter.
func (s *Service) ListReminders(ctx context.Context, ws, user uuid.UUID, f ReminderFilter) ([]Reminder, error) {
	limit := f.Limit
	if limit <= 0 {
		limit = defaultReminderLimit
	}
	if limit > maxReminderLimit {
		limit = maxReminderLimit
	}

	var (
		clauses = []string{"workspace_id = $1", "user_id = $2"}
		args    = []any{ws, user}
		argIdx  = 3
	)
	if f.Completed != nil {
		clauses = append(clauses, fmt.Sprintf("completed = $%d", argIdx))
		args = append(args, *f.Completed)
		argIdx++
	}
	if listName := strings.TrimSpace(f.ListName); listName != "" {
		clauses = append(clauses, fmt.Sprintf("LOWER(list_name) = LOWER($%d)", argIdx))
		args = append(args, listName)
		argIdx++
	}
	if f.DueBefore != nil {
		clauses = append(clauses, fmt.Sprintf("due_at IS NOT NULL AND due_at <= $%d", argIdx))
		args = append(args, f.DueBefore.UTC())
		argIdx++
	}
	if q := strings.TrimSpace(f.Query); q != "" {
		clauses = append(clauses, fmt.Sprintf("(title ILIKE $%d OR notes ILIKE $%d)", argIdx, argIdx))
		args = append(args, "%"+q+"%")
		argIdx++
	}
	args = append(args, limit)

	sql := fmt.Sprintf(`
		SELECT id, workspace_id, user_id, source_id, external_id, list_name,
		       title, notes, due_at, priority, completed, completed_at, created_at, updated_at
		FROM reminders
		WHERE %s
		ORDER BY completed ASC, due_at ASC NULLS LAST, priority DESC, created_at DESC
		LIMIT $%d`, strings.Join(clauses, " AND "), argIdx)

	rows, err := s.Pool.Query(ctx, sql, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Reminder{}
	for rows.Next() {
		r, err := scanReminder(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, r)
	}
	return out, rows.Err()
}

// CreateReminder inserts a new reminder.
func (s *Service) CreateReminder(ctx context.Context, ws, user uuid.UUID, in CreateReminderInput) (Reminder, error) {
	var r Reminder
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		var err error
		r, err = s.createReminderQ(ctx, tx, ws, user, in)
		return err
	})
	return r, err
}

// createReminderQ inserts a reminder and, for a Vesper-own one, queues it for
// Apple Reminders.
func (s *Service) createReminderQ(ctx context.Context, q dbtx, ws, user uuid.UUID, in CreateReminderInput) (Reminder, error) {
	var zero Reminder
	title := strings.TrimSpace(in.Title)
	if title == "" {
		return zero, apperr.Invalid("title", "is required")
	}
	if in.Priority < 0 || in.Priority > 9 {
		return zero, apperr.Invalid("priority", "must be between 0 and 9")
	}
	listName := strings.TrimSpace(in.ListName)
	if listName == "" {
		listName = defaultReminderList
	}
	var completedAt *time.Time
	if in.Completed {
		now := time.Now().UTC()
		completedAt = &now
	}

	row := q.QueryRow(ctx, `
		INSERT INTO reminders (
			workspace_id, user_id, source_id, external_id, list_name,
			title, notes, due_at, priority, completed, completed_at
		) VALUES (
			$1, $2, $3, $4, $5,
			$6, $7, $8, $9, $10, $11
		)
		RETURNING id, workspace_id, user_id, source_id, external_id, list_name,
		          title, notes, due_at, priority, completed, completed_at, created_at, updated_at`,
		ws, user, in.SourceID, strings.TrimSpace(in.ExternalID), listName,
		title, in.Notes, in.DueAt, in.Priority, in.Completed, completedAt,
	)
	return queuedReminder(ctx, q, ws, user, row)
}

// queuedReminder scans a reminder just written and queues it for Apple.
func queuedReminder(ctx context.Context, q dbtx, ws, user uuid.UUID, row pgx.Row) (Reminder, error) {
	r, err := scanReminder(row)
	if err != nil {
		return Reminder{}, err
	}
	if err := queueWriteback(ctx, q, ws, user, writebackKindReminder, r.ID, r.SourceID, r.ExternalID); err != nil {
		return Reminder{}, err
	}
	return r, nil
}

// UpdateReminder applies partial updates to a reminder.
func (s *Service) UpdateReminder(ctx context.Context, ws, user, id uuid.UUID, in UpdateReminderInput) (Reminder, error) {
	var r Reminder
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		var err error
		r, err = updateReminderQ(ctx, tx, ws, user, id, in)
		return err
	})
	return r, err
}

// updateReminderQ updates a reminder and queues the change for Apple.
func updateReminderQ(ctx context.Context, q dbtx, ws, user, id uuid.UUID, in UpdateReminderInput) (Reminder, error) {
	var zero Reminder
	cur, err := scanReminder(q.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, source_id, external_id, list_name,
		       title, notes, due_at, priority, completed, completed_at, created_at, updated_at
		FROM reminders
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user))
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}

	if in.ListName != nil {
		ln := strings.TrimSpace(*in.ListName)
		if ln == "" {
			ln = defaultReminderList
		}
		cur.ListName = ln
	}
	if in.Title != nil {
		t := strings.TrimSpace(*in.Title)
		if t == "" {
			return zero, apperr.Invalid("title", "cannot be empty")
		}
		cur.Title = t
	}
	if in.Notes != nil {
		cur.Notes = *in.Notes
	}
	if in.ClearDue {
		cur.DueAt = nil
	} else if in.DueAt != nil {
		t := in.DueAt.UTC()
		cur.DueAt = &t
	}
	if in.Priority != nil {
		if *in.Priority < 0 || *in.Priority > 9 {
			return zero, apperr.Invalid("priority", "must be between 0 and 9")
		}
		cur.Priority = *in.Priority
	}
	if in.Completed != nil {
		cur.Completed = *in.Completed
		if cur.Completed {
			if cur.CompletedAt == nil {
				now := time.Now().UTC()
				cur.CompletedAt = &now
			}
		} else {
			cur.CompletedAt = nil
		}
	}

	row := q.QueryRow(ctx, `
		UPDATE reminders
		SET list_name = $4, title = $5, notes = $6, due_at = $7,
		    priority = $8, completed = $9, completed_at = $10, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, source_id, external_id, list_name,
		          title, notes, due_at, priority, completed, completed_at, created_at, updated_at`,
		id, ws, user, cur.ListName, cur.Title, cur.Notes, cur.DueAt,
		cur.Priority, cur.Completed, cur.CompletedAt,
	)
	return queuedReminder(ctx, q, ws, user, row)
}

// CompleteReminder marks a reminder completed or incomplete.
func (s *Service) CompleteReminder(ctx context.Context, ws, user, id uuid.UUID, completed bool) (Reminder, error) {
	var r Reminder
	err := s.inTx(ctx, func(tx pgx.Tx) error {
		var err error
		r, err = s.completeReminderQ(ctx, tx, ws, user, id, completed)
		return err
	})
	return r, err
}

// completeReminderQ marks a reminder done or not and queues it for Apple.
func (s *Service) completeReminderQ(ctx context.Context, q dbtx, ws, user, id uuid.UUID, completed bool) (Reminder, error) {
	var completedAt *time.Time
	if completed {
		now := time.Now().UTC()
		completedAt = &now
	}
	row := q.QueryRow(ctx, `
		UPDATE reminders
		SET completed = $4, completed_at = $5, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, source_id, external_id, list_name,
		          title, notes, due_at, priority, completed, completed_at, created_at, updated_at`,
		id, ws, user, completed, completedAt,
	)
	r, err := queuedReminder(ctx, q, ws, user, row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Reminder{}, apperr.ErrNotFound
	}
	return r, err
}

// DeleteReminder deletes a reminder.
func (s *Service) DeleteReminder(ctx context.Context, ws, user, id uuid.UUID) error {
	return s.inTx(ctx, func(tx pgx.Tx) error {
		var (
			sourceID   *uuid.UUID
			externalID string
		)
		err := tx.QueryRow(ctx, `
			DELETE FROM reminders
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING source_id, external_id`, id, ws, user).Scan(&sourceID, &externalID)
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		return queueWritebackDelete(ctx, tx, ws, user, writebackKindReminder, id, sourceID, externalID)
	})
}
