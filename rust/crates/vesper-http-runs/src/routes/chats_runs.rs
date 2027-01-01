//! Chats, attachments, followups, participants, search, runs, costs, and token
//! usage routes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use base64::Engine as _;
use chrono::{DateTime, NaiveDate, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::auth::UserEmails;
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;
use vesper_db::identity::User;
use vesper_harness::agentdef::{Mode as ScopeMode, caps_of};
use vesper_harness::core::Usage as HarnessUsage;
use vesper_proto::error::ErrorCode;
use vesper_runner::agents::store as agent_store;
use vesper_runner::execution::BACKEND_MICROVM;
use vesper_runner::personas::avatar::{
    AvatarCheckError, MAX_AVATAR_BYTES, avatar_key, avatar_too_large, check_avatar,
};
use vesper_runner::personas::avatar_from_image::{MAX_AVATAR_SOURCE_BYTES, avatar_from_image};
use vesper_runner::personas::service::{
    DEFAULT_COLOR as DEFAULT_PERSONA_COLOR, Owner, Service as PersonaService,
};
use vesper_runner::personas::store::Persona;
use vesper_runner::policy::tool::{host_allow_key, host_approval_kind};
use vesper_runner::runs::attachments::{
    CHAT_ATTACHMENT_ZIP_TYPE, MAX_CHAT_ATTACHMENT_BYTES, chat_attachment_key, chat_attachment_name,
    chat_upload_type, check_chat_attachment_quota,
};
use vesper_runner::runs::chat::{ChatContextRef, ChatInput, ChatMessageInput, ChatPatchInput};
use vesper_runner::runs::chat_asides::AsideInput;
use vesper_runner::runs::chat_checklists::parse_checklist_state;
use vesper_runner::runs::chat_compact::effective_chat_auto_rollover_with_workspace;
use vesper_runner::runs::chat_edit::ChatEditOptions;
use vesper_runner::runs::chat_followups::ChatFollowup as StoreChatFollowup;
use vesper_runner::runs::chat_fork::ForkChatInput;
use vesper_runner::runs::chat_personas::persona_proposal_avatars;
use vesper_runner::runs::chat_steer::SteerAnchor;
use vesper_runner::runs::chat_suggested_prompts::parse_suggested_prompts;
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::runs::learning::PURPOSE_LEARNING;
use vesper_runner::runs::research::PURPOSE_RESEARCH;
use vesper_runner::runs::workflow::PURPOSE_WORKFLOW;
use vesper_runner::runs::zip_attachment::validate_zip;
use vesper_runner::runs::{
    PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, is_chat_purpose, spec as run_spec,
};
use vesper_runner::store::chat::{
    self as q_chat, CreateChatAttachmentParams, ListChatsForUserParams, PageChatMessagesParams,
};
use vesper_runner::store::chat_spaces as q_spaces;
use vesper_runner::store::coordinator as q_coord;
use vesper_runner::store::models::{
    ApprovalRequest, ChatAttachment, ChatMessage, ChatRepository as StoreChatRepository,
    ChatSession, ChatSteer, PersonaCharacterProposal, PersonaProposal, Run,
};
use vesper_runner::store::runner as q_runner;
use vesper_runner::store::runs::{self as q_runs, ListRunsParams};
use vesper_runner::store::scheduled_tasks as q_sched;
use vesper_runner::store::subagent_jobs as q_subagents;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const ARTIFACT_BUCKET: &str = "artifacts";
const RUN_LOGS_BUCKET: &str = "run-logs";
const CHAT_PAGE_SIZE: i32 = 50;
const CHAT_SEARCH_LIMIT: i32 = 30;
/// Overrides axum's 2 MB default for the `Bytes` extractor, which otherwise
/// 413s uploads long before `chat_upload_type` applies the real limit. The
/// extra 1 MB covers multipart framing, so a file just over the limit gets the
/// handler's 422 that names it.
const CHAT_UPLOAD_BODY_LIMIT: usize = MAX_CHAT_ATTACHMENT_BYTES as usize + (1 << 20);
const COST_MAX_DAYS: i64 = 366;
const LIVE_RUN_STATES: &[&str] = &[
    "queued",
    "starting",
    "running",
    "waiting",
    "waiting_for_quota",
    "paused",
    "blocked",
];
const ALL_RUN_STATES: &[&str] = &[
    "queued",
    "starting",
    "running",
    "waiting",
    "waiting_for_quota",
    "paused",
    "blocked",
    "completed",
    "failed",
    "cancelled",
];
const VALID_RUN_PURPOSES: &[&str] = &[
    "ticket",
    "planning",
    "chat",
    "space_coordinator",
    "research",
    "workflow",
    "learning",
];

mod results;
type Handled = Result<Response, ApiError>;

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module.
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chat-spaces/{id}/result-pins"),
    ("PUT", "/chat-spaces/{id}/result-pins"),
    ("GET", "/chat-models"),
    ("POST", "/chat-models/refresh"),
    ("GET", "/chat-suggestions"),
    ("GET", "/chat-search"),
    ("POST", "/chat-attachments"),
    ("GET", "/chat-attachments/{attachmentId}/content"),
    ("GET", "/personas/streams"),
    ("POST", "/personas/{id}/stream"),
    ("GET", "/personas/{id}/stream/suggestions"),
    ("GET", "/chats"),
    ("POST", "/chats"),
    ("POST", "/chats/prepare"),
    ("GET", "/chats/{id}"),
    ("PATCH", "/chats/{id}"),
    ("DELETE", "/chats/{id}"),
    ("PUT", "/chats/{id}/commit-email"),
    ("GET", "/chats/{id}/messages"),
    ("POST", "/chats/{id}/messages"),
    ("PATCH", "/chats/{id}/messages/{messageId}/checklist"),
    ("PATCH", "/chats/{id}/messages/{messageId}/bookmark"),
    ("POST", "/chats/{id}/edit-last"),
    ("POST", "/chats/{id}/cancel"),
    ("POST", "/chats/{id}/compact"),
    ("POST", "/chats/{id}/fork"),
    ("POST", "/chats/{id}/participants"),
    ("DELETE", "/chats/{id}/participants/{personaId}"),
    ("PUT", "/chats/{id}/speaker"),
    ("GET", "/chats/{id}/followups"),
    ("POST", "/chats/{id}/followups"),
    ("DELETE", "/chats/{id}/followups/{followupId}"),
    ("POST", "/chats/{id}/steer"),
    ("GET", "/chats/{id}/steers"),
    ("DELETE", "/chats/{id}/steers/{steerId}"),
    ("GET", "/chats/{id}/visual-captures"),
    ("GET", "/chats/{id}/tool-approvals"),
    ("GET", "/chats/{id}/asides"),
    ("POST", "/chats/{id}/asides"),
    ("GET", "/chats/{id}/persona-proposals"),
    ("POST", "/chats/{id}/persona-proposals/{proposal_id}"),
    ("GET", "/chats/{id}/persona-character-proposals"),
    (
        "POST",
        "/chats/{id}/persona-character-proposals/{proposal_id}",
    ),
    ("GET", "/runs"),
    ("GET", "/runs/{id}"),
    ("GET", "/runs/{id}/events"),
    ("POST", "/runs/{id}/{action}"),
    ("GET", "/runs/{id}/turns/{seq}/log"),
    ("POST", "/approvals/{id}/{decision}"),
    ("GET", "/costs"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/chat-models", get(list_chat_models))
        .route("/api/v1/chat-models/refresh", post(refresh_chat_models))
        .route("/api/v1/chat-suggestions", get(list_chat_suggestions))
        .route("/api/v1/chat-search", get(search_chats))
        .route(
            "/api/v1/chat-attachments",
            post(upload_chat_attachment).layer(DefaultBodyLimit::max(CHAT_UPLOAD_BODY_LIMIT)),
        )
        .route(
            "/api/v1/chat-attachments/{attachmentId}/content",
            get(get_chat_attachment_content),
        )
        .route(
            "/api/v1/chat-spaces/{id}/result-pins",
            get(results::list).put(results::set),
        )
        .route("/api/v1/personas/streams", get(list_persona_streams))
        .route(
            "/api/v1/personas/{id}/stream",
            post(get_or_create_persona_stream),
        )
        .route(
            "/api/v1/personas/{id}/stream/suggestions",
            get(get_persona_stream_suggestions),
        )
        .route("/api/v1/chats", get(list_chats).post(create_chat))
        .route(
            "/api/v1/chats/{id}",
            get(get_chat).patch(update_chat).delete(delete_chat),
        )
        .route(
            "/api/v1/chats/{id}/commit-email",
            put(set_chat_commit_email),
        )
        .route(
            "/api/v1/chats/{id}/messages",
            get(list_chat_messages).post(post_chat_message),
        )
        .route(
            "/api/v1/chats/{id}/messages/{messageId}/checklist",
            patch(update_chat_message_checklist),
        )
        .route(
            "/api/v1/chats/{id}/messages/{messageId}/bookmark",
            patch(update_chat_message_bookmark),
        )
        .route("/api/v1/chats/{id}/edit-last", post(edit_last_chat_message))
        .route("/api/v1/chats/{id}/cancel", post(cancel_chat_turn))
        .route("/api/v1/chats/prepare", post(prepare_chat))
        .route("/api/v1/chats/{id}/compact", post(compact_chat))
        .route("/api/v1/chats/{id}/fork", post(fork_chat))
        .route(
            "/api/v1/chats/{id}/participants",
            post(add_chat_participant),
        )
        .route(
            "/api/v1/chats/{id}/participants/{personaId}",
            delete(remove_chat_participant),
        )
        .route("/api/v1/chats/{id}/speaker", put(set_chat_speaker))
        .route(
            "/api/v1/chats/{id}/followups",
            get(list_chat_followups).post(queue_chat_followup),
        )
        .route(
            "/api/v1/chats/{id}/followups/{followupId}",
            delete(delete_chat_followup),
        )
        .route("/api/v1/chats/{id}/steer", post(steer_chat))
        .route("/api/v1/chats/{id}/steers", get(list_chat_steers))
        .route(
            "/api/v1/chats/{id}/steers/{steerId}",
            delete(delete_chat_steer),
        )
        .route(
            "/api/v1/chats/{id}/visual-captures",
            get(list_chat_visual_captures),
        )
        .route(
            "/api/v1/chats/{id}/tool-approvals",
            get(list_chat_tool_approvals),
        )
        .route(
            "/api/v1/chats/{id}/asides",
            get(list_chat_asides).post(start_chat_aside),
        )
        .route(
            "/api/v1/chats/{id}/persona-proposals",
            get(list_persona_proposals),
        )
        .route(
            "/api/v1/chats/{id}/persona-proposals/{proposal_id}",
            post(decide_persona_proposal),
        )
        .route(
            "/api/v1/chats/{id}/persona-character-proposals",
            get(list_persona_character_proposals),
        )
        .route(
            "/api/v1/chats/{id}/persona-character-proposals/{proposal_id}",
            post(decide_persona_character_proposal),
        )
        .route("/api/v1/runs", get(list_runs))
        .route("/api/v1/runs/{id}", get(get_run))
        .route("/api/v1/runs/{id}/events", get(list_run_events))
        .route("/api/v1/runs/{id}/{action}", post(control_run))
        .route("/api/v1/runs/{id}/turns/{seq}/log", get(get_turn_log))
        .route("/api/v1/approvals/{id}/{decision}", post(decide_approval))
        .route("/api/v1/costs", get(get_costs))
}

// ============================================================================
// Common helpers & nullable JSON field wrapper
// ============================================================================

#[derive(Debug, Clone, Default)]
enum MaybeNull<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for MaybeNull<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Option::<T>::deserialize(deserializer)? {
            Some(v) => Ok(Self::Value(v)),
            None => Ok(Self::Null),
        }
    }
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid {field}"),
            field,
        )
    })
}

fn parse_json<T: DeserializeOwned>(body: &Bytes) -> Result<T, ApiError> {
    if body.is_empty() {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "required",
            "body",
        ));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON body: {e}"),
            "body",
        )
    })
}

fn parse_optional_json<T: DeserializeOwned + Default>(body: &Bytes) -> Result<T, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON body: {e}"),
            "body",
        )
    })
}

fn db_err(what: &str, err: impl std::fmt::Display) -> ApiError {
    ApiError::internal(what, err)
}

fn not_found() -> ApiError {
    ApiError::from(AppError::NotFound)
}

fn invalid(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::with_field(
        StatusCode::UNPROCESSABLE_ENTITY,
        ErrorCode::Invalid,
        msg,
        field,
    )
}

/// Clamp to saved run input: legacy turns may have cumulative counters and
/// unmanaged usage may not have any per-turn cache accounting.
fn cache_breakdown(input: i64, cached: i64, reported: i64) -> (i64, i64, i64) {
    let reported = reported.min(input).max(0);
    let cached = cached.min(reported).max(0);
    (cached, reported - cached, (input - reported).max(0))
}

// ============================================================================
// Wire DTOs matching `api/openapi.yaml`
// ============================================================================

#[derive(Serialize)]
struct UserRefDto {
    id: Uuid,
    name: String,
    initials: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<String>,
}

#[derive(Serialize)]
struct AgentRefDto {
    id: Uuid,
    name: String,
    handle: String,
    color_index: i32,
}

#[derive(Serialize, Clone)]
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

#[derive(Serialize, Clone)]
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

#[derive(Serialize, Clone)]
struct ChatSpaceRefDto {
    id: Uuid,
    name: String,
    color: String,
    space_memory: bool,
    source_count: i32,
    has_instructions: bool,
}

#[derive(Serialize, Clone)]
struct ChatRepositoryDto {
    repo_url: String,
    directory: String,
    work_branches: Vec<String>,
}

#[derive(Serialize, Clone)]
struct ChatScheduledTaskSummaryDto {
    id: Uuid,
    name: String,
    enabled: bool,
    frequency: String,
    weekdays: Vec<i32>,
    month_day: i32,
    at_time: String,
    timezone: String,
    cron: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_run_at: Option<DateTime<Utc>>,
    fresh_chat_per_run: bool,
    fresh_context_per_run: bool,
    revision: i32,
    is_persistent_thread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_run_error: Option<String>,
}

#[derive(Serialize)]
pub struct ChatSessionDto {
    id: Uuid,
    title: String,
    agent: AgentRefDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    participants: Option<Vec<PersonaSummaryDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker: Option<PersonaSummaryDto>,
    harness: String,
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_model: Option<bool>,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_run_id: Option<Uuid>,
    execution_backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    backend_override: Option<String>,
    archived: bool,
    revision: i32,
    message_count: i32,
    unread: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repositories: Option<Vec<ChatRepositoryDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_repo_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_branches: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temporary: Option<bool>,
    /// Present (true) while the chat is in Plan mode: its turns only read.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_mode: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_coordinator_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_coordinator: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_brief: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coordinator_resolution_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token_budget_cap: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tokens_used: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_paused_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    second_opinion: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_focus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_rollover_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effective_auto_rollover_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from_chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forked_from_message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space: Option<ChatSpaceRefDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_task: Option<ChatScheduledTaskSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_session_rolled_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct ChatAttachmentDto {
    id: Uuid,
    filename: String,
    content_type: String,
    size_bytes: i64,
    source: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, Clone)]
struct ChatMessageScheduledRunDto {
    id: Uuid,
    task_id: Uuid,
    trigger: String,
    state: String,
    fresh_context: bool,
    started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
    cost_micros: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct ChatSuggestedPromptDto {
    label: String,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    subtitle: Option<String>,
}

#[derive(Serialize)]
struct ChatMessageDto {
    id: Uuid,
    seq: i64,
    role: String,
    body_md: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_seq: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution_backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<i64>,
    /// Present (true) on a reply whose turn ran in Plan mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_mode: Option<bool>,
    /// On a Plan reply: whether its turn finished cleanly (not stopped or
    /// failed), so the plan is whole.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan_finished: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort_reasons: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<UserRefDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    context_refs: Value,
    citations: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_changes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachments: Option<Vec<ChatAttachmentDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_commit_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checklist_state: Option<BTreeMap<String, bool>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggested_prompts: Option<Vec<ChatSuggestedPromptDto>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    photos: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bookmarked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bookmarked_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_run: Option<ChatMessageScheduledRunDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_input_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uncached_input_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unreported_input_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f32>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ChatFollowupDto {
    id: Uuid,
    body: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ChatSteerDto {
    id: Uuid,
    message_id: Uuid,
    body: String,
    file_path: Option<String>,
    line_number: Option<i32>,
    end_line_number: Option<i32>,
    hunk_context: Option<String>,
    state: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ChatVisualCaptureDto {
    id: Uuid,
    message_id: Option<Uuid>,
    message_seq: Option<i64>,
    filename: String,
    content_type: String,
    size_bytes: Option<i64>,
    url: String,
    source: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ChatSearchHitDto {
    message_id: Uuid,
    chat_id: Uuid,
    chat_title: String,
    role: String,
    archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona_name: Option<String>,
    snippet: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct HarnessCapabilitiesDto {
    steer: bool,
    search_result_urls: bool,
    native_cost: bool,
    native_skills: bool,
    vision: bool,
    subagents: bool,
    offline_tier: bool,
}

#[derive(Serialize)]
struct ChatModelDto {
    id: String,
    label: String,
    default: bool,
    efforts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_effort: Option<String>,
}

#[derive(Serialize)]
struct ChatHarnessModelsDto {
    harness: String,
    label: String,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    checking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_reason: Option<String>,
    capabilities: HarnessCapabilitiesDto,
    models: Vec<ChatModelDto>,
}

#[derive(Serialize)]
struct PersonaProposalDto {
    id: Uuid,
    chat_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposed_by: Option<PersonaSummaryDto>,
    name: String,
    tone: String,
    color: String,
    custom_instructions: String,
    reason: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    persona: Option<PersonaSummaryDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    character_svg: Option<String>,
    suggest_followups: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_attachment_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decided_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct PersonaCharacterProposalDto {
    id: Uuid,
    chat_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    proposed_by: Option<PersonaSummaryDto>,
    target_persona: PersonaSummaryDto,
    character_svg: String,
    summary: String,
    state: String,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decided_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct RunDto {
    id: Uuid,
    purpose: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_title: Option<String>,
    agent: AgentRefDto,
    mode: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_reason: Option<String>,
    harness: String,
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcome: Option<String>,
    started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<DateTime<Utc>>,
    tool_calls: i32,
    input_tokens: i64,
    output_tokens: i64,
    cached_input_tokens: i64,
    uncached_input_tokens: i64,
    unreported_input_tokens: i64,
    cost_usd: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    harness_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold_reset_known: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hold_attempts: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dispatched_by: Option<UserRefDto>,
    plan: Vec<Value>,
    scopes: Vec<String>,
    approval_scopes: Vec<String>,
}

#[derive(Serialize)]
struct RunTurnDto {
    seq: i32,
    trigger: String,
    input_message: String,
    started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<DateTime<Utc>>,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_started_at: Option<DateTime<Utc>>,
    has_log: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
}

#[derive(Serialize)]
struct RunEventDto {
    seq: i64,
    #[serde(rename = "type")]
    event_type: String,
    payload: Value,
    at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ApprovalDto {
    id: Uuid,
    run_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<Uuid>,
    agent: AgentRefDto,
    scope: String,
    action_summary: String,
    action_detail: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    action_preview: Option<String>,
    /// A tool call's kind on the person's machine: `install` (stays after
    /// the chat) or `sudo` (the person runs it themselves); absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    command_kind: Option<&'static str>,
    /// What "allow in this chat" would cover (`npm test`); absent when the
    /// call can't be allowed for the chat (installs, `sudo`, chained
    /// commands) or isn't a tool call.
    #[serde(skip_serializing_if = "Option::is_none")]
    allow_in_chat_label: Option<String>,
    /// Vesper's own risk flags for a host tool call (`deletes_files`,
    /// `network`, …), from its command parser; empty otherwise.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    risk_flags: Vec<String>,
    /// Where the card's plain-language explanation is (`pending`,
    /// `generating`, `ready`, `failed`, `unavailable`); absent when it has
    /// none.
    #[serde(skip_serializing_if = "Option::is_none")]
    explanation_state: Option<String>,
    /// The explanation, once ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    explanation: Option<String>,
    /// The model that wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    explanation_model: Option<String>,
    /// Why auto-approval escalated this card (`escalate`, `timeout`, `error`,
    /// `unavailable`, `deterministic`); absent when not escalated by auto mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    classifier_verdict: Option<String>,
    /// Short reason from the auto-approval gate or classifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    classifier_reason: Option<String>,
    /// Model that produced `classifier_verdict` when Stage 2 ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    classifier_model: Option<String>,
    /// The persona's own description of the tool call (`description` in
    /// its input), if it gave one.
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_note: Option<String>,
    risk_summary: String,
    state: String,
    brokered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    decision_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decided_by: Option<UserRefDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    decided_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    executed_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct SubagentJobDto {
    id: Uuid,
    batch_id: Option<Uuid>,
    agent_type: String,
    role: String,
    reason: String,
    requested_tier: String,
    tier: String,
    model: String,
    effort: String,
    status: String,
    prompt: String,
    result_text: String,
    error: String,
    input_tokens: i64,
    output_tokens: i64,
    cached_tokens: i64,
    cost_usd: Option<f64>,
    tool_calls: i32,
    created_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct CostPartDto {
    key: String,
    cost_micros: i64,
}

#[derive(Serialize)]
struct CostSliceDto {
    key: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    runs: usize,
    tokens: i64,
    cost_micros: i64,
    unpriced_runs: usize,
}

#[derive(Serialize)]
struct CostDayDto {
    date: String,
    runs: usize,
    cost_micros: i64,
    agents: Vec<CostPartDto>,
    models: Vec<CostPartDto>,
}

#[derive(Serialize)]
struct CostsResponseDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    total: CostSliceDto,
    unpriced_runs: usize,
    days: Vec<CostDayDto>,
    agents: Vec<CostSliceDto>,
    models: Vec<CostSliceDto>,
    purposes: Vec<CostSliceDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runs: Option<Vec<CostSliceDto>>,
}

// ============================================================================
// Private HTTP-only SQL helpers
// ============================================================================

#[derive(sqlx::FromRow)]
struct CostUnitRow {
    run_id: Option<Uuid>,
    day: NaiveDate,
    harness: String,
    model: String,
    cost_micros: i64,
    tokens: i64,
    agent_id: Uuid,
    purpose: String,
    unpriced: bool,
}

async fn query_cost_units<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    chat_id: Option<Uuid>,
    from_day: Option<NaiveDate>,
    to_day: Option<NaiveDate>,
) -> sqlx::Result<Vec<CostUnitRow>> {
    sqlx::query_as(
        r#"WITH base AS (
  SELECT r.id, r.agent_id, r.purpose, r.harness, r.model, r.state,
    r.started_at, r.cost_usd_micros, r.input_tokens + r.output_tokens AS tokens, r.cost_source,
    cs.id AS chat_id
  FROM runs r
  LEFT JOIN LATERAL (
    SELECT c.id FROM chat_sessions c
    WHERE r.purpose IN ('chat', 'space_coordinator')
      AND (c.current_run_id = r.id OR c.id IN (SELECT m.session_id FROM chat_messages m WHERE m.run_id = r.id))
    LIMIT 1
  ) cs ON true
  WHERE r.workspace_id = $1
    AND ($2::uuid IS NULL OR cs.id = $2)
),
replies AS (
  SELECT m.run_id, m.created_at, coalesce(m.harness, b.harness) AS harness, coalesce(m.model, b.model) AS model,
    trunc(coalesce((m.usage->>'cost_usd')::float8, 0) * 1000000::float8)::bigint AS cost,
    coalesce((m.usage->>'input_tokens')::bigint, 0) + coalesce((m.usage->>'output_tokens')::bigint, 0) AS tokens
  FROM chat_messages m JOIN base b ON b.id = m.run_id
  WHERE b.purpose IN ('chat', 'space_coordinator') AND m.role <> 'user' AND m.usage IS NOT NULL
),
split AS (
  SELECT b.id AS run_id, (rt.run_id IS NOT NULL AND rt.cost <= b.cost_usd_micros AND rt.tokens <= b.tokens) AS ok,
    coalesce(rt.cost, 0)::bigint AS cost, coalesce(rt.tokens, 0)::bigint AS tokens
  FROM base b LEFT JOIN (SELECT run_id, sum(cost) AS cost, sum(tokens) AS tokens FROM replies GROUP BY run_id) rt ON rt.run_id = b.id
),
units AS (
  SELECT rp.run_id, rp.created_at AS at, rp.harness, rp.model, rp.cost, rp.tokens
  FROM replies rp JOIN split s ON s.run_id = rp.run_id AND s.ok
  UNION ALL
  SELECT b.id, b.started_at, b.harness, b.model,
    CASE WHEN s.ok THEN b.cost_usd_micros - s.cost ELSE b.cost_usd_micros END,
    CASE WHEN s.ok THEN b.tokens - s.tokens ELSE b.tokens END
  FROM base b JOIN split s ON s.run_id = b.id
  WHERE NOT (s.ok AND b.cost_usd_micros = s.cost AND b.tokens = s.tokens)
)
SELECT u.run_id, (u.at AT TIME ZONE 'UTC')::date AS day, u.harness::text AS harness, u.model::text AS model,
  u.cost::bigint AS cost_micros, u.tokens::bigint AS tokens,
  b.agent_id, b.purpose,
  coalesce(b.cost_source IN ('unknown', 'partial'), b.tokens > 0)::boolean AS unpriced
FROM units u JOIN base b ON b.id = u.run_id
WHERE ($3::date IS NULL OR (u.at AT TIME ZONE 'UTC')::date >= $3)
  AND ($4::date IS NULL OR (u.at AT TIME ZONE 'UTC')::date <= $4)
ORDER BY u.at, u.run_id"#,
    )
    .bind(workspace_id)
    .bind(chat_id)
    .bind(from_day)
    .bind(to_day)
    .fetch_all(db)
    .await
}

#[derive(sqlx::FromRow)]
struct VisualAttachmentRow {
    id: Uuid,
    message_id: Option<Uuid>,
    filename: String,
    content_type: String,
    size_bytes: i64,
    source: String,
    created_at: DateTime<Utc>,
    message_seq: i64,
}

async fn query_visual_attachments<'e>(
    db: impl PgExecutor<'e>,
    session_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<VisualAttachmentRow>> {
    sqlx::query_as(
        r#"SELECT a.id, a.message_id, a.filename, a.content_type, a.size_bytes, a.source, a.created_at,
       m.seq AS message_seq
FROM chat_attachments a
JOIN chat_messages m ON m.id = a.message_id
WHERE m.session_id = $1
  AND a.content_type LIKE 'image/%'
ORDER BY a.created_at DESC, a.id DESC
LIMIT $2"#,
    )
    .bind(session_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

#[derive(sqlx::FromRow)]
struct VisualLibraryRow {
    id: Uuid,
    message_id: Option<Uuid>,
    filename: String,
    content_type: String,
    size_bytes: i64,
    source: String,
    created_at: DateTime<Utc>,
    message_seq: Option<i64>,
}

async fn query_visual_library_items<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    row_limit: i32,
) -> sqlx::Result<Vec<VisualLibraryRow>> {
    sqlx::query_as(
        r#"SELECT l.id, l.message_id, l.filename, l.content_type, l.size_bytes, l.source, l.created_at,
       m.seq AS message_seq
FROM library_items l
LEFT JOIN chat_messages m ON m.id = l.message_id
WHERE l.chat_id = $1
  AND l.workspace_id = $2
  AND l.user_id = $3
  AND l.content_type LIKE 'image/%'
ORDER BY l.created_at DESC, l.id DESC
LIMIT $4"#,
    )
    .bind(chat_id)
    .bind(workspace_id)
    .bind(user_id)
    .bind(row_limit)
    .fetch_all(db)
    .await
}

async fn query_chat_repositories_for_chats<'e>(
    db: impl PgExecutor<'e>,
    chat_ids: &[Uuid],
) -> sqlx::Result<Vec<StoreChatRepository>> {
    sqlx::query_as(
        "SELECT * FROM chat_repositories WHERE chat_id = ANY($1::uuid[]) ORDER BY chat_id, directory",
    )
    .bind(chat_ids)
    .fetch_all(db)
    .await
}

async fn query_personas_by_ids<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<Persona>> {
    sqlx::query_as(
        "SELECT * FROM personas WHERE id = ANY($1::uuid[]) AND workspace_id = $2 AND user_id = $3",
    )
    .bind(ids)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

async fn query_workspace_users<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
) -> sqlx::Result<Vec<User>> {
    sqlx::query_as("SELECT * FROM users WHERE workspace_id = $1")
        .bind(workspace_id)
        .fetch_all(db)
        .await
}

async fn query_get_agent<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
) -> sqlx::Result<Option<agent_store::Agent>> {
    sqlx::query_as("SELECT * FROM agents WHERE id = $1 AND workspace_id = $2")
        .bind(id)
        .bind(workspace_id)
        .fetch_optional(db)
        .await
}

async fn query_owns_space<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM chat_spaces WHERE id = $1 AND workspace_id = $2 AND user_id = $3)",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_one(db)
    .await
}

async fn query_owns_research_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM research_jobs j JOIN research_tasks t ON t.job_id = j.id WHERE t.run_id = $1 AND j.user_id = $2)",
    )
    .bind(run_id)
    .bind(user_id)
    .fetch_one(db)
    .await
}

async fn query_owns_learning_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM learning_courses c JOIN learning_runs l ON l.course_id = c.id WHERE l.run_id = $1 AND c.user_id = $2)",
    )
    .bind(run_id)
    .bind(user_id)
    .fetch_one(db)
    .await
}

async fn query_owns_workflow_agent_run<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM workflow_runs r JOIN workflow_steps s ON s.run_id = r.id WHERE s.agent_run_id = $1 AND r.user_id = $2)",
    )
    .bind(run_id)
    .bind(user_id)
    .fetch_one(db)
    .await
}

// ============================================================================
// Entity rendering helpers
// ============================================================================

struct ActorDirectory {
    users: HashMap<Uuid, User>,
    agents: HashMap<Uuid, agent_store::Agent>,
}

async fn load_directory(pool: &PgPool, ws: Uuid) -> Result<ActorDirectory, ApiError> {
    let users_list = query_workspace_users(pool, ws)
        .await
        .map_err(|e| db_err("list workspace users", e))?;
    let agents_list = agent_store::list_all_agents(pool, ws)
        .await
        .map_err(|e| db_err("list all agents", e))?;
    Ok(ActorDirectory {
        users: users_list.into_iter().map(|u| (u.id, u)).collect(),
        agents: agents_list.into_iter().map(|a| (a.id, a)).collect(),
    })
}

fn to_user_ref(u: &User) -> UserRefDto {
    let avatar_url = u.avatar_key.as_ref().map(|_| {
        format!(
            "/api/v1/users/{}/avatar?v={}",
            u.id,
            u.updated_at.timestamp()
        )
    });
    UserRefDto {
        id: u.id,
        name: u.name.clone(),
        initials: u.initials.clone(),
        avatar_color: u.avatar_color.clone(),
        avatar_url,
    }
}

fn to_agent_ref(a: &agent_store::Agent) -> AgentRefDto {
    AgentRefDto {
        id: a.id,
        name: a.name.clone(),
        handle: a.handle.clone(),
        color_index: a.color_index,
    }
}

fn to_persona_summary(p: &Persona) -> PersonaSummaryDto {
    let avatar_url = p
        .avatar_key
        .as_ref()
        .map(|_| format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision));
    let has_character = p.character_svg.as_ref().map(|_| true);
    PersonaSummaryDto {
        id: p.id,
        name: p.name.clone(),
        color: p.color.clone(),
        avatar_url,
        has_character,
        capabilities: Some(PersonaCapabilitiesDto {
            code: p.can_code,
            images: p.can_generate_images,
            image_engine: Some(p.image_engine.clone()),
            personas: Some(p.can_create_personas),
            svg: Some(p.can_create_svgs),
            workflows: Some(p.can_create_workflows),
            connectors: Some(p.can_create_connectors),
        }),
    }
}

fn to_chat_attachment(a: &ChatAttachment) -> ChatAttachmentDto {
    ChatAttachmentDto {
        id: a.id,
        filename: a.filename.clone(),
        content_type: a.content_type.clone(),
        size_bytes: a.size_bytes,
        source: a.source.clone(),
        created_at: a.created_at,
    }
}

fn to_followup(f: &StoreChatFollowup) -> ChatFollowupDto {
    ChatFollowupDto {
        id: f.id,
        body: f.body.clone(),
        created_at: f.created_at,
    }
}

fn to_steer(st: &ChatSteer) -> ChatSteerDto {
    ChatSteerDto {
        id: st.id,
        message_id: st.message_id,
        body: st.body.clone(),
        file_path: st.file_path.clone(),
        line_number: st.line_number,
        end_line_number: st.end_line_number,
        hunk_context: st.hunk_context.clone(),
        state: st.state.clone(),
        created_at: st.created_at,
    }
}

pub async fn own_chat(pool: &PgPool, user: &User, id: Uuid) -> Result<ChatSession, ApiError> {
    let c = q_chat::get_chat_session(pool, id, user.workspace_id)
        .await
        .map_err(|e| db_err("get chat session", e))?;
    match c {
        Some(chat) if chat.created_by == user.id => Ok(chat),
        _ => Err(not_found()),
    }
}

pub async fn to_chats(
    state: &AppState,
    user: &User,
    chats: &[ChatSession],
) -> Result<Vec<ChatSessionDto>, ApiError> {
    if chats.is_empty() {
        return Ok(Vec::new());
    }
    let ws = user.workspace_id;
    let pool = &state.pool;

    let ids: Vec<Uuid> = chats.iter().map(|c| c.id).collect();
    let mut failed_ids = Vec::new();
    let mut persona_ids = Vec::new();
    let mut space_ids = Vec::new();
    let mut budget_chat_ids = Vec::new();
    let mut run_ids = Vec::new();
    let mut push_persona = |id: Option<Uuid>| {
        if let Some(pid) = id
            && !persona_ids.contains(&pid)
        {
            persona_ids.push(pid);
        }
    };
    for c in chats {
        if c.state == "failed" {
            failed_ids.push(c.id);
        }
        push_persona(c.persona_id);
        push_persona(c.speaker_persona_id);
        if let Some(sid) = c.space_id
            && !space_ids.contains(&sid)
        {
            space_ids.push(sid);
        }
        if c.parent_coordinator_chat_id.is_some() || c.token_budget_cap.is_some() {
            budget_chat_ids.push(c.id);
        }
        if let Some(rid) = c.current_run_id {
            run_ids.push(rid);
        }
    }

    let ws_rollover_fut = async {
        q_runner::workspace_default_auto_rollover(pool, ws)
            .await
            .map_err(|e| db_err("workspace default auto rollover", e))
    };
    let agents_fut = async {
        agent_store::list_all_agents(pool, ws)
            .await
            .map_err(|e| db_err("list all agents", e))
    };
    let joined_fut = async {
        q_chat::chat_participants(pool, &ids)
            .await
            .map_err(|e| db_err("chat participants", e))
    };
    let counts_fut = async {
        q_chat::chat_message_counts(pool, &ids)
            .await
            .map_err(|e| db_err("chat message counts", e))
    };
    let spaces_fut = async {
        if space_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_spaces::chat_spaces_by_ids(pool, &space_ids, ws, user.id)
                .await
                .map_err(|e| db_err("chat spaces by ids", e))
        }
    };
    let space_stats_fut = async {
        if space_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_spaces::chat_space_stats(pool, &space_ids)
                .await
                .map_err(|e| db_err("chat space stats", e))
        }
    };
    let tokens_fut = async {
        if budget_chat_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_coord::chat_tokens_by_chat_ids(pool, &budget_chat_ids)
                .await
                .map_err(|e| db_err("chat tokens by chat ids", e))
        }
    };
    let paths_fut = async {
        if run_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_runner::run_workspace_host_paths(pool, &run_ids)
                .await
                .map_err(|e| db_err("run workspace host paths", e))
        }
    };
    let ctx_tokens_fut = async {
        if run_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_runner::run_context_tokens(pool, &run_ids)
                .await
                .map_err(|e| db_err("run context tokens", e))
        }
    };
    let errs_fut = async {
        if failed_ids.is_empty() {
            Ok(Vec::new())
        } else {
            q_chat::chat_last_errors(pool, &failed_ids)
                .await
                .map_err(|e| db_err("chat last errors", e))
        }
    };
    let repos_fut = async {
        query_chat_repositories_for_chats(pool, &ids)
            .await
            .map_err(|e| db_err("chat repositories for chats", e))
    };
    let sched_fut = async {
        q_sched::scheduled_tasks_for_chats(pool, ws, user.id, &ids)
            .await
            .map_err(|e| db_err("scheduled tasks for chats", e))
    };

    let (
        ws_default_rollover,
        agent_rows,
        joined,
        count_rows,
        sp_rows,
        stats,
        tok_rows,
        path_rows,
        ctx_rows,
        errs,
        repo_rows,
        sched_rows,
    ) = tokio::try_join!(
        ws_rollover_fut,
        agents_fut,
        joined_fut,
        counts_fut,
        spaces_fut,
        space_stats_fut,
        tokens_fut,
        paths_fut,
        ctx_tokens_fut,
        errs_fut,
        repos_fut,
        sched_fut,
    )?;
    let ws_default_rollover = ws_default_rollover.flatten();
    let agents_by_id: HashMap<Uuid, &agent_store::Agent> =
        agent_rows.iter().map(|a| (a.id, a)).collect();

    let mut guests: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for j in joined {
        guests.entry(j.chat_id).or_default().push(j.persona_id);
        push_persona(Some(j.persona_id));
    }

    let mut persona_rows: HashMap<Uuid, Persona> = HashMap::new();
    if !persona_ids.is_empty() {
        let rows = query_personas_by_ids(pool, &persona_ids, ws, user.id)
            .await
            .map_err(|e| db_err("personas by ids", e))?;
        for p in rows {
            persona_rows.insert(p.id, p);
        }
    }

    let counts: HashMap<Uuid, (i32, i32)> = count_rows
        .into_iter()
        .map(|r| (r.session_id, (r.n, r.unread)))
        .collect();

    // Spaces & coordinator map
    let mut spaces: HashMap<Uuid, ChatSpaceRefDto> = HashMap::new();
    let mut coord_by_space: HashMap<Uuid, Uuid> = HashMap::new();
    // Space execution defaults: (default backend, locked to microVM).
    let mut space_exec: HashMap<Uuid, (String, bool)> = HashMap::new();
    if !space_ids.is_empty() {
        let source_counts: HashMap<Uuid, i32> = stats
            .into_iter()
            .map(|st| (st.id, st.source_count))
            .collect();
        for sp in sp_rows {
            if let Some(cid) = sp.coordinator_chat_id {
                coord_by_space.insert(sp.id, cid);
            }
            space_exec.insert(sp.id, (sp.default_backend.clone(), sp.host_locked));
            spaces.insert(
                sp.id,
                ChatSpaceRefDto {
                    id: sp.id,
                    name: sp.name,
                    color: sp.color,
                    space_memory: sp.space_memory,
                    source_count: source_counts.get(&sp.id).copied().unwrap_or(0),
                    has_instructions: !sp.instructions.trim().is_empty(),
                },
            );
        }
    }

    // Token budgets
    let mut tokens_by_chat: HashMap<Uuid, i64> = HashMap::new();
    for r in tok_rows {
        tokens_by_chat.insert(r.chat_id, r.total_tokens);
    }

    // Current run workspace paths and context tokens
    let mut paths: HashMap<Uuid, String> = HashMap::new();
    for r in path_rows {
        paths.insert(r.id, r.path);
    }
    let mut ctx_tokens: HashMap<Uuid, i64> = HashMap::new();
    for r in ctx_rows {
        ctx_tokens.insert(r.id, r.context_tokens);
    }

    // Last errors for failed chats
    let mut reasons: HashMap<Uuid, String> = HashMap::new();
    for e in errs {
        reasons.insert(e.session_id, e.body_md);
    }

    // Repositories
    let mut repos_by_chat: HashMap<Uuid, Vec<ChatRepositoryDto>> = HashMap::new();
    for r in repo_rows {
        repos_by_chat
            .entry(r.chat_id)
            .or_default()
            .push(ChatRepositoryDto {
                repo_url: r.repo_url,
                directory: r.directory,
                work_branches: r.work_branches,
            });
    }

    // Scheduled tasks
    let mut sched_by_chat: HashMap<Uuid, ChatScheduledTaskSummaryDto> = HashMap::new();
    for sr in sched_rows {
        let last_run_state = (!sr.last_run_state.is_empty()).then(|| sr.last_run_state.clone());
        let last_run_at = last_run_state.as_ref().map(|_| sr.last_run_at);
        let last_run_error = (!sr.last_run_error.is_empty()).then(|| sr.last_run_error.clone());
        sched_by_chat.insert(
            sr.chat_id,
            ChatScheduledTaskSummaryDto {
                id: sr.id,
                name: sr.name,
                enabled: sr.enabled,
                frequency: sr.frequency,
                weekdays: sr.weekdays,
                month_day: sr.month_day,
                at_time: sr.at_time,
                timezone: sr.timezone,
                cron: sr.cron,
                next_run_at: sr.next_run_at,
                fresh_chat_per_run: sr.fresh_chat_per_run,
                fresh_context_per_run: sr.fresh_context_per_run,
                revision: sr.revision,
                is_persistent_thread: sr.is_persistent_thread,
                last_run_state,
                last_run_at,
                last_run_error,
            },
        );
    }

    let user_emails = UserEmails {
        email: &user.email,
        extra_emails: &user.extra_emails,
    };

    let mut out = Vec::with_capacity(chats.len());
    for c in chats {
        let (msg_count, unread) = counts.get(&c.id).copied().unwrap_or((0, 0));
        let agent = agents_by_id
            .get(&c.agent_id)
            .map(|a| to_agent_ref(a))
            .unwrap_or_else(|| AgentRefDto {
                id: c.agent_id,
                name: String::new(),
                handle: String::new(),
                color_index: 0,
            });
        let persona = c
            .persona_id
            .and_then(|pid| persona_rows.get(&pid))
            .map(to_persona_summary);
        let mut participants = Vec::new();
        if let Some(p) = &persona {
            participants.push(p.clone());
        }
        if let Some(g) = guests.get(&c.id) {
            for pid in g {
                if c.persona_id != Some(*pid)
                    && let Some(p) = persona_rows.get(pid)
                {
                    participants.push(to_persona_summary(p));
                }
            }
        }
        let speaker = match c.speaker_persona_id {
            Some(sid) => persona_rows.get(&sid).map(to_persona_summary),
            None => persona.clone(),
        };

        let is_coordinator = c
            .space_id
            .and_then(|sid| coord_by_space.get(&sid))
            .is_some_and(|cid| *cid == c.id)
            .then_some(true);

        let tokens_used = if c.parent_coordinator_chat_id.is_some() || c.token_budget_cap.is_some()
        {
            Some(tokens_by_chat.get(&c.id).copied().unwrap_or(0))
        } else {
            None
        };

        let (work_branches, commit_email) = if c.repo_url.is_some() {
            let ce = c
                .commit_email
                .as_deref()
                .and_then(|e| user_emails.own(e))
                .map(str::to_owned);
            (Some(c.work_branches.clone()), ce)
        } else {
            (None, None)
        };

        let workspace_path = c.current_run_id.and_then(|rid| paths.get(&rid).cloned());
        let context_tokens = c
            .current_run_id
            .and_then(|rid| ctx_tokens.get(&rid).copied())
            .filter(|&n| n > 0);
        let eff_rollover = effective_chat_auto_rollover_with_workspace(
            c,
            ws_default_rollover,
            state.runs.rollover_context_tokens,
        );
        let error = (c.state == "failed")
            .then(|| reasons.get(&c.id).cloned())
            .flatten();

        let (space_default, space_locked) = c
            .space_id
            .and_then(|sid| space_exec.get(&sid).cloned())
            .unwrap_or_else(|| (BACKEND_MICROVM.to_owned(), false));
        let execution_backend = if space_locked || is_coordinator == Some(true) {
            BACKEND_MICROVM.to_owned()
        } else {
            c.backend_override.clone().unwrap_or(space_default)
        };

        out.push(ChatSessionDto {
            id: c.id,
            title: c.title.clone(),
            agent,
            persona,
            participants: Some(participants),
            speaker,
            harness: c.harness.clone(),
            model: c.model.clone(),
            effort: (!c.effort.is_empty()).then(|| c.effort.clone()),
            auto_model: c.auto_model.then_some(true),
            state: c.state.clone(),
            current_run_id: c.current_run_id,
            execution_backend,
            backend_override: c.backend_override.clone(),
            archived: c.archived,
            revision: c.revision,
            message_count: msg_count,
            unread,
            repo_url: c.repo_url.clone(),
            repositories: Some(repos_by_chat.remove(&c.id).unwrap_or_default()),
            pending_repo_url: c.pending_repo_url.clone(),
            work_branches,
            commit_email,
            temporary: c.temporary.then_some(true),
            plan_mode: c.plan_mode.then_some(true),
            parent_chat_id: c.parent_chat_id,
            parent_coordinator_chat_id: c.parent_coordinator_chat_id,
            anchor_message_id: c.anchor_message_id,
            is_coordinator,
            coordinator_state: c.coordinator_state.clone(),
            coordinator_brief: c.coordinator_brief.clone(),
            coordinator_tier: c.coordinator_tier.clone(),
            coordinator_resolution_note: c.coordinator_resolution_note.clone(),
            token_budget_cap: c.token_budget_cap,
            tokens_used,
            budget_paused_reason: c.budget_paused_reason.clone(),
            second_opinion: c.second_opinion.then_some(true),
            workspace_path,
            context_tokens,
            compact_pending: c.compact_pending.then_some(true),
            compact_focus: (!c.compact_focus.is_empty()).then(|| c.compact_focus.clone()),
            auto_rollover_tokens: c.auto_rollover_tokens,
            effective_auto_rollover_tokens: Some(eff_rollover),
            forked_from_chat_id: c.forked_from_chat_id,
            forked_from_message_id: c.forked_from_message_id,
            error,
            space: c.space_id.and_then(|sid| spaces.get(&sid).cloned()),
            scheduled_task: sched_by_chat.remove(&c.id),
            preview: None,
            created_at: c.created_at,
            updated_at: c.updated_at,
            last_message_at: c.last_message_at,
            is_stream: c.is_stream.then_some(true),
            stream_session_rolled_at: c.stream_session_rolled_at,
        });
    }
    Ok(out)
}

async fn to_chat(
    state: &AppState,
    user: &User,
    c: &ChatSession,
) -> Result<ChatSessionDto, ApiError> {
    let mut items = to_chats(state, user, std::slice::from_ref(c)).await?;
    items
        .pop()
        .ok_or_else(|| ApiError::internal("to_chat", "empty output"))
}

async fn to_messages(
    pool: &PgPool,
    user: &User,
    msgs: &[ChatMessage],
) -> Result<Vec<ChatMessageDto>, ApiError> {
    // A chat can span several execution environments. Read the frozen run
    // option and the producing turn's usage, never the chat's current values.
    #[derive(sqlx::FromRow)]
    struct MessageTurn {
        id: Uuid,
        run_id: Uuid,
        seq: i32,
        effort: Option<String>,
        effort_level: Option<String>,
        effort_reasons: Vec<String>,
        execution_backend: Option<String>,
        context_tokens: Option<Value>,
        plan_mode: bool,
        finished: bool,
    }
    let ids: Vec<_> = msgs.iter().filter_map(|m| m.run_turn_id).collect();
    let mut turns_by_id = HashMap::new();
    if !ids.is_empty() {
        let turns = sqlx::query_as::<_, MessageTurn>(
            "SELECT t.id, t.run_id, t.seq, t.effort, t.effort_level, t.effort_reasons,
                    r.resolved_spec #>> '{harness_options,isolation}' AS execution_backend,
                    t.usage -> 'context_tokens' AS context_tokens,
                    t.plan_mode,
                    (t.status = 'done' AND t.exit_code IS NOT DISTINCT FROM 0) AS finished
             FROM run_turns t JOIN runs r ON r.id = t.run_id
             WHERE t.id = ANY($1) AND r.workspace_id = $2",
        )
        .bind(&ids)
        .bind(user.workspace_id)
        .fetch_all(pool)
        .await
        .map_err(|e| db_err("load message turns", e))?;
        for t in turns {
            turns_by_id.insert((t.run_id, t.id), t);
        }
    }

    // Attachments
    let att_msg_ids: Vec<Uuid> = msgs
        .iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .map(|m| m.id)
        .collect();
    let mut files: HashMap<Uuid, Vec<ChatAttachmentDto>> = HashMap::new();
    if !att_msg_ids.is_empty() {
        let rows = q_chat::list_chat_attachments_for_messages(pool, &att_msg_ids)
            .await
            .map_err(|e| db_err("list chat attachments for messages", e))?;
        for a in rows {
            if let Some(mid) = a.message_id {
                files.entry(mid).or_default().push(to_chat_attachment(&a));
            }
        }
    }

    // Scheduled runs
    let msg_ids: Vec<Uuid> = msgs.iter().map(|m| m.id).collect();
    let mut sched_runs_by_msg: HashMap<Uuid, ChatMessageScheduledRunDto> = HashMap::new();
    if !msg_ids.is_empty() {
        let s_runs = q_sched::scheduled_runs_for_messages(pool, &msg_ids)
            .await
            .map_err(|e| db_err("scheduled runs for messages", e))?;
        for sr in s_runs {
            if let Some(tid) = sr.trigger_message_id {
                sched_runs_by_msg.insert(
                    tid,
                    ChatMessageScheduledRunDto {
                        id: sr.id,
                        task_id: sr.task_id,
                        trigger: sr.trigger,
                        state: sr.state,
                        fresh_context: sr.fresh_context,
                        started_at: sr.started_at,
                        finished_at: sr.finished_at,
                        cost_micros: sr.cost_micros,
                        error: (!sr.error.is_empty()).then_some(sr.error),
                    },
                );
            }
        }
    }

    // Personas
    let mut persona_ids = Vec::new();
    for m in msgs {
        if let Some(pid) = m.persona_id
            && !persona_ids.contains(&pid)
        {
            persona_ids.push(pid);
        }
    }
    let mut authors: HashMap<Uuid, Persona> = HashMap::new();
    if !persona_ids.is_empty() {
        let rows = query_personas_by_ids(pool, &persona_ids, user.workspace_id, user.id)
            .await
            .map_err(|e| db_err("personas by ids", e))?;
        for p in rows {
            authors.insert(p.id, p);
        }
    }

    let mut out = Vec::with_capacity(msgs.len());
    for m in msgs {
        let mut turn_seq = None;
        let mut execution_backend = None;
        let mut context_tokens = None;
        let mut plan_finished = None;
        let mut effort = None;
        let mut effort_level = None;
        let mut effort_reasons = None;
        if let (Some(rid), Some(tid)) = (m.run_id, m.run_turn_id)
            && (m.role == "assistant" || m.role == "system")
            && let Some(t) = turns_by_id.get(&(rid, tid))
        {
            turn_seq = Some(t.seq);
            if m.role == "assistant" {
                execution_backend = Some(
                    vesper_runner::execution::normalize_isolation(
                        t.execution_backend.as_deref().unwrap_or_default(),
                    )
                    .to_owned(),
                );
                context_tokens = t
                    .context_tokens
                    .as_ref()
                    .and_then(Value::as_i64)
                    .filter(|n| *n > 0);
                plan_finished = t.plan_mode.then_some(t.finished);
                effort = t.effort.clone();
                if let Some(lvl) = &t.effort_level {
                    effort_level = Some(lvl.clone());
                    if !t.effort_reasons.is_empty() {
                        effort_reasons = Some(t.effort_reasons.clone());
                    }
                }
            }
        }

        let context_refs = if m.context_refs.is_array() {
            m.context_refs.clone()
        } else {
            Value::Array(Vec::new())
        };
        let citations = if m.citations.is_array() {
            m.citations.clone()
        } else {
            Value::Array(Vec::new())
        };
        let code_changes = if m.role == "assistant"
            && m.code_changes.as_array().is_some_and(|arr| !arr.is_empty())
        {
            Some(m.code_changes.clone())
        } else {
            None
        };

        let checklist_state = if m.role == "assistant" {
            let parsed = parse_checklist_state(&m.checklist_state);
            (!parsed.is_empty()).then_some(parsed)
        } else {
            None
        };

        let suggested_prompts = if m.role == "assistant" {
            let raw = serde_json::to_vec(&m.suggested_prompts).unwrap_or_default();
            let prompts = parse_suggested_prompts(&raw);
            if prompts.is_empty() {
                None
            } else {
                Some(
                    prompts
                        .into_iter()
                        .map(|sp| ChatSuggestedPromptDto {
                            label: sp.label,
                            prompt: sp.prompt,
                            subtitle: (!sp.subtitle.is_empty()).then_some(sp.subtitle),
                        })
                        .collect(),
                )
            }
        } else {
            None
        };

        let author = (m.role == "user").then(|| to_user_ref(user));
        let persona = if m.role == "assistant" {
            m.persona_id
                .and_then(|pid| authors.get(&pid))
                .map(to_persona_summary)
        } else {
            None
        };

        let attached = files.remove(&m.id);
        let attachments = if m.role == "user" {
            Some(attached.unwrap_or_default())
        } else {
            attached.filter(|v| !v.is_empty())
        };

        let (
            mut input_tokens,
            mut output_tokens,
            mut cached_input_tokens,
            mut uncached_input_tokens,
            mut unreported_input_tokens,
            mut cost_usd,
        ) = (None, None, None, None, None, None);

        if m.role == "assistant"
            && let Some(raw_usage) = &m.usage
            && let Ok(usage) = serde_json::from_value::<HarnessUsage>(raw_usage.clone())
        {
            let inp = usage.input_tokens;
            let out_tok = usage.output_tokens;
            input_tokens = Some(inp);
            output_tokens = Some(out_tok);
            cost_usd = Some(usage.cost_usd as f32);

            let mut reported = usage.cache_reported_input_tokens;
            let legacy_supported = m
                .harness
                .as_deref()
                .is_some_and(|h| h == "codex" || h == "claude-code");
            let has_modern = raw_usage
                .as_object()
                .is_some_and(|o| o.contains_key("cache_reported_input_tokens"));
            let has_cached = raw_usage
                .as_object()
                .and_then(|o| o.get("cached_tokens"))
                .is_some_and(|v| !v.is_null());
            if !has_modern
                && legacy_supported
                && has_cached
                && (usage.session_input_tokens > 0 || usage.cost_source == "harness")
            {
                reported = usage.input_tokens;
            }
            let (cached, uncached, unknown) = cache_breakdown(inp, usage.cached_tokens, reported);
            cached_input_tokens = Some(cached);
            uncached_input_tokens = Some(uncached);
            unreported_input_tokens = Some(unknown);
        }

        out.push(ChatMessageDto {
            id: m.id,
            seq: m.seq,
            role: m.role.clone(),
            body_md: m.body_md.clone(),
            run_id: m.run_id,
            turn_seq,
            execution_backend,
            context_tokens,
            plan_mode: plan_finished.map(|_| true),
            plan_finished,
            harness: m.harness.clone(),
            model: m.model.clone(),
            effort,
            effort_level,
            effort_reasons,
            author,
            persona,
            context_refs,
            citations,
            code_changes,
            attachments,
            git_branch: m.git_branch.clone(),
            git_commit_sha: m.git_commit_sha.clone(),
            checklist_state,
            suggested_prompts,
            photos: m.photos.clone().filter(|_| m.role == "assistant"),
            bookmarked: m.bookmarked.then_some(true),
            bookmarked_at: m.bookmarked.then_some(m.bookmarked_at).flatten(),
            scheduled_run: sched_runs_by_msg.remove(&m.id),
            input_tokens,
            output_tokens,
            cached_input_tokens,
            uncached_input_tokens,
            unreported_input_tokens,
            cost_usd,
            created_at: m.created_at,
        });
    }
    Ok(out)
}

async fn to_runs(pool: &PgPool, ws: Uuid, rows: &[Run]) -> Result<Vec<RunDto>, ApiError> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let dir = load_directory(pool, ws).await?;
    let run_ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let mut research_ids = Vec::new();
    let mut learning_ids = Vec::new();
    let mut workflow_ids = Vec::new();
    let mut chat_ids = Vec::new();
    for r in rows {
        match r.purpose.as_str() {
            PURPOSE_RESEARCH => research_ids.push(r.id),
            PURPOSE_LEARNING => learning_ids.push(r.id),
            PURPOSE_WORKFLOW => workflow_ids.push(r.id),
            PURPOSE_CHAT | PURPOSE_SPACE_COORDINATOR => chat_ids.push(r.id),
            _ => {}
        }
    }

    let cache_rows = q_runs::cache_usage_for_runs(pool, &run_ids)
        .await
        .map_err(|e| db_err("cache usage for runs", e))?;
    let cache_by_run: HashMap<Uuid, (i64, i64)> = cache_rows
        .into_iter()
        .map(|cr| {
            (
                cr.run_id,
                (cr.cached_input_tokens, cr.reported_input_tokens),
            )
        })
        .collect();

    let mut research_by_run: HashMap<Uuid, (Uuid, String)> = HashMap::new();
    if !research_ids.is_empty() {
        let rs = q_runs::research_runs_meta(pool, &research_ids)
            .await
            .map_err(|e| db_err("research runs meta", e))?;
        for rm in rs {
            research_by_run.insert(rm.run_id, (rm.chat_id, rm.title));
        }
    }
    let mut learning_by_run: HashMap<Uuid, String> = HashMap::new();
    if !learning_ids.is_empty() {
        let ls = q_runs::learning_runs_meta(pool, &learning_ids)
            .await
            .map_err(|e| db_err("learning runs meta", e))?;
        for lm in ls {
            learning_by_run.insert(lm.run_id, lm.title);
        }
    }
    let mut workflow_by_run: HashMap<Uuid, (Uuid, String)> = HashMap::new();
    if !workflow_ids.is_empty() {
        let wfs = q_runs::workflow_runs_meta(pool, &workflow_ids)
            .await
            .map_err(|e| db_err("workflow runs meta", e))?;
        for wm in wfs {
            workflow_by_run.insert(wm.run_id, (wm.chat_id, wm.title));
        }
    }
    let mut chat_by_run: HashMap<Uuid, (Uuid, String)> = HashMap::new();
    if !chat_ids.is_empty() {
        let cs = q_runs::chat_sessions_of_runs(pool, &chat_ids)
            .await
            .map_err(|e| db_err("chat sessions of runs", e))?;
        for cm in cs {
            chat_by_run.insert(cm.run_id, (cm.chat_id, cm.title));
        }
    }

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let agent = if let Some(a) = dir.agents.get(&r.agent_id) {
            to_agent_ref(a)
        } else {
            let a = query_get_agent(pool, r.agent_id, r.workspace_id)
                .await
                .map_err(|e| db_err("get agent", e))?
                .ok_or_else(|| db_err("get agent", "missing agent row"))?;
            to_agent_ref(&a)
        };

        let (cached_tok, reported_tok) = cache_by_run.get(&r.id).copied().unwrap_or((0, 0));
        let (cached_input_tokens, uncached_input_tokens, unreported_input_tokens) =
            cache_breakdown(r.input_tokens, cached_tok, reported_tok);

        let (mut chat_id, mut work_title) = (None, None);
        if r.purpose == PURPOSE_RESEARCH {
            if let Some((cid, title)) = research_by_run.get(&r.id) {
                chat_id = Some(*cid);
                work_title = Some(title.clone());
            }
        } else if r.purpose == PURPOSE_LEARNING {
            if let Some(title) = learning_by_run.get(&r.id) {
                work_title = Some(title.clone());
            }
        } else if r.purpose == PURPOSE_WORKFLOW {
            if let Some((cid, title)) = workflow_by_run.get(&r.id) {
                chat_id = Some(*cid);
                work_title = Some(title.clone());
            }
        } else if is_chat_purpose(&r.purpose)
            && let Some((cid, title)) = chat_by_run.get(&r.id)
        {
            chat_id = Some(*cid);
            work_title = Some(title.clone());
        }

        let (hold_until, hold_reset_known, hold_attempts) = if r.state == "waiting_for_quota" {
            (
                r.hold_until,
                Some(r.hold_reset_known),
                Some(r.hold_attempts),
            )
        } else {
            (None, None, None)
        };

        let workspace_path = r.workspace_host_path.clone();
        let dispatched_by = r
            .dispatched_by_user_id
            .and_then(|uid| dir.users.get(&uid))
            .map(to_user_ref);

        let mut scopes = Vec::new();
        let mut approval_scopes = Vec::new();
        if let Ok(spec) = run_spec(r) {
            for sc in spec.scopes {
                match sc.mode {
                    ScopeMode::Allowed => scopes.push(sc.scope),
                    ScopeMode::RequiresApproval => approval_scopes.push(sc.scope),
                    ScopeMode::Denied | ScopeMode::Invalid(_) => {}
                }
            }
        }

        out.push(RunDto {
            id: r.id,
            purpose: r.purpose.clone(),
            chat_id,
            work_title,
            agent,
            mode: r.mode.clone(),
            state: r.state.clone(),
            wait_reason: r.wait_reason.clone(),
            harness: r.harness.clone(),
            model: r.model.clone(),
            session_id: r.harness_session_id.clone(),
            outcome: r.outcome.clone(),
            started_at: r.started_at,
            ended_at: r.ended_at,
            tool_calls: r.tool_calls,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            cached_input_tokens,
            uncached_input_tokens,
            unreported_input_tokens,
            cost_usd: (r.cost_usd_micros as f32) / 1e6,
            cost_source: r.cost_source.clone(),
            setup_ms: r.setup_ms,
            harness_ms: r.harness_ms,
            hold_until,
            hold_reset_known,
            hold_attempts,
            checkpoint_branch: r.checkpoint_branch.clone(),
            checkpoint_error: r.checkpoint_error.clone(),
            workspace_path,
            dispatched_by,
            plan: Vec::new(),
            scopes,
            approval_scopes,
        });
    }
    Ok(out)
}

async fn to_run(pool: &PgPool, r: &Run) -> Result<RunDto, ApiError> {
    let mut items = to_runs(pool, r.workspace_id, std::slice::from_ref(r)).await?;
    items
        .pop()
        .ok_or_else(|| ApiError::internal("to_run", "empty output"))
}

fn to_approval(ap: &ApprovalRequest, dir: &ActorDirectory) -> ApprovalDto {
    let detail = if ap.action_detail.is_object() {
        ap.action_detail.clone()
    } else {
        Value::Object(serde_json::Map::new())
    };
    let action_preview = if detail
        .as_object()
        .is_some_and(|m| m.contains_key("tool_name"))
    {
        serde_json::to_string_pretty(&detail).ok()
    } else {
        None
    };
    let (command_kind, allow_in_chat_label) = tool_call_host_labels(&ap.action_summary, &detail);
    let agent_note = detail
        .get("tool_name")
        .and(detail.get("tool_input"))
        .and_then(|i| i.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.chars().take(300).collect::<String>());
    let agent = dir
        .agents
        .get(&ap.agent_id)
        .map(to_agent_ref)
        .unwrap_or_else(|| AgentRefDto {
            id: ap.agent_id,
            name: String::new(),
            handle: String::new(),
            color_index: 0,
        });
    ApprovalDto {
        id: ap.id,
        run_id: ap.run_id,
        chat_id: ap.chat_id,
        agent,
        scope: ap.scope.clone(),
        action_summary: ap.action_summary.clone(),
        action_detail: detail,
        action_preview,
        command_kind,
        allow_in_chat_label,
        risk_flags: ap.risk_flags.clone(),
        explanation_state: (ap.explanation_state != "none").then(|| ap.explanation_state.clone()),
        explanation: (ap.explanation_state == "ready" && !ap.explanation.is_empty())
            .then(|| ap.explanation.clone()),
        explanation_model: (ap.explanation_state == "ready" && !ap.explanation_model.is_empty())
            .then(|| ap.explanation_model.clone()),
        classifier_verdict: (!ap.classifier_verdict.is_empty())
            .then(|| ap.classifier_verdict.clone()),
        classifier_reason: (!ap.classifier_reason.is_empty()).then(|| ap.classifier_reason.clone()),
        classifier_model: (!ap.classifier_model.is_empty()).then(|| ap.classifier_model.clone()),
        agent_note,
        risk_summary: ap.risk_summary.clone(),
        state: ap.state.clone(),
        brokered: false,
        decision_note: (!ap.decision_note.is_empty()).then(|| ap.decision_note.clone()),
        decided_by: ap
            .decided_by_user_id
            .and_then(|uid| dir.users.get(&uid))
            .map(to_user_ref),
        decided_at: ap.decided_at,
        executed_at: ap.executed_at,
        result: ap.result.clone(),
        created_at: ap.created_at,
    }
}

/// A tool-call approval's [`ApprovalDto::command_kind`] (host approvals
/// only, as created) and [`ApprovalDto::allow_in_chat_label`].
fn tool_call_host_labels(summary: &str, detail: &Value) -> (Option<&'static str>, Option<String>) {
    let Some(tool) = detail
        .get("tool_name")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return (None, None);
    };
    let input = detail
        .get("tool_input")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let kind = host_approval_kind(summary).as_str();
    (
        (!kind.is_empty()).then_some(kind),
        host_allow_key(tool, &input).map(|k| k.label()),
    )
}

async fn readable_run(pool: &PgPool, user: &User, id: Uuid) -> Result<Run, ApiError> {
    let r = q_runs::get_run(pool, id, user.workspace_id)
        .await
        .map_err(|e| db_err("get run", e))?
        .ok_or_else(not_found)?;
    if r.purpose == PURPOSE_RESEARCH {
        let owns = query_owns_research_run(pool, r.id, user.id)
            .await
            .map_err(|e| db_err("owns research run", e))?;
        if !owns {
            return Err(not_found());
        }
    }
    if r.purpose == PURPOSE_LEARNING {
        let owns = query_owns_learning_run(pool, r.id, user.id)
            .await
            .map_err(|e| db_err("owns learning run", e))?;
        if !owns {
            return Err(not_found());
        }
    }
    if r.purpose == PURPOSE_WORKFLOW {
        let owns = query_owns_workflow_agent_run(pool, r.id, user.id)
            .await
            .map_err(|e| db_err("owns workflow agent run", e))?;
        if !owns {
            return Err(not_found());
        }
    }
    if is_chat_purpose(&r.purpose) {
        let owns = q_chat::owns_chat_run(pool, r.id, user.workspace_id, user.id)
            .await
            .map_err(|e| db_err("owns chat run", e))?;
        if !owns.unwrap_or(false) {
            return Err(not_found());
        }
    }
    Ok(r)
}

async fn load_run_events(
    pool: &PgPool,
    run_id: Uuid,
    after: Option<i64>,
    since: Option<DateTime<Utc>>,
) -> Result<Vec<RunEventDto>, ApiError> {
    let evs = if let Some(seq) = after {
        q_runs::list_run_events(pool, run_id, seq)
            .await
            .map_err(|e| db_err("list run events", e))?
    } else if let Some(at) = since {
        q_runs::list_run_events_since(pool, run_id, at)
            .await
            .map_err(|e| db_err("list run events since", e))?
    } else {
        q_runs::list_latest_run_events(pool, run_id)
            .await
            .map_err(|e| db_err("list latest run events", e))?
    };
    Ok(evs
        .into_iter()
        .map(|e| RunEventDto {
            seq: e.seq,
            event_type: e.r#type,
            payload: if e.payload.is_object() {
                e.payload
            } else {
                Value::Object(serde_json::Map::new())
            },
            at: e.at,
        })
        .collect())
}

fn plain_preview(md: &str) -> String {
    let mut words = Vec::new();
    let mut in_fence = false;
    for line in md.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        let cleaned = t.trim_start_matches(['#', '>', '-', '*', '+']);
        for w in cleaned.split_whitespace() {
            let w = w.trim_matches(['*', '_', '`', '~']);
            if !w.is_empty() {
                words.push(w);
            }
            if words.len() >= 40 {
                break;
            }
        }
        if words.len() >= 40 {
            break;
        }
    }
    let joined = words.join(" ");
    let mut out = String::new();
    for ch in joined.chars().take(160) {
        out.push(ch);
    }
    out
}

#[test]
fn thread_preview_omits_code_and_bounds_unicode_text() {
    let long = "🪐".repeat(200);
    let body = format!("### **Reply**\n```rust\nprivate example\n```\n{long}");
    assert_eq!(plain_preview(&body), format!("Reply {}", "🪐".repeat(154)));
    assert!(plain_preview("~~~\ncode only\n~~~").is_empty());
}

async fn attach_chat_previews(pool: &PgPool, chats: &mut [ChatSessionDto]) -> Result<(), ApiError> {
    if chats.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = chats.iter().map(|c| c.id).collect();
    let rows = q_spaces::chat_last_replies(pool, &ids)
        .await
        .map_err(|e| db_err("chat last replies", e))?;
    let by_id: HashMap<Uuid, String> = rows
        .into_iter()
        .map(|r| (r.session_id, plain_preview(&r.body)))
        .collect();
    for c in chats {
        if let Some(p) = by_id.get(&c.id)
            && !p.is_empty()
        {
            c.preview = Some(p.clone());
        }
    }
    Ok(())
}

// ============================================================================
// Chat handlers
// ============================================================================

fn encode_chat_models(list: Vec<vesper_runner::chatmodels::Harness>) -> Vec<ChatHarnessModelsDto> {
    let mut out = Vec::with_capacity(list.len());
    for h in list {
        let caps = caps_of(&h.harness);
        let api_caps = HarnessCapabilitiesDto {
            steer: caps.steer,
            search_result_urls: caps.search_result_urls,
            native_cost: caps.native_cost,
            native_skills: !caps.skills_dir.is_empty(),
            vision: caps.vision,
            subagents: caps.subagents,
            offline_tier: !caps.full_tier,
        };
        let models = h
            .models
            .into_iter()
            .map(|m| ChatModelDto {
                id: m.id,
                label: m.label,
                default: m.default,
                efforts: m.efforts,
                default_effort: (!m.default_effort.is_empty()).then_some(m.default_effort),
            })
            .collect();
        out.push(ChatHarnessModelsDto {
            harness: h.harness,
            label: h.label,
            available: h.available,
            checking: h.checking.then_some(true),
            unavailable_reason: (!h.unavailable_reason.is_empty()).then_some(h.unavailable_reason),
            capabilities: api_caps,
            models,
        });
    }
    out
}

async fn list_chat_models(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| db_err("acquire conn", e))?;
    let list = state
        .runs
        .chat_catalog()
        .list_waiting(Some(&mut conn), u.workspace_id)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &encode_chat_models(list)))
}

async fn refresh_chat_models(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|e| db_err("acquire conn", e))?;
    let list = state
        .runs
        .chat_catalog()
        .refresh(Some(&mut conn), u.workspace_id)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &encode_chat_models(list)))
}

#[derive(Deserialize, Default)]
struct ListChatsQuery {
    archived: Option<bool>,
    scheduled: Option<bool>,
    persona_id: Option<String>,
    space: Option<String>,
    offset: Option<i32>,
}

async fn list_chats(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListChatsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let offset = q.offset.unwrap_or(0);
    if !(0..=100_000).contains(&offset) {
        return Err(invalid("offset", "must be between 0 and 100000"));
    }

    let (space_filter, space_id) = match q.space.as_deref() {
        None | Some("none") => ("none".to_owned(), None),
        Some("all") => ("all".to_owned(), None),
        Some(raw) => {
            let sid = Uuid::parse_str(raw)
                .map_err(|_| invalid("space", "must be a space id, all or none"))?;
            let owns = query_owns_space(&state.pool, sid, u.workspace_id, u.id)
                .await
                .map_err(|e| db_err("owns space", e))?;
            if !owns {
                return Err(invalid("space", "unknown space"));
            }
            ("id".to_owned(), Some(sid))
        }
    };

    let psvc = PersonaService {
        pool: state.pool.clone(),
    };
    let owner = Owner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    let (persona_filter, persona_id) = match q.persona_id.as_deref() {
        None => {
            if space_filter != "none" {
                ("all".to_owned(), None)
            } else {
                match psvc.default(owner).await.map_err(ApiError::from)? {
                    Some(p) => ("id".to_owned(), Some(p.id)),
                    None => ("none".to_owned(), None),
                }
            }
        }
        Some("all") => ("all".to_owned(), None),
        Some("none") => ("none".to_owned(), None),
        Some(raw) => {
            let pid = Uuid::parse_str(raw)
                .map_err(|_| invalid("persona_id", "must be a persona id, all or none"))?;
            match psvc.get(owner, pid).await {
                Ok(_) => ("id".to_owned(), Some(pid)),
                Err(AppError::NotFound) => return Err(invalid("persona_id", "unknown persona")),
                Err(e) => return Err(ApiError::from(e)),
            }
        }
    };

    let mut rows = q_chat::list_chats_for_user(
        &state.pool,
        &ListChatsForUserParams {
            workspace_id: u.workspace_id,
            created_by: u.id,
            archived: q.archived.unwrap_or(false),
            scheduled_only: q.scheduled.unwrap_or(false),
            persona_filter,
            persona_id,
            space_filter,
            space_id,
            row_offset: offset,
            row_limit: CHAT_PAGE_SIZE + 1,
        },
    )
    .await
    .map_err(|e| db_err("list chats for user", e))?;

    let has_more = rows.len() > CHAT_PAGE_SIZE as usize;
    if has_more {
        rows.truncate(CHAT_PAGE_SIZE as usize);
    }
    let mut items = to_chats(&state, u, &rows).await?;
    if space_id.is_some() {
        attach_chat_previews(&state.pool, &mut items).await?;
    }

    #[derive(Serialize)]
    struct Resp {
        chats: Vec<ChatSessionDto>,
        has_more: bool,
    }
    Ok(json_response(
        StatusCode::OK,
        &Resp {
            chats: items,
            has_more,
        },
    ))
}

#[derive(Deserialize)]
struct NewChatMessageReq {
    delivery_id: Option<Uuid>,
    #[serde(default)]
    body: String,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    context_refs: Option<Vec<ChatContextRef>>,
    attachment_ids: Option<Vec<Uuid>>,
    research: Option<bool>,
    voice: Option<bool>,
    /// Switches the chat's Plan mode from this message on; absent keeps it.
    plan: Option<bool>,
}

impl From<NewChatMessageReq> for ChatMessageInput {
    fn from(b: NewChatMessageReq) -> Self {
        let mut input = ChatMessageInput::default();
        input.delivery_id = b.delivery_id;
        input.body = b.body;
        input.harness = b.harness.unwrap_or_default();
        input.model = b.model.unwrap_or_default();
        input.effort = b.effort.unwrap_or_default();
        input.context_refs = b.context_refs.unwrap_or_default();
        input.attachment_ids = b.attachment_ids.unwrap_or_default();
        input.research = b.research.unwrap_or(false);
        input.voice = b.voice.unwrap_or(false);
        input.plan = b.plan;
        input
    }
}

#[derive(Deserialize)]
struct CreateChatReq {
    prepared_chat_id: Option<Uuid>,
    title: Option<String>,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    persona_id: Option<Uuid>,
    repo_url: Option<String>,
    repo_urls: Option<Vec<String>>,
    no_repo: Option<bool>,
    task_id: Option<Uuid>,
    hidden: Option<bool>,
    temporary: Option<bool>,
    space_id: Option<Uuid>,
    commit_email: Option<String>,
    message: Option<NewChatMessageReq>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareChatReq {
    chat_id: Option<Uuid>,
    space_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    temporary: Option<bool>,
}

async fn prepare_chat(State(state): State<AppState>, ext: Extensions, body: Bytes) -> Handled {
    let u = acting_user(&ext)?;
    let b: PrepareChatReq = parse_json(&body)?;
    let skip = || json_response(StatusCode::OK, &serde_json::json!({}));
    if !state.node_leases.can_prepare_chat(u.workspace_id) {
        return Ok(skip());
    }
    let chat = if let Some(id) = b.chat_id {
        own_chat(&state.pool, u, id).await?
    } else {
        let Some(chat) = state
            .runs
            .reserve_chat(
                u.workspace_id,
                u.id,
                ChatInput {
                    space_id: b.space_id,
                    persona_id: b.persona_id,
                    harness: b.harness.unwrap_or_default(),
                    model: b.model.unwrap_or_default(),
                    effort: b.effort.unwrap_or_default(),
                    temporary: b.temporary.unwrap_or_default(),
                    ..Default::default()
                },
            )
            .await
            .map_err(ApiError::from)?
        else {
            return Ok(skip());
        };
        chat
    };
    state.node_leases.prepare_chat(u.workspace_id, chat.id);
    Ok(json_response(
        StatusCode::OK,
        &serde_json::json!({"chat_id":chat.id}),
    ))
}

async fn create_chat(State(state): State<AppState>, ext: Extensions, body: Bytes) -> Handled {
    let u = acting_user(&ext)?;
    let b: CreateChatReq = parse_json(&body)?;
    let input = ChatInput {
        title: b.title.unwrap_or_default(),
        harness: b.harness.unwrap_or_default(),
        model: b.model.unwrap_or_default(),
        effort: b.effort.unwrap_or_default(),
        persona_id: b.persona_id,
        repo_url: b.repo_url.unwrap_or_default(),
        repo_urls: b.repo_urls,
        no_repo: b.no_repo.unwrap_or(false),
        task_id: b.task_id,
        hidden: b.hidden.unwrap_or(false),
        temporary: b.temporary.unwrap_or(false),
        space_id: b.space_id,
        is_stream: false,
        commit_email: b.commit_email.unwrap_or_default(),
        connector_ids: None,
        // The person's own first message: its turn may run on host.
        message: b.message.map(|m| ChatMessageInput::from(m).from_person()),
    };
    if let Some(id) = b.prepared_chat_id
        && let Ok(Some(chat)) = state
            .runs
            .claim_prepared_chat(u.workspace_id, u.id, id, &input)
            .await
    {
        return Ok(json_response(
            StatusCode::CREATED,
            &to_chat(&state, u, &chat).await?,
        ));
    }
    let chat = state
        .runs
        .start_chat(u.workspace_id, u.id, input)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &chat).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

async fn get_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let c = own_chat(&state.pool, u, id).await?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn list_persona_streams(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let rows = state
        .runs
        .list_persona_streams(u.workspace_id, u.id)
        .await
        .map_err(ApiError::from)?;
    let streams = to_chats(&state, u, &rows).await?;
    Ok(json_response(
        StatusCode::OK,
        &serde_json::json!({ "streams": streams }),
    ))
}

async fn get_or_create_persona_stream(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let persona_id = parse_uuid(&id, "id")?;
    let chat = state
        .runs
        .get_or_create_persona_stream(u.workspace_id, u.id, persona_id)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &chat).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn get_persona_stream_suggestions(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let persona_id = parse_uuid(&id, "id")?;
    let out = state
        .runs
        .persona_stream_suggestions(u.workspace_id, u.id, persona_id)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct UpdateChatReq {
    revision: i64,
    title: Option<String>,
    archived: Option<bool>,
    space_id: Option<String>,
    #[serde(default)]
    auto_rollover_tokens: MaybeNull<i64>,
}

async fn update_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b: UpdateChatReq = parse_json(&body)?;
    if b.revision < 1 || b.revision > i64::from(i32::MAX) {
        return Err(invalid("revision", "invalid revision"));
    }
    let (auto_rollover_set, auto_rollover_tokens) = match b.auto_rollover_tokens {
        MaybeNull::Absent => (false, None),
        MaybeNull::Null => (true, None),
        MaybeNull::Value(v) => (true, Some(v)),
    };
    let patch = ChatPatchInput {
        revision: i32::try_from(b.revision).unwrap_or(i32::MAX),
        title: b.title,
        archived: b.archived,
        space: b.space_id,
        auto_rollover_set,
        auto_rollover_tokens,
    };
    let c = state
        .runs
        .update_chat(u.workspace_id, u.id, id, patch)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct CommitEmailReq {
    email: String,
}

async fn set_chat_commit_email(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let b: CommitEmailReq = parse_json(&body)?;
    let c = state
        .runs
        .set_chat_commit_email(u.workspace_id, u.id, id, &b.email)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct ChatSuggestionsQuery {
    space_id: Option<Uuid>,
}

async fn list_chat_suggestions(
    State(state): State<AppState>,
    ext: Extensions,
    Query(query): Query<ChatSuggestionsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let items = vesper_runner::store::chat_suggestions::get_chat_suggestions(
        &state.pool,
        u.workspace_id,
        u.id,
        query.space_id,
    )
    .await
    .map_err(|e| db_err("get chat suggestions", e))?;
    let suggestions = match items {
        Some(v) if v.is_array() => v,
        _ => Value::Array(Vec::new()),
    };
    #[derive(Serialize)]
    struct Resp {
        suggestions: Value,
    }
    Ok(json_response(StatusCode::OK, &Resp { suggestions }))
}

async fn delete_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    state
        .runs
        .delete_chat(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize, Default)]
struct ListMessagesQuery {
    delivery_id: Option<Uuid>,
    after: Option<i64>,
    before: Option<i64>,
    limit: Option<i32>,
}

async fn list_chat_messages(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<ListMessagesQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let c = own_chat(&state.pool, u, id).await?;
    if let Some(key) = q.delivery_id {
        let delivered: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM chat_messages WHERE session_id = $1 AND delivery_id = $2)",
        )
        .bind(c.id)
        .bind(key)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| db_err("chat delivery receipt", e))?;
        return Ok(json_response(
            StatusCode::OK,
            &serde_json::json!({"messages":[],"has_more":false,"delivered":delivered}),
        ));
    }
    let limit = q.limit.unwrap_or(100);
    if !(1..=1000).contains(&limit) {
        return Err(invalid("limit", "must be between 1 and 1000"));
    }
    if q.after.is_some_and(|a| a < 0) {
        return Err(invalid("after", "must be 0 or more"));
    }
    if q.before.is_some_and(|b| b < 1) {
        return Err(invalid("before", "must be 1 or more"));
    }
    let newest_first = q.after.is_none();
    let mut rows = q_chat::page_chat_messages(
        &state.pool,
        &PageChatMessagesParams {
            session_id: c.id,
            after_seq: q.after,
            before_seq: q.before,
            newest_first,
            row_limit: limit,
        },
    )
    .await
    .map_err(|e| db_err("page chat messages", e))?;
    if newest_first {
        rows.reverse();
    }
    let has_more = rows.first().is_some_and(|r| r.seq > 1);
    let messages = to_messages(&state.pool, u, &rows).await?;

    #[derive(Serialize)]
    struct Resp {
        messages: Vec<ChatMessageDto>,
        has_more: bool,
    }
    Ok(json_response(StatusCode::OK, &Resp { messages, has_more }))
}

async fn post_chat_message(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: NewChatMessageReq = parse_json(&body)?;
    let input: ChatMessageInput = req.into();
    // The person's own message: its turn may run on host.
    let msg = state
        .runs
        .post_chat_message(u.workspace_id, u.id, id, input.from_person())
        .await
        .map_err(ApiError::from)?;
    let c = own_chat(&state.pool, u, id).await?;
    let chat = to_chat(&state, u, &c).await?;
    let mut msgs = to_messages(&state.pool, u, &[msg]).await?;
    let message = msgs
        .pop()
        .ok_or_else(|| ApiError::internal("post_chat_message", "empty message"))?;

    #[derive(Serialize)]
    struct Resp {
        chat: ChatSessionDto,
        message: ChatMessageDto,
    }
    Ok(json_response(StatusCode::ACCEPTED, &Resp { chat, message }))
}

async fn cancel_chat_turn(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let c = state
        .runs
        .cancel_chat(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    // Tell the node holding the turn's lease right away. The node dispatcher
    // also does this from the database state, which covers other processes
    // and a node that reconnects later, so a failure here is only logged.
    if let Some(run_id) = c.current_run_id {
        match sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT id FROM run_turns WHERE run_id = $1 AND status = 'running'",
        )
        .bind(run_id)
        .fetch_all(&state.pool)
        .await
        {
            Ok(turns) => {
                for turn_id in turns {
                    match state
                        .node_leases
                        .cancel_turn(&turn_id.to_string(), Some("user_stop".to_owned()))
                        .await
                    {
                        Ok(())
                        | Err(vesper_realtime::node_lease::NodeLeaseError::UnknownTurn(_)) => {}
                        Err(err) => {
                            tracing::warn!(%turn_id, %err, "failed to deliver chat stop to node");
                        }
                    }
                }
            }
            Err(err) => tracing::warn!(%err, "failed to look up running turns for chat stop"),
        }
    }
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize, Default)]
struct CompactChatReq {
    focus: Option<String>,
}

async fn compact_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: CompactChatReq = parse_optional_json(&body)?;
    let c = state
        .runs
        .compact_chat(u.workspace_id, u.id, id, req.focus.as_deref().unwrap_or(""))
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct ForkChatReq {
    message_id: Uuid,
    title: Option<String>,
    branch_repo: Option<bool>,
    branch_name: Option<String>,
}

async fn fork_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: ForkChatReq = parse_json(&body)?;
    let c = state
        .runs
        .fork_chat(
            u.workspace_id,
            u.id,
            id,
            ForkChatInput {
                message_id: req.message_id,
                title: req.title.unwrap_or_default(),
                branch_repo: req.branch_repo.unwrap_or(false),
                branch_name: req.branch_name.unwrap_or_default(),
            },
        )
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

#[derive(Deserialize)]
struct ChecklistReq {
    index: i32,
    checked: bool,
}

async fn update_chat_message_checklist(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let message_id = parse_uuid(&message_id, "messageId")?;
    let req: ChecklistReq = parse_json(&body)?;
    if !(0..=500).contains(&req.index) {
        return Err(invalid("index", "must be between 0 and 500"));
    }
    let _ = own_chat(&state.pool, u, id).await?;
    let msg = q_chat::get_chat_message_by_id(&state.pool, message_id, id)
        .await
        .map_err(|e| db_err("get chat message", e))?
        .ok_or_else(not_found)?;
    if msg.role != "assistant" {
        return Err(invalid(
            "message_id",
            "only assistant message checklists can be updated",
        ));
    }
    let mut cl_state = parse_checklist_state(&msg.checklist_state);
    cl_state.insert(req.index.to_string(), req.checked);
    let raw = serde_json::to_value(&cl_state).map_err(|e| db_err("encode checklist state", e))?;
    let updated = q_chat::set_chat_message_checklist_state(&state.pool, msg.id, id, &raw)
        .await
        .map_err(|e| db_err("set chat message checklist state", e))?
        .ok_or_else(not_found)?;
    let final_state = parse_checklist_state(&updated.checklist_state);

    #[derive(Serialize)]
    struct Resp {
        message_id: Uuid,
        checklist_state: BTreeMap<String, bool>,
    }
    Ok(json_response(
        StatusCode::OK,
        &Resp {
            message_id: updated.id,
            checklist_state: final_state,
        },
    ))
}

#[derive(Deserialize)]
struct BookmarkReq {
    bookmarked: bool,
}

async fn update_chat_message_bookmark(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, message_id)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let message_id = parse_uuid(&message_id, "messageId")?;
    let req: BookmarkReq = parse_json(&body)?;
    let _ = own_chat(&state.pool, u, id).await?;
    let msg = q_chat::get_chat_message_by_id(&state.pool, message_id, id)
        .await
        .map_err(|e| db_err("get chat message", e))?
        .ok_or_else(not_found)?;
    if msg.role == "system" {
        return Err(invalid(
            "message_id",
            "system messages cannot be bookmarked",
        ));
    }
    let updated = q_chat::set_chat_message_bookmark(&state.pool, msg.id, id, req.bookmarked)
        .await
        .map_err(|e| db_err("set chat message bookmark", e))?
        .ok_or_else(not_found)?;

    #[derive(Serialize)]
    struct Resp {
        message_id: Uuid,
        bookmarked: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        bookmarked_at: Option<DateTime<Utc>>,
    }
    Ok(json_response(
        StatusCode::OK,
        &Resp {
            message_id: updated.id,
            bookmarked: updated.bookmarked,
            bookmarked_at: updated.bookmarked_at,
        },
    ))
}

// ============================================================================
// Persona proposals on chats
// ============================================================================

async fn to_proposals(
    pool: &PgPool,
    user: &User,
    rows: &[PersonaProposal],
) -> Result<Vec<PersonaProposalDto>, ApiError> {
    let mut ids = Vec::new();
    for r in rows {
        for pid in [r.proposed_by, r.persona_id].into_iter().flatten() {
            if !ids.contains(&pid) {
                ids.push(pid);
            }
        }
    }
    let pids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let avatars = if pids.is_empty() {
        HashMap::new()
    } else {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|e| db_err("acquire conn", e))?;
        persona_proposal_avatars(&mut conn, &pids)
            .await
            .map_err(ApiError::from)?
    };
    let mut by_id: HashMap<Uuid, Persona> = HashMap::new();
    if !ids.is_empty() {
        let ps = query_personas_by_ids(pool, &ids, user.workspace_id, user.id)
            .await
            .map_err(|e| db_err("personas by ids", e))?;
        for p in ps {
            by_id.insert(p.id, p);
        }
    }
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let avatar = avatars.get(&r.id);
        out.push(PersonaProposalDto {
            id: r.id,
            chat_id: r.chat_id,
            proposed_by: r
                .proposed_by
                .and_then(|pid| by_id.get(&pid))
                .map(to_persona_summary),
            name: r.name.clone(),
            tone: r.tone.clone(),
            color: r.color.clone(),
            custom_instructions: r.custom_instructions.clone(),
            reason: r.reason.clone(),
            state: r.state.clone(),
            persona: r
                .persona_id
                .and_then(|pid| by_id.get(&pid))
                .map(to_persona_summary),
            character_svg: r.character_svg.clone(),
            suggest_followups: r.suggest_followups,
            avatar_state: avatar.map(|a| a.avatar_state.clone()),
            avatar_attachment_id: avatar.and_then(|a| a.attachment_id),
            created_at: r.created_at,
            decided_at: r.decided_at,
        });
    }
    Ok(out)
}

async fn to_character_proposals(
    pool: &PgPool,
    user: &User,
    rows: &[PersonaCharacterProposal],
) -> Result<Vec<PersonaCharacterProposalDto>, ApiError> {
    let mut ids = Vec::new();
    for r in rows {
        if let Some(pid) = r.proposed_by
            && !ids.contains(&pid)
        {
            ids.push(pid);
        }
        if !ids.contains(&r.target_persona_id) {
            ids.push(r.target_persona_id);
        }
    }
    let mut by_id: HashMap<Uuid, Persona> = HashMap::new();
    if !ids.is_empty() {
        let ps = query_personas_by_ids(pool, &ids, user.workspace_id, user.id)
            .await
            .map_err(|e| db_err("personas by ids", e))?;
        for p in ps {
            by_id.insert(p.id, p);
        }
    }
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let target = by_id
            .get(&r.target_persona_id)
            .map(to_persona_summary)
            .unwrap_or_else(|| PersonaSummaryDto {
                id: r.target_persona_id,
                name: "Persona".to_owned(),
                color: DEFAULT_PERSONA_COLOR.to_owned(),
                avatar_url: None,
                has_character: None,
                capabilities: None,
            });
        out.push(PersonaCharacterProposalDto {
            id: r.id,
            chat_id: r.chat_id,
            proposed_by: r
                .proposed_by
                .and_then(|pid| by_id.get(&pid))
                .map(to_persona_summary),
            target_persona: target,
            character_svg: r.character_svg.clone(),
            summary: r.summary.clone(),
            state: r.state.clone(),
            created_at: r.created_at,
            decided_at: r.decided_at,
        });
    }
    Ok(out)
}

fn decode_fallback_png(b64: Option<&str>) -> Result<(Vec<u8>, String), ApiError> {
    let Some(raw) = b64.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((Vec::new(), String::new()));
    };
    let raw = raw.strip_prefix("data:image/png;base64,").unwrap_or(raw);
    if raw.len() * 3 / 4 > MAX_AVATAR_BYTES + 4 {
        let err = avatar_too_large();
        return Err(ApiError::with_field(
            StatusCode::from_u16(err.status).unwrap_or(StatusCode::PAYLOAD_TOO_LARGE),
            ErrorCode::Invalid,
            err.msg,
            "fallback_png_base64",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|_| invalid("fallback_png_base64", "invalid base64 PNG"))?;
    let ct = check_avatar(&bytes).map_err(|e| match e {
        AvatarCheckError::Refused(ae) => ApiError::with_field(
            StatusCode::from_u16(ae.status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),
            ErrorCode::Invalid,
            ae.msg,
            "fallback_png_base64",
        ),
        AvatarCheckError::App(ae) => ApiError::from(ae),
    })?;
    if ct != "image/png" {
        return Err(invalid(
            "fallback_png_base64",
            "fallback avatar must be a PNG",
        ));
    }
    Ok((bytes, ct.to_owned()))
}

async fn store_character_fallback(
    state: &AppState,
    owner: Owner,
    persona_id: Uuid,
    png_bytes: &[u8],
    ct: &str,
) -> Result<(), String> {
    if png_bytes.is_empty() {
        return Ok(());
    }
    let key = avatar_key(owner, persona_id);
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            Cursor::new(png_bytes),
            png_bytes.len() as u64,
            ct,
        )
        .await
        .map_err(|e| e.to_string())?;
    let psvc = PersonaService {
        pool: state.pool.clone(),
    };
    match psvc
        .set_character_fallback(owner, persona_id, &key, ct)
        .await
    {
        Ok((_, old)) => {
            if let Some(old_key) = old {
                let _ = state.blobs.delete(ARTIFACT_BUCKET, &old_key).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            Err(e.to_string())
        }
    }
}

async fn avatar_from_attachment(
    state: &AppState,
    owner: Owner,
    persona_id: Uuid,
    att: &ChatAttachment,
) -> Result<(), String> {
    let obj = state
        .blobs
        .get(ARTIFACT_BUCKET, &att.blob_key)
        .await
        .map_err(|e| e.to_string())?;
    let mut src = Vec::new();
    obj.body
        .take((MAX_AVATAR_SOURCE_BYTES + 1) as u64)
        .read_to_end(&mut src)
        .await
        .map_err(|e| e.to_string())?;
    let (bytes, ct) = avatar_from_image(&src).map_err(|e| e.to_string())?;
    let key = avatar_key(owner, persona_id);
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            Cursor::new(bytes.as_slice()),
            bytes.len() as u64,
            ct,
        )
        .await
        .map_err(|e| e.to_string())?;
    let psvc = PersonaService {
        pool: state.pool.clone(),
    };
    match psvc
        .set_avatar(owner, persona_id, Some(&key), Some(ct))
        .await
    {
        Ok((_, old)) => {
            if let Some(old_key) = old {
                let _ = state.blobs.delete(ARTIFACT_BUCKET, &old_key).await;
            }
            Ok(())
        }
        Err(e) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            Err(e.to_string())
        }
    }
}

async fn list_persona_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_persona_proposals(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let proposals = to_proposals(&state.pool, u, &rows).await?;
    #[derive(Serialize)]
    struct Resp {
        proposals: Vec<PersonaProposalDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { proposals }))
}

#[derive(Deserialize)]
struct DecideProposalReq {
    decision: String,
    fallback_png_base64: Option<String>,
}

async fn decide_persona_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, proposal_id)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let proposal_id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DecideProposalReq = parse_json(&body)?;
    if req.decision != "approve" && req.decision != "decline" {
        return Err(invalid("decision", "must be approve or decline"));
    }
    let approve = req.decision == "approve";
    let (png_bytes, png_ct) = if approve {
        decode_fallback_png(req.fallback_png_base64.as_deref())?
    } else {
        (Vec::new(), String::new())
    };
    let d = state
        .runs
        .decide_persona_proposal(u.workspace_id, u.id, id, proposal_id, approve)
        .await
        .map_err(ApiError::from)?;
    let owner = Owner {
        workspace_id: u.workspace_id,
        user_id: u.id,
    };
    if let (Some(att), Some(pid)) = (&d.avatar, d.proposal.persona_id) {
        if let Err(err) = avatar_from_attachment(&state, owner, pid, att).await {
            tracing::warn!(proposal = %d.proposal.id, err = %err, "proposed persona avatar");
        }
    } else if d.proposal.character_svg.is_some()
        && let Some(pid) = d.proposal.persona_id
        && !png_bytes.is_empty()
        && let Err(err) = store_character_fallback(&state, owner, pid, &png_bytes, &png_ct).await
    {
        tracing::warn!(proposal = %d.proposal.id, err = %err, "proposed persona character fallback");
    }
    let mut out = to_proposals(&state.pool, u, &[d.proposal]).await?;
    let item = out
        .pop()
        .ok_or_else(|| ApiError::internal("decide_persona_proposal", "empty output"))?;
    Ok(json_response(StatusCode::OK, &item))
}

async fn list_persona_character_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_persona_character_proposals(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let proposals = to_character_proposals(&state.pool, u, &rows).await?;
    #[derive(Serialize)]
    struct Resp {
        proposals: Vec<PersonaCharacterProposalDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { proposals }))
}

async fn decide_persona_character_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, proposal_id)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let proposal_id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DecideProposalReq = parse_json(&body)?;
    if req.decision != "approve" && req.decision != "decline" {
        return Err(invalid("decision", "must be approve or decline"));
    }
    let approve = req.decision == "approve";
    let (png_bytes, png_ct) = if approve {
        decode_fallback_png(req.fallback_png_base64.as_deref())?
    } else {
        (Vec::new(), String::new())
    };
    let d = state
        .runs
        .decide_persona_character_proposal(u.workspace_id, u.id, id, proposal_id, approve)
        .await
        .map_err(ApiError::from)?;
    if let Some(old_key) = &d.old_avatar_key {
        let _ = state.blobs.delete(ARTIFACT_BUCKET, old_key).await;
    }
    if d.proposal.state == "approved" && !png_bytes.is_empty() {
        let owner = Owner {
            workspace_id: u.workspace_id,
            user_id: u.id,
        };
        if let Err(err) =
            store_character_fallback(&state, owner, d.target.id, &png_bytes, &png_ct).await
        {
            tracing::warn!(proposal = %d.proposal.id, err = %err, "approved persona character fallback");
        }
    }
    let mut out = to_character_proposals(&state.pool, u, &[d.proposal]).await?;
    let item = out
        .pop()
        .ok_or_else(|| ApiError::internal("decide_persona_character_proposal", "empty output"))?;
    Ok(json_response(StatusCode::OK, &item))
}

// ============================================================================
// Chat attachments
// ============================================================================

/// Extracts the first `file` part (`filename`, `bytes`) from a
/// `multipart/form-data` request body without requiring `axum/multipart`.
fn parse_multipart_file(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Option<(String, Vec<u8>)>, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = ct
        .split(';')
        .skip(1)
        .find_map(|part| {
            let trimmed = part.trim();
            let (k, v) = trimmed.split_once('=')?;
            if k.trim().eq_ignore_ascii_case("boundary") {
                Some(v.trim().trim_matches('"').to_owned())
            } else {
                None
            }
        })
        .ok_or_else(|| invalid("file", "multipart/form-data boundary required"))?;
    if boundary.is_empty() {
        return Err(invalid("file", "multipart/form-data boundary required"));
    }

    let delim = format!("--{boundary}");
    let delim_bytes = delim.as_bytes();
    let mut pos = 0;
    while let Some(idx) = find_subslice(&body[pos..], delim_bytes) {
        let part_start = pos + idx + delim_bytes.len();
        if body.get(part_start..part_start + 2) == Some(b"--") {
            break;
        }
        let part_start = if body.get(part_start..part_start + 2) == Some(b"\r\n") {
            part_start + 2
        } else if body.get(part_start) == Some(&b'\n') {
            part_start + 1
        } else {
            part_start
        };
        let Some(next_idx) = find_subslice(&body[part_start..], delim_bytes) else {
            break;
        };
        let mut part = &body[part_start..part_start + next_idx];
        if let Some(stripped) = part.strip_suffix(b"\r\n") {
            part = stripped;
        } else if let Some(stripped) = part.strip_suffix(b"\n") {
            part = stripped;
        }
        pos = part_start + next_idx;

        let (hdr_bytes, data) = if let Some(h_end) = find_subslice(part, b"\r\n\r\n") {
            (&part[..h_end], &part[h_end + 4..])
        } else if let Some(h_end) = find_subslice(part, b"\n\n") {
            (&part[..h_end], &part[h_end + 2..])
        } else {
            continue;
        };
        let hdr_str = String::from_utf8_lossy(hdr_bytes);
        let mut field_name = None;
        let mut filename = None;
        for line in hdr_str.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-disposition")
            {
                for param in v.split(';').skip(1) {
                    if let Some((pk, pv)) = param.trim().split_once('=') {
                        let pk = pk.trim();
                        let pv = pv.trim().trim_matches('"');
                        if pk.eq_ignore_ascii_case("name") {
                            field_name = Some(pv.to_owned());
                        } else if pk.eq_ignore_ascii_case("filename") {
                            filename = Some(pv.to_owned());
                        }
                    }
                }
            }
        }
        if field_name.as_deref() == Some("file") {
            return Ok(Some((
                filename.unwrap_or_else(|| "attachment".to_owned()),
                data.to_vec(),
            )));
        }
    }
    Ok(None)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn upload_chat_attachment(
    State(state): State<AppState>,
    ext: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let Some((raw_name, bytes)) = parse_multipart_file(&headers, &body)? else {
        return Err(invalid("file", "required"));
    };
    let size = i64::try_from(bytes.len()).map_err(|_| invalid("file", "file too large"))?;
    let head_len = bytes.len().min(512);
    let name = chat_attachment_name(&raw_name);
    let ct = chat_upload_type(&name, size, &bytes[..head_len]).map_err(ApiError::from)?;
    if ct == CHAT_ATTACHMENT_ZIP_TYPE {
        validate_zip(Cursor::new(bytes.as_slice())).map_err(ApiError::from)?;
    }
    let stored = q_chat::chat_attachment_bytes(&state.pool, u.workspace_id, u.id)
        .await
        .map_err(|e| db_err("chat attachment bytes", e))?
        .unwrap_or(0);
    check_chat_attachment_quota(stored, size).map_err(ApiError::from)?;

    let key = chat_attachment_key(u.workspace_id, u.id);
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            Cursor::new(bytes.as_slice()),
            bytes.len() as u64,
            ct,
        )
        .await
        .map_err(|e| db_err("put chat attachment blob", e))?;

    let att = match q_chat::create_chat_attachment(
        &state.pool,
        &CreateChatAttachmentParams {
            workspace_id: u.workspace_id,
            user_id: u.id,
            filename: name,
            content_type: ct.to_owned(),
            size_bytes: size,
            blob_key: key.clone(),
        },
    )
    .await
    {
        Ok(Some(a)) => a,
        Ok(None) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            return Err(db_err("create chat attachment", "no row returned"));
        }
        Err(e) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            return Err(db_err("create chat attachment", e));
        }
    };
    Ok(json_response(
        StatusCode::CREATED,
        &to_chat_attachment(&att),
    ))
}

async fn get_chat_attachment_content(
    State(state): State<AppState>,
    ext: Extensions,
    Path(attachment_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let attachment_id = parse_uuid(&attachment_id, "attachmentId")?;
    let att = q_chat::get_chat_attachment(&state.pool, attachment_id, u.workspace_id, u.id)
        .await
        .map_err(|e| db_err("get chat attachment", e))?
        .ok_or_else(not_found)?;
    let mut obj = match state.blobs.get(ARTIFACT_BUCKET, &att.blob_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(not_found()),
        Err(e) => return Err(db_err("get chat attachment blob", e)),
    };
    let mut buf = Vec::new();
    obj.body
        .read_to_end(&mut buf)
        .await
        .map_err(|e| db_err("read chat attachment blob", e))?;

    let mut resp_headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&att.content_type) {
        resp_headers.insert(header::CONTENT_TYPE, v);
    }
    let clean_name = att.filename.replace('"', "");
    if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"{clean_name}\"")) {
        resp_headers.insert(header::CONTENT_DISPOSITION, v);
    }
    resp_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok((StatusCode::OK, resp_headers, buf).into_response())
}

// ============================================================================
// Followups, Steers, Visual Captures, Tool Approvals, Asides
// ============================================================================

async fn list_chat_followups(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_chat_followups(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let followups: Vec<ChatFollowupDto> = rows.iter().map(to_followup).collect();
    #[derive(Serialize)]
    struct Resp {
        followups: Vec<ChatFollowupDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { followups }))
}

#[derive(Deserialize)]
struct BodyReq {
    body: String,
}

async fn queue_chat_followup(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: BodyReq = parse_json(&body)?;
    let f = state
        .runs
        .queue_chat_followup(u.workspace_id, u.id, id, &req.body)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::CREATED, &to_followup(&f)))
}

async fn delete_chat_followup(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, followup_id)): Path<(String, String)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let followup_id = parse_uuid(&followup_id, "followupId")?;
    state
        .runs
        .delete_chat_followup(u.workspace_id, u.id, id, followup_id)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct SteerChatReq {
    body: String,
    #[serde(default)]
    file_path: MaybeNull<String>,
    #[serde(default)]
    line_number: MaybeNull<i32>,
    #[serde(default)]
    end_line_number: MaybeNull<i32>,
    #[serde(default)]
    hunk_context: MaybeNull<String>,
}

async fn steer_chat(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: SteerChatReq = parse_json(&body)?;
    let has_anchor = matches!(req.file_path, MaybeNull::Value(_))
        || matches!(req.line_number, MaybeNull::Value(_))
        || matches!(req.end_line_number, MaybeNull::Value(_))
        || matches!(req.hunk_context, MaybeNull::Value(_));
    let anchor = has_anchor.then(|| SteerAnchor {
        file_path: match req.file_path {
            MaybeNull::Value(v) => v,
            _ => String::new(),
        },
        line_number: match req.line_number {
            MaybeNull::Value(v) => v,
            _ => 0,
        },
        end_line_number: match req.end_line_number {
            MaybeNull::Value(v) => v,
            _ => 0,
        },
        hunk_context: match req.hunk_context {
            MaybeNull::Value(v) => v,
            _ => String::new(),
        },
    });
    let (steer, _) = state
        .runs
        .steer_chat_anchored(u.workspace_id, u.id, id, &req.body, anchor.as_ref())
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::CREATED, &to_steer(&steer)))
}

async fn list_chat_steers(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_chat_steers(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let steers: Vec<ChatSteerDto> = rows.iter().map(to_steer).collect();
    #[derive(Serialize)]
    struct Resp {
        steers: Vec<ChatSteerDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { steers }))
}

async fn delete_chat_steer(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, steer_id)): Path<(String, String)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let steer_id = parse_uuid(&steer_id, "steerId")?;
    state
        .runs
        .delete_chat_steer(u.workspace_id, u.id, id, steer_id)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_chat_visual_captures(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let chat = own_chat(&state.pool, u, id).await?;
    let atts = query_visual_attachments(&state.pool, chat.id, 40)
        .await
        .map_err(|e| db_err("list chat visual attachments", e))?;
    let libs = query_visual_library_items(&state.pool, chat.id, u.workspace_id, u.id, 40)
        .await
        .map_err(|e| db_err("list chat visual library items", e))?;

    let mut seen = HashSet::with_capacity(atts.len() + libs.len());
    let mut captures = Vec::with_capacity(atts.len() + libs.len());
    for a in atts {
        if !seen.insert(a.id) {
            continue;
        }
        captures.push(ChatVisualCaptureDto {
            id: a.id,
            message_id: a.message_id,
            message_seq: Some(a.message_seq),
            filename: a.filename,
            content_type: a.content_type,
            size_bytes: Some(a.size_bytes),
            url: format!("/api/v1/chat-attachments/{}/content", a.id),
            source: a.source,
            created_at: a.created_at,
        });
    }
    for l in libs {
        if !seen.insert(l.id) {
            continue;
        }
        captures.push(ChatVisualCaptureDto {
            id: l.id,
            message_id: l.message_id,
            message_seq: l.message_seq,
            filename: l.filename,
            content_type: l.content_type,
            size_bytes: Some(l.size_bytes),
            url: format!("/api/v1/library/{}/content", l.id),
            source: l.source,
            created_at: l.created_at,
        });
    }
    captures.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.to_string().cmp(&a.id.to_string()))
    });

    #[derive(Serialize)]
    struct Resp {
        captures: Vec<ChatVisualCaptureDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { captures }))
}

async fn list_chat_tool_approvals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_pending_chat_approvals(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let dir = load_directory(&state.pool, u.workspace_id).await?;
    let approvals: Vec<ApprovalDto> = rows.iter().map(|ap| to_approval(ap, &dir)).collect();
    #[derive(Serialize)]
    struct Resp {
        approvals: Vec<ApprovalDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { approvals }))
}

async fn list_chat_asides(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let rows = state
        .runs
        .list_chat_asides(u.workspace_id, u.id, id)
        .await
        .map_err(ApiError::from)?;
    let mut asides = to_chats(&state, u, &rows).await?;
    // Reuse the bounded, batched preview for the authorized child sessions.
    attach_chat_previews(&state.pool, &mut asides).await?;
    #[derive(Serialize)]
    struct Resp {
        asides: Vec<ChatSessionDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { asides }))
}

#[derive(Deserialize)]
struct StartAsideReq {
    body: String,
    anchor_message_id: Option<Uuid>,
    second_opinion: Option<bool>,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    repository: Option<String>,
}

async fn start_chat_aside(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: StartAsideReq = parse_json(&body)?;
    let input = AsideInput {
        body: req.body,
        anchor_message_id: req.anchor_message_id,
        second_opinion: req.second_opinion.unwrap_or(false),
        harness: req.harness.unwrap_or_default(),
        model: req.model.unwrap_or_default(),
        effort: req.effort.unwrap_or_default(),
        repository: req.repository.unwrap_or_default(),
    };
    let aside = state
        .runs
        .start_chat_aside_with(u.workspace_id, u.id, id, input)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &aside).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

// ============================================================================
// Chat participants
// ============================================================================

#[derive(Deserialize)]
struct AddParticipantReq {
    persona_id: Uuid,
}

async fn add_chat_participant(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: AddParticipantReq = parse_json(&body)?;
    let c = state
        .runs
        .add_chat_participant(u.workspace_id, u.id, id, req.persona_id)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn remove_chat_participant(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, persona_id)): Path<(String, String)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let persona_id = parse_uuid(&persona_id, "personaId")?;
    let c = state
        .runs
        .remove_chat_participant(u.workspace_id, u.id, id, persona_id)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct SetSpeakerReq {
    #[serde(default)]
    persona_id: MaybeNull<Uuid>,
}

async fn set_chat_speaker(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: SetSpeakerReq = parse_json(&body)?;
    let target = match req.persona_id {
        MaybeNull::Value(pid) => Some(pid),
        MaybeNull::Absent | MaybeNull::Null => None,
    };
    let c = state
        .runs
        .set_chat_default_speaker(u.workspace_id, u.id, id, target)
        .await
        .map_err(ApiError::from)?;
    let out = to_chat(&state, u, &c).await?;
    Ok(json_response(StatusCode::OK, &out))
}

// ============================================================================
// Chat search & edit-last
// ============================================================================

#[derive(Deserialize, Default)]
struct SearchChatsQuery {
    #[serde(default)]
    q: String,
}

async fn search_chats(
    State(state): State<AppState>,
    ext: Extensions,
    Query(params): Query<SearchChatsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let q = params.q.trim();
    #[derive(Serialize)]
    struct Resp {
        hits: Vec<ChatSearchHitDto>,
    }
    if q.chars().count() < 2 {
        return Ok(json_response(StatusCode::OK, &Resp { hits: Vec::new() }));
    }
    let rows =
        q_chat::search_chat_messages(&state.pool, q, u.workspace_id, u.id, CHAT_SEARCH_LIMIT)
            .await
            .map_err(|e| db_err("search chat messages", e))?;
    let hits = rows
        .into_iter()
        .map(|r| ChatSearchHitDto {
            message_id: r.id,
            chat_id: r.session_id,
            chat_title: r.chat_title,
            role: r.role,
            archived: r.archived,
            persona_name: r.persona_name,
            snippet: r.snippet,
            created_at: r.created_at,
        })
        .collect();
    Ok(json_response(StatusCode::OK, &Resp { hits }))
}

#[derive(Deserialize)]
struct EditLastReq {
    expected_tail: Option<Vec<(Uuid, String)>>,
    body: String,
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

async fn edit_last_chat_message(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: EditLastReq = parse_json(&body)?;
    let opts = ChatEditOptions {
        expected_tail: req.expected_tail,
        harness: req.harness.unwrap_or_default(),
        model: req.model.unwrap_or_default(),
        effort: req.effort.unwrap_or_default(),
    };
    let msg = state
        .runs
        .edit_last_chat_message(u.workspace_id, u.id, id, &req.body, opts)
        .await
        .map_err(ApiError::from)?;
    let c = own_chat(&state.pool, u, id).await?;
    let chat = to_chat(&state, u, &c).await?;
    let mut msgs = to_messages(&state.pool, u, &[msg]).await?;
    let message = msgs
        .pop()
        .ok_or_else(|| ApiError::internal("edit_last_chat_message", "empty message"))?;

    #[derive(Serialize)]
    struct Resp {
        chat: ChatSessionDto,
        message: ChatMessageDto,
    }
    Ok(json_response(StatusCode::ACCEPTED, &Resp { chat, message }))
}

// ============================================================================
// Runs & Approvals
// ============================================================================

#[derive(Deserialize, Default)]
struct ListRunsQuery {
    state: Option<String>,
    purpose: Option<String>,
    agent: Option<String>,
    include_chat: Option<bool>,
    offset: Option<i32>,
}

async fn list_runs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListRunsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    #[derive(Serialize)]
    struct Resp {
        runs: Vec<RunDto>,
        has_more: bool,
    }

    let offset = q.offset.unwrap_or(0);
    if !(0..=100_000).contains(&offset) {
        return Err(invalid("offset", "must be between 0 and 100000"));
    }

    let states: Vec<String> = match q.state.as_deref() {
        None | Some("live") => LIVE_RUN_STATES.iter().map(|s| (*s).to_owned()).collect(),
        Some("all") => ALL_RUN_STATES.iter().map(|s| (*s).to_owned()).collect(),
        Some(st) => {
            if !ALL_RUN_STATES.contains(&st) {
                return Err(invalid("state", "unknown run state"));
            }
            vec![st.to_owned()]
        }
    };

    if let Some(p) = q.purpose.as_deref()
        && !VALID_RUN_PURPOSES.contains(&p)
    {
        return Err(invalid("purpose", "must be ticket, planning or chat"));
    }

    let mut agent_id = None;
    if let Some(handle) = q.agent.as_deref()
        && !handle.is_empty()
    {
        match agent_store::get_agent_by_handle(&state.pool, u.workspace_id, handle)
            .await
            .map_err(|e| db_err("get agent by handle", e))?
        {
            Some(a) => agent_id = Some(a.id),
            None => {
                return Ok(json_response(
                    StatusCode::OK,
                    &Resp {
                        runs: Vec::new(),
                        has_more: false,
                    },
                ));
            }
        }
    }

    let is_live_filter = matches!(q.state.as_deref(), None | Some("live"));
    let include_chat = q.include_chat.unwrap_or(false)
        || matches!(q.purpose.as_deref(), Some("chat" | "space_coordinator"));

    let mut rows = q_runs::list_runs(
        &state.pool,
        &ListRunsParams {
            workspace_id: u.workspace_id,
            states,
            agent_id,
            purpose: q.purpose,
            hide_chat: !include_chat,
            exclude_idle_chat: include_chat && is_live_filter,
            skip: offset,
        },
    )
    .await
    .map_err(|e| db_err("list runs", e))?;

    let has_more = rows.len() > 50;
    if has_more {
        rows.truncate(50);
    }
    let runs = to_runs(&state.pool, u.workspace_id, &rows).await?;
    Ok(json_response(StatusCode::OK, &Resp { runs, has_more }))
}

#[derive(Deserialize, Default)]
struct GetRunQuery {
    after: Option<i64>,
}

async fn get_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<GetRunQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let r = readable_run(&state.pool, u, id).await?;
    let run = to_run(&state.pool, &r).await?;

    let turn_rows = q_runs::list_turns(&state.pool, r.id)
        .await
        .map_err(|e| db_err("list turns", e))?;
    let turns: Vec<RunTurnDto> = turn_rows
        .into_iter()
        .map(|t| {
            let usage = t
                .usage
                .as_object()
                .filter(|m| !m.is_empty())
                .map(|_| t.usage.clone());
            RunTurnDto {
                seq: t.seq,
                trigger: t.trigger,
                input_message: t.input_message,
                started_at: t.started_at,
                ended_at: t.ended_at,
                status: t.status,
                process_started_at: t.process_started_at,
                has_log: t.log_key.is_some(),
                usage,
                exit_code: t.exit_code,
            }
        })
        .collect();

    let dir = load_directory(&state.pool, u.workspace_id).await?;
    let ap_rows = q_runs::list_approvals_for_run(&state.pool, r.id)
        .await
        .map_err(|e| db_err("list approvals for run", e))?;
    let approvals: Vec<ApprovalDto> = ap_rows.iter().map(|ap| to_approval(ap, &dir)).collect();

    let events = load_run_events(&state.pool, r.id, q.after, None).await?;

    let job_rows = q_subagents::list_subagent_jobs_for_run(&state.pool, r.id)
        .await
        .map_err(|e| db_err("list subagent jobs for run", e))?;
    let subagent_jobs: Vec<SubagentJobDto> = job_rows
        .into_iter()
        .map(|j| SubagentJobDto {
            id: j.id,
            batch_id: j.batch_id,
            agent_type: j.agent_type,
            role: j.role,
            reason: j.reason,
            requested_tier: j.requested_tier,
            tier: j.tier,
            model: j.model,
            effort: j.effort,
            status: j.status,
            prompt: j.prompt,
            result_text: j.result_text,
            error: j.error,
            input_tokens: j.input_tokens,
            output_tokens: j.output_tokens,
            cached_tokens: j.cached_tokens,
            cost_usd: j.cost_usd,
            tool_calls: j.tool_calls,
            created_at: j.created_at,
            started_at: j.started_at,
            completed_at: j.completed_at,
        })
        .collect();

    #[derive(Serialize)]
    struct Resp {
        run: RunDto,
        turns: Vec<RunTurnDto>,
        approvals: Vec<ApprovalDto>,
        events: Vec<RunEventDto>,
        subagent_jobs: Vec<SubagentJobDto>,
    }
    Ok(json_response(
        StatusCode::OK,
        &Resp {
            run,
            turns,
            approvals,
            events,
            subagent_jobs,
        },
    ))
}

#[derive(Deserialize, Default)]
struct RunEventsQuery {
    after: Option<i64>,
    since: Option<DateTime<Utc>>,
}

async fn list_run_events(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<RunEventsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let r = readable_run(&state.pool, u, id).await?;
    let events = load_run_events(&state.pool, r.id, q.after, q.since).await?;
    #[derive(Serialize)]
    struct Resp {
        events: Vec<RunEventDto>,
    }
    Ok(json_response(StatusCode::OK, &Resp { events }))
}

async fn control_run(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, action)): Path<(String, String)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let existing = readable_run(&state.pool, u, id).await?;
    let r = if is_chat_purpose(&existing.purpose) && action == "cancel" {
        let session = q_chat::chat_session_for_run(&state.pool, Some(existing.id))
            .await
            .map_err(|e| db_err("chat session for run", e))?
            .ok_or_else(not_found)?;
        let _ = state
            .runs
            .cancel_chat(u.workspace_id, u.id, session.id)
            .await
            .map_err(ApiError::from)?;
        q_runs::get_run(&state.pool, existing.id, u.workspace_id)
            .await
            .map_err(|e| db_err("get run after cancel", e))?
            .ok_or_else(not_found)?
    } else {
        state
            .runs
            .set_run_control(u.workspace_id, u.id, id, &action)
            .await
            .map_err(ApiError::from)?
    };
    let out = to_run(&state.pool, &r).await?;
    Ok(json_response(StatusCode::OK, &out))
}

async fn get_turn_log(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, seq)): Path<(String, i32)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let run = readable_run(&state.pool, u, id).await?;
    let turns = q_runs::list_turns(&state.pool, run.id)
        .await
        .map_err(|e| db_err("list turns", e))?;
    for t in turns {
        if t.seq != seq {
            continue;
        }
        let Some(log_key) = t.log_key else {
            continue;
        };
        let mut obj = match state.blobs.get(RUN_LOGS_BUCKET, &log_key).await {
            Ok(o) => o,
            Err(BlobError::NotFound) => return Err(not_found()),
            Err(e) => return Err(db_err("get turn log blob", e)),
        };
        let mut buf = Vec::new();
        obj.body
            .read_to_end(&mut buf)
            .await
            .map_err(|e| db_err("read turn log blob", e))?;

        let short = &run.id.to_string()[..8];
        let name = format!("run-{short}-turn-{}.jsonl", t.seq);
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
        );
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            resp_headers.insert(header::CONTENT_DISPOSITION, v);
        }
        resp_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        return Ok((StatusCode::OK, resp_headers, buf).into_response());
    }
    Err(not_found())
}

#[derive(Deserialize, Default)]
struct DecideApprovalReq {
    note: Option<String>,
    /// Approve this tool call for the rest of the chat on host.
    #[serde(default)]
    allow_in_chat: bool,
    /// Approve this host tool call and every other one waiting in the
    /// chat (not `sudo`), and stop asking in this chat (`yolo`).
    #[serde(default)]
    allow_all_in_chat: bool,
}

async fn decide_approval(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, decision)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    if decision != "approve" && decision != "deny" {
        return Err(invalid("decision", "must be approve or deny"));
    }
    let req: DecideApprovalReq = parse_optional_json(&body)?;
    let note = req.note.as_deref().unwrap_or("");
    let ap = if req.allow_all_in_chat {
        if decision != "approve" {
            return Err(invalid(
                "allow_all_in_chat",
                "only an approval can allow all",
            ));
        }
        state
            .runs
            .decide_allow_all(u.workspace_id, u.id, id, note)
            .await
            .map_err(ApiError::from)?
    } else {
        state
            .runs
            .decide(
                u.workspace_id,
                u.id,
                id,
                decision == "approve",
                note,
                req.allow_in_chat,
            )
            .await
            .map_err(ApiError::from)?
    };
    if let Some(chat_id) = ap.chat_id
        && let Ok(mut conn) = state.pool.acquire().await
        && let Err(err) = sync_coordinator_child_state(&mut conn, chat_id).await
    {
        tracing::warn!(chat = %chat_id, err = %err, "sync coordinator child state after approval");
    }
    let dir = load_directory(&state.pool, u.workspace_id).await?;
    let out = to_approval(&ap, &dir);
    Ok(json_response(StatusCode::OK, &out))
}

// ============================================================================
// Costs
// ============================================================================

#[derive(Deserialize, Default)]
struct CostsQuery {
    #[serde(default)]
    include_runs: bool,
    from: Option<String>,
    to: Option<String>,
    chat: Option<String>,
}

struct CostAcc {
    key: String,
    label: String,
    detail: String,
    cost: i64,
    tokens: i64,
    runs: HashSet<Uuid>,
    unpriced: HashSet<Uuid>,
}

impl CostAcc {
    fn new(key: String, label: String, detail: String) -> Self {
        Self {
            key,
            label,
            detail,
            cost: 0,
            tokens: 0,
            runs: HashSet::new(),
            unpriced: HashSet::new(),
        }
    }

    fn add(&mut self, run: Uuid, r: &CostUnitRow) {
        self.cost += r.cost_micros;
        self.tokens += r.tokens;
        self.runs.insert(run);
        if r.unpriced {
            self.unpriced.insert(run);
        }
    }

    fn into_slice(self) -> CostSliceDto {
        CostSliceDto {
            key: self.key,
            label: self.label,
            detail: (!self.detail.is_empty()).then_some(self.detail),
            runs: self.runs.len(),
            tokens: self.tokens,
            cost_micros: self.cost,
            unpriced_runs: self.unpriced.len(),
        }
    }
}

#[derive(Default)]
struct CostGroup(HashMap<String, CostAcc>);

impl CostGroup {
    fn add(&mut self, key: String, label: String, detail: String, run: Uuid, r: &CostUnitRow) {
        self.0
            .entry(key.clone())
            .or_insert_with(|| CostAcc::new(key, label, detail))
            .add(run, r);
    }

    fn into_slices(self) -> Vec<CostSliceDto> {
        let mut out: Vec<CostSliceDto> = self.0.into_values().map(CostAcc::into_slice).collect();
        out.sort_by(|a, b| {
            b.cost_micros
                .cmp(&a.cost_micros)
                .then_with(|| a.key.cmp(&b.key))
        });
        out
    }
}

#[test]
fn cost_breakdown_counts_a_partly_priced_run_once() {
    let id = Uuid::nil();
    let mut group = CostGroup::default();
    for unpriced in [true, false, true] {
        let unit = CostUnitRow {
            run_id: Some(id),
            day: NaiveDate::default(),
            harness: String::new(),
            model: String::new(),
            cost_micros: if unpriced { 0 } else { 750 },
            tokens: 75,
            agent_id: id,
            purpose: "chat".into(),
            unpriced,
        };
        group.add(id.to_string(), "Reviewer".into(), "Chat".into(), id, &unit);
    }
    let rows = group.into_slices();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        (row.runs, row.unpriced_runs, row.tokens, row.cost_micros),
        (1, 1, 225, 750)
    );
}

#[derive(Default)]
struct CostDayAcc {
    cost: i64,
    runs: HashSet<Uuid>,
    agents: HashMap<String, i64>,
    models: HashMap<String, i64>,
}

fn cost_parts(m: HashMap<String, i64>) -> Vec<CostPartDto> {
    let mut out: Vec<CostPartDto> = m
        .into_iter()
        .map(|(key, cost_micros)| CostPartDto { key, cost_micros })
        .collect();
    out.sort_by(|a, b| {
        b.cost_micros
            .cmp(&a.cost_micros)
            .then_with(|| a.key.cmp(&b.key))
    });
    out
}

fn cost_purpose_label(purpose: &str) -> &str {
    match purpose {
        "ticket" => "Ticket work",
        "planning" => "Planning",
        "chat" => "Chat",
        "space_coordinator" => "Space Coordinator",
        "research" => "Research",
        "workflow" => "Workflows",
        "learning" => "Learning",
        other => other,
    }
}

async fn get_costs(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<CostsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let ws = u.workspace_id;

    if q.from.is_some() != q.to.is_some() {
        return Err(invalid("from", "give both from and to, or neither"));
    }

    if q.include_runs && q.from.is_none() {
        return Err(invalid(
            "from",
            "a run breakdown requires a bounded date range",
        ));
    }
    let mut from_day = None;
    let mut to_day = None;
    let mut days = Vec::new();
    if let (Some(f_str), Some(t_str)) = (&q.from, &q.to) {
        let from = NaiveDate::parse_from_str(f_str, "%Y-%m-%d")
            .map_err(|_| invalid("from", "must be YYYY-MM-DD"))?;
        let to = NaiveDate::parse_from_str(t_str, "%Y-%m-%d")
            .map_err(|_| invalid("to", "must be YYYY-MM-DD"))?;
        if to < from {
            return Err(invalid("to", "must not be before from"));
        }
        let span = (to - from).num_days();
        if span >= COST_MAX_DAYS {
            return Err(invalid("from", "the range is at most 366 days"));
        }
        from_day = Some(from);
        to_day = Some(to);
        let mut d = from;
        while d <= to {
            days.push(d);
            let Some(next) = d.succ_opt() else {
                break;
            };
            d = next;
        }
    }

    let chat_id = if let Some(chat_raw) = &q.chat {
        let cid = parse_uuid(chat_raw, "chat")?;
        let c = own_chat(&state.pool, u, cid).await?;
        Some(c.id)
    } else {
        None
    };

    let rows = query_cost_units(&state.pool, ws, chat_id, from_day, to_day)
        .await
        .map_err(|e| db_err("cost units", e))?;
    let agent_list = agent_store::list_all_agents(&state.pool, ws)
        .await
        .map_err(|e| db_err("list all agents", e))?;
    let agents: HashMap<Uuid, agent_store::Agent> =
        agent_list.into_iter().map(|a| (a.id, a)).collect();

    let mut total = CostAcc::new("total".to_owned(), "Total".to_owned(), String::new());
    let mut by_agent = CostGroup::default();
    let mut by_model = CostGroup::default();
    let mut by_purpose = CostGroup::default();
    let mut by_run = q.include_runs.then(CostGroup::default);
    let mut by_day: HashMap<NaiveDate, CostDayAcc> = HashMap::new();

    for r in &rows {
        let Some(run) = r.run_id else {
            continue;
        };
        total.add(run, r);
        let (a_handle, a_name) = agents
            .get(&r.agent_id)
            .map(|a| (a.handle.clone(), a.name.clone()))
            .unwrap_or_default();
        if let Some(group) = &mut by_run {
            group.add(
                run.to_string(),
                a_name.clone(),
                cost_purpose_label(&r.purpose).to_owned(),
                run,
                r,
            );
        }
        by_agent.add(a_handle.clone(), a_name, String::new(), run, r);
        let model_key = format!("{}/{}", r.harness, r.model);
        by_model.add(
            model_key.clone(),
            r.model.clone(),
            r.harness.clone(),
            run,
            r,
        );
        by_purpose.add(
            r.purpose.clone(),
            cost_purpose_label(&r.purpose).to_owned(),
            String::new(),
            run,
            r,
        );

        let d = by_day.entry(r.day).or_default();
        d.cost += r.cost_micros;
        d.runs.insert(run);
        *d.agents.entry(a_handle).or_default() += r.cost_micros;
        *d.models.entry(model_key).or_default() += r.cost_micros;
    }

    let unpriced_runs = total.unpriced.len();
    let total_slice = total.into_slice();
    let day_dtos: Vec<CostDayDto> = days
        .into_iter()
        .map(|day| {
            if let Some(d) = by_day.remove(&day) {
                CostDayDto {
                    date: day.format("%Y-%m-%d").to_string(),
                    runs: d.runs.len(),
                    cost_micros: d.cost,
                    agents: cost_parts(d.agents),
                    models: cost_parts(d.models),
                }
            } else {
                CostDayDto {
                    date: day.format("%Y-%m-%d").to_string(),
                    runs: 0,
                    cost_micros: 0,
                    agents: Vec::new(),
                    models: Vec::new(),
                }
            }
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &CostsResponseDto {
            from: q.from,
            to: q.to,
            total: total_slice,
            unpriced_runs,
            days: day_dtos,
            agents: by_agent.into_slices(),
            models: by_model.into_slices(),
            purposes: by_purpose.into_slices(),
            runs: by_run.map(CostGroup::into_slices),
        },
    ))
}

#[cfg(test)]
mod approval_wire_tests {
    use super::*;

    const OPENAPI: &str = include_str!("../../../../../api/openapi.yaml");

    fn schemas() -> serde_yaml::Mapping {
        let spec: serde_yaml::Value = serde_yaml::from_str(OPENAPI).unwrap();
        spec["components"]["schemas"].as_mapping().unwrap().clone()
    }

    fn resolve<'a>(
        all: &'a serde_yaml::Mapping,
        s: &'a serde_yaml::Value,
    ) -> &'a serde_yaml::Value {
        match s.get("$ref").and_then(serde_yaml::Value::as_str) {
            Some(r) => &all[r.rsplit('/').next().unwrap()],
            None => s,
        }
    }

    /// What the generated Swift decoder needs: every required field present
    /// and non-null (unless nullable), no null for a non-nullable optional
    /// field, string enums within their values. Nested `$ref` objects too.
    fn conforms(all: &serde_yaml::Mapping, schema: &serde_yaml::Value, v: &Value, at: &str) {
        let schema = resolve(all, schema);
        let nullable = schema.get("nullable").and_then(serde_yaml::Value::as_bool) == Some(true);
        if v.is_null() {
            assert!(nullable, "{at} is null but the spec doesn't allow null");
            return;
        }
        if let Some(values) = schema.get("enum").and_then(serde_yaml::Value::as_sequence) {
            let s = v.as_str().unwrap_or_default();
            assert!(
                values.iter().any(|e| e.as_str() == Some(s)),
                "{at}: {s:?} is not in the enum"
            );
        }
        if let (Some(items), Some(arr)) = (schema.get("items"), v.as_array()) {
            for (i, item) in arr.iter().enumerate() {
                conforms(all, items, item, &format!("{at}[{i}]"));
            }
            return;
        }
        let Some(props) = schema
            .get("properties")
            .and_then(serde_yaml::Value::as_mapping)
        else {
            return;
        };
        let obj = v
            .as_object()
            .unwrap_or_else(|| panic!("{at} is not an object"));
        for req in schema
            .get("required")
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten()
        {
            let key = req.as_str().unwrap();
            assert!(obj.contains_key(key), "{at}.{key} is required but missing");
        }
        for (key, val) in obj {
            let prop = props
                .get(key.as_str())
                .unwrap_or_else(|| panic!("{at}.{key} isn't in the spec"));
            conforms(all, prop, val, &format!("{at}.{key}"));
        }
    }

    fn chat_approval(summary: &str, detail: Value, state: &str) -> ApprovalRequest {
        ApprovalRequest {
            id: Uuid::nil(),
            workspace_id: Uuid::nil(),
            run_id: Uuid::nil(),
            agent_id: Uuid::nil(),
            scope: "tests:run".into(),
            action_summary: summary.into(),
            action_detail: detail,
            risk_summary: "Harness tool requested this exact input".into(),
            state: state.into(),
            decided_by_user_id: None,
            decided_at: None,
            decision_note: String::new(),
            executed_at: None,
            result: None,
            created_at: Utc::now(),
            chat_id: Some(Uuid::nil()),
            risk_flags: Vec::new(),
            explanation: String::new(),
            explanation_model: String::new(),
            explanation_state: "none".into(),
            explanation_claimed_at: None,
            classifier_verdict: String::new(),
            classifier_reason: String::new(),
            classifier_model: String::new(),
        }
    }

    /// A live host approval must decode as `ChatToolApprovalList` in the
    /// apps: a `"ticket_key": null` here once made every chat's tool
    /// approval list fail to decode, so no card ever showed.
    #[test]
    fn chat_tool_approvals_match_the_spec() {
        let all = schemas();
        let dir = ActorDirectory {
            users: HashMap::new(),
            agents: HashMap::new(),
        };
        let explained = ApprovalRequest {
            risk_flags: vec!["deletes_files".into(), "outside_project".into()],
            explanation: "Deletes Homebrew's download cache.".into(),
            explanation_model: "claude-haiku-5-5".into(),
            explanation_state: "ready".into(),
            classifier_verdict: "escalate".into(),
            classifier_reason: "Deletes files outside the project directory".into(),
            classifier_model: "claude-haiku-5-5".into(),
            ..chat_approval(
                "Run on your Mac: rm -rf ~/Library/Caches/Homebrew",
                serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf ~/Library/Caches/Homebrew", "description": "Free up disk space"}}),
                "pending",
            )
        };
        let cases = [
            ApprovalRequest {
                risk_flags: vec!["reads_only".into()],
                explanation_state: "pending".into(),
                ..chat_approval(
                    "Run on your Mac: which brew && brew list --cask firefox || true",
                    serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "which brew && brew list --cask firefox || true"}}),
                    "pending",
                )
            },
            explained,
            chat_approval(
                "Install on your Mac: brew install jq",
                serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "brew install jq"}}),
                "approved",
            ),
            chat_approval("Push main", serde_json::json!({}), "denied"),
        ];
        let explained = to_approval(&cases[1], &dir);
        assert_eq!(explained.agent_note.as_deref(), Some("Free up disk space"));
        assert_eq!(
            explained.explanation_model.as_deref(),
            Some("claude-haiku-5-5")
        );
        assert_eq!(explained.classifier_verdict.as_deref(), Some("escalate"));
        assert_eq!(
            explained.classifier_reason.as_deref(),
            Some("Deletes files outside the project directory")
        );
        assert_eq!(
            explained.classifier_model.as_deref(),
            Some("claude-haiku-5-5")
        );
        assert_eq!(to_approval(&cases[0], &dir).explanation, None);
        let approvals: Vec<ApprovalDto> = cases.iter().map(|ap| to_approval(ap, &dir)).collect();
        let body = serde_json::json!({ "approvals": approvals });
        conforms(
            &all,
            &all["ChatToolApprovalList"],
            &body,
            "ChatToolApprovalList",
        );
    }

    #[test]
    #[should_panic(expected = "doesn't allow null")]
    fn conformance_check_rejects_null_in_a_required_string() {
        let all = schemas();
        let mut ap = serde_json::to_value(to_approval(
            &chat_approval("Push main", serde_json::json!({}), "pending"),
            &ActorDirectory {
                users: HashMap::new(),
                agents: HashMap::new(),
            },
        ))
        .unwrap();
        ap["scope"] = Value::Null;
        conforms(&all, &all["Approval"], &ap, "Approval");
    }
}
