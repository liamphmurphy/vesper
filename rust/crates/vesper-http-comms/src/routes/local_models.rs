//! Local LLM provider and privacy-lock routes.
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
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_runner::localmodel::{
    CatalogModel, MeshLocalModelOffer, PatchProviderInput, Provider, Service as LocalModelService,
    UpsertProviderInput, discover_mesh_local_models,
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

fn mesh_provider_uuid(node_id: &str, provider_kind: &str) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(b"vesper-mesh-local-model:");
    hasher.update(node_id.as_bytes());
    hasher.update(b":");
    hasher.update(provider_kind.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn build_local_models_status_json(
    providers: &[Provider],
    mut models: Vec<CatalogModel>,
    mesh_models: &[MeshLocalModelOffer],
) -> serde_json::Value {
    let mut auto_fallback = false;
    let mut background_tasks_local = false;
    let mut has_healthy = false;
    for p in providers {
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
    if !mesh_models.is_empty() {
        has_healthy = true;
    }

    for offer in mesh_models {
        if let Some(mid) = offer
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !models.iter().any(|m| m.model_id == mid)
        {
            let provider_name = if offer.node_name.trim().is_empty() {
                format!("Mesh ({})", offer.node_id)
            } else {
                offer.node_name.clone()
            };
            models.push(CatalogModel {
                provider_id: mesh_provider_uuid(&offer.node_id, &offer.provider_kind),
                provider_name,
                provider_kind: offer.provider_kind.clone(),
                model_id: mid.to_owned(),
                owned_by: offer.node_id.clone(),
                context_window: 0,
                tiers: Vec::new(),
            });
        }
    }

    json!({
        "providers": providers,
        "models": models,
        "mesh_models": mesh_models,
        "auto_fallback": auto_fallback,
        "background_tasks_local": background_tasks_local,
        "has_healthy_provider": has_healthy,
    })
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
    let runner_nodes =
        vesper_db::runner_nodes::list_workspace_runner_nodes(&state.pool, user.workspace_id)
            .await
            .unwrap_or_default();
    let mesh_models = discover_mesh_local_models(&runner_nodes, chrono::Utc::now());

    Ok(no_store_json(
        StatusCode::OK,
        &build_local_models_status_json(&providers, models, &mesh_models),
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

    #[test]
    fn status_payload_serializes_mesh_models_and_appends_unique_catalog_ids() {
        let now = chrono::Utc::now();
        let node = vesper_db::models::RunnerNode {
            labels: vec![],
            id: "studio-m3".into(),
            workspace_id: Uuid::nil(),
            name: "Mac Studio M3".into(),
            hostname: "studio.ts.net".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["local".into()],
            capabilities: vec![
                "inference:ollama:qwen2.5-coder:32b".into(),
                "inference:ollama:llama3.2:3b".into(),
                "inference:mlx".into(),
            ],
            slot_limit: 4,
            active_slots: 1,
            power_state: "ac".into(),
            ac_only: true,
            state: "active".into(),
            tailscale_addrs: vec!["100.64.0.10".into()],
            disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.2.0".into(),
            token_hash: vec![0_u8; 32],
            enrolled_at: now - chrono::Duration::minutes(5),
            last_heartbeat_at: Some(now - chrono::Duration::seconds(5)),
            revoked_at: None,
        };

        let mesh_models = discover_mesh_local_models(&[node], now);
        assert_eq!(mesh_models.len(), 3);

        let existing = vec![CatalogModel {
            provider_id: Uuid::nil(),
            provider_name: "Local Ollama".into(),
            provider_kind: "ollama".into(),
            model_id: "llama3.2:3b".into(),
            owned_by: "ollama".into(),
            context_window: 131_072,
            tiers: vec!["fast".into()],
        }];

        let payload = build_local_models_status_json(&[], existing, &mesh_models);
        assert_eq!(payload["has_healthy_provider"], true);
        assert_eq!(payload["mesh_models"].as_array().unwrap().len(), 3);
        assert_eq!(payload["mesh_models"][0]["node_id"], "studio-m3");
        assert_eq!(payload["mesh_models"][0]["locality"], "mesh");

        let model_ids: Vec<&str> = payload["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["model_id"].as_str().unwrap())
            .collect();
        assert_eq!(model_ids, vec!["llama3.2:3b", "qwen2.5-coder:32b"]);
    }
}
