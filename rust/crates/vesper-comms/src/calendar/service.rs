//! Calendar service type, shared constants, and domain input/output types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::models::{CalendarEvent, CalendarProposal, FocusState, Reminder};

use super::caldav::Attendee;
use super::writeback::Writeback;

pub(crate) const DEFAULT_COLOR: &str = "#6366F1";
pub(crate) const DEFAULT_CALENDAR_NAME: &str = "Calendar";
pub(crate) const DEFAULT_REMINDER_LIST: &str = "Reminders";
pub(crate) const DEFAULT_TIMEZONE: &str = "UTC";
pub(crate) const DEFAULT_EVENT_LIMIT: i64 = 200;
pub(crate) const MAX_EVENT_LIMIT: i64 = 1000;
pub(crate) const DEFAULT_REMINDER_LIMIT: i64 = 200;
pub(crate) const MAX_REMINDER_LIMIT: i64 = 1000;
pub(crate) const DEFAULT_PROPOSAL_LIMIT: i64 = 100;
pub(crate) const MAX_PROPOSAL_LIMIT: i64 = 500;
pub(crate) const DEFAULT_MAX_FREE_SLOTS: usize = 50;
pub(crate) const PASSWORD_PACK_VERSION: u8 = 1;

/// Manages calendar sources, events, reminders, approval-gated proposals,
/// focus state, CalDAV sync, and EventKit bridge ingestion.
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    /// Seals CalDAV passwords; without a key, storing or reading one fails
    /// with `NoSecretsKey`.
    pub secrets: vesper_db::secrets::Service,
    /// Client for CalDAV requests; `None` builds a default
    /// one per request. Redirects are always followed by the CalDAV client
    /// itself so credentials stay scoped to the CalDAV host.
    pub http_client: Option<reqwest::Client>,
}

impl Service {
    pub fn new(pool: PgPool, secrets: vesper_db::secrets::Service) -> Self {
        Self {
            pool,
            secrets,
            http_client: None,
        }
    }
}

/// A configured calendar/reminders source (EventKit or CalDAV).
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub name: String,
    pub caldav_url: String,
    pub username: String,
    pub has_password: bool,
    pub color: String,
    pub enabled: bool,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Configures a new or existing calendar source.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpsertSourceInput {
    pub id: Option<Uuid>,
    pub kind: String,
    pub name: String,
    pub caldav_url: String,
    pub username: String,
    pub password: String,
    pub color: String,
    pub enabled: Option<bool>,
}

fn is_empty_str(s: &str) -> bool {
    s.is_empty()
}

/// A calendar event (a `calendar_events` row with typed attendees).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub source_id: Option<Uuid>,
    pub external_id: String,
    pub calendar_name: String,
    pub calendar_color: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    #[serde(default, skip_serializing_if = "is_empty_str")]
    pub location_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lng: Option<f64>,
    pub url: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub all_day: bool,
    pub timezone: String,
    pub status: String,
    pub attendees: Vec<Attendee>,
    pub recurrence_rule: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Event {
    /// Builds an event from its row; undecodable attendees read as none.
    pub fn from_row(row: CalendarEvent) -> Self {
        let attendees = serde_json::from_value::<Vec<Attendee>>(row.attendees_json)
            .ok()
            .unwrap_or_default();
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            user_id: row.user_id,
            source_id: row.source_id,
            external_id: row.external_id,
            calendar_name: row.calendar_name,
            calendar_color: row.calendar_color,
            title: row.title,
            notes: row.notes,
            location: row.location,
            location_title: row.location_title,
            location_lat: row.location_lat,
            location_lng: row.location_lng,
            url: row.url,
            start_at: row.start_at,
            end_at: row.end_at,
            all_day: row.all_day,
            timezone: row.timezone,
            status: row.status,
            attendees,
            recurrence_rule: row.recurrence_rule,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// Filters events returned by `list_events`.
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub calendar_name: String,
    pub query: String,
    pub limit: i64,
}

/// Fields for creating a calendar event. A missing `start_at` is invalid.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreateEventInput {
    pub source_id: Option<Uuid>,
    pub external_id: String,
    pub calendar_name: String,
    pub calendar_color: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub url: String,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub all_day: bool,
    pub timezone: String,
    pub status: String,
    pub attendees: Vec<Attendee>,
    pub recurrence_rule: String,
}

/// Partial updates to an existing calendar event.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpdateEventInput {
    /// Set when restoring a reviewed time. Reject a stale or newly busy slot.
    pub expected_updated_at: Option<DateTime<Utc>>,
    pub calendar_name: Option<String>,
    pub calendar_color: Option<String>,
    pub title: Option<String>,
    pub notes: Option<String>,
    pub location: Option<String>,
    pub location_title: Option<String>,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub clear_coords: bool,
    pub url: Option<String>,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub all_day: Option<bool>,
    pub timezone: Option<String>,
    pub status: Option<String>,
    pub attendees: Option<Vec<Attendee>>,
    pub recurrence_rule: Option<String>,
}

/// Configures conflict-free slot discovery.
#[derive(Debug, Clone)]
pub struct FreeSlotsInput {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub duration_mins: i64,
    pub work_start_hour: i64,
    pub work_end_hour: i64,
    pub buffer_mins: i64,
    pub timezone: String,
    pub max_slots: usize,
}

/// A conflict-free time window within working hours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FreeSlot {
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub duration_mins: i32,
}

/// Filters reminders returned by `list_reminders`.
#[derive(Debug, Clone, Default)]
pub struct ReminderFilter {
    pub completed: Option<bool>,
    pub list_name: String,
    pub due_before: Option<DateTime<Utc>>,
    pub query: String,
    pub limit: i64,
}

/// Fields for creating a reminder.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CreateReminderInput {
    pub source_id: Option<Uuid>,
    pub external_id: String,
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub due_at: Option<DateTime<Utc>>,
    pub priority: i32,
    pub completed: bool,
}

/// Partial updates to a reminder.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpdateReminderInput {
    pub list_name: Option<String>,
    pub title: Option<String>,
    pub notes: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub clear_due: bool,
    pub priority: Option<i32>,
    pub completed: Option<bool>,
}

/// Submits a pending proposal for user approval.
#[derive(Debug, Clone, Default)]
pub struct CreateProposalInput {
    pub session_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub kind: String,
    /// `None` or `Null` is stored as `{}`.
    pub payload: Option<serde_json::Value>,
    pub reason: String,
}

/// The approved proposal along with the created or updated event/reminder.
#[derive(Debug, Clone)]
pub struct ApproveProposalResult {
    pub proposal: CalendarProposal,
    pub event: Option<Event>,
    pub reminder: Option<Reminder>,
}

/// Updates the user's Focus state.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SetFocusStateInput {
    pub mode: String,
    pub active: bool,
    pub suppress_notifications: bool,
}

/// Counts from a CalDAV sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncResult {
    pub source_id: Uuid,
    pub events_upserted: usize,
    pub events_deleted: usize,
    pub reminders_upserted: usize,
    pub reminders_deleted: usize,
    pub synced_at: DateTime<Utc>,
}

/// One event pushed from the macOS EventKit bridge.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EventKitEventInput {
    pub external_id: String,
    pub calendar_name: String,
    pub calendar_color: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub url: String,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub all_day: bool,
    pub timezone: String,
    pub status: String,
    pub attendees: Vec<Attendee>,
    pub recurrence_rule: String,
    /// Apple's last-modified date, which settles a conflict with a Vesper
    /// change still waiting to reach Apple.
    pub last_modified_at: Option<DateTime<Utc>>,
}

/// One reminder pushed from the macOS EventKit bridge.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EventKitReminderInput {
    pub external_id: String,
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub due_at: Option<DateTime<Utc>>,
    pub priority: i32,
    pub completed: bool,
    pub completed_at: Option<DateTime<Utc>>,
    /// Apple's last-modified date (see [`EventKitEventInput`]).
    pub last_modified_at: Option<DateTime<Utc>>,
}

/// The batch payload sent by the macOS EventKit bridge.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EventKitSyncInput {
    pub source_name: String,
    pub window_start: Option<DateTime<Utc>>,
    pub window_end: Option<DateTime<Utc>>,
    pub events: Vec<EventKitEventInput>,
    pub reminders: Vec<EventKitReminderInput>,
    pub prune_missing_reminders: bool,
}

/// EventKit ingestion counts plus the Vesper changes waiting to be written to
/// Apple Calendar / Reminders.
#[derive(Debug, Clone)]
pub struct EventKitSyncResult {
    pub source_id: Uuid,
    pub events_upserted: usize,
    pub events_deleted: usize,
    pub reminders_upserted: usize,
    pub reminders_deleted: usize,
    pub writebacks: Vec<Writeback>,
    /// Changes Apple refused too often to retry.
    pub writebacks_failed: i64,
    pub synced_at: DateTime<Utc>,
}

/// A day's schedule, reminders, proposals, and Focus state.
#[derive(Debug, Clone)]
pub struct DailyBriefingResult {
    pub date: String,
    pub events: Vec<Event>,
    pub overdue_reminders: Vec<Reminder>,
    pub due_today_reminders: Vec<Reminder>,
    pub pending_proposals_count: i64,
    pub focus: FocusState,
}

pub(crate) fn db_err(err: sqlx::Error) -> vesper_core::error::AppError {
    vesper_core::error::AppError::internal(err)
}

pub(crate) fn clamp_priority(p: i32) -> i32 {
    p.clamp(0, 9)
}

pub(crate) fn normalize_event_status(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        "tentative" => "tentative",
        "cancelled" | "canceled" => "cancelled",
        _ => "confirmed",
    }
}

pub(crate) fn attendees_json(
    attendees: &[Attendee],
) -> Result<serde_json::Value, vesper_core::error::AppError> {
    serde_json::to_value(attendees).map_err(vesper_core::error::AppError::internal)
}
