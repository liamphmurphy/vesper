//! Library, library files, library links, learning, spaces/space context,
//! prompt templates, and credentials routes.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::blob::BlobError;
use vesper_core::secrets::SecretBox;
use vesper_proto::error::ErrorCode;
use vesper_runner::personas::prgates_policy::{Policy as PrGatesPolicy, parse_policy};
use vesper_runner::repositories;
use vesper_runner::runs::TERMINAL;
use vesper_runner::runs::attachments::{
    MAX_CHAT_ATTACHMENT_BYTES, chat_attachment_key, chat_attachment_name, chat_attachment_type,
    generated_image_type,
};
use vesper_runner::runs::audio::{audio_name_type, read_audio_info};
use vesper_runner::runs::execution::{SpaceExecutionPatch, check_space_execution};
use vesper_runner::runs::files::{build_file_preview, file_detail, file_type};
use vesper_runner::runs::learning::{
    CourseInput, CourseOutline, OutlineEdit, OutlineEditUnit, studyable_units,
};
use vesper_runner::runs::learning_content::{
    CheckReveal, check_options, lesson_progress, reveal_check,
};
use vesper_runner::runs::library::{
    MAX_LIBRARY_TITLE_RUNES, check_library_diagram, library_diagram_key, library_diagram_title,
};
use vesper_runner::runs::spaces::{
    MAX_SPACE_INSTRUCTIONS, MAX_SPACE_SOURCE_BYTES, MAX_SPACE_SOURCE_TEXT, MAX_SPACE_SOURCES,
    MAX_SPACE_STORAGE_BYTES, MAX_SPACES, SPACE_COLORS, SPACE_INLINE_BUDGET, estimate_tokens,
    space_delivery, space_inline_tokens,
};
use vesper_runner::store::chat_spaces as q_spaces;
use vesper_runner::store::learning as q_learning;
use vesper_runner::store::models::{
    ChatSpace, ChatSpaceKnowledgeLink, ChatSpaceRepository, ChatSpaceSource, ChatSpaceTask,
    LearningAttempt, LearningCheck, LearningCourse, LearningLesson,
};
use vesper_runner::store::research as q_research;
use vesper_runner::vmdeps;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    // Credentials / secrets
    ("GET", "/secrets"),
    ("PUT", "/secrets"),
    ("DELETE", "/secrets/{id}"),
    // Prompt templates
    ("GET", "/prompt-templates"),
    ("POST", "/prompt-templates"),
    ("PATCH", "/prompt-templates/{id}"),
    ("DELETE", "/prompt-templates/{id}"),
    // Learning
    ("GET", "/learn/courses"),
    ("POST", "/learn/courses"),
    ("GET", "/learn/courses/{id}"),
    ("DELETE", "/learn/courses/{id}"),
    ("PUT", "/learn/courses/{id}/outline"),
    ("POST", "/learn/courses/{id}/approve"),
    ("POST", "/learn/courses/{id}/next-part"),
    ("POST", "/learn/courses/{id}/stop"),
    ("POST", "/learn/courses/{id}/checks/{checkId}/attempts"),
    ("POST", "/learn/courses/{id}/attempts/{attemptId}/grade"),
    ("POST", "/learn/courses/{id}/tutor"),
    // Library
    ("GET", "/library"),
    ("POST", "/library"),
    ("POST", "/library/bulk-delete"),
    ("POST", "/library/diagrams"),
    ("POST", "/library/links"),
    ("POST", "/library/links/summary"),
    ("PUT", "/library/{itemId}/link-status"),
    ("GET", "/library/{itemId}"),
    ("PATCH", "/library/{itemId}"),
    ("DELETE", "/library/{itemId}"),
    ("PUT", "/library/{itemId}/reference"),
    ("DELETE", "/library/{itemId}/reference"),
    ("GET", "/library/{itemId}/content"),
    ("GET", "/library/{itemId}/preview"),
    // Spaces & space context & canvases
    ("GET", "/chat-spaces"),
    ("POST", "/chat-spaces"),
    ("GET", "/chat-spaces/branches"),
    ("GET", "/chat-spaces/{spaceId}"),
    ("PATCH", "/chat-spaces/{spaceId}"),
    ("DELETE", "/chat-spaces/{spaceId}"),
    ("GET", "/chat-spaces/{spaceId}/sources"),
    ("POST", "/chat-spaces/{spaceId}/sources"),
    ("POST", "/chat-spaces/{spaceId}/sources/upload"),
    ("DELETE", "/chat-spaces/{spaceId}/sources/{sourceId}"),
    ("GET", "/chat-spaces/{spaceId}/repositories"),
    ("POST", "/chat-spaces/{spaceId}/repositories"),
    ("PATCH", "/chat-spaces/{spaceId}/repositories/{repoId}"),
    ("DELETE", "/chat-spaces/{spaceId}/repositories/{repoId}"),
    ("GET", "/chat-spaces/{spaceId}/knowledge"),
    ("POST", "/chat-spaces/{spaceId}/knowledge"),
    ("PATCH", "/chat-spaces/{spaceId}/knowledge/{linkId}"),
    ("DELETE", "/chat-spaces/{spaceId}/knowledge/{linkId}"),
    ("GET", "/chat-spaces/{spaceId}/tasks"),
    ("POST", "/chat-spaces/{spaceId}/tasks"),
    ("PATCH", "/chat-spaces/{spaceId}/tasks/{taskId}"),
    ("DELETE", "/chat-spaces/{spaceId}/tasks/{taskId}"),
    ("GET", "/chat-spaces/{spaceId}/branches"),
    ("POST", "/chat-spaces/{spaceId}/branches/sync"),
    ("GET", "/canvases"),
];

type Handled = Result<Response, ApiError>;

const ARTIFACT_BUCKET: &str = "artifacts";
const LIBRARY_PAGE_SIZE: i64 = 60;
const MAX_LIBRARY_BULK_DELETE: usize = 500;
const LIBRARY_DIAGRAM_TYPE: &str = "image/svg+xml";
const LIBRARY_LINK_TYPE: &str = "text/uri-list";
const LIBRARY_LINK_MAX_TITLE: usize = 300;
const LIBRARY_LINK_MAX_SUMMARY: usize = 20_000;
const MAX_SPACE_REPOS: usize = 20;
const MAX_SPACE_KNOWLEDGE_LINKS: usize = 50;
const MAX_SPACE_TASK_TITLE: usize = 300;
const MAX_SPACE_TASK_NOTES: usize = 4000;
const MAX_MULTIPART_BYTES: usize = 32 << 20; // 32 MiB ceiling for multipart upload forms

pub fn router() -> Router<AppState> {
    Router::new()
        // Credentials / secrets
        .route("/api/v1/secrets", get(list_secrets).put(set_secret))
        .route("/api/v1/secrets/{id}", delete(delete_secret))
        // Prompt templates
        .route(
            "/api/v1/prompt-templates",
            get(list_prompt_templates).post(create_prompt_template),
        )
        .route(
            "/api/v1/prompt-templates/{id}",
            patch(update_prompt_template).delete(delete_prompt_template),
        )
        // Learning
        .route(
            "/api/v1/learn/courses",
            get(list_courses).post(create_course),
        )
        .route(
            "/api/v1/learn/courses/{id}",
            get(get_course).delete(delete_course),
        )
        .route(
            "/api/v1/learn/courses/{id}/outline",
            put(edit_course_outline),
        )
        .route("/api/v1/learn/courses/{id}/approve", post(approve_course))
        .route(
            "/api/v1/learn/courses/{id}/next-part",
            post(start_course_next_part),
        )
        .route("/api/v1/learn/courses/{id}/stop", post(stop_course))
        .route(
            "/api/v1/learn/courses/{id}/checks/{checkId}/attempts",
            post(attempt_course_check),
        )
        .route(
            "/api/v1/learn/courses/{id}/attempts/{attemptId}/grade",
            post(grade_course_attempt),
        )
        .route(
            "/api/v1/learn/courses/{id}/tutor",
            post(post_course_tutor_message),
        )
        // Library
        .route(
            "/api/v1/library",
            get(list_library_items).post(upload_library_item),
        )
        .route(
            "/api/v1/library/bulk-delete",
            post(bulk_delete_library_items),
        )
        .route("/api/v1/library/diagrams", post(save_library_diagram))
        .route("/api/v1/library/links", post(save_library_link))
        .route(
            "/api/v1/library/links/summary",
            post(save_library_link_summary),
        )
        .route(
            "/api/v1/library/{itemId}/link-status",
            put(set_library_link_status),
        )
        .route(
            "/api/v1/library/{itemId}",
            get(get_library_item)
                .patch(rename_library_item)
                .delete(delete_library_item),
        )
        .route(
            "/api/v1/library/{itemId}/reference",
            put(set_library_reference).delete(clear_library_reference),
        )
        .route(
            "/api/v1/library/{itemId}/content",
            get(get_library_item_content),
        )
        .route(
            "/api/v1/library/{itemId}/preview",
            get(get_library_file_preview),
        )
        // Spaces & space context & canvases
        .route(
            "/api/v1/chat-spaces",
            get(list_chat_spaces).post(create_chat_space),
        )
        .route(
            "/api/v1/chat-spaces/branches",
            get(list_all_chat_space_branches),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}",
            get(get_chat_space)
                .patch(update_chat_space)
                .delete(delete_chat_space),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/sources",
            get(list_chat_space_sources).post(add_chat_space_source),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/sources/upload",
            post(upload_chat_space_source),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/sources/{sourceId}",
            delete(delete_chat_space_source),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/repositories",
            get(list_chat_space_repositories).post(add_chat_space_repository),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/repositories/{repoId}",
            patch(update_chat_space_repository).delete(delete_chat_space_repository),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/knowledge",
            get(list_chat_space_knowledge_links).post(add_chat_space_knowledge_link),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/knowledge/{linkId}",
            patch(update_chat_space_knowledge_link).delete(delete_chat_space_knowledge_link),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/tasks",
            get(list_chat_space_tasks).post(create_chat_space_task),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/tasks/{taskId}",
            patch(update_chat_space_task).delete(delete_chat_space_task),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/branches",
            get(list_chat_space_branches),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/branches/sync",
            post(sync_chat_space_branches),
        )
        .route("/api/v1/canvases", get(list_my_canvases))
}

// ===========================================================================
// Common helpers
// ===========================================================================

fn secret_box_from_env() -> Result<Option<SecretBox>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))
}

async fn decode_json<T: for<'de> Deserialize<'de>>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, 4 << 20)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e.to_string()))?;
    if bytes.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "required",
            "body",
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e.to_string()))
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    if let sqlx::Error::Database(db_err) = err {
        return db_err.code().as_deref() == Some("23505");
    }
    false
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
}

fn invalid(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, field)
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, msg)
}

/// Minimal multipart/form-data extractor for a single `file` field.
struct UploadedFile {
    filename: String,
    bytes: Vec<u8>,
}

async fn read_multipart_file(headers: &HeaderMap, body: Body) -> Result<UploadedFile, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = ct
        .split(';')
        .map(str::trim)
        .find_map(|p| {
            let (k, v) = p.split_once('=')?;
            if k.trim().eq_ignore_ascii_case("boundary") {
                Some(v.trim().trim_matches('"').to_owned())
            } else {
                None
            }
        })
        .ok_or_else(|| invalid("file", "expected multipart/form-data with boundary"))?;

    let raw = to_bytes(body, MAX_MULTIPART_BYTES)
        .await
        .map_err(|e| invalid("file", format!("read upload: {e}")))?;

    let delim = format!("--{boundary}").into_bytes();
    let mut pos = 0usize;
    while let Some(idx) = find_subslice(&raw[pos..], &delim) {
        pos += idx + delim.len();
        if raw[pos..].starts_with(b"--") {
            break;
        }
        if raw[pos..].starts_with(b"\r\n") {
            pos += 2;
        } else if raw[pos..].starts_with(b"\n") {
            pos += 1;
        }
        let header_end_rel = find_subslice(&raw[pos..], b"\r\n\r\n")
            .map(|i| (i, 4))
            .or_else(|| find_subslice(&raw[pos..], b"\n\n").map(|i| (i, 2)));
        let Some((hdr_len, sep_len)) = header_end_rel else {
            break;
        };
        let hdr_str = String::from_utf8_lossy(&raw[pos..pos + hdr_len]);
        let data_start = pos + hdr_len + sep_len;
        let next_delim =
            find_subslice(&raw[data_start..], &delim).unwrap_or(raw.len() - data_start);
        let mut data_end = data_start + next_delim;
        if data_end >= 2 && &raw[data_end - 2..data_end] == b"\r\n" {
            data_end -= 2;
        } else if data_end >= 1 && raw[data_end - 1] == b'\n' {
            data_end -= 1;
        }

        let mut field_name = None;
        let mut filename = None;
        for line in hdr_str.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-disposition")
            {
                for part in v.split(';') {
                    let part = part.trim();
                    if let Some(val) = part.strip_prefix("name=") {
                        field_name = Some(val.trim_matches('"').to_owned());
                    } else if let Some(val) = part.strip_prefix("filename=") {
                        filename = Some(val.trim_matches('"').to_owned());
                    }
                }
            }
        }
        if field_name.as_deref() == Some("file") || filename.is_some() {
            return Ok(UploadedFile {
                filename: filename.unwrap_or_else(|| "upload".to_owned()),
                bytes: raw[data_start..data_end].to_vec(),
            });
        }
        pos = data_start + next_delim;
    }

    Err(invalid("file", "required"))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ===========================================================================
// 1. Credentials / Secrets
// ===========================================================================

const KNOWN_SECRETS: &[(&str, &str, &str)] = &[
    (
        "git:pat",
        "repo:write",
        "GitHub personal access token for clone, push and PRs",
    ),
    (
        "git:ssh",
        "repo:write",
        "SSH private key for cloning and pushing over git@github.com",
    ),
    ("harness:anthropic", "", "API key for Claude Code runs"),
    ("harness:openai", "", "API key for Codex runs"),
    (
        "harness:google",
        "",
        "Antigravity login bundle for Antigravity runs",
    ),
    (
        "db:staging",
        "db:migrate",
        "Staging database URL, used by the db:migrate broker",
    ),
    (
        "db:staging-readonly",
        "db:read-staging",
        "Read-only staging database URL",
    ),
    (
        "deploy:staging",
        "deploy:staging",
        "Token for triggering staging deploys",
    ),
];

fn default_grant_for_secret(name: &str) -> Option<&'static str> {
    KNOWN_SECRETS
        .iter()
        .find(|(n, g, _)| *n == name && !g.is_empty())
        .map(|(_, g, _)| *g)
}

fn valid_secret_name(name: &str) -> bool {
    let Some((kind, rest)) = name.split_once(':') else {
        return false;
    };
    if kind.is_empty() || rest.is_empty() || rest.contains(':') {
        return false;
    }
    let valid_part = |s: &str| {
        let mut chars = s.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_lowercase()
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    valid_part(kind) && valid_part(rest)
}

#[derive(sqlx::FromRow, Serialize)]
struct SecretInfoRow {
    id: Uuid,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    grants_scope: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct KnownSecretItem {
    name: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    grants_scope: Option<&'static str>,
    description: &'static str,
}

#[derive(Serialize)]
struct ListSecretsResponse {
    secrets: Vec<SecretInfoRow>,
    known: Vec<KnownSecretItem>,
    key_configured: bool,
    sign_in_available: bool,
    harness_keys_required: bool,
}

async fn list_secrets(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows: Vec<SecretInfoRow> = sqlx::query_as(
        "SELECT id, name, grants_scope, created_at, updated_at, last_used_at \
         FROM secrets WHERE workspace_id = $1 ORDER BY name",
    )
    .bind(user.workspace_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list secrets", e))?;

    let key_configured = secret_box_from_env()?.is_some();
    let known = KNOWN_SECRETS
        .iter()
        .map(|(name, grants, desc)| KnownSecretItem {
            name,
            grants_scope: (!grants.is_empty()).then_some(*grants),
            description: desc,
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &ListSecretsResponse {
            secrets: rows,
            known,
            key_configured,
            sign_in_available: key_configured
                && state
                    .node_jobs
                    .pick_capable_node(user.workspace_id, vesper_node_proto::NodeJobKind::SignIn)
                    .is_some(),
            harness_keys_required: state.runs.require_harness_key,
        },
    ))
}

#[derive(Deserialize)]
struct SetSecretRequest {
    name: String,
    value: String,
    #[serde(default)]
    grants_scope: Option<String>,
}

async fn set_secret(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: SetSecretRequest = decode_json(body).await?;
    let Some(sbox) = secret_box_from_env()? else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "SECRETS_KEY is not configured",
        ));
    };
    let name = req.name.trim().to_ascii_lowercase();
    if !valid_secret_name(&name) {
        return Err(invalid(
            "name",
            "must look like kind:name, e.g. git:pat or harness:anthropic",
        ));
    }
    if req.value.is_empty() || req.value.len() > (16 << 10) {
        return Err(invalid("value", "must be 1 B–16 KB of text"));
    }
    let mut value = req.value;
    if name == "git:ssh" {
        let normalized = format!("{}\n", value.replace("\r\n", "\n").trim());
        if !normalized.contains("-----BEGIN ") || !normalized.contains("PRIVATE KEY-----") {
            return Err(invalid(
                "value",
                "must be a complete SSH private key with its original line breaks, including BEGIN/END lines; public keys are not accepted",
            ));
        }
        value = normalized;
    }
    let grant_raw = req.grants_scope.unwrap_or_default();
    let grant_trimmed = grant_raw.trim();
    let grants_scope = if !grant_trimmed.is_empty() {
        Some(grant_trimmed.to_owned())
    } else {
        default_grant_for_secret(&name).map(str::to_owned)
    };

    let sealed = sbox
        .seal(user.workspace_id, &name, value.as_bytes())
        .map_err(|e| ApiError::internal("seal secret", e))?;

    let row: SecretInfoRow = sqlx::query_as(
        "INSERT INTO secrets (id, workspace_id, name, grants_scope, nonce, ciphertext, created_by_user_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         ON CONFLICT (workspace_id, name) DO UPDATE SET \
           grants_scope = EXCLUDED.grants_scope, \
           nonce = EXCLUDED.nonce, \
           ciphertext = EXCLUDED.ciphertext, \
           updated_at = now() \
         RETURNING id, name, grants_scope, created_at, updated_at, last_used_at",
    )
    .bind(Uuid::now_v7())
    .bind(user.workspace_id)
    .bind(&name)
    .bind(&grants_scope)
    .bind(&sealed.nonce)
    .bind(&sealed.ciphertext)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("upsert secret", e))?;

    Ok(json_response(StatusCode::OK, &row))
}

async fn delete_secret(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let res = sqlx::query("DELETE FROM secrets WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(user.workspace_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal("delete secret", e))?;
    if res.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ===========================================================================
// 2. Prompt Templates
// ===========================================================================

const RESERVED_PROMPT_TEMPLATE_SLUGS: &[&str] = &[
    "model",
    "effort",
    "persona",
    "workflow",
    "new",
    "temp",
    "compact",
    "repo",
    "memory",
    "stop",
    "steer",
    "aside",
    "queue",
    "design",
    "music",
    "compare",
    "roundtable",
    "outline",
    "thinking",
];

fn normalize_prompt_template_slug(raw: &str) -> Result<String, ApiError> {
    let mut slug = raw.trim().to_ascii_lowercase();
    if let Some(s) = slug.strip_prefix('/') {
        slug = s.to_owned();
    }
    if let Some(s) = slug.strip_prefix('#') {
        slug = s.to_owned();
    }
    let mut chars = slug.chars();
    let valid = match chars.next() {
        Some(first) if first.is_ascii_lowercase() && slug.len() <= 48 => {
            chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        }
        _ => false,
    };
    if !valid {
        return Err(invalid(
            "slug",
            "must start with a letter and use only lowercase letters, numbers, and hyphens (max 48 chars)",
        ));
    }
    if RESERVED_PROMPT_TEMPLATE_SLUGS.contains(&slug.as_str()) {
        return Err(invalid("slug", "conflicts with a built-in slash command"));
    }
    Ok(slug)
}

#[derive(sqlx::FromRow, Serialize)]
struct PromptTemplateRow {
    id: Uuid,
    slug: String,
    title: String,
    description: String,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize)]
struct ListPromptTemplatesQuery {
    persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
}

async fn validate_template_scope(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
) -> Result<(), ApiError> {
    if let Some(pid) = persona_id {
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND (user_id = $3 OR user_id IS NULL)",
        )
        .bind(pid)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("check persona", e))?;
        if exists.is_none() {
            return Err(not_found());
        }
    }
    if let Some(sid) = space_id {
        let sp = q_spaces::get_chat_space(&state.pool, sid, ws, user_id)
            .await
            .map_err(|e| ApiError::internal("check space", e))?;
        if sp.is_none() {
            return Err(not_found());
        }
    }
    Ok(())
}

async fn list_prompt_templates(
    State(state): State<AppState>,
    Query(q): Query<ListPromptTemplatesQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let rows: Vec<PromptTemplateRow> = sqlx::query_as(
        "SELECT id, slug, title, description, body, persona_id, space_id, created_at, updated_at \
         FROM prompt_templates WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY slug, created_at, id",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list prompt templates", e))?;

    let templates: Vec<PromptTemplateRow> = rows
        .into_iter()
        .filter(|r| {
            if let (Some(want), Some(have)) = (q.persona_id, r.persona_id)
                && want != have
            {
                return false;
            }
            if let (Some(want), Some(have)) = (q.space_id, r.space_id)
                && want != have
            {
                return false;
            }
            true
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &json!({ "templates": templates }),
    ))
}

#[derive(Deserialize)]
struct CreatePromptTemplateRequest {
    slug: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    body: String,
    #[serde(default)]
    persona_id: Option<Uuid>,
    #[serde(default)]
    space_id: Option<Uuid>,
}

async fn create_prompt_template(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreatePromptTemplateRequest = decode_json(body).await?;
    let slug = normalize_prompt_template_slug(&req.slug)?;
    let title = req.title.trim().to_owned();
    if title.is_empty() || title.chars().count() > 120 {
        return Err(invalid("title", "must be 1 to 120 characters"));
    }
    let desc = req.description.unwrap_or_default().trim().to_owned();
    if desc.chars().count() > 300 {
        return Err(invalid("description", "must be at most 300 characters"));
    }
    let tmpl_body = req.body.trim().to_owned();
    if tmpl_body.is_empty() || tmpl_body.chars().count() > 16000 {
        return Err(invalid("body", "must be 1 to 16000 characters"));
    }
    validate_template_scope(
        &state,
        user.workspace_id,
        user.id,
        req.persona_id,
        req.space_id,
    )
    .await?;

    let res: Result<PromptTemplateRow, sqlx::Error> = sqlx::query_as(
        "INSERT INTO prompt_templates (workspace_id, user_id, slug, title, description, body, persona_id, space_id) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         RETURNING id, slug, title, description, body, persona_id, space_id, created_at, updated_at",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&slug)
    .bind(&title)
    .bind(&desc)
    .bind(&tmpl_body)
    .bind(req.persona_id)
    .bind(req.space_id)
    .fetch_one(&state.pool)
    .await;

    match res {
        Ok(row) => Ok(json_response(StatusCode::CREATED, &row)),
        Err(ref e) if is_unique_violation(e) => Err(conflict(format!(
            "a prompt template with slug /{slug} already exists in this scope"
        ))),
        Err(e) => Err(ApiError::internal("create prompt template", e)),
    }
}

/// Three-state nullable field for PATCH payloads.
#[derive(Default)]
enum NullableField<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NullableField<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match Option::<T>::deserialize(deserializer)? {
            Some(v) => Self::Value(v),
            None => Self::Null,
        })
    }
}

#[derive(Deserialize)]
struct UpdatePromptTemplateRequest {
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    persona_id: NullableField<Uuid>,
    #[serde(default)]
    space_id: NullableField<Uuid>,
}

async fn update_prompt_template(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: UpdatePromptTemplateRequest = decode_json(body).await?;
    let slug = match req.slug {
        Some(s) => Some(normalize_prompt_template_slug(&s)?),
        None => None,
    };
    let title = match req.title {
        Some(t) => {
            let t = t.trim().to_owned();
            if t.is_empty() || t.chars().count() > 120 {
                return Err(invalid("title", "must be 1 to 120 characters"));
            }
            Some(t)
        }
        None => None,
    };
    let desc = match req.description {
        Some(d) => {
            let d = d.trim().to_owned();
            if d.chars().count() > 300 {
                return Err(invalid("description", "must be at most 300 characters"));
            }
            Some(d)
        }
        None => None,
    };
    let tmpl_body = match req.body {
        Some(b) => {
            let b = b.trim().to_owned();
            if b.is_empty() || b.chars().count() > 16000 {
                return Err(invalid("body", "must be 1 to 16000 characters"));
            }
            Some(b)
        }
        None => None,
    };
    let (clear_persona, persona_id) = match req.persona_id {
        NullableField::Absent => (false, None),
        NullableField::Null => (true, None),
        NullableField::Value(id) => (false, Some(id)),
    };
    let (clear_space, space_id) = match req.space_id {
        NullableField::Absent => (false, None),
        NullableField::Null => (true, None),
        NullableField::Value(id) => (false, Some(id)),
    };
    validate_template_scope(&state, user.workspace_id, user.id, persona_id, space_id).await?;

    let res: Result<Option<PromptTemplateRow>, sqlx::Error> = sqlx::query_as(
        "UPDATE prompt_templates SET \
           slug = coalesce($1, slug), \
           title = coalesce($2, title), \
           description = coalesce($3, description), \
           body = coalesce($4, body), \
           persona_id = CASE WHEN $5::bool THEN NULL ELSE coalesce($6, persona_id) END, \
           space_id = CASE WHEN $7::bool THEN NULL ELSE coalesce($8, space_id) END, \
           updated_at = now() \
         WHERE id = $9 AND workspace_id = $10 AND user_id = $11 \
         RETURNING id, slug, title, description, body, persona_id, space_id, created_at, updated_at",
    )
    .bind(&slug)
    .bind(&title)
    .bind(&desc)
    .bind(&tmpl_body)
    .bind(clear_persona)
    .bind(persona_id)
    .bind(clear_space)
    .bind(space_id)
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await;

    match res {
        Ok(Some(row)) => Ok(json_response(StatusCode::OK, &row)),
        Ok(None) => Err(not_found()),
        Err(ref e) if is_unique_violation(e) => Err(conflict(
            "a prompt template with that slug already exists in this scope",
        )),
        Err(e) => Err(ApiError::internal("update prompt template", e)),
    }
}

async fn delete_prompt_template(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let deleted: Option<Uuid> = sqlx::query_scalar(
        "DELETE FROM prompt_templates WHERE id = $1 AND workspace_id = $2 AND user_id = $3 RETURNING id",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("delete prompt template", e))?;
    if deleted.is_none() {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ===========================================================================
// 3. Learning
// ===========================================================================

struct CourseView {
    lessons: Vec<LearningLesson>,
    checks: HashMap<Uuid, Vec<LearningCheck>>,
    attempts: HashMap<Uuid, Vec<LearningAttempt>>,
    progress: HashMap<String, String>,
}

impl CourseView {
    fn studyable(&self, l: &LearningLesson) -> bool {
        l.status != "known" && !self.checks.get(&l.id).is_none_or(Vec::is_empty)
    }
}

async fn load_course_view(state: &AppState, c: &LearningCourse) -> Result<CourseView, ApiError> {
    let lessons = q_learning::list_learning_lessons(&state.pool, c.id)
        .await
        .map_err(|e| ApiError::internal("list learning lessons", e))?;
    let checks_rows = q_learning::list_learning_checks(&state.pool, c.id)
        .await
        .map_err(|e| ApiError::internal("list learning checks", e))?;
    let attempts_rows = q_learning::list_learning_attempts(&state.pool, c.id, c.user_id)
        .await
        .map_err(|e| ApiError::internal("list learning attempts", e))?;

    let mut checks: HashMap<Uuid, Vec<LearningCheck>> = HashMap::new();
    for k in checks_rows {
        checks.entry(k.lesson_id).or_default().push(k);
    }
    let mut attempts: HashMap<Uuid, Vec<LearningAttempt>> = HashMap::new();
    for a in attempts_rows {
        attempts.entry(a.check_id).or_default().push(a);
    }
    let mut progress = HashMap::new();
    for l in &lessons {
        let empty = Vec::new();
        let l_checks = checks.get(&l.id).unwrap_or(&empty);
        progress.insert(
            l.key.clone(),
            lesson_progress(l_checks, &attempts).to_owned(),
        );
    }
    Ok(CourseView {
        lessons,
        checks,
        attempts,
        progress,
    })
}

async fn course_note(state: &AppState, c: &LearningCourse) -> Result<String, ApiError> {
    match c.state.as_str() {
        "researching" => {
            let Some(job_id) = c.research_job_id else {
                return Ok(String::new());
            };
            let tasks = q_research::list_research_tasks(&state.pool, job_id)
                .await
                .map_err(|e| ApiError::internal("list research tasks", e))?;
            let mut done = 0usize;
            let mut read = 0i32;
            for t in &tasks {
                if TERMINAL.contains(&t.run_state.as_str()) {
                    done += 1;
                }
                read += t.sources_read;
            }
            Ok(format!(
                "{done} of {} researchers done · {read} sources",
                tasks.len()
            ))
        }
        "authoring" | "verifying" => {
            let (role, verb) = if c.state == "verifying" {
                ("review", "reviewed")
            } else {
                ("author", "written")
            };
            let rows = q_learning::list_learning_runs(&state.pool, c.id)
                .await
                .map_err(|e| ApiError::internal("list learning runs", e))?;
            let mut total = 0usize;
            let mut done = 0usize;
            for r in &rows {
                if r.role == role && r.round == c.round && r.part == c.part {
                    total += 1;
                    if TERMINAL.contains(&r.run_state.as_str()) {
                        done += 1;
                    }
                }
            }
            let mut note = format!("{done} of {total} units {verb}");
            if c.round > 0 {
                note.push_str(" · second pass");
            }
            Ok(note)
        }
        _ => Ok(String::new()),
    }
}

#[derive(Serialize)]
struct CourseSummaryDto {
    id: Uuid,
    topic: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ready_at: Option<DateTime<Utc>>,
    part: i32,
    parts: usize,
    build_note: String,
    units: usize,
    lessons: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    minutes: Option<i64>,
    studyable: bool,
    flagged: usize,
    solid: usize,
    complete: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_lesson: Option<String>,
}

async fn to_course_summary(
    state: &AppState,
    c: &LearningCourse,
    v: &CourseView,
) -> Result<CourseSummaryDto, ApiError> {
    let build_note = course_note(state, c).await?;
    let mut out = CourseSummaryDto {
        id: c.id,
        topic: c.topic.clone(),
        state: c.state.clone(),
        error: (!c.error.is_empty()).then(|| c.error.clone()),
        created_at: c.created_at,
        ready_at: c.ready_at,
        part: c.part,
        parts: 1,
        build_note,
        units: 0,
        lessons: 0,
        minutes: None,
        studyable: false,
        flagged: 0,
        solid: 0,
        complete: 0,
        next_lesson: None,
    };
    let mut study = 0usize;
    if let Some(raw_outline) = c.outline.as_ref().filter(|v| !v.is_null()) {
        let o: CourseOutline = serde_json::from_value(raw_outline.clone())
            .map_err(|e| ApiError::internal("decode course outline", e))?;
        out.parts = o.parts.len().max(1);
        study = studyable_units(c, &o);
        let mut total = 0usize;
        let mut minutes = 0i64;
        for u in &o.units {
            if u.part != c.part {
                continue;
            }
            out.units += 1;
            for l in &u.lessons {
                if !l.known {
                    total += 1;
                    minutes += l.minutes;
                }
            }
        }
        out.lessons = total;
        out.minutes = Some(minutes);
    }
    out.studyable = study > 0;
    if !out.studyable {
        return Ok(out);
    }
    out.lessons = 0;
    for l in &v.lessons {
        if (l.unit_seq as usize) >= study {
            continue;
        }
        if l.status == "flagged" {
            out.flagged += 1;
        }
        if !v.studyable(l) {
            continue;
        }
        out.lessons += 1;
        match v.progress.get(&l.key).map(String::as_str) {
            Some("solid") => {
                out.solid += 1;
                out.complete += 1;
            }
            Some("complete") => {
                out.complete += 1;
            }
            _ => {
                if out.next_lesson.is_none() {
                    out.next_lesson = Some(l.title.clone());
                }
            }
        }
    }
    Ok(out)
}

#[derive(Serialize)]
struct CourseRevealDto {
    answer: Vec<String>,
    rubric: String,
    explanation: String,
}

fn to_course_reveal(r: Option<CheckReveal>) -> Option<CourseRevealDto> {
    r.map(|r| CourseRevealDto {
        answer: r.answer,
        rubric: r.rubric,
        explanation: r.explanation,
    })
}

#[derive(Serialize)]
struct CourseCheckDto {
    id: Uuid,
    objective: String,
    kind: String,
    prompt: String,
    options: Vec<String>,
    attempts: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    ungraded_attempt_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ungraded_response: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_correct: Option<bool>,
    solved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reveal: Option<CourseRevealDto>,
}

fn to_course_check(k: &LearningCheck, attempts: &[LearningAttempt]) -> CourseCheckDto {
    let mut ungraded_attempt_id = None;
    let mut last_correct = None;
    let mut solved = false;
    for a in attempts {
        match a.correct {
            None => {
                ungraded_attempt_id = Some(a.id);
            }
            Some(c) => {
                ungraded_attempt_id = None;
                last_correct = Some(c);
                solved = solved || c;
            }
        }
    }
    CourseCheckDto {
        id: k.id,
        objective: k.objective.clone(),
        kind: k.kind.clone(),
        prompt: k.prompt.clone(),
        options: check_options(k),
        attempts: attempts.len(),
        ungraded_attempt_id,
        ungraded_response: attempts
            .last()
            .filter(|a| a.correct.is_none())
            .map(|a| a.response.clone()),
        last_correct,
        solved,
        reveal: to_course_reveal(reveal_check(k, attempts)),
    }
}

#[derive(Serialize)]
struct CourseLessonDto {
    key: String,
    title: String,
    unit_title: String,
    objectives: Vec<String>,
    prereqs: Vec<String>,
    minutes: i32,
    status: String,
    issues: Vec<String>,
    progress: String,
    shaky_prereqs: Vec<String>,
    checks: Vec<CourseCheckDto>,
    body: Value,
}

#[derive(Serialize)]
struct CourseSourceDto {
    n: i32,
    title: String,
    url: String,
}

#[derive(Serialize)]
struct CourseDto {
    summary: CourseSummaryDto,
    goal: String,
    level: String,
    minutes_budget: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    max_sources: i32,
    max_minutes: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    outline: Option<Value>,
    lessons: Vec<CourseLessonDto>,
    sources: Vec<CourseSourceDto>,
}

async fn to_course(state: &AppState, c: &LearningCourse) -> Result<CourseDto, ApiError> {
    let v = load_course_view(state, c).await?;
    let summary = to_course_summary(state, c, &v).await?;
    let mut outline_parsed = CourseOutline::default();
    let outline_json = match c.outline.as_ref().filter(|v| !v.is_null()) {
        Some(raw) => {
            outline_parsed = serde_json::from_value(raw.clone())
                .map_err(|e| ApiError::internal("decode course outline", e))?;
            Some(raw.clone())
        }
        None => None,
    };
    let titles: HashMap<&str, &str> = v
        .lessons
        .iter()
        .map(|l| (l.key.as_str(), l.title.as_str()))
        .collect();
    let status_of: HashMap<&str, &str> = v
        .lessons
        .iter()
        .map(|l| (l.key.as_str(), l.status.as_str()))
        .collect();

    let study = studyable_units(c, &outline_parsed);
    let mut lessons = Vec::new();
    let mut sources = Vec::new();

    if study > 0 {
        for l in &v.lessons {
            if (l.unit_seq as usize) >= study {
                continue;
            }
            let unit_title = outline_parsed
                .units
                .get(l.unit_seq as usize)
                .map(|u| u.title.clone())
                .unwrap_or_default();
            let shaky_prereqs = l
                .prereqs
                .iter()
                .filter(|p| {
                    status_of.get(p.as_str()).copied() != Some("known")
                        && v.progress.get(p.as_str()).map(String::as_str) == Some("new")
                })
                .filter_map(|p| titles.get(p.as_str()).map(|t| (*t).to_owned()))
                .collect();
            let empty_checks = Vec::new();
            let empty_attempts = Vec::new();
            let checks = v
                .checks
                .get(&l.id)
                .unwrap_or(&empty_checks)
                .iter()
                .map(|k| {
                    let att = v.attempts.get(&k.id).unwrap_or(&empty_attempts);
                    to_course_check(k, att)
                })
                .collect();
            lessons.push(CourseLessonDto {
                key: l.key.clone(),
                title: l.title.clone(),
                unit_title,
                objectives: l.objectives.clone(),
                prereqs: l.prereqs.clone(),
                minutes: l.minutes,
                status: l.status.clone(),
                issues: l.issues.clone(),
                progress: v.progress.get(&l.key).cloned().unwrap_or_default(),
                shaky_prereqs,
                checks,
                body: l.body.clone(),
            });
        }
        let src_rows = q_learning::list_learning_sources(&state.pool, c.id)
            .await
            .map_err(|e| ApiError::internal("list learning sources", e))?;
        sources = src_rows
            .into_iter()
            .map(|s| CourseSourceDto {
                n: s.n,
                title: s.title,
                url: s.url,
            })
            .collect();
    }

    Ok(CourseDto {
        summary,
        goal: c.goal.clone(),
        level: c.level.clone(),
        minutes_budget: c.minutes_budget,
        chat_id: Some(c.chat_id),
        max_sources: c.max_sources,
        max_minutes: c.max_minutes,
        outline: outline_json,
        lessons,
        sources,
    })
}

async fn list_courses(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows: Vec<LearningCourse> = sqlx::query_as(
        "SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, \
                minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, \
                outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id \
         FROM learning_courses WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY created_at DESC, id DESC LIMIT 100",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list learning courses", e))?;

    let mut out = Vec::with_capacity(rows.len());
    for c in &rows {
        let v = load_course_view(&state, c).await?;
        out.push(to_course_summary(&state, c, &v).await?);
    }
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct CreateCourseRequest {
    topic: String,
    #[serde(default)]
    goal: Option<String>,
    level: String,
    minutes_budget: i64,
    #[serde(default)]
    persona_id: Option<Uuid>,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

async fn create_course(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateCourseRequest = decode_json(body).await?;
    let input = CourseInput {
        topic: req.topic,
        goal: req.goal.unwrap_or_default(),
        level: req.level,
        minutes_budget: req.minutes_budget,
        persona_id: req.persona_id,
        harness: req.harness.unwrap_or_default(),
        model: req.model.unwrap_or_default(),
        effort: req.effort.unwrap_or_default(),
        // Started from Learn, not a chat: no chat shows its card.
        origin_chat_id: None,
        origin_run_id: None,
    };
    let c = state
        .runs
        .start_course(user.workspace_id, user.id, input)
        .await?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

async fn get_course(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let c = q_learning::get_learning_course(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("get learning course", e))?
        .ok_or_else(not_found)?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn delete_course(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    state
        .runs
        .delete_course(user.workspace_id, user.id, id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct EditCourseOutlineUnitReq {
    title: String,
    lessons: Vec<String>,
}

#[derive(Deserialize)]
struct EditCourseOutlineRequest {
    units: Vec<EditCourseOutlineUnitReq>,
    #[serde(default)]
    known: Vec<String>,
}

async fn edit_course_outline(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: EditCourseOutlineRequest = decode_json(body).await?;
    let edit = OutlineEdit {
        units: req
            .units
            .into_iter()
            .map(|u| OutlineEditUnit {
                title: u.title,
                lessons: u.lessons,
            })
            .collect(),
        known: req.known,
    };
    let c = state
        .runs
        .edit_course_outline(user.workspace_id, user.id, id, &edit)
        .await?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct ApproveCourseRequest {
    #[serde(default)]
    max_sources: Option<i64>,
    #[serde(default)]
    max_minutes: Option<i64>,
    #[serde(default)]
    max_cost_usd: Option<f64>,
}

async fn approve_course(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: ApproveCourseRequest = decode_json(body).await?;
    let c = state
        .runs
        .approve_course(
            user.workspace_id,
            user.id,
            id,
            req.max_sources.unwrap_or(0),
            req.max_minutes.unwrap_or(0),
            req.max_cost_usd,
        )
        .await?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn start_course_next_part(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let c = state
        .runs
        .start_next_part(user.workspace_id, user.id, id)
        .await?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn stop_course(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let c = state
        .runs
        .stop_course(user.workspace_id, user.id, id)
        .await?;
    let out = to_course(&state, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct AttemptCourseCheckRequest {
    response: Vec<String>,
    confidence: i64,
}

async fn attempt_course_check(
    State(state): State<AppState>,
    Path((id, check_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: AttemptCourseCheckRequest = decode_json(body).await?;
    let res = state
        .runs
        .attempt_check(
            user.workspace_id,
            user.id,
            id,
            check_id,
            &req.response,
            req.confidence as i32,
        )
        .await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "id": res.attempt.id,
            "correct": res.attempt.correct,
            "reveal": to_course_reveal(res.reveal),
        }),
    ))
}

#[derive(Deserialize)]
struct GradeCourseAttemptRequest {
    correct: bool,
}

async fn grade_course_attempt(
    State(state): State<AppState>,
    Path((id, attempt_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: GradeCourseAttemptRequest = decode_json(body).await?;
    state
        .runs
        .grade_short_answer(user.workspace_id, user.id, id, attempt_id, req.correct)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct PostCourseTutorRequest {
    lesson: String,
    body: String,
}

async fn post_course_tutor_message(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: PostCourseTutorRequest = decode_json(body).await?;
    state
        .runs
        .post_tutor_message(user.workspace_id, user.id, id, &req.lesson, &req.body)
        .await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

// ===========================================================================
// 4. Library, Library Files, Library Links (`library*.go`)
// ===========================================================================

#[derive(sqlx::FromRow)]
struct LibraryItemRow {
    id: Uuid,
    kind: String,
    title: String,
    filename: String,
    content_type: String,
    size_bytes: i64,
    chat_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    reference: Option<String>,
    reference_persona_id: Option<Uuid>,
    source: String,
    url: String,
    note: String,
    site: String,
    video_id: String,
    link_status: String,
    summary: String,
    duration_ms: Option<i32>,
    width: Option<i32>,
    height: Option<i32>,
    poster_key: Option<String>,
    peaks: Option<Vec<u8>>,
    method: String,
    detail: String,
    source_id: Option<Uuid>,
    source_stamp: Option<DateTime<Utc>>,
    chat_title: Option<String>,
    persona_name: Option<String>,
    reference_persona_name: Option<String>,
    source_title: Option<String>,
    source_kind: Option<String>,
    source_updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct LibraryExportSourceDto {
    id: Uuid,
    kind: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Serialize)]
struct LibraryItemDto {
    id: Uuid,
    kind: String,
    title: String,
    filename: String,
    content_type: String,
    size_bytes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_name: Option<String>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    site: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    has_poster: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peaks: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    export_source: Option<LibraryExportSourceDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_persona_name: Option<String>,
}

fn export_app(canvas_kind: &str) -> &'static str {
    match canvas_kind {
        "design" => "designs",
        _ => "docs",
    }
}

fn to_library_item(l: LibraryItemRow) -> LibraryItemDto {
    let mut out = LibraryItemDto {
        id: l.id,
        kind: l.kind.clone(),
        title: l.title,
        filename: l.filename,
        content_type: l.content_type,
        size_bytes: l.size_bytes,
        chat_id: l.chat_id,
        chat_title: l.chat_title,
        persona_id: l.persona_id,
        persona_name: l.persona_name,
        created_at: l.created_at,
        source: Some(l.source),
        url: None,
        note: None,
        site: None,
        video_id: None,
        link_status: None,
        summary: None,
        duration_ms: None,
        width: None,
        height: None,
        has_poster: None,
        method: None,
        peaks: None,
        detail: None,
        export_source: None,
        reference: None,
        reference_persona_id: None,
        reference_persona_name: None,
    };
    if l.kind == "link" {
        out.url = Some(l.url);
        out.note = Some(l.note);
        out.site = Some(l.site);
        out.video_id = Some(l.video_id);
        out.summary = Some(l.summary);
        out.link_status = Some(l.link_status);
    }
    if l.kind == "video" {
        out.duration_ms = l.duration_ms;
        out.width = l.width;
        out.height = l.height;
        out.has_poster = Some(l.poster_key.is_some());
    }
    if l.kind == "audio" {
        out.duration_ms = l.duration_ms;
        if !l.method.is_empty() {
            out.method = Some(l.method);
        }
        if let Some(p) = l.peaks.filter(|p| !p.is_empty()) {
            out.peaks = Some(p.into_iter().map(i32::from).collect());
        }
    }
    if (l.kind == "file" || l.kind == "export") && !l.detail.is_empty() {
        out.detail = Some(l.detail);
    }
    if l.kind == "export"
        && let Some(src_id) = l.source_id
    {
        let kind = export_app(l.source_kind.as_deref().unwrap_or(""));
        let (status, title) = match l.source_title {
            None => ("deleted", None),
            Some(t)
                if l.source_updated_at
                    .zip(l.source_stamp)
                    .is_some_and(|(u, s)| u > s) =>
            {
                ("changed", Some(t))
            }
            Some(t) => ("current", Some(t)),
        };
        out.export_source = Some(LibraryExportSourceDto {
            id: src_id,
            kind,
            status,
            title,
        });
    }
    if let Some(ref r) = l.reference
        && (r == "self" || l.reference_persona_id.is_some())
    {
        out.reference = Some(r.clone());
        out.reference_persona_id = l.reference_persona_id;
        out.reference_persona_name = l.reference_persona_name;
    }
    out
}

const LIBRARY_ITEM_DETAIL_SELECT: &str = "\
SELECT l.id, l.kind, l.title, l.filename, l.content_type, l.size_bytes, \
       l.chat_id, l.persona_id, l.created_at, l.reference, l.reference_persona_id, \
       l.source, l.url, l.note, l.site, l.video_id, l.link_status, l.summary, \
       l.duration_ms, l.width, l.height, l.poster_key, l.peaks, l.method, \
       l.detail, l.source_id, l.source_stamp, \
       c.title AS chat_title, p.name AS persona_name, rp.name AS reference_persona_name, \
       cv.title AS source_title, cv.kind AS source_kind, cv.updated_at AS source_updated_at \
FROM library_items l \
LEFT JOIN chat_sessions c ON c.id = l.chat_id \
LEFT JOIN personas p ON p.id = l.persona_id \
LEFT JOIN personas rp ON rp.id = l.reference_persona_id \
LEFT JOIN chat_canvases cv ON cv.id = l.source_id";

#[derive(Deserialize)]
struct ListLibraryQuery {
    kind: Option<String>,
    offset: Option<i64>,
}

async fn list_library_items(
    State(state): State<AppState>,
    Query(q): Query<ListLibraryQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let offset = q.offset.unwrap_or(0).max(0);
    let sql = format!(
        "{LIBRARY_ITEM_DETAIL_SELECT} \
         WHERE l.workspace_id = $1 AND l.user_id = $2 \
           AND ($3::text IS NULL OR l.kind = $3) \
         ORDER BY l.created_at DESC, l.id DESC \
         LIMIT $4 OFFSET $5"
    );
    let rows: Vec<LibraryItemRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&q.kind)
        .bind(LIBRARY_PAGE_SIZE + 1)
        .bind(offset)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list library items", e))?;

    let has_more = rows.len() as i64 > LIBRARY_PAGE_SIZE;
    let items: Vec<LibraryItemDto> = rows
        .into_iter()
        .take(LIBRARY_PAGE_SIZE as usize)
        .map(to_library_item)
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "items": items, "has_more": has_more }),
    ))
}

async fn get_library_item(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sql = format!(
        "{LIBRARY_ITEM_DETAIL_SELECT} \
         WHERE l.id = $1 AND l.workspace_id = $2 AND l.user_id = $3"
    );
    let row: Option<LibraryItemRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(item_id)
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("get library item", e))?;
    let row = row.ok_or_else(not_found)?;
    Ok(json_response(StatusCode::OK, &to_library_item(row)))
}

#[derive(Deserialize)]
struct ContentQuery {
    #[serde(default)]
    download: Option<bool>,
}

async fn get_library_item_content(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    Query(q): Query<ContentQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    #[derive(sqlx::FromRow)]
    struct ItemBlob {
        kind: String,
        filename: String,
        content_type: String,
        blob_key: String,
    }
    let row: Option<ItemBlob> = sqlx::query_as(
        "SELECT kind, filename, content_type, blob_key \
         FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library item content", e))?;
    let item = row.ok_or_else(not_found)?;
    if item.blob_key.is_empty() {
        return Err(not_found());
    }
    let mut obj = match state.blobs.get(ARTIFACT_BUCKET, &item.blob_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(not_found()),
        Err(e) => return Err(ApiError::internal("get library blob", e)),
    };
    let mut data = Vec::new();
    obj.body
        .read_to_end(&mut data)
        .await
        .map_err(|e| ApiError::internal("read library blob", e))?;

    let download = q.download.unwrap_or(false) || item.kind == "file";
    let disp = if download {
        format!(
            "attachment; filename=\"{}\"",
            item.filename.replace('"', "")
        )
    } else {
        format!("inline; filename=\"{}\"", item.filename.replace('"', ""))
    };
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&item.content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&disp) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok((StatusCode::OK, headers, data).into_response())
}

async fn delete_library_item(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    #[derive(sqlx::FromRow)]
    struct DeletedRow {
        blob_key: String,
        poster_key: Option<String>,
        orphaned: bool,
    }
    let row: Option<DeletedRow> = sqlx::query_as(
        "WITH del AS ( \
           DELETE FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3 \
           RETURNING blob_key, poster_key \
         ) \
         SELECT del.blob_key, del.poster_key, \
                NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.blob_key = del.blob_key) AS orphaned \
         FROM del",
    )
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("delete library item", e))?;
    let Some(d) = row else {
        return Err(not_found());
    };
    if d.orphaned && !d.blob_key.is_empty() {
        let _ = state.blobs.delete(ARTIFACT_BUCKET, &d.blob_key).await;
    }
    if let Some(pk) = d.poster_key.filter(|k| !k.is_empty()) {
        let _ = state.blobs.delete(ARTIFACT_BUCKET, &pk).await;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct BulkDeleteLibraryRequest {
    ids: Vec<Uuid>,
}

async fn bulk_delete_library_items(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: BulkDeleteLibraryRequest = decode_json(body).await?;
    if req.ids.is_empty() {
        return Err(invalid("ids", "provide at least one item id"));
    }
    if req.ids.len() > MAX_LIBRARY_BULK_DELETE {
        return Err(invalid(
            "ids",
            format!("at most {MAX_LIBRARY_BULK_DELETE} items at once"),
        ));
    }
    let mut seen = HashSet::with_capacity(req.ids.len());
    let ids: Vec<Uuid> = req.ids.into_iter().filter(|id| seen.insert(*id)).collect();

    #[derive(sqlx::FromRow)]
    struct DeletedRow {
        blob_key: String,
        poster_key: Option<String>,
        orphaned: bool,
    }
    let rows: Vec<DeletedRow> = sqlx::query_as(
        "WITH del AS ( \
           DELETE FROM library_items \
           WHERE id = ANY($1::uuid[]) AND workspace_id = $2 AND user_id = $3 \
           RETURNING blob_key, poster_key \
         ) \
         SELECT del.blob_key, del.poster_key, \
                NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.blob_key = del.blob_key) AS orphaned \
         FROM del",
    )
    .bind(&ids)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("bulk delete library items", e))?;

    let mut deleted_blobs = HashSet::new();
    let mut deleted_posters = HashSet::new();
    for d in &rows {
        if d.orphaned && !d.blob_key.is_empty() && deleted_blobs.insert(d.blob_key.clone()) {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &d.blob_key).await;
        }
        if let Some(pk) = d.poster_key.as_ref().filter(|k| !k.is_empty())
            && deleted_posters.insert(pk.clone())
        {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, pk).await;
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &json!({ "deleted": rows.len() }),
    ))
}

async fn check_library_media_room(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    chat_id: Option<Uuid>,
    size: i64,
    field: &str,
    noun: &str,
) -> Result<(), ApiError> {
    let budget = vesper_runner::store::chat::resolve_media_quota_budget(
        &state.pool,
        ws,
        user_id,
        None,
        chat_id,
    )
    .await
    .map_err(|e| ApiError::internal("library stored bytes", e))?;
    if !budget.can_add(size) {
        let label = budget.limit_label();
        let target = if budget.is_space_bucket {
            "this Space's media storage"
        } else {
            "your Library"
        };
        return Err(invalid(
            field,
            format!("{target} is full ({label}): remove {noun} you no longer need"),
        ));
    }
    Ok(())
}

fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
}

fn truncate_runes(s: &str, max_runes: usize) -> String {
    s.chars().take(max_runes).collect()
}

fn strip_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx > 0 => &name[..idx],
        _ => name,
    }
}

async fn upload_library_item(
    State(state): State<AppState>,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let up = read_multipart_file(&headers, body).await?;
    let size = up.bytes.len() as i64;
    let head = &up.bytes[..up.bytes.len().min(512)];
    let name = chat_attachment_name(&up.filename);

    // 1. Audio upload
    if !audio_name_type(&name).is_empty() {
        if size <= 0 {
            return Err(invalid("file", "the file is empty"));
        }
        if size > MAX_CHAT_ATTACHMENT_BYTES {
            return Err(invalid("file", "audio files are limited to 25 MB"));
        }
        let mut cursor = Cursor::new(&up.bytes);
        let info = read_audio_info(&name, &mut cursor, size)
            .map_err(|_| invalid("file", format!("{name} isn't a valid audio file")))?;
        check_library_media_room(
            &state,
            user.workspace_id,
            user.id,
            None,
            size,
            "file",
            "items",
        )
        .await?;
        let mut title = strip_ext(&name).trim().to_owned();
        if title.is_empty() {
            title = "Uploaded audio".to_owned();
        }
        title = truncate_runes(&title, MAX_LIBRARY_TITLE_RUNES);
        let key = chat_attachment_key(user.workspace_id, user.id);
        state
            .blobs
            .put(
                ARTIFACT_BUCKET,
                &key,
                Cursor::new(up.bytes),
                size as u64,
                &info.content_type,
            )
            .await
            .map_err(|e| ApiError::internal("put library audio", e))?;
        let duration = (info.duration_ms > 0).then_some(info.duration_ms);
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source, duration_ms, peaks, method) \
             VALUES ($1, $2, 'audio', $3, $4, $5, $6, $7, 'upload', $8, $9, '') RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&title)
        .bind(&name)
        .bind(&info.content_type)
        .bind(size)
        .bind(&key)
        .bind(duration)
        .bind(&info.peaks)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("create library audio", e))?;
        let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
        let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal("load library audio", e))?;
        return Ok(json_response(StatusCode::CREATED, &to_library_item(row)));
    }

    // 2. Non-image generic file upload
    if !is_image_name(&name) {
        if size <= 0 {
            return Err(invalid("file", "the file is empty"));
        }
        if size > MAX_CHAT_ATTACHMENT_BYTES {
            return Err(invalid("file", "files are limited to 25 MB"));
        }
        let ct = file_type(&name, head).map_err(|e| invalid("file", e))?;
        let mut cursor = Cursor::new(&up.bytes);
        let prev = build_file_preview(&name, &mut cursor, size as u64)
            .map_err(|e| ApiError::internal("build file preview", e))?;
        check_library_media_room(
            &state,
            user.workspace_id,
            user.id,
            None,
            size,
            "file",
            "items",
        )
        .await?;
        let title = truncate_runes(name.trim(), MAX_LIBRARY_TITLE_RUNES);
        let detail = truncate_runes(&file_detail(&prev), 200);
        let key = chat_attachment_key(user.workspace_id, user.id);
        state
            .blobs
            .put(
                ARTIFACT_BUCKET,
                &key,
                Cursor::new(up.bytes),
                size as u64,
                &ct,
            )
            .await
            .map_err(|e| ApiError::internal("put library file", e))?;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source, detail) \
             VALUES ($1, $2, 'file', $3, $4, $5, $6, $7, 'upload', $8) RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&title)
        .bind(&name)
        .bind(&ct)
        .bind(size)
        .bind(&key)
        .bind(&detail)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("create library file", e))?;
        let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
        let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ApiError::internal("load library file", e))?;
        return Ok(json_response(StatusCode::CREATED, &to_library_item(row)));
    }

    // 3. Image upload
    let ct = chat_attachment_type(&name, size, head)?;
    if generated_image_type(head).is_none() {
        return Err(invalid(
            "file",
            format!(
                "{name} isn't supported: the Library takes PNG, JPEG, GIF or WebP images and MP3, WAV, OGG or M4A audio"
            ),
        ));
    }
    check_library_media_room(
        &state,
        user.workspace_id,
        user.id,
        None,
        size,
        "file",
        "images",
    )
    .await?;
    let mut title = strip_ext(&name).trim().to_owned();
    if title.is_empty() {
        title = "Uploaded image".to_owned();
    }
    title = truncate_runes(&title, MAX_LIBRARY_TITLE_RUNES);
    let key = chat_attachment_key(user.workspace_id, user.id);
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            Cursor::new(up.bytes),
            size as u64,
            ct,
        )
        .await
        .map_err(|e| ApiError::internal("put library image", e))?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, source) \
         VALUES ($1, $2, 'image', $3, $4, $5, $6, $7, 'upload') RETURNING id",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&title)
    .bind(&name)
    .bind(ct)
    .bind(size)
    .bind(&key)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("create library image", e))?;
    let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
    let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("load library image", e))?;
    Ok(json_response(StatusCode::CREATED, &to_library_item(row)))
}

#[derive(Deserialize)]
struct RenameLibraryItemRequest {
    title: String,
}

async fn rename_library_item(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: RenameLibraryItemRequest = decode_json(body).await?;
    let title = req.title.trim().to_owned();
    let len = title.chars().count();
    if len == 0 || len > MAX_LIBRARY_TITLE_RUNES {
        return Err(invalid(
            "title",
            format!("provide 1–{MAX_LIBRARY_TITLE_RUNES} characters"),
        ));
    }
    let updated: Option<Uuid> = sqlx::query_scalar(
        "UPDATE library_items SET title = $1 WHERE id = $2 AND workspace_id = $3 AND user_id = $4 RETURNING id",
    )
    .bind(&title)
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("rename library item", e))?;
    let Some(id) = updated else {
        return Err(not_found());
    };
    let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
    let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("load renamed library item", e))?;
    Ok(json_response(StatusCode::OK, &to_library_item(row)))
}

#[derive(Deserialize)]
struct SaveLibraryDiagramRequest {
    message_id: Uuid,
    svg: String,
}

async fn save_library_diagram(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SaveLibraryDiagramRequest = decode_json(body).await?;
    #[derive(sqlx::FromRow)]
    struct MsgRow {
        id: Uuid,
        session_id: Uuid,
        role: String,
        persona_id: Option<Uuid>,
    }
    let msg: Option<MsgRow> =
        sqlx::query_as("SELECT id, session_id, role, persona_id FROM chat_messages WHERE id = $1")
            .bind(req.message_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get chat message", e))?;
    let msg = msg.ok_or_else(not_found)?;
    let chat_title: Option<String> = sqlx::query_scalar(
        "SELECT title FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(msg.session_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat session", e))?;
    let chat_title = chat_title.ok_or_else(not_found)?;
    if msg.role != "assistant" {
        return Err(invalid("message_id", "not an assistant reply"));
    }
    let svg = check_library_diagram(&req.svg)?;
    let key = library_diagram_key(user.workspace_id, user.id, &svg);

    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM library_items WHERE workspace_id = $1 AND user_id = $2 AND kind = 'diagram' AND blob_key = $3",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&key)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library diagram", e))?;

    let id = if let Some(id) = existing {
        id
    } else {
        let svg_len = svg.len() as i64;
        check_library_media_room(
            &state,
            user.workspace_id,
            user.id,
            Some(msg.session_id),
            svg_len,
            "svg",
            "items",
        )
        .await?;
        state
            .blobs
            .put(
                ARTIFACT_BUCKET,
                &key,
                Cursor::new(svg),
                svg_len as u64,
                LIBRARY_DIAGRAM_TYPE,
            )
            .await
            .map_err(|e| ApiError::internal("put library diagram", e))?;
        sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id) \
             VALUES ($1, $2, 'diagram', $3, 'diagram.svg', $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (workspace_id, user_id, blob_key) WHERE kind = 'diagram' DO UPDATE SET blob_key = EXCLUDED.blob_key \
             RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(library_diagram_title(&chat_title))
        .bind(LIBRARY_DIAGRAM_TYPE)
        .bind(svg_len)
        .bind(&key)
        .bind(msg.session_id)
        .bind(msg.id)
        .bind(msg.persona_id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("create library diagram", e))?
    };

    let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
    let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("load library diagram", e))?;
    Ok(json_response(StatusCode::CREATED, &to_library_item(row)))
}

#[derive(Deserialize)]
struct SetLibraryReferenceRequest {
    role: String,
    #[serde(default)]
    persona_id: Option<Uuid>,
}

async fn set_library_reference(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SetLibraryReferenceRequest = decode_json(body).await?;
    let persona_id = match req.role.as_str() {
        "self" => {
            if req.persona_id.is_some() {
                return Err(invalid("persona_id", "only for role persona"));
            }
            None
        }
        "persona" => {
            let pid = req
                .persona_id
                .ok_or_else(|| invalid("persona_id", "required for role persona"))?;
            let exists: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM personas WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
            )
            .bind(pid)
            .bind(user.workspace_id)
            .bind(user.id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("check persona", e))?;
            if exists.is_none() {
                return Err(invalid("persona_id", "not one of your personas"));
            }
            Some(pid)
        }
        _ => return Err(invalid("role", "persona or self")),
    };
    apply_library_reference(
        &state,
        user.workspace_id,
        user.id,
        item_id,
        Some(&req.role),
        persona_id,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn clear_library_reference(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    apply_library_reference(&state, user.workspace_id, user.id, item_id, None, None).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn apply_library_reference(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    item_id: Uuid,
    role: Option<&str>,
    persona_id: Option<Uuid>,
) -> Result<(), ApiError> {
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin reference tx", e))?;
    let kind: Option<String> = sqlx::query_scalar(
        "SELECT kind FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
    )
    .bind(item_id)
    .bind(ws)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("get library item for reference", e))?;
    let Some(kind) = kind else {
        return Err(not_found());
    };
    if let Some(r) = role {
        if kind != "image" {
            return Err(invalid("role", "only an image can be a reference"));
        }
        sqlx::query(
            "UPDATE library_items SET reference = NULL, reference_persona_id = NULL \
             WHERE workspace_id = $1 AND user_id = $2 AND reference = $3::text \
               AND ($3::text = 'self' OR reference_persona_id = $4::uuid)",
        )
        .bind(ws)
        .bind(user_id)
        .bind(r)
        .bind(persona_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::internal("clear library reference role", e))?;
    }
    sqlx::query(
        "UPDATE library_items SET reference = $1, reference_persona_id = $2 \
         WHERE id = $3 AND workspace_id = $4 AND user_id = $5",
    )
    .bind(role)
    .bind(persona_id)
    .bind(item_id)
    .bind(ws)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| ApiError::internal("set library reference", e))?;
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit library reference", e))?;
    Ok(())
}

async fn get_library_file_preview(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    #[derive(sqlx::FromRow)]
    struct FileRow {
        kind: String,
        filename: String,
        blob_key: String,
    }
    let row: Option<FileRow> = sqlx::query_as(
        "SELECT kind, filename, blob_key FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library file", e))?;
    let item = row.ok_or_else(not_found)?;
    if item.kind != "file" || item.blob_key.is_empty() {
        return Err(not_found());
    }
    let obj = match state.blobs.get(ARTIFACT_BUCKET, &item.blob_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(not_found()),
        Err(e) => return Err(ApiError::internal("get library file blob", e)),
    };
    let mut data = Vec::new();
    obj.body
        .take((MAX_CHAT_ATTACHMENT_BYTES + 1) as u64)
        .read_to_end(&mut data)
        .await
        .map_err(|e| ApiError::internal("read library file blob", e))?;
    let size = data.len() as i64;
    let mut cursor = Cursor::new(data);
    let p = build_file_preview(&item.filename, &mut cursor, size as u64)
        .map_err(|e| ApiError::internal("build library file preview", e))?;
    let entries: Vec<Value> = p
        .entries
        .into_iter()
        .map(|e| json!({"name": e.name, "size": e.size}))
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "kind": p.kind,
            "total": p.total,
            "truncated": p.truncated,
            "lines": p.lines,
            "rows": p.rows,
            "entries": entries,
        }),
    ))
}

fn library_link_title(title: &str, link: &str) -> String {
    if !title.is_empty() {
        return truncate_runes(title, LIBRARY_LINK_MAX_TITLE);
    }
    let t = url::Url::parse(link)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?.trim_start_matches("www.");
            Some(format!("{host}{}", u.path().trim_end_matches('/')))
        })
        .unwrap_or_else(|| link.to_owned());
    truncate_runes(&t, LIBRARY_LINK_MAX_TITLE)
}

#[derive(Deserialize)]
struct SaveLibraryLinkRequest {
    message_id: Uuid,
    url: String,
}

async fn save_library_link(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: SaveLibraryLinkRequest = decode_json(body).await?;
    #[derive(sqlx::FromRow)]
    struct MsgRow {
        id: Uuid,
        session_id: Uuid,
        role: String,
        body_md: String,
        persona_id: Option<Uuid>,
    }
    let msg: Option<MsgRow> = sqlx::query_as(
        "SELECT id, session_id, role, body_md, persona_id FROM chat_messages WHERE id = $1",
    )
    .bind(req.message_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat message", e))?;
    let msg = msg.ok_or_else(not_found)?;
    let owns: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(msg.session_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("check chat ownership", e))?;
    if owns.is_none() {
        return Err(not_found());
    }
    if msg.role != "assistant" {
        return Err(invalid("message_id", "not an assistant reply"));
    }
    if !msg.body_md.contains(&req.url) {
        return Err(invalid("url", "that reply doesn't recommend this link"));
    }
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM library_items WHERE workspace_id = $1 AND user_id = $2 AND kind = 'link' AND url = $3",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&req.url)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library link", e))?;

    let id = if let Some(id) = existing {
        id
    } else {
        let title = library_link_title("", &req.url);
        let site = url::Url::parse(&req.url)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            })
            .unwrap_or_default();
        sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, url, note, site, video_id) \
             VALUES ($1, $2, 'link', $3, '', $4, 0, '', $5, $6, $7, $8, '', $9, '') RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&title)
        .bind(LIBRARY_LINK_TYPE)
        .bind(msg.session_id)
        .bind(msg.id)
        .bind(msg.persona_id)
        .bind(&req.url)
        .bind(&site)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("create library link", e))?
    };

    let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
    let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("load library link", e))?;
    Ok(json_response(StatusCode::CREATED, &to_library_item(row)))
}

#[derive(Deserialize)]
struct SetLibraryLinkStatusRequest {
    status: String,
}

async fn set_library_link_status(
    State(state): State<AppState>,
    Path(item_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SetLibraryLinkStatusRequest = decode_json(body).await?;
    if req.status != "to_read" && req.status != "done" {
        return Err(invalid("status", "to_read or done"));
    }
    let updated: Option<Uuid> = sqlx::query_scalar(
        "UPDATE library_items SET link_status = $1 \
         WHERE id = $2 AND workspace_id = $3 AND user_id = $4 AND kind = 'link' RETURNING id",
    )
    .bind(&req.status)
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("set library link status", e))?;
    if updated.is_none() {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn save_library_link_summary(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: SaveLibraryLinkRequest = decode_json(body).await?;
    #[derive(sqlx::FromRow)]
    struct MsgRow {
        id: Uuid,
        session_id: Uuid,
        seq: i64,
        role: String,
        body_md: String,
        persona_id: Option<Uuid>,
    }
    let msg: Option<MsgRow> = sqlx::query_as(
        "SELECT id, session_id, seq, role, body_md, persona_id FROM chat_messages WHERE id = $1",
    )
    .bind(req.message_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat message", e))?;
    let msg = msg.ok_or_else(not_found)?;
    let owns: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(msg.session_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("check chat ownership", e))?;
    if owns.is_none() {
        return Err(not_found());
    }
    if msg.role != "assistant" {
        return Err(invalid("message_id", "not an assistant reply"));
    }
    let all: Vec<MsgRow> = sqlx::query_as(
        "SELECT id, session_id, seq, role, body_md, persona_id \
         FROM chat_messages WHERE session_id = $1 AND seq <= $2 ORDER BY seq ASC",
    )
    .bind(msg.session_id)
    .bind(msg.seq)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal("list chat messages", e))?;

    let mut last_user: Option<&MsgRow> = None;
    let mut is_summary = false;
    for m in &all {
        if m.id == msg.id {
            is_summary = last_user.is_some_and(|u| {
                u.body_md.contains("Summarize this ") && u.body_md.contains(&req.url)
            });
            break;
        }
        if m.role == "user" {
            last_user = Some(m);
        }
    }
    if !is_summary {
        return Err(invalid(
            "message_id",
            "that reply isn't a summary of this link",
        ));
    }

    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM library_items WHERE workspace_id = $1 AND user_id = $2 AND kind = 'link' AND url = $3",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&req.url)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library link", e))?;

    let id = if let Some(id) = existing {
        id
    } else {
        let from = all
            .iter()
            .find(|m| m.role == "assistant" && m.body_md.contains(&req.url))
            .ok_or_else(|| invalid("url", "this chat doesn't recommend that link"))?;
        let title = library_link_title("", &req.url);
        let site = url::Url::parse(&req.url)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| h.trim_start_matches("www.").to_owned())
            })
            .unwrap_or_default();
        sqlx::query_scalar(
            "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, url, note, site, video_id) \
             VALUES ($1, $2, 'link', $3, '', $4, 0, '', $5, $6, $7, $8, '', $9, '') RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .bind(&title)
        .bind(LIBRARY_LINK_TYPE)
        .bind(msg.session_id)
        .bind(from.id)
        .bind(from.persona_id)
        .bind(&req.url)
        .bind(&site)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("create library link", e))?
    };

    let summary = truncate_runes(&msg.body_md, LIBRARY_LINK_MAX_SUMMARY);
    sqlx::query(
        "UPDATE library_items SET summary = $1 WHERE id = $2 AND workspace_id = $3 AND user_id = $4",
    )
    .bind(&summary)
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("set library link summary", e))?;

    let sql = format!("{LIBRARY_ITEM_DETAIL_SELECT} WHERE l.id = $1");
    let row: LibraryItemRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("load library link summary", e))?;
    Ok(json_response(StatusCode::CREATED, &to_library_item(row)))
}

// ===========================================================================
// 5. Spaces, Space Context, and Canvases
// ===========================================================================

fn space_source_key(ws: Uuid, user: Uuid) -> String {
    format!("chat-spaces/{ws}/{user}/{}", Uuid::new_v4())
}

async fn own_space(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    space_id: Uuid,
) -> Result<ChatSpace, ApiError> {
    q_spaces::get_chat_space(&state.pool, space_id, ws, user_id)
        .await
        .map_err(|e| ApiError::internal("get chat space", e))?
        .ok_or_else(not_found)
}

#[derive(Serialize)]
struct SpaceRepoDto {
    id: Uuid,
    repo_url: String,
    read_only: bool,
    created_at: DateTime<Utc>,
}

fn to_space_repo(r: ChatSpaceRepository) -> SpaceRepoDto {
    SpaceRepoDto {
        id: r.id,
        repo_url: r.repo_url,
        read_only: r.read_only,
        created_at: r.created_at,
    }
}

#[derive(Serialize)]
struct SpaceKnowledgeLinkDto {
    id: Uuid,
    kind: String,
    path: String,
    is_default_target: bool,
    pinned: bool,
    page_count: i64,
    created_at: DateTime<Utc>,
}

async fn to_space_knowledge_link(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    l: ChatSpaceKnowledgeLink,
) -> Result<SpaceKnowledgeLinkDto, ApiError> {
    let page_count = if l.kind == "folder" {
        q_spaces::count_notes_in_folder_prefix(&state.pool, ws, Some(user_id), &l.path)
            .await
            .map_err(|e| ApiError::internal("count notes in folder", e))?
            .unwrap_or(0) as i64
    } else {
        1
    };
    Ok(SpaceKnowledgeLinkDto {
        id: l.id,
        kind: l.kind,
        path: l.path,
        is_default_target: l.is_default_target,
        pinned: l.pinned,
        page_count,
        created_at: l.created_at,
    })
}

#[derive(Serialize)]
struct SpacePersonaRefDto {
    id: Uuid,
    name: String,
    color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
}

#[derive(Serialize)]
struct ChatSpaceDto {
    id: Uuid,
    name: String,
    description: String,
    color: String,
    instructions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<SpacePersonaRefDto>,
    connector_ids: Vec<Uuid>,
    space_memory: bool,
    chat_count: i64,
    source_count: i64,
    memory_count: i64,
    repo_count: i64,
    knowledge_count: i64,
    open_task_count: i64,
    repositories: Vec<SpaceRepoDto>,
    knowledge_links: Vec<SpaceKnowledgeLinkDto>,
    inline_tokens: i64,
    last_activity_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_chat_id: Option<Uuid>,
    coordinator_default_tier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_thread_budget_tokens: Option<i64>,
    coordinator_max_parallel: i32,
    vm_deps: vmdeps::SpaceConfig,
    pr_gates: PrGatesPolicy,
    resource_overrides: vesper_core::space_resources::SpaceResourceOverrides,
    default_backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host_node_id: Option<String>,
    host_locked: bool,
    host_approval_mode: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn to_spaces(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    spaces: Vec<ChatSpace>,
) -> Result<Vec<ChatSpaceDto>, ApiError> {
    if spaces.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = spaces.iter().map(|s| s.id).collect();

    #[derive(sqlx::FromRow)]
    struct PersonaBrief {
        id: Uuid,
        name: String,
        color: String,
        avatar_key: Option<String>,
    }

    let stats_fut = async {
        q_spaces::chat_space_stats(&state.pool, &ids)
            .await
            .map_err(|e| ApiError::internal("chat space stats", e))
    };
    let repos_fut = async {
        q_spaces::list_chat_space_repositories_by_space_ids(&state.pool, &ids)
            .await
            .map_err(|e| ApiError::internal("list space repos", e))
    };
    let links_fut = async {
        q_spaces::list_chat_space_knowledge_links_by_space_ids(&state.pool, &ids)
            .await
            .map_err(|e| ApiError::internal("list space knowledge links", e))
    };
    let sources_fut = async {
        q_spaces::list_chat_space_sources_by_space_ids(&state.pool, &ids)
            .await
            .map_err(|e| ApiError::internal("list space sources", e))
    };
    let personas_fut = async {
        sqlx::query_as::<_, PersonaBrief>(
            "SELECT id, name, color, avatar_key FROM personas WHERE workspace_id = $1 AND (user_id = $2 OR user_id IS NULL)",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list personas for spaces", e))
    };

    let (stats, repo_rows, link_rows, source_rows, personas) =
        tokio::try_join!(stats_fut, repos_fut, links_fut, sources_fut, personas_fut)?;

    let stats_by_id: HashMap<Uuid, _> = stats.into_iter().map(|s| (s.id, s)).collect();

    let mut repos_by_space: HashMap<Uuid, Vec<ChatSpaceRepository>> = HashMap::new();
    for r in repo_rows {
        repos_by_space.entry(r.space_id).or_default().push(r);
    }

    let folder_paths: Vec<String> = link_rows
        .iter()
        .filter(|l| l.kind == "folder")
        .map(|l| l.path.clone())
        .collect();
    let folder_counts = if folder_paths.is_empty() {
        HashMap::new()
    } else {
        q_spaces::count_notes_in_folder_prefixes(&state.pool, ws, Some(user_id), &folder_paths)
            .await
            .map_err(|e| ApiError::internal("count notes in folders", e))?
    };

    let mut links_by_space: HashMap<Uuid, Vec<ChatSpaceKnowledgeLink>> = HashMap::new();
    for l in link_rows {
        links_by_space.entry(l.space_id).or_default().push(l);
    }

    let mut sources_by_space: HashMap<Uuid, Vec<ChatSpaceSource>> = HashMap::new();
    for src in source_rows {
        sources_by_space.entry(src.space_id).or_default().push(src);
    }

    let personas_by_id: HashMap<Uuid, PersonaBrief> =
        personas.into_iter().map(|p| (p.id, p)).collect();

    let mut out = Vec::with_capacity(spaces.len());
    for sp in spaces {
        let sources = sources_by_space.remove(&sp.id).unwrap_or_default();
        let st = stats_by_id.get(&sp.id);
        let repositories = repos_by_space
            .remove(&sp.id)
            .unwrap_or_default()
            .into_iter()
            .map(to_space_repo)
            .collect();
        let knowledge_links = links_by_space
            .remove(&sp.id)
            .unwrap_or_default()
            .into_iter()
            .map(|l| {
                let page_count = if l.kind == "folder" {
                    folder_counts.get(&l.path).copied().unwrap_or(0)
                } else {
                    1
                };
                SpaceKnowledgeLinkDto {
                    id: l.id,
                    kind: l.kind,
                    path: l.path,
                    is_default_target: l.is_default_target,
                    pinned: l.pinned,
                    page_count,
                    created_at: l.created_at,
                }
            })
            .collect();
        let persona = sp.persona_id.and_then(|pid| {
            personas_by_id.get(&pid).map(|p| SpacePersonaRefDto {
                id: p.id,
                name: p.name.clone(),
                color: p.color.clone(),
                avatar_url: p
                    .avatar_key
                    .as_ref()
                    .filter(|k| !k.is_empty())
                    .map(|_| format!("/api/v1/personas/{}/avatar", p.id)),
            })
        });
        let last_activity_at = st.map_or(sp.updated_at, |s| s.last_activity_at);
        let vm_deps_bytes = serde_json::to_vec(&sp.vm_deps).unwrap_or_default();
        let vm_deps = vmdeps::parse_space_config(&vm_deps_bytes);
        let pr_gates = parse_policy(&sp.pr_gates);
        let resource_overrides =
            vesper_core::space_resources::SpaceResourceOverrides::parse_clamped(
                &sp.resource_overrides,
            );

        out.push(ChatSpaceDto {
            id: sp.id,
            name: sp.name,
            description: sp.description,
            color: sp.color,
            instructions: sp.instructions,
            persona_id: sp.persona_id,
            persona,
            connector_ids: sp.connector_ids,
            space_memory: sp.space_memory,
            chat_count: st.map_or(0, |s| i64::from(s.chat_count)),
            source_count: st.map_or(0, |s| i64::from(s.source_count)),
            memory_count: st.map_or(0, |s| i64::from(s.memory_count)),
            repo_count: st.map_or(0, |s| i64::from(s.repo_count)),
            knowledge_count: st.map_or(0, |s| i64::from(s.knowledge_count)),
            open_task_count: st.map_or(0, |s| i64::from(s.open_task_count)),
            repositories,
            knowledge_links,
            inline_tokens: space_inline_tokens(&sources),
            last_activity_at,
            coordinator_chat_id: sp.coordinator_chat_id,
            coordinator_default_tier: sp.coordinator_default_tier,
            coordinator_thread_budget_tokens: sp.coordinator_thread_budget_tokens,
            coordinator_max_parallel: sp.coordinator_max_parallel,
            vm_deps,
            pr_gates,
            resource_overrides,
            default_backend: sp.default_backend,
            host_node_id: sp.host_node_id,
            host_locked: sp.host_locked,
            host_approval_mode: sp.host_approval_mode,
            created_at: sp.created_at,
            updated_at: sp.updated_at,
        });
    }
    Ok(out)
}

async fn to_space(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    sp: ChatSpace,
) -> Result<ChatSpaceDto, ApiError> {
    let mut items = to_spaces(state, ws, user_id, vec![sp]).await?;
    items
        .pop()
        .ok_or_else(|| ApiError::internal("to_space", "empty result"))
}

async fn list_chat_spaces(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = q_spaces::list_chat_spaces(&state.pool, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("list chat spaces", e))?;
    let spaces = to_spaces(&state, user.workspace_id, user.id, rows).await?;
    Ok(json_response(StatusCode::OK, &json!({ "spaces": spaces })))
}

#[derive(Deserialize)]
struct CreateChatSpaceRequest {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    persona_id: Option<Uuid>,
    #[serde(default)]
    connector_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    space_memory: Option<bool>,
    #[serde(default)]
    vm_deps: Option<vmdeps::SpaceConfig>,
    #[serde(default)]
    pr_gates: Option<Value>,
    #[serde(default)]
    resource_overrides: Option<Value>,
    #[serde(flatten)]
    execution: SpaceExecutionPatch,
}

fn parse_space_pr_gates_input(raw: Option<Value>) -> Result<Option<Value>, ApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let policy: PrGatesPolicy = serde_json::from_value(val).map_err(|e| {
        ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            format!("invalid PR gate settings: {e}"),
            "pr_gates",
        )
    })?;
    Ok(Some(policy.marshal_json_value()?))
}

fn parse_space_resource_overrides_input(raw: Option<Value>) -> Result<Option<Value>, ApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let overrides: vesper_core::space_resources::SpaceResourceOverrides =
        serde_json::from_value(val).map_err(|e| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                format!("invalid resource_overrides: {e}"),
                "resource_overrides",
            )
        })?;
    overrides.validate()?;
    let encoded = serde_json::to_value(overrides)
        .map_err(|e| ApiError::internal("encode resource_overrides", e))?;
    Ok(Some(encoded))
}

async fn create_chat_space(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateChatSpaceRequest = decode_json(body).await?;
    let name: String = req.name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 80 {
        return Err(invalid("name", "give a name of up to 80 characters"));
    }
    let description = req.description.unwrap_or_default().trim().to_owned();
    if description.chars().count() > 300 {
        return Err(invalid(
            "description",
            "keep the description to 300 characters",
        ));
    }
    // A new space without a color gets the first one.
    let color = req.color.unwrap_or_else(|| SPACE_COLORS[0].to_owned());
    if !SPACE_COLORS.contains(&color.as_str()) {
        return Err(invalid("color", space_color_message()));
    }
    let instructions = req.instructions.unwrap_or_default().trim().to_owned();
    if instructions.chars().count() > MAX_SPACE_INSTRUCTIONS {
        return Err(invalid(
            "instructions",
            format!("keep instructions to {MAX_SPACE_INSTRUCTIONS} characters"),
        ));
    }
    let have = q_spaces::list_chat_spaces(&state.pool, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("list chat spaces", e))?;
    if have.len() >= MAX_SPACES {
        return Err(invalid(
            "name",
            format!("you can have up to {MAX_SPACES} spaces"),
        ));
    }
    let vm_deps_val = match req.vm_deps {
        Some(cfg) => {
            let norm = vmdeps::normalize_space_config(cfg)?;
            Some(serde_json::to_value(norm).map_err(|e| ApiError::internal("encode vm_deps", e))?)
        }
        None => None,
    };
    let pr_gates_val = parse_space_pr_gates_input(req.pr_gates)?;
    let resource_overrides_val = parse_space_resource_overrides_input(req.resource_overrides)?;
    let exec = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire", e))?;
        check_space_execution(&mut conn, user.workspace_id, None, &req.execution).await?
    };
    let sp = q_spaces::create_chat_space(
        &state.pool,
        &q_spaces::CreateChatSpaceParams {
            workspace_id: user.workspace_id,
            user_id: user.id,
            name,
            description,
            color,
            instructions,
            persona_id: req.persona_id,
            connector_ids: req.connector_ids.unwrap_or_default(),
            space_memory: req.space_memory.unwrap_or(true),
            vm_deps: vm_deps_val,
            pr_gates: pr_gates_val,
            resource_overrides: resource_overrides_val,
            default_backend: exec.default_backend,
            host_node_id: exec.host_node_id.flatten(),
            host_locked: exec.host_locked,
            host_approval_mode: exec.host_approval_mode,
        },
    )
    .await
    .map_err(|e| ApiError::internal("create chat space", e))?
    .ok_or_else(|| ApiError::internal("create chat space", "no row returned"))?;
    let out = to_space(&state, user.workspace_id, user.id, sp).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

async fn get_chat_space(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let out = to_space(&state, user.workspace_id, user.id, sp).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct UpdateChatSpaceRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    instructions: Option<String>,
    #[serde(default)]
    persona_id: Option<String>,
    #[serde(default)]
    connector_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    space_memory: Option<bool>,
    #[serde(default)]
    vm_deps: Option<vmdeps::SpaceConfig>,
    #[serde(default)]
    pr_gates: Option<Value>,
    #[serde(default)]
    resource_overrides: Option<Value>,
    #[serde(flatten)]
    execution: SpaceExecutionPatch,
}

async fn update_chat_space(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: UpdateChatSpaceRequest = decode_json(body).await?;
    let name = match req.name {
        Some(raw) => {
            let n: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if n.is_empty() || n.chars().count() > 80 {
                return Err(invalid("name", "give a name of up to 80 characters"));
            }
            Some(n)
        }
        None => None,
    };
    let description = match req.description {
        Some(raw) => {
            let d = raw.trim().to_owned();
            if d.chars().count() > 300 {
                return Err(invalid(
                    "description",
                    "keep the description to 300 characters",
                ));
            }
            Some(d)
        }
        None => None,
    };
    let color = match req.color {
        Some(c) => {
            if !SPACE_COLORS.contains(&c.as_str()) {
                return Err(invalid("color", space_color_message()));
            }
            Some(c)
        }
        None => None,
    };
    let instructions = match req.instructions {
        Some(raw) => {
            let ins = raw.trim().to_owned();
            if ins.chars().count() > MAX_SPACE_INSTRUCTIONS {
                return Err(invalid(
                    "instructions",
                    format!("keep instructions to {MAX_SPACE_INSTRUCTIONS} characters"),
                ));
            }
            Some(ins)
        }
        None => None,
    };
    let mut clear_persona = false;
    let mut persona_id = None;
    if let Some(raw) = req.persona_id {
        if raw.is_empty() {
            clear_persona = true;
        } else {
            let parsed = Uuid::parse_str(&raw).map_err(|_| {
                invalid(
                    "persona_id",
                    "must be a persona id, or empty for the default persona",
                )
            })?;
            persona_id = Some(parsed);
        }
    }
    let vm_deps_val = match req.vm_deps {
        Some(cfg) => {
            let norm = vmdeps::normalize_space_config(cfg)?;
            Some(serde_json::to_value(norm).map_err(|e| ApiError::internal("encode vm_deps", e))?)
        }
        None => None,
    };
    let pr_gates_val = parse_space_pr_gates_input(req.pr_gates)?;
    let resource_overrides_val = parse_space_resource_overrides_input(req.resource_overrides)?;
    let current = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let exec = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire", e))?;
        check_space_execution(&mut conn, user.workspace_id, Some(&current), &req.execution).await?
    };
    let sp = q_spaces::update_chat_space(
        &state.pool,
        &q_spaces::UpdateChatSpaceParams {
            id: space_id,
            workspace_id: user.workspace_id,
            user_id: user.id,
            name,
            description,
            color,
            instructions,
            clear_persona,
            persona_id,
            connector_ids: req.connector_ids,
            space_memory: req.space_memory,
            vm_deps: vm_deps_val,
            pr_gates: pr_gates_val,
            resource_overrides: resource_overrides_val,
            default_backend: exec.default_backend,
            host_node_id: exec.host_node_id,
            host_locked: exec.host_locked,
            host_approval_mode: exec.host_approval_mode,
        },
    )
    .await
    .map_err(|e| ApiError::internal("update chat space", e))?
    .ok_or_else(not_found)?;
    let out = to_space(&state, user.workspace_id, user.id, sp).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn delete_chat_space(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    own_space(&state, user.workspace_id, user.id, space_id).await?;
    let keys = q_spaces::delete_chat_space(&state.pool, space_id, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("delete chat space", e))?;
    for k in keys {
        if !k.is_empty() {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &k).await;
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Serialize)]
struct SpaceSourceDto {
    id: Uuid,
    kind: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    content_type: String,
    size_bytes: i64,
    tokens: i32,
    delivery: &'static str,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
}

fn to_sources(rows: &[ChatSpaceSource]) -> Vec<SpaceSourceDto> {
    let delivery = space_delivery(rows);
    rows.iter()
        .zip(delivery)
        .map(|(r, del)| SpaceSourceDto {
            id: r.id,
            kind: r.kind.clone(),
            title: r.title.clone(),
            url: r.url.clone(),
            filename: r.filename.clone(),
            content_type: r.content_type.clone(),
            size_bytes: r.size_bytes,
            tokens: r.tokens,
            delivery: del,
            created_at: r.created_at,
            chat_id: r.chat_id,
        })
        .collect()
}

async fn list_chat_space_sources(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let rows = q_spaces::list_chat_space_sources(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list chat space sources", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "sources": to_sources(&rows),
            "inline_tokens": space_inline_tokens(&rows),
            "inline_budget": SPACE_INLINE_BUDGET,
        }),
    ))
}

fn source_title(given: Option<&str>, fallback: &str) -> String {
    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t = given.map(collapse).unwrap_or_default();
    if t.is_empty() {
        t = collapse(fallback);
    }
    if t.is_empty() {
        t = "Untitled".to_owned();
    }
    if t.chars().count() > 300 {
        let mut s: String = t.chars().take(299).collect();
        s.push('…');
        t = s;
    }
    t
}

fn source_text(field: &str, text: &str) -> Result<String, ApiError> {
    let trimmed = text.trim().to_owned();
    if trimmed.is_empty() {
        return Err(invalid(field, "is empty"));
    }
    if trimmed.chars().count() > MAX_SPACE_SOURCE_TEXT {
        return Err(invalid(
            field,
            format!("is too long: up to {MAX_SPACE_SOURCE_TEXT} characters"),
        ));
    }
    Ok(trimmed)
}

fn first_words(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let line = line.trim_start_matches(['#', '>', ' ', '-', '*']);
    if line.chars().count() > 60 {
        let mut s: String = line.chars().take(59).collect();
        s = s.trim_end().to_owned();
        s.push('…');
        s
    } else {
        line.to_owned()
    }
}

async fn check_source_room(state: &AppState, space_id: Uuid, size: i64) -> Result<(), ApiError> {
    let rows = q_spaces::list_chat_space_sources(&state.pool, space_id)
        .await
        .map_err(|e| ApiError::internal("check source room", e))?;
    if rows.len() >= MAX_SPACE_SOURCES {
        return Err(invalid(
            "kind",
            format!("a space holds up to {MAX_SPACE_SOURCES} sources; remove one first"),
        ));
    }
    let eff = vesper_runner::store::chat::resolve_effective_space_resources(
        &state.pool,
        Some(space_id),
        vesper_core::space_resources::server_default_desktop_overlay_gb(),
    )
    .await;
    let limit_bytes = eff.space_storage_bytes.max(MAX_SPACE_STORAGE_BYTES as i64);
    let total: i64 = rows.iter().map(|r| r.size_bytes).sum();
    if total + size > limit_bytes {
        let limit_mb = limit_bytes >> 20;
        return Err(invalid(
            "file",
            format!("a space holds up to {limit_mb} MB of sources; remove one first"),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct AddChatSpaceSourceRequest {
    kind: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    item_id: Option<Uuid>,
    #[serde(default)]
    canvas_id: Option<Uuid>,
}

async fn add_chat_space_source(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: AddChatSpaceSourceRequest = decode_json(body).await?;

    let title;
    let mut url_val: Option<String> = None;
    let mut filename: Option<String> = None;
    let mut content_type = "text/markdown".to_owned();
    let mut size_bytes = 0i64;
    let mut tokens = 0i32;
    let mut body_text = String::new();
    let mut blob_key: Option<String> = None;

    match req.kind.as_str() {
        "text" => {
            let text = source_text("text", req.text.as_deref().unwrap_or(""))?;
            title = source_title(req.title.as_deref(), &first_words(&text));
            body_text = text;
        }
        "website" => {
            let raw = req.url.as_deref().unwrap_or("").trim().to_owned();
            let parsed = url::Url::parse(&raw)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some())
                .ok_or_else(|| invalid("url", "must be a public http(s) address"))?;
            let host_title = parsed
                .host_str()
                .unwrap_or(&raw)
                .trim_start_matches("www.")
                .to_owned();
            let text = source_text("url", &format!("# {host_title}\n\n{raw}"))?;
            title = source_title(req.title.as_deref(), &host_title);
            url_val = Some(raw);
            body_text = text;
        }
        "link" | "library" => {
            let item_id = req.item_id.ok_or_else(|| invalid("item_id", "required"))?;
            #[derive(sqlx::FromRow)]
            struct LibSrc {
                kind: String,
                title: String,
                filename: String,
                content_type: String,
                size_bytes: i64,
                blob_key: String,
                url: String,
                note: String,
                summary: String,
            }
            let item: Option<LibSrc> = sqlx::query_as(
                "SELECT kind, title, filename, content_type, size_bytes, blob_key, url, note, summary \
                 FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
            )
            .bind(item_id)
            .bind(user.workspace_id)
            .bind(user.id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| ApiError::internal("get library item for space", e))?;
            let item = item.ok_or_else(|| invalid("item_id", "unknown Library item"))?;
            if req.kind == "link" && item.kind != "link" {
                return Err(invalid("item_id", "must be a saved link"));
            }
            if item.kind == "link" {
                url_val = Some(item.url.clone());
                let mut md = format!("# {}\n\n{}\n", item.title, item.url);
                if !item.note.is_empty() {
                    md.push_str(&format!("\n{}\n", item.note));
                }
                if !item.summary.is_empty() {
                    md.push_str(&format!("\n{}\n", item.summary));
                }
                title = source_title(req.title.as_deref(), &item.title);
                body_text = md;
            } else {
                if item.size_bytes > MAX_SPACE_SOURCE_BYTES as i64 {
                    return Err(invalid("item_id", "files are limited to 20 MB"));
                }
                let obj = match state.blobs.get(ARTIFACT_BUCKET, &item.blob_key).await {
                    Ok(o) => o,
                    Err(BlobError::NotFound) => {
                        return Err(invalid("item_id", "that item's file is gone"));
                    }
                    Err(e) => return Err(ApiError::internal("get library blob for space", e)),
                };
                let mut data = Vec::new();
                obj.body
                    .take((MAX_SPACE_SOURCE_BYTES + 1) as u64)
                    .read_to_end(&mut data)
                    .await
                    .map_err(|e| ApiError::internal("read library blob for space", e))?;
                let name = chat_attachment_name(&item.filename);
                filename = Some(name);
                content_type = item.content_type.clone();
                size_bytes = data.len() as i64;
                title = source_title(req.title.as_deref(), &item.title);
                if content_type.starts_with("image/svg") || content_type.starts_with("text/") {
                    body_text = source_text("item_id", &String::from_utf8_lossy(&data))?;
                } else {
                    let key = space_source_key(user.workspace_id, user.id);
                    let len = data.len() as u64;
                    state
                        .blobs
                        .put(ARTIFACT_BUCKET, &key, Cursor::new(data), len, &content_type)
                        .await
                        .map_err(|e| ApiError::internal("copy space source blob", e))?;
                    blob_key = Some(key);
                }
            }
        }
        "canvas" => {
            let canvas_id = req
                .canvas_id
                .ok_or_else(|| invalid("canvas_id", "required"))?;
            let cv = q_spaces::get_user_canvas(&state.pool, canvas_id, user.workspace_id, user.id)
                .await
                .map_err(|e| ApiError::internal("get user canvas", e))?
                .ok_or_else(|| invalid("canvas_id", "unknown canvas"))?;
            if cv.kind == "design" {
                return Err(invalid(
                    "canvas_id",
                    "a design can't be a source; export it to the Library instead",
                ));
            }
            let text = source_text("canvas_id", &cv.body)?;
            title = source_title(req.title.as_deref(), &cv.title);
            body_text = text;
            if cv.kind == "svg" {
                content_type = "image/svg+xml".to_owned();
            }
        }
        _ => {
            return Err(invalid(
                "kind",
                "must be text, website, library, link or canvas",
            ));
        }
    }

    if blob_key.is_none() {
        size_bytes = body_text.len() as i64;
        tokens = estimate_tokens(&body_text) as i32;
    }
    if let Err(e) = check_source_room(&state, sp.id, size_bytes).await {
        if let Some(ref k) = blob_key {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, k).await;
        }
        return Err(e);
    }

    let src = q_spaces::create_chat_space_source(
        &state.pool,
        &q_spaces::CreateChatSpaceSourceParams {
            space_id: sp.id,
            kind: req.kind,
            title,
            url: url_val,
            filename,
            content_type,
            size_bytes,
            tokens,
            body: body_text,
            blob_key: blob_key.clone(),
        },
    )
    .await
    .map_err(|e| ApiError::internal("create chat space source", e))?
    .ok_or_else(|| ApiError::internal("create chat space source", "no row returned"))?;

    let rows = q_spaces::list_chat_space_sources(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list chat space sources", e))?;
    let dto = to_sources(&rows)
        .into_iter()
        .find(|s| s.id == src.id)
        .unwrap_or_else(|| to_sources(&[src]).remove(0));
    Ok(json_response(StatusCode::CREATED, &dto))
}

async fn upload_chat_space_source(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    headers: HeaderMap,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let up = read_multipart_file(&headers, body).await?;
    let size = up.bytes.len() as i64;
    if size > MAX_SPACE_SOURCE_BYTES as i64 {
        return Err(invalid("file", "files are limited to 20 MB"));
    }
    let head = &up.bytes[..up.bytes.len().min(512)];
    let name = chat_attachment_name(&up.filename);
    let ct = chat_attachment_type(&name, size, head)?;
    check_source_room(&state, sp.id, size).await?;

    let mut body_text = String::new();
    let mut tokens = 0i32;
    let mut blob_key = None;
    if ct.starts_with("text/") || ct == "application/json" {
        body_text = source_text("file", &String::from_utf8_lossy(&up.bytes))?;
        tokens = estimate_tokens(&body_text) as i32;
    } else {
        let key = space_source_key(user.workspace_id, user.id);
        state
            .blobs
            .put(
                ARTIFACT_BUCKET,
                &key,
                Cursor::new(up.bytes),
                size as u64,
                ct,
            )
            .await
            .map_err(|e| ApiError::internal("put space source file", e))?;
        blob_key = Some(key);
    }

    let src = q_spaces::create_chat_space_source(
        &state.pool,
        &q_spaces::CreateChatSpaceSourceParams {
            space_id: sp.id,
            kind: "file".to_owned(),
            title: source_title(None, &name),
            url: None,
            filename: Some(name),
            content_type: ct.to_owned(),
            size_bytes: size,
            tokens,
            body: body_text,
            blob_key,
        },
    )
    .await
    .map_err(|e| ApiError::internal("create uploaded space source", e))?
    .ok_or_else(|| ApiError::internal("create uploaded space source", "no row returned"))?;

    let rows = q_spaces::list_chat_space_sources(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list chat space sources", e))?;
    let dto = to_sources(&rows)
        .into_iter()
        .find(|s| s.id == src.id)
        .unwrap_or_else(|| to_sources(&[src]).remove(0));
    Ok(json_response(StatusCode::CREATED, &dto))
}

async fn delete_chat_space_source(
    State(state): State<AppState>,
    Path((space_id, source_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let deleted = q_spaces::delete_chat_space_source(&state.pool, source_id, sp.id)
        .await
        .map_err(|e| ApiError::internal("delete chat space source", e))?
        .ok_or_else(not_found)?;
    if let Some(k) = deleted.blob_key.filter(|k| !k.is_empty()) {
        let _ = state.blobs.delete(ARTIFACT_BUCKET, &k).await;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Space Repositories ---

async fn list_chat_space_repositories(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let rows = q_spaces::list_chat_space_repositories(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list space repositories", e))?;
    let repositories: Vec<SpaceRepoDto> = rows.into_iter().map(to_space_repo).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "repositories": repositories }),
    ))
}

#[derive(Deserialize)]
struct AddSpaceRepoRequest {
    repo_url: String,
    #[serde(default)]
    read_only: Option<bool>,
}

async fn add_chat_space_repository(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: AddSpaceRepoRequest = decode_json(body).await?;
    let raw = req.repo_url.trim();
    if raw.is_empty() {
        return Err(invalid("repo_url", "required"));
    }
    let repo_url = match repositories::canonical(raw) {
        Ok(u) => u,
        Err(_) => state
            .runs
            .repositories()
            .resolve(
                repositories::Owner {
                    workspace_id: user.workspace_id,
                    user_id: user.id,
                },
                raw,
            )
            .await
            .map_err(|_| invalid("repo_url", "must be a GitHub URL or owner/repo"))?,
    };
    let existing = q_spaces::list_chat_space_repositories(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list space repos", e))?;
    if existing.len() >= MAX_SPACE_REPOS {
        return Err(invalid(
            "repo_url",
            format!("a space can attach up to {MAX_SPACE_REPOS} repositories"),
        ));
    }
    let res = q_spaces::add_chat_space_repository(
        &state.pool,
        sp.id,
        &repo_url,
        req.read_only.unwrap_or(false),
    )
    .await;
    match res {
        Ok(Some(row)) => Ok(json_response(StatusCode::CREATED, &to_space_repo(row))),
        Ok(None) => Err(ApiError::internal(
            "add space repository",
            "no row returned",
        )),
        Err(ref e) if is_unique_violation(e) => Err(conflict(
            "that repository is already attached to this space",
        )),
        Err(e) => Err(ApiError::internal("add space repository", e)),
    }
}

#[derive(Deserialize)]
struct UpdateSpaceRepoRequest {
    read_only: bool,
}

async fn update_chat_space_repository(
    State(state): State<AppState>,
    Path((space_id, repo_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: UpdateSpaceRepoRequest = decode_json(body).await?;
    let row =
        q_spaces::update_chat_space_repository(&state.pool, Some(req.read_only), repo_id, sp.id)
            .await
            .map_err(|e| ApiError::internal("update space repository", e))?
            .ok_or_else(not_found)?;
    Ok(json_response(StatusCode::OK, &to_space_repo(row)))
}

async fn delete_chat_space_repository(
    State(state): State<AppState>,
    Path((space_id, repo_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let deleted = q_spaces::delete_chat_space_repository(&state.pool, repo_id, sp.id)
        .await
        .map_err(|e| ApiError::internal("delete space repository", e))?;
    if deleted.is_none() {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Space Knowledge Links ---

fn normalize_knowledge_link_path(raw: &str) -> Result<String, ApiError> {
    let p = raw.trim().trim_matches('/');
    if p.is_empty() || p.chars().count() > 500 {
        return Err(invalid("path", "must be 1–500 characters"));
    }
    if p.contains("..") || p.contains(['\0', '\r', '\n']) {
        return Err(invalid("path", "invalid path"));
    }
    Ok(p.to_owned())
}

async fn list_chat_space_knowledge_links(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let rows = q_spaces::list_chat_space_knowledge_links(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list space knowledge links", e))?;
    let mut links = Vec::with_capacity(rows.len());
    for l in rows {
        links.push(to_space_knowledge_link(&state, user.workspace_id, user.id, l).await?);
    }
    Ok(json_response(StatusCode::OK, &json!({ "links": links })))
}

#[derive(Deserialize)]
struct AddSpaceKnowledgeLinkRequest {
    kind: String,
    path: String,
    #[serde(default)]
    is_default_target: Option<bool>,
    #[serde(default)]
    pinned: Option<bool>,
}

async fn add_chat_space_knowledge_link(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: AddSpaceKnowledgeLinkRequest = decode_json(body).await?;
    if req.kind != "folder" && req.kind != "page" {
        return Err(invalid("kind", "must be folder or page"));
    }
    let path = normalize_knowledge_link_path(&req.path)?;
    let existing = q_spaces::list_chat_space_knowledge_links(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list space knowledge links", e))?;
    if existing.len() >= MAX_SPACE_KNOWLEDGE_LINKS {
        return Err(invalid(
            "path",
            format!("a space can link up to {MAX_SPACE_KNOWLEDGE_LINKS} knowledge items"),
        ));
    }
    let mut is_default = req.kind == "folder" && req.is_default_target.unwrap_or(false);
    if req.kind == "folder" && req.is_default_target.is_none() {
        let has_default = existing.iter().any(|ex| ex.is_default_target);
        if !has_default {
            is_default = true;
        }
    }
    let pinned = req.kind == "page" && req.pinned.unwrap_or(false);

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin knowledge link tx", e))?;
    if is_default {
        q_spaces::clear_space_default_knowledge_target(&mut *tx, sp.id)
            .await
            .map_err(|e| ApiError::internal("clear default knowledge target", e))?;
    }
    let res = q_spaces::add_chat_space_knowledge_link(
        &mut *tx,
        &q_spaces::AddChatSpaceKnowledgeLinkParams {
            space_id: sp.id,
            kind: req.kind,
            path,
            is_default_target: is_default,
            pinned,
        },
    )
    .await;
    let row = match res {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(ApiError::internal(
                "add space knowledge link",
                "no row returned",
            ));
        }
        Err(ref e) if is_unique_violation(e) => {
            return Err(conflict(
                "that knowledge item is already linked to this space",
            ));
        }
        Err(e) => return Err(ApiError::internal("add space knowledge link", e)),
    };
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit knowledge link tx", e))?;

    let dto = to_space_knowledge_link(&state, user.workspace_id, user.id, row).await?;
    Ok(json_response(StatusCode::CREATED, &dto))
}

#[derive(Deserialize)]
struct UpdateSpaceKnowledgeLinkRequest {
    #[serde(default)]
    is_default_target: Option<bool>,
    #[serde(default)]
    pinned: Option<bool>,
}

async fn update_chat_space_knowledge_link(
    State(state): State<AppState>,
    Path((space_id, link_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: UpdateSpaceKnowledgeLinkRequest = decode_json(body).await?;

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::internal("begin update knowledge link tx", e))?;
    if req.is_default_target == Some(true) {
        q_spaces::clear_space_default_knowledge_target(&mut *tx, sp.id)
            .await
            .map_err(|e| ApiError::internal("clear default knowledge target", e))?;
    }
    let row = q_spaces::update_chat_space_knowledge_link(
        &mut *tx,
        req.is_default_target,
        req.pinned,
        link_id,
        sp.id,
    )
    .await
    .map_err(|e| ApiError::internal("update space knowledge link", e))?
    .ok_or_else(not_found)?;
    tx.commit()
        .await
        .map_err(|e| ApiError::internal("commit update knowledge link tx", e))?;

    let dto = to_space_knowledge_link(&state, user.workspace_id, user.id, row).await?;
    Ok(json_response(StatusCode::OK, &dto))
}

async fn delete_chat_space_knowledge_link(
    State(state): State<AppState>,
    Path((space_id, link_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let deleted = q_spaces::delete_chat_space_knowledge_link(&state.pool, link_id, sp.id)
        .await
        .map_err(|e| ApiError::internal("delete space knowledge link", e))?;
    if deleted.is_none() {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Space Tasks ---

#[derive(Serialize)]
struct SpaceTaskDto {
    id: Uuid,
    space_id: Uuid,
    title: String,
    notes: String,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_title: Option<String>,
    position: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn to_space_task(t: ChatSpaceTask, chat_title: Option<String>) -> SpaceTaskDto {
    SpaceTaskDto {
        id: t.id,
        space_id: t.space_id,
        title: t.title,
        notes: t.notes,
        done: t.done,
        chat_id: t.chat_id,
        chat_title,
        position: t.position,
        created_at: t.created_at,
        updated_at: t.updated_at,
    }
}

async fn list_chat_space_tasks(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let rows = q_spaces::list_chat_space_tasks(&state.pool, sp.id)
        .await
        .map_err(|e| ApiError::internal("list space tasks", e))?;
    let tasks: Vec<SpaceTaskDto> = rows
        .into_iter()
        .map(|r| SpaceTaskDto {
            id: r.id,
            space_id: r.space_id,
            title: r.title,
            notes: r.notes,
            done: r.done,
            chat_id: r.chat_id,
            chat_title: r.chat_title,
            position: r.position,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect();
    Ok(json_response(StatusCode::OK, &json!({ "tasks": tasks })))
}

#[derive(Deserialize)]
struct CreateSpaceTaskRequest {
    title: String,
    #[serde(default)]
    notes: Option<String>,
}

async fn create_chat_space_task(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: CreateSpaceTaskRequest = decode_json(body).await?;
    let title: String = req.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = title.chars().count();
    if n == 0 || n > MAX_SPACE_TASK_TITLE {
        return Err(invalid(
            "title",
            format!("must be 1–{MAX_SPACE_TASK_TITLE} characters"),
        ));
    }
    let notes = req.notes.unwrap_or_default().trim().to_owned();
    if notes.chars().count() > MAX_SPACE_TASK_NOTES {
        return Err(invalid(
            "notes",
            format!("must be at most {MAX_SPACE_TASK_NOTES} characters"),
        ));
    }
    let row = q_spaces::create_chat_space_task(&state.pool, sp.id, &title, &notes)
        .await
        .map_err(|e| ApiError::internal("create space task", e))?
        .ok_or_else(|| ApiError::internal("create space task", "no row returned"))?;
    Ok(json_response(
        StatusCode::CREATED,
        &to_space_task(row, None),
    ))
}

#[derive(Deserialize)]
struct UpdateSpaceTaskRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    done: Option<bool>,
    #[serde(default)]
    chat_id: Option<Uuid>,
    #[serde(default)]
    clear_chat: Option<bool>,
    #[serde(default)]
    position: Option<i32>,
}

async fn update_chat_space_task(
    State(state): State<AppState>,
    Path((space_id, task_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let req: UpdateSpaceTaskRequest = decode_json(body).await?;

    let title = match req.title {
        Some(t) => {
            let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
            let n = t.chars().count();
            if n == 0 || n > MAX_SPACE_TASK_TITLE {
                return Err(invalid(
                    "title",
                    format!("must be 1–{MAX_SPACE_TASK_TITLE} characters"),
                ));
            }
            Some(t)
        }
        None => None,
    };
    let notes = match req.notes {
        Some(n) => {
            let n = n.trim().to_owned();
            if n.chars().count() > MAX_SPACE_TASK_NOTES {
                return Err(invalid(
                    "notes",
                    format!("must be at most {MAX_SPACE_TASK_NOTES} characters"),
                ));
            }
            Some(n)
        }
        None => None,
    };
    let clear_chat = req.clear_chat.unwrap_or(false);
    if let Some(cid) = req.chat_id
        && !clear_chat
    {
        let owns: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
        )
        .bind(cid)
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| ApiError::internal("check task chat", e))?;
        if owns.is_none() {
            return Err(invalid("chat_id", "unknown chat"));
        }
    }

    let updated = q_spaces::update_chat_space_task(
        &state.pool,
        &q_spaces::UpdateChatSpaceTaskParams {
            id: task_id,
            space_id: sp.id,
            title,
            notes,
            done: req.done,
            clear_chat,
            chat_id: req.chat_id,
            position: req.position,
        },
    )
    .await
    .map_err(|e| ApiError::internal("update space task", e))?;
    if updated.is_none() {
        return Err(not_found());
    }
    let full = q_spaces::get_chat_space_task(&state.pool, task_id, sp.id)
        .await
        .map_err(|e| ApiError::internal("get space task", e))?
        .ok_or_else(not_found)?;
    Ok(json_response(
        StatusCode::OK,
        &SpaceTaskDto {
            id: full.id,
            space_id: full.space_id,
            title: full.title,
            notes: full.notes,
            done: full.done,
            chat_id: full.chat_id,
            chat_title: full.chat_title,
            position: full.position,
            created_at: full.created_at,
            updated_at: full.updated_at,
        },
    ))
}

async fn delete_chat_space_task(
    State(state): State<AppState>,
    Path((space_id, task_id)): Path<(Uuid, Uuid)>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let deleted = q_spaces::delete_chat_space_task(&state.pool, task_id, sp.id)
        .await
        .map_err(|e| ApiError::internal("delete space task", e))?;
    if deleted.is_none() {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

// --- Space Branches ---

#[derive(Serialize)]
struct SpaceBranchDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space_name: Option<String>,
    chat_id: Uuid,
    chat_title: String,
    repo_url: String,
    branch: String,
    dirty: bool,
    live: bool,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    push_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_state: Option<String>,
    updated_at: DateTime<Utc>,
}

struct SpaceBranchReview {
    space_id: Option<Uuid>,
    space_name: Option<String>,
    chat_id: Uuid,
    chat_title: String,
    repo_url: String,
    branch: String,
    head_sha: String,
    dirty: bool,
    live: bool,
    updated_at: DateTime<Utc>,
}

struct SpaceBranchPush {
    space_id: Option<Uuid>,
    space_name: Option<String>,
    chat_id: Uuid,
    chat_title: String,
    repo_url: String,
    branch: String,
    head_sha: String,
    pr_title: String,
    state: String,
    pr_state: Option<String>,
    pr_url: Option<String>,
    pr_number: Option<i32>,
    created_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
}

fn build_space_branches(
    reviews: Vec<SpaceBranchReview>,
    pushes: Vec<SpaceBranchPush>,
    active_only: bool,
) -> Vec<SpaceBranchDto> {
    struct Entry {
        branch: SpaceBranchDto,
        has_review: bool,
        review_head_sha: String,
        has_push: bool,
        push_head_sha: String,
    }
    let mut by_key: HashMap<(Uuid, String, String), Entry> = HashMap::new();
    let mut order: Vec<(Uuid, String, String)> = Vec::new();

    for r in reviews {
        if r.branch.is_empty() {
            continue;
        }
        let k = (r.chat_id, r.repo_url.clone(), r.branch.clone());
        if !by_key.contains_key(&k) {
            order.push(k.clone());
        }
        by_key.insert(
            k,
            Entry {
                branch: SpaceBranchDto {
                    space_id: r.space_id,
                    space_name: r.space_name,
                    chat_id: r.chat_id,
                    chat_title: r.chat_title,
                    repo_url: r.repo_url,
                    branch: r.branch,
                    dirty: r.dirty,
                    live: r.live,
                    active: true,
                    push_state: None,
                    pr_url: None,
                    pr_number: None,
                    pr_title: None,
                    pr_state: None,
                    updated_at: r.updated_at,
                },
                has_review: true,
                review_head_sha: r.head_sha,
                has_push: false,
                push_head_sha: String::new(),
            },
        );
    }

    for pr in pushes {
        let k = (pr.chat_id, pr.repo_url.clone(), pr.branch.clone());
        let ts = pr
            .decided_at
            .filter(|d| *d > pr.created_at)
            .unwrap_or(pr.created_at);
        let pr_state = pr.pr_state.filter(|s| !s.is_empty());
        if let Some(cur) = by_key.get_mut(&k) {
            if !cur.has_push {
                cur.has_push = true;
                cur.push_head_sha = pr.head_sha;
                cur.branch.push_state = Some(pr.state);
                cur.branch.pr_url = pr.pr_url;
                cur.branch.pr_number = pr.pr_number;
                cur.branch.pr_title = Some(pr.pr_title);
                cur.branch.pr_state = pr_state;
                if ts > cur.branch.updated_at {
                    cur.branch.updated_at = ts;
                }
            }
            continue;
        }
        order.push(k.clone());
        by_key.insert(
            k,
            Entry {
                branch: SpaceBranchDto {
                    space_id: pr.space_id,
                    space_name: pr.space_name,
                    chat_id: pr.chat_id,
                    chat_title: pr.chat_title,
                    repo_url: pr.repo_url,
                    branch: pr.branch,
                    dirty: false,
                    live: false,
                    active: true,
                    push_state: Some(pr.state),
                    pr_url: pr.pr_url,
                    pr_number: pr.pr_number,
                    pr_title: Some(pr.pr_title),
                    pr_state,
                    updated_at: ts,
                },
                has_review: false,
                review_head_sha: String::new(),
                has_push: true,
                push_head_sha: pr.head_sha,
            },
        );
    }

    let mut out = Vec::with_capacity(order.len());
    for k in order {
        let Some(mut e) = by_key.remove(&k) else {
            continue;
        };
        let has_newer_local = e.has_review
            && (e.branch.dirty
                || e.branch.live
                || (!e.push_head_sha.is_empty()
                    && !e.review_head_sha.is_empty()
                    && e.review_head_sha != e.push_head_sha));
        let active = match (e.has_push, e.branch.push_state.as_deref()) {
            (true, Some("staging" | "pending" | "pushing")) => true,
            (true, Some("pushed")) => {
                if matches!(e.branch.pr_state.as_deref(), Some("merged" | "closed")) {
                    has_newer_local
                } else {
                    true
                }
            }
            (true, Some("declined" | "failed")) => has_newer_local,
            _ => true,
        };
        e.branch.active = active;
        if active_only && !active {
            continue;
        }
        out.push(e.branch);
    }

    out.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    out
}

async fn list_space_branches_inner(
    state: &AppState,
    ws: Uuid,
    user_id: Uuid,
    space_id: Uuid,
    space_name: &str,
) -> Result<Vec<SpaceBranchDto>, ApiError> {
    let reviews = q_spaces::list_chat_space_code_reviews(&state.pool, Some(space_id), ws, user_id)
        .await
        .map_err(|e| ApiError::internal("list space code reviews", e))?;
    let pushes = q_spaces::list_chat_space_push_requests(&state.pool, Some(space_id), ws, user_id)
        .await
        .map_err(|e| ApiError::internal("list space push requests", e))?;

    let rev_in = reviews
        .into_iter()
        .filter_map(|r| {
            let branch = r.branch.filter(|b| !b.is_empty())?;
            Some(SpaceBranchReview {
                space_id: Some(space_id),
                space_name: Some(space_name.to_owned()),
                chat_id: r.chat_id,
                chat_title: r.chat_title,
                repo_url: r.repo_url,
                branch,
                head_sha: r.head_sha.unwrap_or_default(),
                dirty: r.dirty,
                live: r.live,
                updated_at: r.updated_at,
            })
        })
        .collect();
    let push_in = pushes
        .into_iter()
        .map(|pr| SpaceBranchPush {
            space_id: Some(space_id),
            space_name: Some(space_name.to_owned()),
            chat_id: pr.chat_id,
            chat_title: pr.chat_title,
            repo_url: pr.repo_url,
            branch: pr.branch,
            head_sha: pr.head_sha.unwrap_or_default(),
            pr_title: pr.pr_title,
            state: pr.state,
            pr_state: pr.pr_state,
            pr_url: pr.pr_url,
            pr_number: pr.pr_number,
            created_at: pr.created_at,
            decided_at: pr.decided_at,
        })
        .collect();

    Ok(build_space_branches(rev_in, push_in, false))
}

async fn list_all_chat_space_branches(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let reviews =
        q_spaces::list_all_chat_space_code_reviews(&state.pool, user.workspace_id, user.id)
            .await
            .map_err(|e| ApiError::internal("list all space code reviews", e))?;
    let pushes =
        q_spaces::list_all_chat_space_push_requests(&state.pool, user.workspace_id, user.id)
            .await
            .map_err(|e| ApiError::internal("list all space push requests", e))?;

    let rev_in = reviews
        .into_iter()
        .filter_map(|r| {
            let branch = r.branch.filter(|b| !b.is_empty())?;
            Some(SpaceBranchReview {
                space_id: Some(r.space_id),
                space_name: Some(r.space_name),
                chat_id: r.chat_id,
                chat_title: r.chat_title,
                repo_url: r.repo_url,
                branch,
                head_sha: r.head_sha.unwrap_or_default(),
                dirty: r.dirty,
                live: r.live,
                updated_at: r.updated_at,
            })
        })
        .collect();
    let push_in = pushes
        .into_iter()
        .map(|pr| SpaceBranchPush {
            space_id: Some(pr.space_id),
            space_name: Some(pr.space_name),
            chat_id: pr.chat_id,
            chat_title: pr.chat_title,
            repo_url: pr.repo_url,
            branch: pr.branch,
            head_sha: pr.head_sha.unwrap_or_default(),
            pr_title: pr.pr_title,
            state: pr.state,
            pr_state: pr.pr_state,
            pr_url: pr.pr_url,
            pr_number: pr.pr_number,
            created_at: pr.created_at,
            decided_at: pr.decided_at,
        })
        .collect();

    let branches = build_space_branches(rev_in, push_in, true);
    Ok(json_response(
        StatusCode::OK,
        &json!({ "branches": branches }),
    ))
}

async fn list_chat_space_branches(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    let branches =
        list_space_branches_inner(&state, user.workspace_id, user.id, sp.id, &sp.name).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "branches": branches }),
    ))
}

async fn sync_chat_space_branches(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let sp = own_space(&state, user.workspace_id, user.id, space_id).await?;
    // Refresh the Space's open PRs from GitHub before listing. A GitHub
    // failure is logged per PR inside the syncer and never fails the list.
    let syncer = vesper_dev::githubpr::PrSyncer {
        pool: state.pool.clone(),
        secrets: std::sync::Arc::new(vesper_dev::githubpr::DbSecrets(
            vesper_db::secrets::Service::new(state.pool.clone(), state.secret_box.clone()),
        )),
        github: std::sync::Arc::new(vesper_dev::githubpr::Service::default()),
        min_age_secs: 0,
    };
    if let Err(err) = syncer.sync_space(user.workspace_id, user.id, sp.id).await {
        tracing::warn!(space = %sp.id, error = %err, "space pr sync");
    }
    let branches =
        list_space_branches_inner(&state, user.workspace_id, user.id, sp.id, &sp.name).await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "branches": branches }),
    ))
}

// --- Canvases ---

#[derive(Serialize)]
struct MyCanvasDto {
    id: Uuid,
    kind: String,
    title: String,
    chat_id: Uuid,
    chat_title: String,
    updated_at: DateTime<Utc>,
}

async fn list_my_canvases(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = q_spaces::list_user_canvases(&state.pool, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("list user canvases", e))?;
    let canvases: Vec<MyCanvasDto> = rows
        .into_iter()
        .map(|r| MyCanvasDto {
            id: r.id,
            kind: r.kind,
            title: r.title,
            chat_id: r.chat_id,
            chat_title: r.chat_title,
            updated_at: r.updated_at,
        })
        .collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "canvases": canvases }),
    ))
}

fn space_color_message() -> String {
    format!("must be one of {}", SPACE_COLORS.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_normalization_and_validation() {
        assert_eq!(
            normalize_prompt_template_slug(" /My-Slug ").unwrap(),
            "my-slug"
        );
        assert_eq!(
            normalize_prompt_template_slug("#review2").unwrap(),
            "review2"
        );
        assert!(normalize_prompt_template_slug("model").is_err());
        assert!(normalize_prompt_template_slug("123bad").is_err());
        assert!(normalize_prompt_template_slug("bad_slug").is_err());
    }

    #[test]
    fn secret_name_validation() {
        assert!(valid_secret_name("git:pat"));
        assert!(valid_secret_name("harness:anthropic"));
        assert!(valid_secret_name("db:staging-readonly"));
        assert!(!valid_secret_name("nocolon"));
        assert!(!valid_secret_name("a:b:c"));
        assert!(!valid_secret_name(":pat"));
    }

    #[test]
    fn knowledge_link_path_validation() {
        assert_eq!(
            normalize_knowledge_link_path(" /docs/api/ ").unwrap(),
            "docs/api"
        );
        assert!(normalize_knowledge_link_path("").is_err());
        assert!(normalize_knowledge_link_path("a/../b").is_err());
    }

    #[test]
    fn openapi_routes_non_empty() {
        assert_eq!(OPENAPI_ROUTES.len(), 57);
    }
}
