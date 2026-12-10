//! Local LLM provider and privacy-lock routes, ported from
//! `server/internal/httpapi/local_models.go`.
//!
//! Mounts all 10 routes:
//! - `GET    /api/v1/local-models/providers`
//! - `POST   /api/v1/local-models/providers`
//! - `PATCH  /api/v1/local-models/providers/{id}`
//! - `DELETE /api/v1/local-models/providers/{id}`
//! - `POST   /api/v1/local-models/providers/{id}/probe`
//! - `GET    /api/v1/local-models/status`
//! - `PUT    /api/v1/spaces/{id}/local-only`
//! - `PUT    /api/v1/personas/{id}/local-only`
//! - `PUT    /api/v1/chats/{id}/local-only`
//! - `GET    /api/v1/local-models/privacy-locks`

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Extensions, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_runner::localmodel::{
    PatchProviderInput, Service as LocalModelService, UpsertProviderInput,
};

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const PROVIDER_JSON_LIMIT: usize = 64 << 10;
const LOCK_JSON_LIMIT: usize = 16 << 10;

type Handled = Result<Response, ApiError>;

/// Non-OpenAPI `(METHOD, path)` entries mounted by this module (relative to `/api/v1`).
pub const ROUTES: &[(&str, &str)] = &[
    ("GET", "/local-models/providers"),
    ("POST", "/local-models/providers"),
    ("PATCH", "/local-models/providers/{id}"),
    ("DELETE", "/local-models/providers/{id}"),
    ("POST", "/local-models/providers/{id}/probe"),
    ("GET", "/local-models/status"),
    ("PUT", "/spaces/{id}/local-only"),
    ("PUT", "/personas/{id}/local-only"),
    ("PUT", "/chats/{id}/local-only"),
    ("GET", "/local-models/privacy-locks"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/local-models/providers",
            get(list_providers).post(create_provider),
        )
        .route(
            "/api/v1/local-models/providers/{id}",
            patch(patch_provider).delete(delete_provider),
        )
        .route(
            "/api/v1/local-models/providers/{id}/probe",
            post(probe_provider),
        )
        .route("/api/v1/local-models/status", get(get_status))
        .route("/api/v1/spaces/{id}/local-only", put(set_space_local_only))
        .route(
            "/api/v1/personas/{id}/local-only",
            put(set_persona_local_only),
        )
        .route("/api/v1/chats/{id}/local-only", put(set_chat_local_only))
        .route(
            "/api/v1/local-models/privacy-locks",
            get(list_privacy_locks),
        )
}

// ---------------------------------------------------------------------------
// Service / response / request helpers
// ---------------------------------------------------------------------------

fn secret_box_from_env() -> Result<Option<Arc<SecretBox>>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw)
        .map(|opt| opt.map(Arc::new))
        .map_err(|e| ApiError::internal("secrets key", e))
}

fn local_models_service(pool: &PgPool) -> Result<LocalModelService, ApiError> {
    let mut svc = LocalModelService::new(pool.clone());
    svc.secret_box = secret_box_from_env()?;
    Ok(svc)
}

fn no_store_json<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    let mut resp = json_response(status, value);
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn no_store_no_content() -> Response {
    (
        StatusCode::NO_CONTENT,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
    )
        .into_response()
}

fn map_local_model_err(err: AppError) -> ApiError {
    match err {
        AppError::NoSecretsKey(_) => ApiError::from(AppError::invalid(
            "api_key",
            "SECRETS_KEY is not configured on this server",
        )),
        other => ApiError::from(other),
    }
}

fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| ApiError::from(AppError::invalid("id", "invalid UUID")))
}

async fn decode_json<T: DeserializeOwned>(body: Body, limit: usize) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| ApiError::from(AppError::invalid("body", "request body too large")))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::from(AppError::invalid("body", "invalid JSON")))
}

#[derive(Debug, Deserialize)]
struct LocalOnlyBody {
    #[serde(default)]
    local_only: bool,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn list_providers(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = local_models_service(&state.pool)?;
    let providers = svc
        .list_providers(user.workspace_id)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "providers": providers }),
    ))
}

async fn create_provider(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let mut input: UpsertProviderInput = decode_json(body, PROVIDER_JSON_LIMIT).await?;
    input.id = None;
    let svc = local_models_service(&state.pool)?;
    let provider = svc
        .upsert_provider(user.workspace_id, input)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::CREATED,
        &json!({ "provider": provider }),
    ))
}

async fn patch_provider(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let input: PatchProviderInput = decode_json(body, PROVIDER_JSON_LIMIT).await?;
    let svc = local_models_service(&state.pool)?;
    let provider = svc
        .patch_provider(user.workspace_id, id, input)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "provider": provider }),
    ))
}

async fn delete_provider(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let svc = local_models_service(&state.pool)?;
    svc.delete_provider(user.workspace_id, id)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_no_content())
}

async fn probe_provider(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let svc = local_models_service(&state.pool)?;
    let provider = svc
        .probe_provider(user.workspace_id, id)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "provider": provider }),
    ))
}

async fn get_status(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = local_models_service(&state.pool)?;
    let providers = svc
        .list_providers(user.workspace_id)
        .await
        .map_err(map_local_model_err)?;
    let models = svc
        .local_models_for_catalog(user.workspace_id)
        .await
        .map_err(map_local_model_err)?;

    let mut auto_fallback = false;
    let mut background_tasks_local = false;
    let mut has_healthy = false;
    for p in &providers {
        if !p.enabled {
            continue;
        }
        if p.auto_fallback {
            auto_fallback = true;
        }
        if p.background_tasks_local {
            background_tasks_local = true;
        }
        if p.last_status == "ok" {
            has_healthy = true;
        }
    }

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "providers": providers,
            "models": models,
            "auto_fallback": auto_fallback,
            "background_tasks_local": background_tasks_local,
            "has_healthy_provider": has_healthy,
        }),
    ))
}

async fn set_space_local_only(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let req: LocalOnlyBody = decode_json(body, LOCK_JSON_LIMIT).await?;
    let svc = local_models_service(&state.pool)?;
    svc.set_space_local_only(user.workspace_id, id, req.local_only)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "id": id, "local_only": req.local_only }),
    ))
}

async fn set_persona_local_only(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let req: LocalOnlyBody = decode_json(body, LOCK_JSON_LIMIT).await?;
    let svc = local_models_service(&state.pool)?;
    svc.set_persona_local_only(user.workspace_id, id, req.local_only)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "id": id, "local_only": req.local_only }),
    ))
}

async fn set_chat_local_only(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let id = parse_id(&id)?;
    let req: LocalOnlyBody = decode_json(body, LOCK_JSON_LIMIT).await?;
    let svc = local_models_service(&state.pool)?;
    svc.set_session_local_only(user.workspace_id, id, req.local_only)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(
        StatusCode::OK,
        &json!({ "id": id, "local_only": req.local_only }),
    ))
}

async fn list_privacy_locks(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let svc = local_models_service(&state.pool)?;
    let locks = svc
        .list_privacy_locks(user.workspace_id)
        .await
        .map_err(map_local_model_err)?;
    Ok(no_store_json(StatusCode::OK, &locks))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use vesper_core::secrets::SecretsError;
    use vesper_proto::error::ErrorCode;

    use super::*;

    #[test]
    fn route_list_has_10_unique_entries() {
        assert_eq!(ROUTES.len(), 10);
        let set: HashSet<_> = ROUTES.iter().copied().collect();
        assert_eq!(set.len(), 10);
        let _r = router();
    }

    #[test]
    fn no_secrets_key_maps_to_invalid_api_key() {
        let err = map_local_model_err(AppError::NoSecretsKey(SecretsError::NoKey));
        assert_eq!(err.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(err.body.code, ErrorCode::Invalid);
        assert_eq!(err.body.field.as_deref(), Some("api_key"));
    }

    #[test]
    fn local_only_body_defaults_false() {
        let parsed: LocalOnlyBody = serde_json::from_str("{}").unwrap();
        assert!(!parsed.local_only);
        let parsed: LocalOnlyBody = serde_json::from_str(r#"{"local_only":true}"#).unwrap();
        assert!(parsed.local_only);
    }
}
