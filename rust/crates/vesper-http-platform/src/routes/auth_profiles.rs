//! HTTP routes for unified cloud/infra Auth Profiles and Space attachments
//! (`/api/v1/auth-profiles/*` and `/api/v1/chat-spaces/{id}/auth-profiles`).

use axum::extract::{Path, State};
use axum::http::{Extensions, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use vesper_db::models::AuthProfile;
use vesper_proto::error::ErrorCode;
use vesper_runner::auth_profiles::{
    AuthAccessMode, AuthProfileKind, AuthProfileSource, DiscoveryOptions, DiscoveryReport,
    discover_host_auth_profiles, validate_and_normalize_config, validate_egress_allow,
    validate_profile_name,
};
use vesper_runner::store::auth_profiles::{
    self as store, CreateAuthProfileParams, ReplaceSpaceAuthProfilesError, SpaceAuthProfileInput,
    SpaceAuthProfileRow, UpdateAuthProfileParams,
};

use crate::error::ApiError;
use crate::{AppState, acting_user};

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/auth-profiles"),
    ("POST", "/auth-profiles"),
    ("POST", "/auth-profiles/discover"),
    ("GET", "/auth-profiles/{id}"),
    ("PATCH", "/auth-profiles/{id}"),
    ("DELETE", "/auth-profiles/{id}"),
    ("GET", "/chat-spaces/{id}/auth-profiles"),
    ("PUT", "/chat-spaces/{id}/auth-profiles"),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/auth-profiles",
            get(list_auth_profiles).post(create_auth_profile),
        )
        .route(
            "/api/v1/auth-profiles/discover",
            post(discover_auth_profiles),
        )
        .route(
            "/api/v1/auth-profiles/{id}",
            get(get_auth_profile)
                .patch(update_auth_profile)
                .delete(delete_auth_profile),
        )
        .route(
            "/api/v1/chat-spaces/{id}/auth-profiles",
            get(list_space_auth_profiles).put(replace_space_auth_profiles),
        )
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AuthProfileResp {
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub kind: String,
    pub source: String,
    pub access_mode: String,
    pub config: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret_id: Option<Uuid>,
    pub egress_allow: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovered_from: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<AuthProfile> for AuthProfileResp {
    fn from(p: AuthProfile) -> Self {
        Self {
            id: p.id,
            name: p.name,
            display_name: p.display_name,
            kind: p.kind,
            source: p.source,
            access_mode: p.access_mode,
            config: p.config,
            secret_id: p.secret_id,
            egress_allow: p.egress_allow,
            discovered_from: p.discovered_from,
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ListAuthProfilesResp {
    profiles: Vec<AuthProfileResp>,
}

#[derive(Debug, Deserialize)]
struct CreateAuthProfileReq {
    name: String,
    #[serde(default)]
    display_name: String,
    kind: String,
    source: String,
    #[serde(default)]
    access_mode: Option<String>,
    #[serde(default)]
    config: Value,
    #[serde(default)]
    secret_id: Option<Uuid>,
    #[serde(default)]
    egress_allow: Vec<String>,
    #[serde(default)]
    discovered_from: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateAuthProfileReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    access_mode: Option<String>,
    #[serde(default)]
    config: Option<Value>,
    #[serde(default)]
    secret_id: Option<Uuid>,
    #[serde(default)]
    egress_allow: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SpaceAuthProfileResp {
    auth_profile_id: Uuid,
    name: String,
    display_name: String,
    kind: String,
    source: String,
    access_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    access_mode_override: Option<String>,
    effective_access_mode: String,
    config: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_id: Option<Uuid>,
    egress_allow: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    discovered_from: Option<String>,
    attached_at: DateTime<Utc>,
}

impl From<SpaceAuthProfileRow> for SpaceAuthProfileResp {
    fn from(r: SpaceAuthProfileRow) -> Self {
        let effective = r
            .access_mode_override
            .clone()
            .unwrap_or_else(|| r.access_mode.clone());
        Self {
            auth_profile_id: r.auth_profile_id,
            name: r.name,
            display_name: r.display_name,
            kind: r.kind,
            source: r.source,
            access_mode: r.access_mode,
            access_mode_override: r.access_mode_override,
            effective_access_mode: effective,
            config: r.config,
            secret_id: r.secret_id,
            egress_allow: r.egress_allow,
            discovered_from: r.discovered_from,
            attached_at: r.attached_at,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct ListSpaceAuthProfilesResp {
    profiles: Vec<SpaceAuthProfileResp>,
}

#[derive(Debug, Deserialize)]
struct SpaceAuthProfileAttachmentReq {
    auth_profile_id: Uuid,
    #[serde(default)]
    access_mode_override: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReplaceSpaceAuthProfilesReq {
    #[serde(default)]
    profiles: Vec<SpaceAuthProfileAttachmentReq>,
}

fn map_sqlx_err(err: sqlx::Error) -> ApiError {
    if let sqlx::Error::Database(db_err) = &err
        && db_err.code().as_deref() == Some("23505")
    {
        return ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "an auth profile with that name already exists",
        );
    }
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        ErrorCode::Internal,
        format!("auth profiles database error: {err}"),
    )
}

async fn ensure_secret_exists(
    state: &AppState,
    workspace_id: Uuid,
    secret_id: Option<Uuid>,
) -> Result<(), ApiError> {
    let Some(sid) = secret_id else {
        return Ok(());
    };
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM secrets WHERE workspace_id = $1 AND id = $2)",
    )
    .bind(workspace_id)
    .bind(sid)
    .fetch_one(&state.pool)
    .await
    .map_err(map_sqlx_err)?;
    if !exists {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("secret {sid} not found in workspace"),
        ));
    }
    Ok(())
}

async fn ensure_space_owned(
    state: &AppState,
    workspace_id: Uuid,
    user_id: Uuid,
    space_id: Uuid,
) -> Result<(), ApiError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM chat_spaces WHERE id = $1 AND workspace_id = $2 AND user_id = $3)",
    )
    .bind(space_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_one(&state.pool)
    .await
    .map_err(map_sqlx_err)?;
    if !exists {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "space not found",
        ));
    }
    Ok(())
}

async fn list_auth_profiles(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Json<ListAuthProfilesResp>, ApiError> {
    let user = acting_user(&ext)?;
    let rows = store::list_auth_profiles(&state.pool, user.workspace_id)
        .await
        .map_err(map_sqlx_err)?;
    Ok(Json(ListAuthProfilesResp {
        profiles: rows.into_iter().map(AuthProfileResp::from).collect(),
    }))
}

async fn get_auth_profile(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Result<Json<AuthProfileResp>, ApiError> {
    let user = acting_user(&ext)?;
    let row = store::get_auth_profile(&state.pool, user.workspace_id, id)
        .await
        .map_err(map_sqlx_err)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "auth profile not found",
            )
        })?;
    Ok(Json(AuthProfileResp::from(row)))
}

async fn create_auth_profile(
    State(state): State<AppState>,
    ext: Extensions,
    Json(req): Json<CreateAuthProfileReq>,
) -> Result<impl IntoResponse, ApiError> {
    let user = acting_user(&ext)?;
    let name = validate_profile_name(&req.name)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    let display_name = {
        let trimmed = req.display_name.trim();
        if trimmed.is_empty() {
            name.clone()
        } else {
            trimmed.chars().take(120).collect()
        }
    };
    let kind = AuthProfileKind::parse(&req.kind)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    let source = AuthProfileSource::parse(&req.source)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    let access_mode = match req.access_mode.as_deref() {
        Some(raw) => AuthAccessMode::parse(raw)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?,
        None => AuthAccessMode::ReadOnly,
    };
    let raw_cfg = if req.config.is_null() {
        serde_json::json!({})
    } else {
        req.config
    };
    let config = validate_and_normalize_config(kind, source, req.secret_id, &raw_cfg)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    let egress_allow = validate_egress_allow(&req.egress_allow)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    ensure_secret_exists(&state, user.workspace_id, req.secret_id).await?;

    let discovered_from = req
        .discovered_from
        .map(|s| s.trim().chars().take(256).collect::<String>())
        .filter(|s| !s.is_empty());

    let row = store::create_auth_profile(
        &state.pool,
        &CreateAuthProfileParams {
            workspace_id: user.workspace_id,
            name,
            display_name,
            kind: kind.as_str().to_owned(),
            source: source.as_str().to_owned(),
            access_mode: access_mode.as_str().to_owned(),
            config,
            secret_id: req.secret_id,
            egress_allow,
            discovered_from,
            created_by_user_id: Some(user.id),
        },
    )
    .await
    .map_err(map_sqlx_err)?;

    Ok((StatusCode::CREATED, Json(AuthProfileResp::from(row))))
}

async fn update_auth_profile(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
    Json(req): Json<UpdateAuthProfileReq>,
) -> Result<Json<AuthProfileResp>, ApiError> {
    let user = acting_user(&ext)?;
    let existing = store::get_auth_profile(&state.pool, user.workspace_id, id)
        .await
        .map_err(map_sqlx_err)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "auth profile not found",
            )
        })?;

    let kind = AuthProfileKind::parse(&existing.kind)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e))?;
    let source = AuthProfileSource::parse(&existing.source)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, e))?;

    let name = match req.name {
        Some(raw) => validate_profile_name(&raw)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?,
        None => existing.name,
    };
    let display_name = match req.display_name {
        Some(raw) if !raw.trim().is_empty() => raw.trim().chars().take(120).collect(),
        _ => existing.display_name,
    };
    let access_mode = match req.access_mode.as_deref() {
        Some(raw) => AuthAccessMode::parse(raw)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?
            .as_str()
            .to_owned(),
        None => existing.access_mode,
    };
    let secret_id = req.secret_id.or(existing.secret_id);
    let raw_cfg = req.config.unwrap_or(existing.config);
    let config = validate_and_normalize_config(kind, source, secret_id, &raw_cfg)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?;
    let egress_allow = match req.egress_allow {
        Some(hosts) => validate_egress_allow(&hosts)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?,
        None => existing.egress_allow,
    };
    ensure_secret_exists(&state, user.workspace_id, secret_id).await?;

    let updated = store::update_auth_profile(
        &state.pool,
        &UpdateAuthProfileParams {
            id,
            workspace_id: user.workspace_id,
            name,
            display_name,
            access_mode,
            config,
            secret_id,
            egress_allow,
        },
    )
    .await
    .map_err(map_sqlx_err)?
    .ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "auth profile not found",
        )
    })?;

    Ok(Json(AuthProfileResp::from(updated)))
}

async fn delete_auth_profile(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    ext: Extensions,
) -> Result<StatusCode, ApiError> {
    let user = acting_user(&ext)?;
    let deleted = store::delete_auth_profile(&state.pool, user.workspace_id, id)
        .await
        .map_err(map_sqlx_err)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "auth profile not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn discover_auth_profiles(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Json<DiscoveryReport>, ApiError> {
    let user = acting_user(&ext)?;
    let existing = store::list_auth_profiles(&state.pool, user.workspace_id)
        .await
        .map_err(map_sqlx_err)?;
    let opts = DiscoveryOptions::from_env();
    let report = tokio::task::spawn_blocking(move || discover_host_auth_profiles(&opts, &existing))
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("auth profile discovery task failed: {e}"),
            )
        })?;
    Ok(Json(report))
}

async fn list_space_auth_profiles(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
) -> Result<Json<ListSpaceAuthProfilesResp>, ApiError> {
    let user = acting_user(&ext)?;
    ensure_space_owned(&state, user.workspace_id, user.id, space_id).await?;
    let rows = store::list_space_auth_profiles(&state.pool, space_id)
        .await
        .map_err(map_sqlx_err)?;
    Ok(Json(ListSpaceAuthProfilesResp {
        profiles: rows.into_iter().map(SpaceAuthProfileResp::from).collect(),
    }))
}

async fn replace_space_auth_profiles(
    State(state): State<AppState>,
    Path(space_id): Path<Uuid>,
    ext: Extensions,
    Json(req): Json<ReplaceSpaceAuthProfilesReq>,
) -> Result<Json<ListSpaceAuthProfilesResp>, ApiError> {
    let user = acting_user(&ext)?;
    ensure_space_owned(&state, user.workspace_id, user.id, space_id).await?;

    let mut inputs = Vec::with_capacity(req.profiles.len());
    for item in req.profiles {
        let override_mode = match item.access_mode_override.as_deref() {
            Some(raw) if !raw.trim().is_empty() => Some(
                AuthAccessMode::parse(raw)
                    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e))?
                    .as_str()
                    .to_owned(),
            ),
            _ => None,
        };
        inputs.push(SpaceAuthProfileInput {
            auth_profile_id: item.auth_profile_id,
            access_mode_override: override_mode,
        });
    }

    let rows =
        store::replace_space_auth_profiles(&state.pool, user.workspace_id, space_id, &inputs)
            .await
            .map_err(|err| match err {
                ReplaceSpaceAuthProfilesError::ProfileNotFound(id) => ApiError::new(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    format!("auth profile {id} not found in workspace"),
                ),
                ReplaceSpaceAuthProfilesError::Db(e) => map_sqlx_err(e),
            })?;

    Ok(Json(ListSpaceAuthProfilesResp {
        profiles: rows.into_iter().map(SpaceAuthProfileResp::from).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use serde_json::json;
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_realtime::hub::Hub;

    use super::*;

    async fn test_app() -> (vesper_db::testdb::TestDb, Router, vesper_db::identity::User) {
        let db = vesper_db::testdb::new().await.unwrap();
        let workspace_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug) VALUES ('test-ws', 'test-ws') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, role_title, password_hash)
             VALUES ($1, 'Judy', 'judy@vesper.local', 'J', '', '')
             RETURNING id",
        )
        .bind(workspace_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let user = vesper_db::identity::User {
            id: user_id,
            workspace_id,
            email: "judy@vesper.local".into(),
            name: "Judy".into(),
            initials: "J".into(),
            role_title: String::new(),
            avatar_color: None,
            password_hash: String::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            avatar_key: None,
            avatar_content_type: None,
            extra_emails: Vec::new(),
            login: None,
            password_set_at: None,
            claimed_at: None,
            onboarded_at: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
        let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test");
        let app = router().with_state(state);
        drop(tmp);
        (db, app, user)
    }

    #[tokio::test]
    async fn auth_profiles_crud_and_space_attachments() {
        let (db, app, user) = test_app().await;

        // Create an AWS host_local profile.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/auth-profiles")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "name": "aws:staging",
                    "display_name": "AWS Staging",
                    "kind": "aws",
                    "source": "host_local",
                    "access_mode": "read_only",
                    "config": {
                        "profile_name": "staging",
                        "region": "us-west-2",
                        "role_arn": "arn:aws:iam::111122223333:role/ReadOnly"
                    },
                    "egress_allow": ["*.amazonaws.com"]
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let created: AuthProfileResp = serde_json::from_slice(&body).unwrap();
        assert_eq!(created.name, "aws:staging");
        assert_eq!(created.access_mode, "read_only");

        // Duplicate name returns 409 Conflict.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/auth-profiles")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "name": "aws:staging",
                    "kind": "aws",
                    "source": "host_local",
                    "config": { "profile_name": "staging" }
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // Update access_mode and display_name.
        let mut req = Request::builder()
            .method("PATCH")
            .uri(format!("/api/v1/auth-profiles/{}", created.id))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "display_name": "AWS Staging (RW)",
                    "access_mode": "read_write"
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let updated: AuthProfileResp = serde_json::from_slice(&body).unwrap();
        assert_eq!(updated.display_name, "AWS Staging (RW)");
        assert_eq!(updated.access_mode, "read_write");

        // Create a Space and attach the profile with a read_only override.
        let space_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name, description, instructions)
             VALUES ($1, $2, 'Infra', '', '')
             RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let mut req = Request::builder()
            .method("PUT")
            .uri(format!("/api/v1/chat-spaces/{space_id}/auth-profiles"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "profiles": [{
                        "auth_profile_id": created.id,
                        "access_mode_override": "read_only"
                    }]
                })
                .to_string(),
            ))
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let attached: ListSpaceAuthProfilesResp = serde_json::from_slice(&body).unwrap();
        assert_eq!(attached.profiles.len(), 1);
        assert_eq!(attached.profiles[0].effective_access_mode, "read_only");

        // Discover endpoint succeeds and returns a valid DiscoveryReport.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/auth-profiles/discover")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Delete profile cascades cleanly out of chat_space_auth_profiles.
        let mut req = Request::builder()
            .method("DELETE")
            .uri(format!("/api/v1/auth-profiles/{}", created.id))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);

        let mut req = Request::builder()
            .method("GET")
            .uri(format!("/api/v1/chat-spaces/{space_id}/auth-profiles"))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(user);
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let empty: ListSpaceAuthProfilesResp = serde_json::from_slice(&body).unwrap();
        assert!(empty.profiles.is_empty());
    }
}
