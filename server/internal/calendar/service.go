package calendar

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

const (
	defaultColor         = "#6366F1"
	defaultCalendarName  = "Calendar"
	defaultReminderList  = "Reminders"
	defaultTimezone      = "UTC"
	defaultEventLimit    = 200
	maxEventLimit        = 1000
	defaultReminderLimit = 200
	maxReminderLimit     = 1000
	defaultProposalLimit = 100
	maxProposalLimit     = 500
	defaultMaxFreeSlots  = 50
	passwordPackVersion  = 1
)

// Service manages calendar sources, events, reminders, approval-gated proposals,
// focus state, CalDAV sync, and EventKit bridge ingestion.
type Service struct {
	Pool       *pgxpool.Pool
	Box        *secrets.Box
	HTTPClient *http.Client
}

// Source represents a configured calendar/reminders source (EventKit or CalDAV).
type Source struct {
	ID           uuid.UUID  `json:"id"`
	WorkspaceID  uuid.UUID  `json:"workspace_id"`
	UserID       uuid.UUID  `json:"user_id"`
	Kind         string     `json:"kind"`
	Name         string     `json:"name"`
	CalDAVURL    string     `json:"caldav_url"`
	Username     string     `json:"username"`
	HasPassword  bool       `json:"has_password"`
	Color        string     `json:"color"`
	Enabled      bool       `json:"enabled"`
	LastSyncedAt *time.Time `json:"last_synced_at"`
	LastError    string     `json:"last_error"`
	CreatedAt    time.Time  `json:"created_at"`
	UpdatedAt    time.Time  `json:"updated_at"`
}

// UpsertSourceInput configures a new or existing calendar source.
type UpsertSourceInput struct {
	ID        *uuid.UUID `json:"id,omitempty"`
	Kind      string     `json:"kind"`
	Name      string     `json:"name"`
	CalDAVURL string     `json:"caldav_url,omitempty"`
	Username  string     `json:"username,omitempty"`
	Password  string     `json:"password,omitempty"`
	Color     string     `json:"color,omitempty"`
	Enabled   *bool      `json:"enabled,omitempty"`
}

// Event represents a calendar event.
type Event struct {
	ID             uuid.UUID  `json:"id"`
	WorkspaceID    uuid.UUID  `json:"workspace_id"`
	UserID         uuid.UUID  `json:"user_id"`
	SourceID       *uuid.UUID `json:"source_id"`
	ExternalID     string     `json:"external_id"`
	CalendarName   string     `json:"calendar_name"`
	CalendarColor  string     `json:"calendar_color"`
	Title          string     `json:"title"`
	Notes          string     `json:"notes"`
	Location       string     `json:"location"`
	LocationTitle  string     `json:"location_title,omitempty"`
	LocationLat    *float64   `json:"location_lat,omitempty"`
	LocationLng    *float64   `json:"location_lng,omitempty"`
	URL            string     `json:"url"`
	StartAt        time.Time  `json:"start_at"`
	EndAt          time.Time  `json:"end_at"`
	AllDay         bool       `json:"all_day"`
	Timezone       string     `json:"timezone"`
	Status         string     `json:"status"`
	Attendees      []Attendee `json:"attendees"`
	RecurrenceRule string     `json:"recurrence_rule"`
	CreatedAt      time.Time  `json:"created_at"`
	UpdatedAt      time.Time  `json:"updated_at"`
}

// EventFilter filters events returned by ListEvents.
type EventFilter struct {
	Start        *time.Time
	End          *time.Time
	CalendarName string
	Query        string
	Limit        int
}

// CreateEventInput defines fields for creating a calendar event.
type CreateEventInput struct {
	SourceID       *uuid.UUID `json:"source_id,omitempty"`
	ExternalID     string     `json:"external_id,omitempty"`
	CalendarName   string     `json:"calendar_name,omitempty"`
	CalendarColor  string     `json:"calendar_color,omitempty"`
	Title          string     `json:"title"`
	Notes          string     `json:"notes,omitempty"`
	Location       string     `json:"location,omitempty"`
	LocationTitle  string     `json:"location_title,omitempty"`
	LocationLat    *float64   `json:"location_lat,omitempty"`
	LocationLng    *float64   `json:"location_lng,omitempty"`
	URL            string     `json:"url,omitempty"`
	StartAt        time.Time  `json:"start_at"`
	EndAt          time.Time  `json:"end_at"`
	AllDay         bool       `json:"all_day,omitempty"`
	Timezone       string     `json:"timezone,omitempty"`
	Status         string     `json:"status,omitempty"`
	Attendees      []Attendee `json:"attendees,omitempty"`
	RecurrenceRule string     `json:"recurrence_rule,omitempty"`
}

// UpdateEventInput defines partial updates to an existing calendar event.
type UpdateEventInput struct {
	CalendarName   *string     `json:"calendar_name,omitempty"`
	CalendarColor  *string     `json:"calendar_color,omitempty"`
	Title          *string     `json:"title,omitempty"`
	Notes          *string     `json:"notes,omitempty"`
	Location       *string     `json:"location,omitempty"`
	LocationTitle  *string     `json:"location_title,omitempty"`
	LocationLat    *float64    `json:"location_lat,omitempty"`
	LocationLng    *float64    `json:"location_lng,omitempty"`
	ClearCoords    bool        `json:"clear_coords,omitempty"`
	URL            *string     `json:"url,omitempty"`
	StartAt        *time.Time  `json:"start_at,omitempty"`
	EndAt          *time.Time  `json:"end_at,omitempty"`
	AllDay         *bool       `json:"all_day,omitempty"`
	Timezone       *string     `json:"timezone,omitempty"`
	Status         *string     `json:"status,omitempty"`
	Attendees      *[]Attendee `json:"attendees,omitempty"`
	RecurrenceRule *string     `json:"recurrence_rule,omitempty"`
}

// FreeSlotsInput configures conflict-free slot discovery.
type FreeSlotsInput struct {
	Start         time.Time `json:"start"`
	End           time.Time `json:"end"`
	DurationMins  int       `json:"duration_mins"`
	WorkStartHour int       `json:"work_start_hour"`
	WorkEndHour   int       `json:"work_end_hour"`
	BufferMins    int       `json:"buffer_mins"`
	Timezone      string    `json:"timezone"`
	MaxSlots      int       `json:"max_slots"`
}

// FreeSlot is a conflict-free time window within working hours.
type FreeSlot struct {
	StartAt      time.Time `json:"start_at"`
	EndAt        time.Time `json:"end_at"`
	DurationMins int       `json:"duration_mins"`
}

// Reminder represents a task/reminder item.
type Reminder struct {
	ID          uuid.UUID  `json:"id"`
	WorkspaceID uuid.UUID  `json:"workspace_id"`
	UserID      uuid.UUID  `json:"user_id"`
	SourceID    *uuid.UUID `json:"source_id"`
	ExternalID  string     `json:"external_id"`
	ListName    string     `json:"list_name"`
	Title       string     `json:"title"`
	Notes       string     `json:"notes"`
	DueAt       *time.Time `json:"due_at"`
	Priority    int        `json:"priority"`
	Completed   bool       `json:"completed"`
	CompletedAt *time.Time `json:"completed_at"`
	CreatedAt   time.Time  `json:"created_at"`
	UpdatedAt   time.Time  `json:"updated_at"`
}

// ReminderFilter filters reminders returned by ListReminders.
type ReminderFilter struct {
	Completed *bool
	ListName  string
	DueBefore *time.Time
	Query     string
	Limit     int
}

// CreateReminderInput defines fields for creating a reminder.
type CreateReminderInput struct {
	SourceID   *uuid.UUID `json:"source_id,omitempty"`
	ExternalID string     `json:"external_id,omitempty"`
	ListName   string     `json:"list_name,omitempty"`
	Title      string     `json:"title"`
	Notes      string     `json:"notes,omitempty"`
	DueAt      *time.Time `json:"due_at,omitempty"`
	Priority   int        `json:"priority,omitempty"`
	Completed  bool       `json:"completed,omitempty"`
}

// UpdateReminderInput defines partial updates to a reminder.
type UpdateReminderInput struct {
	ListName  *string    `json:"list_name,omitempty"`
	Title     *string    `json:"title,omitempty"`
	Notes     *string    `json:"notes,omitempty"`
	DueAt     *time.Time `json:"due_at,omitempty"`
	ClearDue  bool       `json:"clear_due,omitempty"`
	Priority  *int       `json:"priority,omitempty"`
	Completed *bool      `json:"completed,omitempty"`
}

// Proposal represents an approval-gated calendar or reminder mutation proposed by a persona.
type Proposal struct {
	ID                uuid.UUID       `json:"id"`
	WorkspaceID       uuid.UUID       `json:"workspace_id"`
	UserID            uuid.UUID       `json:"user_id"`
	SessionID         *uuid.UUID      `json:"session_id"`
	PersonaID         *uuid.UUID      `json:"persona_id"`
	Kind              string          `json:"kind"`
	Payload           json.RawMessage `json:"payload"`
	Reason            string          `json:"reason"`
	Status            string          `json:"status"`
	AppliedEventID    *uuid.UUID      `json:"applied_event_id"`
	AppliedReminderID *uuid.UUID      `json:"applied_reminder_id"`
	CreatedAt         time.Time       `json:"created_at"`
	DecidedAt         *time.Time      `json:"decided_at"`
}

// CreateProposalInput submits a pending proposal for user approval.
type CreateProposalInput struct {
	SessionID *uuid.UUID      `json:"session_id,omitempty"`
	PersonaID *uuid.UUID      `json:"persona_id,omitempty"`
	Kind      string          `json:"kind"`
	Payload   json.RawMessage `json:"payload"`
	Reason    string          `json:"reason,omitempty"`
}

// ApproveProposalResult returns the approved proposal along with the created or
// updated event/reminder record when applicable.
type ApproveProposalResult struct {
	Proposal Proposal  `json:"proposal"`
	Event    *Event    `json:"event,omitempty"`
	Reminder *Reminder `json:"reminder,omitempty"`
}

// FocusState captures the user's current macOS/Vesper Focus mode state.
type FocusState struct {
	WorkspaceID           uuid.UUID `json:"workspace_id"`
	UserID                uuid.UUID `json:"user_id"`
	Mode                  string    `json:"mode"`
	Active                bool      `json:"active"`
	SuppressNotifications bool      `json:"suppress_notifications"`
	UpdatedAt             time.Time `json:"updated_at"`
}

// SetFocusStateInput updates the user's Focus state.
type SetFocusStateInput struct {
	Mode                  string `json:"mode"`
	Active                bool   `json:"active"`
	SuppressNotifications bool   `json:"suppress_notifications"`
}

// SyncResult reports counts from a CalDAV sync.
type SyncResult struct {
	SourceID          uuid.UUID `json:"source_id"`
	EventsUpserted    int       `json:"events_upserted"`
	RemindersUpserted int       `json:"reminders_upserted"`
	SyncedAt          time.Time `json:"synced_at"`
}

// EventKitEventInput is one event pushed from the macOS EventKit bridge.
type EventKitEventInput struct {
	ExternalID     string     `json:"external_id"`
	CalendarName   string     `json:"calendar_name,omitempty"`
	CalendarColor  string     `json:"calendar_color,omitempty"`
	Title          string     `json:"title"`
	Notes          string     `json:"notes,omitempty"`
	Location       string     `json:"location,omitempty"`
	LocationTitle  string     `json:"location_title,omitempty"`
	LocationLat    *float64   `json:"location_lat,omitempty"`
	LocationLng    *float64   `json:"location_lng,omitempty"`
	URL            string     `json:"url,omitempty"`
	StartAt        time.Time  `json:"start_at"`
	EndAt          time.Time  `json:"end_at"`
	AllDay         bool       `json:"all_day,omitempty"`
	Timezone       string     `json:"timezone,omitempty"`
	Status         string     `json:"status,omitempty"`
	Attendees      []Attendee `json:"attendees,omitempty"`
	RecurrenceRule string     `json:"recurrence_rule,omitempty"`
}

// EventKitReminderInput is one reminder pushed from the macOS EventKit bridge.
type EventKitReminderInput struct {
	ExternalID  string     `json:"external_id"`
	ListName    string     `json:"list_name,omitempty"`
	Title       string     `json:"title"`
	Notes       string     `json:"notes,omitempty"`
	DueAt       *time.Time `json:"due_at,omitempty"`
	Priority    int        `json:"priority,omitempty"`
	Completed   bool       `json:"completed,omitempty"`
	CompletedAt *time.Time `json:"completed_at,omitempty"`
}

// EventKitSyncInput is the batch payload sent by the macOS EventKit bridge.
type EventKitSyncInput struct {
	SourceName            string                  `json:"source_name,omitempty"`
	WindowStart           *time.Time              `json:"window_start,omitempty"`
	WindowEnd             *time.Time              `json:"window_end,omitempty"`
	Events                []EventKitEventInput    `json:"events"`
	Reminders             []EventKitReminderInput `json:"reminders"`
	PruneMissingReminders bool                    `json:"prune_missing_reminders,omitempty"`
	ApprovedSince         *time.Time              `json:"approved_since,omitempty"`
}

// EventKitSyncResult reports EventKit ingestion counts plus approved proposals
// waiting to be written back to Apple Calendar / Reminders.
type EventKitSyncResult struct {
	SourceID          uuid.UUID  `json:"source_id"`
	EventsUpserted    int        `json:"events_upserted"`
	EventsDeleted     int        `json:"events_deleted"`
	RemindersUpserted int        `json:"reminders_upserted"`
	RemindersDeleted  int        `json:"reminders_deleted"`
	ApprovedProposals []Proposal `json:"approved_proposals"`
	SyncedAt          time.Time  `json:"synced_at"`
}

// DailyBriefingResult summarizes a day's schedule, reminders, proposals, and Focus state.
type DailyBriefingResult struct {
	Date                  string     `json:"date"`
	Events                []Event    `json:"events"`
	OverdueReminders      []Reminder `json:"overdue_reminders"`
	DueTodayReminders     []Reminder `json:"due_today_reminders"`
	PendingProposalsCount int        `json:"pending_proposals_count"`
	Focus                 FocusState `json:"focus"`
}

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
		_, _ = s.Pool.Exec(ctx, `UPDATE calendar_sources SET last_error = $2, updated_at = now() WHERE id = $1`, sourceID, err.Error())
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
		_, _ = s.Pool.Exec(ctx, `UPDATE calendar_sources SET last_error = $2, updated_at = now() WHERE id = $1`, sourceID, err.Error())
		return zero, err
	}

	tx, err := s.Pool.Begin(ctx)
	if err != nil {
		return zero, err
	}
	defer tx.Rollback(ctx)

	eventsUpserted := 0
	for _, ev := range parsed.Events {
		if ev.ExternalID == "" || ev.StartAt.IsZero() {
			continue
		}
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

	remindersUpserted := 0
	for _, td := range parsed.Todos {
		if td.ExternalID == "" {
			continue
		}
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
		RemindersUpserted: remindersUpserted,
		SyncedAt:          syncedAt,
	}, nil
}

// --- EventKit Batch Ingestion ---

// IngestEventKitSync performs an idempotent batch sync from the macOS EventKit
// bridge: ensures/reuses an 'eventkit' source, upserts events and reminders,
// prunes stale external IDs within the synced window, and returns approved
// proposals waiting to be written back to EventKit.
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

	eventsUpserted := 0
	seenEventExtIDs := make([]string, 0, len(in.Events))
	for _, ev := range in.Events {
		extID := strings.TrimSpace(ev.ExternalID)
		if extID == "" {
			continue
		}
		seenEventExtIDs = append(seenEventExtIDs, extID)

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
				  AND end_at >= $4 AND start_at <= $5`,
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
				  AND NOT (external_id = ANY($6))`,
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
				  AND external_id <> ''`, ws, user, sourceID)
			if err != nil {
				return zero, err
			}
			remindersDeleted = int(tag.RowsAffected())
		} else {
			tag, err := tx.Exec(ctx, `
				DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND NOT (external_id = ANY($4))`, ws, user, sourceID, seenReminderExtIDs)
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

	// Collect approved proposals awaiting EventKit writeback.
	approvedProposals, err := queryApprovedProposalsForWriteback(ctx, tx, ws, user, in.ApprovedSince)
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
		ApprovedProposals: approvedProposals,
		SyncedAt:          syncedAt,
	}, nil
}

func queryApprovedProposalsForWriteback(ctx context.Context, q pgx.Tx, ws, user uuid.UUID, since *time.Time) ([]Proposal, error) {
	var (
		rows pgx.Rows
		err  error
	)
	if since != nil {
		rows, err = q.Query(ctx, `
			SELECT id, workspace_id, user_id, session_id, persona_id, kind, payload_json,
			       reason, status, applied_event_id, applied_reminder_id, created_at, decided_at
			FROM calendar_proposals
			WHERE workspace_id = $1 AND user_id = $2 AND status = 'approved'
			  AND decided_at >= $3
			ORDER BY decided_at ASC
			LIMIT 100`, ws, user, since.UTC())
	} else {
		rows, err = q.Query(ctx, `
			SELECT p.id, p.workspace_id, p.user_id, p.session_id, p.persona_id, p.kind, p.payload_json,
			       p.reason, p.status, p.applied_event_id, p.applied_reminder_id, p.created_at, p.decided_at
			FROM calendar_proposals p
			LEFT JOIN calendar_events e ON e.id = p.applied_event_id
			LEFT JOIN reminders r ON r.id = p.applied_reminder_id
			WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.status = 'approved'
			  AND (
			    (p.applied_event_id IS NOT NULL AND (e.id IS NULL OR e.external_id = ''))
			    OR (p.applied_reminder_id IS NOT NULL AND (r.id IS NULL OR r.external_id = ''))
			    OR (p.applied_event_id IS NULL AND p.applied_reminder_id IS NULL)
			  )
			ORDER BY p.decided_at ASC
			LIMIT 100`, ws, user)
	}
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
	return s.createEventQ(ctx, s.Pool, ws, user, in)
}

func (s *Service) createEventQ(ctx context.Context, q queryRower, ws, user uuid.UUID, in CreateEventInput) (Event, error) {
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
	return scanEvent(row)
}

// UpdateEvent applies partial updates to an existing calendar event.
func (s *Service) UpdateEvent(ctx context.Context, ws, user, id uuid.UUID, in UpdateEventInput) (Event, error) {
	return s.updateEventQ(ctx, s.Pool, ws, user, id, in)
}

func (s *Service) updateEventQ(ctx context.Context, q queryRower, ws, user, id uuid.UUID, in UpdateEventInput) (Event, error) {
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
	return scanEvent(row)
}

// DeleteEvent removes a calendar event.
func (s *Service) DeleteEvent(ctx context.Context, ws, user, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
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
	return s.createReminderQ(ctx, s.Pool, ws, user, in)
}

func (s *Service) createReminderQ(ctx context.Context, q queryRower, ws, user uuid.UUID, in CreateReminderInput) (Reminder, error) {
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
	return scanReminder(row)
}

// UpdateReminder applies partial updates to a reminder.
func (s *Service) UpdateReminder(ctx context.Context, ws, user, id uuid.UUID, in UpdateReminderInput) (Reminder, error) {
	var zero Reminder
	cur, err := scanReminder(s.Pool.QueryRow(ctx, `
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

	row := s.Pool.QueryRow(ctx, `
		UPDATE reminders
		SET list_name = $4, title = $5, notes = $6, due_at = $7,
		    priority = $8, completed = $9, completed_at = $10, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, source_id, external_id, list_name,
		          title, notes, due_at, priority, completed, completed_at, created_at, updated_at`,
		id, ws, user, cur.ListName, cur.Title, cur.Notes, cur.DueAt,
		cur.Priority, cur.Completed, cur.CompletedAt,
	)
	return scanReminder(row)
}

// CompleteReminder marks a reminder completed or incomplete.
func (s *Service) CompleteReminder(ctx context.Context, ws, user, id uuid.UUID, completed bool) (Reminder, error) {
	return s.completeReminderQ(ctx, s.Pool, ws, user, id, completed)
}

func (s *Service) completeReminderQ(ctx context.Context, q queryRower, ws, user, id uuid.UUID, completed bool) (Reminder, error) {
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
	r, err := scanReminder(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Reminder{}, apperr.ErrNotFound
	}
	return r, err
}

// DeleteReminder deletes a reminder.
func (s *Service) DeleteReminder(ctx context.Context, ws, user, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM reminders
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`, id, ws, user)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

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
