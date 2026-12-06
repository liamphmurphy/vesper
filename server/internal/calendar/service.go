package calendar

import (
	"encoding/json"
	"net/http"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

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
	EventsDeleted     int       `json:"events_deleted"`
	RemindersUpserted int       `json:"reminders_upserted"`
	RemindersDeleted  int       `json:"reminders_deleted"`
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
	// LastModifiedAt is Apple's last-modified date, which settles a conflict
	// with a Vesper change still waiting to reach Apple.
	LastModifiedAt *time.Time `json:"last_modified_at,omitempty"`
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
	// LastModifiedAt is Apple's last-modified date (see EventKitEventInput).
	LastModifiedAt *time.Time `json:"last_modified_at,omitempty"`
}

// EventKitSyncInput is the batch payload sent by the macOS EventKit bridge.
type EventKitSyncInput struct {
	SourceName            string                  `json:"source_name,omitempty"`
	WindowStart           *time.Time              `json:"window_start,omitempty"`
	WindowEnd             *time.Time              `json:"window_end,omitempty"`
	Events                []EventKitEventInput    `json:"events"`
	Reminders             []EventKitReminderInput `json:"reminders"`
	PruneMissingReminders bool                    `json:"prune_missing_reminders,omitempty"`
}

// EventKitSyncResult reports EventKit ingestion counts plus the Vesper
// changes waiting to be written to Apple Calendar / Reminders.
type EventKitSyncResult struct {
	SourceID          uuid.UUID   `json:"source_id"`
	EventsUpserted    int         `json:"events_upserted"`
	EventsDeleted     int         `json:"events_deleted"`
	RemindersUpserted int         `json:"reminders_upserted"`
	RemindersDeleted  int         `json:"reminders_deleted"`
	Writebacks        []Writeback `json:"writebacks"`
	// WritebacksFailed counts changes Apple refused too often to retry.
	WritebacksFailed int       `json:"writebacks_failed"`
	SyncedAt         time.Time `json:"synced_at"`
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
