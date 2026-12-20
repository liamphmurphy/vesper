//! Owner-only host operations. Requests cannot carry a command line, chart
//! repository, namespace, values, credentials or arbitrary Helm arguments.
use super::*;
use axum::Json;
use vesper_node_proto::helm::{DeployCommand, DeployReport, RunnerDeployRequest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub(super) node_id: String,
    pub(super) context: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    node_id: String,
    context: String,
    version: String,
    image_tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    node_id: String,
    context: String,
    plan_id: String,
    confirm_release: String,
}

pub(super) async fn history(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<Target>,
) -> Handled {
    dispatch(state, ext, q, DeployCommand::History).await
}

pub(super) async fn prepare(
    State(state): State<AppState>,
    ext: Extensions,
    Json(q): Json<Prepare>,
) -> Handled {
    dispatch(
        state,
        ext,
        Target {
            node_id: q.node_id,
            context: q.context,
        },
        DeployCommand::Prepare {
            version: q.version,
            image_tag: q.image_tag,
        },
    )
    .await
}

pub(super) async fn approve(
    State(state): State<AppState>,
    ext: Extensions,
    Json(q): Json<Approval>,
) -> Handled {
    if q.confirm_release != "vesper-runner" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "Confirm the vesper-runner release",
        ));
    }
    dispatch(
        state,
        ext,
        Target {
            node_id: q.node_id,
            context: q.context,
        },
        DeployCommand::Approve { plan_id: q.plan_id },
    )
    .await
}

pub(super) fn enabled(state: &AppState, workspace: Uuid, node: &str, kind: NodeJobKind) -> bool {
    !state.anonymous_api
        && state
            .node_jobs
            .explicit_capable_nodes(workspace, kind)
            .iter()
            .any(|n| {
                n.node_id == node
                    && n.admin_state == vesper_node_proto::NodeAdminState::Active
                    && chrono::Utc::now() - n.last_heartbeat_at
                        < chrono::Duration::seconds(
                            vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS,
                        )
            })
}

async fn dispatch(
    state: AppState,
    ext: Extensions,
    target: Target,
    command: DeployCommand,
) -> Handled {
    let (workspace, query) = authorize(&state, &ext, target, command)?;
    let result = send(
        &state,
        workspace,
        &query.node_id,
        NodeJobKind::RunnerDeploy,
        &query,
    )
    .await?;
    let (report, reason) = if result.ok {
        let report = serde_json::from_value::<DeployReport>(result.output)
            .ok()
            .filter(|r| r.valid_for(&query))
            .ok_or_else(conflict)?;
        (Some(report), None)
    } else {
        let reason = match result.error.as_deref() {
            Some("context") => "This host has not enabled deployments for this context.",
            Some("busy") => "Another runner operation is in progress. Check deployment history.",
            Some("expired") => "This review expired or was replaced. Prepare a new review.",
            Some("journal") => {
                "The host cannot access its deployment history. Check the runner data directory."
            }
            Some("namespace") => "The host must be able to read the existing vesper namespace.",
            Some("unhealthy") => {
                "The installed release is not deployed. Inspect Helm history before continuing."
            }
            Some("scope") => {
                "This chart or policy includes resources outside the supported runner scope."
            }
            Some("values" | "policy") => {
                "Check the host's vesper-infra values, NetworkPolicy and read permissions."
            }
            Some("pull" | "render") => "Check the chart version, image tag and GHCR access.",
            _ => {
                "The host could not complete the request. Check deployment history before trying again."
            }
        };
        (None, Some(reason))
    };
    let status = if report.is_some() && matches!(query.command, DeployCommand::Approve { .. }) {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok(json_response(
        status,
        &serde_json::json!({
            "node_id":query.node_id,"context":query.context,"namespace":"vesper","release":"vesper-runner",
            "tainted":true,"report":report,"reason":reason
        }),
    ))
}

pub(super) fn authorize(
    state: &AppState,
    ext: &Extensions,
    target: Target,
    command: DeployCommand,
) -> Result<(Uuid, RunnerDeployRequest), ApiError> {
    let user = acting_user(ext)?;
    require_owner(ext)?;
    if state.anonymous_api {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "Deployments require sign-in",
        ));
    }
    let query = RunnerDeployRequest {
        node_id: target.node_id,
        context: target.context,
        owner_id: user.id.to_string(),
        command,
    };
    if !query.valid() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "Invalid deployment request",
        ));
    }
    Ok((user.workspace_id, query))
}
pub(super) async fn send(
    state: &AppState,
    workspace: Uuid,
    node: &str,
    kind: NodeJobKind,
    payload: &impl Serialize,
) -> Result<vesper_node_proto::NodeJobResult, ApiError> {
    if !enabled(state, workspace, node, kind) {
        return Err(conflict());
    }
    let req = NodeJobRequest {
        job_id: Uuid::now_v7().to_string(),
        workspace_id: workspace.to_string(),
        kind,
        secrets: Default::default(),
        payload: serde_json::to_value(payload)
            .map_err(|e| ApiError::internal("encode deployment request", e))?,
    };
    let result = state
        .node_jobs
        .dispatch_to_node(node, req, None, Duration::from_secs(50))
        .await
        .map_err(|_| conflict())?;
    if result.kind != kind {
        return Err(conflict());
    }
    Ok(result)
}

pub(super) fn conflict() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        ErrorCode::Conflict,
        "The selected deployment host is unavailable or returned an invalid response",
    )
}
