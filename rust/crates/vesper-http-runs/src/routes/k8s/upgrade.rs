//! Only the API can attest its own identity, version and current schema.
//! The host binds this evidence to the selected deployment and one approval.
use super::*;
use axum::Json;
use deploy::{Target, conflict};
use sha2::{Digest, Sha256};
use vesper_node_proto::helm::{DeployCommand, Instance, UpgradeReport, UpgradeRequest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepare {
    node_id: String,
    context: String,
    version: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Approval {
    node_id: String,
    context: String,
    plan_id: String,
    confirm_release: String,
    acknowledge_downtime: bool,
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
            image_tag: None,
        },
    )
    .await
}
pub(super) async fn approve(
    State(state): State<AppState>,
    ext: Extensions,
    Json(q): Json<Approval>,
) -> Handled {
    if q.confirm_release != "vesper" || !q.acknowledge_downtime {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "Confirm vesper and acknowledge API downtime",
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

async fn dispatch(
    state: AppState,
    ext: Extensions,
    target: Target,
    command: DeployCommand,
) -> Handled {
    let (workspace, target) = deploy::authorize(&state, &ext, target, command)?;
    let kind = NodeJobKind::ControlPlaneUpgrade;
    if !deploy::enabled(&state, workspace, &target.node_id, kind) {
        return Err(conflict());
    }
    let response = |status, report: Option<UpgradeReport>, reason: Option<&str>| {
        Ok(json_response(
            status,
            &serde_json::json!({
                "node_id":target.node_id,"context":target.context,"namespace":"vesper","release":"vesper",
                "tainted":true,"report":report,"reason":reason
            }),
        ))
    };
    let blocked = |reason| response(StatusCode::OK, None, Some(reason));
    let instance = if matches!(target.command, DeployCommand::History) {
        None
    } else {
        let Some(uid) = std::env::var("VESPER_CONTROL_PLANE_POD_UID")
            .ok()
            .filter(|v| !v.is_empty())
        else {
            return blocked("This API cannot verify its Kubernetes pod identity.");
        };
        let Some(schema) = readiness::idle_schema(&state).await else {
            return blocked(
                "Wait for all work and imports to finish and check database availability.",
            );
        };
        Some(Instance {
            schema,
            version: state
                .version
                .strip_prefix('v')
                .unwrap_or(&state.version)
                .to_owned(),
            pod_sha256: hex::encode(Sha256::digest(uid)),
        })
    };
    let query = UpgradeRequest {
        target: target.clone(),
        instance,
    };
    if !query.valid() {
        return blocked("Select a stable version newer than the running API.");
    }
    let result = deploy::send(&state, workspace, &target.node_id, kind, &query).await?;
    if !result.ok {
        return blocked(match result.error.as_deref() {
            Some("context") => "This host has not enabled upgrades for this context.",
            Some("busy") => "Another deployment is running. Check history.",
            Some("expired") => "The review expired or the API changed. Prepare a new review.",
            Some("unhealthy") => {
                "Verify that this host manages the running release and that Helm reports it deployed."
            }
            Some("scope" | "render") => {
                "Use a digest-capable chart and unchanged configuration, credentials and storage."
            }
            Some("checks") => {
                "Check the selected pod, migration mode, signatures and restore receipt before upgrading."
            }
            _ => "The host could not confirm the request. Check history before continuing.",
        });
    }
    let report = serde_json::from_value::<UpgradeReport>(result.output)
        .ok()
        .filter(|r| r.valid_upgrade(&query))
        .ok_or_else(conflict)?;
    let status = if matches!(target.command, DeployCommand::Approve { .. }) {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    response(status, Some(report), None)
}
