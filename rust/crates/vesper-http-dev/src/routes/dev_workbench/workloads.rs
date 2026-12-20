//! Chat-scoped dev sessions and test environments on the node that holds the chat's run.
//!
//! The control plane never launches these itself: it resolves the node assigned to the
//! chat's current run and asks it over Node Link. The scoped capability handle the node
//! checks stays on the server (`NodeWorkloadTracker::scoped_handle`); clients only ever see
//! the workload's state and message, never its loopback endpoints.

use super::{
    ApiError, AppState, Extensions, Handled, HeaderValue, Path, State, StatusCode, TunnelOpen,
    TunnelProtocol, Uuid, Value, WebSocketUpgrade, acting_user, json, json_response,
    map_playground_tunnel_err, parse_uuid, pump_proxied_ws, require_own_chat,
};
use crate::routes::terminal_access::Grant;
use axum::body::Bytes;
#[path = "live.rs"]
mod live;
pub(super) use live::{prepare, step, targets};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use vesper_node_proto::{WorkloadAction, WorkloadKind, WorkloadState};
use vesper_proto::error::ErrorCode;
use vesper_realtime::node_workloads::{NodeWorkloadError, TrackedWorkload, WaitPolicy};

/// How long a request waits for the node before answering `202`; the action keeps going and
/// the client polls. (The dispatcher's own wait is much longer.)
const MANAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const TERMINAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Header the node's pty router checks against the scoped handle.
const WORKLOAD_TOKEN_HEADER: &str = "x-vesper-workload";
const PTY_ENDPOINT: &str = "pty";

fn parse_kind(kind: &str) -> Result<WorkloadKind, ApiError> {
    match kind {
        "dev" => Ok(WorkloadKind::DevSession),
        "test" => Ok(WorkloadKind::TestEnvironment),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "kind must be dev or test (playgrounds use /playground)",
        )),
    }
}

fn parse_action(action: &str) -> Result<WorkloadAction, ApiError> {
    match action {
        "start" => Ok(WorkloadAction::Start),
        "stop" => Ok(WorkloadAction::Stop),
        "restart" => Ok(WorkloadAction::Restart),
        _ => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "action must be start, stop or restart",
        )),
    }
}

fn workload_id(kind: WorkloadKind, chat: Uuid) -> String {
    let prefix = if kind == WorkloadKind::DevSession {
        "dev"
    } else {
        "test"
    };
    format!("{prefix}:{chat}")
}

fn state_name(state: WorkloadState) -> &'static str {
    match state {
        WorkloadState::Starting => "starting",
        WorkloadState::Running => "running",
        WorkloadState::Stopping => "stopping",
        WorkloadState::Stopped => "stopped",
        WorkloadState::Failed => "failed",
    }
}

fn status_json(id: &str, w: &TrackedWorkload) -> Value {
    json!({
        "workload_id": id,
        "state": state_name(w.state),
        "node_id": w.node_id,
        "message": w.message,
        "updated_at": w.updated_at,
    })
}

/// The body of the `202` returned while the node hasn't answered yet.
fn pending_json(id: &str, action: WorkloadAction) -> Value {
    let state = if action == WorkloadAction::Stop {
        WorkloadState::Stopping
    } else {
        WorkloadState::Starting
    };
    json!({
        "workload_id": id,
        "state": state_name(state),
        "node_id": Value::Null,
        "message": "the node is still working on it",
        "updated_at": chrono::Utc::now(),
    })
}

fn map_workload_err(err: NodeWorkloadError) -> ApiError {
    match err {
        NodeWorkloadError::Busy => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "a workload action is already in progress",
        ),
        NodeWorkloadError::InvalidScope | NodeWorkloadError::Lease(_) => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "the node holding this chat's run can't host it",
        ),
        NodeWorkloadError::Timeout(_) | NodeWorkloadError::ChannelClosed(_) => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            err.to_string(),
        ),
    }
}

/// The chat's current run and the node it is assigned to.
async fn assigned_run(
    state: &AppState,
    workspace: Uuid,
    chat: Uuid,
) -> Result<(Uuid, String), ApiError> {
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT r.id, r.assigned_node_id FROM chat_sessions c JOIN runs r ON r.id = c.current_run_id \
         WHERE c.id = $1 AND c.workspace_id = $2 AND r.workspace_id = $2 \
           AND r.assigned_node_id IS NOT NULL",
    )
    .bind(chat)
    .bind(workspace)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("resolve chat run node", e))?;
    row.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "this chat has no run on a node yet",
        )
    })
}

/// `POST /api/v1/chats/{id}/workloads/{kind}/{action}`. A test environment's start body
/// is its recipe; a dev session takes no body.
pub(super) async fn manage(
    State(state): State<AppState>,
    Path((id, kind, action)): Path<(String, String, String)>,
    ext: Extensions,
    body: Bytes,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat = parse_uuid(&id, "id")?;
    let kind = parse_kind(&kind)?;
    let action = parse_action(&action)?;
    require_own_chat(&state, user.workspace_id, user.id, chat).await?;
    let payload = if kind == WorkloadKind::TestEnvironment && action != WorkloadAction::Stop {
        serde_json::from_slice::<Value>(&body).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("test environment recipe: {e}"),
            )
        })?
    } else {
        Value::Null
    };
    let (run, node) = assigned_run(&state, user.workspace_id, chat).await?;
    let tracked = match state
        .node_workloads
        .manage_scoped_with(
            &state.node_leases,
            &node,
            user.workspace_id,
            chat,
            run,
            kind,
            action,
            payload,
            WaitPolicy::request(MANAGE_WAIT),
        )
        .await
    {
        Ok(tracked) => tracked,
        Err(NodeWorkloadError::Timeout(_)) => {
            return Ok(json_response(
                StatusCode::ACCEPTED,
                &pending_json(&workload_id(kind, chat), action),
            ));
        }
        Err(err) => return Err(map_workload_err(err)),
    };
    let status = if tracked.state == WorkloadState::Failed {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok(json_response(
        status,
        &status_json(&workload_id(kind, chat), &tracked),
    ))
}

/// `GET /api/v1/chats/{id}/workloads/dev/terminal`: a WebSocket to the running dev
/// session's shell, tunnelled to the node that hosts it.
pub(super) async fn terminal(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat = parse_uuid(&id, "id")?;
    require_own_chat(&state, user.workspace_id, user.id, chat).await?;
    let (run, node) = assigned_run(&state, user.workspace_id, chat).await?;
    let grant = Grant::read(&state, &headers)?;
    let workspace = user.workspace_id;
    attach(state, workspace, chat, run, node, ws, (grant, None)).await
}

async fn attach(
    state: AppState,
    workspace: Uuid,
    chat: Uuid,
    run: Uuid,
    node: String,
    ws: WebSocketUpgrade,
    (grant, lease): (Grant, Option<live::Lease>),
) -> Handled {
    let id = workload_id(WorkloadKind::DevSession, chat);
    let not_running = || {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "dev session is not running",
        )
    };
    let tracked = state
        .node_workloads
        .get(&id)
        .filter(|w| w.workspace_id == workspace && w.node_id == node)
        .ok_or_else(not_running)?;
    let handle = state
        .node_workloads
        .scoped_handle(&id, workspace, run, &node)
        .ok_or_else(not_running)?;
    let port = tracked
        .endpoints
        .get(PTY_ENDPOINT)
        .and_then(|ep| ep.rsplit(':').next()?.parse::<u16>().ok())
        .ok_or_else(not_running)?;
    let mut upstream_req = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .map_err(|e| ApiError::internal("terminal request", e))?;
    upstream_req.headers_mut().insert(
        WORKLOAD_TOKEN_HEADER,
        HeaderValue::from_str(&handle.to_string())
            .map_err(|e| ApiError::internal("workload token", e))?,
    );
    if lease.is_some() {
        upstream_req
            .headers_mut()
            .insert("x-vesper-turn-pty", HeaderValue::from_static("1"));
    }
    let open = TunnelOpen {
        tunnel_id: format!("dev-pty-{}", Uuid::now_v7()),
        workload_id: Some(id),
        run_id: Some(run.to_string()),
        protocol: TunnelProtocol::WebSocket,
        target_host: "127.0.0.1".to_owned(),
        target_port: port,
        path: Some("/".to_owned()),
    };
    let stream = state
        .node_tunnels
        .open_tunnel(&node, open, TERMINAL_TIMEOUT)
        .await
        .map_err(map_playground_tunnel_err)?;
    let (upstream, _) = tokio::time::timeout(
        TERMINAL_TIMEOUT,
        tokio_tungstenite::client_async(upstream_req, stream),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            ErrorCode::Conflict,
            "terminal handshake timed out",
        )
    })?
    .map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            ErrorCode::Conflict,
            format!("terminal upgrade failed: {e}"),
        )
    })?;
    if let Some(active) = &lease
        && !active.current(&state).await
    {
        return Err(not_running());
    }
    Ok(ws.on_upgrade(move |client| async move {
        let task = grant.guard(state.clone(), pump_proxied_ws(client, upstream));
        if let Some(active) = lease {
            tokio::select! {biased; ()=active.revoked(&state,handle)=>{}, ()=task=>{}}
        } else {
            task.await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dev_and_test_kinds_are_managed_here() {
        assert_eq!(parse_kind("dev").ok(), Some(WorkloadKind::DevSession));
        assert_eq!(parse_kind("test").ok(), Some(WorkloadKind::TestEnvironment));
        assert!(parse_kind("playground").is_err());
        assert!(parse_kind("customapp").is_err());
    }

    #[test]
    fn actions_map_to_node_link_actions() {
        assert_eq!(parse_action("start").ok(), Some(WorkloadAction::Start));
        assert_eq!(parse_action("restart").ok(), Some(WorkloadAction::Restart));
        assert_eq!(parse_action("stop").ok(), Some(WorkloadAction::Stop));
        assert!(parse_action("reset").is_err());
    }

    #[test]
    fn workload_ids_match_the_node_scope_format() {
        let chat = Uuid::nil();
        assert_eq!(
            workload_id(WorkloadKind::DevSession, chat),
            format!("dev:{chat}")
        );
        assert_eq!(
            workload_id(WorkloadKind::TestEnvironment, chat),
            format!("test:{chat}")
        );
    }

    #[test]
    fn pending_reply_reports_starting_or_stopping() {
        let id = "dev:x";
        assert_eq!(pending_json(id, WorkloadAction::Start)["state"], "starting");
        assert_eq!(
            pending_json(id, WorkloadAction::Restart)["state"],
            "starting"
        );
        assert_eq!(pending_json(id, WorkloadAction::Stop)["state"], "stopping");
    }

    #[test]
    fn status_never_leaks_node_endpoints() {
        let w = TrackedWorkload {
            workload_id: "dev:x".into(),
            node_id: "n".into(),
            workspace_id: Uuid::nil(),
            kind: WorkloadKind::DevSession,
            state: WorkloadState::Running,
            endpoints: [("pty".to_owned(), "127.0.0.1:4000".to_owned())].into(),
            message: None,
            updated_at: chrono::Utc::now(),
        };
        let v = status_json("dev:x", &w);
        assert_eq!(v["state"], "running");
        assert!(v.get("endpoints").is_none());
        assert!(!v.to_string().contains("4000"));
    }
}
