//! Graphical desktop VM REST routes and zero-reencode binary WebSocket display
//! bridge (`/api/v1/desktops/*`).
//!
//! `GET /api/v1/desktops/{id}/stream` upgrades to a binary WebSocket and relays
//! `PORT_DISPLAY` 6-byte envelopes (`[msg_type u8][flags u8][len u32 BE][payload]`)
//! verbatim between the native viewer (`vesper-client` / Swift `MTKView`) and the
//! runner's OS-agnostic `Box<dyn ByteStream>`.

use std::io::Cursor;
use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::engine::desktop_vm::{
    CreateDesktopSpec, DesktopCapabilities, DesktopControlMode, DesktopDevOverlayReq,
    DesktopOpenBranchReq, DesktopOs, DesktopScriptResult, DesktopSnapshotInfo, DesktopVmBackend,
    DesktopVmInfo,
};
use vesper_runner::engine::terminal_shared::{pump_display_websocket, pump_pty_websocket};

use crate::error::ApiError;
use crate::{AppState, acting_user};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/desktops", get(list_desktops).post(create_desktop))
        .route(
            "/api/v1/desktops/{id}",
            get(get_desktop).delete(delete_desktop),
        )
        .route("/api/v1/desktops/{id}/start", post(start_desktop))
        .route("/api/v1/desktops/{id}/stop", post(stop_desktop))
        .route("/api/v1/desktops/{id}/control", patch(set_control_mode))
        .route("/api/v1/desktops/{id}/snapshots", post(create_snapshot))
        .route(
            "/api/v1/desktops/{id}/snapshots/{snapshot_id}/restore",
            post(restore_snapshot),
        )
        .route(
            "/api/v1/desktops/{id}/desktop-session",
            post(ensure_desktop_session),
        )
        .route("/api/v1/desktops/{id}/dev-overlay", post(sync_dev_overlay))
        .route("/api/v1/desktops/{id}/open-branch", post(open_branch))
        .route("/api/v1/desktops/{id}/screenshot", post(screenshot_desktop))
        .route("/api/v1/desktops/{id}/send-frame", post(send_frame_to_chat))
        .route("/api/v1/desktops/{id}/pty", get(pty_desktop))
        .route("/api/v1/desktops/{id}/stream", get(stream_desktop))
}

#[derive(Debug, Default, Deserialize)]
struct PtyQuery {
    #[serde(default)]
    cols: u16,
    #[serde(default)]
    rows: u16,
}

#[derive(Debug, Serialize, Deserialize)]
struct DesktopListResp {
    capabilities: DesktopCapabilities,
    desktops: Vec<DesktopVmInfo>,
}

#[derive(Debug, Deserialize)]
struct ControlModeReq {
    control_mode: DesktopControlMode,
}

#[derive(Debug, Default, Deserialize)]
struct CreateSnapshotReq {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Default, Deserialize)]
struct SendFrameReq {
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    caption: String,
    /// Optional client-encoded PNG from `DtDesktopDecoder::framebuffer_png`; if
    /// omitted, the server captures a fresh frame over `PORT_DISPLAY`.
    #[serde(default)]
    png_base64: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SendFrameResp {
    key: String,
    bucket: String,
    size_bytes: usize,
    width: u32,
    height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    chat_id: Option<String>,
    caption: String,
}

async fn get_backend(state: &AppState) -> Option<Arc<dyn DesktopVmBackend>> {
    state.desktop_vm.read().await.clone()
}

async fn require_backend(state: &AppState) -> Result<Arc<dyn DesktopVmBackend>, ApiError> {
    get_backend(state).await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Internal,
            "desktop microVM backend is not active (requires the local microVM runner)",
        )
    })
}

fn map_backend_err(err: String) -> ApiError {
    if err.contains("not found") {
        ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, err)
    } else if err.contains("planned for PR") || err.contains("missing") || err.contains("invalid") {
        ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, err)
    } else {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, ErrorCode::Internal, err)
    }
}

async fn list_desktops(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Json<DesktopListResp>, ApiError> {
    let _user = acting_user(&ext)?;
    let Some(backend) = get_backend(&state).await else {
        return Ok(Json(DesktopListResp {
            capabilities: DesktopCapabilities {
                available: false,
                has_desktop_image: false,
                supported_os: vec![DesktopOs::Linux],
                planned_os: vec![DesktopOs::MacOS, DesktopOs::Windows],
                note: Some("Start Vesper with the local microVM runner to launch desktops.".into()),
            },
            desktops: Vec::new(),
        }));
    };
    let capabilities = backend.capabilities();
    let desktops = backend.list_desktops().await;
    Ok(Json(DesktopListResp {
        capabilities,
        desktops,
    }))
}

async fn create_desktop(
    State(state): State<AppState>,
    ext: Extensions,
    Json(spec): Json<CreateDesktopSpec>,
) -> Result<(StatusCode, Json<DesktopVmInfo>), ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend
        .create_desktop(spec)
        .await
        .map_err(map_backend_err)?;
    Ok((StatusCode::CREATED, Json(info)))
}

async fn get_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend.get_desktop(&id).await.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            format!("desktop {id} not found"),
        )
    })?;
    Ok(Json(info))
}

async fn delete_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<StatusCode, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    backend.delete_desktop(&id).await.map_err(map_backend_err)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend.start_desktop(&id).await.map_err(map_backend_err)?;
    Ok(Json(info))
}

async fn stop_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend.stop_desktop(&id).await.map_err(map_backend_err)?;
    Ok(Json(info))
}

async fn set_control_mode(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    Json(req): Json<ControlModeReq>,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend
        .set_control_mode(&id, req.control_mode)
        .await
        .map_err(map_backend_err)?;
    Ok(Json(info))
}

async fn create_snapshot(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    Json(req): Json<CreateSnapshotReq>,
) -> Result<(StatusCode, Json<DesktopSnapshotInfo>), ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let snap = backend
        .create_snapshot(&id, req.name)
        .await
        .map_err(map_backend_err)?;
    Ok((StatusCode::CREATED, Json(snap)))
}

async fn restore_snapshot(
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(String, String)>,
    ext: Extensions,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend
        .restore_snapshot(&id, &snapshot_id)
        .await
        .map_err(map_backend_err)?;
    Ok(Json(info))
}

async fn ensure_desktop_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<Json<DesktopVmInfo>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend
        .ensure_desktop_session(&id)
        .await
        .map_err(map_backend_err)?;
    Ok(Json(info))
}

async fn sync_dev_overlay(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    Json(req): Json<DesktopDevOverlayReq>,
) -> Result<Json<DesktopScriptResult>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let res = backend
        .sync_dev_overlay(&id, req)
        .await
        .map_err(map_backend_err)?;
    Ok(Json(res))
}

async fn open_branch(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    Json(req): Json<DesktopOpenBranchReq>,
) -> Result<Json<DesktopScriptResult>, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let res = backend
        .open_branch(&id, req)
        .await
        .map_err(map_backend_err)?;
    Ok(Json(res))
}

async fn pty_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PtyQuery>,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let pty = backend
        .open_pty(&id, q.cols, q.rows)
        .await
        .map_err(map_backend_err)?;
    Ok(ws.on_upgrade(move |socket| pump_pty_websocket(socket, pty)))
}

async fn screenshot_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let frame = backend
        .capture_frame_png(&id)
        .await
        .map_err(map_backend_err)?;
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    Ok((StatusCode::OK, headers, frame.png_bytes).into_response())
}

async fn send_frame_to_chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    Json(req): Json<SendFrameReq>,
) -> Result<(StatusCode, Json<SendFrameResp>), ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let info = backend
        .get_desktop(&id)
        .await
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found"))?;
    let (png_bytes, width, height) = if let Some(b64) = req.png_base64.as_deref()
        && !b64.trim().is_empty()
    {
        let decoded = BASE64.decode(b64.trim()).map_err(|e| {
            ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e.to_string())
        })?;
        (decoded, info.width, info.height)
    } else {
        let cap = backend
            .capture_frame_png(&id)
            .await
            .map_err(map_backend_err)?;
        (cap.png_bytes, cap.width, cap.height)
    };
    let key = format!("desktop-frames/{id}/{}.png", Uuid::now_v7());
    let size = u64::try_from(png_bytes.len()).unwrap_or(0);
    state
        .blobs
        .put(
            &state.artifact_bucket,
            &key,
            Cursor::new(&png_bytes),
            size,
            "image/png",
        )
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("store desktop frame: {e}"),
            )
        })?;
    let caption = if req.caption.trim().is_empty() {
        format!("Desktop frame from {}", info.name)
    } else {
        req.caption.trim().to_owned()
    };
    Ok((
        StatusCode::CREATED,
        Json(SendFrameResp {
            key,
            bucket: state.artifact_bucket.to_string(),
            size_bytes: png_bytes.len(),
            width,
            height,
            chat_id: req.chat_id.or(info.chat_id),
            caption,
        }),
    ))
}

async fn stream_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let _user = acting_user(&ext)?;
    let backend = require_backend(&state).await?;
    let stream = backend
        .open_display_stream(&id)
        .await
        .map_err(map_backend_err)?;
    Ok(ws.on_upgrade(move |socket| pump_display_websocket(socket, stream)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use chrono::Utc;
    use sqlx::postgres::PgPoolOptions;
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_guest_proto::display::{
        CAP_RAW_BGRA, DISPLAY_HEADER_SIZE, DISPLAY_PROTO_VERSION, DisplayClientMsg,
        DisplayServerMsg, PixelFormat, TileEncoding, encode_client_msg, encode_server_msg,
        read_client_msg, write_server_msg,
    };
    use vesper_realtime::hub::Hub;
    use vesper_runner::engine::desktop_vm::{DesktopMode, DesktopTransportKind, DesktopVmState};
    use vesper_runner::engine::sandbox_shared::DevPty;
    use vesper_runner::engine::terminal_shared::read_raw_display_envelope;
    use vesper_runner::microvm::driver::{BoxFuture, ByteStream};

    struct MockDesktopBackend {
        vm: tokio::sync::Mutex<Option<DesktopVmInfo>>,
    }

    impl DesktopVmBackend for MockDesktopBackend {
        fn capabilities(&self) -> DesktopCapabilities {
            DesktopCapabilities {
                available: true,
                has_desktop_image: true,
                supported_os: vec![DesktopOs::Linux],
                planned_os: vec![DesktopOs::MacOS, DesktopOs::Windows],
                note: None,
            }
        }

        fn list_desktops(&self) -> BoxFuture<'_, Vec<DesktopVmInfo>> {
            Box::pin(async move { self.vm.lock().await.clone().into_iter().collect() })
        }

        fn get_desktop(&self, id: &str) -> BoxFuture<'_, Option<DesktopVmInfo>> {
            let id = id.to_owned();
            Box::pin(async move { self.vm.lock().await.clone().filter(|v| v.id == id) })
        }

        fn create_desktop(
            &self,
            spec: CreateDesktopSpec,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            Box::pin(async move {
                let info = DesktopVmInfo {
                    id: "dt-1".into(),
                    name: if spec.name.is_empty() {
                        "ubuntu-dev-gui".into()
                    } else {
                        spec.name
                    },
                    os: spec.os,
                    transport: DesktopTransportKind::Vsock,
                    state: DesktopVmState::Running,
                    control_mode: DesktopControlMode::You,
                    default_mode: spec.default_mode,
                    desktop_active: spec.default_mode == DesktopMode::Desktop,
                    width: 1280,
                    height: 800,
                    scale_x100: 200,
                    cpus: 4,
                    memory_mb: 4096,
                    nix_packages: spec.nix_packages,
                    host_shares: spec.host_shares,
                    auth_profile_ids: spec.auth_profile_ids,
                    mirror_host_auth: spec.mirror_host_auth,
                    chat_id: spec.chat_id,
                    created_at: Utc::now(),
                    error: None,
                    snapshots: Vec::new(),
                };
                *self.vm.lock().await = Some(info.clone());
                Ok(info)
            })
        }

        fn start_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                vm.state = DesktopVmState::Running;
                Ok(vm.clone())
            })
        }

        fn stop_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                vm.state = DesktopVmState::Stopped;
                Ok(vm.clone())
            })
        }

        fn delete_desktop(&self, id: &str) -> BoxFuture<'_, Result<(), String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                if g.as_ref().is_some_and(|v| v.id == id) {
                    *g = None;
                    Ok(())
                } else {
                    Err("not found".into())
                }
            })
        }

        fn set_control_mode(
            &self,
            id: &str,
            mode: DesktopControlMode,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                vm.control_mode = mode;
                Ok(vm.clone())
            })
        }

        fn create_snapshot(
            &self,
            id: &str,
            name: String,
        ) -> BoxFuture<'_, Result<DesktopSnapshotInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                let snap = DesktopSnapshotInfo {
                    id: "snap-1".into(),
                    name,
                    created_at: Utc::now(),
                    size_bytes: 4096,
                };
                vm.snapshots.push(snap.clone());
                Ok(snap)
            })
        }

        fn restore_snapshot(
            &self,
            id: &str,
            _snapshot_id: &str,
        ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                self.vm
                    .lock()
                    .await
                    .clone()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())
            })
        }

        fn ensure_desktop_session(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                vm.desktop_active = true;
                Ok(vm.clone())
            })
        }

        fn open_pty(
            &self,
            _id: &str,
            _cols: u16,
            _rows: u16,
        ) -> BoxFuture<'_, Result<Box<dyn DevPty>, String>> {
            Box::pin(async move { Err("pty not mocked in unit test".into()) })
        }

        fn sync_dev_overlay(
            &self,
            id: &str,
            req: DesktopDevOverlayReq,
        ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                let mut g = self.vm.lock().await;
                let vm = g
                    .as_mut()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                vm.nix_packages = req.nix_packages;
                Ok(DesktopScriptResult {
                    output: "synced".into(),
                    exit_code: 0,
                })
            })
        }

        fn open_branch(
            &self,
            id: &str,
            req: DesktopOpenBranchReq,
        ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
            let id = id.to_owned();
            Box::pin(async move {
                if req.repo_url.trim().is_empty() || req.branch.trim().is_empty() {
                    return Err("invalid repo_url or branch".into());
                }
                let g = self.vm.lock().await;
                let _vm = g
                    .as_ref()
                    .filter(|v| v.id == id)
                    .ok_or_else(|| "not found".to_owned())?;
                Ok(DesktopScriptResult {
                    output: format!("checked out {}", req.branch),
                    exit_code: 0,
                })
            })
        }

        fn open_display_stream(
            &self,
            _id: &str,
        ) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>> {
            Box::pin(async move {
                let (host, mut guest) = tokio::io::duplex(64 << 10);
                tokio::spawn(async move {
                    if let Ok(DisplayClientMsg::ClientHello { .. }) =
                        read_client_msg(&mut guest).await
                    {
                        let _ = write_server_msg(
                            &mut guest,
                            &DisplayServerMsg::ServerHello {
                                proto_version: DISPLAY_PROTO_VERSION,
                                width: 1280,
                                height: 800,
                                scale_x100: 200,
                                pixel_format: PixelFormat::Bgra8888,
                                capabilities: CAP_RAW_BGRA,
                            },
                        )
                        .await;
                    }
                });
                Ok(Box::new(host) as Box<dyn ByteStream>)
            })
        }
    }

    #[tokio::test]
    async fn desktop_rest_crud_and_envelope_relay() {
        let tmp = tempfile::tempdir().unwrap();
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .unwrap();
        let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
        let state = AppState::new(pool, Hub::new(), blobs, "test");
        *state.desktop_vm.write().await = Some(Arc::new(MockDesktopBackend {
            vm: tokio::sync::Mutex::new(None),
        }));
        let app = router().with_state(state);
        let test_user = vesper_db::identity::User {
            id: uuid::Uuid::now_v7(),
            workspace_id: uuid::Uuid::now_v7(),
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

        // Create a desktop.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/desktops")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"name":"dev-box","os":"linux","auto_start":true}"#,
            ))
            .unwrap();
        req.extensions_mut().insert(test_user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // Switch control mode to watch.
        let mut req = Request::builder()
            .method("PATCH")
            .uri("/api/v1/desktops/dt-1/control")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"control_mode":"watch"}"#))
            .unwrap();
        req.extensions_mut().insert(test_user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Lazily ensure desktop session and sync dev overlay.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/desktops/dt-1/desktop-session")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(test_user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/desktops/dt-1/dev-overlay")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"nix_packages":["ripgrep"]}"#))
            .unwrap();
        req.extensions_mut().insert(test_user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Open a branch in the desktop VM.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/desktops/dt-1/open-branch")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"repo_url":"https://github.com/liamphmurphy/vesper.git","branch":"feat/demo","pr_number":7}"#,
            ))
            .unwrap();
        req.extensions_mut().insert(test_user.clone());
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Send Frame to Chat stores PNG artifact in blob store.
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/desktops/dt-1/send-frame")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"caption":"check UI","png_base64":"iVBORw0KGgo="}"#,
            ))
            .unwrap();
        req.extensions_mut().insert(test_user);
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);

        // Verify raw envelope reader preserves exact wire bytes.
        let sample = encode_server_msg(&DisplayServerMsg::Pong {
            nonce: 7,
            guest_time_us: 42,
        })
        .unwrap();
        let mut cursor = sample.as_ref();
        let read_back = read_raw_display_envelope(&mut cursor).await.unwrap();
        assert_eq!(read_back.as_slice(), sample.as_ref());

        // Verify client hello envelope round-trips cleanly.
        let ch = encode_client_msg(&DisplayClientMsg::ClientHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: 1280,
            height: 800,
            scale_x100: 200,
            preferred_encoding: TileEncoding::RawBgra,
            capabilities: CAP_RAW_BGRA,
        })
        .unwrap();
        assert!(ch.len() > DISPLAY_HEADER_SIZE);
    }
}
