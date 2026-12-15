//! Goal mode HTTP API routes: contract drafting, starting/pausing/resuming/rewinding
//! persistent verifier-driven Goal runs, Needs You resolution, and proposal dismissal.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::goal_wakes::WispCreateInput;
use vesper_runner::runs::goals::{GoalRunCreateInput, ResolveGoalPauseInput};
use vesper_runner::store::goals as qg;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chats/{id}/goal"),
    ("POST", "/chats/{id}/goals"),
    ("POST", "/chats/{id}/goals/draft"),
    ("PUT", "/chats/{id}/goal-settings"),
    ("GET", "/goals/active-chats"),
    ("POST", "/goals/{goal_id}/pause"),
    ("POST", "/goals/{goal_id}/continue"),
    ("POST", "/goals/{goal_id}/stop"),
    ("POST", "/goals/{goal_id}/accept-done"),
    ("POST", "/goals/{goal_id}/steer"),
    ("POST", "/goals/{goal_id}/resolve-pause"),
    ("POST", "/goals/{goal_id}/rewind"),
    ("GET", "/wisps"),
    ("POST", "/wisps"),
    ("POST", "/goals/{goal_id}/sleep"),
    ("POST", "/goals/{goal_id}/wake"),
    ("POST", "/goal-proposals/{proposal_id}/dismiss"),
];

const MAX_JSON_BODY: usize = 256 * 1024;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/chats/{id}/goal", get(get_chat_goal_state))
        .route("/api/v1/chats/{id}/goals", post(create_chat_goal))
        .route("/api/v1/chats/{id}/goals/draft", post(draft_chat_goal))
        .route(
            "/api/v1/chats/{id}/goal-settings",
            put(update_chat_goal_settings),
        )
        .route("/api/v1/goals/active-chats", get(list_active_goal_chats))
        .route("/api/v1/goals/{goal_id}/pause", post(pause_goal))
        .route("/api/v1/goals/{goal_id}/continue", post(continue_goal))
        .route("/api/v1/goals/{goal_id}/stop", post(stop_goal))
        .route(
            "/api/v1/goals/{goal_id}/accept-done",
            post(accept_goal_done),
        )
        .route("/api/v1/goals/{goal_id}/steer", post(steer_goal))
        .route(
            "/api/v1/goals/{goal_id}/resolve-pause",
            post(resolve_goal_pause),
        )
        .route("/api/v1/goals/{goal_id}/rewind", post(rewind_goal))
        .route("/api/v1/wisps", get(list_wisps).post(create_wisp))
        .route("/api/v1/goals/{goal_id}/sleep", post(sleep_goal))
        .route("/api/v1/goals/{goal_id}/wake", post(wake_goal))
        .route(
            "/api/v1/goal-proposals/{proposal_id}/dismiss",
            post(dismiss_goal_proposal),
        )
}

async fn read_json<T: for<'de> Deserialize<'de>>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

async fn read_optional_json<T: Default + for<'de> Deserialize<'de>>(
    body: Body,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be a UUID",
            field,
        )
    })
}

async fn get_chat_goal_state(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let bundle = state
        .runs
        .get_goal_state_for_chat(u.workspace_id, chat_id)
        .await?;
    Ok(json_response(StatusCode::OK, &bundle))
}

async fn create_chat_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let input: GoalRunCreateInput = read_json(body).await?;
    let bundle = state
        .runs
        .create_and_start_goal_run(u.workspace_id, chat_id, input)
        .await?;
    Ok(json_response(StatusCode::CREATED, &bundle))
}

#[derive(Deserialize)]
struct DraftGoalReq {
    message: String,
}

async fn draft_chat_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: DraftGoalReq = read_json(body).await?;
    let draft = state
        .runs
        .draft_goal_criteria(u.workspace_id, chat_id, &req.message)
        .await?;
    Ok(json_response(StatusCode::OK, &draft))
}

#[derive(Deserialize)]
struct GoalSettingsReq {
    suppress_goal_suggestions: bool,
}

async fn update_chat_goal_settings(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: GoalSettingsReq = read_json(body).await?;
    let suppressed = state
        .runs
        .set_goal_suggestions_suppressed(u.workspace_id, chat_id, req.suppress_goal_suggestions)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "suppress_goal_suggestions": suppressed }),
    ))
}

async fn list_active_goal_chats(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let chat_ids = qg::list_active_goal_chat_ids(&state.pool, u.workspace_id)
        .await
        .map_err(|e| ApiError::internal("list active goal chats", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "chat_ids": chat_ids }),
    ))
}

async fn pause_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let goal = state.runs.pause_goal_run(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct ContinueGoalReq {
    #[serde(default)]
    edited_brief: Option<String>,
}

async fn continue_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let req: ContinueGoalReq = read_optional_json(body).await?;
    let goal = state
        .runs
        .continue_goal_run(u.workspace_id, id, req.edited_brief.as_deref())
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn stop_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let goal = state.runs.stop_goal_run(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn accept_goal_done(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let goal = state.runs.accept_goal_as_done(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Deserialize)]
struct SteerGoalReq {
    note: String,
}

async fn steer_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let req: SteerGoalReq = read_json(body).await?;
    let goal = state
        .runs
        .steer_goal_run(u.workspace_id, id, &req.note)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn resolve_goal_pause(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let req: ResolveGoalPauseInput = read_json(body).await?;
    let goal = state
        .runs
        .resolve_goal_pause(u.workspace_id, id, req)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Deserialize)]
struct RewindGoalReq {
    iteration_num: i32,
}

async fn rewind_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let req: RewindGoalReq = read_json(body).await?;
    let goal = state
        .runs
        .rewind_goal_run(u.workspace_id, id, req.iteration_num)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct DismissProposalReq {
    #[serde(default)]
    suppress_future: bool,
}

async fn dismiss_goal_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(proposal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DismissProposalReq = read_optional_json(body).await?;
    let prop = state
        .runs
        .dismiss_goal_proposal(u.workspace_id, id, req.suppress_future)
        .await?;
    Ok(json_response(StatusCode::OK, &prop))
}

#[derive(Default, Deserialize)]
struct ListWispsQuery {
    #[serde(default)]
    include_finished: bool,
}

async fn list_wisps(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListWispsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let wisps = state
        .runs
        .list_standing_goals(u.workspace_id, u.id, q.include_finished)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "wisps": wisps })))
}

async fn create_wisp(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let u = acting_user(&ext)?;
    let input: WispCreateInput = read_json(body).await?;
    let bundle = state.runs.create_wisp(u.workspace_id, u.id, input).await?;
    Ok(json_response(StatusCode::CREATED, &bundle))
}

async fn sleep_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let goal = state.runs.sleep_goal(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct WakeGoalReq {
    #[serde(default)]
    run_now: bool,
    #[serde(default)]
    note: Option<String>,
}

async fn wake_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&goal_id, "goal_id")?;
    let req: WakeGoalReq = read_optional_json(body).await?;
    let goal = state
        .runs
        .wake_goal_now(u.workspace_id, id, req.run_now, req.note.as_deref())
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}
