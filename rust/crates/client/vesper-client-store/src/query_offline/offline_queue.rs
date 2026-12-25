//! Durable SQLite-backed `OfflineActionQueue` (`OqOfflineQueue`) and action
//! coalescing/retry/status state machine for all 10 `OfflineQueuedAction` kinds.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};

/// Prefix identifying offline-created entities before they receive a server ID.
pub const OQ_LOCAL_ID_PREFIX: &str = "local-";

/// Error surfaced by `OqOfflineQueue` operations.
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum OqQueueError {
    Io(String),
    Sqlite(String),
    InvalidPayload(String),
}

impl std::fmt::Display for OqQueueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "offline queue I/O error: {msg}"),
            Self::Sqlite(msg) => write!(f, "offline queue SQLite error: {msg}"),
            Self::InvalidPayload(msg) => write!(f, "offline queue invalid payload: {msg}"),
        }
    }
}

impl std::error::Error for OqQueueError {}

impl From<std::io::Error> for OqQueueError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<rusqlite::Error> for OqQueueError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err.to_string())
    }
}

/// Logical grouping of queued offline actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum OqActionCategory {
    Capture,
    Chat,
    Calendar,
    Places,
}

impl OqActionCategory {
    fn as_str(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Chat => "chat",
            Self::Calendar => "calendar",
            Self::Places => "places",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "capture" => Self::Capture,
            "chat" => Self::Chat,
            "calendar" => Self::Calendar,
            "places" => Self::Places,
            _ => Self::Capture,
        }
    }
}

/// All 10 supported offline action kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum OqActionKind {
    QuickCapture,
    ChatDraft,
    CreateCalendarEvent,
    UpdateCalendarEvent,
    DeleteCalendarEvent,
    CreateCalendarReminder,
    UpdateCalendarReminder,
    DeleteCalendarReminder,
    UpsertSavedPlace,
    DeleteSavedPlace,
}

impl OqActionKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::QuickCapture => "quick_capture",
            Self::ChatDraft => "chat_draft",
            Self::CreateCalendarEvent => "create_calendar_event",
            Self::UpdateCalendarEvent => "update_calendar_event",
            Self::DeleteCalendarEvent => "delete_calendar_event",
            Self::CreateCalendarReminder => "create_calendar_reminder",
            Self::UpdateCalendarReminder => "update_calendar_reminder",
            Self::DeleteCalendarReminder => "delete_calendar_reminder",
            Self::UpsertSavedPlace => "upsert_saved_place",
            Self::DeleteSavedPlace => "delete_saved_place",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "quick_capture" => Some(Self::QuickCapture),
            "chat_draft" => Some(Self::ChatDraft),
            "create_calendar_event" => Some(Self::CreateCalendarEvent),
            "update_calendar_event" => Some(Self::UpdateCalendarEvent),
            "delete_calendar_event" => Some(Self::DeleteCalendarEvent),
            "create_calendar_reminder" => Some(Self::CreateCalendarReminder),
            "update_calendar_reminder" => Some(Self::UpdateCalendarReminder),
            "delete_calendar_reminder" => Some(Self::DeleteCalendarReminder),
            "upsert_saved_place" => Some(Self::UpsertSavedPlace),
            "delete_saved_place" => Some(Self::DeleteSavedPlace),
            _ => None,
        }
    }
}

/// Persistence/replay status of a queued offline action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum OqActionStatus {
    Pending,
    Flushing,
    Failed,
}

impl OqActionStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Flushing => "flushing",
            Self::Failed => "failed",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "flushing" => Self::Flushing,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }
}

/// Replay error disposition during flush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OqFlushDecision {
    /// Transient connectivity/server error: stop flushing and keep item queued.
    RetryLater,
    /// Permanent 4xx/validation error: drop item so subsequent actions can flush.
    DropPermanent,
}

/// One durable queued action stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OqActionRecord {
    pub id: String,
    pub kind: OqActionKind,
    pub category: OqActionCategory,
    /// Target entity ID (`chatId`, `eventId`, `reminderId`, `placeId`, or server `id` on upsert).
    pub target_id: Option<String>,
    /// Offline local ID (`local-...`) for unsynced creates/upserts.
    pub local_id: Option<String>,
    /// Display title/label for update/delete actions.
    pub label: Option<String>,
    /// Text body for `QuickCapture` or `ChatDraft`.
    pub text: Option<String>,
    /// JSON-serialized request body for calendar event/reminder/place actions.
    pub payload_json: Option<String>,
    /// Creation timestamp in milliseconds since Unix epoch.
    pub created_at_ms: i64,
    pub retry_count: u32,
    pub status: OqActionStatus,
    pub last_error: Option<String>,
}

/// Returns `true` when `id` carries the offline local-ID prefix (`local-`).
#[uniffi::export]
pub fn oq_is_local_id(id: String) -> bool {
    id.starts_with(OQ_LOCAL_ID_PREFIX)
}

/// Returns `true` when an HTTP status code represents a transient failure that
/// should be queued for offline replay (`>= 500` or `429`).
#[uniffi::export]
pub fn oq_should_queue_http_status(status: u16) -> bool {
    status >= 500 || status == 429
}

/// Classifies an HTTP status code encountered while flushing the offline queue.
#[uniffi::export]
pub fn oq_classify_http_flush_error(status: u16) -> OqFlushDecision {
    if status >= 500 || status == 429 {
        OqFlushDecision::RetryLater
    } else {
        OqFlushDecision::DropPermanent
    }
}

/// Human-readable label for a queued action kind.
#[uniffi::export]
pub fn oq_action_kind_label(record: OqActionRecord) -> String {
    match record.kind {
        OqActionKind::QuickCapture => "Quick Capture".to_string(),
        OqActionKind::ChatDraft => "Chat Draft".to_string(),
        OqActionKind::CreateCalendarEvent => "New Event".to_string(),
        OqActionKind::UpdateCalendarEvent => "Update Event".to_string(),
        OqActionKind::DeleteCalendarEvent => "Delete Event".to_string(),
        OqActionKind::CreateCalendarReminder => "New Reminder".to_string(),
        OqActionKind::UpdateCalendarReminder => "Update Reminder".to_string(),
        OqActionKind::DeleteCalendarReminder => "Delete Reminder".to_string(),
        OqActionKind::UpsertSavedPlace => {
            let has_payload_id = record
                .payload_json
                .as_deref()
                .and_then(|s| parse_object(s).ok())
                .and_then(|obj| obj.get("id").and_then(Value::as_str).map(|v| !v.is_empty()))
                .unwrap_or(false);
            if !has_payload_id || record.local_id.is_some() {
                "New Saved Place".to_string()
            } else {
                "Update Saved Place".to_string()
            }
        }
        OqActionKind::DeleteSavedPlace => "Delete Saved Place".to_string(),
    }
}

/// SF Symbol name for a queued action kind.
#[uniffi::export]
pub fn oq_action_system_image(kind: OqActionKind) -> String {
    match kind {
        OqActionKind::QuickCapture => "plus.square.on.square",
        OqActionKind::ChatDraft => "bubble.left",
        OqActionKind::CreateCalendarEvent => "calendar.badge.plus",
        OqActionKind::UpdateCalendarEvent => "calendar.badge.clock",
        OqActionKind::DeleteCalendarEvent => "calendar.badge.minus",
        OqActionKind::CreateCalendarReminder => "checklist",
        OqActionKind::UpdateCalendarReminder => "checkmark.circle",
        OqActionKind::DeleteCalendarReminder => "trash",
        OqActionKind::UpsertSavedPlace => "mappin.and.ellipse",
        OqActionKind::DeleteSavedPlace => "mappin.slash",
    }
    .to_string()
}

/// Concise 80-character summary string for UI display.
#[uniffi::export]
pub fn oq_action_summary(record: OqActionRecord) -> String {
    let payload_obj = record
        .payload_json
        .as_deref()
        .and_then(|s| parse_object(s).ok());
    match record.kind {
        OqActionKind::QuickCapture | OqActionKind::ChatDraft => {
            truncate_trimmed(record.text.as_deref().unwrap_or(""), 80)
        }
        OqActionKind::CreateCalendarEvent => {
            let t = payload_str(payload_obj.as_ref(), "title").unwrap_or("");
            let trimmed = t.trim();
            if trimmed.is_empty() {
                "Untitled event".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::UpdateCalendarEvent => {
            let t = payload_str(payload_obj.as_ref(), "title")
                .or(record.label.as_deref())
                .unwrap_or("");
            let trimmed = t.trim();
            if trimmed.is_empty() {
                "Calendar event edit".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::DeleteCalendarEvent => {
            let trimmed = record.label.as_deref().unwrap_or("").trim();
            if trimmed.is_empty() {
                "Calendar event".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::CreateCalendarReminder => {
            let t = payload_str(payload_obj.as_ref(), "title").unwrap_or("");
            let trimmed = t.trim();
            if trimmed.is_empty() {
                "Untitled reminder".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::UpdateCalendarReminder => {
            let t = payload_str(payload_obj.as_ref(), "title")
                .or(record.label.as_deref())
                .unwrap_or("");
            let trimmed = t.trim();
            if let Some(completed) = payload_obj
                .as_ref()
                .and_then(|o| o.get("completed"))
                .and_then(Value::as_bool)
            {
                let prefix = if completed { "Complete: " } else { "Reopen: " };
                let subject = if trimmed.is_empty() {
                    "Reminder"
                } else {
                    trimmed
                };
                return take_chars(&format!("{prefix}{subject}"), 80);
            }
            if trimmed.is_empty() {
                "Reminder edit".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::DeleteCalendarReminder => {
            let trimmed = record.label.as_deref().unwrap_or("").trim();
            if trimmed.is_empty() {
                "Reminder".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::UpsertSavedPlace => {
            let l = payload_str(payload_obj.as_ref(), "label").unwrap_or("");
            let trimmed = l.trim();
            if trimmed.is_empty() {
                "Saved place".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
        OqActionKind::DeleteSavedPlace => {
            let trimmed = record.label.as_deref().unwrap_or("").trim();
            if trimmed.is_empty() {
                "Saved place".to_string()
            } else {
                take_chars(trimmed, 80)
            }
        }
    }
}

const QUEUE_SCHEMA_SQL: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
CREATE TABLE IF NOT EXISTS offline_actions (
    seq            INTEGER PRIMARY KEY AUTOINCREMENT,
    id             TEXT NOT NULL UNIQUE,
    kind           TEXT NOT NULL,
    category       TEXT NOT NULL,
    target_id      TEXT,
    local_id       TEXT,
    label          TEXT,
    text           TEXT,
    payload_json   TEXT,
    created_at_ms  INTEGER NOT NULL,
    retry_count    INTEGER NOT NULL DEFAULT 0,
    status         TEXT NOT NULL DEFAULT 'pending',
    last_error     TEXT
);
CREATE INDEX IF NOT EXISTS idx_offline_actions_kind_target
    ON offline_actions(kind, target_id);
CREATE INDEX IF NOT EXISTS idx_offline_actions_kind_local
    ON offline_actions(kind, local_id);
";

/// Durable SQLite-backed offline mutation queue.
#[derive(uniffi::Object)]
pub struct OqOfflineQueue {
    conn: Mutex<Connection>,
}

#[uniffi::export]
impl OqOfflineQueue {
    /// Opens (or creates) a durable SQLite offline queue at `path`.
    ///
    /// - `":memory:"` opens an in-memory SQLite database.
    /// - A legacy `.json` path maps transparently to a sibling `.sqlite` file.
    /// - A directory path opens `<dir>/offline-queue.sqlite`.
    #[uniffi::constructor]
    pub fn open(path: String) -> Result<Arc<Self>, OqQueueError> {
        let conn = if path == ":memory:" {
            Connection::open_in_memory()?
        } else {
            let db_path = resolve_db_path(&path);
            if let Some(parent) = db_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            let conn = Connection::open(&db_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&db_path, std::fs::Permissions::from_mode(0o600));
            }
            conn
        };
        conn.execute_batch(QUEUE_SCHEMA_SQL)?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    /// Opens an in-memory SQLite offline queue.
    #[uniffi::constructor]
    pub fn open_in_memory() -> Result<Arc<Self>, OqQueueError> {
        Self::open(":memory:".to_string())
    }

    /// Returns all queued actions in strict FIFO order.
    pub fn list(&self) -> Vec<OqActionRecord> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        list_locked(&conn, None)
    }

    /// Returns the number of queued actions.
    pub fn count(&self) -> u64 {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT COUNT(*) FROM offline_actions;", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap_or(0)
        .max(0) as u64
    }

    /// Returns the oldest queued action without removing it.
    pub fn peek(&self) -> Option<OqActionRecord> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT id, kind, category, target_id, local_id, label, text, payload_json,
                    created_at_ms, retry_count, status, last_error
             FROM offline_actions ORDER BY seq ASC LIMIT 1;",
            [],
            row_to_record,
        )
        .optional()
        .ok()
        .flatten()
    }

    // MARK: - Enqueue (Captures & Chat)

    pub fn enqueue_quick_capture(
        &self,
        id: String,
        text: String,
        now_ms: i64,
    ) -> Result<Option<OqActionRecord>, OqQueueError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let rec = OqActionRecord {
            id,
            kind: OqActionKind::QuickCapture,
            category: OqActionCategory::Capture,
            target_id: None,
            local_id: None,
            label: None,
            text: Some(trimmed.to_string()),
            payload_json: None,
            created_at_ms: now_ms,
            retry_count: 0,
            status: OqActionStatus::Pending,
            last_error: None,
        };
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        insert_record(&conn, &rec)?;
        Ok(Some(rec))
    }

    pub fn enqueue_chat_draft(
        &self,
        id: String,
        chat_id: String,
        body: String,
        now_ms: i64,
    ) -> Result<Option<OqActionRecord>, OqQueueError> {
        let trimmed = body.trim();
        if chat_id.is_empty() || trimmed.is_empty() {
            return Ok(None);
        }
        let rec = OqActionRecord {
            id,
            kind: OqActionKind::ChatDraft,
            category: OqActionCategory::Chat,
            target_id: Some(chat_id),
            local_id: None,
            label: None,
            text: Some(trimmed.to_string()),
            payload_json: None,
            created_at_ms: now_ms,
            retry_count: 0,
            status: OqActionStatus::Pending,
            last_error: None,
        };
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        insert_record(&conn, &rec)?;
        Ok(Some(rec))
    }

    // MARK: - Enqueue (Calendar Events)

    // MARK: - Enqueue (Calendar Reminders)

    // MARK: - Enqueue (Saved Places)

    // MARK: - Queue Management & Replay Helpers

    /// Removes a specific action by UUID string. Returns `true` if removed.
    pub fn remove(&self, id: String) -> Result<bool, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute("DELETE FROM offline_actions WHERE id = ?1;", params![id])?;
        Ok(rows > 0)
    }

    /// Removes and returns the oldest action (FIFO head).
    pub fn pop_front(&self) -> Result<Option<OqActionRecord>, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let head = conn
            .query_row(
                "SELECT id, kind, category, target_id, local_id, label, text, payload_json,
                        created_at_ms, retry_count, status, last_error
                 FROM offline_actions ORDER BY seq ASC LIMIT 1;",
                [],
                row_to_record,
            )
            .optional()?;
        if let Some(ref rec) = head {
            conn.execute(
                "DELETE FROM offline_actions WHERE id = ?1;",
                params![rec.id],
            )?;
        }
        Ok(head)
    }

    /// Remaps all queued references to `local_id` to `server_id` after a create succeeds.
    /// Returns the number of updated rows.
    pub fn rewrite_local_id(
        &self,
        local_id: String,
        server_id: String,
    ) -> Result<u64, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut updated = 0u64;

        // Update target_id for update/delete event, reminder, and delete saved place.
        let target_kinds = [
            OqActionKind::UpdateCalendarEvent.as_str(),
            OqActionKind::DeleteCalendarEvent.as_str(),
            OqActionKind::UpdateCalendarReminder.as_str(),
            OqActionKind::DeleteCalendarReminder.as_str(),
            OqActionKind::DeleteSavedPlace.as_str(),
        ];
        for kind in target_kinds {
            updated += conn.execute(
                "UPDATE offline_actions SET target_id = ?1 WHERE kind = ?2 AND target_id = ?3;",
                params![server_id, kind, local_id],
            )? as u64;
        }

        // Update any queued upsert_saved_place referencing local_id.
        let mut stmt = conn.prepare(
            "SELECT id, payload_json FROM offline_actions
             WHERE kind = ?1 AND (local_id = ?2 OR target_id = ?2);",
        )?;
        let rows: Vec<(String, Option<String>)> = stmt
            .query_map(
                params![OqActionKind::UpsertSavedPlace.as_str(), local_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        for (row_id, payload_opt) in rows {
            let mut obj = parse_object(payload_opt.as_deref().unwrap_or("{}"))?;
            obj.insert("id".to_string(), Value::String(server_id.clone()));
            let new_json = serialize_object(&obj)?;
            updated += conn.execute(
                "UPDATE offline_actions
                 SET local_id = NULL, target_id = ?1, payload_json = ?2
                 WHERE id = ?3;",
                params![server_id, new_json, row_id],
            )? as u64;
        }

        Ok(updated)
    }

    /// Marks an action as currently flushing.
    pub fn mark_flushing(&self, id: String) -> Result<bool, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute(
            "UPDATE offline_actions SET status = 'flushing' WHERE id = ?1;",
            params![id],
        )?;
        Ok(rows > 0)
    }

    /// Records a transient flush failure on `id`, incrementing `retry_count` and
    /// returning status to `failed`.
    pub fn mark_retry(&self, id: String, error_message: String) -> Result<bool, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute(
            "UPDATE offline_actions
             SET retry_count = retry_count + 1, status = 'failed', last_error = ?1
             WHERE id = ?2;",
            params![error_message, id],
        )?;
        Ok(rows > 0)
    }

    /// Clears all queued actions. Returns the number of deleted rows.
    pub fn clear(&self) -> Result<u64, OqQueueError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let rows = conn.execute("DELETE FROM offline_actions;", [])?;
        Ok(rows as u64)
    }
}

/// Wire HTTP request planned by Rust for replaying one queued [`OqActionRecord`].
///
/// Shared by `VesperCore` (`OfflineActionQueue.flush`) and `vesper-app-core`
/// (`OfflineQueueWorker`) so all platforms hit the exact same REST endpoints
/// and JSON payload schemas with zero duplicated dispatch tables.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OqReplayRequest {
    pub action_id: String,
    pub method: String,
    pub path: String,
    pub body_json: Option<String>,
    /// Offline-generated `local-*` ID to rewrite to the server-assigned UUID on success.
    pub local_id: Option<String>,
    /// True when the action is a safe no-op and should be popped without issuing HTTP
    /// (for example, an update/delete whose target still holds an unresolved `local-*` ID
    /// or a blank quick capture).
    pub skip: bool,
}

fn percent_encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

/// Plans the wire HTTP request required to replay `record` against the Vesper API.
#[uniffi::export]
pub fn oq_build_replay_request(record: OqActionRecord) -> OqReplayRequest {
    build_replay_request_ref(&record)
}

pub fn build_replay_request_ref(rec: &OqActionRecord) -> OqReplayRequest {
    const NOTE_TITLE_MAX: usize = 120;
    let skip_req = |id: &str| OqReplayRequest {
        action_id: id.to_string(),
        method: String::new(),
        path: String::new(),
        body_json: None,
        local_id: None,
        skip: true,
    };

    match rec.kind {
        OqActionKind::QuickCapture => {
            let normalized = rec.text.as_deref().unwrap_or("").replace("\r\n", "\n");
            let trimmed = normalized.trim();
            if trimmed.is_empty() {
                return skip_req(&rec.id);
            }
            let (first, rest) = match trimmed.split_once('\n') {
                Some((f, r)) => (f, Some(r.trim())),
                None => (trimmed, None),
            };
            let body = match rest {
                Some(r) => r.to_string(),
                None => {
                    if first.chars().count() > NOTE_TITLE_MAX {
                        trimmed.to_string()
                    } else {
                        String::new()
                    }
                }
            };
            let title: String = first.chars().take(NOTE_TITLE_MAX).collect();
            let payload = serde_json::json!({ "title": title, "body_md": body }).to_string();
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "POST".to_string(),
                path: "/api/v1/knowledge/capture".to_string(),
                body_json: Some(payload),
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::ChatDraft => {
            let Some(chat_id) = rec.target_id.as_deref().filter(|s| !s.is_empty()) else {
                return skip_req(&rec.id);
            };
            let text = rec.text.as_deref().unwrap_or("");
            let payload = serde_json::json!({ "body": text }).to_string();
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "POST".to_string(),
                path: format!(
                    "/api/v1/chats/{}/messages",
                    percent_encode_path_segment(chat_id)
                ),
                body_json: Some(payload),
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::CreateCalendarEvent => OqReplayRequest {
            action_id: rec.id.clone(),
            method: "POST".to_string(),
            path: "/api/v1/calendar/events".to_string(),
            body_json: Some(rec.payload_json.clone().unwrap_or_else(|| "{}".to_string())),
            local_id: rec.local_id.clone(),
            skip: false,
        },
        OqActionKind::UpdateCalendarEvent => {
            let Some(target) = rec
                .target_id
                .as_deref()
                .filter(|s| !s.is_empty() && !s.starts_with(OQ_LOCAL_ID_PREFIX))
            else {
                return skip_req(&rec.id);
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "PATCH".to_string(),
                path: format!(
                    "/api/v1/calendar/events/{}",
                    percent_encode_path_segment(target)
                ),
                body_json: Some(rec.payload_json.clone().unwrap_or_else(|| "{}".to_string())),
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::DeleteCalendarEvent => {
            let Some(target) = rec
                .target_id
                .as_deref()
                .filter(|s| !s.is_empty() && !s.starts_with(OQ_LOCAL_ID_PREFIX))
            else {
                return skip_req(&rec.id);
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "DELETE".to_string(),
                path: format!(
                    "/api/v1/calendar/events/{}",
                    percent_encode_path_segment(target)
                ),
                body_json: None,
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::CreateCalendarReminder => OqReplayRequest {
            action_id: rec.id.clone(),
            method: "POST".to_string(),
            path: "/api/v1/calendar/reminders".to_string(),
            body_json: Some(rec.payload_json.clone().unwrap_or_else(|| "{}".to_string())),
            local_id: rec.local_id.clone(),
            skip: false,
        },
        OqActionKind::UpdateCalendarReminder => {
            let Some(target) = rec
                .target_id
                .as_deref()
                .filter(|s| !s.is_empty() && !s.starts_with(OQ_LOCAL_ID_PREFIX))
            else {
                return skip_req(&rec.id);
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "PATCH".to_string(),
                path: format!(
                    "/api/v1/calendar/reminders/{}",
                    percent_encode_path_segment(target)
                ),
                body_json: Some(rec.payload_json.clone().unwrap_or_else(|| "{}".to_string())),
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::DeleteCalendarReminder => {
            let Some(target) = rec
                .target_id
                .as_deref()
                .filter(|s| !s.is_empty() && !s.starts_with(OQ_LOCAL_ID_PREFIX))
            else {
                return skip_req(&rec.id);
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "DELETE".to_string(),
                path: format!(
                    "/api/v1/calendar/reminders/{}",
                    percent_encode_path_segment(target)
                ),
                body_json: None,
                local_id: None,
                skip: false,
            }
        }
        OqActionKind::UpsertSavedPlace => {
            // Strip any unresolved `local-*` id from the payload JSON before POSTing.
            let raw = rec.payload_json.as_deref().unwrap_or("{}");
            let sanitized = match serde_json::from_str::<Value>(raw) {
                Ok(Value::Object(mut obj)) => {
                    if obj
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.starts_with(OQ_LOCAL_ID_PREFIX))
                    {
                        obj.remove("id");
                    }
                    serde_json::to_string(&obj).unwrap_or_else(|_| raw.to_string())
                }
                _ => raw.to_string(),
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "POST".to_string(),
                path: "/api/v1/calendar/places".to_string(),
                body_json: Some(sanitized),
                local_id: rec.local_id.clone(),
                skip: false,
            }
        }
        OqActionKind::DeleteSavedPlace => {
            let Some(target) = rec
                .target_id
                .as_deref()
                .filter(|s| !s.is_empty() && !s.starts_with(OQ_LOCAL_ID_PREFIX))
            else {
                return skip_req(&rec.id);
            };
            OqReplayRequest {
                action_id: rec.id.clone(),
                method: "DELETE".to_string(),
                path: format!(
                    "/api/v1/calendar/places/{}",
                    percent_encode_path_segment(target)
                ),
                body_json: None,
                local_id: None,
                skip: false,
            }
        }
    }
}

/// Extracts a server-assigned resource `id` from a JSON response body (checking
/// top-level `id`, `event.id`, `reminder.id`, `place.id`, `message.id`).
#[uniffi::export]
pub fn oq_extract_created_id(response_body: Vec<u8>) -> Option<String> {
    extract_created_id_ref(&response_body)
}

pub fn extract_created_id_ref(response_body: &[u8]) -> Option<String> {
    let val: Value = serde_json::from_slice(response_body).ok()?;
    val.get("id")
        .or_else(|| val.get("event").and_then(|o| o.get("id")))
        .or_else(|| val.get("reminder").and_then(|o| o.get("id")))
        .or_else(|| val.get("place").and_then(|o| o.get("id")))
        .or_else(|| val.get("message").and_then(|o| o.get("id")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

// MARK: - Internal SQLite & Merge Helpers

fn resolve_db_path(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_dir() {
        return p.join("offline-queue.sqlite");
    }
    if p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        return p.with_extension("sqlite");
    }
    p.to_path_buf()
}

fn insert_record(conn: &Connection, rec: &OqActionRecord) -> Result<(), OqQueueError> {
    conn.execute(
        "INSERT INTO offline_actions(
            id, kind, category, target_id, local_id, label, text, payload_json,
            created_at_ms, retry_count, status, last_error
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12);",
        params![
            rec.id,
            rec.kind.as_str(),
            rec.category.as_str(),
            rec.target_id,
            rec.local_id,
            rec.label,
            rec.text,
            rec.payload_json,
            rec.created_at_ms,
            rec.retry_count as i64,
            rec.status.as_str(),
            rec.last_error,
        ],
    )?;
    Ok(())
}

fn list_locked(conn: &Connection, category: Option<OqActionCategory>) -> Vec<OqActionRecord> {
    let mut out = Vec::new();
    match category {
        Some(cat) => {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, kind, category, target_id, local_id, label, text, payload_json,
                        created_at_ms, retry_count, status, last_error
                 FROM offline_actions WHERE category = ?1 ORDER BY seq ASC;",
            ) else {
                return out;
            };
            if let Ok(rows) = stmt.query_map(params![cat.as_str()], row_to_record) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
        None => {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, kind, category, target_id, local_id, label, text, payload_json,
                        created_at_ms, retry_count, status, last_error
                 FROM offline_actions ORDER BY seq ASC;",
            ) else {
                return out;
            };
            if let Ok(rows) = stmt.query_map([], row_to_record) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
    }
    out
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<OqActionRecord> {
    let kind_str: String = row.get(1)?;
    let kind = OqActionKind::from_str(&kind_str).unwrap_or(OqActionKind::QuickCapture);
    let cat_str: String = row.get(2)?;
    let status_str: String = row.get(10)?;
    Ok(OqActionRecord {
        id: row.get(0)?,
        kind,
        category: OqActionCategory::from_str(&cat_str),
        target_id: row.get(3)?,
        local_id: row.get(4)?,
        label: row.get(5)?,
        text: row.get(6)?,
        payload_json: row.get(7)?,
        created_at_ms: row.get(8)?,
        retry_count: row.get::<_, i64>(9)?.max(0) as u32,
        status: OqActionStatus::from_str(&status_str),
        last_error: row.get(11)?,
    })
}

fn parse_object(json: &str) -> Result<Map<String, Value>, OqQueueError> {
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(OqQueueError::InvalidPayload(
            "expected JSON object".to_string(),
        )),
        Err(err) => Err(OqQueueError::InvalidPayload(err.to_string())),
    }
}

fn serialize_object(map: &Map<String, Value>) -> Result<String, OqQueueError> {
    serde_json::to_string(&Value::Object(map.clone()))
        .map_err(|e| OqQueueError::InvalidPayload(e.to_string()))
}

fn payload_str<'a>(obj: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    obj?.get(key)?.as_str()
}

fn truncate_trimmed(s: &str, max_chars: usize) -> String {
    take_chars(s.trim(), max_chars)
}

fn take_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_queue_path(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        dir.push(format!(
            "vesper-oq-test-{}-{}-{name}",
            std::process::id(),
            nanos
        ));
        dir.push("offline-queue.json");
        dir
    }

    #[test]
    fn persistence_across_reopen_retry_and_fifo_order() {
        let path = temp_queue_path("persist");
        let path_str = path.to_string_lossy().to_string();

        {
            let q1 = OqOfflineQueue::open(path_str.clone()).unwrap();
            assert!(
                q1.enqueue_quick_capture("qc-1".into(), "  Flight thought  ".into(), 100)
                    .unwrap()
                    .is_some()
            );
            assert!(
                q1.enqueue_chat_draft("cd-1".into(), "chat-42".into(), "Follow up".into(), 200)
                    .unwrap()
                    .is_some()
            );
            assert_eq!(q1.count(), 2);
            assert!(q1.mark_retry("qc-1".into(), "offline".into()).unwrap());
        }

        // Reopen from sibling SQLite file and verify everything persisted.
        let q2 = OqOfflineQueue::open(path_str).unwrap();
        assert_eq!(q2.count(), 2);

        let head = q2.peek().unwrap();
        assert_eq!(head.id, "qc-1");
        assert_eq!(head.text.as_deref(), Some("Flight thought"));
        assert_eq!(head.retry_count, 1);
        assert_eq!(head.status, OqActionStatus::Failed);
        assert_eq!(head.last_error.as_deref(), Some("offline"));

        // Pop front follows FIFO order.
        assert_eq!(q2.pop_front().unwrap().unwrap().id, "qc-1");
        assert_eq!(q2.pop_front().unwrap().unwrap().id, "cd-1");
        assert_eq!(q2.count(), 0);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn http_error_classification() {
        // HTTP error classification.
        assert!(oq_should_queue_http_status(503));
        assert!(oq_should_queue_http_status(429));
        assert!(!oq_should_queue_http_status(400));
        assert_eq!(
            oq_classify_http_flush_error(500),
            OqFlushDecision::RetryLater
        );
        assert_eq!(
            oq_classify_http_flush_error(404),
            OqFlushDecision::DropPermanent
        );
    }

    #[test]
    fn replay_planner_covers_all_action_kinds_and_extracts_ids() {
        let base = |id: &str, kind: OqActionKind| OqActionRecord {
            id: id.into(),
            kind,
            // The replay planner routes on `kind` alone.
            category: OqActionCategory::Capture,
            target_id: None,
            local_id: None,
            label: None,
            text: None,
            payload_json: None,
            created_at_ms: 1_000,
            retry_count: 0,
            status: OqActionStatus::Pending,
            last_error: None,
        };

        // QuickCapture splits first line -> title, remainder -> body_md; blank skips.
        let mut qc = base("a1", OqActionKind::QuickCapture);
        qc.text = Some("Standup notes\n- Ship Wave 3".into());
        let r = oq_build_replay_request(qc);
        assert!(!r.skip);
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/api/v1/knowledge/capture");
        let body = parse_object(r.body_json.as_deref().unwrap()).unwrap();
        assert_eq!(body["title"], "Standup notes");
        assert_eq!(body["body_md"], "- Ship Wave 3");

        let mut blank_qc = base("a1b", OqActionKind::QuickCapture);
        blank_qc.text = Some("   \n\t ".into());
        assert!(oq_build_replay_request(blank_qc).skip);

        // ChatDraft percent-encodes chat_id and sends {"body": ...}.
        let mut cd = base("a2", OqActionKind::ChatDraft);
        cd.target_id = Some("chat/1 2".into());
        cd.text = Some("Ping!".into());
        let r = oq_build_replay_request(cd);
        assert!(!r.skip);
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/api/v1/chats/chat%2F1%202/messages");
        let body = parse_object(r.body_json.as_deref().unwrap()).unwrap();
        assert_eq!(body["body"], "Ping!");

        // CreateCalendarEvent preserves local_id for post-POST rewriting.
        let mut ce = base("a3", OqActionKind::CreateCalendarEvent);
        ce.local_id = Some("local-ev-1".into());
        ce.payload_json = Some(r#"{"title":"Sync"}"#.into());
        let r = oq_build_replay_request(ce);
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/api/v1/calendar/events");
        assert_eq!(r.local_id.as_deref(), Some("local-ev-1"));

        // Update/Delete CalendarEvent skip unresolved local-* IDs and route resolved IDs.
        let mut ue_local = base("a4", OqActionKind::UpdateCalendarEvent);
        ue_local.target_id = Some("local-ev-1".into());
        assert!(oq_build_replay_request(ue_local).skip);

        let mut ue = base("a4b", OqActionKind::UpdateCalendarEvent);
        ue.target_id = Some("srv-ev-9".into());
        ue.payload_json = Some(r#"{"title":"Updated"}"#.into());
        let r = oq_build_replay_request(ue);
        assert_eq!(r.method, "PATCH");
        assert_eq!(r.path, "/api/v1/calendar/events/srv-ev-9");

        let mut de = base("a5", OqActionKind::DeleteCalendarEvent);
        de.target_id = Some("srv-ev-9".into());
        let r = oq_build_replay_request(de);
        assert_eq!(r.method, "DELETE");
        assert_eq!(r.path, "/api/v1/calendar/events/srv-ev-9");
        assert!(r.body_json.is_none());

        // Reminders (create/update/delete).
        let mut cr = base("a6", OqActionKind::CreateCalendarReminder);
        cr.local_id = Some("local-rem-1".into());
        cr.payload_json = Some(r#"{"title":"Milk"}"#.into());
        assert_eq!(
            oq_build_replay_request(cr).path,
            "/api/v1/calendar/reminders"
        );

        let mut ur = base("a7", OqActionKind::UpdateCalendarReminder);
        ur.target_id = Some("srv-rem-1".into());
        ur.payload_json = Some(r#"{"completed":true}"#.into());
        let r = oq_build_replay_request(ur);
        assert_eq!(r.method, "PATCH");
        assert_eq!(r.path, "/api/v1/calendar/reminders/srv-rem-1");

        let mut dr = base("a8", OqActionKind::DeleteCalendarReminder);
        dr.target_id = Some("srv-rem-1".into());
        assert_eq!(oq_build_replay_request(dr).method, "DELETE");

        // UpsertSavedPlace strips unresolved local-* id from payload before POSTing to /api/v1/calendar/places.
        let mut up = base("a9", OqActionKind::UpsertSavedPlace);
        up.local_id = Some("local-place-1".into());
        up.payload_json = Some(r#"{"id":"local-place-1","label":"Cafe"}"#.into());
        let r = oq_build_replay_request(up);
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/api/v1/calendar/places");
        let obj = parse_object(r.body_json.as_deref().unwrap()).unwrap();
        assert!(obj.get("id").is_none());
        assert_eq!(obj["label"], "Cafe");

        let mut dp = base("a10", OqActionKind::DeleteSavedPlace);
        dp.target_id = Some("srv-place-1".into());
        let r = oq_build_replay_request(dp);
        assert_eq!(r.method, "DELETE");
        assert_eq!(r.path, "/api/v1/calendar/places/srv-place-1");

        // ID extraction across all supported response shapes.
        assert_eq!(
            oq_extract_created_id(br#"{"id":"top-1"}"#.to_vec()).as_deref(),
            Some("top-1")
        );
        assert_eq!(
            oq_extract_created_id(br#"{"event":{"id":"ev-1"}}"#.to_vec()).as_deref(),
            Some("ev-1")
        );
        assert_eq!(
            oq_extract_created_id(br#"{"reminder":{"id":"rem-1"}}"#.to_vec()).as_deref(),
            Some("rem-1")
        );
        assert_eq!(
            oq_extract_created_id(br#"{"place":{"id":"pl-1"}}"#.to_vec()).as_deref(),
            Some("pl-1")
        );
        assert_eq!(
            oq_extract_created_id(br#"{"message":{"id":"msg-1"}}"#.to_vec()).as_deref(),
            Some("msg-1")
        );
        assert_eq!(oq_extract_created_id(b"not-json".to_vec()), None);
    }
}
