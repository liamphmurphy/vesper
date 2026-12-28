//! Other routes registered on the mux outside OpenAPI: dock chats, automations
//! triggers/templates/events, doctor, mission, message speech stream.
//! Where a handler ends in a response builder another module owns privately
//! (`toChats`, `toWorkflow`, `readAllInbox`), the handler asks that module's
//! router in-process (see [`dispatch`]) instead of copying the logic, so both
//! routes answer with the same shape.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::Row;
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use uuid::Uuid;
use vesper_comms::mail::service::Service as MailService;
use vesper_comms::media::providers::gemini;
use vesper_comms::media::{
    Descriptor, ErrorKind as ProviderErrorKind, ProviderError, Registry as MediaRegistry,
    ResolveError, Service as MediaService, SpeechClip, SpeechGenerator, SpeechRequest,
    register_local_mlx_placeholder,
};
use vesper_comms::msgbridge::Service as MsgBridgeService;
use vesper_comms::speech::{
    DEFAULT_PCM_RATE, MAX_WORDS as SPEECH_MAX_WORDS, cache_hash, speakable, split_lead, wav_data,
};
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_db::models::PushRequest;
use vesper_db::secrets::Service as SecretsService;
use vesper_dev::pushreq::{
    GitHub, cleanup_staged_lfs_objects, discard_with_blobs as discard_push_request_with_blobs,
};
use vesper_http_runs::routes::{chats_runs, personas_workflows};
use vesper_knowledge::artifacts::{PageChange, Service as ArtifactService};
use vesper_knowledge::wiki::Service as WikiService;
use vesper_knowledge::wiki::reviews::ReviewDecision;
use vesper_proto::error::ErrorCode;
use vesper_runner::heartbeat;
use vesper_runner::ingestguard::{Surface, scan_json};
use vesper_runner::runs::automations::{
    TriggerCreateInput, TriggerUpdateInput, automation_templates,
};
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::store::chat::{get_chat_message_by_id, get_chat_session};
use vesper_runner::store::models::ChatSession;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 4 << 20;
const SPEECH_TIMEOUT: Duration = Duration::from_secs(90);
/// Bounds a cached speech clip read back (~120 words of 24 kHz WAV is ~2-3 MB).
const MAX_SPEECH_BYTES: u64 = 16 << 20;
const SPEECH_CACHE_HEADER: &str = "private, max-age=604800";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/dock-chats",
            get(list_dock_chats).post(add_dock_chat),
        )
        .route(
            "/api/v1/automations/triggers",
            get(list_triggers).post(create_trigger),
        )
        .route(
            "/api/v1/automations/triggers/{id}",
            patch(update_trigger).delete(delete_trigger),
        )
        .route(
            "/api/v1/automations/triggers/{id}/rotate-secret",
            post(rotate_trigger_secret),
        )
        .route("/api/v1/automations/triggers/{id}/test", post(test_trigger))
        .route("/api/v1/automations/events", get(list_automation_events))
        .route("/api/v1/automations/templates", get(list_templates))
        .route(
            "/api/v1/automations/templates/{slug}/install",
            post(install_template),
        )
        .route("/api/v1/webhooks/triggers/{id}", post(webhook_trigger))
        .route("/api/v1/doctor", get(get_doctor))
        .route("/api/v1/doctor/repair", post(repair_doctor))
        .route("/api/v1/mission/push-requests", get(list_mission_pushes))
        .route("/api/v1/mission/clear", post(clear_mission))
        .route(
            "/api/v1/chats/{id}/messages/{messageId}/speech/stream",
            get(stream_chat_message_speech),
        )
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn not_found() -> ApiError {
    ApiError::from(AppError::not_found())
}

fn invalid(field: &str, message: impl Into<String>) -> ApiError {
    ApiError::from(AppError::invalid(field, message))
}

/// Parses a trimmed UUID, or a "must be a UUID" validation error on `field`.
fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| invalid(field, "must be a UUID"))
}

/// JSON with `Cache-Control: no-store`.
fn json_no_store<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn read_body(body: Body, limit: usize) -> Result<Bytes, ApiError> {
    to_bytes(body, limit)
        .await
        .map_err(|_| invalid("body", "request body too large or unreadable"))
}

/// `json.NewDecoder(r.Body).Decode(&v)` with the handler's own
/// `apperr.Invalid("body", "invalid JSON")` on failure.
async fn strict_json<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
    message: &str,
) -> Result<T, ApiError> {
    let bytes = read_body(body, limit).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid("body", message))
}

/// `_ = json.NewDecoder(r.Body).Decode(&v)`: a missing or bad body leaves the defaults.
async fn lenient_json<T: serde::de::DeserializeOwned + Default>(body: Body, limit: usize) -> T {
    match to_bytes(body, limit).await {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => T::default(),
    }
}

async fn own_chat(state: &AppState, user: &User, id: Uuid) -> Result<ChatSession, ApiError> {
    let chat = get_chat_session(&state.pool, id, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get chat session", e))?;
    match chat {
        Some(c) if c.created_by == user.id => Ok(c),
        _ => Err(not_found()),
    }
}

fn secret_box_from_env() -> Result<Option<SecretBox>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))
}

fn secrets_service(state: &AppState) -> Result<SecretsService, ApiError> {
    Ok(SecretsService::new(
        state.pool.clone(),
        secret_box_from_env()?.map(Arc::new),
    ))
}

// ---------------------------------------------------------------------------
// Dock chats
// ---------------------------------------------------------------------------

/// `dockScope`: `^(page:[0-9a-f-]{36}|app:[a-z0-9][a-z0-9_:-]{0,63})$`.
fn valid_dock_scope(scope: &str) -> Result<(), ApiError> {
    let ok = if let Some(rest) = scope.strip_prefix("page:") {
        rest.len() == 36
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
    } else if let Some(rest) = scope.strip_prefix("app:") {
        let bytes = rest.as_bytes();
        (1..=64).contains(&bytes.len())
            && (bytes[0].is_ascii_digit() || bytes[0].is_ascii_lowercase())
            && bytes[1..].iter().all(|b| {
                b.is_ascii_digit() || b.is_ascii_lowercase() || matches!(b, b'_' | b':' | b'-')
            })
    } else {
        false
    };
    if ok {
        Ok(())
    } else {
        Err(invalid("scope", "use page:<id> or app:<name>"))
    }
}

#[derive(Deserialize)]
struct DockListQuery {
    #[serde(default)]
    scope: String,
}

async fn list_dock_chats(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<DockListQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    valid_dock_scope(&q.scope)?;
    // `ListDockChats`: the person's own, not archived, most recently used first.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT c.id FROM dock_chats d JOIN chat_sessions c ON c.id = d.chat_id \
         WHERE d.workspace_id = $1 AND d.user_id = $2 AND d.scope = $3 \
           AND c.created_by = $2 AND NOT c.archived \
         ORDER BY COALESCE(c.last_message_at, d.attached_at) DESC, c.id DESC \
         LIMIT 50",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&q.scope)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list dock chats", e))?;
    let mut sessions = Vec::with_capacity(ids.len());
    for id in ids {
        sessions.push(chats_runs::own_chat(&state.pool, user, id).await?);
    }
    // The same shape as GET /chats.
    let chats = chats_runs::to_chats(&state, user, &sessions).await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "chats": chats })))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DockAddBody {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    chat_id: Uuid,
}

async fn add_dock_chat(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let bytes = read_body(body, MAX_JSON_BODY).await?;
    let input: DockAddBody = serde_json::from_slice(&bytes)
        .map_err(|e| invalid("body", format!("invalid JSON: {e}")))?;
    valid_dock_scope(&input.scope)?;
    let chat = own_chat(&state, user, input.chat_id).await?;
    sqlx::query(
        "INSERT INTO dock_chats (workspace_id, user_id, scope, chat_id) \
         SELECT c.workspace_id, c.created_by, $1, c.id FROM chat_sessions c \
         WHERE c.id = $2 AND c.workspace_id = $3 AND c.created_by = $4 \
         ON CONFLICT (user_id, scope, chat_id) DO UPDATE SET attached_at = now()",
    )
    .bind(&input.scope)
    .bind(chat.id)
    .bind(user.workspace_id)
    .bind(user.id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("add dock chat", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// Automations
// ---------------------------------------------------------------------------

async fn list_triggers(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let items = state.runs.list_triggers(user.workspace_id, user.id).await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "triggers": items })))
}

/// `runs.TriggerCreateInput` decoded so absent fields are zero values.
#[derive(Deserialize, Default)]
struct TriggerCreateBody {
    #[serde(default)]
    workflow_id: Uuid,
    #[serde(default)]
    space_id: Option<Uuid>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    filter: Option<BTreeMap<String, String>>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    cooldown_seconds: Option<i32>,
    #[serde(default)]
    max_runs_per_hour: Option<i32>,
}

async fn create_trigger(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: TriggerCreateBody = strict_json(body, MAX_JSON_BODY, "invalid JSON").await?;
    let (trigger, secret) = state
        .runs
        .create_trigger(
            user.workspace_id,
            user.id,
            TriggerCreateInput {
                workflow_id: b.workflow_id,
                space_id: b.space_id,
                name: b.name,
                kind: b.kind,
                filter: b.filter,
                enabled: b.enabled,
                cooldown_seconds: b.cooldown_seconds,
                max_runs_per_hour: b.max_runs_per_hour,
            },
        )
        .await?;
    let mut resp = json!({ "trigger": trigger });
    if !secret.is_empty() {
        resp["webhook_secret"] = json!(secret);
    }
    Ok(json_response(StatusCode::CREATED, &resp))
}

async fn update_trigger(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: TriggerUpdateInput = strict_json(body, MAX_JSON_BODY, "invalid JSON").await?;
    let trigger = state
        .runs
        .update_trigger(user.workspace_id, user.id, id, input)
        .await?;
    Ok(json_no_store(StatusCode::OK, &trigger))
}

async fn delete_trigger(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    state
        .runs
        .delete_trigger(user.workspace_id, user.id, id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn rotate_trigger_secret(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let (trigger, secret) = state
        .runs
        .rotate_trigger_secret(user.workspace_id, user.id, id)
        .await?;
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "trigger": trigger, "webhook_secret": secret }),
    ))
}

#[derive(Deserialize, Default)]
struct TestTriggerBody {
    #[serde(default)]
    payload: Option<Map<String, Value>>,
    #[serde(default)]
    dry_run: Option<bool>,
}

async fn test_trigger(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b: TestTriggerBody = lenient_json(body, MAX_JSON_BODY).await;
    let res = state
        .runs
        .test_trigger(
            user.workspace_id,
            user.id,
            id,
            b.payload,
            b.dry_run.unwrap_or(true),
        )
        .await?;
    Ok(json_no_store(StatusCode::OK, &res))
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    trigger_id: String,
    #[serde(default)]
    limit: String,
}

async fn list_automation_events(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<EventsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let raw = q.trigger_id.trim();
    let trigger_id = if raw.is_empty() {
        None
    } else {
        Some(Uuid::parse_str(raw).map_err(|_| invalid("trigger_id", "must be a UUID"))?)
    };
    // `strconv.Atoi` failures read as 0, which the service turns into the default limit.
    let limit = q.limit.parse::<i32>().unwrap_or(0);
    let items = state
        .runs
        .list_automation_events(user.workspace_id, user.id, trigger_id, limit)
        .await?;
    Ok(json_no_store(StatusCode::OK, &json!({ "events": items })))
}

async fn list_templates() -> Handled {
    Ok(json_no_store(
        StatusCode::OK,
        &json!({ "templates": automation_templates() }),
    ))
}

#[derive(Deserialize, Default)]
struct InstallTemplateBody {
    #[serde(default)]
    space_id: Option<Uuid>,
}

async fn install_template(
    State(state): State<AppState>,
    ext: Extensions,
    Path(slug): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let b: InstallTemplateBody = lenient_json(body, MAX_JSON_BODY).await;
    let (wf, trigger) = state
        .runs
        .install_automation_template(user.workspace_id, user.id, slug.trim(), b.space_id)
        .await?;
    let workflow = personas_workflows::to_workflow(&state.pool, &wf).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "workflow": workflow, "trigger": trigger }),
    ))
}

/// An error response for codes outside the OpenAPI enum.
fn raw_error(status: StatusCode, code: &str, message: &str) -> Response {
    json_response(status, &json!({ "code": code, "message": message }))
}

async fn webhook_trigger(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let id = parse_uuid(&id, "id")?;
    let header_str = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or("")
            .to_owned()
    };
    let mut secret = header_str("x-vesper-webhook-secret");
    if secret.is_empty() {
        let authz = header_str("authorization");
        if authz.len() > 7 && authz[..7].eq_ignore_ascii_case("bearer ") {
            authz[7..].trim().clone_into(&mut secret);
        }
    }
    if secret.is_empty() {
        return Ok(raw_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing X-Vesper-Webhook-Secret header",
        ));
    }
    // An empty body (or `null`) is an empty payload; anything else must be a
    // JSON object within the cap.
    let Ok(bytes) = to_bytes(body, 1 << 20).await else {
        return Ok(raw_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "webhook body exceeds 1 MiB",
        ));
    };
    let payload: Option<Map<String, Value>> = if bytes.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(p) => p,
            Err(_) => {
                return Ok(raw_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid",
                    "webhook body must be a JSON object",
                ));
            }
        }
    };
    let scan_payload = payload.clone().map_or(Value::Null, Value::Object);
    let guard = scan_json(Surface::Trigger, &scan_payload);
    if guard.blocked {
        return Ok(raw_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "ingest_guard_blocked",
            &guard.error_message(),
        ));
    }
    let dedup_key = header_str("x-vesper-dedup-key");
    match state
        .runs
        .trigger_by_webhook(id, &secret, &dedup_key, payload)
        .await
    {
        Ok(res) => Ok(json_no_store(StatusCode::OK, &res)),
        Err(err) if err.to_string().contains("invalid webhook secret") => Ok(raw_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "invalid webhook secret",
        )),
        Err(err) => Err(err.into()),
    }
}

// ---------------------------------------------------------------------------
// Doctor
// ---------------------------------------------------------------------------

/// A single diagnostic check (`doctor.Check`).
#[derive(Debug, Clone, Default, Serialize)]
pub struct DoctorCheck {
    pub id: String,
    pub name: String,
    /// `database` | `runtime` | `integrations` | `network`.
    pub category: String,
    /// `ok` | `warn` | `error`.
    pub status: String,
    pub summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repair_action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repair_label: String,
}

/// All runtime health checks in one snapshot (`doctor.Report`).
#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub overall: String,
    pub checked_at: DateTime<Utc>,
    pub host_os: String,
    /// The server's own build version (the field keeps its historical name).
    pub go_version: String,
    pub checks: Vec<DoctorCheck>,
}

const STATUS_OK: &str = "ok";
const STATUS_WARN: &str = "warn";
const STATUS_ERROR: &str = "error";

/// `doctor.ComputeOverall`: the worst status among the checks.
pub fn compute_overall(checks: &[DoctorCheck]) -> &'static str {
    let mut overall = STATUS_OK;
    for c in checks {
        match c.status.as_str() {
            STATUS_ERROR => return STATUS_ERROR,
            STATUS_WARN => overall = STATUS_WARN,
            _ => {}
        }
    }
    overall
}

fn check(id: &str, name: &str, category: &str) -> DoctorCheck {
    DoctorCheck {
        id: id.into(),
        name: name.into(),
        category: category.into(),
        ..DoctorCheck::default()
    }
}

/// `GOOS/GOARCH` spelling of the host.
fn host_os() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => other,
    };
    format!("{os}/{arch}")
}

fn msgbridge_service(state: &AppState) -> MsgBridgeService {
    MsgBridgeService::new(Some(state.pool.clone()), Vec::new())
}

fn heartbeat_service(state: &AppState) -> heartbeat::Service {
    heartbeat::Service::new(Some(state.pool.clone()), None)
}

async fn check_postgres(state: &AppState) -> DoctorCheck {
    let mut c = check("postgres", "Postgres & Schema", "database");
    let start = Instant::now();
    let probe = tokio::time::timeout(Duration::from_secs(2), async {
        sqlx::query("SELECT 1").execute(&state.pool).await?;
        let latest: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version_id), 0) FROM goose_db_version WHERE is_applied = TRUE",
        )
        .fetch_one(&state.pool)
        .await?;
        Ok::<i64, sqlx::Error>(latest)
    })
    .await;
    match probe {
        Err(_) => {
            c.status = STATUS_ERROR.into();
            c.summary = "Postgres unreachable".into();
            c.detail = "context deadline exceeded".into();
        }
        Ok(Err(e)) => {
            c.status = STATUS_ERROR.into();
            c.summary = "Schema version query failed".into();
            c.detail = e.to_string();
        }
        Ok(Ok(latest)) => {
            c.status = STATUS_OK.into();
            c.summary = format!(
                "Connected ({}ms) · migration v{latest}",
                start.elapsed().as_millis()
            );
        }
    }
    c
}

fn check_vm_runtime() -> DoctorCheck {
    let env = |k: &str| std::env::var(k).unwrap_or_default().trim().to_owned();
    let mut backend = env("RUNNER_BACKEND");
    if backend.is_empty() {
        backend = "auto".into();
    }
    let mut c = check("vm_runtime", "Runner & MicroVM Image", "runtime");
    c.status = STATUS_OK.into();
    c.summary = format!("Backend: {backend}");
    let vm_dir = env("VESPER_VM_IMAGE_DIR");
    if !vm_dir.is_empty() {
        match std::fs::metadata(&vm_dir) {
            Err(e) => {
                c.status = STATUS_WARN.into();
                c.summary = format!("Backend: {backend} (VM image dir missing)");
                c.detail = format!("Configured VESPER_VM_IMAGE_DIR {vm_dir:?} not found: {e}");
            }
            Ok(_) => c.detail = format!("MicroVM image directory present at {vm_dir}"),
        }
    }
    c
}

async fn check_local_models(state: &AppState, ws: Uuid) -> DoctorCheck {
    let mut c = check("local_models", "Local Models (Ollama / MLX)", "runtime");
    let count: Result<i64, sqlx::Error> = sqlx::query_scalar(
        "SELECT count(*) FROM local_model_providers WHERE workspace_id = $1 AND enabled = TRUE",
    )
    .bind(ws)
    .fetch_one(&state.pool)
    .await;
    match count {
        Err(e) => {
            c.status = STATUS_ERROR.into();
            c.summary = "Local model provider query failed".into();
            c.detail = e.to_string();
            return c;
        }
        Ok(n) if n > 0 => {
            c.status = STATUS_OK.into();
            c.summary = format!("{n} local provider(s) configured");
            return c;
        }
        Ok(_) => {}
    }
    // Quick non-blocking local Ollama probe (250ms timeout).
    if let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_millis(250))
        .build()
        && let Ok(resp) = client.get("http://127.0.0.1:11434/api/tags").send().await
        && resp.status() == reqwest::StatusCode::OK
    {
        c.status = STATUS_OK.into();
        c.summary = "Local Ollama reachable on 127.0.0.1:11434".into();
        return c;
    }
    c.status = STATUS_WARN.into();
    c.summary = "No local Ollama/MLX provider detected".into();
    c.detail = "Optional: start Ollama or MLX and add it in Settings → Local Models.".into();
    c
}

async fn check_tailscale() -> DoctorCheck {
    let mut c = check("tailscale", "Tailscale & Companion Network", "network");
    c.repair_action = "refresh_network".into();
    c.repair_label = "Re-probe".into();
    let net = vesper_realtime::companion::discover_network().await;
    if !net.tailscale_dns.trim().is_empty() {
        c.status = STATUS_OK.into();
        c.summary = format!("Tailscale MagicDNS: {}", net.tailscale_dns);
    } else if let Some(first) = net.lan_addresses.first() {
        c.status = STATUS_OK.into();
        c.summary = format!("LAN reachable ({first})");
        c.detail = "Tailscale not active; iOS Companion can still connect over local Wi-Fi.".into();
    } else {
        c.status = STATUS_WARN.into();
        c.summary = "Loopback only (no Tailscale or LAN IP detected)".into();
    }
    c
}

async fn check_messaging_bridge(state: &AppState, ws: Uuid) -> DoctorCheck {
    let mut c = check("messaging_bridge", "Messaging Bridge", "integrations");
    c.repair_action = "sync_needs_you".into();
    c.repair_label = "Sync Now".into();
    let bridge = msgbridge_service(state);
    let cfg = match bridge.get_config(ws).await {
        Ok(cfg) => cfg,
        Err(e) => {
            c.status = STATUS_WARN.into();
            c.summary = "Could not load Messaging Bridge config".into();
            c.detail = e.to_string();
            return c;
        }
    };
    if !cfg.enabled {
        c.status = STATUS_OK.into();
        c.summary = format!("Disabled ({})", cfg.transport);
        c.detail =
            "Enable in Settings → Messaging Bridge when you want iMessage or Signal triage.".into();
        return c;
    }
    if let Some(m) = bridge
        .health()
        .into_iter()
        .find(|h| h.name == cfg.transport)
        && !m.available
    {
        c.status = STATUS_WARN.into();
        c.summary = format!("{} enabled, transport not ready", cfg.transport);
        c.detail = m.detail;
        return c;
    }
    c.status = STATUS_OK.into();
    c.summary = format!(
        "{} ready · {} allowlisted sender(s)",
        cfg.transport,
        cfg.allowlisted_senders.len()
    );
    c
}

async fn check_heartbeat(state: &AppState, ws: Uuid) -> DoctorCheck {
    let mut c = check("heartbeat", "Heartbeat Digest", "integrations");
    c.repair_action = "run_heartbeat".into();
    c.repair_label = "Run Check".into();
    match heartbeat_service(state).get_config(ws).await {
        Err(_) => {
            c.status = STATUS_WARN.into();
            c.summary = "Could not load Heartbeat config".into();
            c.repair_action = "reseed_defaults".into();
            c.repair_label = "Re-seed".into();
        }
        Ok(cfg) => {
            c.status = STATUS_OK.into();
            c.summary = format!(
                "Threshold {}/100 · every {}m",
                cfg.urgency_threshold, cfg.interval_minutes
            );
        }
    }
    c
}

/// `doctor.Service.Run`.
async fn run_doctor(state: &AppState, ws: Uuid) -> DoctorReport {
    let checks = vec![
        check_postgres(state).await,
        check_vm_runtime(),
        check_local_models(state, ws).await,
        check_tailscale().await,
        check_messaging_bridge(state, ws).await,
        check_heartbeat(state, ws).await,
    ];
    DoctorReport {
        overall: compute_overall(&checks).into(),
        checked_at: Utc::now(),
        host_os: host_os(),
        go_version: format!("rust/vesper-http {}", env!("CARGO_PKG_VERSION")),
        checks,
    }
}

/// `doctor.Service.Repair`: a safe, idempotent action and the refreshed report;
/// the error string is shown to the person.
async fn repair_doctor_action(
    state: &AppState,
    ws: Uuid,
    action: &str,
) -> Result<(DoctorReport, &'static str), String> {
    let message = match action.trim() {
        "reseed_defaults" => {
            for (table, what) in [
                ("heartbeat_configs", "heartbeat_configs"),
                ("messaging_bridge_configs", "messaging_bridge_configs"),
            ] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO {table} (workspace_id) VALUES ($1) ON CONFLICT (workspace_id) DO NOTHING"
                )))
                .bind(ws)
                .execute(&state.pool)
                .await
                .map_err(|e| format!("reseed {what}: {e}"))?;
            }
            "Re-seeded default workspace runtime configs."
        }
        "sync_needs_you" => {
            msgbridge_service(state)
                .sync_needs_you()
                .await
                .map_err(|e| format!("sync needs_you: {e}"))?;
            "Synchronized Needs You items with Messaging Bridge."
        }
        "run_heartbeat" => {
            heartbeat_service(state)
                .run_check(ws)
                .await
                .map_err(|e| format!("run heartbeat: {e}"))?;
            "Evaluated Heartbeat Digest snapshot."
        }
        "refresh_network" => {
            let _ = vesper_realtime::companion::discover_network().await;
            "Refreshed Tailscale and LAN network discovery."
        }
        _ => return Err(format!("unknown repair action {action:?}")),
    };
    Ok((run_doctor(state, ws).await, message))
}

async fn get_doctor(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rep = run_doctor(&state, user.workspace_id).await;
    Ok(json_no_store(StatusCode::OK, &rep))
}

#[derive(Deserialize, Default)]
struct RepairBody {
    #[serde(default)]
    action: String,
}

async fn repair_doctor(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: RepairBody = strict_json(body, 16 << 10, "invalid JSON").await?;
    match repair_doctor_action(&state, user.workspace_id, &b.action).await {
        Ok((report, message)) => Ok(json_no_store(
            StatusCode::OK,
            &json!({ "message": message, "report": report }),
        )),
        Err(msg) => Err(invalid("action", msg)),
    }
}

// ---------------------------------------------------------------------------
// Mission Control
// ---------------------------------------------------------------------------

/// One pending push request as `missionPushRequestItem` encodes it: the
/// `api.PushRequest` fields (as `/chats/{id}/push-requests` answers them) plus
/// the chat it belongs to.
fn mission_push_json(r: &sqlx::postgres::PgRow) -> Value {
    let mut obj = Map::new();
    let get_str = |col: &str| r.try_get::<String, _>(col).unwrap_or_default();
    let opt_str = |col: &str| r.try_get::<Option<String>, _>(col).ok().flatten();
    let opt_uuid = |col: &str| r.try_get::<Option<Uuid>, _>(col).ok().flatten();
    let id: Uuid = r.try_get("id").unwrap_or_default();
    obj.insert("id".into(), json!(id));
    obj.insert("repository".into(), json!(get_str("repo_url")));
    obj.insert("branch".into(), json!(get_str("branch")));
    obj.insert("base_branch".into(), json!(get_str("base_branch")));
    obj.insert("base_sha".into(), json!(get_str("base_sha")));
    obj.insert("head_sha".into(), json!(get_str("head_sha")));
    obj.insert("title".into(), json!(get_str("title")));
    obj.insert("body".into(), json!(get_str("body")));
    obj.insert(
        "draft".into(),
        json!(r.try_get::<bool, _>("draft").unwrap_or(false)),
    );
    obj.insert("state".into(), json!(get_str("state")));
    obj.insert(
        "auto".into(),
        json!(r.try_get::<bool, _>("auto").unwrap_or(false)),
    );
    obj.insert(
        "commits".into(),
        r.try_get::<Value, _>("commits")
            .unwrap_or_else(|_| json!([])),
    );
    obj.insert(
        "files".into(),
        r.try_get::<Value, _>("files").unwrap_or_else(|_| json!([])),
    );
    obj.insert(
        "created_at".into(),
        json!(
            r.try_get::<DateTime<Utc>, _>("created_at")
                .unwrap_or_else(|_| Utc::now())
        ),
    );
    if let Some(v) = opt_str("pr_url") {
        obj.insert("pr_url".into(), json!(v));
    }
    if let Some(v) = r.try_get::<Option<i32>, _>("pr_number").ok().flatten() {
        obj.insert("pr_number".into(), json!(v));
    }
    if let Some(v) = opt_str("pr_state") {
        obj.insert("pr_state".into(), json!(v));
    }
    if let Some(v) = r.try_get::<Option<Value>, _>("gate_report").ok().flatten()
        && !v.is_null()
    {
        obj.insert("gate_report".into(), v);
    }
    if let Some(v) = opt_str("error") {
        obj.insert("error".into(), json!(v));
    }
    if let Some(v) = opt_uuid("run_id") {
        obj.insert("run_id".into(), json!(v));
    }
    if let Some(v) = opt_uuid("message_id") {
        obj.insert("message_id".into(), json!(v));
    }
    if let Some(v) = r
        .try_get::<Option<DateTime<Utc>>, _>("decided_at")
        .ok()
        .flatten()
    {
        obj.insert("decided_at".into(), json!(v));
    }
    let chat_id: Uuid = r.try_get("chat_id").unwrap_or_default();
    obj.insert("chat_id".into(), json!(chat_id));
    obj.insert("chat_title".into(), json!(get_str("chat_title")));
    if let Some(v) = opt_uuid("space_id") {
        obj.insert("space_id".into(), json!(v));
    }
    Value::Object(obj)
}

/// `ListPendingPushRequests`: open requests across the person's chats, newest first.
async fn pending_push_rows(
    state: &AppState,
    user: &User,
) -> Result<Vec<sqlx::postgres::PgRow>, ApiError> {
    sqlx::query(
        "SELECT p.*, c.title AS chat_title, c.space_id AS space_id \
         FROM push_requests p JOIN chat_sessions c ON c.id = p.chat_id \
         WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.state IN ('staging', 'pending', 'pushing') \
         ORDER BY p.created_at DESC, p.id DESC LIMIT 100",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list pending push requests", e))
}

async fn list_mission_pushes(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = pending_push_rows(&state, user).await?;
    let items: Vec<Value> = rows.iter().map(mission_push_json).collect();
    Ok(json_no_store(StatusCode::OK, &json!({ "requests": items })))
}

#[derive(Deserialize, Default)]
struct MissionClearBody {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    inbox_ids: Option<Vec<String>>,
    #[serde(default)]
    push_request_ids: Option<Vec<String>>,
    #[serde(default)]
    knowledge_review_ids: Option<Vec<String>>,
    #[serde(default)]
    mail_triage_ids: Option<Vec<String>>,
}

#[derive(Default, Serialize)]
struct MissionClearResponse {
    cleared_total: usize,
    inbox_cleared_ids: Vec<String>,
    push_requests_declined: usize,
    knowledge_reviews_dismissed: usize,
    mail_triage_cleared_ids: Vec<String>,
}

/// `parseMissionUUIDSet`: at most 500 ids, deduplicated in order.
fn parse_uuid_set(
    raw: Option<&Vec<String>>,
    field: &str,
) -> Result<(Option<HashSet<Uuid>>, Vec<Uuid>), ApiError> {
    let Some(raw) = raw else {
        return Ok((None, Vec::new()));
    };
    if raw.len() > 500 {
        return Err(invalid(field, "at most 500 ids"));
    }
    let mut set = HashSet::with_capacity(raw.len());
    let mut list = Vec::with_capacity(raw.len());
    for s in raw {
        let id =
            Uuid::parse_str(s.trim()).map_err(|_| invalid(field, format!("invalid UUID {s:?}")))?;
        if set.insert(id) {
            list.push(id);
        }
    }
    Ok((Some(set), list))
}

fn is_conflict(err: &AppError) -> bool {
    matches!(err, AppError::Conflict { .. })
}

async fn clear_mission(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let bytes = read_body(body, MAX_JSON_BODY).await?;
    let input: MissionClearBody = if bytes.iter().all(u8::is_ascii_whitespace) {
        MissionClearBody::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|_| invalid("body", "invalid JSON body"))?
    };
    let out = clear_mission_queue(&state, user, input).await?;
    Ok(json_no_store(StatusCode::OK, &out))
}

/// `Server.clearMissionQueue`.
async fn clear_mission_queue(
    state: &AppState,
    user: &User,
    input: MissionClearBody,
) -> Result<MissionClearResponse, ApiError> {
    let ws = user.workspace_id;
    let scope = match input.scope.trim().to_lowercase().as_str() {
        "" => "all".to_owned(),
        s @ ("all" | "inbox" | "pushes" | "knowledge" | "mail") => s.to_owned(),
        _ => {
            return Err(invalid(
                "scope",
                "must be all, inbox, pushes, knowledge, or mail",
            ));
        }
    };
    let mut out = MissionClearResponse::default();

    // 1. Inbox items (mark read/done; non-destructive and reversible).
    if input.inbox_ids.is_some() || scope == "all" || scope == "inbox" {
        let req = super::companion_auth::ReadAllInboxReq {
            ids: input.inbox_ids.clone(),
            scope: Some("all".to_owned()),
            space_id: None,
        };
        let cleared = super::companion_auth::read_all_inbox(state, user, &req).await?;
        out.inbox_cleared_ids = cleared;
    }

    // 2. Pending PR push requests (decline only pending requests; never cancel staging/pushing).
    if input.push_request_ids.is_some() || scope == "all" || scope == "pushes" {
        let (target, _) = parse_uuid_set(input.push_request_ids.as_ref(), "push_request_ids")?;
        if input.push_request_ids.is_none() || target.as_ref().is_some_and(|t| !t.is_empty()) {
            let rows = pending_push_rows(state, user).await?;
            let secrets = secrets_service(state)?;
            for row in &rows {
                let row_state: String = row.try_get("state").unwrap_or_default();
                if row_state != "pending" {
                    continue;
                }
                let id: Uuid = row.try_get("id").unwrap_or_default();
                if let Some(t) = &target
                    && !t.contains(&id)
                {
                    continue;
                }
                let declined: Option<PushRequest> = sqlx::query_as(
                    "UPDATE push_requests SET state = 'declined', decided_at = now() \
                     WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND state = 'pending' \
                     RETURNING *",
                )
                .bind(id)
                .bind(ws)
                .bind(user.id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|e| ApiError::internal("decline push request", e))?;
                let Some(declined) = declined else { continue };
                match secrets.reveal(ws, "git:pat").await {
                    Ok(token) if !token.is_empty() => {
                        let gh = GitHub::with_base_url(
                            std::env::var("GITHUB_API_URL").unwrap_or_default(),
                            token,
                        );
                        discard_push_request_with_blobs(&gh, Some(&state.blobs), &declined).await;
                    }
                    Ok(_) | Err(AppError::NotFound | AppError::NoSecretsKey(_)) => {
                        let staged_lfs =
                            vesper_core::lfs::parse_staged_lfs_objects(&declined.lfs_objects);
                        if !staged_lfs.is_empty() {
                            cleanup_staged_lfs_objects(&state.blobs, &staged_lfs).await;
                        }
                    }
                    Err(e) => return Err(e.into()),
                }
                let mut conn = state
                    .pool
                    .acquire()
                    .await
                    .map_err(|e| ApiError::internal("acquire connection", e))?;
                if let Err(e) = sync_coordinator_child_state(&mut conn, declined.chat_id).await {
                    tracing::warn!(chat = %declined.chat_id, err = %e, "sync coordinator child state after mission clear push decline");
                }
                out.push_requests_declined += 1;
            }
        }
    }

    // 3. Pending Knowledge reviews (dismiss without modifying page content: direct
    // published edits are acknowledged as-is, unapplied suggestions are rejected).
    if input.knowledge_review_ids.is_some() || scope == "all" || scope == "knowledge" {
        let (target, _) =
            parse_uuid_set(input.knowledge_review_ids.as_ref(), "knowledge_review_ids")?;
        if input.knowledge_review_ids.is_none() || target.as_ref().is_some_and(|t| !t.is_empty()) {
            // The Knowledge services' futures aren't `Send`, so they run on their own local set.
            let (state, user, target) = (state.clone(), user.clone(), target.clone());
            let handle = tokio::runtime::Handle::current();
            out.knowledge_reviews_dismissed = tokio::task::spawn_blocking(move || {
                let local = tokio::task::LocalSet::new();
                handle.block_on(local.run_until(dismiss_knowledge_reviews(
                    &state,
                    &user,
                    target.as_ref(),
                )))
            })
            .await
            .map_err(|e| ApiError::internal("dismiss knowledge reviews", e))??;
        }
    }

    // 4. Mail Butler triage log entries (dismiss from Mission Control, reversible & preserving history).
    if input.mail_triage_ids.is_some() || scope == "all" || scope == "mail" {
        let (_, list) = parse_uuid_set(input.mail_triage_ids.as_ref(), "mail_triage_ids")?;
        let mail = MailService::new(state.pool.clone(), secret_box_from_env()?.map(Arc::new));
        let cleared = mail
            .clear_triage_log(ws, user.id, &list, input.mail_triage_ids.is_some())
            .await?;
        out.mail_triage_cleared_ids = cleared.iter().map(Uuid::to_string).collect();
    }

    out.cleared_total = out.inbox_cleared_ids.len()
        + out.push_requests_declined
        + out.knowledge_reviews_dismissed
        + out.mail_triage_cleared_ids.len();
    Ok(out)
}

/// Step 3 of `clearMissionQueue`; returns how many reviews were dismissed.
async fn dismiss_knowledge_reviews(
    state: &AppState,
    user: &User,
    target: Option<&HashSet<Uuid>>,
) -> Result<usize, ApiError> {
    let ws = user.workspace_id;
    let wiki = WikiService::new(
        state.pool.clone(),
        ArtifactService {
            pool: state.pool.clone(),
            blobs: Some(Arc::clone(&state.blobs)),
            bucket: ARTIFACT_BUCKET.to_owned(),
        },
    );
    // `ListPendingKnowledgeReviews`.
    let reviews = sqlx::query(
        "SELECT v.id, v.artifact_id, v.state, v.review_state, v.changes \
         FROM artifact_versions v JOIN artifacts a ON a.id = v.artifact_id \
         WHERE a.workspace_id = $1 AND a.type = 'note' AND a.audience <> 'agent' \
           AND artifact_visible(a.audience, a.owner_user_id, $2::uuid) \
           AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending')) \
         ORDER BY v.created_at DESC, v.id DESC LIMIT 100",
    )
    .bind(ws)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list pending knowledge reviews", e))?;

    let mut dismissed = 0;
    for rv in reviews {
        let id: Uuid = rv.try_get("id").unwrap_or_default();
        if let Some(t) = target
            && !t.contains(&id)
        {
            continue;
        }
        let artifact_id: Uuid = rv.try_get("artifact_id").unwrap_or_default();
        let version_state: String = rv.try_get("state").unwrap_or_default();
        let review_state: Option<String> = rv.try_get("review_state").ok().flatten();
        let raw_changes: Option<Value> = rv.try_get("changes").ok().flatten();
        let changes: Vec<PageChange> = raw_changes
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let pending: Vec<i32> = changes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.state.is_empty() || c.state.eq_ignore_ascii_case("pending"))
            .map(|(i, c)| {
                if c.index == 0 && i > 0 {
                    i32::try_from(i).unwrap_or(0)
                } else {
                    c.index
                }
            })
            .collect();
        let outcome: Result<(), AppError> = if !pending.is_empty() {
            // Direct published edits: accept acknowledges without changing page
            // content. Unapplied suggestions: reject dismisses it.
            let accept = version_state == "published";
            let decisions: Vec<ReviewDecision> = pending
                .iter()
                .map(|&index| ReviewDecision {
                    index,
                    accept,
                    reason: String::new(),
                })
                .collect();
            wiki.resolve_changes(ws, user.id, artifact_id, id, &decisions)
                .await
                .map(|_| ())
        } else if version_state == "suggested" {
            wiki.decide_suggestion(ws, user.id, id, false)
                .await
                .map(|_| ())
        } else if version_state == "published" && review_state.as_deref() == Some("pending") {
            sqlx::query(
                "UPDATE artifact_versions v SET changes = $1, review_state = 'approved' \
                 FROM artifacts a WHERE v.id = $2 AND a.id = v.artifact_id AND a.workspace_id = $3 \
                   AND artifact_visible(a.audience, a.owner_user_id, $4::uuid)",
            )
            .bind(raw_changes)
            .bind(id)
            .bind(ws)
            .bind(user.id)
            .execute(&state.pool)
            .await
            .map(|_| ())
            .map_err(AppError::internal)
        } else {
            continue;
        };
        match outcome {
            Ok(()) => dismissed += 1,
            Err(e) if is_conflict(&e) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(dismissed)
}

// ---------------------------------------------------------------------------
// Message speech stream
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct SpeechQuery {
    #[serde(default)]
    part: Option<String>,
}

fn default_media_registry() -> Arc<MediaRegistry> {
    let reg = MediaRegistry::new();
    gemini::register(&reg, gemini::Options::default());
    register_local_mlx_placeholder(&reg);
    Arc::new(reg)
}

struct ResolvedSpeech {
    words: usize,
    text: String,
    voice: String,
    style: String,
    key: String,
    generator: Arc<dyn SpeechGenerator>,
}

/// `Server.resolveChatSpeech`.
async fn resolve_chat_speech(
    state: &AppState,
    user: &User,
    chat_id: Uuid,
    message_id: Uuid,
    part: Option<&str>,
) -> Result<ResolvedSpeech, ApiError> {
    let c = own_chat(state, user, chat_id).await?;
    let msg = get_chat_message_by_id(&state.pool, message_id, c.id)
        .await
        .map_err(|e| ApiError::internal("get chat message", e))?
        .ok_or_else(not_found)?;
    if msg.role != "assistant" {
        return Err(invalid("messageId", "only replies are spoken"));
    }
    let conflict = |m: String| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, m);
    // The reply's author speaks, else the chat's host.
    let Some(persona_id) = msg.persona_id.or(c.persona_id) else {
        return Err(conflict(
            "The built-in Assistant has no voice. Give a persona one in Settings → Personas."
                .into(),
        ));
    };
    let Some(p) = vesper_runner::personas::store::get_persona(
        &state.pool,
        persona_id,
        user.workspace_id,
        user.id,
    )
    .await
    .map_err(|e| ApiError::internal("get persona", e))?
    else {
        return Err(conflict(
            "This reply's persona was deleted, so it has no voice.".into(),
        ));
    };
    if p.voice_mode == "off" {
        return Err(conflict(format!(
            "{}'s voice is off. Turn it on in Settings → Personas.",
            p.name
        )));
    }

    let (mut text, mut words) = speakable(&msg.body_md, SPEECH_MAX_WORDS);
    // A part lets the client play the lead while the rest is still being voiced.
    if let Some(raw) = part.map(str::trim).filter(|s| !s.is_empty()) {
        let (lead, rest) = split_lead(&text);
        text = match raw {
            "lead" => lead,
            "rest" => rest,
            _ => return Err(invalid("part", "part is lead or rest")),
        };
        words = text.split_whitespace().count();
        if words == 0 {
            return Err(invalid(
                "part",
                "this part of the reply has nothing to speak",
            ));
        }
    }
    if words == 0 {
        return Err(invalid("messageId", "this reply has no prose to speak"));
    }

    let (generator, desc) = resolve_speech(state, user.workspace_id).await?;
    // The key covers everything that changes the audio, so a new voice or style
    // speaks afresh while a replay is served from storage.
    let hash = cache_hash(&desc.id, &p.voice_name, &p.voice_style, &text);
    let key = format!("speech/{}/{}/{hash}.wav", c.id, msg.id);
    Ok(ResolvedSpeech {
        words,
        text,
        voice: p.voice_name,
        style: p.voice_style,
        key,
        generator,
    })
}

async fn resolve_speech(
    state: &AppState,
    ws: Uuid,
) -> Result<(Arc<dyn SpeechGenerator>, Descriptor), ApiError> {
    let svc = MediaService::new(
        state.pool.clone(),
        Some(secrets_service(state)?),
        Some(default_media_registry()),
    );
    svc.resolve_speech(ws).await.map_err(|e| match e {
        ResolveError::Provider(pe) => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, pe.message)
        }
        ResolveError::App(ae) => ApiError::from(ae),
    })
}

/// `writeSpeechError`: a quota or rate-limit refusal is 429 with when to retry,
/// anything else a 409 the clients can show.
fn speech_error_response(pe: &ProviderError) -> Response {
    if matches!(
        pe.kind,
        ProviderErrorKind::Quota | ProviderErrorKind::RateLimit
    ) {
        let mut resp = raw_error(StatusCode::TOO_MANY_REQUESTS, "conflict", &pe.message);
        if !pe.retry_after.is_zero() {
            let secs = pe.retry_after.as_secs() + u64::from(pe.retry_after.subsec_nanos() > 0);
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        return resp;
    }
    ApiError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        pe.message.clone(),
    )
    .into_response()
}

fn stream_headers(words: usize, rate: u32) -> HeaderMap {
    let rate = if rate == 0 { DEFAULT_PCM_RATE } else { rate };
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&format!("audio/L16; rate={rate}; channels=1")) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&words.to_string()) {
        h.insert(HeaderName::from_static("x-speech-words"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&rate.to_string()) {
        h.insert(HeaderName::from_static("x-speech-sample-rate"), v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(SPEECH_CACHE_HEADER),
    );
    h
}

enum SpeechMsg {
    Chunk(Vec<u8>, u32),
    Done(Result<(), ProviderError>),
}

/// Streams the reply's speech as raw 16-bit mono PCM (`audio/L16`) while it is
/// synthesized, or from the cached clip when this reply was spoken before.
async fn stream_chat_message_speech(
    State(state): State<AppState>,
    Path((id, message_id)): Path<(String, String)>,
    Query(q): Query<SpeechQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = Uuid::parse_str(&id).map_err(|_| invalid("id", "invalid chat id"))?;
    let message_id =
        Uuid::parse_str(&message_id).map_err(|_| invalid("messageId", "invalid message id"))?;
    let res = resolve_chat_speech(&state, user, chat_id, message_id, q.part.as_deref()).await?;

    match state.blobs.get(ARTIFACT_BUCKET, &res.key).await {
        Ok(obj) => {
            let mut buf = Vec::new();
            obj.body
                .take(MAX_SPEECH_BYTES)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| ApiError::internal("read cached speech", e))?;
            let (pcm, rate) = match wav_data(&buf) {
                Some((pcm, rate)) => (pcm.to_vec(), rate),
                None => (buf, DEFAULT_PCM_RATE),
            };
            return Ok((StatusCode::OK, stream_headers(res.words, rate), pcm).into_response());
        }
        Err(BlobError::NotFound) => {}
        Err(e) => return Err(ApiError::internal("get cached speech", e)),
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<SpeechMsg>();
    let blobs = Arc::clone(&state.blobs);
    let key = res.key.clone();
    let words = res.words;
    let ResolvedSpeech {
        text,
        voice,
        style,
        generator,
        ..
    } = res;
    tokio::spawn(async move {
        let req = SpeechRequest {
            text,
            voice,
            style,
            model: String::new(),
        };
        let generated: Result<SpeechClip, ProviderError> =
            match tokio::time::timeout(SPEECH_TIMEOUT, async {
                if let Some(streaming) = Arc::clone(&generator).as_streaming() {
                    let chunk_tx = tx.clone();
                    streaming
                        .stream_speech(
                            req,
                            Some(Box::new(move |chunk| {
                                if chunk.pcm.is_empty() {
                                    return Ok(());
                                }
                                chunk_tx
                                    .send(SpeechMsg::Chunk(chunk.pcm, chunk.sample_rate))
                                    .map_err(|_| {
                                        ProviderError::new(
                                            "speech",
                                            ProviderErrorKind::Unknown,
                                            "client closed the stream",
                                        )
                                    })
                            })),
                        )
                        .await
                } else {
                    let clip = generator.generate_speech(req).await?;
                    let (pcm, rate) = match wav_data(&clip.data) {
                        Some((pcm, rate)) => (pcm.to_vec(), rate),
                        None => (clip.data.clone(), DEFAULT_PCM_RATE),
                    };
                    if !pcm.is_empty() {
                        let _ = tx.send(SpeechMsg::Chunk(pcm, rate));
                    }
                    Ok(clip)
                }
            })
            .await
            {
                Ok(r) => r,
                Err(_) => Err(ProviderError::new(
                    "speech",
                    ProviderErrorKind::Unknown,
                    "speech generation timed out",
                )),
            };
        match generated {
            Ok(clip) => {
                let _ = tx.send(SpeechMsg::Done(Ok(())));
                drop(tx);
                if !clip.data.is_empty() {
                    let ct = if clip.content_type.is_empty() {
                        "audio/wav"
                    } else {
                        clip.content_type.as_str()
                    };
                    if let Err(e) = blobs
                        .put(
                            ARTIFACT_BUCKET,
                            &key,
                            clip.data.as_slice(),
                            clip.data.len() as u64,
                            ct,
                        )
                        .await
                    {
                        tracing::warn!(key = %key, err = %e, "cache reply speech");
                    }
                }
            }
            Err(pe) => {
                let _ = tx.send(SpeechMsg::Done(Err(pe)));
            }
        }
    });

    // Headers wait for the first audio, so a refusal before any audio is still a real error status.
    match rx.recv().await {
        Some(SpeechMsg::Chunk(first, rate)) => {
            let body_stream = stream::unfold(Some((Some(first), rx)), |st| async move {
                let (pending, mut rx) = st?;
                if let Some(b) = pending {
                    return Some((Ok::<_, std::io::Error>(Bytes::from(b)), Some((None, rx))));
                }
                match rx.recv().await {
                    Some(SpeechMsg::Chunk(b, _)) => Some((Ok(Bytes::from(b)), Some((None, rx)))),
                    // A failure after the first audio just ends the stream.
                    Some(SpeechMsg::Done(_)) | None => None,
                }
            });
            Ok((
                StatusCode::OK,
                stream_headers(words, rate),
                Body::from_stream(body_stream),
            )
                .into_response())
        }
        Some(SpeechMsg::Done(Err(pe))) => Ok(speech_error_response(&pe)),
        Some(SpeechMsg::Done(Ok(()))) | None => Ok(StatusCode::OK.into_response()),
    }
}
