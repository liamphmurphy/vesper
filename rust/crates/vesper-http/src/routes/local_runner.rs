//! WebSocket local-runner handshake (`GET /api/v1/chats/{id}/local-runner`).

use std::sync::Arc;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::get;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_proto::local_runner::{ClientFrame, LOCAL_RUNNER_WS_PATH, ServerFrame};
use vesper_realtime::hub::Hub;
use vesper_realtime::local_lease::{
    LeaseError, LeaseHandle, LocalLeaseCoordinator, LocalRunnerInfo, TurnCompletion,
};
use vesper_runner::store::chat as q_chat;

use crate::error::ApiError;
use crate::{AppState, acting_user};

pub fn router() -> Router<AppState> {
    Router::new().route(LOCAL_RUNNER_WS_PATH, get(ws_handler))
}

async fn ws_handler(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let user = acting_user(&ext)?;
    let chat_id = Uuid::parse_str(&raw_id).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid chat id",
        )
    })?;

    let chat = q_chat::get_chat_session(&state.pool, chat_id, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get chat session", e))?;
    match chat {
        Some(c) if c.created_by == user.id => {}
        _ => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "chat not found",
            ));
        }
    }

    let leases = Arc::clone(&state.local_leases);
    let hub = state.hub.clone();
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, chat_id, leases, hub)))
}

async fn handle_socket(
    socket: WebSocket,
    chat_id: Uuid,
    leases: Arc<LocalLeaseCoordinator>,
    hub: Hub,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let Some(handle) = register_session(&mut ws_tx, &mut ws_rx, chat_id, &leases).await else {
        return;
    };

    let lease_id = handle.lease_id;
    let mut lease_rx = handle.rx;

    loop {
        tokio::select! {
            maybe_out = lease_rx.recv() => {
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
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Binary(_))) => {
                        let _ = send_error(
                            &mut ws_tx,
                            "invalid_frame",
                            "binary frames are not supported",
                        )
                        .await;
                    }
                    Some(Ok(Message::Text(text))) => {
                        if handle_client_text(
                            &mut ws_tx,
                            chat_id,
                            &leases,
                            &hub,
                            text.as_str(),
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        }
    }

    let orphaned = leases.unregister(chat_id, &lease_id);
    if !orphaned.is_empty() {
        tracing::warn!(
            %chat_id,
            %lease_id,
            ?orphaned,
            "local runner disconnected with active turns"
        );
    }
}

async fn register_session(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    ws_rx: &mut SplitStream<WebSocket>,
    chat_id: Uuid,
    leases: &LocalLeaseCoordinator,
) -> Option<LeaseHandle> {
    while let Some(msg) = ws_rx.next().await {
        match msg {
            Err(_) | Ok(Message::Close(_)) => return None,
            Ok(Message::Ping(payload)) => {
                if ws_tx.send(Message::Pong(payload)).await.is_err() {
                    return None;
                }
            }
            Ok(Message::Pong(_)) => {}
            Ok(Message::Binary(_)) => {
                let _ = send_error(ws_tx, "invalid_frame", "binary frames are not supported").await;
                let _ = close_ws(ws_tx, 1003, "binary not supported").await;
                return None;
            }
            Ok(Message::Text(text)) => {
                let frame: ClientFrame = match serde_json::from_str(text.as_str()) {
                    Ok(f) => f,
                    Err(e) => {
                        let _ =
                            send_error(ws_tx, "invalid_frame", &format!("invalid frame: {e}"))
                                .await;
                        let _ = close_ws(ws_tx, 1008, "invalid frame").await;
                        return None;
                    }
                };
                match frame {
                    ClientFrame::Register {
                        runner_id,
                        cwd,
                        git_root,
                        hostname,
                        backends,
                    } => {
                        let info = LocalRunnerInfo {
                            runner_id,
                            cwd,
                            git_root,
                            hostname,
                            backends,
                        };
                        match leases.register(chat_id, info) {
                            Ok(handle) => {
                                let granted = ServerFrame::LeaseGranted {
                                    lease_id: handle.lease_id.clone(),
                                    chat_id: chat_id.to_string(),
                                    ttl_sec: handle.ttl_sec,
                                };
                                if send_frame(ws_tx, &granted).await.is_err() {
                                    leases.unregister(chat_id, &handle.lease_id);
                                    return None;
                                }
                                return Some(handle);
                            }
                            Err(err) => {
                                let _ =
                                    send_error(ws_tx, lease_error_code(&err), &err.to_string())
                                        .await;
                                let _ = close_ws(ws_tx, 1008, "lease rejected").await;
                                return None;
                            }
                        }
                    }
                    _ => {
                        let _ = send_error(
                            ws_tx,
                            "not_registered",
                            "expected register frame first",
                        )
                        .await;
                        let _ = close_ws(ws_tx, 1008, "not registered").await;
                        return None;
                    }
                }
            }
        }
    }
    None
}

async fn handle_client_text(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    chat_id: Uuid,
    leases: &LocalLeaseCoordinator,
    hub: &Hub,
    text: &str,
) -> Result<(), axum::Error> {
    let frame: ClientFrame = match serde_json::from_str(text) {
        Ok(f) => f,
        Err(e) => {
            return send_error(ws_tx, "invalid_frame", &format!("invalid frame: {e}")).await;
        }
    };

    match frame {
        ClientFrame::Register { .. } => {
            send_error(ws_tx, "already_registered", "session is already registered").await
        }
        ClientFrame::Heartbeat { lease_id } => match leases.heartbeat(chat_id, &lease_id) {
            Ok(ttl_sec) => send_frame(ws_tx, &ServerFrame::HeartbeatAck { lease_id, ttl_sec }).await,
            Err(err) => send_error(ws_tx, lease_error_code(&err), &err.to_string()).await,
        },
        ClientFrame::TurnAccept { turn_id, lease_id } => {
            if let Err(err) = leases.accept_turn(chat_id, &lease_id, &turn_id) {
                return send_error(ws_tx, lease_error_code(&err), &err.to_string()).await;
            }
            Ok(())
        }
        ClientFrame::TurnReject {
            turn_id,
            lease_id,
            reason,
        } => {
            tracing::debug!(%chat_id, %turn_id, %reason, "local runner rejected turn");
            if let Err(err) = leases.reject_turn(chat_id, &lease_id, &turn_id) {
                return send_error(ws_tx, lease_error_code(&err), &err.to_string()).await;
            }
            Ok(())
        }
        ClientFrame::TurnEvents {
            turn_id,
            lease_id,
            seq,
            events,
        } => match leases.record_turn_events(
            chat_id,
            &lease_id,
            &turn_id,
            seq,
            &events,
            Some(hub),
        ) {
            Ok(outcome) => {
                send_frame(
                    ws_tx,
                    &ServerFrame::TurnEventsAck {
                        turn_id,
                        seq: outcome.seq,
                        accepted: outcome.accepted,
                    },
                )
                .await
            }
            Err(err) => send_error(ws_tx, lease_error_code(&err), &err.to_string()).await,
        },
        ClientFrame::TurnComplete {
            turn_id,
            lease_id,
            session_id,
            usage,
            final_text,
            error,
        } => {
            let completion = TurnCompletion {
                chat_id,
                turn_id,
                session_id,
                usage,
                final_text,
                error,
            };
            if let Err(err) = leases.complete_turn(chat_id, &lease_id, completion, Some(hub)) {
                return send_error(ws_tx, lease_error_code(&err), &err.to_string()).await;
            }
            Ok(())
        }
        ClientFrame::PolicyDecision {
            turn_id,
            call_id,
            decision,
        } => {
            tracing::debug!(
                %chat_id,
                %turn_id,
                %call_id,
                ?decision,
                "received local runner policy decision"
            );
            Ok(())
        }
    }
}

fn lease_error_code(err: &LeaseError) -> &'static str {
    match err {
        LeaseError::AlreadyLeased(_) => "already_leased",
        LeaseError::InvalidLease(_) => "invalid_lease",
        LeaseError::NoActiveLease(_) => "no_active_lease",
        LeaseError::TurnAlreadyClaimed(_) => "turn_already_claimed",
        LeaseError::ChannelClosed(_) => "channel_closed",
    }
}

async fn send_frame(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    frame: &ServerFrame,
) -> Result<(), axum::Error> {
    let raw = match serde_json::to_string(frame) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(err = %e, "serialize local runner frame");
            return Ok(());
        }
    };
    ws_tx.send(Message::Text(raw.into())).await
}

async fn send_error(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    code: &str,
    message: &str,
) -> Result<(), axum::Error> {
    send_frame(
        ws_tx,
        &ServerFrame::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        },
    )
    .await
}

async fn close_ws(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    code: u16,
    reason: &'static str,
) -> Result<(), axum::Error> {
    ws_tx
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::time::Duration;
    use tokio::net::TcpListener;
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as ClientMsg;
    use vesper_proto::local_runner::{LocalPolicyMode, LocalTurnEvent, TurnOfferPayload};

    async fn spawn_ws_server(
        leases: Arc<LocalLeaseCoordinator>,
        hub: Hub,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            LOCAL_RUNNER_WS_PATH,
            get(move |Path(chat_id): Path<Uuid>, ws: WebSocketUpgrade| {
                let leases = Arc::clone(&leases);
                let hub = hub.clone();
                async move {
                    ws.on_upgrade(move |socket| handle_socket(socket, chat_id, leases, hub))
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, task)
    }

    fn register_frame(runner_id: &str) -> ClientMsg {
        let frame = ClientFrame::Register {
            runner_id: runner_id.into(),
            cwd: "/workspace".into(),
            git_root: Some("/workspace".into()),
            hostname: "test-host".into(),
            backends: vec!["claude".into()],
        };
        ClientMsg::Text(serde_json::to_string(&frame).unwrap().into())
    }

    async fn read_server_frame(
        stream: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> ServerFrame {
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
                .await
                .expect("timed out waiting for server frame")
                .expect("stream ended")
                .expect("ws error");
            if let ClientMsg::Text(t) = msg {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn ws_handshake_lease_heartbeat_conflict_forwarding_and_release() {
        let leases = Arc::new(LocalLeaseCoordinator::new(Duration::from_secs(30)));
        let hub = Hub::new();
        let (addr, server_task) = spawn_ws_server(Arc::clone(&leases), hub).await;

        let chat_id = Uuid::now_v7();
        let url = format!("ws://{addr}/api/v1/chats/{chat_id}/local-runner");

        // 1. First runner connects and registers -> receives LeaseGranted.
        let (mut ws1, _) = connect_async(&url).await.unwrap();
        ws1.send(register_frame("runner-1")).await.unwrap();
        let lease_id = match read_server_frame(&mut ws1).await {
            ServerFrame::LeaseGranted {
                lease_id,
                chat_id: granted_chat,
                ttl_sec,
            } => {
                assert_eq!(granted_chat, chat_id.to_string());
                assert_eq!(ttl_sec, 30);
                lease_id
            }
            other => panic!("expected LeaseGranted, got {other:?}"),
        };
        assert!(leases.has_active_lease(chat_id));

        // 2. Heartbeat -> receives HeartbeatAck.
        let hb = ClientFrame::Heartbeat {
            lease_id: lease_id.clone(),
        };
        ws1.send(ClientMsg::Text(serde_json::to_string(&hb).unwrap().into()))
            .await
            .unwrap();
        match read_server_frame(&mut ws1).await {
            ServerFrame::HeartbeatAck {
                lease_id: ack_id,
                ttl_sec,
            } => {
                assert_eq!(ack_id, lease_id);
                assert_eq!(ttl_sec, 30);
            }
            other => panic!("expected HeartbeatAck, got {other:?}"),
        }

        // 3. Second distinct runner connects for the same chat -> rejected with already_leased.
        let (mut ws2, _) = connect_async(&url).await.unwrap();
        ws2.send(register_frame("runner-2")).await.unwrap();
        match read_server_frame(&mut ws2).await {
            ServerFrame::Error { code, .. } => assert_eq!(code, "already_leased"),
            other => panic!("expected already_leased Error, got {other:?}"),
        }

        // 4. Server-initiated TurnOffer, Steer, Interrupt are forwarded to ws1.
        let offer = TurnOfferPayload {
            turn_id: "turn-1".into(),
            run_id: "run-1".into(),
            backend: "claude".into(),
            model: None,
            prompt: "hello".into(),
            system_append: None,
            mcp_url: None,
            mcp_token: None,
            scopes: vec![],
            resume_session_id: None,
            policy_mode: LocalPolicyMode::InteractivePrompt,
        };
        leases.offer_turn(chat_id, offer.clone()).await.unwrap();
        assert_eq!(read_server_frame(&mut ws1).await, ServerFrame::TurnOffer(offer));

        leases
            .steer_turn(chat_id, "turn-1".into(), "focus on tests".into())
            .await
            .unwrap();
        assert_eq!(
            read_server_frame(&mut ws1).await,
            ServerFrame::Steer {
                turn_id: "turn-1".into(),
                message: "focus on tests".into(),
            }
        );

        leases
            .interrupt_turn(chat_id, "turn-1".into())
            .await
            .unwrap();
        assert_eq!(
            read_server_frame(&mut ws1).await,
            ServerFrame::Interrupt {
                turn_id: "turn-1".into(),
            }
        );

        // 5. TurnEvents -> receives TurnEventsAck.
        let ev_frame = ClientFrame::TurnEvents {
            turn_id: "turn-1".into(),
            lease_id: lease_id.clone(),
            seq: 1,
            events: vec![LocalTurnEvent::TextDelta { delta: "hi".into() }],
        };
        ws1.send(ClientMsg::Text(
            serde_json::to_string(&ev_frame).unwrap().into(),
        ))
        .await
        .unwrap();
        assert_eq!(
            read_server_frame(&mut ws1).await,
            ServerFrame::TurnEventsAck {
                turn_id: "turn-1".into(),
                seq: 1,
                accepted: true,
            }
        );

        // 6. Clean disconnect releases the lease so a new runner can acquire it.
        ws1.close(None).await.unwrap();
        let released = tokio::time::timeout(Duration::from_secs(2), async {
            while leases.has_active_lease(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(released.is_ok(), "lease was not released on disconnect");

        let (mut ws3, _) = connect_async(&url).await.unwrap();
        ws3.send(register_frame("runner-2")).await.unwrap();
        assert!(matches!(
            read_server_frame(&mut ws3).await,
            ServerFrame::LeaseGranted { .. }
        ));
        ws3.close(None).await.unwrap();

        server_task.abort();
    }
}
