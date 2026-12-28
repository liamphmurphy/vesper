//! Graphical desktop VM REST routes and zero-reencode binary WebSocket display
//! bridge (`/api/v1/desktops/*`).
//!
//! `GET /api/v1/desktops/{id}/stream` upgrades to a binary WebSocket and relays
//! `PORT_DISPLAY` 6-byte envelopes (`[msg_type u8][flags u8][len u32 BE][payload]`)
//! verbatim between the native viewer (`vesper-client` / Swift `MTKView`) and the
//! runner's OS-agnostic `Box<dyn ByteStream>`.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::ws::{
    CloseFrame as AxumCloseFrame, Message as AxumWsMessage, WebSocket, WebSocketUpgrade,
};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt as _, StreamExt as _};
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::Message as TungMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as TungCloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use uuid::Uuid;
use vesper_node_proto::{TunnelOpen, TunnelProtocol};
use vesper_proto::error::ErrorCode;
use vesper_realtime::node_tunnel::{NodeTunnelError, TunnelHttpRequest, TunnelHttpResponse};
use vesper_runner::engine::desktop_vm::{
    CreateDesktopSpec, DesktopCapabilities, DesktopControlMode, DesktopDevOverlayReq,
    DesktopOpenBranchReq, DesktopOs, DesktopVmBackend, DesktopVmInfo,
};
use vesper_runner::engine::terminal_shared::{pump_display_websocket, pump_pty_websocket_until};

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
    local_only: bool,
    #[serde(default)]
    cols: u16,
    #[serde(default)]
    rows: u16,
    #[serde(default)]
    node_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DesktopNodeQuery {
    #[serde(default)]
    local_only: bool,
    #[serde(default)]
    node_id: Option<String>,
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

const DESKTOP_TUNNEL_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const DESKTOP_TUNNEL_WS_TIMEOUT: Duration = Duration::from_secs(10);

fn extract_desktop_capability_ports(capabilities: &[String]) -> Vec<u16> {
    let mut ports = Vec::new();
    for cap in capabilities {
        let lower = cap.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("desktop:port=")
            && let Ok(port) = rest.trim().parse::<u16>()
            && port > 0
            && !ports.contains(&port)
        {
            ports.push(port);
        }
    }
    ports
}

fn select_advertised_desktop_port(
    capabilities: &[String],
    header_port: Option<u16>,
) -> Option<u16> {
    let advertised = extract_desktop_capability_ports(capabilities);
    match header_port {
        Some(port) => advertised.contains(&port).then_some(port),
        None => advertised.first().copied(),
    }
}

fn resolve_remote_desktop_node(
    state: &AppState,
    workspace_id: Uuid,
    query_node_id: Option<&str>,
    headers: &HeaderMap,
) -> Option<(String, u16)> {
    let requested_node = query_node_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            headers
                .get("x-vesper-node-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let header_port = headers
        .get("x-vesper-node-port")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0);

    let connected = state.node_leases.connected_nodes(workspace_id);
    if let Some(req_id) = requested_node {
        let snap = connected.iter().find(|n| {
            n.node_id == req_id && n.admin_state == vesper_node_proto::NodeAdminState::Active
        })?;
        if !state.node_tunnels.has_node(&snap.node_id) {
            return None;
        }
        if let Some(tracked) = state
            .node_workloads
            .list_for_workspace(workspace_id)
            .into_iter()
            .find(|w| {
                w.node_id == snap.node_id
                    && w.kind == vesper_node_proto::WorkloadKind::DesktopVm
                    && w.state == vesper_node_proto::WorkloadState::Running
            })
            && let Some(port) = tracked.select_port(header_port)
        {
            return Some((snap.node_id.clone(), port));
        }
        let port = select_advertised_desktop_port(&snap.capabilities, header_port)?;
        return Some((snap.node_id.clone(), port));
    }

    if let Some(tracked) = state
        .node_workloads
        .list_for_workspace(workspace_id)
        .into_iter()
        .find(|w| {
            w.kind == vesper_node_proto::WorkloadKind::DesktopVm
                && w.state == vesper_node_proto::WorkloadState::Running
                && state.node_tunnels.has_node(&w.node_id)
        })
        && let Some(port) = tracked.select_port(header_port)
    {
        return Some((tracked.node_id, port));
    }

    connected.iter().find_map(|n| {
        if !state.node_tunnels.has_node(&n.node_id) {
            return None;
        }
        select_advertised_desktop_port(&n.capabilities, header_port).map(|p| (n.node_id.clone(), p))
    })
}

fn is_hop_by_hop_desktop_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-authenticate")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("upgrade")
        || name.eq_ignore_ascii_case("content-length")
        || name.eq_ignore_ascii_case("host")
        || name.eq_ignore_ascii_case("x-vesper-node-id")
        || name.eq_ignore_ascii_case("x-vesper-node-port")
}

fn map_desktop_tunnel_err(err: NodeTunnelError) -> ApiError {
    match err {
        NodeTunnelError::NodeNotConnected(_) | NodeTunnelError::NodeDisconnected(_) => {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Internal,
                err.to_string(),
            )
        }
        NodeTunnelError::OpenTimeout { .. } => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            err.to_string(),
        ),
        other => ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            other.to_string(),
        ),
    }
}

fn desktop_tunnel_resp_to_axum(resp: TunnelHttpResponse) -> Response {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out = Response::new(Body::from(resp.body));
    *out.status_mut() = status;
    for (name, val) in resp.headers {
        if is_hop_by_hop_desktop_header(&name)
            || vesper_http_base::proxy_headers::is_vesper_set_cookie(&name, &val)
        {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            axum::http::header::HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&val),
        ) {
            out.headers_mut().append(hn, hv);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
async fn proxy_desktop_http(
    state: &AppState,
    node_id: &str,
    port: u16,
    workload_id: Option<String>,
    method: Method,
    path_and_query: String,
    headers: &HeaderMap,
    body: Vec<u8>,
) -> Result<Response, ApiError> {
    let mut fwd_headers = Vec::new();
    fwd_headers.push(("Host".to_owned(), format!("127.0.0.1:{port}")));
    for (name, val) in headers {
        let n = name.as_str();
        if is_hop_by_hop_desktop_header(n) {
            continue;
        }
        if let Ok(v) = val.to_str()
            && let Some(v) = vesper_http_base::proxy_headers::forward_header_value(n, v)
        {
            fwd_headers.push((n.to_owned(), v));
        }
    }
    let req = TunnelHttpRequest {
        method: method.as_str().to_owned(),
        path_and_query: path_and_query.clone(),
        headers: fwd_headers,
        body,
    };
    let open = TunnelOpen {
        tunnel_id: format!("dt-http-{}", Uuid::now_v7()),
        workload_id,
        run_id: None,
        protocol: TunnelProtocol::Http,
        target_host: "127.0.0.1".to_owned(),
        target_port: port,
        path: Some(path_and_query),
    };
    let resp = state
        .node_tunnels
        .proxy_http(node_id, open, &req, DESKTOP_TUNNEL_HTTP_TIMEOUT)
        .await
        .map_err(map_desktop_tunnel_err)?;
    Ok(desktop_tunnel_resp_to_axum(resp))
}

#[allow(clippy::too_many_arguments)]
async fn proxy_desktop_ws(
    state: &AppState,
    node_id: &str,
    port: u16,
    desktop_id: String,
    protocol: TunnelProtocol,
    path_and_query: String,
    headers: &HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let grant = super::terminal_access::Grant::read(state, headers)?;
    let connection = state
        .node_leases
        .connection_id(node_id)
        .ok_or_else(no_desktop_backend_err)?;
    let ws_url = format!("ws://127.0.0.1:{port}{path_and_query}");
    let mut upstream_req = ws_url.into_client_request().map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid desktop WebSocket URI: {e}"),
        )
    })?;
    if let Some(proto) = headers.get(header::SEC_WEBSOCKET_PROTOCOL) {
        upstream_req
            .headers_mut()
            .insert(header::SEC_WEBSOCKET_PROTOCOL, proto.clone());
    }

    let open = TunnelOpen {
        tunnel_id: format!("dt-ws-{}", Uuid::now_v7()),
        workload_id: Some(desktop_id),
        run_id: None,
        protocol,
        target_host: "127.0.0.1".to_owned(),
        target_port: port,
        path: Some(path_and_query),
    };
    let stream = state
        .node_tunnels
        .open_tunnel(node_id, open, DESKTOP_TUNNEL_WS_TIMEOUT)
        .await
        .map_err(map_desktop_tunnel_err)?;

    let (upstream, upstream_resp) = tokio::time::timeout(
        DESKTOP_TUNNEL_WS_TIMEOUT,
        tokio_tungstenite::client_async(upstream_req, stream),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            "remote desktop WebSocket handshake timed out",
        )
    })?
    .map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("remote desktop WebSocket upgrade failed: {e}"),
        )
    })?;

    let mut upgrade = ws;
    if let Some(proto) = upstream_resp
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
    {
        upgrade = upgrade.protocols([proto.to_owned()]);
    }
    let state = state.clone();
    let node = node_id.to_owned();
    Ok(upgrade.on_upgrade(move |client| async move {
        let revoked = async {
            while state.node_leases.connection_id(&node) == Some(connection)
                && state
                    .node_leases
                    .connected_node(&node)
                    .is_some_and(|n| n.admin_state == vesper_node_proto::NodeAdminState::Active)
            {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        };
        tokio::select! {biased;
            ()=revoked=>{},
            ()=grant.guard(state.clone(),pump_remote_desktop_ws(client,upstream))=>{}
        }
    }))
}

async fn pump_remote_desktop_ws<S>(
    client: WebSocket,
    upstream: tokio_tungstenite::WebSocketStream<S>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();

    let c2u = async {
        while let Some(Ok(msg)) = client_rx.next().await {
            let out = match msg {
                AxumWsMessage::Text(t) => TungMessage::Text(t.as_str().to_owned().into()),
                AxumWsMessage::Binary(b) => TungMessage::Binary(b),
                AxumWsMessage::Ping(p) => TungMessage::Ping(p),
                AxumWsMessage::Pong(p) => TungMessage::Pong(p),
                AxumWsMessage::Close(cf) => {
                    let close = cf.map(|f| TungCloseFrame {
                        code: CloseCode::from(f.code),
                        reason: f.reason.as_str().to_owned().into(),
                    });
                    let _ = upstream_tx.send(TungMessage::Close(close)).await;
                    break;
                }
            };
            if upstream_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = upstream_tx.close().await;
    };

    let u2c = async {
        while let Some(Ok(msg)) = upstream_rx.next().await {
            let out = match msg {
                TungMessage::Text(t) => AxumWsMessage::Text(t.as_str().to_owned().into()),
                TungMessage::Binary(b) => AxumWsMessage::Binary(b),
                TungMessage::Ping(p) => AxumWsMessage::Ping(p),
                TungMessage::Pong(p) => AxumWsMessage::Pong(p),
                TungMessage::Close(cf) => {
                    let close = cf.map(|f| AxumCloseFrame {
                        code: f.code.into(),
                        reason: f.reason.as_str().to_owned().into(),
                    });
                    let _ = client_tx.send(AxumWsMessage::Close(close)).await;
                    break;
                }
                TungMessage::Frame(_) => continue,
            };
            if client_tx.send(out).await.is_err() {
                break;
            }
        }
        let _ = client_tx.close().await;
    };

    tokio::select! {
        () = c2u => {}
        () = u2c => {}
    }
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

fn parse_desktop_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, e.to_string()))
}

fn no_desktop_backend_err() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Internal,
        "desktop microVM backend is not active (requires the local microVM runner)",
    )
}

/// Empty string explicitly denotes the server's own desktop backend.
/// Never silently substitute another runner for an explicit destination.
pub(super) async fn terminal_nodes(state: &AppState, workspace: Uuid) -> Vec<String> {
    let mut nodes = Vec::new();
    if get_backend(state).await.is_some() {
        nodes.push(String::new());
    }
    for node in state.node_leases.connected_nodes(workspace) {
        if resolve_remote_desktop_node(state, workspace, Some(&node.node_id), &HeaderMap::new())
            .is_some()
        {
            nodes.push(node.node_id);
        }
    }
    nodes
}

async fn list_desktops(
    State(state): State<AppState>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let backend = if q.node_id.is_none() {
        get_backend(&state).await
    } else {
        None
    };
    let Some(backend) = backend else {
        if q.local_only {
            return Err(no_desktop_backend_err());
        }
        if let Some((node_id, port)) =
            resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
        {
            let pq = uri
                .path_and_query()
                .map_or_else(|| "/api/v1/desktops".to_owned(), |p| p.as_str().to_owned());
            return proxy_desktop_http(
                &state,
                &node_id,
                port,
                None,
                Method::GET,
                pq,
                &headers,
                Vec::new(),
            )
            .await;
        }
        return Ok(Json(DesktopListResp {
            capabilities: DesktopCapabilities {
                available: false,
                has_desktop_image: false,
                supported_os: vec![DesktopOs::Linux],
                planned_os: vec![DesktopOs::MacOS, DesktopOs::Windows],
                note: Some("Start Vesper with the local microVM runner to launch desktops.".into()),
            },
            desktops: Vec::new(),
        })
        .into_response());
    };
    let capabilities = backend.capabilities();
    let desktops = backend.list_desktops().await;
    Ok(Json(DesktopListResp {
        capabilities,
        desktops,
    })
    .into_response())
}

async fn create_desktop(
    State(state): State<AppState>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let mut spec: CreateDesktopSpec = parse_desktop_json(&body)?;
    if spec.overlay_bytes == 0 {
        let default_gb = vesper_core::space_resources::server_default_desktop_overlay_gb();
        let space_uuid = spec
            .space_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let chat_uuid = spec
            .chat_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let eff = if space_uuid.is_some() {
            vesper_runner::store::chat::resolve_effective_space_resources(
                &state.pool,
                space_uuid,
                default_gb,
            )
            .await
        } else {
            vesper_runner::store::chat::resolve_effective_chat_resources(
                &state.pool,
                chat_uuid,
                default_gb,
            )
            .await
        };
        spec.overlay_bytes = eff.desktop_overlay_bytes;
    }
    if let Some(backend) = get_backend(&state).await {
        let info = backend
            .create_desktop(spec)
            .await
            .map_err(map_backend_err)?;
        return Ok((StatusCode::CREATED, Json(info)).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri
        .path_and_query()
        .map_or_else(|| "/api/v1/desktops".to_owned(), |p| p.as_str().to_owned());
    let forward_body = serde_json::to_vec(&spec).unwrap_or_else(|_| body.to_vec());
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        None,
        Method::POST,
        pq,
        &headers,
        forward_body,
    )
    .await
}

async fn get_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let info = backend.get_desktop(&id).await.ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                format!("desktop {id} not found"),
            )
        })?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::GET,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn delete_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        backend.delete_desktop(&id).await.map_err(map_backend_err)?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::DELETE,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn start_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let info = backend.start_desktop(&id).await.map_err(map_backend_err)?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        if let Some(node) = state
            .node_leases
            .connected_nodes(user.workspace_id)
            .into_iter()
            .find(|n| {
                n.pinned_chat_id.is_none()
                    && n.admin_state == vesper_node_proto::NodeAdminState::Active
            })
        {
            let spec = vesper_node_proto::WorkloadSpec {
                workload_id: format!("desktop:{id}"),
                workspace_id: user.workspace_id.to_string(),
                kind: vesper_node_proto::WorkloadKind::DesktopVm,
                run_id: None,
                config: serde_json::json!({ "desktop_id": id }),
                env: std::collections::BTreeMap::new(),
                exposed_ports: Vec::new(),
            };
            if let Ok(tracked) = state
                .node_workloads
                .manage_and_wait(
                    &state.node_leases,
                    &node.node_id,
                    vesper_node_proto::WorkloadAction::Start,
                    spec,
                    Duration::from_secs(30),
                )
                .await
            {
                return Ok(Json(serde_json::json!({
                    "id": id,
                    "state": format!("{:?}", tracked.state).to_lowercase(),
                    "endpoints": tracked.endpoints,
                    "message": tracked.message,
                }))
                .into_response());
            }
        }
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/start"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn stop_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let info = backend.stop_desktop(&id).await.map_err(map_backend_err)?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        if let Some(tracked_existing) = state
            .node_workloads
            .get(&format!("desktop:{id}"))
            .filter(|w| w.workspace_id == user.workspace_id)
        {
            let spec = vesper_node_proto::WorkloadSpec {
                workload_id: format!("desktop:{id}"),
                workspace_id: user.workspace_id.to_string(),
                kind: vesper_node_proto::WorkloadKind::DesktopVm,
                run_id: None,
                config: serde_json::json!({ "desktop_id": id }),
                env: std::collections::BTreeMap::new(),
                exposed_ports: Vec::new(),
            };
            if let Ok(tracked) = state
                .node_workloads
                .manage_and_wait(
                    &state.node_leases,
                    &tracked_existing.node_id,
                    vesper_node_proto::WorkloadAction::Stop,
                    spec,
                    Duration::from_secs(30),
                )
                .await
            {
                return Ok(Json(serde_json::json!({
                    "id": id,
                    "state": format!("{:?}", tracked.state).to_lowercase(),
                    "endpoints": tracked.endpoints,
                    "message": tracked.message,
                }))
                .into_response());
            }
        }
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/stop"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn set_control_mode(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let req: ControlModeReq = parse_desktop_json(&body)?;
        let info = backend
            .set_control_mode(&id, req.control_mode)
            .await
            .map_err(map_backend_err)?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/control"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::PATCH,
        pq,
        &headers,
        body.to_vec(),
    )
    .await
}

async fn create_snapshot(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let req: CreateSnapshotReq = parse_desktop_json(&body)?;
        let snap = backend
            .create_snapshot(&id, req.name)
            .await
            .map_err(map_backend_err)?;
        return Ok((StatusCode::CREATED, Json(snap)).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/snapshots"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        body.to_vec(),
    )
    .await
}

async fn restore_snapshot(
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(String, String)>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let info = backend
            .restore_snapshot(&id, &snapshot_id)
            .await
            .map_err(map_backend_err)?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/snapshots/{snapshot_id}/restore"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn ensure_desktop_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let info = backend
            .ensure_desktop_session(&id)
            .await
            .map_err(map_backend_err)?;
        return Ok(Json(info).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/desktop-session"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn sync_dev_overlay(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let req: DesktopDevOverlayReq = parse_desktop_json(&body)?;
        let res = backend
            .sync_dev_overlay(&id, req)
            .await
            .map_err(map_backend_err)?;
        return Ok(Json(res).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/dev-overlay"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        body.to_vec(),
    )
    .await
}

async fn open_branch(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let req: DesktopOpenBranchReq = parse_desktop_json(&body)?;
        let res = backend
            .open_branch(&id, req)
            .await
            .map_err(map_backend_err)?;
        return Ok(Json(res).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/open-branch"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        body.to_vec(),
    )
    .await
}

async fn pty_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<PtyQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let grant = super::terminal_access::Grant::read(&state, &headers)?;
    if q.node_id.is_none()
        && let Some(backend) = get_backend(&state).await
    {
        let pty = backend
            .open_pty(&id, q.cols, q.rows)
            .await
            .map_err(map_backend_err)?;
        return Ok(ws.on_upgrade(move |socket| {
            pump_pty_websocket_until(socket, pty, grant.revoked(state))
        }));
    }
    if q.local_only {
        return Err(no_desktop_backend_err());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/pty?cols={}&rows={}", q.cols, q.rows),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_ws(
        &state,
        &node_id,
        port,
        id,
        TunnelProtocol::Pty,
        pq,
        &headers,
        ws,
    )
    .await
}

async fn screenshot_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let frame = backend
            .capture_frame_png(&id)
            .await
            .map_err(map_backend_err)?;
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
        return Ok((StatusCode::OK, resp_headers, frame.png_bytes).into_response());
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/screenshot"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_http(
        &state,
        &node_id,
        port,
        Some(id),
        Method::POST,
        pq,
        &headers,
        Vec::new(),
    )
    .await
}

async fn send_frame_to_chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    body: Bytes,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let Some(backend) = get_backend(&state).await else {
        let Some((node_id, port)) =
            resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
        else {
            return Err(no_desktop_backend_err());
        };
        let pq = uri.path_and_query().map_or_else(
            || format!("/api/v1/desktops/{id}/send-frame"),
            |p| p.as_str().to_owned(),
        );
        return proxy_desktop_http(
            &state,
            &node_id,
            port,
            Some(id),
            Method::POST,
            pq,
            &headers,
            body.to_vec(),
        )
        .await;
    };
    let req: SendFrameReq = parse_desktop_json(&body)?;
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
    )
        .into_response())
}

async fn stream_desktop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DesktopNodeQuery>,
    uri: Uri,
    headers: HeaderMap,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    if let Some(backend) = get_backend(&state).await {
        let stream = backend
            .open_display_stream(&id)
            .await
            .map_err(map_backend_err)?;
        return Ok(ws.on_upgrade(move |socket| pump_display_websocket(socket, stream)));
    }
    let Some((node_id, port)) =
        resolve_remote_desktop_node(&state, user.workspace_id, q.node_id.as_deref(), &headers)
    else {
        return Err(no_desktop_backend_err());
    };
    let pq = uri.path_and_query().map_or_else(
        || format!("/api/v1/desktops/{id}/stream"),
        |p| p.as_str().to_owned(),
    );
    proxy_desktop_ws(
        &state,
        &node_id,
        port,
        id,
        TunnelProtocol::WebSocket,
        pq,
        &headers,
        ws,
    )
    .await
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
    use vesper_runner::engine::desktop_vm::{
        DesktopMode, DesktopScriptResult, DesktopSnapshotInfo, DesktopTransportKind, DesktopVmState,
    };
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
                    overlay_bytes: spec.overlay_bytes,
                    nix_packages: spec.nix_packages,
                    host_shares: spec.host_shares,
                    auth_profile_ids: spec.auth_profile_ids,
                    mirror_host_auth: spec.mirror_host_auth,
                    chat_id: spec.chat_id,
                    space_id: spec.space_id,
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

    #[tokio::test]
    async fn resolve_remote_desktop_node_enforces_workspace_membership_and_advertised_ports() {
        use vesper_node_proto::{
            ClientFrame, NodeAdminState, NodeDiskStats, NodePowerState,
            RUNNER_NODE_PROTOCOL_VERSION,
        };
        use vesper_realtime::node_lease::NodeRegistration;

        let tmp = tempfile::tempdir().unwrap();
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .unwrap();
        let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
        let state = AppState::new(pool, Hub::new(), blobs, "test");

        let ws_a = Uuid::now_v7();
        let ws_b = Uuid::now_v7();

        // Orphan tunnel entry without a NodeLeaseCoordinator snapshot must fail closed.
        let (orphan_ctrl, _orphan_ctrl_rx) = tokio::sync::mpsc::channel(4);
        let (orphan_bin, _orphan_bin_rx) = tokio::sync::mpsc::channel(4);
        state
            .node_tunnels
            .register_node("node-orphan", orphan_ctrl, orphan_bin);

        let mut forged_headers = HeaderMap::new();
        forged_headers.insert("x-vesper-node-id", "node-orphan".parse().unwrap());
        forged_headers.insert("x-vesper-node-port", "5432".parse().unwrap());
        assert_eq!(
            resolve_remote_desktop_node(&state, ws_a, None, &forged_headers),
            None
        );

        // Register a real node in workspace A advertising `desktop:port=9100`.
        let hello = ClientFrame::NodeHello {
            protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
            node_id: "node-ws-a".into(),
            name: "WS A Desktop Node".into(),
            hostname: "ws-a.local".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["bwrap".into()],
            capabilities: vec!["desktop:port=9100".into()],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            tailscale_addrs: Vec::new(),
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "0.2.0".into(),
            pinned_chat_id: None,
            running_leases: Vec::new(),
            fresh_boot: false,
        };
        let reg =
            NodeRegistration::from_hello(ws_a, NodeAdminState::Active, false, &hello).unwrap();
        let _handle = state.node_leases.register_node(reg).unwrap();
        let (ctrl_tx, _ctrl_rx) = tokio::sync::mpsc::channel(4);
        let (bin_tx, _bin_rx) = tokio::sync::mpsc::channel(4);
        state
            .node_tunnels
            .register_node("node-ws-a", ctrl_tx, bin_tx);

        // Workspace B cannot resolve workspace A's desktop node.
        let mut ws_b_headers = HeaderMap::new();
        ws_b_headers.insert("x-vesper-node-id", "node-ws-a".parse().unwrap());
        assert_eq!(
            resolve_remote_desktop_node(&state, ws_b, None, &ws_b_headers),
            None
        );

        // Workspace A cannot override to an unadvertised port (e.g. SSH 22).
        let mut unadvertised_port = HeaderMap::new();
        unadvertised_port.insert("x-vesper-node-id", "node-ws-a".parse().unwrap());
        unadvertised_port.insert("x-vesper-node-port", "22".parse().unwrap());
        assert_eq!(
            resolve_remote_desktop_node(&state, ws_a, None, &unadvertised_port),
            None
        );

        // Workspace A resolves the advertised capability port cleanly.
        assert_eq!(
            resolve_remote_desktop_node(&state, ws_a, Some("node-ws-a"), &HeaderMap::new()),
            Some(("node-ws-a".to_string(), 9100))
        );
    }
}
