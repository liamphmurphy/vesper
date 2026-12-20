//! Step into the *selected* running turn. A chat ID alone is insufficient:
//! another turn can take its place while the picker or handshake is open.
use super::*;
use crate::routes::terminal_access::Grant;
use axum::extract::Query;
use axum::http::HeaderMap;

#[derive(Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug)]
pub(crate) struct Scope {
    chat: Uuid,
    run: Uuid,
    node: String,
}

#[derive(Clone)]
pub(super) struct Lease {
    scope: Scope,
    turn: Uuid,
    workspace: Uuid,
    owner: Uuid,
    connection: u64,
}

// The acting user for a paired companion is also the workspace owner.
// Require an owner grant separately before granting a live shell.
fn live_access(ext: &Extensions) -> bool {
    ext.get::<crate::middleware::CompanionAuth>()
        .is_none_or(|device| device.owner_scope)
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        "This turn is no longer available on the selected VM runner.",
    )
}

impl Lease {
    fn attached(&self, state: &AppState) -> bool {
        let node = &self.scope.node;
        state.node_leases.connection_id(node) == Some(self.connection)
            && state.node_leases.connected_node(node).is_some_and(|n| {
                n.workspace_id == self.workspace
                    && n.admin_state == vesper_node_proto::NodeAdminState::Active
                    && n.capabilities
                        .iter()
                        .any(|c| c == vesper_node_proto::TURN_PTY_V1)
            })
            && state.node_tunnels.has_node(node)
            && state
                .node_leases
                .node_accepted_leases(node)
                .contains(&(self.turn.to_string(), self.scope.run.to_string()))
    }
    pub(super) async fn current(&self, state: &AppState) -> bool {
        self.attached(state)
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM chat_sessions c JOIN runs r ON r.id=c.current_run_id
           JOIN run_turns t ON t.run_id=r.id WHERE c.workspace_id=$1 AND c.created_by=$2
           AND c.id=$3 AND r.workspace_id=$1 AND r.id=$4 AND r.assigned_node_id=$5
           AND t.id=$6 AND t.status='running' AND t.leased_node_id=$5)",
            )
            .bind(self.workspace)
            .bind(self.owner)
            .bind(self.scope.chat)
            .bind(self.scope.run)
            .bind(&self.scope.node)
            .bind(self.turn)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(false)
    }

    async fn checked(
        state: &AppState,
        ext: &Extensions,
        turn: Uuid,
        scope: Scope,
    ) -> Result<Self, ApiError> {
        let user = acting_user(ext)?;
        if !live_access(ext) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "Stepping into a run requires an owner session.",
            ));
        }
        let connection = state
            .node_leases
            .connection_id(&scope.node)
            .ok_or_else(unavailable)?;
        let lease = Self {
            scope,
            turn,
            workspace: user.workspace_id,
            owner: user.id,
            connection,
        };
        if !lease.current(state).await {
            return Err(unavailable());
        }
        Ok(lease)
    }

    pub(super) async fn revoked(self, state: &AppState, handle: Uuid) {
        let id = workload_id(WorkloadKind::DevSession, self.scope.chat);
        loop {
            if state.node_workloads.scoped_handle(
                &id,
                self.workspace,
                self.scope.run,
                &self.scope.node,
            ) != Some(handle)
                || !matches!(
                    tokio::time::timeout(std::time::Duration::from_secs(2), self.current(state))
                        .await,
                    Ok(true)
                )
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}

pub(crate) async fn targets(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let nodes = crate::routes::desktops::terminal_nodes(&state, user.workspace_id).await;
    if !live_access(&ext) {
        return Ok(json_response(
            StatusCode::OK,
            &json!({"version":1,"turns":[],"desktop_nodes":nodes}),
        ));
    }
    let rows:Vec<(Uuid,Uuid,Uuid,String)>=sqlx::query_as(
        "SELECT c.id,r.id,t.id,r.assigned_node_id FROM chat_sessions c JOIN runs r ON r.id=c.current_run_id
         JOIN run_turns t ON t.run_id=r.id WHERE c.workspace_id=$1 AND r.workspace_id=$1
         AND c.created_by=$2 AND t.status='running' AND t.leased_node_id=r.assigned_node_id
         ORDER BY t.started_at DESC LIMIT 100")
         .bind(user.workspace_id).bind(user.id).fetch_all(&state.pool).await
         .map_err(|e|ApiError::internal("list live terminals",e))?;
    let mut turns = Vec::new();
    for (chat, run, turn, node) in rows {
        let Some(connection) = state.node_leases.connection_id(&node) else {
            continue;
        };
        let lease = Lease {
            scope: Scope { chat, run, node },
            turn,
            workspace: user.workspace_id,
            owner: user.id,
            connection,
        };
        if lease.attached(&state) {
            turns.push(json!({"chat":chat,"run":run,"turn":turn,"node":lease.scope.node}));
        }
    }
    Ok(json_response(
        StatusCode::OK,
        &json!({"version":1,"turns":turns,"desktop_nodes":nodes}),
    ))
}

pub(crate) async fn prepare(
    State(state): State<AppState>,
    Path(turn): Path<Uuid>,
    Query(scope): Query<Scope>,
    ext: Extensions,
) -> Handled {
    let lease = Lease::checked(&state, &ext, turn, scope).await?;
    let s = &lease.scope;
    let id = workload_id(WorkloadKind::DevSession, s.chat);
    if state
        .node_workloads
        .scoped_handle(&id, lease.workspace, s.run, &s.node)
        .is_none()
    {
        state
            .node_workloads
            .manage_scoped_with(
                &state.node_leases,
                &s.node,
                lease.workspace,
                s.chat,
                s.run,
                WorkloadKind::DevSession,
                WorkloadAction::Start,
                Value::Null,
                WaitPolicy::request(TERMINAL_TIMEOUT),
            )
            .await
            .map_err(map_workload_err)?;
    }
    if !lease.current(&state).await
        || state
            .node_workloads
            .scoped_handle(&id, lease.workspace, s.run, &s.node)
            .is_none()
    {
        return Err(unavailable());
    }
    Ok(json_response(StatusCode::OK, &json!({"ready":true})))
}

pub(crate) async fn step(
    State(state): State<AppState>,
    Path(turn): Path<Uuid>,
    Query(scope): Query<Scope>,
    headers: HeaderMap,
    ext: Extensions,
    ws: WebSocketUpgrade,
) -> Handled {
    let grant = Grant::read(&state, &headers)?;
    let lease = Lease::checked(&state, &ext, turn, scope).await?;
    let s = &lease.scope;
    attach(
        state,
        lease.workspace,
        s.chat,
        s.run,
        s.node.clone(),
        ws,
        (grant, Some(lease)),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_targets_require_an_owner_grant_for_live_turns() {
        let mut e = Extensions::new();
        assert!(live_access(&e));
        for owner_scope in [false, true] {
            e.insert(crate::middleware::CompanionAuth {
                device_id: Uuid::now_v7(),
                owner_scope,
            });
            assert_eq!(live_access(&e), owner_scope);
        }
    }
}
