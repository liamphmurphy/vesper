//! Memory insights, space memory proposals and search source/context settings.
//!
//! Ported from `server/internal/httpapi/{memory_insights,coordinator,semantic}.go`.

use std::collections::HashMap;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::memory::{
    Input as MemoryInput, Owner as MemoryOwner, Scope as MemoryScope, Service as MemoryService,
    Source as MemorySource,
};
use vesper_knowledge::semantic::{
    Service as SemanticService, SourceSettingInput, valid_source_kind,
};
use vesper_runner::runs::coordinator::{SpaceMemoryInput, SpaceMemorySaver};
use vesper_runner::store::models::SpaceMemoryProposal;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// Go's `json.NewDecoder(r.Body).Decode` has no size cap; keep one anyway.
const MAX_JSON_BODY: usize = 4 << 20;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/memories/insights", get(list_insights))
        .route(
            "/api/v1/memories/insights/{id}/resolve",
            post(resolve_insight),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/memory-proposals",
            get(list_memory_proposals),
        )
        .route(
            "/api/v1/chat-spaces/{spaceId}/memory-proposals/{proposalId}/decide",
            post(decide_memory_proposal),
        )
        .route(
            "/api/v1/search/source-settings",
            get(list_source_settings).put(put_source_setting),
        )
        .route(
            "/api/v1/search/context-preferences",
            get(list_context_preferences)
                .put(put_context_preference)
                .delete(delete_context_preference),
        )
}

fn semantic_service(state: &AppState) -> SemanticService {
    SemanticService::new(state.pool.clone(), None)
}

/// Go `writeSemanticJSON`: JSON with `Cache-Control: no-store`.
fn semantic_json<T: Serialize>(value: &T) -> Response {
    let mut resp = json_response(StatusCode::OK, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn invalid(field: &str, msg: &str) -> ApiError {
    AppError::invalid(field, msg).into()
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| invalid(field, "must be a UUID"))
}

/// An optional UUID query value or JSON field: absent or blank is `None`.
fn parse_opt_uuid(raw: Option<&str>, field: &str) -> Result<Option<Uuid>, ApiError> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => parse_uuid(s, field).map(Some),
    }
}

async fn decode_body<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| invalid("body", "invalid JSON"))?;
    serde_json::from_slice(&bytes).map_err(|_| invalid("body", "invalid JSON"))
}

// ---------------------------------------------------------------------------
// Memory insights (memory_insights.go)
// ---------------------------------------------------------------------------

async fn list_insights(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let mut status = q.get("status").map_or("", |s| s.trim()).to_owned();
    if status.is_empty() {
        status = "open".to_owned();
    }
    if status == "all" {
        status.clear();
    }
    let kind = q.get("kind").map_or("", |s| s.trim());
    let (insights, counts, freshness) = semantic_service(&state)
        .list_insights(user.workspace_id, user.id, &status, kind, 100)
        .await?;
    Ok(semantic_json(&json!({
        "insights": insights,
        "counts": counts,
        "freshness": freshness,
    })))
}

#[derive(Deserialize)]
struct ResolveInsightReq {
    #[serde(default)]
    action: String,
}

async fn resolve_insight(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let req: ResolveInsightReq = decode_body(body).await?;
    let resolved = semantic_service(&state)
        .resolve_insight(user.workspace_id, user.id, id, req.action.trim())
        .await?;
    Ok(semantic_json(&resolved))
}

// ---------------------------------------------------------------------------
// Space memory proposals (coordinator.go)
// ---------------------------------------------------------------------------

/// `api.SpaceMemoryProposal`: nullable ids and `decided_at` are omitted.
fn proposal_json(p: &SpaceMemoryProposal) -> Value {
    let mut v = json!({
        "id": p.id,
        "space_id": p.space_id,
        "coordinator_chat_id": p.coordinator_chat_id,
        "title": p.title,
        "fact": p.fact,
        "why": p.why,
        "state": p.state,
        "created_at": p.created_at,
    });
    if let Some(o) = v.as_object_mut() {
        if let Some(run) = p.run_id {
            o.insert("run_id".into(), json!(run));
        }
        if let Some(mem) = p.memory_id {
            o.insert("memory_id".into(), json!(mem));
        }
        if let Some(at) = p.decided_at {
            o.insert("decided_at".into(), json!(at));
        }
    }
    v
}

async fn list_memory_proposals(
    State(state): State<AppState>,
    ext: Extensions,
    Path(space_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let space_id = parse_uuid(&space_id, "spaceId")?;
    let limit = match q.get("limit").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        None => 0,
        Some(s) => s
            .parse::<i32>()
            .map_err(|_| invalid("limit", "must be an integer"))?,
    };
    let rows = state
        .runs
        .list_space_memory_proposals(
            user.workspace_id,
            user.id,
            space_id,
            q.get("state").map_or("", String::as_str),
            limit,
        )
        .await?;
    let proposals: Vec<Value> = rows.iter().map(proposal_json).collect();
    Ok(json_response(
        StatusCode::OK,
        &json!({ "proposals": proposals }),
    ))
}

#[derive(Deserialize)]
struct DecideProposalReq {
    #[serde(default)]
    decision: String,
}

/// Go `memory.New(q).Save` for an approved proposal. The memory service
/// writes through its own pool, so the memory row is committed before the
/// proposal's transaction (Go shares one transaction).
struct PoolMemorySaver(MemoryService);

impl SpaceMemorySaver for PoolMemorySaver {
    fn save_space_memory<'a>(
        &'a self,
        _conn: &'a mut PgConnection,
        input: &'a SpaceMemoryInput,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            let owner = MemoryOwner {
                workspace_id: input.workspace_id,
                user_id: input.user_id,
                persona_id: None,
                scope: MemoryScope::Own,
                space_id: Some(input.space_id),
            };
            let saved = self
                .0
                .save(
                    &owner,
                    MemoryInput {
                        title: input.title.clone(),
                        summary: input.summary.clone(),
                        body: input.body.clone(),
                        tags: input.tags.clone(),
                        r#type: input.memory_type.clone(),
                    },
                    &MemorySource {
                        label: input.source_label.clone(),
                        chat_id: Some(input.source_chat_id),
                        run_id: input.source_run_id,
                    },
                )
                .await?;
            Ok(saved.memory.id)
        })
    }
}

async fn decide_memory_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((space_id, proposal_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let space_id = parse_uuid(&space_id, "spaceId")?;
    let proposal_id = parse_uuid(&proposal_id, "proposalId")?;
    let req: DecideProposalReq = decode_body(body).await?;
    let decision = req.decision.trim().to_lowercase();
    if decision != "approve" && decision != "reject" {
        return Err(invalid("decision", "must be 'approve' or 'reject'"));
    }
    let saver = PoolMemorySaver(MemoryService::new(state.pool.clone()));
    let row = state
        .runs
        .decide_space_memory_proposal(
            &saver,
            user.workspace_id,
            user.id,
            space_id,
            proposal_id,
            decision == "approve",
        )
        .await?;
    Ok(json_response(StatusCode::OK, &proposal_json(&row)))
}

// ---------------------------------------------------------------------------
// Search source settings and context preferences (semantic.go)
// ---------------------------------------------------------------------------

async fn list_source_settings(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let sources = semantic_service(&state)
        .list_source_settings(user.workspace_id, user.id)
        .await?;
    Ok(semantic_json(&json!({ "sources": sources })))
}

/// Go's `semantic.SourceSettingInput`: absent fields are their zero value.
#[derive(Deserialize)]
struct SourceSettingBody {
    #[serde(default)]
    source_kind: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    local_only: bool,
    #[serde(default)]
    excluded_folders: Option<Vec<String>>,
}

async fn put_source_setting(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let b: SourceSettingBody = decode_body(body).await?;
    let view = semantic_service(&state)
        .upsert_source_setting(
            user.workspace_id,
            user.id,
            SourceSettingInput {
                source_kind: b.source_kind,
                enabled: b.enabled,
                local_only: b.local_only,
                excluded_folders: b.excluded_folders.unwrap_or_default(),
            },
        )
        .await?;
    Ok(semantic_json(&view))
}

async fn list_context_preferences(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_opt_uuid(q.get("chat_id").map(String::as_str), "chat_id")?;
    let prefs = semantic_service(&state)
        .list_context_preferences(user.workspace_id, user.id, chat_id)
        .await?;
    Ok(semantic_json(&json!({ "preferences": prefs })))
}

#[derive(Deserialize)]
struct PutContextPreferenceReq {
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    mode: String,
}

fn context_kind(kind: &str) -> Result<String, ApiError> {
    let kind = kind.trim();
    if !valid_source_kind(kind) {
        return Err(invalid("kind", "must be page, memory, chat, or library"));
    }
    Ok(kind.to_owned())
}

async fn put_context_preference(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: PutContextPreferenceReq = decode_body(body).await?;
    let kind = context_kind(&req.kind)?;
    let source_id = parse_uuid(&req.id, "id")?;
    let mode = req.mode.trim();
    if mode != "pin" && mode != "mute" {
        return Err(invalid("mode", "must be pin or mute"));
    }
    let chat_id = parse_opt_uuid(req.chat_id.as_deref(), "chat_id")?;
    let row: (Uuid, Option<Uuid>, String, Uuid, String) = sqlx::query_as(
        "INSERT INTO chat_context_preferences (workspace_id, user_id, chat_id, source_kind, source_id, mode)
         VALUES ($1, $2, $3, $4, $5, $6)
         ON CONFLICT (workspace_id, user_id, coalesce(chat_id, '00000000-0000-0000-0000-000000000000'::uuid), source_kind, source_id)
         DO UPDATE SET mode = EXCLUDED.mode, updated_at = now()
         RETURNING id, chat_id, source_kind, source_id, mode",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(chat_id)
    .bind(&kind)
    .bind(source_id)
    .bind(mode)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| ApiError::internal("upsert context preference", e))?;
    Ok(semantic_json(&json!({
        "id": row.0,
        "chat_id": row.1,
        "kind": row.2,
        "source_id": row.3,
        "mode": row.4,
    })))
}

async fn delete_context_preference(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let user = acting_user(&ext)?;
    let kind = context_kind(q.get("kind").map_or("", String::as_str))?;
    let source_id = parse_uuid(q.get("id").map_or("", String::as_str), "id")?;
    let chat_id = parse_opt_uuid(q.get("chat_id").map(String::as_str), "chat_id")?;
    sqlx::query(
        "DELETE FROM chat_context_preferences
         WHERE workspace_id = $1 AND user_id = $2
           AND chat_id IS NOT DISTINCT FROM $3::uuid
           AND source_kind = $4 AND source_id = $5",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(chat_id)
    .bind(&kind)
    .bind(source_id)
    .execute(&state.pool)
    .await
    .map_err(|e| ApiError::internal("delete context preference", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
