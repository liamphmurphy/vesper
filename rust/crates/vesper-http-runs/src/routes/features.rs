//! Optional features (Settings → Workspace → Features): every built-in tool a workspace
//! can turn off, whether each is on, and turning one on or off. The catalog
//! is [`OptionalFeature`]; the desktop draws its Settings pane from this list
//! rather than keeping its own.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, put};
use serde::{Deserialize, Serialize};
use vesper_harness::agentdef::OptionalFeature;
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[("GET", "/features"), ("PUT", "/features/{key}")];

const MAX_JSON_BODY: usize = 4 * 1024;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/features", get(list_features))
        .route("/api/v1/features/{key}", put(set_feature))
}

#[derive(Serialize)]
struct FeatureDto {
    key: &'static str,
    name: &'static str,
    description: &'static str,
    enabled: bool,
}

#[derive(Serialize)]
struct FeaturesDto {
    features: Vec<FeatureDto>,
}

/// Every optional feature in catalog order, each marked on or off.
fn features_view(enabled: &[OptionalFeature]) -> FeaturesDto {
    FeaturesDto {
        features: OptionalFeature::ALL
            .into_iter()
            .map(|f| FeatureDto {
                key: f.key(),
                name: f.name(),
                description: f.description(),
                enabled: enabled.contains(&f),
            })
            .collect(),
    }
}

async fn list_features(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let enabled = state.runs.workspace_features(u.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &features_view(&enabled)))
}

#[derive(Deserialize)]
struct SetFeatureBody {
    enabled: bool,
}

async fn set_feature(
    State(state): State<AppState>,
    ext: Extensions,
    Path(key): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    let req: SetFeatureBody = serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "enabled",
        )
    })?;
    let enabled = state
        .runs
        .set_workspace_feature(u.workspace_id, &key, req.enabled)
        .await?;
    Ok(json_response(StatusCode::OK, &features_view(&enabled)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_lists_every_feature_in_catalog_order() {
        let view = features_view(&[OptionalFeature::Evals]);
        let keys: Vec<&str> = view.features.iter().map(|f| f.key).collect();
        let catalog: Vec<&str> = OptionalFeature::ALL.iter().map(|f| f.key()).collect();
        assert_eq!(keys, catalog);
        let on: Vec<&str> = view
            .features
            .iter()
            .filter(|f| f.enabled)
            .map(|f| f.key)
            .collect();
        assert_eq!(on, ["evals"]);
    }
}
