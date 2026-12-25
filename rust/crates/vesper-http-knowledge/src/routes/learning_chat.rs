//! The Guided Learning modules a chat started, for that chat's cards: the
//! card shows each module's progress and opens it in Learn without the reply
//! having to link it.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::store::chat::get_chat_session;
use vesper_runner::store::learning as q_learning;
use vesper_runner::store::learning::OriginChatLearningCourse;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[("GET", "/chats/{id}/learning-modules")];

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/api/v1/chats/{id}/learning-modules",
        get(list_chat_learning_modules),
    )
}

#[derive(Serialize)]
struct ChatLearningModulesDto {
    modules: Vec<ChatLearningModuleDto>,
}

#[derive(Serialize)]
struct ChatLearningModuleDto {
    id: Uuid,
    topic: String,
    level: String,
    minutes_budget: i32,
    state: String,
    /// Why it failed; empty otherwise.
    error: String,
    created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ready_at: Option<DateTime<Utc>>,
    /// The chat the module was started from (not its tutor chat).
    chat_id: Uuid,
    /// The reply of the turn that started it, which the card sits under;
    /// absent while that turn is still running.
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<Uuid>,
    href: String,
}

fn to_dto(chat_id: Uuid, row: OriginChatLearningCourse) -> ChatLearningModuleDto {
    let c = row.course;
    ChatLearningModuleDto {
        href: format!("/learn/{}", c.id),
        id: c.id,
        topic: c.topic,
        level: c.level,
        minutes_budget: c.minutes_budget,
        state: c.state,
        error: c.error,
        created_at: c.created_at,
        ready_at: c.ready_at,
        chat_id,
        message_id: row.message_id,
    }
}

async fn list_chat_learning_modules(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found");
    let chat = get_chat_session(&state.pool, id, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get chat session", e))?
        .filter(|c| c.created_by == user.id)
        .ok_or_else(not_found)?;
    let rows = q_learning::list_learning_courses_for_origin_chat(
        &state.pool,
        chat.id,
        user.workspace_id,
        user.id,
    )
    .await
    .map_err(|e| ApiError::internal("list chat learning modules", e))?;
    let modules = rows.into_iter().map(|c| to_dto(chat.id, c)).collect();
    Ok(json_response(
        StatusCode::OK,
        &ChatLearningModulesDto { modules },
    ))
}
