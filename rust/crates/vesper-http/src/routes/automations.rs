//! Event-driven automation triggers, event logs, templates, and
//! secret-authenticated webhook routes, ported from
//! `server/internal/httpapi/automations.go`.
//!
//! Mounts all 10 routes:
//! - `GET    /api/v1/automations/triggers`
//! - `POST   /api/v1/automations/triggers`
//! - `PATCH  /api/v1/automations/triggers/{id}`
//! - `DELETE /api/v1/automations/triggers/{id}`
//! - `POST   /api/v1/automations/triggers/{id}/rotate-secret`
//! - `POST   /api/v1/automations/triggers/{id}/test`
//! - `GET    /api/v1/automations/events`
//! - `GET    /api/v1/automations/templates`
//! - `POST   /api/v1/automations/templates/{slug}/install`
//! - `POST   /api/v1/webhooks/triggers/{id}` (secret-authenticated, no session cookie)

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_runner::ingestguard::{Surface, scan_json};
use vesper_runner::runs::automations::{
    TriggerCreateInput, TriggerUpdateInput, automation_templates,
};
use vesper_runner::runs::workflow_graph::{WorkflowGraph, parse_workflow_graph, validate_workflow};
use vesper_runner::store::models::{Workflow, WorkflowProposal};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// URL prefix for secret-authenticated inbound automation webhooks.
pub const AUTOMATION_WEBHOOK_PREFIX: &str = "/api/v1/webhooks/triggers/";

const JSON_BODY_LIMIT: usize = 1 << 20;

type Handled = Result<Response, ApiError>;

/// Non-OpenAPI `(METHOD, path)` entries mounted by this module (relative to `/api/v1`).
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/automations/triggers"),
    ("POST", "/automations/triggers"),
    ("PATCH", "/automations/triggers/{id}"),
    ("DELETE", "/automations/triggers/{id}"),
    ("POST", "/automations/triggers/{id}/rotate-secret"),
    ("POST", "/automations/triggers/{id}/test"),
    ("GET", "/automations/events"),
    ("GET", "/automations/templates"),
    ("POST", "/automations/templates/{slug}/install"),
    ("POST", "/webhooks/triggers/{id}"),
];

pub fn router() -> Router<AppState> {
    Router::new()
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
        .route("/api/v1/automations/events", get(list_events))
        .route("/api/v1/automations/templates", get(list_templates))
        .route(
            "/api/v1/automations/templates/{slug}/install",
            post(install_template),
        )
        .route("/api/v1/webhooks/triggers/{id}", post(trigger_by_webhook))
}

// ---------------------------------------------------------------------------
// Helpers & DTOs
// ---------------------------------------------------------------------------

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ApiError::from(AppError::invalid(field, "must be a UUID")))
}

async fn decode_json<T: DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, JSON_BODY_LIMIT)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "request body too large")))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON")))
}

async fn decode_optional_json<T: DeserializeOwned + Default>(body: Body) -> T {
    match to_bytes(body, JSON_BODY_LIMIT).await {
        Ok(bytes) if !bytes.is_empty() => serde_json::from_slice(&bytes).unwrap_or_default(),
        _ => T::default(),
    }
}

fn extract_webhook_secret(headers: &HeaderMap) -> String {
    if let Some(val) = headers
        .get("x-vesper-webhook-secret")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(authz) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = authz.trim();
        if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("bearer ") {
            let token = trimmed[7..].trim();
            if !token.is_empty() {
                return token.to_owned();
            }
        }
    }
    String::new()
}

fn custom_error_response(status: StatusCode, code: &str, message: &str) -> Response {
    json_response(status, &json!({ "code": code, "message": message }))
}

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
struct WorkflowDto {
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

async fn to_workflow(pool: &PgPool, w: &Workflow) -> Result<WorkflowDto, ApiError> {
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
    .map_err(|e| ApiError::internal("list pending workflow proposals", e))?;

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

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_triggers(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let items = state.runs.list_triggers(user.workspace_id, user.id).await?;
    Ok(json_response(StatusCode::OK, &json!({ "triggers": items })))
}

async fn create_trigger(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: TriggerCreateInput = decode_json(body).await?;
    let (trig, secret) = state
        .runs
        .create_trigger(user.workspace_id, user.id, req)
        .await?;
    let mut resp = json!({ "trigger": trig });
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
    let req: TriggerUpdateInput = decode_json(body).await?;
    let trig = state
        .runs
        .update_trigger(user.workspace_id, user.id, id, req)
        .await?;
    Ok(json_response(StatusCode::OK, &trig))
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
    let (trig, secret) = state
        .runs
        .rotate_trigger_secret(user.workspace_id, user.id, id)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({
            "trigger": trig,
            "webhook_secret": secret,
        }),
    ))
}

#[derive(Debug, Default, Deserialize)]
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
    let req: TestTriggerBody = decode_optional_json(body).await;
    let dry_run = req.dry_run.unwrap_or(true);
    let res = state
        .runs
        .test_trigger(user.workspace_id, user.id, id, req.payload, dry_run)
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}

#[derive(Debug, Default, Deserialize)]
struct ListEventsQuery {
    trigger_id: Option<String>,
    limit: Option<String>,
}

async fn list_events(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListEventsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let trigger_id = match q.trigger_id.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => Some(parse_uuid(raw, "trigger_id")?),
        _ => None,
    };
    let limit = q
        .limit
        .as_deref()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(0);
    let items = state
        .runs
        .list_automation_events(user.workspace_id, user.id, trigger_id, limit)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "events": items })))
}

async fn list_templates() -> Handled {
    Ok(json_response(
        StatusCode::OK,
        &json!({ "templates": automation_templates() }),
    ))
}

#[derive(Debug, Default, Deserialize)]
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
    let slug = slug.trim();
    let req: InstallTemplateBody = decode_optional_json(body).await;
    let (wf, trig) = state
        .runs
        .install_automation_template(user.workspace_id, user.id, slug, req.space_id)
        .await?;
    let wf_view = to_workflow(&state.pool, &wf).await?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({
            "workflow": wf_view,
            "trigger": trig,
        }),
    ))
}

/// Secret-authenticated inbound local/Tailscale webhook endpoint.
/// Does not require a browser session cookie.
async fn trigger_by_webhook(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let id = parse_uuid(&id, "id")?;
    let secret = extract_webhook_secret(&headers);
    if secret.is_empty() {
        return Ok(custom_error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing X-Vesper-Webhook-Secret header",
        ));
    }

    let payload: Option<Map<String, Value>> = decode_optional_json(body).await;
    let scan_val = match &payload {
        Some(m) => Value::Object(m.clone()),
        None => Value::Null,
    };
    let guard = scan_json(Surface::Trigger, &scan_val);
    if guard.blocked {
        return Ok(custom_error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "ingest_guard_blocked",
            &guard.error_message(),
        ));
    }

    let dedup_key = headers
        .get("x-vesper-dedup-key")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or_default();

    match state
        .runs
        .trigger_by_webhook(id, &secret, dedup_key, payload)
        .await
    {
        Ok(res) => Ok(json_response(StatusCode::OK, &res)),
        Err(err) if err.to_string().contains("invalid webhook secret") => {
            Ok(custom_error_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "invalid webhook secret",
            ))
        }
        Err(err) => Err(ApiError::from(err)),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn route_list_has_10_unique_entries() {
        assert_eq!(ROUTES.len(), 10);
        let set: HashSet<_> = ROUTES.iter().copied().collect();
        assert_eq!(set.len(), 10);
        let _r = router();
    }

    #[test]
    fn webhook_secret_extracted_from_header_or_bearer() {
        let mut h = HeaderMap::new();
        assert_eq!(extract_webhook_secret(&h), "");

        h.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer  sec_from_bearer "),
        );
        assert_eq!(extract_webhook_secret(&h), "sec_from_bearer");

        // X-Vesper-Webhook-Secret takes precedence over Authorization.
        h.insert(
            "x-vesper-webhook-secret",
            HeaderValue::from_static(" sec_from_header "),
        );
        assert_eq!(extract_webhook_secret(&h), "sec_from_header");
    }

    #[test]
    fn webhook_secret_ignores_non_bearer_auth() {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(extract_webhook_secret(&h), "");
    }

    #[test]
    fn test_trigger_body_defaults_dry_run_true() {
        let parsed: TestTriggerBody = serde_json::from_str("{}").unwrap();
        assert!(parsed.dry_run.unwrap_or(true));
        let parsed: TestTriggerBody = serde_json::from_str(r#"{"dry_run":false}"#).unwrap();
        assert!(!parsed.dry_run.unwrap_or(true));
    }
}
