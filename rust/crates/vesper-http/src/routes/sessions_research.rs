//! Chat Dev Sessions (Step Into Run), Chat Research Jobs, and Space Coordinator
//! Threads/Budget routes.
//!
//! Ported from `server/internal/httpapi/{chat_dev_session,research,coordinator}.go`.

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sqlx::{PgExecutor, PgPool};
use uuid::Uuid;
use vesper_core::auth::UserEmails;
use vesper_core::error::AppError;
use vesper_db::identity::User;
use vesper_harness::gocompat::null_default;
use vesper_proto::error::ErrorCode;
use vesper_runner::agents::store as agent_store;
use vesper_runner::personas::store::Persona;
use vesper_runner::runs::chat_compact::effective_chat_auto_rollover_with_workspace;
use vesper_runner::runs::chat_dev_session::{
    DevSessionView, HandBackInput, parse_dev_session_edited_files,
};
use vesper_runner::runs::coordinator::BudgetDecisionInput;
use vesper_runner::runs::research::{ResearchInput, ResearchQuestion};
use vesper_runner::store::chat as q_chat;
use vesper_runner::store::chat_spaces as q_spaces;
use vesper_runner::store::coordinator as q_coord;
use vesper_runner::store::models::{
    ChatRepository as StoreChatRepository, ChatSession, ResearchJob,
};
use vesper_runner::store::research as q_research;
use vesper_runner::store::runner as q_runner;
use vesper_runner::store::scheduled_tasks as q_sched;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chats/{id}/dev-session"),
    ("DELETE", "/chats/{id}/dev-session"),
    ("POST", "/chats/{id}/dev-session/attach"),
    ("POST", "/chats/{id}/dev-session/hand-back"),
    ("GET", "/chats/{id}/research"),
    ("POST", "/chats/{id}/research"),
    ("POST", "/chats/{id}/research/{jobId}/{action}"),
    ("GET", "/chat-spaces/{spaceId}/coordinator/threads"),
    (
        "POST",
        "/chat-spaces/{spaceId}/coordinator/threads/{chatId}/budget",
    ),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/chats/{id}/dev-session",
            get(get_chat_dev_session).delete(detach_chat_dev_session),
        )
        .route(
            "/api/v1/chats/{id}/dev-session/attach",
            post(attach_chat_dev_session),
        )
        .route(
            "/api/v1/chats/{id}/dev-session/hand-back",
            post(hand_back_chat_dev_session),
        )
        .route(
            "/api/v1/chats/{id}/research",
            get(list_chat_research).post(start_chat_research),
        )
        .route(
            "/api/v1/chats/{id}/research/{jobId}/{action}",
            post(control_chat_research),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/coordinator/threads",
            get(list_chat_space_coordinator_threads),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/coordinator/threads/{chatId}/budget",
            post(decide_space_thread_budget),
        )
}

// ============================================================================
// Shared parsing & error helpers
// ============================================================================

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

async fn own_chat(pool: &PgPool, user: &User, id: Uuid) -> Result<ChatSession, ApiError> {
    let chat = q_chat::get_chat_session(pool, id, user.workspace_id)
        .await
        .map_err(|e| db_err("get chat session", e))?;
    match chat {
        Some(c) if c.created_by == user.id => Ok(c),
        _ => Err(not_found()),
    }
}

// ============================================================================
// 1. Chat Dev Sessions (Step Into Run)
// ============================================================================

#[derive(Debug, Serialize)]
struct ChatDevSessionEditedFileDto {
    path: String,
    additions: i64,
    deletions: i64,
    status: String,
}

#[derive(Debug, Serialize)]
struct ChatDevSessionDto {
    chat_id: Uuid,
    run_id: Option<Uuid>,
    available: bool,
    state: String,
    action: Option<String>,
    port: Option<i32>,
    repo_url: String,
    repo_dir: String,
    branch: String,
    base_sha: String,
    checkpoint_seq: i32,
    edited_files: Vec<ChatDevSessionEditedFileDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_handoff_at: Option<DateTime<Utc>>,
    step: Option<String>,
    error: Option<String>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, Default)]
struct ChatDevSessionAttachRequest {
    #[serde(default)]
    repository: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct ChatDevSessionHandBackRequest {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    revert: Option<bool>,
    #[serde(default)]
    run_gates: Option<bool>,
}

fn to_chat_dev_session(v: DevSessionView) -> ChatDevSessionDto {
    let s = v.session;
    let edited_files = parse_dev_session_edited_files(&s.edited_files)
        .into_iter()
        .map(|f| ChatDevSessionEditedFileDto {
            path: f.path,
            additions: f.additions,
            deletions: f.deletions,
            status: f.status,
        })
        .collect();
    let action = s.action.filter(|a| !a.is_empty());
    ChatDevSessionDto {
        chat_id: s.chat_id,
        run_id: s.run_id,
        available: v.available,
        state: s.state,
        action,
        port: s.port,
        repo_url: s.repo_url,
        repo_dir: s.repo_dir,
        branch: s.branch,
        base_sha: s.base_sha,
        checkpoint_seq: s.checkpoint_seq,
        edited_files,
        last_handoff_at: s.last_handoff_at,
        step: s.step,
        error: s.error,
        updated_at: s.updated_at,
    }
}

async fn get_chat_dev_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let view = state
        .runs
        .get_chat_dev_session(u.workspace_id, u.id, chat_id)
        .await?;
    Ok(json_response(StatusCode::OK, &to_chat_dev_session(view)))
}

async fn attach_chat_dev_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: ChatDevSessionAttachRequest = parse_optional_json(&body)?;
    let repo_url = req.repository.unwrap_or_default();
    let view = state
        .runs
        .attach_chat_dev_session(u.workspace_id, u.id, chat_id, &repo_url)
        .await?;
    Ok(json_response(StatusCode::OK, &to_chat_dev_session(view)))
}

async fn hand_back_chat_dev_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: ChatDevSessionHandBackRequest = parse_optional_json(&body)?;
    let input = HandBackInput {
        message: req.message.unwrap_or_default(),
        revert: req.revert.unwrap_or(false),
        run_gates: req.run_gates.unwrap_or(false),
    };
    let view = state
        .runs
        .hand_back_chat_dev_session(u.workspace_id, u.id, chat_id, input)
        .await?;
    Ok(json_response(StatusCode::OK, &to_chat_dev_session(view)))
}

async fn detach_chat_dev_session(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let view = state
        .runs
        .detach_chat_dev_session(u.workspace_id, u.id, chat_id)
        .await?;
    Ok(json_response(StatusCode::OK, &to_chat_dev_session(view)))
}

// ============================================================================
// 2. Chat Research Jobs
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ResearchKeyFindingDto {
    #[serde(default, deserialize_with = "null_default")]
    text: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    sources: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ResearchDisagreementDto {
    #[serde(default, deserialize_with = "null_default")]
    topic: String,
    #[serde(default, deserialize_with = "null_default")]
    detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ResearchNumberedSourceDto {
    #[serde(default, deserialize_with = "null_default")]
    n: i64,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
}

/// Wire shape of `ResearchReport` matching OpenAPI (where `disagreements` is
/// required and always serialized as `[]` when empty).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ResearchReportDto {
    #[serde(default, deserialize_with = "null_default")]
    bottom_line: String,
    #[serde(default, deserialize_with = "null_default")]
    key_findings: Vec<ResearchKeyFindingDto>,
    #[serde(default, deserialize_with = "null_default")]
    disagreements: Vec<ResearchDisagreementDto>,
    #[serde(default, deserialize_with = "null_default")]
    sources: Vec<ResearchNumberedSourceDto>,
    #[serde(default, deserialize_with = "null_default")]
    body_md: String,
}

#[derive(Debug, Serialize)]
struct ResearchTaskDto {
    label: String,
    question: String,
    state: &'static str,
    sources_read: i32,
    findings: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    reading: Option<String>,
}

#[derive(Debug, Serialize)]
struct ResearchJobDto {
    id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<Uuid>,
    title: String,
    state: String,
    max_sources: i32,
    max_minutes: i32,
    report_length: String,
    report_tone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_cost_usd: Option<f32>,
    sources_read: i32,
    spent_usd: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    tasks: Vec<ResearchTaskDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<ResearchReportDto>,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
struct ResearchJobsDto {
    jobs: Vec<ResearchJobDto>,
}

#[derive(Debug, Deserialize)]
struct ResearchQuestionIn {
    #[serde(default, deserialize_with = "null_default")]
    label: String,
    #[serde(default, deserialize_with = "null_default")]
    question: String,
}

#[derive(Debug, Deserialize)]
struct ResearchStartIn {
    #[serde(default)]
    message_id: Uuid,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default, deserialize_with = "null_default")]
    questions: Vec<ResearchQuestionIn>,
    #[serde(default)]
    max_sources: i64,
    #[serde(default)]
    max_minutes: i64,
    #[serde(default)]
    max_cost_usd: Option<f64>,
    #[serde(default)]
    report_length: Option<String>,
    #[serde(default)]
    report_tone: Option<String>,
}

fn research_task_state(run_state: &str) -> &'static str {
    match run_state {
        "queued" | "starting" => "queued",
        "completed" => "done",
        "failed" => "failed",
        "cancelled" => "stopped",
        _ => "running",
    }
}

fn decode_research_report(
    raw: Option<serde_json::Value>,
) -> Result<Option<ResearchReportDto>, ApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let report: ResearchReportDto =
        serde_json::from_value(val).map_err(|e| ApiError::internal("decode research report", e))?;
    Ok(Some(report))
}

async fn query_list_research_jobs<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<ResearchJob>> {
    sqlx::query_as(
        r#"SELECT id, workspace_id, chat_id, user_id, message_id, title, state,
                  max_sources, max_minutes, max_cost_micros, stop_reason, error,
                  report_artifact_id, report, created_at, finished_at, kind,
                  report_length, report_tone
           FROM research_jobs
           WHERE chat_id = $1 AND kind = 'chat'
           ORDER BY created_at"#,
    )
    .bind(chat_id)
    .fetch_all(db)
    .await
}

async fn to_research_job(pool: &PgPool, j: ResearchJob) -> Result<ResearchJobDto, ApiError> {
    let task_rows = q_research::list_research_tasks(pool, j.id)
        .await
        .map_err(|e| db_err("list research tasks", e))?;
    let mut tasks = Vec::with_capacity(task_rows.len());
    let mut sources_read: i32 = 0;
    let mut spent: i64 = 0;
    for t in task_rows {
        let findings = t.findings.as_array().map_or(0, Vec::len);
        sources_read += t.sources_read;
        spent += t.cost_usd_micros;
        tasks.push(ResearchTaskDto {
            label: t.label,
            question: t.question,
            state: research_task_state(&t.run_state),
            sources_read: t.sources_read,
            findings,
            reading: (!t.reading.is_empty()).then_some(t.reading),
        });
    }
    let report = decode_research_report(j.report)?;
    Ok(ResearchJobDto {
        id: j.id,
        message_id: j.message_id,
        title: j.title,
        state: j.state,
        max_sources: j.max_sources,
        max_minutes: j.max_minutes,
        report_length: j.report_length,
        report_tone: j.report_tone,
        max_cost_usd: j.max_cost_micros.map(|m| (m as f32) / 1e6),
        sources_read,
        spent_usd: (spent as f32) / 1e6,
        stop_reason: (!j.stop_reason.is_empty()).then_some(j.stop_reason),
        error: (!j.error.is_empty()).then_some(j.error),
        tasks,
        artifact_id: j.report_artifact_id,
        report,
        created_at: j.created_at,
        finished_at: j.finished_at,
    })
}

async fn list_chat_research(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let chat = own_chat(&state.pool, u, chat_id).await?;
    let rows = query_list_research_jobs(&state.pool, chat.id)
        .await
        .map_err(|e| db_err("list research jobs", e))?;
    let mut jobs = Vec::with_capacity(rows.len());
    for r in rows {
        jobs.push(to_research_job(&state.pool, r).await?);
    }
    Ok(json_response(StatusCode::OK, &ResearchJobsDto { jobs }))
}

async fn start_chat_research(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: ResearchStartIn = parse_json(&body)?;
    let input = ResearchInput {
        message_id: req.message_id,
        title: req.title,
        questions: req
            .questions
            .into_iter()
            .map(|q| ResearchQuestion {
                label: q.label,
                question: q.question,
            })
            .collect(),
        max_sources: req.max_sources,
        max_minutes: req.max_minutes,
        max_cost_usd: req.max_cost_usd,
        length: req.report_length.unwrap_or_default(),
        tone: req.report_tone.unwrap_or_default(),
    };
    let job = state
        .runs
        .start_research(u.workspace_id, u.id, chat_id, input)
        .await?;
    let out = to_research_job(&state.pool, job).await?;
    Ok(json_response(StatusCode::CREATED, &out))
}

async fn control_chat_research(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, job_id, action)): Path<(String, String, String)>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let job_id = parse_uuid(&job_id, "jobId")?;
    let job = match action.as_str() {
        "finish" => {
            state
                .runs
                .finish_research(u.workspace_id, u.id, chat_id, job_id)
                .await?
        }
        "stop" => {
            state
                .runs
                .stop_research(u.workspace_id, u.id, chat_id, job_id)
                .await?
        }
        _ => {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "must be stop or finish",
                "action",
            ));
        }
    };
    let out = to_research_job(&state.pool, job).await?;
    Ok(json_response(StatusCode::OK, &out))
}

// ============================================================================
// 3. Space Coordinator Threads & Budget
// ============================================================================

#[derive(Debug, Deserialize, Default)]
struct ListCoordinatorThreadsQuery {
    #[serde(default)]
    states: Option<String>,
    #[serde(default)]
    limit: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct SpaceThreadBudgetDecisionIn {
    #[serde(default, deserialize_with = "null_default")]
    action: String,
    #[serde(default)]
    add_tokens: Option<i64>,
    #[serde(default)]
    uncap: Option<bool>,
    #[serde(default)]
    resolve: Option<bool>,
    #[serde(default)]
    message: Option<String>,
}

fn parse_states_param(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw else {
        return Vec::new();
    };
    s.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

async fn list_chat_space_coordinator_threads(
    State(state): State<AppState>,
    ext: Extensions,
    Path(space_id): Path<String>,
    Query(q): Query<ListCoordinatorThreadsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let space_id = parse_uuid(&space_id, "spaceId")?;
    let states = parse_states_param(q.states.as_deref());
    let res = state
        .runs
        .list_space_threads(
            u.workspace_id,
            u.id,
            space_id,
            &states,
            q.limit.unwrap_or(0),
        )
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}

async fn decide_space_thread_budget(
    State(state): State<AppState>,
    ext: Extensions,
    Path((space_id, chat_id)): Path<(String, String)>,
    body: Bytes,
) -> Handled {
    let u = acting_user(&ext)?;
    let space_id = parse_uuid(&space_id, "spaceId")?;
    let chat_id = parse_uuid(&chat_id, "chatId")?;
    let req: SpaceThreadBudgetDecisionIn = parse_json(&body)?;
    let input = BudgetDecisionInput {
        action: req.action,
        add_tokens: req.add_tokens.unwrap_or(0),
        uncap: req.uncap.unwrap_or(false),
        resolve: req.resolve.unwrap_or(false),
        message: req.message.unwrap_or_default(),
    };
    let chat = state
        .runs
        .decide_paused_budget_thread(u.workspace_id, u.id, space_id, chat_id, input)
        .await?;
    let out = to_chat(&state, u, &chat).await?;
    Ok(json_response(StatusCode::OK, &out))
}

// ============================================================================
// ChatSession rendering (mirrors chats_runs::to_chat for budget response)
// ============================================================================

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
struct ChatSessionDto {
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

async fn to_chat(
    state: &AppState,
    user: &User,
    c: &ChatSession,
) -> Result<ChatSessionDto, ApiError> {
    let ws = user.workspace_id;
    let pool = &state.pool;
    let ids = [c.id];

    let ws_default_rollover = q_runner::workspace_default_auto_rollover(pool, ws)
        .await
        .map_err(|e| db_err("workspace default auto rollover", e))?
        .flatten();

    let agent_rows = agent_store::list_all_agents(pool, ws)
        .await
        .map_err(|e| db_err("list all agents", e))?;
    let agent = agent_rows
        .iter()
        .find(|a| a.id == c.agent_id)
        .map(to_agent_ref)
        .unwrap_or_else(|| AgentRefDto {
            id: c.agent_id,
            name: String::new(),
            handle: String::new(),
            color_index: 0,
        });

    let mut persona_ids = Vec::new();
    let mut push_persona = |id: Option<Uuid>| {
        if let Some(pid) = id
            && !persona_ids.contains(&pid)
        {
            persona_ids.push(pid);
        }
    };
    push_persona(c.persona_id);
    push_persona(c.speaker_persona_id);

    let joined = q_chat::chat_participants(pool, &ids)
        .await
        .map_err(|e| db_err("chat participants", e))?;
    let mut guest_ids = Vec::new();
    for j in joined {
        guest_ids.push(j.persona_id);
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

    let count_rows = q_chat::chat_message_counts(pool, &ids)
        .await
        .map_err(|e| db_err("chat message counts", e))?;
    let (msg_count, unread) = count_rows
        .first()
        .map(|r| (r.n, r.unread))
        .unwrap_or((0, 0));

    let mut space = None;
    let mut is_coordinator = None;
    if let Some(sid) = c.space_id {
        let sp_rows = q_spaces::chat_spaces_by_ids(pool, &[sid], ws, user.id)
            .await
            .map_err(|e| db_err("chat spaces by ids", e))?;
        let stats = q_spaces::chat_space_stats(pool, &[sid])
            .await
            .map_err(|e| db_err("chat space stats", e))?;
        let source_count = stats.first().map(|st| st.source_count).unwrap_or(0);
        if let Some(sp) = sp_rows.into_iter().next() {
            is_coordinator = (sp.coordinator_chat_id == Some(c.id)).then_some(true);
            space = Some(ChatSpaceRefDto {
                id: sp.id,
                name: sp.name,
                color: sp.color,
                space_memory: sp.space_memory,
                source_count,
                has_instructions: !sp.instructions.trim().is_empty(),
            });
        }
    }

    let tokens_used = if c.parent_coordinator_chat_id.is_some() || c.token_budget_cap.is_some() {
        let tok_rows = q_coord::chat_tokens_by_chat_ids(pool, &ids)
            .await
            .map_err(|e| db_err("chat tokens by chat ids", e))?;
        Some(tok_rows.first().map(|r| r.total_tokens).unwrap_or(0))
    } else {
        None
    };

    let (workspace_path, context_tokens) = if let Some(rid) = c.current_run_id {
        let path_rows = q_runner::run_workspace_host_paths(pool, &[rid])
            .await
            .map_err(|e| db_err("run workspace host paths", e))?;
        let ctx_rows = q_runner::run_context_tokens(pool, &[rid])
            .await
            .map_err(|e| db_err("run context tokens", e))?;
        let path = path_rows.into_iter().next().map(|r| r.path);
        let ctx = ctx_rows
            .into_iter()
            .next()
            .map(|r| r.context_tokens)
            .filter(|&n| n > 0);
        (path, ctx)
    } else {
        (None, None)
    };

    let error = if c.state == "failed" {
        let errs = q_chat::chat_last_errors(pool, &ids)
            .await
            .map_err(|e| db_err("chat last errors", e))?;
        errs.into_iter().next().map(|e| e.body_md)
    } else {
        None
    };

    let repo_rows = query_chat_repositories_for_chats(pool, &ids)
        .await
        .map_err(|e| db_err("chat repositories for chats", e))?;
    let repositories: Vec<ChatRepositoryDto> = repo_rows
        .into_iter()
        .map(|r| ChatRepositoryDto {
            repo_url: r.repo_url,
            directory: r.directory,
            work_branches: r.work_branches,
        })
        .collect();

    let sched_rows = q_sched::scheduled_tasks_for_chats(pool, ws, user.id, &ids)
        .await
        .map_err(|e| db_err("scheduled tasks for chats", e))?;
    let scheduled_task = sched_rows.into_iter().next().map(|sr| {
        let last_run_state = (!sr.last_run_state.is_empty()).then(|| sr.last_run_state.clone());
        let last_run_at = last_run_state.as_ref().map(|_| sr.last_run_at);
        let last_run_error = (!sr.last_run_error.is_empty()).then(|| sr.last_run_error.clone());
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
        }
    });

    let persona = c
        .persona_id
        .and_then(|pid| persona_rows.get(&pid))
        .map(to_persona_summary);
    let mut participants = Vec::new();
    if let Some(p) = &persona {
        participants.push(p.clone());
    }
    for pid in guest_ids {
        if c.persona_id != Some(pid)
            && let Some(p) = persona_rows.get(&pid)
        {
            participants.push(to_persona_summary(p));
        }
    }
    let speaker = match c.speaker_persona_id {
        Some(sid) => persona_rows.get(&sid).map(to_persona_summary),
        None => persona.clone(),
    };

    let user_emails = UserEmails {
        email: &user.email,
        extra_emails: &user.extra_emails,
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

    let eff_rollover = effective_chat_auto_rollover_with_workspace(
        c,
        ws_default_rollover,
        state.runs.rollover_context_tokens,
    );

    Ok(ChatSessionDto {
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
        archived: c.archived,
        revision: c.revision,
        message_count: msg_count,
        unread,
        repo_url: c.repo_url.clone(),
        repositories: Some(repositories),
        pending_repo_url: c.pending_repo_url.clone(),
        work_branches,
        commit_email,
        temporary: c.temporary.then_some(true),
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
        space,
        scheduled_task,
        preview: None,
        created_at: c.created_at,
        updated_at: c.updated_at,
        last_message_at: c.last_message_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vesper_runner::store::models::ChatDevSession;

    #[test]
    fn openapi_routes_cover_all_nine_endpoints() {
        assert_eq!(OPENAPI_ROUTES.len(), 9);
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/dev-session")));
        assert!(OPENAPI_ROUTES.contains(&("DELETE", "/chats/{id}/dev-session")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/dev-session/attach")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/dev-session/hand-back")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/research")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/research")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/research/{jobId}/{action}")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chat-spaces/{spaceId}/coordinator/threads")));
        assert!(OPENAPI_ROUTES.contains(&(
            "POST",
            "/chat-spaces/{spaceId}/coordinator/threads/{chatId}/budget"
        )));
    }

    #[test]
    fn research_task_state_maps_run_states() {
        assert_eq!(research_task_state("queued"), "queued");
        assert_eq!(research_task_state("starting"), "queued");
        assert_eq!(research_task_state("completed"), "done");
        assert_eq!(research_task_state("failed"), "failed");
        assert_eq!(research_task_state("cancelled"), "stopped");
        assert_eq!(research_task_state("running"), "running");
        assert_eq!(research_task_state("waiting"), "running");
    }

    #[test]
    fn to_chat_dev_session_serializes_nullable_fields_like_go() {
        let now = Utc::now();
        let chat_id = Uuid::new_v4();
        let view = DevSessionView {
            session: ChatDevSession {
                chat_id,
                workspace_id: Uuid::new_v4(),
                user_id: Uuid::new_v4(),
                run_id: None,
                runner_id: None,
                stack: None,
                repo_url: "https://github.com/acme/app".to_owned(),
                repo_dir: "app".to_owned(),
                branch: "main".to_owned(),
                state: "stopped".to_owned(),
                action: Some(String::new()),
                action_payload: json!({}),
                port: None,
                base_sha: "abc1234".to_owned(),
                checkpoint_seq: 2,
                edited_files: json!([
                    {"path": "src/lib.rs", "additions": 4, "deletions": 1, "status": "modified"}
                ]),
                last_handoff_diff: String::new(),
                last_handoff_at: None,
                step: None,
                error: None,
                updated_at: now,
            },
            available: true,
            has_row: true,
        };
        let dto = to_chat_dev_session(view);
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["chat_id"], chat_id.to_string());
        assert!(v["run_id"].is_null());
        assert!(v["action"].is_null());
        assert!(v["port"].is_null());
        assert!(v["step"].is_null());
        assert!(v["error"].is_null());
        assert!(v.get("last_handoff_at").is_none());
        assert_eq!(v["available"], true);
        assert_eq!(v["checkpoint_seq"], 2);
        assert_eq!(v["edited_files"][0]["path"], "src/lib.rs");
        assert_eq!(v["edited_files"][0]["status"], "modified");
    }

    #[test]
    fn decode_research_report_always_emits_disagreements_array() {
        let raw = json!({
            "bottom_line": "Short answer.",
            "key_findings": [{"text": "Claim one", "sources": [1]}],
            "disagreements": null,
            "sources": [{"n": 1, "title": "Doc", "url": "https://example.com"}],
            "body_md": "## Where sources disagree\nNone.\n\n## Not covered\nNone."
        });
        let report = decode_research_report(Some(raw)).unwrap().unwrap();
        let serialized = serde_json::to_value(&report).unwrap();
        assert_eq!(serialized["disagreements"], json!([]));
        assert_eq!(serialized["bottom_line"], "Short answer.");
    }

    #[test]
    fn decode_research_report_handles_none_and_null() {
        assert!(decode_research_report(None).unwrap().is_none());
        assert!(
            decode_research_report(Some(serde_json::Value::Null))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn parse_states_param_splits_and_trims() {
        assert_eq!(
            parse_states_param(Some(" working , , paused_budget,resolved ")),
            vec!["working", "paused_budget", "resolved"]
        );
        assert!(parse_states_param(None).is_empty());
        assert!(parse_states_param(Some("   ")).is_empty());
    }

    #[test]
    fn parse_json_and_optional_json_validation() {
        let empty = Bytes::new();
        let err = parse_json::<SpaceThreadBudgetDecisionIn>(&empty).unwrap_err();
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err.body.field.as_deref(), Some("body"));

        let ws = Bytes::from_static(b"   \n\t ");
        let opt = parse_optional_json::<ChatDevSessionAttachRequest>(&ws).unwrap();
        assert!(opt.repository.is_none());

        let bad = Bytes::from_static(b"{not-json");
        let err = parse_optional_json::<ChatDevSessionAttachRequest>(&bad).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn parse_uuid_rejects_invalid_input() {
        let valid = Uuid::new_v4();
        assert_eq!(parse_uuid(&valid.to_string(), "id").unwrap(), valid);
        let err = parse_uuid("not-a-uuid", "spaceId").unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.body.field.as_deref(), Some("spaceId"));
    }
}
