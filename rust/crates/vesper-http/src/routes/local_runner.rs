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
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_proto::local_runner::{ClientFrame, LOCAL_RUNNER_WS_PATH, RunnerTurnUsage, ServerFrame};
use vesper_proto::runner_node::{
    NodeAdminState, NodeDiskStats, NodePowerState, ServerFrame as NodeServerFrame,
};
use vesper_realtime::hub::Hub;
use vesper_realtime::local_lease::{
    LeaseError, LeaseHandle, LocalLeaseCoordinator, LocalRunnerInfo, TurnCompletion,
};
use vesper_realtime::node_lease::{
    CompleteNodeTurnInput, NodeConnectionHandle, NodeHeartbeatInput, NodeLeaseCoordinator,
    NodeRegistration,
};
use vesper_runner::store::{chat as q_chat, runner as q_runner, runs as q_runs};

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
    let bridge = LocalNodeBridge {
        pool: Some(state.pool.clone()),
        node_leases: Arc::clone(&state.node_leases),
        workspace_id: user.workspace_id,
    };
    Ok(
        ws.on_upgrade(move |socket| {
            handle_socket_with_bridge(socket, chat_id, leases, hub, bridge)
        }),
    )
}

#[derive(Clone)]
struct LocalNodeBridge {
    pool: Option<PgPool>,
    node_leases: Arc<NodeLeaseCoordinator>,
    workspace_id: Uuid,
}

impl LocalNodeBridge {
    #[cfg(test)]
    fn in_memory() -> Self {
        Self {
            pool: None,
            node_leases: Arc::new(NodeLeaseCoordinator::default()),
            workspace_id: Uuid::nil(),
        }
    }
}

#[cfg(test)]
async fn handle_socket(
    socket: WebSocket,
    chat_id: Uuid,
    leases: Arc<LocalLeaseCoordinator>,
    hub: Hub,
) {
    handle_socket_with_bridge(socket, chat_id, leases, hub, LocalNodeBridge::in_memory()).await;
}

async fn handle_socket_with_bridge(
    socket: WebSocket,
    chat_id: Uuid,
    leases: Arc<LocalLeaseCoordinator>,
    hub: Hub,
    bridge: LocalNodeBridge,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let ephemeral_node_id = format!("local-tui:{chat_id}");

    let Some((handle, node_handle)) = register_session(
        &mut ws_tx,
        &mut ws_rx,
        chat_id,
        &ephemeral_node_id,
        &leases,
        &bridge,
    )
    .await
    else {
        return;
    };

    let lease_id = handle.lease_id;
    let mut lease_rx = handle.rx;
    let (node_conn_id, mut node_rx) = match node_handle {
        Some(nh) => (Some(nh.connection_id), Some(nh.rx)),
        None => (None, None),
    };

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
            Some(node_frame) = recv_optional_node_frame(&mut node_rx) => {
                if let Some(local_frame) = node_frame.to_local_runner()
                    && send_frame(&mut ws_tx, &local_frame).await.is_err()
                {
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
                            &ephemeral_node_id,
                            &leases,
                            &bridge,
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

    if let Some(conn_id) = node_conn_id {
        let _ = bridge
            .node_leases
            .unregister_connection(&ephemeral_node_id, conn_id);
    } else {
        let _ = bridge.node_leases.unregister_node(&ephemeral_node_id);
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

async fn recv_optional_node_frame(
    rx: &mut Option<tokio::sync::mpsc::Receiver<NodeServerFrame>>,
) -> Option<NodeServerFrame> {
    match rx.as_mut() {
        Some(inner) => inner.recv().await,
        None => std::future::pending().await,
    }
}

async fn register_session(
    ws_tx: &mut SplitSink<WebSocket, Message>,
    ws_rx: &mut SplitStream<WebSocket>,
    chat_id: Uuid,
    ephemeral_node_id: &str,
    leases: &LocalLeaseCoordinator,
    bridge: &LocalNodeBridge,
) -> Option<(LeaseHandle, Option<NodeConnectionHandle>)> {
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
                        let _ = send_error(ws_tx, "invalid_frame", &format!("invalid frame: {e}"))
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
                        let node_name = if runner_id.trim().is_empty() {
                            ephemeral_node_id.to_owned()
                        } else {
                            runner_id.clone()
                        };
                        let node_hostname = hostname.clone();
                        let node_backends = backends.clone();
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
                                let node_handle = bridge
                                    .node_leases
                                    .register_node(NodeRegistration {
                                        node_id: ephemeral_node_id.to_owned(),
                                        workspace_id: bridge.workspace_id,
                                        name: node_name,
                                        hostname: node_hostname,
                                        os: String::new(),
                                        arch: String::new(),
                                        backends: node_backends,
                                        capabilities: vec!["local_tui".to_owned()],
                                        slot_limit: 1,
                                        active_slots: 0,
                                        power_state: NodePowerState::Unknown,
                                        ac_only: false,
                                        admin_state: NodeAdminState::Active,
                                        tailscale_addrs: Vec::new(),
                                        disk_stats: NodeDiskStats::default(),
                                        version: String::new(),
                                        running_turn_ids: Vec::new(),
                                        pinned_chat_id: None,
                                    })
                                    .ok();
                                return Some((handle, node_handle));
                            }
                            Err(err) => {
                                let _ = send_error(ws_tx, lease_error_code(&err), &err.to_string())
                                    .await;
                                let _ = close_ws(ws_tx, 1008, "lease rejected").await;
                                return None;
                            }
                        }
                    }
                    _ => {
                        let _ =
                            send_error(ws_tx, "not_registered", "expected register frame first")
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
    ephemeral_node_id: &str,
    leases: &LocalLeaseCoordinator,
    bridge: &LocalNodeBridge,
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
        ClientFrame::Heartbeat { lease_id } => {
            let _ = bridge.node_leases.handle_heartbeat(NodeHeartbeatInput {
                node_id: ephemeral_node_id.to_owned(),
                active_slots: 0,
                slot_limit: 1,
                power_state: NodePowerState::Unknown,
                ac_only: false,
                disk_stats: NodeDiskStats::default(),
                running_turn_ids: Vec::new(),
                tailscale_addrs: Vec::new(),
                capabilities: vec!["local_tui".to_owned()],
            });
            match leases.heartbeat(chat_id, &lease_id) {
                Ok(ttl_sec) => {
                    send_frame(ws_tx, &ServerFrame::HeartbeatAck { lease_id, ttl_sec }).await
                }
                Err(err) => send_error(ws_tx, lease_error_code(&err), &err.to_string()).await,
            }
        }
        ClientFrame::TurnAccept { turn_id, lease_id } => {
            if let Err(err) = leases.accept_turn(chat_id, &lease_id, &turn_id) {
                return send_error(ws_tx, lease_error_code(&err), &err.to_string()).await;
            }
            if let Some(ref pool) = bridge.pool
                && let Ok(turn_uuid) = Uuid::parse_str(turn_id.trim())
            {
                let _ = sqlx::query(
                    "UPDATE run_turns \
                     SET status = 'running', \
                         process_started_at = coalesce(process_started_at, now()) \
                     WHERE id = $1 AND status = 'pending'",
                )
                .bind(turn_uuid)
                .execute(pool)
                .await;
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
        } => match leases.record_turn_events(chat_id, &lease_id, &turn_id, seq, &events, Some(hub))
        {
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
                turn_id: turn_id.clone(),
                session_id: session_id.clone(),
                usage: usage.clone(),
                final_text: final_text.clone(),
                error: error.clone(),
            };
            if let Err(err) = leases.complete_turn(chat_id, &lease_id, completion, Some(hub)) {
                return send_error(ws_tx, lease_error_code(&err), &err.to_string()).await;
            }
            if bridge.node_leases.is_turn_assigned(&turn_id) {
                let _ = bridge.node_leases.handle_turn_complete(
                    None,
                    CompleteNodeTurnInput {
                        node_id: ephemeral_node_id.to_owned(),
                        turn_id: turn_id.clone(),
                        run_id: String::new(),
                        lease_id: lease_id.clone(),
                        session_id: session_id.clone(),
                        exit_code: Some(if error.is_some() { 1 } else { 0 }),
                        usage: usage.clone(),
                        final_text: final_text.clone(),
                        checkpoint_branch: None,
                        error: error.clone(),
                    },
                );
            }
            if let Some(ref pool) = bridge.pool {
                settle_standalone_local_turn(
                    pool,
                    chat_id,
                    &turn_id,
                    session_id.as_deref(),
                    &usage,
                    &final_text,
                    error.as_deref(),
                )
                .await;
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

async fn settle_standalone_local_turn(
    pool: &PgPool,
    chat_id: Uuid,
    turn_id: &str,
    session_id: Option<&str>,
    usage: &RunnerTurnUsage,
    final_text: &str,
    error: Option<&str>,
) {
    let Ok(turn_uuid) = Uuid::parse_str(turn_id.trim()) else {
        return;
    };
    let Ok(Some(turn_row)) = q_runner::get_turn(pool, turn_uuid).await else {
        return;
    };
    if turn_row.status != "running" {
        return;
    }

    let failed = error.is_some_and(|e| !e.trim().is_empty());
    let exit_code: i32 = if failed { 1 } else { 0 };
    let usage_json = serde_json::to_value(usage).unwrap_or_else(|_| json!({}));

    // Note: Postgres `run_turns_status_check` enforces `status IN ('pending', 'running', 'done')`,
    // matching `vesper_runner::store::runner::finish_turn` while `runs.state` records
    // `'completed'` / `'waiting'` / `'failed'`.
    let settled_res = sqlx::query(
        "UPDATE run_turns \
         SET status = 'done', \
             ended_at = coalesce(ended_at, now()), \
             exit_code = coalesce(exit_code, $2), \
             usage = $3 \
         WHERE id = $1 AND status = 'running'",
    )
    .bind(turn_uuid)
    .bind(exit_code)
    .bind(&usage_json)
    .execute(pool)
    .await;

    let Ok(done) = settled_res else {
        return;
    };
    if done.rows_affected() == 0 {
        return;
    }

    let run_id = turn_row.run_id;
    if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
        let _ = q_runner::set_run_session(pool, run_id, Some(sid)).await;
    }

    let cost_micros = (usage.cost_usd * 1_000_000.0) as i64;
    let _ = q_runs::add_run_usage(
        pool,
        &q_runs::AddRunUsageParams {
            id: run_id,
            tool_calls: 0,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_usd_micros: cost_micros.max(0),
            cost_source: (cost_micros > 0).then(|| "harness".to_owned()),
        },
    )
    .await;

    let chat_row = q_runs::chat_session_of_run(pool, run_id)
        .await
        .ok()
        .flatten();
    let effective_chat_id = chat_row.as_ref().map_or(chat_id, |c| c.id);
    let harness = chat_row
        .as_ref()
        .map_or("claude-code", |c| c.harness.as_str());
    let model = chat_row.as_ref().map_or("", |c| c.model.as_str());

    if !failed && !final_text.trim().is_empty() {
        let _ = sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, harness, model, run_id, run_turn_id) \
             SELECT $1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), \
                    'assistant', $2, $3, $4, $5, $6 \
             WHERE NOT EXISTS ( \
                 SELECT 1 FROM chat_messages \
                 WHERE session_id = $1 AND role = 'assistant' AND run_turn_id IS NOT DISTINCT FROM $6 \
                   AND $6 IS NOT NULL \
             )",
        )
        .bind(effective_chat_id)
        .bind(final_text)
        .bind(harness)
        .bind(model)
        .bind(run_id)
        .bind(turn_uuid)
        .execute(pool)
        .await;
    }

    if failed {
        let outcome = error.unwrap_or("local runner turn failed");
        let _ = q_runs::set_run_state(pool, run_id, "failed", None, Some(outcome)).await;
        let _ = q_chat::set_chat_run_state(pool, effective_chat_id, Some(run_id), "idle").await;
        return;
    }

    let has_more_turns = q_runner::has_pending_turn(pool, run_id)
        .await
        .unwrap_or(false);
    if has_more_turns {
        let _ = q_runs::set_run_state(pool, run_id, "running", None, None).await;
    } else if chat_row.is_some() {
        let _ = q_runs::set_run_state(pool, run_id, "waiting", Some("human_reply"), None).await;
        let _ = q_chat::set_chat_run_state(pool, effective_chat_id, Some(run_id), "idle").await;
    } else {
        let outcome = (!final_text.trim().is_empty()).then_some(final_text);
        let _ = q_runs::set_run_state(pool, run_id, "completed", None, outcome).await;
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
    use vesper_proto::local_runner::{RunnerPolicyMode, RunnerTurnEvent, TurnOfferPayload};

    async fn spawn_ws_server(
        leases: Arc<LocalLeaseCoordinator>,
        hub: Hub,
    ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let app =
            Router::new().route(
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
            policy_mode: RunnerPolicyMode::InteractivePrompt,
        };
        leases.offer_turn(chat_id, offer.clone()).await.unwrap();
        assert_eq!(
            read_server_frame(&mut ws1).await,
            ServerFrame::TurnOffer(offer)
        );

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
            events: vec![RunnerTurnEvent::TextDelta { delta: "hi".into() }],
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
