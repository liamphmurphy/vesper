//! Calendar and Reader/FSRS Retention REST API services (Wave 4b).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;
const CALDAV_SYNC_TIMEOUT_SECS: f64 = 60.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push('%');
            let hi = (byte >> 4) & 0x0F;
            let lo = byte & 0x0F;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

struct QueryBuilder {
    pairs: Vec<String>,
}

impl QueryBuilder {
    fn new() -> Self {
        Self { pairs: Vec::new() }
    }

    fn push_str(&mut self, key: &str, value: &str) {
        self.pairs
            .push(format!("{key}={}", percent_encode_component(value)));
    }

    fn push_opt_str(&mut self, key: &str, value: Option<&str>) {
        if let Some(v) = value
            && !v.is_empty()
        {
            self.push_str(key, v);
        }
    }

    fn push_opt_i64(&mut self, key: &str, value: Option<i64>) {
        if let Some(v) = value {
            self.pairs.push(format!("{key}={v}"));
        }
    }

    fn push_opt_bool(&mut self, key: &str, value: Option<bool>) {
        if let Some(v) = value {
            self.pairs
                .push(format!("{key}={}", if v { "true" } else { "false" }));
        }
    }

    fn finish(self, base: &str) -> String {
        if self.pairs.is_empty() {
            base.to_string()
        } else {
            format!("{base}?{}", self.pairs.join("&"))
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_one_f64() -> f64 {
    1.0
}

fn default_empty_json_object() -> String {
    "{}".to_string()
}

fn default_calendar_name() -> String {
    "Calendar".to_string()
}

fn default_calendar_color() -> String {
    "#6366F1".to_string()
}

fn default_utc() -> String {
    "UTC".to_string()
}

fn default_confirmed() -> String {
    "confirmed".to_string()
}

fn default_reminders_list() -> String {
    "Reminders".to_string()
}

fn default_caldav() -> String {
    "caldav".to_string()
}

fn default_saved() -> String {
    "saved".to_string()
}

fn default_create_event() -> String {
    "create_event".to_string()
}

fn default_pending() -> String {
    "pending".to_string()
}

fn default_pdf() -> String {
    "pdf".to_string()
}

fn default_yellow() -> String {
    "yellow".to_string()
}

fn default_general() -> String {
    "General".to_string()
}

fn default_new() -> String {
    "new".to_string()
}

fn format_timestamp(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".to_string();
    }
    let total = seconds.floor() as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

/// Serializes/deserializes an optional JSON-encoded string directly as its raw JSON value on the wire.
mod opt_json_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
    use serde_json::Value;

    pub fn serialize<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(raw) => {
                let parsed: Value = serde_json::from_str(raw).map_err(serde::ser::Error::custom)?;
                parsed.serialize(serializer)
            }
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<Value>::deserialize(deserializer)?;
        match opt {
            None | Some(Value::Null) => Ok(None),
            Some(v) => serde_json::to_string(&v)
                .map(Some)
                .map_err(de::Error::custom),
        }
    }
}

/// Serializes/deserializes a JSON-encoded object string directly as a JSON value on the wire,
/// defaulting to `"{}"` when `null` or empty.
mod json_object_string {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
    use serde_json::{Map, Value};

    pub fn serialize<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let trimmed = value.trim();
        let parsed = if trimmed.is_empty() {
            Value::Object(Map::new())
        } else {
            serde_json::from_str(trimmed).map_err(serde::ser::Error::custom)?
        };
        parsed.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<Value>::deserialize(deserializer)?;
        match opt {
            None | Some(Value::Null) => Ok("{}".to_string()),
            Some(v) => serde_json::to_string(&v).map_err(de::Error::custom),
        }
    }
}

// MARK: - Calendar & Reminders DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarAttendee {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarSource {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_caldav")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub caldav_url: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub has_password: bool,
    #[serde(default = "default_calendar_color")]
    pub color: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarSourceListResponse {
    #[serde(default)]
    pub sources: Vec<ApiCalendarSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpsertCalendarSourceBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caldav_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarSyncResult {
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub events_upserted: i64,
    #[serde(default)]
    pub reminders_upserted: i64,
    #[serde(default)]
    pub synced_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarEvent {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub external_id: String,
    #[serde(default = "default_calendar_name")]
    pub calendar_name: String,
    #[serde(default = "default_calendar_color")]
    pub calendar_color: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub location_title: String,
    #[serde(default)]
    pub location_lat: Option<f64>,
    #[serde(default)]
    pub location_lng: Option<f64>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub start_at: String,
    #[serde(default)]
    pub end_at: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default = "default_utc")]
    pub timezone: String,
    #[serde(default = "default_confirmed")]
    pub status: String,
    #[serde(default)]
    pub attendees: Vec<ApiCalendarAttendee>,
    #[serde(default)]
    pub recurrence_rule: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarEventListResponse {
    #[serde(default)]
    pub events: Vec<ApiCalendarEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateCalendarEventBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_color: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lng: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub start_at: String,
    pub end_at: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attendees: Option<Vec<ApiCalendarAttendee>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateCalendarEventBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lng: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_coords: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_day: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attendees: Option<Vec<ApiCalendarAttendee>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarReminder {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub external_id: String,
    #[serde(default = "default_reminders_list")]
    pub list_name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateCalendarReminderBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_name: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateCalendarReminderBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_due: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEventKitSyncEventPayload {
    pub external_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_color: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_lng: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub start_at: String,
    pub end_at: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attendees: Option<Vec<ApiCalendarAttendee>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence_rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEventKitSyncReminderPayload {
    pub external_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_name: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<String>,
    #[serde(default)]
    pub priority: i64,
    #[serde(default)]
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEventKitSyncRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_end: Option<String>,
    #[serde(default)]
    pub events: Vec<ApiEventKitSyncEventPayload>,
    #[serde(default)]
    pub reminders: Vec<ApiEventKitSyncReminderPayload>,
    #[serde(default = "default_true")]
    pub prune_missing_reminders: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarWriteback {
    pub id: String,
    pub item_kind: String,
    pub op: String,
    #[serde(default)]
    pub external_id: String,
    pub queued_at: String,
    #[serde(default)]
    pub event: Option<ApiCalendarEvent>,
    #[serde(default)]
    pub reminder: Option<ApiCalendarReminder>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiEventKitSyncResponse {
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub events_upserted: i64,
    #[serde(default)]
    pub events_deleted: i64,
    #[serde(default)]
    pub reminders_upserted: i64,
    #[serde(default)]
    pub reminders_deleted: i64,
    #[serde(default)]
    pub writebacks: Vec<ApiCalendarWriteback>,
    #[serde(default)]
    pub writebacks_failed: i64,
    #[serde(default)]
    pub synced_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarWritebackAck {
    pub id: String,
    pub ok: bool,
    pub queued_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarWritebackAckBody {
    pub results: Vec<ApiCalendarWritebackAck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarWritebackAckResponse {
    #[serde(default)]
    pub applied: i64,
    #[serde(default)]
    pub failed: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSavedPlace {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_saved")]
    pub kind: String,
    #[serde(default)]
    pub location_title: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub lat: f64,
    #[serde(default)]
    pub lng: f64,
    #[serde(default)]
    pub active_from: Option<String>,
    #[serde(default)]
    pub active_to: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpsertSavedPlaceBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    #[serde(default = "default_saved")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub lat: f64,
    pub lng: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarProposal {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default = "default_create_event")]
    pub kind: String,
    #[serde(
        default = "default_empty_json_object",
        rename = "payload",
        with = "json_object_string"
    )]
    pub payload_json: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default = "default_pending")]
    pub status: String,
    #[serde(default)]
    pub applied_event_id: Option<String>,
    #[serde(default)]
    pub applied_reminder_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub decided_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarProposalListResponse {
    #[serde(default)]
    pub proposals: Vec<ApiCalendarProposal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarApproveProposalResponse {
    pub proposal: ApiCalendarProposal,
    #[serde(default)]
    pub event: Option<ApiCalendarEvent>,
    #[serde(default)]
    pub reminder: Option<ApiCalendarReminder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarBatchProposalError {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCalendarBatchApproveProposalsResponse {
    #[serde(default)]
    pub approved: Vec<ApiCalendarApproveProposalResponse>,
    #[serde(default)]
    pub failed: Vec<ApiCalendarBatchProposalError>,
}

#[derive(Serialize)]
struct SyncCaldavSourceBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end: Option<String>,
}

#[derive(Serialize)]
struct CalendarBatchApproveProposalsBody {
    ids: Vec<String>,
}

// MARK: - Calendar Service Functions

/// `GET /api/v1/calendar/sources`
#[uniffi::export]
pub async fn api_calendar_list_sources(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<ApiCalendarSourceListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .get_json("/api/v1/calendar/sources", DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/calendar/sources`
#[uniffi::export]
pub async fn api_calendar_upsert_source(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiUpsertCalendarSourceBody,
) -> Result<ApiCalendarSource, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/sources",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `DELETE /api/v1/calendar/sources/{id}`
#[uniffi::export]
pub async fn api_calendar_delete_source(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/calendar/sources/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/calendar/sources/{id}/sync`
#[uniffi::export]
pub async fn api_calendar_sync_caldav_source(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    start: Option<String>,
    end: Option<String>,
) -> Result<ApiCalendarSyncResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/calendar/sources/{}/sync",
        percent_encode_component(&id)
    );
    if start.is_some() || end.is_some() {
        let body = SyncCaldavSourceBody { start, end };
        client
            .send_json("POST", &path, Some(&body), CALDAV_SYNC_TIMEOUT_SECS)
            .await
    } else {
        client
            .send_json::<(), _>("POST", &path, None, CALDAV_SYNC_TIMEOUT_SECS)
            .await
    }
}

/// `POST /api/v1/calendar/sync/eventkit`
#[uniffi::export]
pub async fn api_calendar_sync_eventkit(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiEventKitSyncRequest,
) -> Result<ApiEventKitSyncResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/sync/eventkit",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/calendar/sync/eventkit/writebacks/ack`
#[uniffi::export]
pub async fn api_calendar_ack_eventkit_writebacks(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCalendarWritebackAckBody,
) -> Result<ApiCalendarWritebackAckResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/sync/eventkit/writebacks/ack",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/calendar/events`
#[uniffi::export]
pub async fn api_calendar_list_events(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    start: Option<String>,
    end: Option<String>,
    calendar_name: Option<String>,
    query: Option<String>,
    limit: Option<i64>,
) -> Result<ApiCalendarEventListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("start", start.as_deref());
    qb.push_opt_str("end", end.as_deref());
    qb.push_opt_str("calendar_name", calendar_name.as_deref());
    qb.push_opt_str("q", query.as_deref());
    qb.push_opt_i64("limit", limit);
    let path = qb.finish("/api/v1/calendar/events");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/calendar/events`
#[uniffi::export]
pub async fn api_calendar_create_event(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateCalendarEventBody,
) -> Result<ApiCalendarEvent, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/events",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PATCH /api/v1/calendar/events/{id}`
#[uniffi::export]
pub async fn api_calendar_update_event(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateCalendarEventBody,
) -> Result<ApiCalendarEvent, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/calendar/events/{}", percent_encode_component(&id));
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/calendar/events/{id}`
#[uniffi::export]
pub async fn api_calendar_delete_event(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/calendar/events/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/calendar/reminders`
#[uniffi::export]
pub async fn api_calendar_create_reminder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateCalendarReminderBody,
) -> Result<ApiCalendarReminder, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/reminders",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PATCH /api/v1/calendar/reminders/{id}`
#[uniffi::export]
pub async fn api_calendar_update_reminder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateCalendarReminderBody,
) -> Result<ApiCalendarReminder, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/calendar/reminders/{}",
        percent_encode_component(&id)
    );
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/calendar/reminders/{id}`
#[uniffi::export]
pub async fn api_calendar_delete_reminder(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/calendar/reminders/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/calendar/places`
#[uniffi::export]
pub async fn api_calendar_upsert_place(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiUpsertSavedPlaceBody,
) -> Result<ApiSavedPlace, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/calendar/places",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `DELETE /api/v1/calendar/places/{id}`
#[uniffi::export]
pub async fn api_calendar_delete_place(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/calendar/places/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/calendar/proposals`
#[uniffi::export]
pub async fn api_calendar_list_proposals(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: Option<String>,
    limit: Option<i64>,
    session_id: Option<String>,
) -> Result<ApiCalendarProposalListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("status", status.as_deref());
    qb.push_opt_i64("limit", limit);
    qb.push_opt_str("session_id", session_id.as_deref());
    let path = qb.finish("/api/v1/calendar/proposals");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/calendar/proposals/approve-batch`
#[uniffi::export]
pub async fn api_calendar_approve_proposals_batch(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    ids: Vec<String>,
) -> Result<ApiCalendarBatchApproveProposalsResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = CalendarBatchApproveProposalsBody { ids };
    client
        .send_json(
            "POST",
            "/api/v1/calendar/proposals/approve-batch",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `POST /api/v1/calendar/proposals/{id}/approve`
#[uniffi::export]
pub async fn api_calendar_approve_proposal(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiCalendarApproveProposalResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/calendar/proposals/{}/approve",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/calendar/proposals/{id}/reject`
#[uniffi::export]
pub async fn api_calendar_reject_proposal(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiCalendarProposal, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/calendar/proposals/{}/reject",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

// MARK: - Deep Reader DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderAnnotation {
    pub id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub user_id: String,
    #[serde(default = "default_pdf")]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "default_yellow")]
    pub color: String,
    #[serde(
        default = "default_empty_json_object",
        rename = "locator",
        with = "json_object_string"
    )]
    pub locator_json: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderAnnotationListResponse {
    #[serde(default)]
    pub annotations: Vec<ApiReaderAnnotation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateReaderAnnotationBody {
    pub source_kind: String,
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub note: String,
    #[serde(default = "default_yellow")]
    pub color: String,
    #[serde(
        default = "default_empty_json_object",
        rename = "locator",
        with = "json_object_string"
    )]
    pub locator_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateReaderAnnotationBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(
        default,
        rename = "locator",
        skip_serializing_if = "Option::is_none",
        with = "opt_json_string"
    )]
    pub locator_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderProgress {
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(
        default = "default_empty_json_object",
        rename = "position",
        with = "json_object_string"
    )]
    pub position_json: String,
    #[serde(default)]
    pub percent: f64,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpsertReaderProgressBody {
    pub source_kind: String,
    pub source_id: String,
    #[serde(
        default = "default_empty_json_object",
        rename = "position",
        with = "json_object_string"
    )]
    pub position_json: String,
    pub percent: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderArticleView {
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub site: Option<String>,
    #[serde(default)]
    pub markdown: String,
    #[serde(default)]
    pub word_count: i64,
    #[serde(default)]
    pub reading_minutes: i64,
    #[serde(default)]
    pub offline_fallback: bool,
    #[serde(default)]
    pub cached: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderTranscriptLine {
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub dur: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiReaderTranscriptView {
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub length_seconds: i64,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub auto_generated: bool,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub lines: Vec<ApiReaderTranscriptLine>,
}

// MARK: - FSRS-5 Active Retention DTOs

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionCard {
    pub id: String,
    #[serde(default = "default_general")]
    pub deck: String,
    #[serde(default)]
    pub front: String,
    #[serde(default)]
    pub back: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default)]
    pub annotation_id: Option<String>,
    #[serde(default)]
    pub course_id: Option<String>,
    #[serde(default)]
    pub lesson_key: Option<String>,
    #[serde(default = "default_new")]
    pub state: String,
    #[serde(default)]
    pub stability: f64,
    #[serde(default)]
    pub difficulty: f64,
    #[serde(default)]
    pub elapsed_days: f64,
    #[serde(default)]
    pub scheduled_days: f64,
    #[serde(default)]
    pub reps: i64,
    #[serde(default)]
    pub lapses: i64,
    #[serde(default)]
    pub due_at: String,
    #[serde(default)]
    pub last_review_at: Option<String>,
    #[serde(default)]
    pub suspended: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionCardListResponse {
    #[serde(default)]
    pub cards: Vec<ApiRetentionCard>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateRetentionCardBody {
    #[serde(default = "default_general")]
    pub deck: String,
    pub front: String,
    pub back: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub course_id: Option<String>,
    #[serde(default)]
    pub lesson_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateRetentionCardBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspended: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionIntervalPreviews {
    #[serde(default)]
    pub again: String,
    #[serde(default)]
    pub hard: String,
    #[serde(default)]
    pub good: String,
    #[serde(default)]
    pub easy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionDeckSummary {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub due: i64,
    #[serde(default)]
    pub new_count: i64,
    #[serde(default)]
    pub review_count: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionStats {
    #[serde(default)]
    pub total_cards: i64,
    #[serde(default)]
    pub due_now: i64,
    #[serde(default)]
    pub new_count: i64,
    #[serde(default)]
    pub learning_count: i64,
    #[serde(default)]
    pub review_count: i64,
    #[serde(default)]
    pub reviewed_today: i64,
    #[serde(default)]
    pub streak_days: i64,
    #[serde(default)]
    pub avg_retrievability: f64,
    #[serde(default)]
    pub decks: Vec<ApiRetentionDeckSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionQueueItem {
    pub card: ApiRetentionCard,
    #[serde(default = "default_one_f64")]
    pub retrievability: f64,
    #[serde(default)]
    pub previews: ApiRetentionIntervalPreviews,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionQueueResponse {
    #[serde(default)]
    pub due: Vec<ApiRetentionQueueItem>,
    #[serde(default)]
    pub stats: ApiRetentionStats,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionReviewResult {
    pub card: ApiRetentionCard,
    #[serde(default)]
    pub next_interval: String,
    #[serde(default)]
    pub previews: ApiRetentionIntervalPreviews,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiRetentionSeedCourseResult {
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub skipped: i64,
    #[serde(default)]
    pub deck: String,
    #[serde(default)]
    pub cards: Vec<ApiRetentionCard>,
}

#[derive(Serialize)]
struct ReviewRetentionCardBody {
    rating: i64,
    duration_ms: i64,
}

#[derive(Serialize)]
struct CreateCardFromAnnotationBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    front: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    back: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deck: Option<String>,
}

// MARK: - Reader Service Functions

/// `GET /api/v1/reader/annotations`
#[uniffi::export]
pub async fn api_reader_list_annotations(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    source_kind: Option<String>,
    source_id: Option<String>,
    query: Option<String>,
    limit: Option<i64>,
) -> Result<ApiReaderAnnotationListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("source_kind", source_kind.as_deref());
    qb.push_opt_str("source_id", source_id.as_deref());
    qb.push_opt_str("q", query.as_deref());
    qb.push_opt_i64("limit", limit);
    let path = qb.finish("/api/v1/reader/annotations");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/reader/annotations`
#[uniffi::export]
pub async fn api_reader_create_annotation(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateReaderAnnotationBody,
) -> Result<ApiReaderAnnotation, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/reader/annotations",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PATCH /api/v1/reader/annotations/{id}`
#[uniffi::export]
pub async fn api_reader_update_annotation(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateReaderAnnotationBody,
) -> Result<ApiReaderAnnotation, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/reader/annotations/{}",
        percent_encode_component(&id)
    );
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/reader/annotations/{id}`
#[uniffi::export]
pub async fn api_reader_delete_annotation(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/reader/annotations/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/reader/progress`
#[uniffi::export]
pub async fn api_reader_get_progress(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    source_kind: String,
    source_id: String,
) -> Result<ApiReaderProgress, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_str("source_kind", &source_kind);
    qb.push_str("source_id", &source_id);
    let path = qb.finish("/api/v1/reader/progress");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `PUT /api/v1/reader/progress`
#[uniffi::export]
pub async fn api_reader_upsert_progress(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiUpsertReaderProgressBody,
) -> Result<ApiReaderProgress, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "PUT",
            "/api/v1/reader/progress",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `GET /api/v1/reader/article`
#[uniffi::export]
pub async fn api_reader_get_article(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    item_id: Option<String>,
    url: Option<String>,
) -> Result<ApiReaderArticleView, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("item_id", item_id.as_deref());
    qb.push_opt_str("url", url.as_deref());
    let path = qb.finish("/api/v1/reader/article");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `GET /api/v1/reader/transcript`
#[uniffi::export]
pub async fn api_reader_get_transcript(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    item_id: Option<String>,
    url: Option<String>,
    lang: Option<String>,
) -> Result<ApiReaderTranscriptView, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("item_id", item_id.as_deref());
    qb.push_opt_str("url", url.as_deref());
    qb.push_opt_str("lang", lang.as_deref());
    let path = qb.finish("/api/v1/reader/transcript");
    let mut view: ApiReaderTranscriptView = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    for line in &mut view.lines {
        if line.timestamp.is_empty() {
            line.timestamp = format_timestamp(line.start);
        }
    }
    Ok(view)
}

// MARK: - Retention Service Functions

/// `GET /api/v1/retention/cards`
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub async fn api_retention_list_cards(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    deck: Option<String>,
    state: Option<String>,
    due_only: Option<bool>,
    include_suspended: Option<bool>,
    query: Option<String>,
    limit: Option<i64>,
) -> Result<ApiRetentionCardListResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("deck", deck.as_deref());
    qb.push_opt_str("state", state.as_deref());
    qb.push_opt_bool("due_only", due_only);
    qb.push_opt_bool("include_suspended", include_suspended);
    qb.push_opt_str("q", query.as_deref());
    qb.push_opt_i64("limit", limit);
    let path = qb.finish("/api/v1/retention/cards");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/retention/cards`
#[uniffi::export]
pub async fn api_retention_create_card(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateRetentionCardBody,
) -> Result<ApiRetentionCard, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/retention/cards",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

/// `PATCH /api/v1/retention/cards/{id}`
#[uniffi::export]
pub async fn api_retention_update_card(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateRetentionCardBody,
) -> Result<ApiRetentionCard, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/retention/cards/{}", percent_encode_component(&id));
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `DELETE /api/v1/retention/cards/{id}`
#[uniffi::export]
pub async fn api_retention_delete_card(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/retention/cards/{}", percent_encode_component(&id));
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `GET /api/v1/retention/queue`
#[uniffi::export]
pub async fn api_retention_get_queue(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    deck: Option<String>,
    limit: Option<i64>,
) -> Result<ApiRetentionQueueResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut qb = QueryBuilder::new();
    qb.push_opt_str("deck", deck.as_deref());
    qb.push_opt_i64("limit", limit);
    let path = qb.finish("/api/v1/retention/queue");
    client.get_json(&path, DEFAULT_TIMEOUT_SECS).await
}

/// `POST /api/v1/retention/cards/{id}/review`
#[uniffi::export]
pub async fn api_retention_review_card(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    rating: i64,
    duration_ms: i64,
) -> Result<ApiRetentionReviewResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/retention/cards/{}/review",
        percent_encode_component(&id)
    );
    let body = ReviewRetentionCardBody {
        rating,
        duration_ms: duration_ms.max(0),
    };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/retention/cards/from-course/{course_id}`
#[uniffi::export]
pub async fn api_retention_seed_cards_from_course(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    course_id: String,
) -> Result<ApiRetentionSeedCourseResult, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/retention/cards/from-course/{}",
        percent_encode_component(&course_id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

/// `POST /api/v1/retention/cards/from-annotation/{annotation_id}`
#[uniffi::export]
pub async fn api_retention_create_card_from_annotation(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    annotation_id: String,
    front: Option<String>,
    back: Option<String>,
    deck: Option<String>,
) -> Result<ApiRetentionCard, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/retention/cards/from-annotation/{}",
        percent_encode_component(&annotation_id)
    );
    let body = CreateCardFromAnnotationBody { front, back, deck };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn new(status_code: u16, body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code,
                    body: body.to_vec(),
                },
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn block_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok".to_string(),
            }),
        }
    }

    #[test]
    fn calendar_sources_crud_and_sync() {
        let fake_list =
            FakeTransport::new(200, br#"{"sources":[{"id":"src-1","name":"Work CalDAV"}]}"#);
        let list =
            block_ready(api_calendar_list_sources(test_config(), fake_list.clone())).expect("ok");
        assert_eq!(list.sources.len(), 1);
        assert_eq!(list.sources[0].kind, "caldav");
        assert_eq!(list.sources[0].color, "#6366F1");
        assert!(list.sources[0].enabled);
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/sources"
        );

        let fake_upsert =
            FakeTransport::new(200, br#"{"id":"src-2","kind":"caldav","name":"Home"}"#);
        let upsert = block_ready(api_calendar_upsert_source(
            test_config(),
            fake_upsert.clone(),
            ApiUpsertCalendarSourceBody {
                id: None,
                kind: "caldav".to_string(),
                name: "Home".to_string(),
                caldav_url: Some("https://cal.example.com".to_string()),
                username: None,
                password: None,
                color: None,
                enabled: Some(true),
            },
        ))
        .expect("ok");
        assert_eq!(upsert.id, "src-2");
        let upsert_req = fake_upsert.captured();
        assert_eq!(upsert_req.method, "POST");
        assert_eq!(
            upsert_req.url,
            "http://127.0.0.1:8080/api/v1/calendar/sources"
        );

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_calendar_delete_source(
            test_config(),
            fake_del.clone(),
            "src/1".to_string(),
        ))
        .expect("ok");
        assert_eq!(fake_del.captured().method, "DELETE");
        assert_eq!(
            fake_del.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/sources/src%2F1"
        );

        let fake_sync = FakeTransport::new(
            200,
            br#"{"source_id":"src-1","events_upserted":4,"reminders_upserted":2,"synced_at":"2026-01-01T00:00:00Z"}"#,
        );
        let sync = block_ready(api_calendar_sync_caldav_source(
            test_config(),
            fake_sync.clone(),
            "src-1".to_string(),
            Some("2026-01-01T00:00:00Z".to_string()),
            None,
        ))
        .expect("ok");
        assert_eq!(sync.events_upserted, 4);
        let sync_req = fake_sync.captured();
        assert_eq!(sync_req.method, "POST");
        assert_eq!(sync_req.timeout_secs, CALDAV_SYNC_TIMEOUT_SECS);
        assert!(sync_req.body.is_some());

        let fake_sync_empty = FakeTransport::new(200, br#"{}"#);
        block_ready(api_calendar_sync_caldav_source(
            test_config(),
            fake_sync_empty.clone(),
            "src-1".to_string(),
            None,
            None,
        ))
        .expect("ok");
        assert!(fake_sync_empty.captured().body.is_none());
    }

    #[test]
    fn calendar_eventkit_sync_and_ack() {
        let fake_sync = FakeTransport::new(
            200,
            br#"{"source_id":"ek-1","events_upserted":3,"writebacks":[{"id":"wb-1","item_kind":"event","op":"upsert","queued_at":"2026-01-01T00:00:00Z"}]}"#,
        );
        let resp = block_ready(api_calendar_sync_eventkit(
            test_config(),
            fake_sync.clone(),
            ApiEventKitSyncRequest {
                source_name: Some("Apple Calendar".to_string()),
                window_start: None,
                window_end: None,
                events: vec![],
                reminders: vec![],
                prune_missing_reminders: true,
            },
        ))
        .expect("ok");
        assert_eq!(resp.source_id, "ek-1");
        assert_eq!(resp.writebacks.len(), 1);
        assert_eq!(
            fake_sync.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/sync/eventkit"
        );

        let fake_ack = FakeTransport::new(200, br#"{"applied":1,"failed":0}"#);
        let ack = block_ready(api_calendar_ack_eventkit_writebacks(
            test_config(),
            fake_ack.clone(),
            ApiCalendarWritebackAckBody {
                results: vec![ApiCalendarWritebackAck {
                    id: "wb-1".to_string(),
                    ok: true,
                    queued_at: "2026-01-01T00:00:00Z".to_string(),
                    external_id: Some("ext-1".to_string()),
                    calendar_name: None,
                    error: None,
                }],
            },
        ))
        .expect("ok");
        assert_eq!(ack.applied, 1);
        assert_eq!(
            fake_ack.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/sync/eventkit/writebacks/ack"
        );
    }

    #[test]
    fn calendar_events_reminders_and_places() {
        let fake_list = FakeTransport::new(200, br#"{"events":[{"id":"ev-1","title":"Standup"}]}"#);
        let evs = block_ready(api_calendar_list_events(
            test_config(),
            fake_list.clone(),
            Some("2026-01-01T00:00:00Z".to_string()),
            Some("2026-01-02T00:00:00Z".to_string()),
            Some("Work & Team".to_string()),
            Some("standup".to_string()),
            Some(25),
        ))
        .expect("ok");
        assert_eq!(evs.events.len(), 1);
        assert_eq!(evs.events[0].calendar_name, "Calendar");
        assert_eq!(evs.events[0].timezone, "UTC");
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/events?start=2026-01-01T00%3A00%3A00Z&end=2026-01-02T00%3A00%3A00Z&calendar_name=Work%20%26%20Team&q=standup&limit=25"
        );

        let fake_create = FakeTransport::new(200, br#"{"id":"ev-2","title":"Lunch"}"#);
        let created = block_ready(api_calendar_create_event(
            test_config(),
            fake_create.clone(),
            ApiCreateCalendarEventBody {
                source_id: None,
                external_id: None,
                calendar_name: None,
                calendar_color: None,
                title: "Lunch".to_string(),
                notes: None,
                location: None,
                location_title: None,
                location_lat: None,
                location_lng: None,
                url: None,
                start_at: "2026-01-01T12:00:00Z".to_string(),
                end_at: "2026-01-01T13:00:00Z".to_string(),
                all_day: false,
                timezone: None,
                status: None,
                attendees: None,
                recurrence_rule: None,
            },
        ))
        .expect("ok");
        assert_eq!(created.id, "ev-2");
        assert_eq!(fake_create.captured().method, "POST");

        let fake_upd = FakeTransport::new(200, br#"{"id":"ev-2","title":"Late Lunch"}"#);
        let updated = block_ready(api_calendar_update_event(
            test_config(),
            fake_upd.clone(),
            "ev-2".to_string(),
            ApiUpdateCalendarEventBody {
                calendar_name: None,
                calendar_color: None,
                title: Some("Late Lunch".to_string()),
                notes: None,
                location: None,
                location_title: None,
                location_lat: None,
                location_lng: None,
                clear_coords: None,
                url: None,
                start_at: None,
                end_at: None,
                all_day: None,
                timezone: None,
                status: None,
                attendees: None,
                recurrence_rule: None,
            },
        ))
        .expect("ok");
        assert_eq!(updated.title, "Late Lunch");
        assert_eq!(fake_upd.captured().method, "PATCH");

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_calendar_delete_event(
            test_config(),
            fake_del.clone(),
            "ev-2".to_string(),
        ))
        .expect("ok");
        assert_eq!(fake_del.captured().method, "DELETE");

        let fake_rem = FakeTransport::new(200, br#"{"id":"rem-1","title":"Buy milk"}"#);
        let rem = block_ready(api_calendar_create_reminder(
            test_config(),
            fake_rem.clone(),
            ApiCreateCalendarReminderBody {
                source_id: None,
                external_id: None,
                list_name: None,
                title: "Buy milk".to_string(),
                notes: None,
                due_at: None,
                priority: 0,
                completed: false,
            },
        ))
        .expect("ok");
        assert_eq!(rem.list_name, "Reminders");

        let fake_rem_upd = FakeTransport::new(200, br#"{"id":"rem-1","completed":true}"#);
        let rem_upd = block_ready(api_calendar_update_reminder(
            test_config(),
            fake_rem_upd.clone(),
            "rem-1".to_string(),
            ApiUpdateCalendarReminderBody {
                list_name: None,
                title: None,
                notes: None,
                due_at: None,
                clear_due: None,
                priority: None,
                completed: Some(true),
            },
        ))
        .expect("ok");
        assert!(rem_upd.completed);
        assert_eq!(fake_rem_upd.captured().method, "PATCH");

        let fake_rem_del = FakeTransport::new(204, b"");
        block_ready(api_calendar_delete_reminder(
            test_config(),
            fake_rem_del.clone(),
            "rem-1".to_string(),
        ))
        .expect("ok");
        assert_eq!(
            fake_rem_del.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/reminders/rem-1"
        );

        let fake_place = FakeTransport::new(
            200,
            br#"{"id":"pl-1","label":"Office","lat":37.77,"lng":-122.42}"#,
        );
        let place = block_ready(api_calendar_upsert_place(
            test_config(),
            fake_place.clone(),
            ApiUpsertSavedPlaceBody {
                id: None,
                label: "Office".to_string(),
                kind: "saved".to_string(),
                location_title: None,
                address: None,
                lat: 37.77,
                lng: -122.42,
                active_from: None,
                active_to: None,
                notes: None,
            },
        ))
        .expect("ok");
        assert_eq!(place.kind, "saved");
        assert_eq!(
            fake_place.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/places"
        );

        let fake_place_del = FakeTransport::new(204, b"");
        block_ready(api_calendar_delete_place(
            test_config(),
            fake_place_del.clone(),
            "pl-1".to_string(),
        ))
        .expect("ok");
        assert_eq!(
            fake_place_del.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/places/pl-1"
        );
    }

    #[test]
    fn calendar_proposals_list_approve_reject_and_batch() {
        let fake_list = FakeTransport::new(
            200,
            br#"{"proposals":[{"id":"p-1","payload":{"title":"Dentist","all_day":false}}]}"#,
        );
        let list = block_ready(api_calendar_list_proposals(
            test_config(),
            fake_list.clone(),
            Some("pending".to_string()),
            Some(50),
            Some("chat-1".to_string()),
        ))
        .expect("ok");
        assert_eq!(list.proposals.len(), 1);
        assert_eq!(list.proposals[0].kind, "create_event");
        assert_eq!(list.proposals[0].status, "pending");
        let payload: serde_json::Value =
            serde_json::from_str(&list.proposals[0].payload_json).expect("payload json");
        assert_eq!(payload["title"], "Dentist");
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/proposals?status=pending&limit=50&session_id=chat-1"
        );

        let fake_approve = FakeTransport::new(
            200,
            br#"{"proposal":{"id":"p-1","status":"approved"},"event":{"id":"ev-9","title":"Dentist"}}"#,
        );
        let approved = block_ready(api_calendar_approve_proposal(
            test_config(),
            fake_approve.clone(),
            "p-1".to_string(),
        ))
        .expect("ok");
        assert_eq!(approved.proposal.status, "approved");
        assert_eq!(approved.event.expect("event").id, "ev-9");
        assert_eq!(
            fake_approve.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/proposals/p-1/approve"
        );

        let fake_reject = FakeTransport::new(200, br#"{"id":"p-1","status":"rejected"}"#);
        let rejected = block_ready(api_calendar_reject_proposal(
            test_config(),
            fake_reject.clone(),
            "p-1".to_string(),
        ))
        .expect("ok");
        assert_eq!(rejected.status, "rejected");
        assert_eq!(rejected.payload_json, "{}");
        assert_eq!(
            fake_reject.captured().url,
            "http://127.0.0.1:8080/api/v1/calendar/proposals/p-1/reject"
        );

        let fake_batch = FakeTransport::new(
            200,
            br#"{"approved":[{"proposal":{"id":"p-1","status":"approved"}}],"failed":[{"id":"p-2","error":"gone"}]}"#,
        );
        let batch = block_ready(api_calendar_approve_proposals_batch(
            test_config(),
            fake_batch.clone(),
            vec!["p-1".to_string(), "p-2".to_string()],
        ))
        .expect("ok");
        assert_eq!(batch.approved.len(), 1);
        assert_eq!(batch.failed.len(), 1);
        let req = fake_batch.captured();
        assert_eq!(req.method, "POST");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/calendar/proposals/approve-batch"
        );
        assert_eq!(
            String::from_utf8(req.body.expect("body")).expect("utf8"),
            r#"{"ids":["p-1","p-2"]}"#
        );
    }

    #[test]
    fn reader_annotations_progress_article_and_transcript() {
        let fake_list = FakeTransport::new(
            200,
            br#"{"annotations":[{"id":"ann-1","quote":"hello","locator":{"page_index":2}}]}"#,
        );
        let anns = block_ready(api_reader_list_annotations(
            test_config(),
            fake_list.clone(),
            Some("pdf".to_string()),
            Some("doc-1".to_string()),
            Some("hel".to_string()),
            Some(200),
        ))
        .expect("ok");
        assert_eq!(anns.annotations.len(), 1);
        assert_eq!(anns.annotations[0].color, "yellow");
        let loc: serde_json::Value =
            serde_json::from_str(&anns.annotations[0].locator_json).expect("locator json");
        assert_eq!(loc["page_index"], 2);
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/reader/annotations?source_kind=pdf&source_id=doc-1&q=hel&limit=200"
        );

        let fake_create = FakeTransport::new(200, br#"{"id":"ann-2","color":"blue"}"#);
        let created = block_ready(api_reader_create_annotation(
            test_config(),
            fake_create.clone(),
            ApiCreateReaderAnnotationBody {
                source_kind: "pdf".to_string(),
                source_id: "doc-1".to_string(),
                source_title: "Paper".to_string(),
                source_url: "".to_string(),
                quote: "key finding".to_string(),
                note: "important".to_string(),
                color: "blue".to_string(),
                locator_json: r#"{"page_index":0}"#.to_string(),
            },
        ))
        .expect("ok");
        assert_eq!(created.id, "ann-2");
        let create_body: serde_json::Value =
            serde_json::from_slice(&fake_create.captured().body.expect("body")).expect("json");
        assert_eq!(create_body["locator"]["page_index"], 0);

        let fake_upd = FakeTransport::new(200, br#"{"id":"ann-2","note":"edited"}"#);
        block_ready(api_reader_update_annotation(
            test_config(),
            fake_upd.clone(),
            "ann-2".to_string(),
            ApiUpdateReaderAnnotationBody {
                quote: None,
                note: Some("edited".to_string()),
                color: None,
                locator_json: None,
            },
        ))
        .expect("ok");
        let upd_body: serde_json::Value =
            serde_json::from_slice(&fake_upd.captured().body.expect("body")).expect("json");
        assert!(upd_body.get("locator").is_none());
        assert_eq!(upd_body["note"], "edited");

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_reader_delete_annotation(
            test_config(),
            fake_del.clone(),
            "ann-2".to_string(),
        ))
        .expect("ok");
        assert_eq!(fake_del.captured().method, "DELETE");

        let fake_prog = FakeTransport::new(
            200,
            br#"{"source_kind":"pdf","source_id":"doc-1","position":{"page":3},"percent":0.42}"#,
        );
        let prog = block_ready(api_reader_get_progress(
            test_config(),
            fake_prog.clone(),
            "pdf".to_string(),
            "doc-1".to_string(),
        ))
        .expect("ok");
        assert!((prog.percent - 0.42).abs() < 1e-6);
        assert_eq!(
            fake_prog.captured().url,
            "http://127.0.0.1:8080/api/v1/reader/progress?source_kind=pdf&source_id=doc-1"
        );

        let fake_upsert_prog = FakeTransport::new(
            200,
            br#"{"source_kind":"pdf","source_id":"doc-1","percent":0.5}"#,
        );
        block_ready(api_reader_upsert_progress(
            test_config(),
            fake_upsert_prog.clone(),
            ApiUpsertReaderProgressBody {
                source_kind: "pdf".to_string(),
                source_id: "doc-1".to_string(),
                position_json: r#"{"page":4}"#.to_string(),
                percent: 0.5,
            },
        ))
        .expect("ok");
        assert_eq!(fake_upsert_prog.captured().method, "PUT");

        let fake_art = FakeTransport::new(
            200,
            br#"{"title":"Article","word_count":500,"reading_minutes":3,"cached":true}"#,
        );
        let art = block_ready(api_reader_get_article(
            test_config(),
            fake_art.clone(),
            Some("it-1".to_string()),
            Some("https://example.com/a?x=1".to_string()),
        ))
        .expect("ok");
        assert_eq!(art.word_count, 500);
        assert_eq!(
            fake_art.captured().url,
            "http://127.0.0.1:8080/api/v1/reader/article?item_id=it-1&url=https%3A%2F%2Fexample.com%2Fa%3Fx%3D1"
        );

        let fake_tr = FakeTransport::new(
            200,
            br#"{"video_id":"abc","lines":[{"start":125.0,"dur":3.0,"text":"hello"},{"start":3661.0,"dur":2.0,"text":"hour","timestamp":""}]}"#,
        );
        let tr = block_ready(api_reader_get_transcript(
            test_config(),
            fake_tr.clone(),
            Some("it-2".to_string()),
            None,
            Some("en".to_string()),
        ))
        .expect("ok");
        assert_eq!(tr.lines.len(), 2);
        assert_eq!(tr.lines[0].timestamp, "2:05");
        assert_eq!(tr.lines[1].timestamp, "1:01:01");
        assert_eq!(
            fake_tr.captured().url,
            "http://127.0.0.1:8080/api/v1/reader/transcript?item_id=it-2&lang=en"
        );
    }

    #[test]
    fn retention_cards_queue_review_and_seeding() {
        let fake_list =
            FakeTransport::new(200, br#"{"cards":[{"id":"c-1","front":"Q","back":"A"}]}"#);
        let list = block_ready(api_retention_list_cards(
            test_config(),
            fake_list.clone(),
            Some("Math".to_string()),
            Some("review".to_string()),
            Some(true),
            Some(false),
            Some("euler".to_string()),
            Some(100),
        ))
        .expect("ok");
        assert_eq!(list.cards.len(), 1);
        assert_eq!(list.cards[0].deck, "General");
        assert_eq!(list.cards[0].state, "new");
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/retention/cards?deck=Math&state=review&due_only=true&include_suspended=false&q=euler&limit=100"
        );

        let fake_create =
            FakeTransport::new(200, br#"{"id":"c-2","deck":"Rust","front":"Q","back":"A"}"#);
        let card = block_ready(api_retention_create_card(
            test_config(),
            fake_create.clone(),
            ApiCreateRetentionCardBody {
                deck: "Rust".to_string(),
                front: "Q".to_string(),
                back: "A".to_string(),
                hint: "".to_string(),
                tags: vec!["ownership".to_string()],
                source_kind: "".to_string(),
                source_id: "".to_string(),
                source_title: "".to_string(),
                annotation_id: None,
                course_id: None,
                lesson_key: "".to_string(),
            },
        ))
        .expect("ok");
        assert_eq!(card.id, "c-2");

        let fake_upd = FakeTransport::new(200, br#"{"id":"c-2","suspended":true}"#);
        let upd = block_ready(api_retention_update_card(
            test_config(),
            fake_upd.clone(),
            "c-2".to_string(),
            ApiUpdateRetentionCardBody {
                deck: None,
                front: None,
                back: None,
                hint: None,
                tags: None,
                suspended: Some(true),
            },
        ))
        .expect("ok");
        assert!(upd.suspended);
        assert_eq!(fake_upd.captured().method, "PATCH");

        let fake_del = FakeTransport::new(204, b"");
        block_ready(api_retention_delete_card(
            test_config(),
            fake_del.clone(),
            "c-2".to_string(),
        ))
        .expect("ok");
        assert_eq!(fake_del.captured().method, "DELETE");

        let fake_queue = FakeTransport::new(
            200,
            br#"{"due":[{"card":{"id":"c-1"}}],"stats":{"total_cards":10,"due_now":1}}"#,
        );
        let queue = block_ready(api_retention_get_queue(
            test_config(),
            fake_queue.clone(),
            Some("Rust".to_string()),
            Some(50),
        ))
        .expect("ok");
        assert_eq!(queue.due.len(), 1);
        assert!((queue.due[0].retrievability - 1.0).abs() < 1e-6);
        assert_eq!(queue.stats.total_cards, 10);
        assert_eq!(
            fake_queue.captured().url,
            "http://127.0.0.1:8080/api/v1/retention/queue?deck=Rust&limit=50"
        );

        let fake_rev = FakeTransport::new(
            200,
            br#"{"card":{"id":"c-1","reps":1},"next_interval":"4d","previews":{"again":"1m","hard":"6m","good":"10m","easy":"4d"}}"#,
        );
        let rev = block_ready(api_retention_review_card(
            test_config(),
            fake_rev.clone(),
            "c-1".to_string(),
            3,
            -50,
        ))
        .expect("ok");
        assert_eq!(rev.next_interval, "4d");
        let rev_req = fake_rev.captured();
        assert_eq!(
            rev_req.url,
            "http://127.0.0.1:8080/api/v1/retention/cards/c-1/review"
        );
        assert_eq!(
            String::from_utf8(rev_req.body.expect("body")).expect("utf8"),
            r#"{"rating":3,"duration_ms":0}"#
        );

        let fake_seed = FakeTransport::new(
            200,
            br#"{"created":5,"skipped":1,"deck":"Systems","cards":[]}"#,
        );
        let seed = block_ready(api_retention_seed_cards_from_course(
            test_config(),
            fake_seed.clone(),
            "course-1".to_string(),
        ))
        .expect("ok");
        assert_eq!(seed.created, 5);
        assert_eq!(
            fake_seed.captured().url,
            "http://127.0.0.1:8080/api/v1/retention/cards/from-course/course-1"
        );

        let fake_from_ann = FakeTransport::new(200, br#"{"id":"c-9","deck":"Notes"}"#);
        let from_ann = block_ready(api_retention_create_card_from_annotation(
            test_config(),
            fake_from_ann.clone(),
            "ann-1".to_string(),
            Some("Front?".to_string()),
            None,
            Some("Notes".to_string()),
        ))
        .expect("ok");
        assert_eq!(from_ann.id, "c-9");
        assert_eq!(
            fake_from_ann.captured().url,
            "http://127.0.0.1:8080/api/v1/retention/cards/from-annotation/ann-1"
        );
    }
}
