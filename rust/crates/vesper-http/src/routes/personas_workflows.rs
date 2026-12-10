//! Personas, persona avatars & characters, persona dock, workflows,
//! scheduled tasks, capability profiles, and heartbeat HTTP routes.
//!
//! Ported from:
//! - `server/internal/httpapi/personas.go`
//! - `server/internal/httpapi/persona_avatar.go`
//! - `server/internal/httpapi/persona_dock.go`
//! - `server/internal/httpapi/workflows.go`
//! - `server/internal/httpapi/scheduled.go`
//! - `server/internal/httpapi/capability_profiles.go`
//! - `server/internal/httpapi/heartbeat.go`

use std::collections::HashMap;
use std::io::Cursor;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;
use vesper_db::identity::User;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use vesper_proto::error::ErrorCode;
use vesper_runner::capprofile;
use vesper_runner::chatmodels::key_secret;
use vesper_runner::heartbeat;
use vesper_runner::personas::avatar::{
    AVATAR_TYPES, AvatarCheckError, MAX_AVATAR_BYTES, avatar_key, avatar_too_large, check_avatar,
};
use vesper_runner::personas::character::check_character_svg;
use vesper_runner::personas::prgates_policy::{Policy as PrGatesPolicy, parse_policy};
use vesper_runner::personas::{self, NewInput, Owner, Patch, Persona};
use vesper_runner::runs::schedule::Schedule;
use vesper_runner::runs::scheduled::ScheduledTaskInput;
use vesper_runner::runs::workflow::{WorkflowDecision, WorkflowEdit, WorkflowStart};
use vesper_runner::runs::workflow_graph::{WorkflowGraph, parse_workflow_graph, validate_workflow};
use vesper_runner::runs::workflow_images::{WorkflowImage, workflow_images_by_node};
use vesper_runner::store::chat_spaces;
use vesper_runner::store::models::{ScheduledTask, Workflow, WorkflowProposal, WorkflowRun};
use vesper_runner::store::scheduled_tasks;
use vesper_runner::store::workflows as qw;
use vesper_runner::vmdeps::{PersonaConfig as VmDepsConfig, parse_persona_config};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const ARTIFACT_BUCKET: &str = "artifacts";
const DOCK_LAST_LINE_MAX: usize = 120;
/// Overhead allowed around the 1 MiB avatar payload for multipart headers/boundaries.
const MAX_AVATAR_MULTIPART_BYTES: usize = MAX_AVATAR_BYTES + (64 << 10);

/// OpenAPI-relative `(method, path)` entries mounted by this module
/// (paths relative to `/api/v1`, matching `api/openapi.yaml` verbatim).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // Personas
    ("GET", "/personas"),
    ("POST", "/personas"),
    ("GET", "/personas/{id}"),
    ("PATCH", "/personas/{id}"),
    ("DELETE", "/personas/{id}"),
    ("POST", "/personas/{id}/default"),
    // Persona avatars & animated characters
    ("GET", "/personas/{id}/avatar"),
    ("PUT", "/personas/{id}/avatar"),
    ("DELETE", "/personas/{id}/avatar"),
    ("PUT", "/personas/{id}/character"),
    ("DELETE", "/personas/{id}/character"),
    // Persona dock & read cursor
    ("GET", "/persona-dock"),
    ("POST", "/chats/{id}/read"),
    // Workflows & workflow runs
    ("GET", "/workflows"),
    ("POST", "/workflows"),
    ("GET", "/workflows/{id}"),
    ("PATCH", "/workflows/{id}"),
    ("DELETE", "/workflows/{id}"),
    ("POST", "/workflows/{id}/publish"),
    ("POST", "/workflows/{id}/proposals/{proposalId}/{action}"),
    ("GET", "/workflow-runs"),
    ("GET", "/workflow-runs/{id}"),
    ("GET", "/workflow-runs/{id}/images/{imageId}/content"),
    ("POST", "/workflow-runs/{id}/gate"),
    ("POST", "/workflow-runs/{id}/stop"),
    ("GET", "/chats/{id}/workflows"),
    ("POST", "/chats/{id}/workflows"),
    // Scheduled tasks
    ("GET", "/scheduled-tasks"),
    ("POST", "/scheduled-tasks"),
    ("PUT", "/scheduled-tasks/{id}"),
    ("DELETE", "/scheduled-tasks/{id}"),
    ("POST", "/scheduled-tasks/{id}/run"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        // Personas
        .route("/api/v1/personas", get(list_personas).post(create_persona))
        .route(
            "/api/v1/personas/{id}",
            get(get_persona)
                .patch(update_persona)
                .delete(delete_persona),
        )
        .route("/api/v1/personas/{id}/default", post(set_default_persona))
        // Persona avatars & characters
        .route(
            "/api/v1/personas/{id}/avatar",
            get(get_persona_avatar)
                .put(upload_persona_avatar)
                .delete(delete_persona_avatar),
        )
        .route(
            "/api/v1/personas/{id}/character",
            put(set_persona_character).delete(delete_persona_character),
        )
        // Persona dock & read cursor
        .route("/api/v1/persona-dock", get(get_persona_dock))
        .route("/api/v1/chats/{id}/read", post(mark_chat_read))
        // Workflows & workflow runs
        .route(
            "/api/v1/workflows",
            get(list_workflows).post(create_workflow),
        )
        .route(
            "/api/v1/workflows/{id}",
            get(get_workflow)
                .patch(update_workflow)
                .delete(delete_workflow),
        )
        .route("/api/v1/workflows/{id}/publish", post(publish_workflow))
        .route(
            "/api/v1/workflows/{id}/proposals/{proposalId}/{action}",
            post(resolve_workflow_proposal),
        )
        .route("/api/v1/workflow-runs", get(list_workflow_runs))
        .route("/api/v1/workflow-runs/{id}", get(get_workflow_run))
        .route(
            "/api/v1/workflow-runs/{id}/images/{imageId}/content",
            get(get_workflow_run_image_content),
        )
        .route(
            "/api/v1/workflow-runs/{id}/gate",
            post(decide_workflow_gate),
        )
        .route("/api/v1/workflow-runs/{id}/stop", post(stop_workflow_run))
        .route(
            "/api/v1/chats/{id}/workflows",
            get(list_chat_workflow_runs).post(start_chat_workflow),
        )
        // Scheduled tasks
        .route(
            "/api/v1/scheduled-tasks",
            get(list_scheduled_tasks).post(create_scheduled_task),
        )
        .route(
            "/api/v1/scheduled-tasks/{id}",
            put(update_scheduled_task).delete(delete_scheduled_task),
        )
        .route("/api/v1/scheduled-tasks/{id}/run", post(run_scheduled_task))
        // Capability profiles (non-OpenAPI mux routes)
        .route("/api/v1/capability-profiles", get(list_capability_profiles))
        .route(
            "/api/v1/capability-profiles/assign",
            put(assign_capability_profile),
        )
        // Heartbeat (non-OpenAPI mux routes)
        .route(
            "/api/v1/heartbeat/config",
            get(get_heartbeat_config).put(update_heartbeat_config),
        )
        .route("/api/v1/heartbeat/run", post(run_heartbeat))
        .route("/api/v1/heartbeat/digests", get(list_heartbeat_digests))
}

// ============================================================================
// Common helpers
// ============================================================================

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be a UUID",
            field,
        )
    })
}

fn decode_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    if body.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "body",
        ));
    }
    serde_json::from_slice(body).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "invalid JSON",
            "body",
        )
    })
}

fn persona_owner(user: &User) -> Owner {
    Owner {
        workspace_id: user.workspace_id,
        user_id: user.id,
    }
}

fn persona_service(state: &AppState) -> personas::Service {
    personas::Service {
        pool: state.pool.clone(),
    }
}

fn db_err(what: &str, err: sqlx::Error) -> ApiError {
    ApiError::internal(what, err)
}

async fn delete_avatar_blob(blobs: &vesper_core::blob::Store, key: Option<&str>) {
    let Some(key) = key else {
        return;
    };
    if let Err(err) = blobs.delete(ARTIFACT_BUCKET, key).await {
        tracing::warn!(key = %key, err = %err, "delete persona avatar");
    }
}

fn avatar_check_err(err: AvatarCheckError) -> ApiError {
    match err {
        AvatarCheckError::App(e) => ApiError::from(e),
        AvatarCheckError::Refused(ae) => {
            let status =
                StatusCode::from_u16(ae.status).unwrap_or(StatusCode::UNSUPPORTED_MEDIA_TYPE);
            ApiError::with_field(status, ErrorCode::Invalid, ae.msg, "file")
        }
    }
}

// ============================================================================
// Personas
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersonaCapabilitiesDto {
    code: bool,
    images: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    personas: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    svg: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connectors: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersonaVoiceDto {
    mode: String,
    name: String,
    style: String,
}

#[derive(Debug, Clone, Serialize)]
struct PersonaSummaryDto {
    id: Uuid,
    name: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_character: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    capabilities: Option<PersonaCapabilitiesDto>,
}

#[derive(Debug, Clone, Serialize)]
struct PersonaDto {
    id: Uuid,
    name: String,
    in_chat_list: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggest_followups: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_effort: Option<String>,
    tone: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    character_svg: Option<String>,
    voice: PersonaVoiceDto,
    custom_instructions: String,
    capabilities: PersonaCapabilitiesDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_gates: Option<PrGatesPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vm_deps: Option<VmDepsConfig>,
    repos: Vec<String>,
    is_default: bool,
    chat_count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<DateTime<Utc>>,
    revision: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct PersonaListDto {
    personas: Vec<PersonaDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_persona_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct NewPersonaReq {
    name: String,
    tone: Option<String>,
    color: Option<String>,
    custom_instructions: Option<String>,
    is_default: Option<bool>,
    capabilities: Option<PersonaCapabilitiesDto>,
    repos: Option<Vec<String>>,
    default_harness: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
    suggest_followups: Option<bool>,
    code_mode: Option<bool>,
    pr_gates: Option<Value>,
    vm_deps: Option<VmDepsConfig>,
}

#[derive(Debug, Deserialize)]
struct PersonaPatchReq {
    revision: i64,
    name: Option<String>,
    tone: Option<String>,
    color: Option<String>,
    custom_instructions: Option<String>,
    capabilities: Option<PersonaCapabilitiesDto>,
    repos: Option<Vec<String>>,
    in_chat_list: Option<bool>,
    suggest_followups: Option<bool>,
    code_mode: Option<bool>,
    default_harness: Option<String>,
    default_model: Option<String>,
    default_effort: Option<String>,
    voice_mode: Option<String>,
    voice_name: Option<String>,
    voice_style: Option<String>,
    pr_gates: Option<Value>,
    vm_deps: Option<VmDepsConfig>,
}

#[derive(Debug, Deserialize)]
struct DeletePersonaQuery {
    revision: Option<i64>,
}

fn persona_avatar_url(p: &Persona) -> Option<String> {
    p.avatar_key
        .as_ref()
        .map(|_| format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision))
}

fn to_persona_capabilities(p: &Persona) -> PersonaCapabilitiesDto {
    PersonaCapabilitiesDto {
        code: p.can_code,
        images: p.can_generate_images,
        image_engine: Some(p.image_engine.clone()),
        personas: Some(p.can_create_personas),
        svg: Some(p.can_create_svgs),
        workflows: Some(p.can_create_workflows),
        connectors: Some(p.can_create_connectors),
    }
}

fn to_persona_summary(p: &Persona) -> PersonaSummaryDto {
    PersonaSummaryDto {
        id: p.id,
        name: p.name.clone(),
        color: p.color.clone(),
        avatar_url: persona_avatar_url(p),
        has_character: p.character_svg.as_ref().map(|_| true),
        capabilities: Some(to_persona_capabilities(p)),
    }
}

fn to_persona_voice(p: &Persona) -> PersonaVoiceDto {
    PersonaVoiceDto {
        mode: p.voice_mode.clone(),
        name: p.voice_name.clone(),
        style: p.voice_style.clone(),
    }
}

fn parse_pr_gates_input(raw: Option<Value>) -> Result<Option<PrGatesPolicy>, ApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let mut policy: PrGatesPolicy = serde_json::from_value(val).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("invalid PR gate settings: {e}"),
            "pr_gates",
        )
    })?;
    policy.normalize()?;
    Ok(Some(policy))
}

#[derive(sqlx::FromRow)]
struct PersonaChatCountRow {
    persona_id: Uuid,
    n: i32,
}

async fn persona_chat_counts(pool: &PgPool, ids: &[Uuid]) -> Result<HashMap<Uuid, i32>, ApiError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<PersonaChatCountRow> = sqlx::query_as(
        "SELECT c.persona_id::uuid AS persona_id, count(*)::int AS n
         FROM chat_sessions c
         WHERE c.persona_id = ANY($1::uuid[]) AND NOT c.hidden
           AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id = c.space_id AND sp.app IS NOT NULL)
         GROUP BY c.persona_id",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err("persona chat counts", e))?;
    Ok(rows.into_iter().map(|r| (r.persona_id, r.n)).collect())
}

async fn to_personas(pool: &PgPool, rows: &[Persona]) -> Result<Vec<PersonaDto>, ApiError> {
    let ids: Vec<Uuid> = rows.iter().map(|p| p.id).collect();
    let counts = persona_chat_counts(pool, &ids).await?;
    let mut out = Vec::with_capacity(rows.len());
    for p in rows {
        let vm_bytes = serde_json::to_vec(&p.vm_deps).unwrap_or_default();
        let vm_deps = parse_persona_config(&vm_bytes, p.can_code);
        let pr_gates = parse_policy(&p.pr_gates);
        let (default_harness, default_model) =
            if !p.default_harness.is_empty() && !p.default_model.is_empty() {
                (
                    Some(p.default_harness.clone()),
                    Some(p.default_model.clone()),
                )
            } else {
                (None, None)
            };
        let default_effort = if p.default_effort.is_empty() {
            None
        } else {
            Some(p.default_effort.clone())
        };
        out.push(PersonaDto {
            id: p.id,
            name: p.name.clone(),
            in_chat_list: p.in_chat_list,
            suggest_followups: Some(p.suggest_followups),
            code_mode: Some(p.code_mode),
            default_harness,
            default_model,
            default_effort,
            tone: p.tone.clone(),
            color: p.color.clone(),
            avatar_url: persona_avatar_url(p),
            character_svg: p.character_svg.clone(),
            voice: to_persona_voice(p),
            custom_instructions: p.custom_instructions.clone(),
            capabilities: to_persona_capabilities(p),
            pr_gates: Some(pr_gates),
            vm_deps: Some(vm_deps),
            repos: p.repos.clone(),
            is_default: p.is_default,
            chat_count: counts.get(&p.id).copied().unwrap_or(0),
            last_used_at: p.last_used_at,
            revision: p.revision,
            created_at: p.created_at,
            updated_at: p.updated_at,
        });
    }
    Ok(out)
}

async fn to_persona(pool: &PgPool, p: &Persona) -> Result<PersonaDto, ApiError> {
    let mut items = to_personas(pool, std::slice::from_ref(p)).await?;
    items
        .pop()
        .ok_or_else(|| ApiError::internal("to_persona", "empty result"))
}

async fn list_personas(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let rows = persona_service(&state).list(persona_owner(user)).await?;
    let default_persona_id = rows.iter().find(|p| p.is_default).map(|p| p.id);
    let personas = to_personas(&state.pool, &rows).await?;
    Ok(json_response(
        StatusCode::OK,
        &PersonaListDto {
            personas,
            default_persona_id,
        },
    ))
}

async fn create_persona(
    State(state): State<AppState>,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let req: NewPersonaReq = decode_json(&body)?;
    let pr_gates = parse_pr_gates_input(req.pr_gates)?;
    let (code, images, image_engine, makers, svg, workflows, connectors) = match req.capabilities {
        Some(c) => (
            Some(c.code),
            Some(c.images),
            c.image_engine,
            c.personas,
            c.svg,
            c.workflows,
            c.connectors,
        ),
        None => (None, None, None, None, None, None, None),
    };
    let input = NewInput {
        name: req.name,
        tone: req.tone,
        color: req.color,
        instructions: req.custom_instructions,
        is_default: req.is_default.unwrap_or(false),
        code,
        images,
        personas: makers,
        svg,
        workflows,
        connectors,
        repos: req.repos,
        image_engine,
        default_harness: req.default_harness,
        default_model: req.default_model,
        default_effort: req.default_effort,
        character_svg: None,
        suggest_followups: req.suggest_followups,
        code_mode: req.code_mode,
        pr_gates,
        vm_deps: req.vm_deps,
    };
    let created = persona_service(&state)
        .create(persona_owner(user), &input)
        .await?;
    let dto = to_persona(&state.pool, &created).await?;
    Ok(json_response(StatusCode::CREATED, &dto))
}

async fn get_persona(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let p = persona_service(&state).get(persona_owner(user), id).await?;
    let dto = to_persona(&state.pool, &p).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn update_persona(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let req: PersonaPatchReq = decode_json(&body)?;
    let revision = i32::try_from(req.revision)
        .ok()
        .filter(|&r| r >= 1)
        .ok_or_else(|| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "invalid revision",
                "revision",
            )
        })?;
    let pr_gates = parse_pr_gates_input(req.pr_gates)?;
    let (code, images, image_engine, makers, svg, workflows, connectors) = match req.capabilities {
        Some(c) => (
            Some(c.code),
            Some(c.images),
            c.image_engine,
            c.personas,
            c.svg,
            c.workflows,
            c.connectors,
        ),
        None => (None, None, None, None, None, None, None),
    };
    let patch = Patch {
        revision,
        name: req.name,
        tone: req.tone,
        color: req.color,
        instructions: req.custom_instructions,
        code,
        images,
        personas: makers,
        svg,
        workflows,
        connectors,
        repos: req.repos,
        image_engine,
        in_chat_list: req.in_chat_list,
        suggest_followups: req.suggest_followups,
        code_mode: req.code_mode,
        default_harness: req.default_harness,
        default_model: req.default_model,
        default_effort: req.default_effort,
        voice_mode: req.voice_mode,
        voice_name: req.voice_name,
        voice_style: req.voice_style,
        pr_gates,
        vm_deps: req.vm_deps,
    };
    let updated = persona_service(&state)
        .update(persona_owner(user), id, &patch)
        .await?;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn delete_persona(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    Query(query): Query<DeletePersonaQuery>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let rev = match query.revision {
        Some(r) => {
            let v = i32::try_from(r).ok().filter(|&v| v >= 1).ok_or_else(|| {
                ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "invalid revision",
                    "revision",
                )
            })?;
            Some(v)
        }
        None => None,
    };
    let deleted = persona_service(&state)
        .delete(persona_owner(user), id, rev)
        .await?;
    delete_avatar_blob(&state.blobs, deleted.avatar_key.as_deref()).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn set_default_persona(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let updated = persona_service(&state)
        .set_default(persona_owner(user), id)
        .await?;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

// ============================================================================
// Persona Avatars & Animated SVG Characters
// ============================================================================

#[derive(Debug, Deserialize)]
struct SetCharacterReq {
    character_svg: String,
    fallback_png_base64: Option<String>,
}

fn extract_multipart_boundary(headers: &HeaderMap) -> Option<String> {
    let ct = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let lower = ct.to_ascii_lowercase();
    if !lower.starts_with("multipart/form-data") {
        return None;
    }
    for part in ct.split(';').skip(1) {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("boundary") {
            let unquoted = v.trim().trim_matches('"').to_owned();
            if !unquoted.is_empty() {
                return Some(unquoted);
            }
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_part_form_name(headers_raw: &str) -> Option<String> {
    for line in headers_raw.split("\r\n") {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        for param in v.split(';').skip(1) {
            let Some((pk, pv)) = param.trim().split_once('=') else {
                continue;
            };
            if pk.trim().eq_ignore_ascii_case("name") {
                return Some(pv.trim().trim_matches('"').to_owned());
            }
        }
    }
    None
}

/// Reads the single `file` part from a `multipart/form-data` body, matching
/// Go's `readAvatar` (at most `MAX_AVATAR_BYTES`, rejecting other fields).
async fn read_multipart_avatar(headers: &HeaderMap, body: Body) -> Result<Vec<u8>, ApiError> {
    let boundary = extract_multipart_boundary(headers).ok_or_else(|| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        )
    })?;
    let bytes = to_bytes(body, MAX_AVATAR_MULTIPART_BYTES)
        .await
        .map_err(|_| {
            let ae = avatar_too_large();
            ApiError::with_field(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::Invalid,
                ae.msg,
                "file",
            )
        })?;

    let delim = format!("--{boundary}");
    let delim_bytes = delim.as_bytes();
    let Some(start_idx) = find_bytes(&bytes, delim_bytes) else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "file",
        ));
    };
    let mut rest = &bytes[start_idx + delim_bytes.len()..];
    if rest.starts_with(b"--") {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "file",
        ));
    }
    if let Some(after_crlf) = rest.strip_prefix(b"\r\n") {
        rest = after_crlf;
    } else if let Some(after_lf) = rest.strip_prefix(b"\n") {
        rest = after_lf;
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        ));
    }

    let (hdr_bytes, after_hdrs) = if let Some(pos) = find_bytes(rest, b"\r\n\r\n") {
        (&rest[..pos], &rest[pos + 4..])
    } else if let Some(pos) = find_bytes(rest, b"\n\n") {
        (&rest[..pos], &rest[pos + 2..])
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        ));
    };

    let hdr_str = std::str::from_utf8(hdr_bytes).map_err(|_| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        )
    })?;
    let name = parse_part_form_name(hdr_str).unwrap_or_default();
    if name != "file" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("send only the file field (got {name:?})"),
            "file",
        ));
    }

    let next_crlf_delim = format!("\r\n--{boundary}");
    let next_lf_delim = format!("\n--{boundary}");
    let file_slice = if let Some(end) = find_bytes(after_hdrs, next_crlf_delim.as_bytes()) {
        &after_hdrs[..end]
    } else if let Some(end) = find_bytes(after_hdrs, next_lf_delim.as_bytes()) {
        &after_hdrs[..end]
    } else {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "malformed multipart form",
            "body",
        ));
    };

    if file_slice.len() > MAX_AVATAR_BYTES {
        let ae = avatar_too_large();
        return Err(ApiError::with_field(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            ae.msg,
            "file",
        ));
    }
    Ok(file_slice.to_vec())
}

fn decode_fallback_png(b64: Option<&str>) -> Result<Option<(Vec<u8>, &'static str)>, ApiError> {
    let Some(raw) = b64.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let raw = raw.strip_prefix("data:image/png;base64,").unwrap_or(raw);
    if (raw.len() / 4) * 3 > MAX_AVATAR_BYTES + 4 {
        let ae = avatar_too_large();
        return Err(ApiError::with_field(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            ae.msg,
            "fallback_png_base64",
        ));
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|_| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "invalid base64 PNG",
                "fallback_png_base64",
            )
        })?;
    let ct = match check_avatar(&decoded) {
        Ok(ct) => ct,
        Err(AvatarCheckError::Refused(ae)) => {
            let status = if ae.status == 413 {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::UNPROCESSABLE_ENTITY
            };
            return Err(ApiError::with_field(
                status,
                ErrorCode::Invalid,
                ae.msg,
                "fallback_png_base64",
            ));
        }
        Err(AvatarCheckError::App(e)) => return Err(ApiError::from(e)),
    };
    if ct != "image/png" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "fallback avatar must be a PNG",
            "fallback_png_base64",
        ));
    }
    Ok(Some((decoded, ct)))
}

async fn upload_persona_avatar(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let owner = persona_owner(user);
    // 404 before reading the body for someone else's persona.
    let _ = persona_service(&state).get(owner, id).await?;

    let bytes = read_multipart_avatar(&headers, body).await?;
    let ct = check_avatar(&bytes).map_err(avatar_check_err)?;
    let key = avatar_key(owner, id);
    let size = u64::try_from(bytes.len()).unwrap_or(0);
    state
        .blobs
        .put(ARTIFACT_BUCKET, &key, Cursor::new(bytes), size, ct)
        .await
        .map_err(|e| ApiError::internal("put persona avatar", e))?;

    let (updated, old_key) = match persona_service(&state)
        .set_avatar(owner, id, Some(&key), Some(ct))
        .await
    {
        Ok(res) => res,
        Err(err) => {
            delete_avatar_blob(&state.blobs, Some(&key)).await;
            return Err(ApiError::from(err));
        }
    };
    delete_avatar_blob(&state.blobs, old_key.as_deref()).await;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn get_persona_avatar(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let p = persona_service(&state).get(persona_owner(user), id).await?;
    let (Some(key), Some(ct)) = (p.avatar_key.as_deref(), p.avatar_content_type.as_deref()) else {
        return Err(ApiError::from(AppError::NotFound));
    };
    if !AVATAR_TYPES.contains(&ct) {
        return Err(ApiError::from(AppError::NotFound));
    }
    let mut obj = match state.blobs.get(ARTIFACT_BUCKET, key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(ApiError::from(AppError::NotFound)),
        Err(e) => return Err(ApiError::internal("get persona avatar", e)),
    };
    let mut buf = Vec::with_capacity(usize::try_from(obj.content_length).unwrap_or(0));
    obj.body
        .read_to_end(&mut buf)
        .await
        .map_err(|e| ApiError::internal("read persona avatar", e))?;

    let ct_header = HeaderValue::from_str(ct)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let len_header = HeaderValue::from_str(&buf.len().to_string())
        .unwrap_or_else(|_| HeaderValue::from_static("0"));
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ct_header),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; sandbox"),
            ),
            (
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline"),
            ),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400"),
            ),
            (header::CONTENT_LENGTH, len_header),
        ],
        buf,
    )
        .into_response())
}

async fn delete_persona_avatar(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let (updated, old_key) = persona_service(&state)
        .set_avatar(persona_owner(user), id, None, None)
        .await?;
    delete_avatar_blob(&state.blobs, old_key.as_deref()).await;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn set_persona_character(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let req: SetCharacterReq = decode_json(&body)?;
    let owner = persona_owner(user);
    let _ = persona_service(&state).get(owner, id).await?;
    let checked = check_character_svg(&req.character_svg)?;
    let fallback = decode_fallback_png(req.fallback_png_base64.as_deref())?;

    let mut uploaded_key: Option<String> = None;
    let mut uploaded_ct: Option<&'static str> = None;
    if let Some((png_bytes, ct)) = fallback {
        let key = avatar_key(owner, id);
        let size = u64::try_from(png_bytes.len()).unwrap_or(0);
        state
            .blobs
            .put(ARTIFACT_BUCKET, &key, Cursor::new(png_bytes), size, ct)
            .await
            .map_err(|e| ApiError::internal("put character fallback", e))?;
        uploaded_key = Some(key);
        uploaded_ct = Some(ct);
    }

    let (updated, old_key) = match persona_service(&state)
        .set_character(owner, id, &checked, uploaded_key.as_deref(), uploaded_ct)
        .await
    {
        Ok(res) => res,
        Err(err) => {
            delete_avatar_blob(&state.blobs, uploaded_key.as_deref()).await;
            return Err(ApiError::from(err));
        }
    };
    delete_avatar_blob(&state.blobs, old_key.as_deref()).await;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn delete_persona_character(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let (updated, old_key) = persona_service(&state)
        .clear_character(persona_owner(user), id)
        .await?;
    delete_avatar_blob(&state.blobs, old_key.as_deref()).await;
    let dto = to_persona(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

// ============================================================================
// Persona Dock & Mark Chat Read
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PersonaDockState {
    Working,
    Replied,
    NeedsYou,
}

impl PersonaDockState {
    fn rank(self) -> u8 {
        match self {
            Self::Working => 0,
            Self::Replied => 1,
            Self::NeedsYou => 2,
        }
    }
}

#[derive(Debug, Serialize)]
struct PersonaDockChatDto {
    id: Uuid,
    title: String,
    state: PersonaDockState,
    harness: String,
    unread: i32,
    last_line: String,
    last_seq: i64,
    waiting_approval: bool,
    last_activity_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct PersonaDockEntryDto {
    persona: PersonaSummaryDto,
    state: PersonaDockState,
    unread: i32,
    last_activity_at: DateTime<Utc>,
    chats: Vec<PersonaDockChatDto>,
}

#[derive(Debug, Serialize)]
struct SpaceChatActivityDto {
    id: Uuid,
    space_id: Uuid,
    title: String,
    state: PersonaDockState,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<DateTime<Utc>>,
    last_activity_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct UsageWindowDto {
    id: String,
    kind: String,
    label: String,
    used_percent: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct HarnessActivityDto {
    harness: String,
    label: String,
    connected: bool,
    running: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    limited_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    usage_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage_checked_at: Option<DateTime<Utc>>,
    usage_checking: bool,
    windows: Vec<UsageWindowDto>,
}

#[derive(Debug, Serialize)]
struct PersonaDockDto {
    personas: Vec<PersonaDockEntryDto>,
    space_chats: Vec<SpaceChatActivityDto>,
    harnesses: Vec<HarnessActivityDto>,
}

#[derive(Debug, Deserialize)]
struct MarkChatReadReq {
    seq: i64,
}

#[derive(sqlx::FromRow)]
struct PersonaDockChatRow {
    id: Uuid,
    title: String,
    state: String,
    persona_id: Option<Uuid>,
    speaker_persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
    last_activity_at: DateTime<Utc>,
    turn_started_at: DateTime<Utc>,
    harness: String,
    unread: i32,
    waiting_approval: bool,
    last_persona_id: Option<Uuid>,
    last_body: String,
    last_seq: i64,
}

#[derive(sqlx::FromRow)]
struct ActiveHarnessRunRow {
    harness: String,
    runs: i32,
}

#[derive(sqlx::FromRow)]
struct ActiveProviderLimitRow {
    harness: String,
    until: DateTime<Utc>,
}

fn dock_last_line(body: &str) -> String {
    let trimmed = body.trim();
    let last = trimmed.rsplit('\n').next().unwrap_or("").trim();
    let chars: Vec<char> = last.chars().collect();
    if chars.len() > DOCK_LAST_LINE_MAX {
        let prefix: String = chars[..DOCK_LAST_LINE_MAX].iter().collect();
        format!("{prefix}…")
    } else {
        last.to_owned()
    }
}

fn dock_persona(c: &PersonaDockChatRow) -> Option<Uuid> {
    if c.state == "running" {
        return c.speaker_persona_id.or(c.persona_id);
    }
    c.last_persona_id.or(c.persona_id)
}

fn dock_state(c: &PersonaDockChatRow) -> PersonaDockState {
    let line = dock_last_line(&c.last_body);
    if c.waiting_approval {
        PersonaDockState::NeedsYou
    } else if c.state == "running" {
        PersonaDockState::Working
    } else if c.unread > 0 && line.ends_with('?') {
        PersonaDockState::NeedsYou
    } else {
        PersonaDockState::Replied
    }
}

fn build_persona_dock(
    rows: &[PersonaDockChatRow],
    by_id: &HashMap<Uuid, Persona>,
) -> Vec<PersonaDockEntryDto> {
    let mut out: Vec<PersonaDockEntryDto> = Vec::new();
    let mut at: HashMap<Uuid, usize> = HashMap::new();
    for c in rows {
        let Some(id) = dock_persona(c) else {
            continue;
        };
        let Some(p) = by_id.get(&id) else {
            continue;
        };
        let idx = match at.get(&id).copied() {
            Some(i) => i,
            None => {
                let i = out.len();
                at.insert(id, i);
                out.push(PersonaDockEntryDto {
                    persona: to_persona_summary(p),
                    state: PersonaDockState::Working,
                    unread: 0,
                    last_activity_at: c.last_activity_at,
                    chats: Vec::new(),
                });
                i
            }
        };
        let state = dock_state(c);
        if let Some(entry) = out.get_mut(idx) {
            entry.unread += c.unread;
            if state.rank() > entry.state.rank() {
                entry.state = state;
            }
            entry.chats.push(PersonaDockChatDto {
                id: c.id,
                title: c.title.clone(),
                state,
                harness: c.harness.clone(),
                unread: c.unread,
                last_line: dock_last_line(&c.last_body),
                last_seq: c.last_seq,
                waiting_approval: c.waiting_approval,
                last_activity_at: c.last_activity_at,
            });
        }
    }
    out
}

fn build_space_chats(
    rows: &[PersonaDockChatRow],
    by_id: &HashMap<Uuid, Persona>,
) -> Vec<SpaceChatActivityDto> {
    let mut out = Vec::new();
    for c in rows {
        let state = dock_state(c);
        let Some(space_id) = c.space_id else {
            continue;
        };
        if state == PersonaDockState::Replied {
            continue;
        }
        let persona = dock_persona(c)
            .and_then(|id| by_id.get(&id))
            .map(to_persona_summary);
        out.push(SpaceChatActivityDto {
            id: c.id,
            space_id,
            title: c.title.clone(),
            state,
            persona,
            started_at: (state == PersonaDockState::Working).then_some(c.turn_started_at),
            last_activity_at: c.last_activity_at,
        });
    }
    out.sort_by(|a, b| {
        let a_work = a.state == PersonaDockState::Working;
        let b_work = b.state == PersonaDockState::Working;
        if a_work != b_work {
            return if a_work {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        if a_work {
            b.started_at.cmp(&a.started_at)
        } else {
            b.last_activity_at.cmp(&a.last_activity_at)
        }
    });
    out
}

fn usage_window_kind_str(kind: vesper_runner::usage::Kind) -> String {
    match kind {
        vesper_runner::usage::Kind::Session => "session".to_owned(),
        vesper_runner::usage::Kind::Weekly => "weekly".to_owned(),
        vesper_runner::usage::Kind::Other => "other".to_owned(),
    }
}

async fn harness_activity(state: &AppState, ws: Uuid) -> Result<Vec<HarnessActivityDto>, ApiError> {
    const ORB_HARNESSES: [(&str, &str); 3] = [
        (HARNESS_CLAUDE_CODE, "Claude"),
        (HARNESS_CODEX, "Codex"),
        (HARNESS_ANTIGRAVITY, "Antigravity"),
    ];

    let running: Vec<ActiveHarnessRunRow> = sqlx::query_as(
        "SELECT harness, count(*)::int AS runs FROM runs
         WHERE workspace_id = $1 AND state IN ('starting', 'running')
         GROUP BY harness ORDER BY harness",
    )
    .bind(ws)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("active harness runs", e))?;

    let limits: Vec<ActiveProviderLimitRow> = sqlx::query_as(
        "SELECT harness, until FROM provider_limits
         WHERE workspace_id = $1 AND until > now()",
    )
    .bind(ws)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("active provider limits", e))?;

    let mut readings: std::collections::HashMap<String, vesper_runner::usage::Snapshot> =
        std::collections::HashMap::new();
    let mut checking: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    if let Some(usage) = &state.usage {
        readings = usage.readings(ws).await.map_err(ApiError::from)?;
        usage.refresh(ws, &readings).await;
        checking = usage.checking(ws).await.map_err(ApiError::from)?;
    }

    let mut out = Vec::with_capacity(ORB_HARNESSES.len());
    for (h, label) in ORB_HARNESSES {
        let connected = if !state.runs.require_harness_key {
            true
        } else {
            let name = key_secret(h);
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM secrets WHERE workspace_id = $1 AND name = $2)",
            )
            .bind(ws)
            .bind(name)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| db_err("secret exists", e))?
        };
        let run_count = running
            .iter()
            .find(|r| r.harness == h)
            .map_or(0, |r| r.runs);
        let limited_until = limits.iter().find(|l| l.harness == h).map(|l| l.until);
        let usage_checking = checking.get(h).copied().unwrap_or(false);
        let (plan, usage_available, usage_checked_at, windows) = if let Some(snap) = readings.get(h)
        {
            let plan = (!snap.plan.is_empty()).then(|| snap.plan.clone());
            let usage_available = snap.available && !snap.windows.is_empty();
            let windows = snap
                .windows
                .iter()
                .map(|w| UsageWindowDto {
                    id: w.id.clone(),
                    kind: usage_window_kind_str(w.kind),
                    label: w.label.clone(),
                    used_percent: ((w.used_percent * 10.0).round() / 10.0) as f32,
                    resets_at: w.resets_at,
                })
                .collect();
            (plan, usage_available, Some(snap.observed_at), windows)
        } else {
            (None, false, None, Vec::new())
        };
        out.push(HarnessActivityDto {
            harness: h.to_owned(),
            label: label.to_owned(),
            connected,
            running: run_count,
            limited_until,
            plan,
            usage_available,
            usage_checked_at,
            usage_checking,
            windows,
        });
    }
    Ok(out)
}

async fn get_persona_dock(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let rows: Vec<PersonaDockChatRow> = sqlx::query_as(
        "WITH candidates AS (
           SELECT c.id FROM chat_sessions c
           WHERE c.workspace_id = $1 AND c.created_by = $2 AND NOT c.archived AND NOT c.hidden
             AND (c.state = 'running' OR c.last_assistant_seq > c.last_read_seq)
           UNION
           SELECT pp.chat_id AS id FROM persona_proposals pp WHERE pp.state = 'pending'
           UNION
           SELECT pcp.chat_id AS id FROM persona_character_proposals pcp WHERE pcp.state = 'pending'
           UNION
           SELECT pgp.chat_id AS id FROM pr_gate_proposals pgp WHERE pgp.state = 'pending'
           UNION
           SELECT ar.chat_id AS id FROM approval_requests ar WHERE ar.chat_id IS NOT NULL AND ar.state = 'pending'
         )
         SELECT c.id, c.title, c.state, c.persona_id, c.speaker_persona_id, c.space_id,
           coalesce(c.last_message_at, c.created_at)::timestamptz AS last_activity_at,
           coalesce((SELECT t.started_at FROM run_turns t WHERE t.run_id = c.current_run_id AND t.status = 'running' ORDER BY t.seq DESC LIMIT 1),
             c.last_message_at, c.created_at)::timestamptz AS turn_started_at,
           coalesce((SELECT r.harness FROM runs r WHERE r.id = c.current_run_id), c.harness)::text AS harness,
           u.unread, p.waiting_approval, l.persona_id AS last_persona_id,
           coalesce(l.body_md, '')::text AS last_body, coalesce(l.seq, 0)::bigint AS last_seq
         FROM candidates cand
         JOIN chat_sessions c ON c.id = cand.id
         CROSS JOIN LATERAL (
           SELECT count(*)::int AS unread FROM chat_messages m
           WHERE m.session_id = c.id AND m.role = 'assistant' AND m.seq > c.last_read_seq
         ) u
         CROSS JOIN LATERAL (
           SELECT coalesce(
             EXISTS(SELECT 1 FROM persona_proposals pp WHERE pp.chat_id = c.id AND pp.state = 'pending')
             OR EXISTS(SELECT 1 FROM persona_character_proposals pcp WHERE pcp.chat_id = c.id AND pcp.state = 'pending')
             OR EXISTS(SELECT 1 FROM pr_gate_proposals pgp WHERE pgp.chat_id = c.id AND pgp.state = 'pending')
             OR EXISTS(SELECT 1 FROM approval_requests ar WHERE ar.chat_id = c.id AND ar.state = 'pending'),
             false
           )::bool AS waiting_approval
         ) p
         LEFT JOIN LATERAL (
           SELECT m.persona_id, m.body_md, m.seq FROM chat_messages m
           WHERE m.session_id = c.id AND m.role = 'assistant' ORDER BY m.seq DESC LIMIT 1
         ) l ON true
         WHERE c.workspace_id = $1 AND c.created_by = $2 AND NOT c.archived AND NOT c.hidden
           AND NOT EXISTS (SELECT 1 FROM chat_spaces sp WHERE sp.id = c.space_id AND sp.app IS NOT NULL)
           AND (c.state = 'running' OR u.unread > 0 OR p.waiting_approval)
         ORDER BY last_activity_at DESC",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("persona dock chats", e))?;

    let mut ids = Vec::new();
    for c in &rows {
        if let Some(id) = dock_persona(c)
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    let mut by_id: HashMap<Uuid, Persona> = HashMap::new();
    if !ids.is_empty() {
        let found: Vec<Persona> = sqlx::query_as(
            "SELECT * FROM personas
             WHERE id = ANY($1::uuid[]) AND workspace_id = $2 AND user_id = $3",
        )
        .bind(&ids)
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| db_err("personas by ids", e))?;
        for p in found {
            by_id.insert(p.id, p);
        }
    }

    let harnesses = harness_activity(&state, user.workspace_id).await?;
    Ok(json_response(
        StatusCode::OK,
        &PersonaDockDto {
            personas: build_persona_dock(&rows, &by_id),
            space_chats: build_space_chats(&rows, &by_id),
            harnesses,
        },
    ))
}

async fn own_chat_exists(
    pool: &PgPool,
    chat_id: Uuid,
    ws: Uuid,
    user_id: Uuid,
) -> Result<(), ApiError> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(chat_id)
    .bind(ws)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| db_err("own chat lookup", e))?;
    if found.is_none() {
        return Err(ApiError::from(AppError::NotFound));
    }
    Ok(())
}

async fn mark_chat_read(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&raw_id, "id")?;
    let req: MarkChatReadReq = decode_json(&body)?;
    own_chat_exists(&state.pool, chat_id, user.workspace_id, user.id).await?;
    sqlx::query(
        "UPDATE chat_sessions c SET last_read_seq = least($2::bigint, m.top)
         FROM (SELECT coalesce(max(seq), 0) AS top FROM chat_messages WHERE session_id = $1) m
         WHERE c.id = $1 AND c.last_read_seq < least($2::bigint, m.top)",
    )
    .bind(chat_id)
    .bind(req.seq)
    .execute(&state.pool)
    .await
    .map_err(|e| db_err("mark chat read", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ============================================================================
// Workflows & Workflow Runs
// ============================================================================

#[derive(Debug, Serialize)]
struct WorkflowIssueDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    node: Option<String>,
    message: String,
}

#[derive(Debug, Serialize)]
struct WorkflowProposalDto {
    id: Uuid,
    summary: String,
    graph: WorkflowGraph,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub(crate) struct WorkflowDto {
    id: Uuid,
    name: String,
    description: String,
    draft: WorkflowGraph,
    issues: Vec<WorkflowIssueDto>,
    published_version: i32,
    unpublished_changes: bool,
    proposals: Vec<WorkflowProposalDto>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct WorkflowsDto {
    workflows: Vec<WorkflowDto>,
}

#[derive(Debug, Deserialize)]
struct NewWorkflowReq {
    name: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WorkflowPatchReq {
    name: Option<String>,
    description: Option<String>,
    graph: Option<Value>,
}

#[derive(Debug, Serialize)]
struct WorkflowImageDto {
    id: Uuid,
    node_id: String,
    attempt: i32,
    filename: String,
    content_type: String,
    size_bytes: i64,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct WorkflowStepDto {
    node_id: String,
    attempt: i32,
    state: String,
    output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_run_id: Option<Uuid>,
    decision: String,
    note: String,
    check_result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<Vec<WorkflowImageDto>>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct WorkflowCheckAttemptDto {
    node_id: String,
    attempt: i32,
    result: String,
    output: String,
    note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct WorkflowRunDto {
    id: Uuid,
    chat_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<Uuid>,
    name: String,
    version: i32,
    graph: WorkflowGraph,
    input: String,
    state: String,
    error: String,
    steps: Vec<WorkflowStepDto>,
    check_attempts: Vec<WorkflowCheckAttemptDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    images: Option<Vec<WorkflowImageDto>>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct WorkflowRunsDto {
    runs: Vec<WorkflowRunDto>,
}

#[derive(Debug, Deserialize)]
struct StartChatWorkflowReq {
    workflow_id: Uuid,
    input: String,
    message_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct WorkflowGateDecisionReq {
    node_id: String,
    decision: String,
    note: Option<String>,
}

#[derive(sqlx::FromRow)]
struct CheckAttemptRow {
    node_id: String,
    attempt: i32,
    check_result: String,
    output: String,
    note: String,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct WorkflowRunImageRow {
    filename: String,
    content_type: String,
    size_bytes: i64,
    blob_key: String,
}

pub(crate) async fn to_workflow(pool: &PgPool, w: &Workflow) -> Result<WorkflowDto, ApiError> {
    let parsed = parse_workflow_graph(&w.draft)?;
    let issues = validate_workflow(&parsed)
        .into_iter()
        .map(|i| WorkflowIssueDto {
            node: (!i.node.is_empty()).then_some(i.node),
            message: i.message,
        })
        .collect();
    let unpublished_changes = match &w.published {
        Some(pub_raw) => {
            let published = parse_workflow_graph(pub_raw)?;
            let a = serde_json::to_string(&parsed).unwrap_or_default();
            let b = serde_json::to_string(&published).unwrap_or_default();
            a != b
        }
        None => true,
    };
    let pending: Vec<WorkflowProposal> = sqlx::query_as(
        "SELECT * FROM workflow_proposals WHERE workflow_id = $1 AND state = 'pending' ORDER BY created_at",
    )
    .bind(w.id)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err("list pending workflow proposals", e))?;
    let mut proposals = Vec::with_capacity(pending.len());
    for p in pending {
        let g = parse_workflow_graph(&p.graph)?;
        proposals.push(WorkflowProposalDto {
            id: p.id,
            summary: p.summary,
            graph: g,
            created_at: p.created_at,
        });
    }
    Ok(WorkflowDto {
        id: w.id,
        name: w.name.clone(),
        description: w.description.clone(),
        draft: parsed,
        issues,
        published_version: w.published_version,
        unpublished_changes,
        proposals,
        updated_at: w.updated_at,
    })
}

fn to_workflow_images(rows: &[WorkflowImage]) -> Vec<WorkflowImageDto> {
    rows.iter()
        .map(|im| WorkflowImageDto {
            id: im.id,
            node_id: im.node_id.clone(),
            attempt: im.attempt,
            filename: im.filename.clone(),
            content_type: im.content_type.clone(),
            size_bytes: im.size_bytes,
            created_at: im.created_at,
        })
        .collect()
}

async fn to_workflow_run(pool: &PgPool, r: &WorkflowRun) -> Result<WorkflowRunDto, ApiError> {
    let graph = parse_workflow_graph(&r.graph)?;
    let rows = qw::latest_workflow_steps(pool, r.id)
        .await
        .map_err(|e| db_err("latest workflow steps", e))?;
    let all = qw::list_workflow_run_images(pool, r.id)
        .await
        .map_err(|e| db_err("list workflow run images", e))?;
    let carried = workflow_images_by_node(&graph, &rows, &all);

    let mut steps = Vec::with_capacity(rows.len());
    for st in rows {
        let images = carried
            .get(&st.node_id)
            .filter(|v| !v.is_empty())
            .map(|v| to_workflow_images(v));
        steps.push(WorkflowStepDto {
            node_id: st.node_id,
            attempt: st.attempt,
            state: st.state,
            output: st.output,
            agent_run_id: st.agent_run_id,
            decision: st.decision,
            note: st.note,
            check_result: st.check_result,
            images,
            created_at: st.created_at,
            finished_at: st.finished_at,
        });
    }

    let checks: Vec<CheckAttemptRow> = sqlx::query_as(
        "SELECT node_id, attempt, check_result, output, note, finished_at
         FROM workflow_steps
         WHERE run_id = $1 AND check_result <> '' AND state IN ('done', 'stale')
         ORDER BY attempt, created_at",
    )
    .bind(r.id)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err("list workflow check attempts", e))?;
    let check_attempts = checks
        .into_iter()
        .map(|c| WorkflowCheckAttemptDto {
            node_id: c.node_id,
            attempt: c.attempt,
            result: c.check_result,
            output: c.output,
            note: c.note,
            finished_at: c.finished_at,
        })
        .collect();

    Ok(WorkflowRunDto {
        id: r.id,
        chat_id: r.chat_id,
        workflow_id: r.workflow_id,
        message_id: r.message_id,
        name: r.name.clone(),
        version: r.version,
        graph,
        input: r.input.clone(),
        state: r.state.clone(),
        error: r.error.clone(),
        steps,
        check_attempts,
        images: (!all.is_empty()).then(|| to_workflow_images(&all)),
        created_at: r.created_at,
        finished_at: r.finished_at,
    })
}

async fn to_workflow_runs(
    pool: &PgPool,
    rows: &[WorkflowRun],
) -> Result<WorkflowRunsDto, ApiError> {
    let mut runs = Vec::with_capacity(rows.len());
    for r in rows {
        runs.push(to_workflow_run(pool, r).await?);
    }
    Ok(WorkflowRunsDto { runs })
}

async fn list_workflows(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let rows: Vec<Workflow> = sqlx::query_as(
        "SELECT * FROM workflows WHERE workspace_id = $1 AND user_id = $2 ORDER BY updated_at DESC, id LIMIT 200",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("list workflows", e))?;
    let mut workflows = Vec::with_capacity(rows.len());
    for w in &rows {
        workflows.push(to_workflow(&state.pool, w).await?);
    }
    Ok(json_response(StatusCode::OK, &WorkflowsDto { workflows }))
}

async fn create_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let req: NewWorkflowReq = decode_json(&body)?;
    let w = state
        .runs
        .create_workflow(
            user.workspace_id,
            user.id,
            &req.name,
            req.description.as_deref().unwrap_or(""),
        )
        .await?;
    let dto = to_workflow(&state.pool, &w).await?;
    Ok(json_response(StatusCode::CREATED, &dto))
}

async fn get_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let w = qw::get_workflow(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("get workflow", e))?
        .ok_or_else(|| ApiError::from(AppError::NotFound))?;
    let dto = to_workflow(&state.pool, &w).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn update_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let req: WorkflowPatchReq = decode_json(&body)?;
    let graph = req.graph.as_ref().map(parse_workflow_graph).transpose()?;
    let w = state
        .runs
        .save_workflow(
            user.workspace_id,
            user.id,
            id,
            WorkflowEdit {
                name: req.name,
                description: req.description,
                graph,
            },
        )
        .await?;
    let dto = to_workflow(&state.pool, &w).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn delete_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let res =
        sqlx::query("DELETE FROM workflows WHERE id = $1 AND workspace_id = $2 AND user_id = $3")
            .bind(id)
            .bind(user.workspace_id)
            .bind(user.id)
            .execute(&state.pool)
            .await
            .map_err(|e| db_err("delete workflow", e))?;
    if res.rows_affected() == 0 {
        return Err(ApiError::from(AppError::NotFound));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn publish_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let w = state
        .runs
        .publish_workflow(user.workspace_id, user.id, id)
        .await?;
    let dto = to_workflow(&state.pool, &w).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn resolve_workflow_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((raw_id, raw_proposal_id, action)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let proposal_id = parse_uuid(&raw_proposal_id, "proposalId")?;
    let apply = match action.as_str() {
        "apply" => true,
        "discard" => false,
        _ => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "action must be apply or discard",
                "action",
            ));
        }
    };
    let w = state
        .runs
        .resolve_workflow_proposal(user.workspace_id, user.id, id, proposal_id, apply)
        .await?;
    let dto = to_workflow(&state.pool, &w).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn list_workflow_runs(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let rows: Vec<WorkflowRun> = sqlx::query_as(
        "SELECT * FROM workflow_runs WHERE workspace_id = $1 AND user_id = $2 ORDER BY created_at DESC, id DESC LIMIT 100",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("list workflow runs", e))?;
    let dto = to_workflow_runs(&state.pool, &rows).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn get_workflow_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let run = qw::get_workflow_run(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("get workflow run", e))?
        .ok_or_else(|| ApiError::from(AppError::NotFound))?;
    let dto = to_workflow_run(&state.pool, &run).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn get_workflow_run_image_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path((raw_id, raw_image_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let run_id = parse_uuid(&raw_id, "id")?;
    let image_id = parse_uuid(&raw_image_id, "imageId")?;
    let run = qw::get_workflow_run(&state.pool, run_id, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("get workflow run", e))?;
    if run.is_none() {
        return Err(ApiError::from(AppError::NotFound));
    }
    let im: WorkflowRunImageRow = sqlx::query_as(
        "SELECT filename, content_type, size_bytes, blob_key
         FROM workflow_step_images WHERE id = $1 AND run_id = $2",
    )
    .bind(image_id)
    .bind(run_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("get workflow run image", e))?
    .ok_or_else(|| ApiError::from(AppError::NotFound))?;

    let mut obj = match state.blobs.get(ARTIFACT_BUCKET, &im.blob_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(ApiError::from(AppError::NotFound)),
        Err(e) => return Err(ApiError::internal("get workflow image blob", e)),
    };
    let mut buf = Vec::with_capacity(usize::try_from(im.size_bytes).unwrap_or(0));
    obj.body
        .read_to_end(&mut buf)
        .await
        .map_err(|e| ApiError::internal("read workflow image blob", e))?;

    let safe_name: String = im
        .filename
        .chars()
        .filter(|&c| c != '"' && c != '\\' && c != '\r' && c != '\n')
        .collect();
    let disp = HeaderValue::from_str(&format!("inline; filename=\"{safe_name}\""))
        .unwrap_or_else(|_| HeaderValue::from_static("inline"));
    let ct = HeaderValue::from_str(&im.content_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let len = HeaderValue::from_str(&buf.len().to_string())
        .unwrap_or_else(|_| HeaderValue::from_static("0"));

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ct),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; sandbox"),
            ),
            (header::CONTENT_DISPOSITION, disp),
            (header::CONTENT_LENGTH, len),
        ],
        buf,
    )
        .into_response())
}

async fn decide_workflow_gate(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let req: WorkflowGateDecisionReq = decode_json(&body)?;
    let run = state
        .runs
        .decide_workflow_gate(
            user.workspace_id,
            user.id,
            id,
            WorkflowDecision {
                node_id: req.node_id,
                decision: req.decision,
                note: req.note.unwrap_or_default(),
            },
        )
        .await?;
    let dto = to_workflow_run(&state.pool, &run).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn stop_workflow_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let run = state
        .runs
        .stop_workflow_run(user.workspace_id, user.id, id)
        .await?;
    let dto = to_workflow_run(&state.pool, &run).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn list_chat_workflow_runs(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&raw_id, "id")?;
    own_chat_exists(&state.pool, chat_id, user.workspace_id, user.id).await?;
    let rows: Vec<WorkflowRun> =
        sqlx::query_as("SELECT * FROM workflow_runs WHERE chat_id = $1 ORDER BY created_at")
            .bind(chat_id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| db_err("list chat workflow runs", e))?;
    let dto = to_workflow_runs(&state.pool, &rows).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn start_chat_workflow(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid(&raw_id, "id")?;
    let req: StartChatWorkflowReq = decode_json(&body)?;
    let run = state
        .runs
        .start_workflow(
            user.workspace_id,
            user.id,
            chat_id,
            WorkflowStart {
                workflow_id: req.workflow_id,
                input: req.input,
                message_id: req.message_id,
            },
        )
        .await?;
    let dto = to_workflow_run(&state.pool, &run).await?;
    Ok(json_response(StatusCode::CREATED, &dto))
}

// ============================================================================
// Scheduled Tasks
// ============================================================================

#[derive(Debug, Deserialize)]
struct ScheduledTaskInputReq {
    revision: Option<i32>,
    name: String,
    kind: String,
    instructions: Option<String>,
    workflow_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
    chat_id: Option<Uuid>,
    connector_ids: Option<Vec<Uuid>>,
    custom_app_slug: Option<String>,
    custom_app_tool: Option<String>,
    custom_app_args: Option<Map<String, Value>>,
    frequency: String,
    weekdays: Option<Vec<i32>>,
    month_day: Option<i32>,
    #[serde(default)]
    at_time: String,
    timezone: String,
    cron: Option<String>,
    enabled: bool,
    fresh_chat_per_run: Option<bool>,
    fresh_context_per_run: Option<bool>,
    max_minutes: Option<i32>,
    max_cost_micros: Option<i64>,
}

#[derive(Debug, Serialize)]
struct ScheduledRunDto {
    id: Uuid,
    trigger: String,
    state: String,
    summary: String,
    error: String,
    cost_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trigger_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fresh_context: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    href: Option<String>,
    started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct ScheduledTaskDto {
    id: Uuid,
    name: String,
    kind: String,
    instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    connector_ids: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_app_slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_app_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_app_args: Option<Map<String, Value>>,
    frequency: String,
    weekdays: Vec<i32>,
    month_day: i32,
    at_time: String,
    timezone: String,
    cron: String,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fresh_chat_per_run: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fresh_context_per_run: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_minutes: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_cost_micros: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_run_at: Option<DateTime<Utc>>,
    upcoming: Vec<DateTime<Utc>>,
    revision: i32,
    runs: Vec<ScheduledRunDto>,
}

#[derive(Debug, Serialize)]
struct ScheduledTaskListDto {
    tasks: Vec<ScheduledTaskDto>,
}

#[derive(sqlx::FromRow)]
struct CustomAppSlugRow {
    id: Uuid,
    slug: String,
}

fn to_scheduled_input(req: ScheduledTaskInputReq) -> ScheduledTaskInput {
    ScheduledTaskInput {
        revision: req.revision.unwrap_or(0),
        name: req.name,
        kind: req.kind,
        instructions: req.instructions.unwrap_or_default(),
        workflow_id: req.workflow_id,
        persona_id: req.persona_id,
        space_id: req.space_id,
        chat_id: req.chat_id,
        connector_ids: req.connector_ids.unwrap_or_default(),
        custom_app_slug: req.custom_app_slug.unwrap_or_default(),
        custom_app_tool: req.custom_app_tool.unwrap_or_default(),
        custom_app_args: req.custom_app_args,
        schedule: Schedule {
            frequency: req.frequency,
            weekdays: req.weekdays.unwrap_or_default(),
            month_day: req.month_day.unwrap_or(1),
            at_time: req.at_time,
            timezone: req.timezone,
            cron: req.cron.unwrap_or_default(),
        },
        enabled: req.enabled,
        fresh_chat_per_run: req.fresh_chat_per_run.unwrap_or(false),
        fresh_context_per_run: req.fresh_context_per_run,
        max_minutes: req.max_minutes,
        max_cost_micros: req.max_cost_micros,
    }
}

async fn to_scheduled_tasks(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    rows: &[ScheduledTask],
) -> Result<Vec<ScheduledTaskDto>, ApiError> {
    let recent = scheduled_tasks::recent_scheduled_runs(pool, ws, user_id)
        .await
        .map_err(|e| db_err("recent scheduled runs", e))?;
    let spaces = chat_spaces::list_chat_spaces(pool, ws, user_id)
        .await
        .map_err(|e| db_err("list chat spaces", e))?;
    let space_by_id: HashMap<Uuid, (String, String)> = spaces
        .into_iter()
        .map(|sp| (sp.id, (sp.name, sp.color)))
        .collect();
    let apps: Vec<CustomAppSlugRow> =
        sqlx::query_as("SELECT id, slug FROM custom_apps WHERE workspace_id = $1 AND user_id = $2")
            .bind(ws)
            .bind(user_id)
            .fetch_all(pool)
            .await
            .map_err(|e| db_err("list custom apps", e))?;
    let app_slugs: HashMap<Uuid, String> = apps.into_iter().map(|a| (a.id, a.slug)).collect();

    let mut out = Vec::with_capacity(rows.len());
    for t in rows {
        let (space_name, space_color) = t
            .space_id
            .and_then(|id| space_by_id.get(&id))
            .map_or((None, None), |(n, c)| (Some(n.clone()), Some(c.clone())));

        let mut custom_app_slug = None;
        let mut custom_app_tool = None;
        let mut custom_app_args = None;
        if t.kind == "custom_app" {
            if let Some(app_id) = t.custom_app_id
                && let Some(slug) = app_slugs.get(&app_id)
                && !slug.is_empty()
            {
                custom_app_slug = Some(slug.clone());
            }
            if !t.custom_app_tool.is_empty() {
                custom_app_tool = Some(t.custom_app_tool.clone());
            }
            if let Value::Object(map) = &t.custom_app_args {
                custom_app_args = Some(map.clone());
            }
        }

        let mut upcoming = Vec::new();
        if let Some(next_at) = t.next_run_at {
            let sc = Schedule {
                frequency: t.frequency.clone(),
                weekdays: t.weekdays.clone(),
                month_day: t.month_day,
                at_time: t.at_time.clone(),
                timezone: t.timezone.clone(),
                cron: t.cron.clone(),
            };
            upcoming.push(next_at);
            if let Ok(second) = sc.next(next_at) {
                upcoming.push(second);
            }
        }

        let mut runs = Vec::new();
        for r in &recent {
            if r.task_id != t.id {
                continue;
            }
            let href = if t.kind == "custom_app" {
                custom_app_slug.as_ref().map(|slug| format!("/apps/{slug}"))
            } else if let Some(wf_id) = r.workflow_run_id {
                Some(format!("/workflows/runs/{wf_id}"))
            } else if let Some(chat_id) = r.chat_id {
                let mut h = format!("/chat/{chat_id}");
                if let Some(msg_id) = r.trigger_message_id {
                    h.push_str(&format!("?message={msg_id}"));
                }
                Some(h)
            } else {
                None
            };
            runs.push(ScheduledRunDto {
                id: r.id,
                trigger: r.trigger.clone(),
                state: r.state.clone(),
                summary: r.summary.clone(),
                error: r.error.clone(),
                cost_micros: r.cost_micros,
                chat_id: r.chat_id,
                trigger_message_id: r.trigger_message_id,
                fresh_context: Some(r.fresh_context),
                href,
                started_at: r.started_at,
                finished_at: r.finished_at,
            });
        }

        out.push(ScheduledTaskDto {
            id: t.id,
            name: t.name.clone(),
            kind: t.kind.clone(),
            instructions: t.instructions.clone(),
            workflow_id: t.workflow_id,
            persona_id: t.persona_id,
            space_id: t.space_id,
            space_name,
            space_color,
            chat_id: t.chat_id,
            connector_ids: t.connector_ids.clone(),
            custom_app_slug,
            custom_app_tool,
            custom_app_args,
            frequency: t.frequency.clone(),
            weekdays: t.weekdays.clone(),
            month_day: t.month_day,
            at_time: t.at_time.clone(),
            timezone: t.timezone.clone(),
            cron: t.cron.clone(),
            enabled: t.enabled,
            fresh_chat_per_run: Some(t.fresh_chat_per_run),
            fresh_context_per_run: Some(t.fresh_context_per_run),
            max_minutes: t.max_minutes,
            max_cost_micros: t.max_cost_micros,
            next_run_at: t.next_run_at,
            upcoming,
            revision: t.revision,
            runs,
        });
    }
    Ok(out)
}

async fn one_scheduled(pool: &PgPool, t: &ScheduledTask) -> Result<ScheduledTaskDto, ApiError> {
    let mut items =
        to_scheduled_tasks(pool, t.workspace_id, t.user_id, std::slice::from_ref(t)).await?;
    items
        .pop()
        .ok_or_else(|| ApiError::internal("one_scheduled", "empty result"))
}

async fn list_scheduled_tasks(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let rows = scheduled_tasks::list_scheduled_tasks(&state.pool, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("list scheduled tasks", e))?;
    let tasks = to_scheduled_tasks(&state.pool, user.workspace_id, user.id, &rows).await?;
    Ok(json_response(
        StatusCode::OK,
        &ScheduledTaskListDto { tasks },
    ))
}

async fn create_scheduled_task(
    State(state): State<AppState>,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let req: ScheduledTaskInputReq = decode_json(&body)?;
    let created = state
        .runs
        .create_scheduled_task(user.workspace_id, user.id, to_scheduled_input(req))
        .await?;
    let dto = one_scheduled(&state.pool, &created).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn update_scheduled_task(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let req: ScheduledTaskInputReq = decode_json(&body)?;
    if req.revision.is_none() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "revision",
        ));
    }
    let updated = state
        .runs
        .update_scheduled_task(user.workspace_id, user.id, id, to_scheduled_input(req))
        .await?;
    let dto = one_scheduled(&state.pool, &updated).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn delete_scheduled_task(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    let n = scheduled_tasks::delete_scheduled_task(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("delete scheduled task", e))?;
    if n == 0 {
        return Err(ApiError::from(AppError::NotFound));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn run_scheduled_task(
    State(state): State<AppState>,
    ext: Extensions,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&raw_id, "id")?;
    state
        .runs
        .run_scheduled_task_now(user.workspace_id, user.id, id)
        .await?;
    let t = scheduled_tasks::get_scheduled_task(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(|e| db_err("get scheduled task", e))?
        .ok_or_else(|| ApiError::from(AppError::NotFound))?;
    let dto = one_scheduled(&state.pool, &t).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

// ============================================================================
// Capability Profiles
// ============================================================================

#[derive(Debug, Serialize)]
struct CapabilityAssignmentDto {
    target_type: String,
    target_id: String,
    target_name: String,
    profile: String,
}

#[derive(sqlx::FromRow)]
struct TargetProfileRow {
    id: Uuid,
    name: String,
    capability_profile: String,
}

#[derive(Debug, Deserialize)]
struct AssignCapabilityProfileReq {
    target_type: String,
    #[serde(default)]
    target_id: String,
    profile: String,
}

async fn list_capability_profiles(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let mut assignments = Vec::new();

    let spaces: Vec<TargetProfileRow> = sqlx::query_as(
        "SELECT id, name, capability_profile
         FROM chat_spaces WHERE workspace_id = $1 ORDER BY name ASC",
    )
    .bind(ws)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("list space capability profiles", e))?;
    for r in spaces {
        assignments.push(CapabilityAssignmentDto {
            target_type: "space".to_owned(),
            target_id: r.id.to_string(),
            target_name: r.name,
            profile: r.capability_profile,
        });
    }

    let triggers: Vec<TargetProfileRow> = sqlx::query_as(
        "SELECT id, name, capability_profile
         FROM workflow_triggers WHERE workspace_id = $1 ORDER BY name ASC",
    )
    .bind(ws)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("list trigger capability profiles", e))?;
    for r in triggers {
        assignments.push(CapabilityAssignmentDto {
            target_type: "trigger".to_owned(),
            target_id: r.id.to_string(),
            target_name: r.name,
            profile: r.capability_profile,
        });
    }

    let bridge_prof: Option<String> = sqlx::query_scalar(
        "SELECT capability_profile FROM messaging_bridge_configs WHERE workspace_id = $1",
    )
    .bind(ws)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("get messaging bridge capability profile", e))?;
    if let Some(prof) = bridge_prof {
        assignments.push(CapabilityAssignmentDto {
            target_type: "messaging_bridge".to_owned(),
            target_id: ws.to_string(),
            target_name: "Messaging Bridge".to_owned(),
            profile: prof,
        });
    }

    Ok(json_response(
        StatusCode::OK,
        &json!({
            "profiles": capprofile::list(),
            "assignments": assignments,
        }),
    ))
}

async fn assign_capability_profile(
    State(state): State<AppState>,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let ws = user.workspace_id;
    let req: AssignCapabilityProfileReq = decode_json(&body)?;
    if !capprofile::valid(&req.profile) {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "must be one of read_only, propose_only, sandboxed_repo, full_workbench",
            "profile",
        ));
    }
    let prof = req.profile.trim().to_ascii_lowercase();
    match req.target_type.trim().to_ascii_lowercase().as_str() {
        "space" => {
            let id = parse_uuid(&req.target_id, "target_id")?;
            let res = sqlx::query(
                "UPDATE chat_spaces SET capability_profile = $3 WHERE id = $1 AND workspace_id = $2",
            )
            .bind(id)
            .bind(ws)
            .bind(&prof)
            .execute(&state.pool)
            .await
            .map_err(|e| db_err("assign space capability profile", e))?;
            if res.rows_affected() == 0 {
                return Err(ApiError::from(AppError::NotFound));
            }
        }
        "trigger" => {
            let id = parse_uuid(&req.target_id, "target_id")?;
            let res = sqlx::query(
                "UPDATE workflow_triggers SET capability_profile = $3 WHERE id = $1 AND workspace_id = $2",
            )
            .bind(id)
            .bind(ws)
            .bind(&prof)
            .execute(&state.pool)
            .await
            .map_err(|e| db_err("assign trigger capability profile", e))?;
            if res.rows_affected() == 0 {
                return Err(ApiError::from(AppError::NotFound));
            }
        }
        "messaging_bridge" => {
            sqlx::query(
                "INSERT INTO messaging_bridge_configs (workspace_id, capability_profile)
                 VALUES ($1, $2)
                 ON CONFLICT (workspace_id) DO UPDATE SET capability_profile = EXCLUDED.capability_profile, updated_at = now()",
            )
            .bind(ws)
            .bind(&prof)
            .execute(&state.pool)
            .await
            .map_err(|e| db_err("assign messaging bridge capability profile", e))?;
        }
        _ => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "must be space, trigger, or messaging_bridge",
                "target_type",
            ));
        }
    }

    let profile = capprofile::lookup(&prof);
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "ok": true,
            "profile": profile,
        }),
    ))
}

// ============================================================================
// Heartbeat
// ============================================================================

#[derive(Debug, Deserialize)]
struct ListDigestsQuery {
    limit: Option<String>,
}

fn heartbeat_service(state: &AppState) -> heartbeat::Service {
    heartbeat::Service::new(Some(state.pool.clone()), None)
}

async fn get_heartbeat_config(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let cfg = heartbeat_service(&state)
        .get_config(user.workspace_id)
        .await?;
    Ok(json_response(StatusCode::OK, &cfg))
}

async fn update_heartbeat_config(
    State(state): State<AppState>,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let mut cfg: heartbeat::Config = decode_json(&body)?;
    cfg.workspace_id = user.workspace_id;
    let updated = heartbeat_service(&state).update_config(cfg).await?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn run_heartbeat(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let digest = heartbeat_service(&state)
        .run_check(user.workspace_id)
        .await?;
    Ok(json_response(StatusCode::OK, &digest))
}

async fn list_heartbeat_digests(
    State(state): State<AppState>,
    ext: Extensions,
    Query(query): Query<ListDigestsQuery>,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let limit = query
        .limit
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let digests = heartbeat_service(&state)
        .list_digests(user.workspace_id, limit)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "digests": digests }),
    ))
}
