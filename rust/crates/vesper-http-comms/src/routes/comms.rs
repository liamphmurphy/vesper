//! Phase 3b Comms domain HTTP routes (`vesper-comms`).
//!
//! Covers media, mail (client and compose), connectors (+ `CALLBACK_PATH`),
//! calendar, recordings (and the recording co-pilot) and the messaging bridge.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_comms::calendar::{
    self, CreateEventInput, CreateReminderInput, EventFilter, EventKitSyncInput, FreeSlotsInput,
    Service as CalendarService, SetFocusStateInput, UpdateEventInput, UpdateReminderInput,
    UpsertSavedPlaceInput, UpsertSourceInput, WritebackAckInput,
};
use vesper_comms::connectors::{
    self, CreateInput as CreateConnectorInput, KIND_DESKTOP_STDIO, KIND_REMOTE_HTTP,
    KIND_SERVER_STDIO, LaunchSpec, POLICY_ALLOW, ProbeSpecInput, Service as ConnectorsService,
};
use vesper_comms::mail::client::{
    CreateAccountInput, ListMessagesFilter, MessageStatePatch, UpdateAccountInput, provider_presets,
};
use vesper_comms::mail::compose::DraftInput;
use vesper_comms::mail::queries::{count_mail_contacts, count_pending_mail_triage};
use vesper_comms::mail::radar::{CreateFollowupInput, UpdateFollowupInput};
use vesper_comms::mail::service::{RuleInput, Service as MailService, UpsertAccountInput};
use vesper_comms::mail::types::DEFAULT_TRIAGE_POLICY;
use vesper_comms::media::{Capability, ProviderView, ProvidersSnapshot, Service as MediaService};
use vesper_comms::msgbridge::{
    Config as MsgBridgeConfig, InboundMessage, Service as MsgBridgeService,
};
use vesper_comms::recordings::{
    CreateInput as CreateRecordingInput, DEFAULT_MAX_AUDIO_BYTES,
    ListFilter as RecordingListFilter, MatchSpeakersInput, Service as RecordingsService,
    TranscriptSegment, UpdateInput as UpdateRecordingInput, UpsertVoiceprintInput,
};
use vesper_db::models::{Connector, ConnectorProposal, MailAccount, MailRule, MailTriageLog};
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // Media
    ("GET", "/media/providers"),
    ("PUT", "/media/providers/{id}"),
    ("DELETE", "/media/providers/{id}/secret"),
    ("POST", "/media/providers/{id}/check"),
    ("PUT", "/media/defaults/{capability}"),
    // Mail
    ("GET", "/mail/account"),
    ("PUT", "/mail/account"),
    ("DELETE", "/mail/account"),
    ("POST", "/mail/account/test"),
    ("POST", "/mail/contacts/sync"),
    ("GET", "/mail/rules"),
    ("POST", "/mail/rules"),
    ("DELETE", "/mail/rules/{id}"),
    ("GET", "/mail/triage-log"),
    ("POST", "/mail/triage-log/{id}/undo"),
    ("POST", "/mail/triage-log/clear"),
    ("POST", "/mail/triage-log/restore"),
    // Connectors
    ("GET", "/connectors"),
    ("POST", "/connectors"),
    ("POST", "/connectors/probe"),
    ("PATCH", "/connectors/{id}"),
    ("DELETE", "/connectors/{id}"),
    ("POST", "/connectors/{id}/test"),
    ("POST", "/connectors/{id}/authorize"),
    ("GET", "/connectors/{id}/logs"),
    ("POST", "/connectors/{id}/stop"),
    ("POST", "/connectors/{id}/restart"),
    ("GET", "/connectors/{id}/versions"),
    ("POST", "/connectors/{id}/rollback"),
    ("GET", "/chats/{id}/connector-approvals"),
    ("POST", "/connector-approvals/{id}"),
    ("GET", "/chats/{id}/connector-proposals"),
    ("POST", "/connector-proposals/{id}/approve"),
    ("POST", "/connector-proposals/{id}/decline"),
];

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 2 << 20; // 2 MiB
const MAX_EVENTKIT_BODY: usize = 16 << 20; // 16 MiB
const MAX_SEGMENTS_BODY: usize = 8 << 20; // 8 MiB

type Handled = Result<Response, ApiError>;

/// Builds the Comms domain sub-router.
pub fn router() -> Router<AppState> {
    Router::new()
        // --- Media ---
        .route("/api/v1/media/providers", get(list_media_providers))
        .route("/api/v1/media/providers/{id}", put(update_media_provider))
        .route(
            "/api/v1/media/providers/{id}/secret",
            delete(clear_media_provider_secret),
        )
        .route(
            "/api/v1/media/providers/{id}/check",
            post(check_media_provider),
        )
        .route(
            "/api/v1/media/defaults/{capability}",
            put(set_media_default),
        )
        // --- Mail (OpenAPI) ---
        .route(
            "/api/v1/mail/account",
            get(get_mail_account)
                .put(upsert_mail_account)
                .delete(delete_mail_account),
        )
        .route("/api/v1/mail/account/test", post(test_mail_account))
        .route("/api/v1/mail/contacts/sync", post(sync_mail_contacts))
        .route(
            "/api/v1/mail/rules",
            get(list_mail_rules).post(create_mail_rule),
        )
        .route("/api/v1/mail/rules/{id}", delete(delete_mail_rule))
        .route("/api/v1/mail/triage-log", get(list_mail_triage_log))
        .route(
            "/api/v1/mail/triage-log/{id}/undo",
            post(undo_mail_triage_log),
        )
        .route("/api/v1/mail/triage-log/clear", post(clear_mail_triage_log))
        .route(
            "/api/v1/mail/triage-log/restore",
            post(restore_mail_triage_log),
        )
        // --- Mail Client & Compose ---
        .route("/api/v1/mail/providers", get(list_mail_providers))
        .route(
            "/api/v1/mail/accounts",
            get(list_mail_accounts).post(create_mail_account),
        )
        .route(
            "/api/v1/mail/accounts/{id}",
            patch(update_mail_account).delete(delete_mail_account_by_id),
        )
        .route(
            "/api/v1/mail/accounts/{id}/primary",
            post(set_primary_mail_account),
        )
        .route("/api/v1/mail/accounts/{id}/sync", post(sync_mail_account))
        .route("/api/v1/mail/folders", get(list_mail_folders))
        .route("/api/v1/mail/messages", get(list_mail_messages))
        .route("/api/v1/mail/messages/{id}", patch(update_mail_message))
        .route(
            "/api/v1/mail/messages/{folder}/{uid}",
            get(read_mail_thread),
        )
        .route(
            "/api/v1/mail/messages/{folder}/{uid}/attachments/{part}",
            get(download_mail_attachment),
        )
        .route(
            "/api/v1/mail/messages/{folder}/{uid}/attachments/{part}/save",
            post(save_mail_attachment),
        )
        .route(
            "/api/v1/mail/followups",
            get(list_mail_followups).post(create_mail_followup),
        )
        .route("/api/v1/mail/followups/due", get(list_due_mail_followups))
        .route("/api/v1/mail/followups/{id}", patch(update_mail_followup))
        .route(
            "/api/v1/mail/newsletters/digest",
            get(get_mail_newsletter_digest),
        )
        .route("/api/v1/mail/senders", get(list_mail_senders))
        .route("/api/v1/mail/senders/{email}", put(set_mail_sender))
        .route("/api/v1/mail/unsubscribe", post(unsubscribe_mail_sender))
        .route(
            "/api/v1/mail/smtp",
            get(get_mail_smtp).put(update_mail_smtp),
        )
        .route(
            "/api/v1/mail/drafts",
            get(list_mail_drafts).post(create_mail_draft),
        )
        .route(
            "/api/v1/mail/drafts/{id}",
            patch(update_mail_draft).delete(delete_mail_draft),
        )
        .route("/api/v1/mail/drafts/{id}/approve", post(approve_mail_draft))
        .route("/api/v1/mail/drafts/{id}/reject", post(reject_mail_draft))
        // --- Connectors ---
        .route(
            "/api/v1/connectors",
            get(list_connectors).post(create_connector),
        )
        .route("/api/v1/connectors/probe", post(probe_connector))
        .route(
            "/api/v1/connectors/{id}",
            patch(update_connector).delete(delete_connector),
        )
        .route("/api/v1/connectors/{id}/test", post(test_connector))
        .route(
            "/api/v1/connectors/{id}/authorize",
            post(authorize_connector),
        )
        .route("/api/v1/connectors/{id}/logs", get(get_connector_logs))
        .route("/api/v1/connectors/{id}/stop", post(stop_connector))
        .route("/api/v1/connectors/{id}/restart", post(restart_connector))
        .route(
            "/api/v1/connectors/{id}/versions",
            get(list_connector_versions),
        )
        .route("/api/v1/connectors/{id}/rollback", post(rollback_connector))
        .route(connectors::CALLBACK_PATH, get(connector_callback))
        .route(
            "/api/v1/chats/{id}/connector-approvals",
            get(list_connector_approvals),
        )
        .route(
            "/api/v1/connector-approvals/{id}",
            post(decide_connector_approval),
        )
        .route(
            "/api/v1/chats/{id}/connector-proposals",
            get(list_connector_proposals),
        )
        .route(
            "/api/v1/connector-proposals/{id}/approve",
            post(approve_connector_proposal),
        )
        .route(
            "/api/v1/connector-proposals/{id}/decline",
            post(decline_connector_proposal),
        )
        // --- Calendar ---
        .route("/api/v1/calendar/briefing", get(calendar_briefing))
        .route(
            "/api/v1/calendar/sources",
            get(list_calendar_sources).post(upsert_calendar_source),
        )
        .route(
            "/api/v1/calendar/sources/{id}",
            delete(delete_calendar_source),
        )
        .route(
            "/api/v1/calendar/sources/{id}/sync",
            post(sync_calendar_source),
        )
        .route("/api/v1/calendar/sync/eventkit", post(eventkit_sync))
        .route(
            "/api/v1/calendar/sync/eventkit/writebacks/ack",
            post(eventkit_writebacks_ack),
        )
        .route(
            "/api/v1/calendar/events",
            get(list_calendar_events).post(create_calendar_event),
        )
        .route(
            "/api/v1/calendar/events/{id}",
            patch(update_calendar_event).delete(delete_calendar_event),
        )
        .route("/api/v1/calendar/free-slots", get(calendar_free_slots))
        .route(
            "/api/v1/calendar/reminders",
            get(list_calendar_reminders).post(create_calendar_reminder),
        )
        .route(
            "/api/v1/calendar/reminders/{id}",
            patch(update_calendar_reminder).delete(delete_calendar_reminder),
        )
        .route("/api/v1/calendar/proposals", get(list_calendar_proposals))
        .route(
            "/api/v1/calendar/proposals/approve-batch",
            post(approve_calendar_proposals_batch),
        )
        .route(
            "/api/v1/calendar/proposals/{id}/approve",
            post(approve_calendar_proposal),
        )
        .route(
            "/api/v1/calendar/proposals/{id}/reschedule",
            post(reschedule_calendar_proposal),
        )
        .route(
            "/api/v1/calendar/proposals/{id}/reject",
            post(reject_calendar_proposal),
        )
        .route(
            "/api/v1/calendar/focus",
            get(get_calendar_focus).put(set_calendar_focus),
        )
        .route(
            "/api/v1/calendar/places",
            get(list_calendar_places).post(upsert_calendar_place),
        )
        .route(
            "/api/v1/calendar/places/{id}",
            delete(delete_calendar_place),
        )
        // --- Recordings & Copilot ---
        .route(
            "/api/v1/recordings",
            get(list_recordings).post(create_recording),
        )
        .route("/api/v1/recordings/search", get(search_recordings))
        .route(
            "/api/v1/recordings/voiceprints",
            get(list_voiceprints).post(upsert_voiceprint),
        )
        .route(
            "/api/v1/recordings/voiceprints/{id}",
            delete(delete_voiceprint),
        )
        .route(
            "/api/v1/recordings/{id}",
            get(get_recording)
                .patch(update_recording)
                .delete(delete_recording),
        )
        .route(
            "/api/v1/recordings/{id}/audio",
            put(put_recording_audio).get(get_recording_audio),
        )
        .route(
            "/api/v1/recordings/{id}/segments",
            post(append_recording_segments),
        )
        .route(
            "/api/v1/recordings/{id}/export-knowledge",
            post(export_recording_knowledge),
        )
        .route(
            "/api/v1/recordings/{id}/notes",
            patch(upsert_recording_notes),
        )
        .route(
            "/api/v1/recordings/{id}/copilot-context",
            post(recording_copilot_context),
        )
        .route(
            "/api/v1/recordings/{id}/match-speakers",
            post(match_recording_speakers),
        )
        .route(
            "/api/v1/recordings/{id}/extract-commitments",
            post(extract_recording_commitments),
        )
        .route(
            "/api/v1/recordings/{id}/fuse-export",
            post(fuse_export_recording),
        )
        // --- Messaging Bridges ---
        .route(
            "/api/v1/messaging-bridge/config",
            get(get_msgbridge_config).put(update_msgbridge_config),
        )
        .route("/api/v1/messaging-bridge/status", get(get_msgbridge_status))
        .route("/api/v1/messaging-bridge/test", post(test_msgbridge))
        .route(
            "/api/v1/messaging-bridge/triage",
            get(list_msgbridge_triage),
        )
        .route(
            "/api/v1/messaging-bridge/inbound",
            post(handle_msgbridge_inbound),
        )
}

// ===========================================================================
// Shared helpers
// ===========================================================================

fn cal_source_json(s: &calendar::Source) -> Value {
    json!({
        "id": s.id,
        "workspace_id": s.workspace_id,
        "user_id": s.user_id,
        "kind": s.kind,
        "name": s.name,
        "caldav_url": s.caldav_url,
        "username": s.username,
        "has_password": s.has_password,
        "color": s.color,
        "enabled": s.enabled,
        "last_synced_at": s.last_synced_at,
        "last_error": s.last_error,
        "created_at": s.created_at,
        "updated_at": s.updated_at,
    })
}

fn cal_reminder_json(r: &vesper_db::models::Reminder) -> Value {
    json!({
        "id": r.id,
        "workspace_id": r.workspace_id,
        "user_id": r.user_id,
        "source_id": r.source_id,
        "external_id": r.external_id,
        "list_name": r.list_name,
        "title": r.title,
        "notes": r.notes,
        "due_at": r.due_at,
        "priority": r.priority,
        "completed": r.completed,
        "completed_at": r.completed_at,
        "created_at": r.created_at,
        "updated_at": r.updated_at,
    })
}

fn cal_proposal_json(p: &vesper_db::models::CalendarProposal) -> Value {
    json!({
        "id": p.id,
        "workspace_id": p.workspace_id,
        "user_id": p.user_id,
        "session_id": p.session_id,
        "persona_id": p.persona_id,
        "kind": p.kind,
        "payload_json": p.payload_json,
        "reason": p.reason,
        "status": p.status,
        "applied_event_id": p.applied_event_id,
        "applied_reminder_id": p.applied_reminder_id,
        "created_at": p.created_at,
        "decided_at": p.decided_at,
    })
}

fn cal_approve_proposal_json(r: &calendar::ApproveProposalResult) -> Value {
    json!({
        "proposal": cal_proposal_json(&r.proposal),
        "event": r.event,
        "reminder": r.reminder.as_ref().map(cal_reminder_json),
    })
}

fn cal_focus_json(f: &vesper_db::models::FocusState) -> Value {
    json!({
        "workspace_id": f.workspace_id,
        "user_id": f.user_id,
        "mode": f.mode,
        "active": f.active,
        "suppress_notifications": f.suppress_notifications,
        "updated_at": f.updated_at,
    })
}

fn cal_saved_place_json(p: &vesper_db::models::SavedPlace) -> Value {
    json!({
        "id": p.id,
        "workspace_id": p.workspace_id,
        "user_id": p.user_id,
        "label": p.label,
        "kind": p.kind,
        "location_title": p.location_title,
        "address": p.address,
        "lat": p.lat,
        "lng": p.lng,
        "active_from": p.active_from,
        "active_to": p.active_to,
        "notes": p.notes,
        "created_at": p.created_at,
        "updated_at": p.updated_at,
    })
}

fn cal_writeback_json(w: &calendar::Writeback) -> Value {
    json!({
        "id": w.id,
        "item_kind": w.item_kind,
        "op": w.op,
        "external_id": w.external_id,
        "queued_at": w.queued_at,
        "event": w.event,
        "reminder": w.reminder.as_ref().map(cal_reminder_json),
    })
}

async fn run_local<F, Fut, T>(f: F) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    T: Send + 'static,
{
    // spawn_blocking starts a new task, so carry the request's knowledge
    // viewer (a task-local) across explicitly.
    let viewer = vesper_core::pageview::from();
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(vesper_core::pageview::with(viewer, f())))
    })
    .await
    {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

fn media_service(state: &AppState) -> Result<Arc<MediaService>, ApiError> {
    Ok(Arc::clone(&state.services.media))
}

fn mail_service(state: &AppState) -> Result<Arc<MailService>, ApiError> {
    Ok(state
        .mail
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.services.mail)))
}

pub fn connectors_service(state: &AppState) -> Result<Arc<ConnectorsService>, ApiError> {
    state.services.connectors.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Conflict,
            "connectors service is unavailable for this public URL",
        )
    })
}

fn calendar_service(state: &AppState) -> Result<Arc<CalendarService>, ApiError> {
    Ok(Arc::clone(&state.services.calendar))
}

fn recordings_service(state: &AppState) -> Result<Arc<RecordingsService>, ApiError> {
    Ok(Arc::clone(&state.services.recordings))
}

fn msgbridge_service(state: &AppState) -> Arc<MsgBridgeService> {
    state
        .msg_bridge
        .clone()
        .unwrap_or_else(|| Arc::clone(&state.services.msg_bridge))
}

fn json_no_store<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn read_json<T: for<'de> Deserialize<'de>>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("read body: {e}"),
            "body",
        )
    })?;
    if bytes.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "request body is required",
            "body",
        ));
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

async fn read_optional_json<T: for<'de> Deserialize<'de> + Default>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("read body: {e}"),
            "body",
        )
    })?;
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn parse_uuid_param(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be a valid UUID",
            field,
        )
    })
}

fn parse_bool_query(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

fn parse_int_query(raw: Option<&str>, default: i64) -> i64 {
    raw.and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

/// An RFC3339 instant, or a bare `YYYY-MM-DD` read as midnight in `zone`
/// (an IANA name; blank is the calendar default, UTC).
fn parse_time_param(raw: Option<&str>, zone: &str) -> Result<Option<DateTime<Utc>>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let tz = calendar::parse_timezone(zone)?;
    if let Some((t, _)) = calendar::parse_date_or_time(raw, tz) {
        return Ok(Some(t));
    }
    Err(ApiError::with_field(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::Invalid,
        "must be RFC3339 or YYYY-MM-DD",
        "time",
    ))
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

// ===========================================================================
// 1. Media routes
// ===========================================================================

#[allow(clippy::expect_used)]
fn media_provider_json(v: &ProviderView) -> Value {
    let fields: Vec<Value> = v
        .descriptor
        .fields
        .iter()
        .map(|f| {
            let mut obj = json!({
                "key": f.key,
                "label": f.label,
                "kind": f.kind,
            });
            let map = obj.as_object_mut().expect("object");
            if f.required {
                map.insert("required".to_owned(), json!(true));
            }
            if !f.default.is_empty() {
                map.insert("default".to_owned(), json!(f.default));
            }
            if !f.placeholder.is_empty() {
                map.insert("placeholder".to_owned(), json!(f.placeholder));
            }
            if !f.help.is_empty() {
                map.insert("help".to_owned(), json!(f.help));
            }
            if !f.options.is_empty() {
                let opts: Vec<Value> = f
                    .options
                    .iter()
                    .map(|o| json!({"value": o.value, "label": o.label}))
                    .collect();
                map.insert("options".to_owned(), Value::Array(opts));
            }
            if !f.show_when.is_empty() {
                map.insert("show_when".to_owned(), json!(f.show_when));
            }
            obj
        })
        .collect();

    let mut out = json!({
        "id": v.descriptor.id,
        "label": v.descriptor.label,
        "capabilities": v.descriptor.capabilities,
        "coming_soon": v.descriptor.coming_soon,
        "enabled": v.enabled,
        "available": v.available,
        "fields": fields,
        "settings": v.settings,
        "secrets_set": v.secrets_set,
    });
    let map = out.as_object_mut().expect("object");
    if !v.descriptor.description.is_empty() {
        map.insert("description".to_owned(), json!(v.descriptor.description));
    }
    if !v.unavailable_reason.is_empty() {
        map.insert("unavailable_reason".to_owned(), json!(v.unavailable_reason));
    }
    out
}

fn media_providers_snapshot_json(snap: &ProvidersSnapshot) -> Value {
    let providers: Vec<Value> = snap.providers.iter().map(media_provider_json).collect();
    let defaults: HashMap<String, String> = snap
        .defaults
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.clone()))
        .collect();
    json!({
        "providers": providers,
        "defaults": defaults,
    })
}

async fn list_media_providers(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let snap = media_service(&state)?
        .list_providers(user.workspace_id)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &media_providers_snapshot_json(&snap),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct UpdateMediaProviderBody {
    enabled: Option<bool>,
    settings: Option<HashMap<String, String>>,
    secrets: Option<HashMap<String, String>>,
}

async fn update_media_provider(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: UpdateMediaProviderBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let empty = HashMap::new();
    let view = media_service(&state)?
        .save_provider(
            user.workspace_id,
            &id,
            req.enabled,
            req.settings.as_ref().unwrap_or(&empty),
            req.secrets.as_ref().unwrap_or(&empty),
        )
        .await?;
    Ok(json_response(StatusCode::OK, &media_provider_json(&view)))
}

#[derive(Debug, Default, Deserialize)]
struct ClearMediaSecretQuery {
    field: Option<String>,
}

async fn clear_media_provider_secret(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<ClearMediaSecretQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    media_service(&state)?
        .clear_provider_secret(user.workspace_id, &id, q.field.as_deref().unwrap_or(""))
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn check_media_provider(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let res = media_service(&state)?
        .check_provider(user.workspace_id, &id)
        .await?;
    let mut out = json!({
        "ok": res.ok,
        "message": res.message,
    });
    if let Some(kind) = res.error_kind
        && let Some(map) = out.as_object_mut()
    {
        map.insert("error_kind".to_owned(), json!(kind));
    }
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Debug, Deserialize)]
struct SetMediaDefaultBody {
    provider_id: String,
}

async fn set_media_default(
    State(state): State<AppState>,
    ext: Extensions,
    Path(capability): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SetMediaDefaultBody = read_json(body, MAX_JSON_BODY).await?;
    let cap = match capability.trim().to_ascii_lowercase().as_str() {
        "image" => Some(Capability::Image),
        "music" => Some(Capability::Music),
        "video" => Some(Capability::Video),
        "tts" => Some(Capability::Tts),
        "script" => Some(Capability::Script),
        _ => None,
    }
    .ok_or_else(|| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "unknown media capability",
            "capability",
        )
    })?;
    let svc = media_service(&state)?;
    svc.set_default(user.workspace_id, cap, &req.provider_id)
        .await?;
    let snap = svc.list_providers(user.workspace_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &media_providers_snapshot_json(&snap),
    ))
}

// ===========================================================================
// 2. Mail routes (OpenAPI + client + compose)
// ===========================================================================

async fn mail_account_json(state: &AppState, row: &MailAccount) -> Value {
    let contacts_count = count_mail_contacts(&state.pool, row.id).await.unwrap_or(0);
    let pending_count = count_pending_mail_triage(&state.pool, row.id)
        .await
        .unwrap_or(0);
    json!({
        "id": row.id,
        "enabled": row.enabled,
        "dry_run": row.dry_run,
        "email": row.email,
        "imap_host": row.imap_host,
        "imap_port": row.imap_port,
        "carddav_url": row.carddav_url,
        "default_folder": row.default_folder,
        "allowed_folders": row.allowed_folders,
        "triage_policy": row.triage_policy,
        "pinned_model": row.pinned_model,
        "poll_interval_seconds": row.poll_interval_seconds,
        "contacts_count": contacts_count,
        "pending_triage_count": pending_count,
        "last_error": row.last_error,
        "last_synced_at": row.last_synced_at,
        "last_contacts_synced_at": row.last_contacts_synced_at,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

fn mail_rule_json(row: &MailRule) -> Value {
    json!({
        "id": row.id,
        "priority": row.priority,
        "name": row.name,
        "match_field": row.match_field,
        "match_value": row.match_value,
        "action": row.action,
        "target_folder": row.target_folder,
        "enabled": row.enabled,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
    })
}

fn mail_triage_log_json(row: &MailTriageLog) -> Value {
    json!({
        "id": row.id,
        "imap_uid": row.imap_uid,
        "message_id": row.message_id,
        "from_email": row.from_email,
        "from_name": row.from_name,
        "subject": row.subject,
        "source_folder": row.source_folder,
        "action": row.action,
        "target_folder": row.target_folder,
        "tier": row.tier,
        "reason": row.reason,
        "dry_run": row.dry_run,
        "undone_at": row.undone_at,
        "created_at": row.created_at,
    })
}

async fn get_mail_account(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let row = mail_service(&state)?
        .get_account(user.workspace_id, user.id)
        .await?;
    let Some(acct) = row else {
        return Ok(json_response(
            StatusCode::OK,
            &json!({
                "configured": false,
                "default_triage_policy": DEFAULT_TRIAGE_POLICY,
            }),
        ));
    };
    let acct_json = mail_account_json(&state, &acct).await;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "configured": true,
            "account": acct_json,
            "default_triage_policy": DEFAULT_TRIAGE_POLICY,
        }),
    ))
}

#[derive(Debug, Deserialize)]
struct UpsertMailAccountBody {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    dry_run: bool,
    email: String,
    password: Option<String>,
    imap_host: Option<String>,
    imap_port: Option<i32>,
    carddav_url: Option<String>,
    default_folder: Option<String>,
    allowed_folders: Option<Vec<String>>,
    triage_policy: Option<String>,
    pinned_model: Option<String>,
    poll_interval_seconds: Option<i32>,
}

async fn upsert_mail_account(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: UpsertMailAccountBody = read_json(body, MAX_JSON_BODY).await?;
    let input = UpsertAccountInput {
        enabled: b.enabled,
        dry_run: b.dry_run,
        email: b.email,
        password: b.password.unwrap_or_default(),
        imap_host: b.imap_host.unwrap_or_default(),
        imap_port: b.imap_port.unwrap_or(0),
        carddav_url: b.carddav_url.unwrap_or_default(),
        default_folder: b.default_folder.unwrap_or_default(),
        allowed_folders: b.allowed_folders.unwrap_or_default(),
        triage_policy: b.triage_policy.unwrap_or_default(),
        pinned_model: b.pinned_model.unwrap_or_default(),
        poll_interval_seconds: b.poll_interval_seconds.unwrap_or(0),
    };
    let row = mail_service(&state)?
        .upsert_account(user.workspace_id, user.id, input)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &mail_account_json(&state, &row).await,
    ))
}

async fn delete_mail_account(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    mail_service(&state)?
        .delete_account(user.workspace_id, user.id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test_mail_account(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let res = mail_service(&state)?
        .test_account(user.workspace_id, user.id)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "imap_ok": res.imap_ok,
            "imap_error": res.imap_error,
            "carddav_ok": res.carddav_ok,
            "carddav_error": res.carddav_error,
            "contacts_count": res.contacts_count,
        }),
    ))
}

async fn sync_mail_contacts(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = mail_service(&state)?;
    let acct = svc
        .get_account(user.workspace_id, user.id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found"))?;
    let n = svc.sync_contacts(&acct).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "contacts_count": n }),
    ))
}

async fn list_mail_rules(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = mail_service(&state)?
        .list_rules(user.workspace_id, user.id)
        .await?;
    let rules: Vec<Value> = rows.iter().map(mail_rule_json).collect();
    Ok(json_response(StatusCode::OK, &json!({ "rules": rules })))
}

#[derive(Debug, Deserialize)]
struct CreateMailRuleBody {
    priority: Option<i32>,
    name: Option<String>,
    match_field: String,
    match_value: String,
    action: String,
    target_folder: Option<String>,
    enabled: Option<bool>,
}

async fn create_mail_rule(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: CreateMailRuleBody = read_json(body, MAX_JSON_BODY).await?;
    let row = mail_service(&state)?
        .create_rule(
            user.workspace_id,
            user.id,
            RuleInput {
                priority: b.priority.unwrap_or(0),
                name: b.name.unwrap_or_default(),
                match_field: b.match_field,
                match_value: b.match_value,
                action: b.action,
                target_folder: b.target_folder.unwrap_or_default(),
                enabled: b.enabled.unwrap_or(true),
            },
        )
        .await?;
    Ok(json_response(StatusCode::CREATED, &mail_rule_json(&row)))
}

async fn delete_mail_rule(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rule_id = parse_uuid_param(&id, "id")?;
    mail_service(&state)?
        .delete_rule(user.workspace_id, user.id, rule_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Default, Deserialize)]
struct MailTriageLogQuery {
    id: Option<Uuid>,
    limit: Option<String>,
}

async fn list_mail_triage_log(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<MailTriageLogQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let limit = parse_int_query(q.limit.as_deref(), 50) as i32;
    if let Some(id) = q.id {
        let entry = mail_service(&state)?
            .triage_by_id(user.workspace_id, user.id, id)
            .await?;
        return Ok(json_no_store(
            StatusCode::OK,
            &json!({"entries":entry.iter().map(mail_triage_log_json).collect::<Vec<_>>()}),
        ));
    }
    let rows = mail_service(&state)?
        .list_triage_log(user.workspace_id, user.id, limit)
        .await?;
    let entries: Vec<Value> = rows.iter().map(mail_triage_log_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "entries": entries }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct UndoMailTriageBody {
    #[serde(default)]
    pin_sender: bool,
}

async fn undo_mail_triage_log(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let log_id = parse_uuid_param(&id, "id")?;
    let b: UndoMailTriageBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let row = mail_service(&state)?
        .undo_triage_log(user.workspace_id, user.id, log_id, b.pin_sender)
        .await?;
    Ok(json_response(StatusCode::OK, &mail_triage_log_json(&row)))
}

#[derive(Debug, Default, Deserialize)]
struct ClearMailTriageBody {
    ids: Option<Vec<Uuid>>,
}

async fn clear_mail_triage_log(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: ClearMailTriageBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let explicit = b.ids.is_some();
    let ids = b.ids.unwrap_or_default();
    let cleared = mail_service(&state)?
        .clear_triage_log(user.workspace_id, user.id, &ids, explicit)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "cleared_count": cleared.len(),
            "cleared_ids": cleared,
        }),
    ))
}

#[derive(Debug, Deserialize)]
struct RestoreMailTriageBody {
    ids: Vec<Uuid>,
}

async fn restore_mail_triage_log(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: RestoreMailTriageBody = read_json(body, MAX_JSON_BODY).await?;
    if b.ids.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "at least one triage log id is required",
            "ids",
        ));
    }
    mail_service(&state)?
        .restore_triage_log(user.workspace_id, user.id, &b.ids)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Mail Client & Compose (non-OpenAPI) ---

async fn list_mail_providers() -> Handled {
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "providers": provider_presets() }),
    ))
}

async fn list_mail_accounts(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let accounts = mail_service(&state)?
        .list_accounts(user.workspace_id, user.id)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "accounts": accounts }),
    ))
}

async fn create_mail_account(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateAccountInput = read_json(body, MAX_JSON_BODY).await?;
    let acct = mail_service(&state)?
        .create_account(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &acct))
}

async fn update_mail_account(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let acct_id = parse_uuid_param(&id, "id")?;
    let input: UpdateAccountInput = read_json(body, MAX_JSON_BODY).await?;
    let acct = mail_service(&state)?
        .update_account(user.workspace_id, user.id, acct_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &acct))
}

async fn delete_mail_account_by_id(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let acct_id = parse_uuid_param(&id, "id")?;
    mail_service(&state)?
        .delete_account_by_id(user.workspace_id, user.id, acct_id)
        .await?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

async fn set_primary_mail_account(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let acct_id = parse_uuid_param(&id, "id")?;
    let acct = mail_service(&state)?
        .set_primary_account(user.workspace_id, user.id, acct_id)
        .await?;
    Ok(json_no_store(StatusCode::OK, &acct))
}

async fn sync_mail_account(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let acct_id = parse_uuid_param(&id, "id")?;
    let res = mail_service(&state)?
        .sync_account(user.workspace_id, user.id, acct_id)
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

#[derive(Debug, Default, Deserialize)]
struct MailFoldersQuery {
    account_id: Option<String>,
}

async fn list_mail_folders(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<MailFoldersQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let account_id = match q
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_uuid_param(raw, "account_id")?),
        None => None,
    };
    let folders = mail_service(&state)?
        .list_folders(user.workspace_id, user.id, account_id)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "folders": folders }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct MailMessagesQuery {
    account_id: Option<String>,
    folder: Option<String>,
    q: Option<String>,
    unread: Option<String>,
    flagged: Option<String>,
    newsletters: Option<String>,
    include_archived: Option<String>,
    screener: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
}

async fn list_mail_messages(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<MailMessagesQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let account_id = match q
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_uuid_param(raw, "account_id")?),
        None => None,
    };
    let filter = ListMessagesFilter {
        account_id,
        folder: q.folder.unwrap_or_default().trim().to_owned(),
        query: q.q.unwrap_or_default().trim().to_owned(),
        unread_only: parse_bool_query(q.unread.as_deref()),
        flagged_only: parse_bool_query(q.flagged.as_deref()),
        newsletters_only: parse_bool_query(q.newsletters.as_deref()),
        include_archived: parse_bool_query(q.include_archived.as_deref()),
        screener_only: parse_bool_query(q.screener.as_deref()),
        limit: parse_int_query(q.limit.as_deref(), 50),
        offset: parse_int_query(q.offset.as_deref(), 0),
    };
    let msgs = mail_service(&state)?
        .list_messages(user.workspace_id, user.id, &filter)
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "messages": msgs })))
}

async fn update_mail_message(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let msg_id = parse_uuid_param(&id, "id")?;
    let patch_body: MessageStatePatch = read_json(body, MAX_JSON_BODY).await?;
    let updated = mail_service(&state)?
        .update_message_state(user.workspace_id, user.id, msg_id, patch_body)
        .await?;
    Ok(json_no_store(StatusCode::OK, &updated))
}

fn parse_mail_uid(raw: &str) -> Result<u32, ApiError> {
    match raw.trim().parse::<u32>() {
        Ok(v) if v > 0 => Ok(v),
        _ => Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be a positive integer UID",
            "uid",
        )),
    }
}

async fn read_mail_thread(
    State(state): State<AppState>,
    ext: Extensions,
    Path((folder, uid)): Path<(String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let uid = parse_mail_uid(&uid)?;
    let thread = mail_service(&state)?
        .read_thread(user.workspace_id, user.id, folder.trim(), uid)
        .await?;
    Ok(json_no_store(StatusCode::OK, &thread))
}

async fn download_mail_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((folder, uid, part)): Path<(String, String, String)>,
) -> Handled {
    let user = acting_user(&ext)?;
    let uid = parse_mail_uid(&uid)?;
    let att = mail_service(&state)?
        .get_attachment(user.workspace_id, user.id, folder.trim(), uid, part.trim())
        .await?;
    let ct = if att.content_type.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        att.content_type
    };
    let safe_name = att.filename.replace(['"', '\r', '\n'], "_");
    let disposition = format!("attachment; filename=\"{safe_name}\"");
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&ct) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&att.data.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    Ok((StatusCode::OK, headers, att.data).into_response())
}

#[derive(Debug, Default, Deserialize)]
struct SaveAttachmentBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    detail: String,
}

async fn save_mail_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    Path((folder, uid, part)): Path<(String, String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let uid = parse_mail_uid(&uid)?;
    let req: SaveAttachmentBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let att = mail_service(&state)?
        .get_attachment(user.workspace_id, user.id, folder.trim(), uid, part.trim())
        .await?;
    let invalid_file =
        |msg: &str| ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, "file");
    // Checks the file, describes it, stores its bytes and
    // records the item.
    let size_bytes = i64::try_from(att.data.len()).unwrap_or(i64::MAX);
    if size_bytes <= 0 {
        return Err(invalid_file("the file is empty"));
    }
    if size_bytes > vesper_runner::runs::attachments::MAX_CHAT_ATTACHMENT_BYTES {
        return Err(invalid_file("files are limited to 25 MB"));
    }
    let head = &att.data[..att.data.len().min(512)];
    let ct =
        vesper_runner::runs::files::file_type(&att.filename, head).map_err(|e| invalid_file(&e))?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(size_bytes), 0)::bigint AS total FROM ( \
           SELECT blob_key, size_bytes FROM chat_attachments WHERE chat_attachments.workspace_id = $1 AND chat_attachments.user_id = $2 AND source = 'generated' \
           UNION \
           SELECT blob_key, size_bytes FROM library_items WHERE library_items.workspace_id = $1 AND library_items.user_id = $2 \
           UNION \
           SELECT i.blob_key, i.size_bytes FROM workflow_step_images i JOIN workflow_runs r ON r.id = i.run_id WHERE r.workspace_id = $1 AND r.user_id = $2 \
         ) stored",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("library storage", e))?;
    if stored + size_bytes > vesper_runner::runs::attachments::MAX_GENERATED_IMAGE_STORAGE_BYTES {
        return Err(invalid_file(
            "your Library is full (1 GB): remove items you no longer need",
        ));
    }
    let title: String = if req.title.trim().is_empty() {
        att.filename.trim().to_owned()
    } else {
        req.title.trim().to_owned()
    }
    .chars()
    .take(vesper_runner::runs::library::MAX_LIBRARY_TITLE_RUNES)
    .collect();
    // The handler always names a detail.
    let detail: String = if req.detail.trim().is_empty() {
        format!("Saved from email ({} #{uid})", folder.trim())
    } else {
        req.detail.trim().to_owned()
    }
    .chars()
    .take(200)
    .collect();
    let blob_key =
        vesper_runner::runs::attachments::chat_attachment_key(user.workspace_id, user.id);
    let data_len = att.data.len() as u64;
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &blob_key,
            std::io::Cursor::new(att.data),
            data_len,
            &ct,
        )
        .await
        .map_err(|e| ApiError::internal("put attachment blob", e))?;
    let row = sqlx::query_as::<_, (Uuid, DateTime<Utc>)>(
        "INSERT INTO library_items \
         (workspace_id, user_id, kind, source, title, detail, filename, content_type, size_bytes, blob_key) \
         VALUES ($1, $2, 'file', 'upload', $3, $4, $5, $6, $7, $8) \
         RETURNING id, created_at",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&title)
    .bind(&detail)
    .bind(&att.filename)
    .bind(&ct)
    .bind(size_bytes)
    .bind(&blob_key)
    .fetch_one(&state.pool)
    .await;
    let row = match row {
        Ok(r) => r,
        Err(e) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &blob_key).await;
            return Err(ApiError::internal("insert library item", e));
        }
    };

    let mut item = json!({
        "id": row.0,
        "kind": "file",
        "source": "upload",
        "title": title,
        "filename": att.filename,
        "content_type": ct,
        "size_bytes": size_bytes,
        "created_at": row.1,
    });
    if !detail.is_empty() {
        item["detail"] = json!(detail);
    }
    Ok(json_no_store(StatusCode::CREATED, &item))
}

#[derive(Debug, Default, Deserialize)]
struct MailFollowupsQuery {
    status: Option<String>,
    kind: Option<String>,
    limit: Option<String>,
}

async fn list_mail_followups(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<MailFollowupsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let items = mail_service(&state)?
        .list_followups(
            user.workspace_id,
            user.id,
            q.status.as_deref().unwrap_or("").trim(),
            q.kind.as_deref().unwrap_or("").trim(),
            parse_int_query(q.limit.as_deref(), 50),
        )
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "followups": items }),
    ))
}

async fn create_mail_followup(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateFollowupInput = read_json(body, MAX_JSON_BODY).await?;
    let item = mail_service(&state)?
        .create_followup(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &item))
}

async fn update_mail_followup(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let followup_id = parse_uuid_param(&id, "id")?;
    let input: UpdateFollowupInput = read_json(body, MAX_JSON_BODY).await?;
    let item = mail_service(&state)?
        .update_followup(user.workspace_id, user.id, followup_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &item))
}

#[derive(Debug, Default, Deserialize)]
struct LimitQuery {
    limit: Option<String>,
}

async fn list_due_mail_followups(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<LimitQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let items = mail_service(&state)?
        .list_due_followups(
            user.workspace_id,
            user.id,
            parse_int_query(q.limit.as_deref(), 50),
        )
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "followups": items }),
    ))
}

async fn get_mail_newsletter_digest(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<LimitQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let digest = mail_service(&state)?
        .get_newsletter_digest(
            user.workspace_id,
            user.id,
            parse_int_query(q.limit.as_deref(), 100),
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &digest))
}

async fn list_mail_senders(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let senders = mail_service(&state)?
        .list_sender_decisions(user.workspace_id, user.id)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "senders": senders }),
    ))
}

#[derive(Debug, Deserialize)]
struct SetSenderDecisionBody {
    decision: String,
    #[serde(default)]
    note: String,
}

async fn set_mail_sender(
    State(state): State<AppState>,
    ext: Extensions,
    Path(email): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: SetSenderDecisionBody = read_json(body, MAX_JSON_BODY).await?;
    let res = mail_service(&state)?
        .set_sender_decision(user.workspace_id, user.id, &email, &b.decision, &b.note)
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct UnsubscribeBody {
    sender_email: String,
    #[serde(default)]
    unsubscribe_url: String,
    #[serde(default)]
    unsubscribe_post: String,
    #[serde(default)]
    dry_run: bool,
}

async fn unsubscribe_mail_sender(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: UnsubscribeBody = read_json(body, MAX_JSON_BODY).await?;
    let res = mail_service(&state)?
        .unsubscribe_sender(
            user.workspace_id,
            user.id,
            &b.sender_email,
            &b.unsubscribe_url,
            &b.unsubscribe_post,
            b.dry_run,
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

async fn get_mail_smtp(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let cfg = mail_service(&state)?
        .get_smtp_config(user.workspace_id, user.id)
        .await?;
    Ok(json_no_store(StatusCode::OK, &cfg))
}

#[derive(Debug, Deserialize)]
struct UpdateSmtpBody {
    smtp_host: String,
    smtp_port: i32,
}

async fn update_mail_smtp(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: UpdateSmtpBody = read_json(body, MAX_JSON_BODY).await?;
    let cfg = mail_service(&state)?
        .update_smtp_config(user.workspace_id, user.id, &b.smtp_host, b.smtp_port)
        .await?;
    Ok(json_no_store(StatusCode::OK, &cfg))
}

#[derive(Debug, Default, Deserialize)]
struct MailDraftsQuery {
    status: Option<String>,
    limit: Option<String>,
}

async fn list_mail_drafts(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<MailDraftsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let drafts = mail_service(&state)?
        .list_drafts(
            user.workspace_id,
            user.id,
            q.status.as_deref().unwrap_or("").trim(),
            parse_int_query(q.limit.as_deref(), 50),
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "drafts": drafts })))
}

async fn create_mail_draft(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: DraftInput = read_json(body, MAX_JSON_BODY).await?;
    let draft = mail_service(&state)?
        .create_draft(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &draft))
}

async fn update_mail_draft(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let draft_id = parse_uuid_param(&id, "id")?;
    let input: DraftInput = read_json(body, MAX_JSON_BODY).await?;
    let draft = mail_service(&state)?
        .update_draft(user.workspace_id, user.id, draft_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &draft))
}

async fn delete_mail_draft(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let draft_id = parse_uuid_param(&id, "id")?;
    mail_service(&state)?
        .delete_draft(user.workspace_id, user.id, draft_id)
        .await?;
    let mut resp = StatusCode::NO_CONTENT.into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Deserialize)]
struct ApproveDraftBody {
    mode: String,
}

async fn approve_mail_draft(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let draft_id = parse_uuid_param(&id, "id")?;
    let b: ApproveDraftBody = read_json(body, MAX_JSON_BODY).await?;
    let draft = mail_service(&state)?
        .approve_draft(user.workspace_id, user.id, draft_id, &b.mode)
        .await?;
    Ok(json_no_store(StatusCode::OK, &draft))
}

#[derive(Debug, Default, Deserialize)]
struct RejectDraftBody {
    #[serde(default)]
    reason: String,
}

async fn reject_mail_draft(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let draft_id = parse_uuid_param(&id, "id")?;
    let b: RejectDraftBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let draft = mail_service(&state)?
        .reject_draft(user.workspace_id, user.id, draft_id, &b.reason)
        .await?;
    Ok(json_no_store(StatusCode::OK, &draft))
}

// ===========================================================================
// 3. Connectors routes
// ===========================================================================

#[allow(clippy::expect_used)]
async fn connectors_to_json(state: &AppState, rows: &[Connector]) -> Result<Vec<Value>, ApiError> {
    let ids: Vec<Uuid> = rows.iter().map(|c| c.id).collect();
    let access: Vec<(Uuid, Uuid)> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT connector_id, persona_id FROM connector_personas WHERE connector_id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list connector personas", e))?
    };
    let svc_opt = connectors_service(state).ok();

    let mut out = Vec::with_capacity(rows.len());
    for c in rows {
        let tools: Vec<Value> = connectors::tools(c)
            .into_iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "write": t.write,
                    "policy": t.policy,
                })
            })
            .collect();
        let persona_ids: Vec<Uuid> = access
            .iter()
            .filter(|(cid, _)| *cid == c.id)
            .map(|(_, pid)| *pid)
            .collect();
        let (runtime_state, host_online, runtime_host_name) = svc_opt
            .as_ref()
            .map(|svc| svc.runtime_status(c))
            .unwrap_or_else(|| (c.status.clone(), true, c.host_name.clone()));
        let host_name = if !runtime_host_name.is_empty() {
            runtime_host_name
        } else {
            c.host_name.clone()
        };
        let space_ids: Vec<Uuid> = c.space_ids.clone().unwrap_or_default();
        let launch_spec = connectors::parse_launch_spec(c);
        let mut item = json!({
            "id": c.id,
            "name": c.name,
            "slug": c.slug,
            "url": c.url,
            "auth_kind": c.auth_kind,
            "status": c.status,
            "last_error": c.last_error,
            "last_checked_at": c.last_checked_at,
            "tools": tools,
            "persona_ids": persona_ids,
            "revision": c.revision,
            "created_at": c.created_at,
            "kind": c.kind,
            "source_type": c.source_type,
            "launch_spec": launch_spec,
            "space_ids": space_ids,
            "custom_app_id": c.custom_app_id,
            "bundle_version": c.bundle_version,
            "bundle_sha256": c.bundle_sha256,
            "host_device_id": c.host_device_id,
            "host_name": host_name,
            "host_online": host_online,
            "runtime_state": runtime_state,
        });
        let oauth = connectors::oauth_config(c);
        let map = item.as_object_mut().expect("object");
        if !oauth.client_id.is_empty() {
            map.insert("oauth_client_id".to_owned(), json!(oauth.client_id));
        }
        if oauth.has_secret {
            map.insert("has_oauth_client_secret".to_owned(), json!(true));
        }
        if !oauth.scopes.is_empty() {
            map.insert("oauth_scopes".to_owned(), json!(oauth.scopes));
        }
        out.push(item);
    }
    Ok(out)
}

fn preset_to_json(p: &connectors::Preset) -> Value {
    let mut item = json!({
        "id": p.id,
        "name": p.name,
        "url": p.url,
        "auth_kind": p.auth_kind,
        "auth_mode": p.auth_mode,
        "category": p.category,
        "description": p.description,
        "oauth_client_required": p.oauth_client_required,
        "default_scopes": p.default_scopes,
    });
    if let Some(map) = item.as_object_mut() {
        if !p.setup_hint.is_empty() {
            map.insert("setup_hint".to_owned(), json!(p.setup_hint));
        }
        if !p.docs_url.is_empty() {
            map.insert("docs_url".to_owned(), json!(p.docs_url));
        }
        if !p.alt_readonly_url.is_empty() {
            map.insert("alt_readonly_url".to_owned(), json!(p.alt_readonly_url));
        }
        if let Some(ref w) = p.suggested_wisp {
            map.insert("suggested_wisp".to_owned(), json!(w));
        }
    }
    item
}

fn oauth_callback_url(state: &AppState) -> String {
    format!(
        "{}{}",
        state.public_url.trim_end_matches('/'),
        connectors::CALLBACK_PATH
    )
}

async fn list_connectors(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = connectors_service(&state)?
        .list_connectors(user.workspace_id, user.id)
        .await?;
    let items = connectors_to_json(&state, &rows).await?;
    let presets: Vec<Value> = connectors::presets().iter().map(preset_to_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "connectors": items,
            "presets": presets,
            "oauth_callback_url": oauth_callback_url(&state),
        }),
    ))
}

#[derive(Debug, Deserialize)]
struct CreateConnectorBody {
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    auth_kind: String,
    token: Option<String>,
    proposal_id: Option<Uuid>,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<String>,
    oauth_scopes: Option<Vec<String>>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    source_type: Option<String>,
    #[serde(default)]
    launch_spec: Option<LaunchSpec>,
    #[serde(default)]
    space_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    host_device_id: Option<String>,
    #[serde(default)]
    host_name: Option<String>,
}

async fn create_connector(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: CreateConnectorBody = read_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let state_c = state.clone();
    let (c, link) = run_local(move || async move {
        connectors_service(&state_c)?
            .create(
                ws,
                uid,
                CreateConnectorInput {
                    name: b.name,
                    url: b.url,
                    auth: b.auth_kind,
                    token: b.token.unwrap_or_default(),
                    proposal_id: b.proposal_id,
                    client_id: b.oauth_client_id.unwrap_or_default(),
                    client_secret: b.oauth_client_secret.unwrap_or_default(),
                    scopes: b.oauth_scopes.unwrap_or_default(),
                    kind: b
                        .kind
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| KIND_REMOTE_HTTP.to_owned()),
                    source_type: b.source_type.unwrap_or_default(),
                    launch_spec: b.launch_spec,
                    space_ids: b.space_ids,
                    host_device_id: b.host_device_id,
                    host_name: b.host_name,
                    ..CreateConnectorInput::default()
                },
            )
            .await
            .map_err(ApiError::from)
    })
    .await?;
    let mut items = connectors_to_json(&state, &[c]).await?;
    let connector = items.pop().unwrap_or(Value::Null);
    let mut res = json!({ "connector": connector });
    if !link.is_empty()
        && let Some(map) = res.as_object_mut()
    {
        map.insert("authorize_url".to_owned(), json!(link));
    }
    Ok(json_response(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct ProbeConnectorBody {
    #[serde(default)]
    url: String,
    token: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    source_type: Option<String>,
    #[serde(default)]
    launch_spec: Option<LaunchSpec>,
    #[serde(default)]
    host_device_id: Option<String>,
}

async fn probe_connector(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: ProbeConnectorBody = read_json(body, MAX_JSON_BODY).await?;
    let p = connectors_service(&state)?
        .probe_spec(
            user.workspace_id,
            user.id,
            ProbeSpecInput {
                kind: b.kind.unwrap_or_default(),
                url: b.url,
                token: b.token.unwrap_or_default(),
                source_type: b.source_type.unwrap_or_default(),
                launch_spec: b.launch_spec,
                host_device_id: b.host_device_id,
                ..ProbeSpecInput::default()
            },
        )
        .await?;
    let mut res = json!({
        "reachable": p.reachable,
        "needs_auth": p.needs_auth,
        "tools": p.tools,
    });
    if !p.error.is_empty()
        && let Some(map) = res.as_object_mut()
    {
        map.insert("error".to_owned(), json!(p.error));
    }
    Ok(json_response(StatusCode::OK, &res))
}

#[derive(Debug, Deserialize)]
struct UpdateConnectorBody {
    revision: i32,
    name: Option<String>,
    policies: Option<HashMap<String, String>>,
    persona_ids: Option<Vec<Uuid>>,
    token: Option<String>,
    oauth_client_id: Option<String>,
    oauth_client_secret: Option<String>,
    oauth_scopes: Option<Vec<String>>,
    #[serde(default)]
    launch_spec: Option<LaunchSpec>,
    #[serde(default)]
    source_type: Option<String>,
    #[serde(default)]
    space_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    host_device_id: Option<String>,
    #[serde(default)]
    host_name: Option<String>,
}

async fn update_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let b: UpdateConnectorBody = read_json(body, MAX_JSON_BODY).await?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;

    let name = match b.name {
        Some(n) if n.is_empty() => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "required",
                "name",
            ));
        }
        Some(n) => n,
        None => c.name.clone(),
    };

    let mut tools = connectors::tools(&c);
    if let Some(policies) = &b.policies {
        for t in &mut tools {
            if let Some(p) = policies.get(&t.name) {
                t.policy = p.clone();
            }
        }
    }
    let raw_tools =
        serde_json::to_value(&tools).map_err(|e| ApiError::internal("marshal tools", e))?;

    let launch_changed = b.launch_spec.is_some() || b.source_type.is_some();
    let next_source_type = b.source_type.unwrap_or_else(|| c.source_type.clone());
    let next_launch_spec_struct = b
        .launch_spec
        .unwrap_or_else(|| connectors::parse_launch_spec(&c));
    if launch_changed {
        connectors::validate_launch_spec(&c.kind, &next_source_type, &next_launch_spec_struct)?;
    }
    let next_launch_spec = serde_json::to_value(&next_launch_spec_struct)
        .map_err(|e| ApiError::internal("marshal launch_spec", e))?;
    let next_space_ids = match b.space_ids {
        Some(ids) => Some(ids),
        None => c.space_ids.clone(),
    };
    let next_host_device_id = b.host_device_id.unwrap_or_else(|| c.host_device_id.clone());
    let next_host_name = b.host_name.unwrap_or_else(|| c.host_name.clone());

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin tx", e))?;
    let updated: Option<Connector> = sqlx::query_as(
        "UPDATE connectors \
         SET name = $1, tools = $2, source_type = $3, launch_spec = $4, \
             space_ids = $5, host_device_id = $6, host_name = $7, revision = revision + 1 \
         WHERE id = $8 AND workspace_id = $9 AND revision = $10 \
         RETURNING *",
    )
    .bind(&name)
    .bind(&raw_tools)
    .bind(&next_source_type)
    .bind(&next_launch_spec)
    .bind(&next_space_ids)
    .bind(&next_host_device_id)
    .bind(&next_host_name)
    .bind(c.id)
    .bind(user.workspace_id)
    .bind(b.revision)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("update connector", e))?;

    let mut updated = updated.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "the connector changed; reload and try again",
        )
    })?;

    if let Some(persona_ids) = &b.persona_ids {
        sqlx::query("DELETE FROM connector_personas WHERE connector_id = $1")
            .bind(c.id)
            .execute(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("clear connector personas", e))?;
        for pid in persona_ids {
            let exists: Option<(Uuid,)> = sqlx::query_as(
                "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
            )
            .bind(pid)
            .bind(user.workspace_id)
            .bind(user.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("get persona", e))?;
            if exists.is_none() {
                return Err(ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "unknown persona",
                    "persona_ids",
                ));
            }
            sqlx::query(
                "INSERT INTO connector_personas (connector_id, persona_id) VALUES ($1, $2) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(c.id)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(|e| ApiError::internal("add connector persona", e))?;
        }
    }
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit tx", e))?;

    if let Some(token) = b.token {
        let state_c = state.clone();
        let upd = updated.clone();
        updated = run_local(move || async move {
            connectors_service(&state_c)?
                .set_token(&upd, &token)
                .await
                .map_err(ApiError::from)
        })
        .await?;
    }
    if b.oauth_client_id.is_some() || b.oauth_client_secret.is_some() || b.oauth_scopes.is_some() {
        updated = svc
            .set_oauth_config(
                &updated,
                b.oauth_client_id.as_deref(),
                b.oauth_client_secret.as_deref(),
                b.oauth_scopes.as_deref(),
            )
            .await?;
    }
    let mut items = connectors_to_json(&state, &[updated]).await?;
    Ok(json_response(
        StatusCode::OK,
        &items.pop().unwrap_or(Value::Null),
    ))
}

async fn delete_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let deleted = connectors_service(&state)?
        .delete_connector(conn_id, user.workspace_id, user.id)
        .await?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn test_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;
    let state_c = state.clone();
    let refreshed = run_local(move || async move {
        connectors_service(&state_c)?
            .refresh(c)
            .await
            .map_err(ApiError::from)
    })
    .await?;
    let mut items = connectors_to_json(&state, &[refreshed]).await?;
    Ok(json_response(
        StatusCode::OK,
        &items.pop().unwrap_or(Value::Null),
    ))
}

async fn authorize_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;
    let link = svc
        .begin_oauth(&c)
        .await
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, e.to_string()))?;
    let mut items = connectors_to_json(&state, &[c]).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "connector": items.pop().unwrap_or(Value::Null),
            "authorize_url": link,
        }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct ConnectorCallbackQuery {
    code: Option<String>,
    state: Option<String>,
}

async fn connector_callback(
    State(state): State<AppState>,
    Query(q): Query<ConnectorCallbackQuery>,
) -> Response {
    let code = q.code.unwrap_or_default();
    let oauth_state = q.state.unwrap_or_default();
    let (msg, script) = if code.is_empty() || oauth_state.is_empty() {
        ("Sign-in was cancelled.".to_owned(), "")
    } else {
        let state_c = state.clone();
        run_local(move || async move {
            match connectors_service(&state_c) {
                Ok(svc) => match svc.finish_oauth(&oauth_state, &code).await {
                    Ok(_) => (
                        "Connected. You can close this window.".to_owned(),
                        "<script>window.close()</script>",
                    ),
                    Err(e) => (format!("Sign-in didn't finish: {e}"), ""),
                },
                Err(e) => (format!("Sign-in didn't finish: {}", e.body.message), ""),
            }
        })
        .await
    };
    let html = format!(
        "<!doctype html><title>Vesper</title><body style=\"font-family:system-ui;padding:2rem\">{}{script}",
        html_escape(&msg)
    );
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        )],
        html,
    )
        .into_response()
}

async fn list_connector_approvals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id")?;
    let owner: Option<(Uuid,)> =
        sqlx::query_as("SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(chat_id)
            .bind(user.workspace_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat session", e))?;
    if owner.map(|r| r.0) != Some(user.id) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }

    #[allow(clippy::type_complexity)]
    let rows: Vec<(
        Uuid,
        Uuid,
        String,
        String,
        String,
        String,
        Value,
        Option<Uuid>,
        DateTime<Utc>,
    )> = sqlx::query_as(
        "SELECT a.id, a.connector_id, c.name, c.kind, c.host_name, a.tool, a.arguments, a.persona_id, a.created_at \
             FROM connector_approvals a \
             JOIN connectors c ON c.id = a.connector_id \
             WHERE a.chat_id = $1 AND a.state = 'pending' \
             ORDER BY a.created_at ASC",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list connector approvals", e))?;

    let approvals: Vec<Value> = rows
        .into_iter()
        .map(
            |(aid, cid, cname, ckind, host_name, tool, args, _pid, created_at)| {
                json!({
                    "id": aid,
                    "connector_id": cid,
                    "connector_name": cname,
                    "connector_kind": ckind,
                    "host_name": host_name,
                    "tool": tool,
                    "arguments": args,
                    "created_at": created_at,
                })
            },
        )
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "approvals": approvals }),
    ))
}

#[derive(Debug, Deserialize)]
struct DecideApprovalBody {
    decision: String,
}

async fn decide_connector_approval(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let approval_id = parse_uuid_param(&id, "id")?;
    let b: DecideApprovalBody = read_json(body, MAX_JSON_BODY).await?;
    let next_state = if b.decision == "deny" {
        "denied"
    } else {
        "allowed"
    };
    let decided: Option<(Uuid, String)> = sqlx::query_as(
        "UPDATE connector_approvals a SET state = $1, decided_at = now() \
         FROM connectors c \
         WHERE a.id = $2 AND a.state = 'pending' AND c.id = a.connector_id \
           AND c.workspace_id = $3 AND c.user_id = $4 \
         RETURNING a.connector_id, a.tool",
    )
    .bind(next_state)
    .bind(approval_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("decide connector approval", e))?;

    let Some((connector_id, tool_name)) = decided else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "this request is no longer waiting",
        ));
    };

    if b.decision == "always" {
        let svc = connectors_service(&state)?;
        if let Ok(c) = svc
            .get_connector(connector_id, user.workspace_id, user.id)
            .await
        {
            let mut tools = connectors::tools(&c);
            for t in &mut tools {
                if t.name == tool_name {
                    t.policy = POLICY_ALLOW.to_owned();
                }
            }
            if let Ok(raw) = serde_json::to_value(&tools) {
                let _ = sqlx::query(
                    "UPDATE connectors SET tools = $1, revision = revision + 1 \
                     WHERE id = $2 AND workspace_id = $3 AND revision = $4",
                )
                .bind(raw)
                .bind(c.id)
                .bind(user.workspace_id)
                .bind(c.revision)
                .execute(&state.pool)
                .await;
            }
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_connector_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id")?;
    let owner: Option<(Uuid,)> =
        sqlx::query_as("SELECT created_by FROM chat_sessions WHERE id = $1 AND workspace_id = $2")
            .bind(chat_id)
            .bind(user.workspace_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat session", e))?;
    if owner.map(|r| r.0) != Some(user.id) {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }

    let rows: Vec<ConnectorProposal> = sqlx::query_as(
        "SELECT * \
         FROM connector_proposals \
         WHERE chat_id = $1 AND state = 'pending' \
         ORDER BY created_at ASC",
    )
    .bind(chat_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list connector proposals", e))?;

    let callback_url = oauth_callback_url(&state);
    let proposals: Vec<Value> = rows
        .into_iter()
        .map(|p| {
            let space_ids: Vec<Uuid> = p.space_ids.unwrap_or_default();
            let mut item = json!({
                "id": p.id,
                "name": p.name,
                "url": p.url,
                "auth_kind": p.auth_kind,
                "reason": p.reason,
                "created_at": p.created_at,
                "kind": p.kind,
                "source_type": p.source_type,
                "launch_spec": p.launch_spec,
                "space_ids": space_ids,
                "proposal_kind": p.proposal_kind,
                "target_connector_id": p.target_connector_id,
                "bundle_files": p.bundle_files,
                "bundle_sha256": p.bundle_sha256,
                "requested_capabilities": p.requested_capabilities,
                "diff_summary": p.diff_summary,
                "oauth_callback_url": callback_url,
            });
            if let Some(preset) = connectors::preset_for_url(&p.url)
                && let Some(map) = item.as_object_mut()
            {
                map.insert("template".to_owned(), preset_to_json(&preset));
            }
            item
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct ApproveConnectorProposalBody {
    #[serde(default)]
    expected_sha256: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    space_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    url: Option<String>,
}

async fn approve_connector_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid_param(&id, "id")?;
    let bytes = to_bytes(body, MAX_JSON_BODY).await.map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("read body: {e}"),
            "body",
        )
    })?;
    let b: ApproveConnectorProposalBody = if bytes.iter().all(u8::is_ascii_whitespace) {
        ApproveConnectorProposalBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|e| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                format!("invalid json: {e}"),
                "body",
            )
        })?
    };

    let ws = user.workspace_id;
    let uid = user.id;
    let state_c = state.clone();
    let (c, link) = run_local(move || async move {
        connectors_service(&state_c)?
            .approve_proposal(
                ws,
                uid,
                prop_id,
                b.expected_sha256.as_deref(),
                b.token.as_deref(),
                b.space_ids,
                b.url.as_deref(),
            )
            .await
            .map_err(ApiError::from)
    })
    .await?;

    let mut items = connectors_to_json(&state, &[c]).await?;
    let connector = items.pop().unwrap_or(Value::Null);
    let mut res = json!({ "connector": connector });
    if !link.is_empty()
        && let Some(map) = res.as_object_mut()
    {
        map.insert("authorize_url".to_owned(), json!(link));
    }
    Ok(json_response(StatusCode::OK, &res))
}

async fn get_connector_logs(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;
    let logs = svc.logs(&c).await?;
    let (runtime_state, host_online, runtime_host_name) = svc.runtime_status(&c);
    let host_name = if !runtime_host_name.is_empty() {
        runtime_host_name
    } else {
        c.host_name.clone()
    };
    let pid: Option<u32> = match c.kind.as_str() {
        KIND_SERVER_STDIO => svc.stdio.status(c.id).pid,
        KIND_DESKTOP_STDIO => svc
            .desktop_bridge
            .plugin_state(c.workspace_id, c.user_id, c.id)
            .and_then(|(_, ps)| ps.pid),
        _ => None,
    };
    let mut res = json!({
        "lines": logs.lines,
        "runtime_state": runtime_state,
        "host_name": host_name,
        "host_online": host_online,
    });
    if let Some(pid) = pid
        && let Some(map) = res.as_object_mut()
    {
        map.insert("pid".to_owned(), json!(pid));
    }
    Ok(json_response(StatusCode::OK, &res))
}

async fn stop_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;
    let runtime_state = svc.stop_plugin(&c).await?;
    let mut items = connectors_to_json(&state, &[c]).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "connector": items.pop().unwrap_or(Value::Null),
            "runtime_state": runtime_state,
        }),
    ))
}

async fn restart_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let c = svc
        .get_connector(conn_id, user.workspace_id, user.id)
        .await?;
    let runtime_state = svc.restart_plugin(&c).await?;
    let mut items = connectors_to_json(&state, &[c]).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "connector": items.pop().unwrap_or(Value::Null),
            "runtime_state": runtime_state,
        }),
    ))
}

async fn list_connector_versions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let svc = connectors_service(&state)?;
    let bundles = svc
        .list_bundles(conn_id, user.workspace_id, user.id)
        .await?;
    let versions: Vec<Value> = bundles
        .into_iter()
        .map(|b| {
            json!({
                "id": b.id,
                "version": b.version,
                "sha256": b.sha256,
                "source_type": b.source_type,
                "launch_spec": b.launch_spec,
                "files": b.files,
                "requested_capabilities": b.requested_capabilities,
                "created_at": b.created_at,
            })
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "versions": versions }),
    ))
}

#[derive(Debug, Deserialize)]
struct RollbackConnectorBody {
    version: i32,
}

async fn rollback_connector(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let conn_id = parse_uuid_param(&id, "id")?;
    let b: RollbackConnectorBody = read_json(body, MAX_JSON_BODY).await?;
    let ws = user.workspace_id;
    let uid = user.id;
    let state_c = state.clone();
    let rolled = run_local(move || async move {
        connectors_service(&state_c)?
            .rollback_bundle(conn_id, ws, uid, b.version)
            .await
            .map_err(ApiError::from)
    })
    .await?;
    let mut items = connectors_to_json(&state, &[rolled]).await?;
    Ok(json_response(
        StatusCode::OK,
        &items.pop().unwrap_or(Value::Null),
    ))
}

async fn decline_connector_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid_param(&id, "id")?;
    let exists: Option<(Uuid,)> = sqlx::query_as(
        "SELECT p.id FROM connector_proposals p \
         JOIN chat_sessions c ON c.id = p.chat_id \
         WHERE p.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(prop_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get connector proposal", e))?;
    if exists.is_none() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "not found",
        ));
    }
    sqlx::query("UPDATE connector_proposals SET state = 'declined' WHERE id = $1")
        .bind(prop_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("decline connector proposal", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ===========================================================================
// 4. Calendar routes
// ===========================================================================

#[derive(Debug, Default, Deserialize)]
struct BriefingQuery {
    date: Option<String>,
}

async fn calendar_briefing(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<BriefingQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let day = match q.date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let parsed = NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
                ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "must be YYYY-MM-DD",
                    "date",
                )
            })?;
            DateTime::<Utc>::from_naive_utc_and_offset(
                parsed.and_hms_opt(0, 0, 0).unwrap_or_default(),
                Utc,
            )
        }
        None => Utc::now(),
    };
    let res = calendar_service(&state)?
        .daily_briefing(user.workspace_id, user.id, Some(day.fixed_offset()))
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "date": res.date,
            "events": res.events,
            "overdue_reminders": res.overdue_reminders.iter().map(cal_reminder_json).collect::<Vec<_>>(),
            "due_today_reminders": res.due_today_reminders.iter().map(cal_reminder_json).collect::<Vec<_>>(),
            "pending_proposals_count": res.pending_proposals_count,
            "focus": cal_focus_json(&res.focus),
        }),
    ))
}

async fn list_calendar_sources(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let items = calendar_service(&state)?
        .list_sources(user.workspace_id, user.id)
        .await?;
    let items_json: Vec<Value> = items.iter().map(cal_source_json).collect();
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "sources": items_json }),
    ))
}

async fn upsert_calendar_source(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: UpsertSourceInput = read_json(body, MAX_JSON_BODY).await?;
    let is_update = input.id.is_some_and(|id| !id.is_nil());
    let src = calendar_service(&state)?
        .upsert_source(user.workspace_id, user.id, input)
        .await?;
    let status = if is_update {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok(json_no_store(status, &cal_source_json(&src)))
}

async fn delete_calendar_source(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let src_id = parse_uuid_param(&id, "id")?;
    calendar_service(&state)?
        .delete_source(user.workspace_id, user.id, src_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Default, Deserialize)]
struct SyncCalDavBody {
    start: Option<DateTime<Utc>>,
    end: Option<DateTime<Utc>>,
}

async fn sync_calendar_source(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let src_id = parse_uuid_param(&id, "id")?;
    let b: SyncCalDavBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let res = calendar_service(&state)?
        .sync_caldav_source(user.workspace_id, user.id, src_id, b.start, b.end)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "source_id": res.source_id,
            "events_upserted": res.events_upserted,
            "events_deleted": res.events_deleted,
            "reminders_upserted": res.reminders_upserted,
            "reminders_deleted": res.reminders_deleted,
            "synced_at": res.synced_at,
        }),
    ))
}

async fn eventkit_sync(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: EventKitSyncInput = read_json(body, MAX_EVENTKIT_BODY).await?;
    let res = calendar_service(&state)?
        .ingest_eventkit_sync(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "source_id": res.source_id,
            "events_upserted": res.events_upserted,
            "events_deleted": res.events_deleted,
            "reminders_upserted": res.reminders_upserted,
            "reminders_deleted": res.reminders_deleted,
            "writebacks": res.writebacks.iter().map(cal_writeback_json).collect::<Vec<_>>(),
            "writebacks_failed": res.writebacks_failed,
            "synced_at": res.synced_at,
        }),
    ))
}

async fn eventkit_writebacks_ack(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: WritebackAckInput = read_json(body, MAX_JSON_BODY).await?;
    let res = calendar_service(&state)?
        .ack_eventkit_writebacks(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

#[derive(Debug, Default, Deserialize)]
struct CalendarEventsQuery {
    id: Option<Uuid>,
    start: Option<String>,
    end: Option<String>,
    calendar_name: Option<String>,
    q: Option<String>,
    limit: Option<String>,
    /// IANA zone in which bare `YYYY-MM-DD` bounds are read; blank is UTC.
    timezone: Option<String>,
}

async fn list_calendar_events(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CalendarEventsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let zone = q.timezone.as_deref().unwrap_or_default();
    // Reject a bad zone even when no date is given.
    calendar::parse_timezone(zone)?;
    if let Some(id) = q.id {
        let event = calendar_service(&state)?
            .event_by_id(user.workspace_id, user.id, id)
            .await?;
        return Ok(json_no_store(
            StatusCode::OK,
            &json!({"events":event.into_iter().collect::<Vec<_>>()}),
        ));
    }
    let filter = EventFilter {
        start: parse_time_param(q.start.as_deref(), zone)?,
        end: parse_time_param(q.end.as_deref(), zone)?,
        calendar_name: q.calendar_name.unwrap_or_default(),
        query: q.q.unwrap_or_default(),
        limit: parse_int_query(q.limit.as_deref(), 0),
    };
    let items = calendar_service(&state)?
        .list_events(user.workspace_id, user.id, filter)
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "events": items })))
}

async fn create_calendar_event(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateEventInput = read_json(body, MAX_JSON_BODY).await?;
    let ev = calendar_service(&state)?
        .create_event(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &ev))
}

async fn update_calendar_event(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let ev_id = parse_uuid_param(&id, "id")?;
    let input: UpdateEventInput = read_json(body, MAX_JSON_BODY).await?;
    let ev = calendar_service(&state)?
        .update_event(user.workspace_id, user.id, ev_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &ev))
}

async fn delete_calendar_event(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let ev_id = parse_uuid_param(&id, "id")?;
    calendar_service(&state)?
        .delete_event(user.workspace_id, user.id, ev_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Default, Deserialize)]
struct FreeSlotsQuery {
    start: Option<String>,
    end: Option<String>,
    duration_mins: Option<String>,
    work_start_hour: Option<String>,
    work_end_hour: Option<String>,
    buffer_mins: Option<String>,
    timezone: Option<String>,
    max_slots: Option<String>,
}

async fn calendar_free_slots(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<FreeSlotsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    // Bare dates are the person's days in `timezone`, as the slots are.
    let zone = q.timezone.as_deref().unwrap_or_default();
    let start = parse_time_param(q.start.as_deref(), zone)?.unwrap_or_else(Utc::now);
    let end =
        parse_time_param(q.end.as_deref(), zone)?.unwrap_or_else(|| start + TimeDelta::days(7));
    let slots = calendar_service(&state)?
        .find_free_slots(
            user.workspace_id,
            user.id,
            FreeSlotsInput {
                start,
                end,
                duration_mins: parse_int_query(q.duration_mins.as_deref(), 0),
                work_start_hour: parse_int_query(q.work_start_hour.as_deref(), 0),
                work_end_hour: parse_int_query(q.work_end_hour.as_deref(), 0),
                buffer_mins: parse_int_query(q.buffer_mins.as_deref(), 0),
                timezone: q.timezone.unwrap_or_default(),
                max_slots: parse_int_query(q.max_slots.as_deref(), 0).max(0) as usize,
            },
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "slots": slots })))
}

#[derive(Debug, Default, Deserialize)]
struct CalendarRemindersQuery {
    completed: Option<String>,
    list_name: Option<String>,
    due_before: Option<String>,
    q: Option<String>,
    limit: Option<String>,
    /// IANA zone in which a bare `due_before` date is read; blank is UTC.
    timezone: Option<String>,
}

async fn list_calendar_reminders(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CalendarRemindersQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let completed = match q
        .completed
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        Some(_) => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "must be true or false",
                "completed",
            ));
        }
        None => None,
    };
    let zone = q.timezone.as_deref().unwrap_or_default();
    calendar::parse_timezone(zone)?;
    let items = calendar_service(&state)?
        .list_reminders(
            user.workspace_id,
            user.id,
            calendar::ReminderFilter {
                completed,
                list_name: q.list_name.unwrap_or_default(),
                due_before: parse_time_param(q.due_before.as_deref(), zone)?,
                query: q.q.unwrap_or_default(),
                limit: parse_int_query(q.limit.as_deref(), 0),
            },
        )
        .await?;
    let items_json: Vec<Value> = items.iter().map(cal_reminder_json).collect();
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "reminders": items_json }),
    ))
}

async fn create_calendar_reminder(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateReminderInput = read_json(body, MAX_JSON_BODY).await?;
    let rem = calendar_service(&state)?
        .create_reminder(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &cal_reminder_json(&rem)))
}

async fn update_calendar_reminder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rem_id = parse_uuid_param(&id, "id")?;
    let input: UpdateReminderInput = read_json(body, MAX_JSON_BODY).await?;
    let rem = calendar_service(&state)?
        .update_reminder(user.workspace_id, user.id, rem_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &cal_reminder_json(&rem)))
}

async fn delete_calendar_reminder(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rem_id = parse_uuid_param(&id, "id")?;
    calendar_service(&state)?
        .delete_reminder(user.workspace_id, user.id, rem_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Default, Deserialize)]
struct CalendarProposalsQuery {
    space_id: Option<Uuid>,
    status: Option<String>,
    session_id: Option<String>,
    limit: Option<String>,
}

async fn list_calendar_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CalendarProposalsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let session_id = match q
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_uuid_param(raw, "session_id")?),
        None => None,
    };
    let items = calendar_service(&state)?
        .list_proposals_scoped(
            user.workspace_id,
            user.id,
            q.status.as_deref().unwrap_or(""),
            session_id,
            q.space_id,
            parse_int_query(q.limit.as_deref(), 0),
        )
        .await?;
    // Referenced events can be outside the visible agenda. Resolve them in
    // one scoped query without adding private notes to the proposal payload.
    let mut items_json: Vec<Value> = items.iter().map(cal_proposal_json).collect();
    if !items.is_empty() {
        let metadata = sqlx::query_as::<_,(Uuid,Value)>(
            "SELECT p.id,jsonb_build_object('persona_name',a.name,'space_id',c.space_id,'space_name',s.name)
             FROM calendar_proposals p
             LEFT JOIN personas a ON a.id=p.persona_id AND a.workspace_id=p.workspace_id AND a.user_id=p.user_id
             LEFT JOIN chat_sessions c ON c.id=p.session_id AND c.workspace_id=p.workspace_id AND c.created_by=p.user_id
             LEFT JOIN chat_spaces s ON s.id=c.space_id AND s.workspace_id=p.workspace_id AND s.user_id=p.user_id
             WHERE p.workspace_id=$1 AND p.user_id=$2 AND p.id=ANY($3)")
            .bind(user.workspace_id).bind(user.id).bind(items.iter().map(|p|p.id).collect::<Vec<_>>())
            .fetch_all(&state.pool).await.map_err(|e|ApiError::internal("proposal origin",e))?
            .into_iter().collect::<HashMap<_,_>>();
        for (p, row) in items.iter().zip(&mut items_json) {
            if let (Some(obj), Some(data)) = (
                row.as_object_mut(),
                metadata.get(&p.id).and_then(Value::as_object),
            ) {
                obj.extend(data.clone());
            }
        }
    }
    let mut ids = Vec::new();
    for p in &items {
        if matches!(
            p.kind.as_str(),
            "delete_event" | "update_event" | "complete_reminder"
        ) {
            ids.push(p.id);
        }
    }
    if !ids.is_empty() {
        let targets = sqlx::query_as::<_, (Uuid, Value)>(
            "SELECT p.id, jsonb_build_object('title',e.title,'start_at',e.start_at,
                     'end_at',e.end_at,'timezone',e.timezone,'all_day',e.all_day,
                     'calendar_name',e.calendar_name,'location',e.location,'updated_at',e.updated_at,
                     'attendee_count',jsonb_array_length(e.attendees_json),'recurrence_rule',e.recurrence_rule,'status',e.status)
             FROM calendar_proposals p
             JOIN calendar_events e ON e.workspace_id=p.workspace_id AND e.user_id=p.user_id
                  AND e.id::text=p.payload_json->>'event_id'
             WHERE p.workspace_id=$1 AND p.user_id=$2 AND p.id=ANY($3)
                   AND p.kind IN ('update_event','delete_event')
             UNION ALL
             SELECT p.id, jsonb_build_object('title',r.title,'due_at',r.due_at,'list_name',r.list_name)
             FROM calendar_proposals p
             JOIN reminders r ON r.workspace_id=p.workspace_id AND r.user_id=p.user_id
                  AND r.id::text=p.payload_json->>'reminder_id'
             WHERE p.workspace_id=$1 AND p.user_id=$2 AND p.id=ANY($3)
                   AND p.kind='complete_reminder'",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("calendar proposal targets", e))?
        .into_iter()
        .collect::<HashMap<_, _>>();
        for (p, row) in items.iter().zip(&mut items_json) {
            if let Some(target) = targets.get(&p.id) {
                row["target"] = target.clone();
            }
        }
    }
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "proposals": items_json }),
    ))
}

#[derive(Debug, Deserialize)]
struct ApproveBatchBody {
    ids: Vec<Uuid>,
}

async fn approve_calendar_proposals_batch(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: ApproveBatchBody = read_json(body, MAX_JSON_BODY).await?;
    let res = calendar_service(&state)?
        .approve_proposals_batch(user.workspace_id, user.id, &b.ids)
        .await?;
    let mut bumped = HashSet::new();
    for item in &res.approved {
        if let Some(sid) = item.proposal.session_id
            && bumped.insert(sid)
        {
            let _ = sqlx::query("UPDATE chat_sessions SET revision = revision + 1 WHERE id = $1")
                .bind(sid)
                .execute(&state.pool)
                .await;
        }
    }
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "approved": res.approved.iter().map(cal_approve_proposal_json).collect::<Vec<_>>(),
            "failed": res.failed.iter().map(|e| json!({ "id": e.id, "error": e.error })).collect::<Vec<_>>(),
        }),
    ))
}

async fn approve_calendar_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid_param(&id, "id")?;
    apply_calendar_proposal(&state, user, prop_id, None).await
}

async fn reschedule_calendar_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let choice = read_json(body, MAX_JSON_BODY).await?;
    apply_calendar_proposal(&state, user, parse_uuid_param(&id, "id")?, Some(choice)).await
}

async fn apply_calendar_proposal(
    state: &AppState,
    user: &vesper_db::identity::User,
    prop_id: Uuid,
    choice: Option<calendar::proposals::ReviewedMove>,
) -> Handled {
    let res = calendar_service(state)?
        .approve_reviewed(user.workspace_id, user.id, prop_id, choice)
        .await?;
    if let Some(sid) = res.proposal.session_id {
        let _ = sqlx::query("UPDATE chat_sessions SET revision = revision + 1 WHERE id = $1")
            .bind(sid)
            .execute(&state.pool)
            .await;
    }
    Ok(json_no_store(
        StatusCode::OK,
        &cal_approve_proposal_json(&res),
    ))
}

async fn reject_calendar_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let prop_id = parse_uuid_param(&id, "id")?;
    let prop = calendar_service(&state)?
        .reject_proposal(user.workspace_id, user.id, prop_id)
        .await?;
    if let Some(sid) = prop.session_id {
        let _ = sqlx::query("UPDATE chat_sessions SET revision = revision + 1 WHERE id = $1")
            .bind(sid)
            .execute(&state.pool)
            .await;
    }
    Ok(json_no_store(StatusCode::OK, &cal_proposal_json(&prop)))
}

async fn get_calendar_focus(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let fs = calendar_service(&state)?
        .get_focus_state(user.workspace_id, user.id)
        .await?;
    Ok(json_no_store(StatusCode::OK, &cal_focus_json(&fs)))
}

async fn set_calendar_focus(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: SetFocusStateInput = read_json(body, MAX_JSON_BODY).await?;
    let fs = calendar_service(&state)?
        .set_focus_state(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &cal_focus_json(&fs)))
}

#[derive(Debug, Default, Deserialize)]
struct CalendarPlacesQuery {
    kind: Option<String>,
}

async fn list_calendar_places(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CalendarPlacesQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let items = calendar_service(&state)?
        .list_saved_places(
            user.workspace_id,
            user.id,
            q.kind.as_deref().unwrap_or("").trim(),
        )
        .await?;
    let items_json: Vec<Value> = items.iter().map(cal_saved_place_json).collect();
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "places": items_json }),
    ))
}

async fn upsert_calendar_place(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let input: UpsertSavedPlaceInput = read_json(body, MAX_JSON_BODY).await?;
    let is_update = input.id.is_some_and(|id| !id.is_nil());
    let place = calendar_service(&state)?
        .upsert_saved_place(user.workspace_id, user.id, input)
        .await?;
    let status = if is_update {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok(json_no_store(status, &cal_saved_place_json(&place)))
}

async fn delete_calendar_place(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let place_id = parse_uuid_param(&id, "id")?;
    calendar_service(&state)?
        .delete_saved_place(user.workspace_id, user.id, place_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ===========================================================================
// 5. Recordings & Copilot routes
// ===========================================================================

#[derive(Debug, Default, Deserialize)]
struct ListRecordingsQuery {
    space_id: Option<String>,
    source_kind: Option<String>,
    q: Option<String>,
    query: Option<String>,
    limit: Option<String>,
}

async fn list_recordings(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListRecordingsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let space_id = match q
        .space_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(parse_uuid_param(raw, "space_id")?),
        None => None,
    };
    let search_q =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| q.query.as_deref().map(str::trim))
            .unwrap_or("")
            .to_owned();
    let filter = RecordingListFilter {
        space_id,
        source_kind: q.source_kind.unwrap_or_default().trim().to_owned(),
        query: search_q,
        limit: parse_int_query(q.limit.as_deref(), 0),
    };
    let items = recordings_service(&state)?
        .list(user.workspace_id, user.id, &filter)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "recordings": items }),
    ))
}

async fn create_recording(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: CreateRecordingInput = read_optional_json(body, MAX_JSON_BODY).await?;
    let rec = recordings_service(&state)?
        .create(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &rec))
}

#[derive(Debug, Default, Deserialize)]
struct SearchRecordingsQuery {
    q: Option<String>,
    query: Option<String>,
    limit: Option<String>,
}

async fn search_recordings(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<SearchRecordingsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let query =
        q.q.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| q.query.as_deref().map(str::trim))
            .unwrap_or("");
    let hits = recordings_service(&state)?
        .search_transcripts(
            user.workspace_id,
            user.id,
            query,
            parse_int_query(q.limit.as_deref(), 0),
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "hits": hits })))
}

async fn get_recording(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let rec = recordings_service(&state)?
        .get(user.workspace_id, user.id, rec_id)
        .await?;
    Ok(json_no_store(StatusCode::OK, &rec))
}

async fn update_recording(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let input: UpdateRecordingInput = read_json(body, MAX_JSON_BODY).await?;
    let rec = recordings_service(&state)?
        .update(user.workspace_id, user.id, rec_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &rec))
}

async fn delete_recording(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    recordings_service(&state)?
        .delete(user.workspace_id, user.id, rec_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn put_recording_audio(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_owned();
    let max_limit = usize::try_from(DEFAULT_MAX_AUDIO_BYTES + (1 << 20)).unwrap_or(usize::MAX);
    let bytes = to_bytes(body, max_limit).await.map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("read audio body: {e}"),
            "body",
        )
    })?;
    let cursor = std::io::Cursor::new(bytes);
    let rec = recordings_service(&state)?
        .put_audio(
            user.workspace_id,
            user.id,
            rec_id,
            &ct,
            cursor,
            DEFAULT_MAX_AUDIO_BYTES,
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &rec))
}

async fn get_recording_audio(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let mut stream = recordings_service(&state)?
        .open_audio(user.workspace_id, user.id, rec_id)
        .await?;
    let mut headers = HeaderMap::new();
    if !stream.content_type.is_empty()
        && let Ok(v) = HeaderValue::from_str(&stream.content_type)
    {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    if stream.size > 0
        && let Ok(v) = HeaderValue::from_str(&stream.size.to_string())
    {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    let mut buf = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut stream.body, &mut buf)
        .await
        .map_err(|e| ApiError::internal("stream audio", e))?;
    Ok((StatusCode::OK, headers, buf).into_response())
}

#[derive(Debug, Deserialize)]
struct AppendSegmentsBody {
    segments: Vec<TranscriptSegment>,
    #[serde(default)]
    replace: bool,
}

async fn append_recording_segments(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: AppendSegmentsBody = read_json(body, MAX_SEGMENTS_BODY).await?;
    let rec = recordings_service(&state)?
        .append_segments(user.workspace_id, user.id, rec_id, &b.segments, b.replace)
        .await?;
    Ok(json_no_store(StatusCode::OK, &rec))
}

#[derive(Debug, Default, Deserialize)]
struct ExportKnowledgeBody {
    #[serde(default)]
    folder: String,
}

async fn export_recording_knowledge(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: ExportKnowledgeBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let (rec, res) = recordings_service(&state)?
        .export_to_knowledge(user.workspace_id, user.id, rec_id, &b.folder)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "recording": rec,
            "page_id": res.note_id,
            "path": rec.knowledge_page_path,
            "created": res.created,
        }),
    ))
}

async fn list_voiceprints(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let items = recordings_service(&state)?
        .list_voiceprints(user.workspace_id, user.id)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "voiceprints": items }),
    ))
}

async fn upsert_voiceprint(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let input: UpsertVoiceprintInput = read_json(body, MAX_JSON_BODY).await?;
    let vp = recordings_service(&state)?
        .upsert_voiceprint(user.workspace_id, user.id, input)
        .await?;
    Ok(json_no_store(StatusCode::CREATED, &vp))
}

async fn delete_voiceprint(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let vp_id = parse_uuid_param(&id, "id")?;
    recordings_service(&state)?
        .delete_voiceprint(user.workspace_id, user.id, vp_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Debug, Deserialize)]
struct UpsertNotesBody {
    notes_md: String,
    #[serde(default)]
    append: bool,
}

async fn upsert_recording_notes(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: UpsertNotesBody = read_json(body, MAX_JSON_BODY).await?;
    let rec = recordings_service(&state)?
        .upsert_notes(user.workspace_id, user.id, rec_id, &b.notes_md, b.append)
        .await?;
    Ok(json_no_store(StatusCode::OK, &rec))
}

#[derive(Debug, Default, Deserialize)]
struct CopilotContextBody {
    #[serde(default)]
    query: String,
    #[serde(default)]
    recent_transcript: String,
    #[serde(default)]
    limit: i32,
}

async fn recording_copilot_context(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: CopilotContextBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let res = recordings_service(&state)?
        .live_copilot_context(
            user.workspace_id,
            user.id,
            rec_id,
            &b.query,
            &b.recent_transcript,
            b.limit.max(0) as usize,
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

async fn match_recording_speakers(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let input: MatchSpeakersInput = read_json(body, MAX_JSON_BODY).await?;
    let res = recordings_service(&state)?
        .match_speakers(user.workspace_id, user.id, rec_id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

#[derive(Debug, Default, Deserialize)]
struct ExtractCommitmentsBody {
    #[serde(default)]
    create_reminders: bool,
}

async fn extract_recording_commitments(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: ExtractCommitmentsBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let res = recordings_service(&state)?
        .extract_commitments(user.workspace_id, user.id, rec_id, b.create_reminders)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "recording": res.recording,
            "extracted": res.extracted,
            "added_count": res.added_count,
            "reminders_created": res.reminders_created.iter().map(cal_reminder_json).collect::<Vec<_>>(),
        }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct FuseExportBody {
    #[serde(default)]
    target_path: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    sync_reminders: bool,
}

async fn fuse_export_recording(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let rec_id = parse_uuid_param(&id, "id")?;
    let b: FuseExportBody = read_optional_json(body, MAX_JSON_BODY).await?;
    let res = recordings_service(&state)?
        .fuse_and_export_to_knowledge(
            user.workspace_id,
            user.id,
            rec_id,
            &b.target_path,
            &b.folder,
            b.sync_reminders,
        )
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({
            "recording": res.recording,
            "page_id": res.page_id,
            "path": res.path,
            "created": res.created,
            "reminders_created": res.reminders_created.iter().map(cal_reminder_json).collect::<Vec<_>>(),
        }),
    ))
}

// ===========================================================================
// 6. Messaging Bridge routes
// ===========================================================================

async fn get_msgbridge_config(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = msgbridge_service(&state);
    let cfg = svc.get_config(user.workspace_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "config": cfg,
            "transports": svc.health(),
        }),
    ))
}

async fn update_msgbridge_config(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut cfg: MsgBridgeConfig = read_json(body, MAX_JSON_BODY).await?;
    cfg.workspace_id = user.workspace_id;
    let svc = msgbridge_service(&state);
    let updated = svc.update_config(cfg).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "config": updated,
            "transports": svc.health(),
        }),
    ))
}

async fn get_msgbridge_status(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = msgbridge_service(&state);
    let cfg = svc.get_config(user.workspace_id).await?;
    let pending = svc.list_pending_triage(user.workspace_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "enabled": cfg.enabled,
            "transport": cfg.transport,
            "transports": svc.health(),
            "pending_triage": pending,
        }),
    ))
}

async fn test_msgbridge(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let ext_id = msgbridge_service(&state)
        .send_test_alert(user.workspace_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e.to_string()))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "sent": true,
            "external_id": ext_id,
        }),
    ))
}

async fn list_msgbridge_triage(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let items = msgbridge_service(&state)
        .list_pending_triage(user.workspace_id)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "items": items })))
}

async fn handle_msgbridge_inbound(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let msg: InboundMessage = read_json(body, MAX_JSON_BODY).await?;
    let res = msgbridge_service(&state)
        .handle_inbound(user.workspace_id, &msg)
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn router_builds_without_panicking() {
        let _r = router();
    }

    #[test]
    fn openapi_routes_are_unique_and_relative() {
        let mut seen = BTreeSet::new();
        for &(method, path) in OPENAPI_ROUTES {
            assert!(
                path.starts_with('/'),
                "OpenAPI path must start with '/': {path}"
            );
            assert!(
                !path.starts_with("/api/v1"),
                "OpenAPI path must be relative to /api/v1: {path}"
            );
            assert!(
                seen.insert((method, path)),
                "duplicate OpenAPI route: {method} {path}"
            );
        }
        assert_eq!(seen.len(), 34);
    }

    /// `GET /calendar/free-slots?start=2026-12-07&timezone=America/Los_Angeles`
    /// starts on the person's Monday, not at 16:00 the Sunday before.
    #[test]
    fn bare_date_params_are_read_in_the_given_zone() {
        let fmt = |t: Option<DateTime<Utc>>| t.unwrap().format("%Y-%m-%dT%H:%MZ").to_string();
        let la = parse_time_param(Some("2026-12-07"), "America/Los_Angeles").unwrap();
        assert_eq!(fmt(la), "2026-12-07T08:00Z");
        let utc = parse_time_param(Some("2026-12-07"), "").unwrap();
        assert_eq!(fmt(utc), "2026-12-07T00:00Z");
        let exact = parse_time_param(Some("2026-12-07T10:00:00Z"), "Asia/Tokyo").unwrap();
        assert_eq!(fmt(exact), "2026-12-07T10:00Z");
        // DST: PDT (UTC-7) in March, PST (UTC-8) in January.
        let pdt = parse_time_param(Some("2026-03-10"), "America/Los_Angeles").unwrap();
        assert_eq!(fmt(pdt), "2026-03-10T07:00Z");
        let pst = parse_time_param(Some("2026-01-15"), "America/Los_Angeles").unwrap();
        assert_eq!(fmt(pst), "2026-01-15T08:00Z");
        assert!(parse_time_param(Some("2026-12-07"), "Not/AZone").is_err());
        assert!(parse_time_param(Some("yesterday"), "").is_err());
        assert_eq!(parse_time_param(Some("  "), "").unwrap(), None);
    }
}
