package calendar

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

// --- Password sealing helpers ---

func passwordScope(userID uuid.UUID) string {
	return "calendar:source:" + userID.String()
}

func (s *Service) sealPassword(ws, user uuid.UUID, pw string) ([]byte, error) {
	if s.Box == nil {
		return nil, secrets.ErrNoKey
	}
	nonce, ct, err := s.Box.Seal(ws, passwordScope(user), []byte(pw))
	if err != nil {
		return nil, fmt.Errorf("seal calendar password: %w", err)
	}
	if len(nonce) > 255 {
		return nil, fmt.Errorf("unexpected nonce length %d", len(nonce))
	}
	packed := make([]byte, 2+len(nonce)+len(ct))
	packed[0] = passwordPackVersion
	packed[1] = byte(len(nonce))
	copy(packed[2:], nonce)
	copy(packed[2+len(nonce):], ct)
	return packed, nil
}

func (s *Service) openPassword(ws, user uuid.UUID, packed []byte) (string, error) {
	if len(packed) == 0 {
		return "", nil
	}
	if s.Box == nil {
		return "", secrets.ErrNoKey
	}
	if len(packed) < 3 || packed[0] != passwordPackVersion {
		return "", fmt.Errorf("calendar password: unsupported ciphertext format")
	}
	nLen := int(packed[1])
	if nLen == 0 || 2+nLen >= len(packed) {
		return "", fmt.Errorf("calendar password: corrupted ciphertext")
	}
	nonce := packed[2 : 2+nLen]
	ct := packed[2+nLen:]
	pt, err := s.Box.Open(ws, passwordScope(user), nonce, ct)
	if err != nil {
		return "", err
	}
	return string(pt), nil
}

// --- Sources ---

// ListSources lists all calendar sources for the user in the workspace.
func (s *Service) ListSources(ctx context.Context, ws, user uuid.UUID) ([]Source, error) {
	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, kind, name, caldav_url, username,
		       (password_enc IS NOT NULL AND octet_length(password_enc) > 0) AS has_password,
		       color, enabled, last_synced_at, last_error, created_at, updated_at
		FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2
		ORDER BY created_at ASC`, ws, user)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Source{}
	for rows.Next() {
		var src Source
		if err := rows.Scan(
			&src.ID, &src.WorkspaceID, &src.UserID, &src.Kind, &src.Name,
			&src.CalDAVURL, &src.Username, &src.HasPassword, &src.Color,
			&src.Enabled, &src.LastSyncedAt, &src.LastError, &src.CreatedAt, &src.UpdatedAt,
		); err != nil {
			return nil, err
		}
		out = append(out, src)
	}
	return out, rows.Err()
}

// UpsertSource creates or updates a calendar source, encrypting the CalDAV password when provided.
func (s *Service) UpsertSource(ctx context.Context, ws, user uuid.UUID, in UpsertSourceInput) (Source, error) {
	var zero Source
	kind := strings.ToLower(strings.TrimSpace(in.Kind))
	if kind != "eventkit" && kind != "caldav" {
		return zero, apperr.Invalid("kind", "must be 'eventkit' or 'caldav'")
	}
	name := strings.TrimSpace(in.Name)
	if name == "" {
		return zero, apperr.Invalid("name", "is required")
	}
	caldavURL := strings.TrimSpace(in.CalDAVURL)
	if kind == "caldav" {
		if _, err := ValidateCalDAVURL(caldavURL); err != nil {
			return zero, apperr.Invalid("caldav_url", "%v", err)
		}
	}
	color := strings.TrimSpace(in.Color)
	if color == "" {
		color = defaultColor
	}
	enabled := true
	if in.Enabled != nil {
		enabled = *in.Enabled
	}

	var pwEnc []byte
	hasNewPassword := false
	if pw := strings.TrimSpace(in.Password); pw != "" {
		var err error
		pwEnc, err = s.sealPassword(ws, user, pw)
		if err != nil {
			return zero, err
		}
		hasNewPassword = true
	}

	var src Source
	if in.ID != nil && *in.ID != uuid.Nil {
		var err error
		if hasNewPassword {
			err = s.Pool.QueryRow(ctx, `
				UPDATE calendar_sources
				SET kind = $4, name = $5, caldav_url = $6, username = $7,
				    password_enc = $8, color = $9, enabled = $10, updated_at = now()
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				RETURNING id, workspace_id, user_id, kind, name, caldav_url, username,
				          (password_enc IS NOT NULL AND octet_length(password_enc) > 0),
				          color, enabled, last_synced_at, last_error, created_at, updated_at`,
				*in.ID, ws, user, kind, name, caldavURL, strings.TrimSpace(in.Username),
				pwEnc, color, enabled,
			).Scan(
				&src.ID, &src.WorkspaceID, &src.UserID, &src.Kind, &src.Name,
				&src.CalDAVURL, &src.Username, &src.HasPassword, &src.Color,
				&src.Enabled, &src.LastSyncedAt, &src.LastError, &src.CreatedAt, &src.UpdatedAt,
			)
		} else {
			err = s.Pool.QueryRow(ctx, `
				UPDATE calendar_sources
				SET kind = $4, name = $5, caldav_url = $6, username = $7,
				    color = $8, enabled = $9, updated_at = now()
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				RETURNING id, workspace_id, user_id, kind, name, caldav_url, username,
				          (password_enc IS NOT NULL AND octet_length(password_enc) > 0),
				          color, enabled, last_synced_at, last_error, created_at, updated_at`,
				*in.ID, ws, user, kind, name, caldavURL, strings.TrimSpace(in.Username),
				color, enabled,
			).Scan(
				&src.ID, &src.WorkspaceID, &src.UserID, &src.Kind, &src.Name,
				&src.CalDAVURL, &src.Username, &src.HasPassword, &src.Color,
				&src.Enabled, &src.LastSyncedAt, &src.LastError, &src.CreatedAt, &src.UpdatedAt,
			)
		}
		if errors.Is(err, pgx.ErrNoRows) {
			return zero, apperr.ErrNotFound
		}
		return src, err
	}

	err := s.Pool.QueryRow(ctx, `
		INSERT INTO calendar_sources (workspace_id, user_id, kind, name, caldav_url, username, password_enc, color, enabled)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
		RETURNING id, workspace_id, user_id, kind, name, caldav_url, username,
		          (password_enc IS NOT NULL AND octet_length(password_enc) > 0),
		          color, enabled, last_synced_at, last_error, created_at, updated_at`,
		ws, user, kind, name, caldavURL, strings.TrimSpace(in.Username), pwEnc, color, enabled,
	).Scan(
		&src.ID, &src.WorkspaceID, &src.UserID, &src.Kind, &src.Name,
		&src.CalDAVURL, &src.Username, &src.HasPassword, &src.Color,
		&src.Enabled, &src.LastSyncedAt, &src.LastError, &src.CreatedAt, &src.UpdatedAt,
	)
	return src, err
}

// DeleteSource deletes a calendar source and cascades its synced events/reminders.
func (s *Service) DeleteSource(ctx context.Context, ws, user, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM calendar_sources
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// SyncCalDAVSource fetches events/todos from a configured CalDAV source and upserts them.
func (s *Service) SyncCalDAVSource(ctx context.Context, ws, user, sourceID uuid.UUID, start, end time.Time) (SyncResult, error) {
	var zero SyncResult
	var (
		kind      string
		name      string
		caldavURL string
		username  string
		pwEnc     []byte
		color     string
	)
	err := s.Pool.QueryRow(ctx, `
		SELECT kind, name, caldav_url, username, password_enc, color
		FROM calendar_sources
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		sourceID, ws, user,
	).Scan(&kind, &name, &caldavURL, &username, &pwEnc, &color)
	if errors.Is(err, pgx.ErrNoRows) {
		return zero, apperr.ErrNotFound
	}
	if err != nil {
		return zero, err
	}
	if kind != "caldav" {
		return zero, apperr.Invalid("source_id", "source is not a CalDAV source")
	}

	password, err := s.openPassword(ws, user, pwEnc)
	if err != nil {
		s.recordSourceError(ctx, sourceID, err)
		return zero, err
	}

	now := time.Now().UTC()
	if start.IsZero() {
		start = now.AddDate(0, 0, -30)
	}
	if end.IsZero() {
		end = now.AddDate(0, 0, 180)
	}

	client := &CalDAVClient{HTTPClient: s.HTTPClient}
	parsed, err := client.FetchRange(ctx, caldavURL, username, password, start, end)
	if err != nil {
		s.recordSourceError(ctx, sourceID, err)
		return zero, err
	}

	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return zero, err
	}
	defer tx.Rollback(ctx)

	eventsUpserted := 0
	seenEventExtIDs := make([]string, 0, len(parsed.Events))
	for _, ev := range parsed.Events {
		if ev.ExternalID == "" || ev.StartAt.IsZero() {
			continue
		}
		seenEventExtIDs = append(seenEventExtIDs, ev.ExternalID)
		calName := ev.CalendarName
		if calName == "" {
			calName = name
		}
		if calName == "" {
			calName = defaultCalendarName
		}
		attJSON, _ := json.Marshal(nonNilAttendees(ev.Attendees))
		tz := ev.Timezone
		if tz == "" {
			tz = defaultTimezone
		}
		endAt := ev.EndAt
		if endAt.IsZero() {
			endAt = ev.StartAt.Add(time.Hour)
		}
		_, err := tx.Exec(ctx, `
			INSERT INTO calendar_events (
				workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
				title, notes, location, url, start_at, end_at, all_day, timezone,
				status, attendees_json, recurrence_rule
			) VALUES (
				$1, $2, $3, $4, $5, $6,
				$7, $8, $9, $10, $11, $12, $13, $14,
				$15, $16, $17
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				calendar_name = EXCLUDED.calendar_name,
				calendar_color = EXCLUDED.calendar_color,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				location = EXCLUDED.location,
				url = EXCLUDED.url,
				start_at = EXCLUDED.start_at,
				end_at = EXCLUDED.end_at,
				all_day = EXCLUDED.all_day,
				timezone = EXCLUDED.timezone,
				status = EXCLUDED.status,
				attendees_json = EXCLUDED.attendees_json,
				recurrence_rule = EXCLUDED.recurrence_rule,
				updated_at = now()`,
			ws, user, sourceID, ev.ExternalID, calName, color,
			ev.Title, ev.Notes, ev.Location, ev.URL, ev.StartAt.UTC(), endAt.UTC(), ev.AllDay, tz,
			normalizeEventStatus(ev.Status), attJSON, ev.RecurrenceRule,
		)
		if err != nil {
			return zero, err
		}
		eventsUpserted++
	}

	eventsDeleted := 0
	if end.After(start) {
		if len(seenEventExtIDs) == 0 {
			tag, err := tx.Exec(ctx, `
				DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )`,
				ws, user, sourceID, start.UTC(), end.UTC())
			if err != nil {
				return zero, err
			}
			eventsDeleted = int(tag.RowsAffected())
		} else {
			tag, err := tx.Exec(ctx, `
				DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT (external_id = ANY($6))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )`,
				ws, user, sourceID, start.UTC(), end.UTC(), seenEventExtIDs)
			if err != nil {
				return zero, err
			}
			eventsDeleted = int(tag.RowsAffected())
		}
	}

	remindersUpserted := 0
	seenReminderExtIDs := make([]string, 0, len(parsed.Todos))
	for _, td := range parsed.Todos {
		if td.ExternalID == "" {
			continue
		}
		seenReminderExtIDs = append(seenReminderExtIDs, td.ExternalID)
		listName := td.ListName
		if listName == "" {
			listName = name
		}
		if listName == "" {
			listName = defaultReminderList
		}
		_, err := tx.Exec(ctx, `
			INSERT INTO reminders (
				workspace_id, user_id, source_id, external_id, list_name,
				title, notes, due_at, priority, completed, completed_at
			) VALUES (
				$1, $2, $3, $4, $5,
				$6, $7, $8, $9, $10, $11
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				list_name = EXCLUDED.list_name,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				due_at = EXCLUDED.due_at,
				priority = EXCLUDED.priority,
				completed = EXCLUDED.completed,
				completed_at = EXCLUDED.completed_at,
				updated_at = now()`,
			ws, user, sourceID, td.ExternalID, listName,
			td.Title, td.Notes, td.DueAt, clampPriority(td.Priority), td.Completed, td.CompletedAt,
		)
		if err != nil {
			return zero, err
		}
		remindersUpserted++
	}

	remindersDeleted := 0
	if end.After(start) {
		if len(seenReminderExtIDs) == 0 {
			tag, err := tx.Exec(ctx, `
				DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND (due_at IS NULL OR (due_at >= $4 AND due_at <= $5))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )`,
				ws, user, sourceID, start.UTC(), end.UTC())
			if err != nil {
				return zero, err
			}
			remindersDeleted = int(tag.RowsAffected())
		} else {
			tag, err := tx.Exec(ctx, `
				DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND (due_at IS NULL OR (due_at >= $4 AND due_at <= $5))
				  AND NOT (external_id = ANY($6))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )`,
				ws, user, sourceID, start.UTC(), end.UTC(), seenReminderExtIDs)
			if err != nil {
				return zero, err
			}
			remindersDeleted = int(tag.RowsAffected())
		}
	}

	syncedAt := time.Now().UTC()
	if _, err := tx.Exec(ctx, `
		UPDATE calendar_sources
		SET last_synced_at = $2, last_error = '', updated_at = now()
		WHERE id = $1`, sourceID, syncedAt); err != nil {
		return zero, err
	}

	if err := tx.Commit(ctx); err != nil {
		return zero, err
	}

	return SyncResult{
		SourceID:          sourceID,
		EventsUpserted:    eventsUpserted,
		EventsDeleted:     eventsDeleted,
		RemindersUpserted: remindersUpserted,
		RemindersDeleted:  remindersDeleted,
		SyncedAt:          syncedAt,
	}, nil
}

// --- EventKit Batch Ingestion ---

// IngestEventKitSync performs an idempotent batch sync from the macOS EventKit
// bridge: ensures/reuses an 'eventkit' source, upserts events and reminders,
// prunes stale external IDs within the synced window, and returns the Vesper
// changes waiting to be written back to EventKit. An Apple version of an item
// with a Vesper change still waiting for Apple is kept only when Apple changed
// it later; otherwise Vesper's change stands and goes out in this response.
func (s *Service) IngestEventKitSync(ctx context.Context, ws, user uuid.UUID, in EventKitSyncInput) (EventKitSyncResult, error) {
	var zero EventKitSyncResult
	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return zero, err
	}
	defer tx.Rollback(ctx)

	sourceName := strings.TrimSpace(in.SourceName)
	if sourceName == "" {
		sourceName = "Apple Calendar & Reminders"
	}

	// Ensure or reuse the user's EventKit source.
	var sourceID uuid.UUID
	err = tx.QueryRow(ctx, `
		SELECT id FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2 AND kind = 'eventkit'
		ORDER BY created_at ASC
		LIMIT 1`, ws, user).Scan(&sourceID)
	if errors.Is(err, pgx.ErrNoRows) {
		err = tx.QueryRow(ctx, `
			INSERT INTO calendar_sources (workspace_id, user_id, kind, name, color, enabled)
			VALUES ($1, $2, 'eventkit', $3, $4, true)
			RETURNING id`, ws, user, sourceName, defaultColor).Scan(&sourceID)
	}
	if err != nil {
		return zero, err
	}

	pendingEvents, err := pendingAppleChanges(ctx, tx, ws, user, sourceID, writebackKindEvent)
	if err != nil {
		return zero, err
	}
	pendingReminders, err := pendingAppleChanges(ctx, tx, ws, user, sourceID, writebackKindReminder)
	if err != nil {
		return zero, err
	}

	eventsUpserted := 0
	seenEventExtIDs := make([]string, 0, len(in.Events))
	for _, ev := range in.Events {
		extID := strings.TrimSpace(ev.ExternalID)
		if extID == "" {
			continue
		}
		seenEventExtIDs = append(seenEventExtIDs, extID)
		if keep, err := keepAppleVersion(ctx, tx, pendingEvents, extID, ev.LastModifiedAt); err != nil {
			return zero, err
		} else if !keep {
			continue
		}

		calName := strings.TrimSpace(ev.CalendarName)
		if calName == "" {
			calName = defaultCalendarName
		}
		calColor := strings.TrimSpace(ev.CalendarColor)
		if calColor == "" {
			calColor = defaultColor
		}
		tz := strings.TrimSpace(ev.Timezone)
		if tz == "" {
			tz = defaultTimezone
		}
		endAt := ev.EndAt
		if endAt.IsZero() {
			if ev.AllDay {
				endAt = ev.StartAt.Add(24 * time.Hour)
			} else {
				endAt = ev.StartAt.Add(time.Hour)
			}
		}
		attJSON, _ := json.Marshal(nonNilAttendees(ev.Attendees))

		_, err := tx.Exec(ctx, `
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
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				calendar_name = EXCLUDED.calendar_name,
				calendar_color = EXCLUDED.calendar_color,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				location = EXCLUDED.location,
				location_title = CASE WHEN EXCLUDED.location_title <> '' THEN EXCLUDED.location_title ELSE calendar_events.location_title END,
				location_lat = COALESCE(EXCLUDED.location_lat, calendar_events.location_lat),
				location_lng = COALESCE(EXCLUDED.location_lng, calendar_events.location_lng),
				url = EXCLUDED.url,
				start_at = EXCLUDED.start_at,
				end_at = EXCLUDED.end_at,
				all_day = EXCLUDED.all_day,
				timezone = EXCLUDED.timezone,
				status = EXCLUDED.status,
				attendees_json = EXCLUDED.attendees_json,
				recurrence_rule = EXCLUDED.recurrence_rule,
				updated_at = now()`,
			ws, user, sourceID, extID, calName, calColor,
			ev.Title, ev.Notes, ev.Location, strings.TrimSpace(ev.LocationTitle), ev.LocationLat, ev.LocationLng,
			ev.URL, ev.StartAt.UTC(), endAt.UTC(), ev.AllDay, tz,
			normalizeEventStatus(ev.Status), attJSON, ev.RecurrenceRule,
		)
		if err != nil {
			return zero, err
		}
		eventsUpserted++
	}

	eventsDeleted := 0
	if in.WindowStart != nil && in.WindowEnd != nil && in.WindowEnd.After(*in.WindowStart) {
		if len(seenEventExtIDs) == 0 {
			tag, err := tx.Exec(ctx, `
				DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )`,
				ws, user, sourceID, in.WindowStart.UTC(), in.WindowEnd.UTC())
			if err != nil {
				return zero, err
			}
			eventsDeleted = int(tag.RowsAffected())
		} else {
			tag, err := tx.Exec(ctx, `
				DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT (external_id = ANY($6))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )`,
				ws, user, sourceID, in.WindowStart.UTC(), in.WindowEnd.UTC(), seenEventExtIDs)
			if err != nil {
				return zero, err
			}
			eventsDeleted = int(tag.RowsAffected())
		}
	}

	remindersUpserted := 0
	seenReminderExtIDs := make([]string, 0, len(in.Reminders))
	for _, r := range in.Reminders {
		extID := strings.TrimSpace(r.ExternalID)
		if extID == "" {
			continue
		}
		seenReminderExtIDs = append(seenReminderExtIDs, extID)
		if keep, err := keepAppleVersion(ctx, tx, pendingReminders, extID, r.LastModifiedAt); err != nil {
			return zero, err
		} else if !keep {
			continue
		}

		listName := strings.TrimSpace(r.ListName)
		if listName == "" {
			listName = defaultReminderList
		}
		completedAt := r.CompletedAt
		if r.Completed && completedAt == nil {
			now := time.Now().UTC()
			completedAt = &now
		}
		if !r.Completed {
			completedAt = nil
		}

		_, err := tx.Exec(ctx, `
			INSERT INTO reminders (
				workspace_id, user_id, source_id, external_id, list_name,
				title, notes, due_at, priority, completed, completed_at
			) VALUES (
				$1, $2, $3, $4, $5,
				$6, $7, $8, $9, $10, $11
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				list_name = EXCLUDED.list_name,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				due_at = EXCLUDED.due_at,
				priority = EXCLUDED.priority,
				completed = EXCLUDED.completed,
				completed_at = EXCLUDED.completed_at,
				updated_at = now()`,
			ws, user, sourceID, extID, listName,
			r.Title, r.Notes, r.DueAt, clampPriority(r.Priority), r.Completed, completedAt,
		)
		if err != nil {
			return zero, err
		}
		remindersUpserted++
	}

	remindersDeleted := 0
	if in.PruneMissingReminders {
		if len(seenReminderExtIDs) == 0 {
			tag, err := tx.Exec(ctx, `
				DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )`, ws, user, sourceID)
			if err != nil {
				return zero, err
			}
			remindersDeleted = int(tag.RowsAffected())
		} else {
			tag, err := tx.Exec(ctx, `
				DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND NOT (external_id = ANY($4))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )`, ws, user, sourceID, seenReminderExtIDs)
			if err != nil {
				return zero, err
			}
			remindersDeleted = int(tag.RowsAffected())
		}
	}

	syncedAt := time.Now().UTC()
	if _, err := tx.Exec(ctx, `
		UPDATE calendar_sources
		SET last_synced_at = $2, last_error = '', updated_at = now()
		WHERE id = $1`, sourceID, syncedAt); err != nil {
		return zero, err
	}

	writebacks, err := pendingWritebacks(ctx, tx, ws, user)
	if err != nil {
		return zero, err
	}
	failed, err := countFailedWritebacks(ctx, tx, ws, user)
	if err != nil {
		return zero, err
	}

	if err := tx.Commit(ctx); err != nil {
		return zero, err
	}

	return EventKitSyncResult{
		SourceID:          sourceID,
		EventsUpserted:    eventsUpserted,
		EventsDeleted:     eventsDeleted,
		RemindersUpserted: remindersUpserted,
		RemindersDeleted:  remindersDeleted,
		Writebacks:        writebacks,
		WritebacksFailed:  failed,
		SyncedAt:          syncedAt,
	}, nil
}

// keepAppleVersion reports whether an incoming Apple version of an item should
// be stored. With a Vesper change to it still waiting for Apple, the later
// change wins: a newer Apple version drops the queued Vesper change.
func keepAppleVersion(ctx context.Context, tx pgx.Tx, pending map[string]pendingWriteback, extID string, appleModified *time.Time) (bool, error) {
	p, ok := pending[extID]
	if !ok {
		return true, nil
	}
	if !appleWins(appleModified, p) {
		return false, nil
	}
	_, err := tx.Exec(ctx, `DELETE FROM calendar_writebacks WHERE id = $1`, p.id)
	return true, err
}

func (s *Service) recordSourceError(ctx context.Context, sourceID uuid.UUID, syncErr error) {
	if _, err := s.Pool.Exec(ctx, `UPDATE calendar_sources SET last_error = $2, updated_at = now() WHERE id = $1`, sourceID, syncErr.Error()); err != nil {
		slog.Warn("record calendar source sync error", "source_id", sourceID, "err", err)
	}
}
