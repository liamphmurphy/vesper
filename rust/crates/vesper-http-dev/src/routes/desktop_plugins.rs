//! Desktop plugin bridge WebSocket and host presence routes (`desktop_stdio`).
//!
//! - `GET /api/v1/desktop-plugins/ws` — authenticated bidirectional WebSocket
//!   connecting a desktop Vesper host to [`vesper_comms::connectors::DesktopPluginBridge`].
//! - `GET /api/v1/desktop-plugins/hosts` — lists connected desktop hosts for the
//!   acting user.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use uuid::Uuid;
use vesper_comms::connectors::{
    DesktopClientFrame, DesktopServerFrame, Service as ConnectorsService,
};
use vesper_http_comms::routes::comms::connectors_service;
use vesper_realtime::hub::Hub;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[("GET", "/desktop-plugins/hosts")];

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/desktop-plugins/ws", get(ws_handler))
        .route(
            "/api/v1/desktop-plugins/hosts",
            get(list_desktop_plugin_hosts),
        )
}

async fn ws_handler(
    State(state): State<AppState>,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let svc = connectors_service(&state)?;
    let ws_id = user.workspace_id;
    let user_id = user.id;
    let hub = state.hub.clone();
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, ws_id, user_id, svc, hub)))
}

async fn handle_socket(
    socket: WebSocket,
    ws_id: Uuid,
    user_id: Uuid,
    svc: Arc<ConnectorsService>,
    hub: Hub,
) {
    // `register_session` immediately enqueues `DesktopServerFrame::Welcome { session_id }`.
    let (session_id, mut out_rx) = svc.desktop_bridge.register_session(
        ws_id,
        user_id,
        String::new(),
        String::new(),
        String::new(),
    );

    let (mut ws_tx, mut ws_rx) = socket.split();

    loop {
        tokio::select! {
            maybe_out = out_rx.recv() => {
                let Some(frame) = maybe_out else {
                    break;
                };
                if send_frame(&mut ws_tx, &frame).await.is_err() {
                    break;
                }
            }
            maybe_in = ws_rx.next() => {
                match maybe_in {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<DesktopClientFrame>(text.as_str()) {
                            Ok(frame) => {
                                let is_hello = matches!(frame, DesktopClientFrame::Hello { .. });
                                svc.desktop_bridge.handle_client_frame(session_id, frame);
                                if is_hello {
                                    hub.publish(&json!({
                                        "type": "connectors.updated",
                                        "workspace_id": ws_id.to_string(),
                                    }));
                                }
                            }
                            Err(err) => {
                                tracing::debug!(
                                    %session_id,
                                    %err,
                                    "ignoring malformed desktop plugin client frame"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    svc.desktop_bridge.unregister_session(session_id);
    hub.publish(&json!({
        "type": "connectors.updated",
        "workspace_id": ws_id.to_string(),
    }));
}

async fn send_frame(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    frame: &DesktopServerFrame,
) -> Result<(), axum::Error> {
    let raw = match serde_json::to_string(frame) {
        Ok(s) => s,
        Err(err) => {
            tracing::error!(%err, "serialize desktop plugin server frame");
            return Ok(());
        }
    };
    ws_tx.send(Message::Text(raw.into())).await
}

async fn list_desktop_plugin_hosts(
    State(state): State<AppState>,
    ext: Extensions,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let hosts = connectors_service(&state)?
        .desktop_bridge
        .list_hosts(user.workspace_id, user.id);
    Ok(json_response(StatusCode::OK, &json!({ "hosts": hosts })))
}
