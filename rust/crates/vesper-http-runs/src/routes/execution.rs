//! Per-chat execution backends: where a chat runs (microVM or the person's
//! own machine through a host runner node), persona switch proposals, and
//! the workspace's host nodes.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::execution::ChatExecutionUpdate;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chats/{id}/execution"),
    ("PUT", "/chats/{id}/execution"),
    ("POST", "/chats/{id}/execution/run-in-microvm"),
    ("GET", "/chats/{id}/execution-proposals"),
    ("POST", "/chats/{id}/execution-proposals/{proposal_id}"),
    ("GET", "/execution/host-nodes"),
];

const MAX_JSON_BODY: usize = 64 * 1024;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/chats/{id}/execution",
            get(get_chat_execution).put(update_chat_execution),
        )
        .route(
            "/api/v1/chats/{id}/execution/run-in-microvm",
            post(run_pending_turn_in_microvm),
        )
        .route(
            "/api/v1/chats/{id}/execution-proposals",
            get(list_execution_backend_proposals),
        )
        .route(
            "/api/v1/chats/{id}/execution-proposals/{proposal_id}",
            post(decide_execution_backend_proposal),
        )
        .route("/api/v1/execution/host-nodes", get(list_host_nodes))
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

async fn get_chat_execution(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let pinned_node_ids: Vec<String> = state
        .node_leases
        .connected_nodes(u.workspace_id)
        .into_iter()
        .filter(|n| n.pinned_chat_id.is_some())
        .map(|n| n.node_id)
        .collect();
    let view = state
        .runs
        .get_chat_execution_with_pinned(u.workspace_id, u.id, chat_id, &pinned_node_ids)
        .await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn update_chat_execution(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: ChatExecutionUpdate = read_json(body).await?;
    let view = state
        .runs
        .update_chat_execution(u.workspace_id, u.id, chat_id, req)
        .await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn run_pending_turn_in_microvm(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let view = state
        .runs
        .run_pending_turn_in_microvm(u.workspace_id, u.id, chat_id)
        .await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn list_execution_backend_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let proposals = state
        .runs
        .list_execution_backend_proposals(u.workspace_id, u.id, chat_id)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

#[derive(Deserialize)]
struct DecideExecutionProposalBody {
    #[serde(default)]
    decision: String,
    #[serde(default)]
    approval_mode: Option<String>,
}

async fn decide_execution_backend_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, proposal_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let prop_id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DecideExecutionProposalBody = read_json(body).await?;
    let approve = match req.decision.as_str() {
        "approve" => true,
        "decline" => false,
        _ => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "must be approve or decline",
                "decision",
            ));
        }
    };
    let view = state
        .runs
        .decide_execution_backend_proposal(
            u.workspace_id,
            u.id,
            chat_id,
            prop_id,
            approve,
            req.approval_mode,
        )
        .await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn list_host_nodes(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let nodes = state.runs.list_host_nodes(u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &json!({ "nodes": nodes })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_routes_cover_the_execution_contract() {
        assert_eq!(OPENAPI_ROUTES.len(), 6);
    }
}
