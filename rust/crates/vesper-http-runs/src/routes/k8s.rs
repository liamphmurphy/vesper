//! Read-only Kubernetes cluster snapshot endpoint (`GET /api/v1/k8s/snapshot`).
//!
//! Plane 1 holds no kubeconfig or cluster credentials: it validates optional
//! `context`, `namespace`, and `node_id` query parameters, selects a connected
//! workspace runner node that explicitly advertises `job:k8s_snapshot`,
//! dispatches [`NodeJobKind::K8sSnapshot`], re-parses and bounds the returned
//! [`K8sClusterSnapshot`], and marks the payload `tainted: true`.

use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
mod deploy;
mod readiness;
mod upgrade;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_node_proto::helm::{HelmRelease, HelmReview, HelmReviewRequest};
use vesper_node_proto::{
    K8sClusterSnapshot, K8sSnapshotRequest, NodeJobKind, NodeJobRequest, sanitize_cluster_snapshot,
    validate_k8s_context_name, validate_k8s_namespace, validate_k8s_node_id,
};
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, CompanionAuth, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/k8s/snapshot"),
    ("GET", "/k8s/releases"),
    ("GET", "/k8s/control-plane-upgrades"),
    ("POST", "/k8s/control-plane-upgrades/prepare"),
    ("POST", "/k8s/control-plane-upgrades/approve"),
    ("GET", "/k8s/runner-deployments"),
    ("POST", "/k8s/runner-deployments/prepare"),
    ("POST", "/k8s/runner-deployments/approve"),
];

const SNAPSHOT_DISPATCH_TIMEOUT: Duration = Duration::from_secs(30);

type Handled = Result<Response, ApiError>;

#[derive(Debug, Default, Deserialize)]
struct K8sSnapshotQuery {
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct CapableRunnerNode {
    node_id: String,
    name: String,
    hostname: String,
    os: String,
    arch: String,
}

#[derive(Debug, Serialize)]
struct K8sSnapshotResponse {
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    runner_node_id: Option<String>,
    runner_node_name: Option<String>,
    capable_runner_nodes: Vec<CapableRunnerNode>,
    tainted: bool,
    snapshot: Option<K8sClusterSnapshot>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/k8s/snapshot", get(get_k8s_snapshot))
        .route("/api/v1/k8s/releases", get(get_releases))
        .route("/api/v1/k8s/control-plane-upgrades", get(upgrade::history))
        .route(
            "/api/v1/k8s/control-plane-upgrades/prepare",
            post(upgrade::prepare),
        )
        .route(
            "/api/v1/k8s/control-plane-upgrades/approve",
            post(upgrade::approve),
        )
        .route("/api/v1/k8s/runner-deployments", get(deploy::history))
        .route(
            "/api/v1/k8s/runner-deployments/prepare",
            post(deploy::prepare),
        )
        .route(
            "/api/v1/k8s/runner-deployments/approve",
            post(deploy::approve),
        )
}

fn opt_trimmed(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn require_owner(ext: &Extensions) -> Result<(), ApiError> {
    if ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to access this endpoint",
        ));
    }

    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleasesQuery {
    node_id: String,
    context: String,
    release: Option<HelmRelease>,
    version: Option<String>,
}

async fn get_releases(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ReleasesQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    require_owner(&ext)?;
    let invalid = |s| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, s);
    let node = validate_k8s_node_id(&q.node_id).map_err(invalid)?;
    let review = HelmReviewRequest {
        context: validate_k8s_context_name(&q.context).map_err(invalid)?,
        release: q.release,
        version: q.version,
    };
    if !review.valid() {
        return Err(invalid(
            "Select a Vesper release and a stable chart version such as 0.9.9.",
        ));
    }
    let respond = |data: Option<HelmReview>,
                   reason: Option<&str>,
                   activity: Option<readiness::Activity>| {
        Ok(json_response(
            StatusCode::OK,
            &serde_json::json!({
                "tainted":true,"node_id":node,"context":review.context,"namespace":"vesper",
                "review":data,"reason":reason,"control_plane_activity":activity,"runner_deployment_available": deploy::enabled(&state,user.workspace_id,&node,NodeJobKind::RunnerDeploy),
                "control_plane_upgrade_available":deploy::enabled(&state,user.workspace_id,&node,NodeJobKind::ControlPlaneUpgrade)
            }),
        ))
    };
    let jobs = &state.node_jobs;
    let stale = chrono::Duration::seconds(vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS);
    if !jobs
        .explicit_capable_nodes(user.workspace_id, NodeJobKind::HelmReview)
        .iter()
        .any(|n| n.node_id == node && chrono::Utc::now() - n.last_heartbeat_at < stale)
    {
        return respond(
            None,
            Some(
                "This runner does not advertise Helm review. Install Helm and kubectl, reconnect the runner and retry.",
            ),
            None,
        );
    }
    let req = NodeJobRequest {
        job_id: Uuid::now_v7().to_string(),
        workspace_id: user.workspace_id.to_string(),
        kind: NodeJobKind::HelmReview,
        secrets: Default::default(),
        payload: serde_json::to_value(&review)
            .map_err(|e| ApiError::internal("encode Helm review", e))?,
    };
    let Ok(result) = jobs
        .dispatch_to_node(&node, req, None, Duration::from_secs(50))
        .await
    else {
        return respond(
            None,
            Some("The runner disconnected or timed out. Reconnect and retry."),
            None,
        );
    };
    if !result.ok || result.kind != NodeJobKind::HelmReview {
        let reason = match result.error.as_deref() {
            Some("values") => {
                "Set RUNNER_VESPER_INFRA_DIR to the absolute vesper-infra checkout on this runner. Check k8s/vesper and restart the runner."
            }
            Some("list") => {
                "Cannot list releases. Check context access and Helm read permissions in the vesper namespace."
            }
            Some("chart") => "The installed chart does not match the expected Vesper chart.",
            Some("pull") => {
                "Cannot fetch the chart. Check the version and the runner’s GHCR access."
            }
            Some("render") => {
                "Helm could not render the chart. Check the values and pinned version."
            }
            Some("manifest") => "Cannot compare manifests. Check release history and permissions.",
            Some("policy") => {
                "Cannot compare the runner NetworkPolicy. Check the policy file and read permissions."
            }
            _ => "Helm review failed. Check the runner and retry.",
        };
        return respond(None, Some(reason), None);
    }
    let mut data = serde_json::from_value::<HelmReview>(result.output)
        .ok()
        .filter(|r| r.valid_for(&review))
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "Invalid Helm review from runner",
            )
        })?;
    let activity = if let Some(report) = data.readiness.as_mut() {
        // Consume this correlation hint. Never forward pod identifiers to the client.
        let uid = report.pod_uid_sha256.take();
        let local = std::env::var("VESPER_CONTROL_PLANE_POD_UID").ok();
        if !state.anonymous_api && readiness::same_pod(local.as_deref(), uid.as_deref()) {
            readiness::activity(
                &state.pool,
                user.workspace_id,
                state.is_migration_commit_in_flight(),
            )
            .await
        } else {
            None
        }
    } else {
        None
    };
    respond(Some(data), None, activity)
}

async fn get_k8s_snapshot(
    State(state): State<AppState>,
    ext: Extensions,
    Query(query): Query<K8sSnapshotQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    require_owner(&ext)?;
    let context = match opt_trimmed(query.context.as_deref()) {
        Some(raw) => Some(validate_k8s_context_name(raw).map_err(|msg| {
            ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, "context")
        })?),
        None => None,
    };
    let namespace = match opt_trimmed(query.namespace.as_deref()) {
        Some(raw) => Some(validate_k8s_namespace(raw).map_err(|msg| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                msg,
                "namespace",
            )
        })?),
        None => None,
    };
    let requested_node = match opt_trimmed(query.node_id.as_deref()) {
        Some(raw) => Some(validate_k8s_node_id(raw).map_err(|msg| {
            ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, "node_id")
        })?),
        None => None,
    };

    let now = chrono::Utc::now();
    let stale_cutoff =
        chrono::Duration::seconds(vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS);
    let capable: Vec<_> = state
        .node_jobs
        .explicit_capable_nodes(user.workspace_id, NodeJobKind::K8sSnapshot)
        .into_iter()
        .filter(|node| now - node.last_heartbeat_at < stale_cutoff)
        .collect();

    if capable.is_empty() {
        return Ok(json_response(
            StatusCode::OK,
            &K8sSnapshotResponse {
                available: false,
                reason: Some(
                    "No connected runner node advertises job:k8s_snapshot (install kubectl on a host or process runner node to inspect Kubernetes clusters)."
                        .to_owned(),
                ),
                runner_node_id: None,
                runner_node_name: None,
                capable_runner_nodes: Vec::new(),
                tainted: true,
                snapshot: None,
            },
        ));
    }

    let chosen = match &requested_node {
        Some(want_id) => capable.iter().find(|n| &n.node_id == want_id).ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                format!(
                    "Runner node '{want_id}' is not connected or does not advertise job:k8s_snapshot in this workspace"
                ),
            )
        })?,
        None => &capable[0],
    };

    let payload = serde_json::to_value(K8sSnapshotRequest { context, namespace })
        .map_err(|err| ApiError::internal("encode k8s_snapshot request", err))?;

    let req = NodeJobRequest {
        job_id: Uuid::now_v7().to_string(),
        workspace_id: user.workspace_id.to_string(),
        kind: NodeJobKind::K8sSnapshot,
        payload,
        secrets: Default::default(),
    };

    let result = state
        .node_jobs
        .dispatch_to_node(&chosen.node_id, req, None, SNAPSHOT_DISPATCH_TIMEOUT)
        .await
        .map_err(|err| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, err.to_string()))?;

    if !result.ok || result.kind != NodeJobKind::K8sSnapshot {
        let reason = result
            .error
            .unwrap_or_else(|| "Kubernetes snapshot failed on runner node".to_owned());
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            reason,
        ));
    }

    let raw_snapshot: K8sClusterSnapshot = serde_json::from_value(result.output).map_err(|_| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "Runner node returned malformed k8s_snapshot payload",
        )
    })?;
    let snapshot = sanitize_cluster_snapshot(raw_snapshot);

    let capable_runner_nodes = capable
        .iter()
        .map(|n| CapableRunnerNode {
            node_id: n.node_id.clone(),
            name: n.name.clone(),
            hostname: n.hostname.clone(),
            os: n.os.clone(),
            arch: n.arch.clone(),
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &K8sSnapshotResponse {
            available: true,
            reason: None,
            runner_node_id: Some(chosen.node_id.clone()),
            runner_node_name: Some(chosen.name.clone()),
            capable_runner_nodes,
            tainted: true,
            snapshot: Some(snapshot),
        },
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use serde_json::{Value, json};
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::identity::User;
    use vesper_node_proto::{
        NodeAdminState, NodeDiskStats, NodeJobResult, NodePowerState, ServerFrame,
    };
    use vesper_realtime::hub::Hub;
    use vesper_realtime::node_lease::{NodeConnectionHandle, NodeRegistration};

    fn test_state() -> AppState {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        let blobs = Arc::new(blob::Store::with_dir(
            std::env::temp_dir().join("vesper-k8s-test"),
            Vec::new(),
        ));
        AppState::new(pool, Hub::new(), blobs, "test")
    }

    fn test_user(ws: Uuid) -> User {
        let now = chrono::Utc::now();
        User {
            id: Uuid::now_v7(),
            workspace_id: ws,
            name: "Owner".into(),
            email: "owner@example.com".into(),
            initials: "OW".into(),
            role_title: "Owner".into(),
            avatar_color: None,
            password_hash: String::new(),
            created_at: now,
            updated_at: now,
            avatar_key: None,
            avatar_content_type: None,
            extra_emails: Vec::new(),
            login: None,
            password_set_at: None,
            claimed_at: None,
            onboarded_at: None,
        }
    }

    fn register_node(
        state: &AppState,
        ws: Uuid,
        node_id: &str,
        caps: Vec<&str>,
    ) -> NodeConnectionHandle {
        state
            .node_leases
            .register_node(NodeRegistration {
                node_id: node_id.to_owned(),
                workspace_id: ws,
                name: format!("Runner {node_id}"),
                hostname: "host.local".into(),
                os: "macos".into(),
                arch: "arm64".into(),
                backends: vec!["process".into()],
                capabilities: caps.into_iter().map(str::to_owned).collect(),
                slot_limit: 4,
                active_slots: 0,
                power_state: NodePowerState::Ac,
                ac_only: false,
                admin_state: NodeAdminState::Active,
                tailscale_addrs: Vec::new(),
                disk_stats: NodeDiskStats::default(),
                sandbox_kind: Default::default(),
                resources: Default::default(),
                version: "test".into(),
                running_turn_ids: Vec::new(),
                pinned_chat_id: None,
            })
            .expect("register node")
    }

    async fn call_route(
        state: AppState,
        uri: &str,
        user: User,
        companion: Option<CompanionAuth>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        req.extensions_mut().insert(user);
        if let Some(c) = companion {
            req.extensions_mut().insert(c);
        }
        let resp = router().with_state(state).oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    #[test]
    fn openapi_routes_cover_the_k8s_contract() {
        assert_eq!(
            OPENAPI_ROUTES,
            &[
                ("GET", "/k8s/snapshot"),
                ("GET", "/k8s/releases"),
                ("GET", "/k8s/control-plane-upgrades"),
                ("POST", "/k8s/control-plane-upgrades/prepare"),
                ("POST", "/k8s/control-plane-upgrades/approve"),
                ("GET", "/k8s/runner-deployments"),
                ("POST", "/k8s/runner-deployments/prepare"),
                ("POST", "/k8s/runner-deployments/approve")
            ]
        );
    }

    #[tokio::test]
    async fn validates_query_params_and_denies_non_owner_companion() {
        let ws = Uuid::now_v7();
        let (status, _) = call_route(
            test_state(),
            "/api/v1/k8s/snapshot",
            test_user(ws),
            Some(CompanionAuth {
                device_id: Uuid::now_v7(),
                owner_scope: false,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        for uri in [
            "/api/v1/k8s/snapshot?context=--token=bad",
            "/api/v1/k8s/snapshot?namespace=Invalid_NS",
            "/api/v1/k8s/snapshot?node_id=bad%0Anode",
        ] {
            let (status, _) = call_route(test_state(), uri, test_user(ws), None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {uri}");
        }
    }

    #[tokio::test]
    async fn unavailable_when_only_wildcard_or_foreign_nodes_exist() {
        let ws = Uuid::now_v7();
        let other_ws = Uuid::now_v7();
        let state = test_state();
        let _rx_wild = register_node(&state, ws, "wildcard-node", vec!["job:*"]);
        let _rx_other = register_node(&state, other_ws, "foreign-node", vec!["job:k8s_snapshot"]);

        let (status, body) = call_route(state, "/api/v1/k8s/snapshot", test_user(ws), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["available"], json!(false));
        assert_eq!(body["tainted"], json!(true));
        assert_eq!(body["capable_runner_nodes"], json!([]));
        assert!(body["snapshot"].is_null());
    }

    #[tokio::test]
    async fn dispatches_to_explicit_capable_node_and_strips_extra_fields() {
        let ws = Uuid::now_v7();
        let state = test_state();
        let mut conn = register_node(&state, ws, "host-1", vec!["job:k8s_snapshot"]);

        let (status, _) = call_route(
            state.clone(),
            "/api/v1/k8s/snapshot?node_id=missing",
            test_user(ws),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);

        let jobs = Arc::clone(&state.node_jobs);
        let responder = tokio::spawn(async move {
            let frame = conn.rx.recv().await.expect("expected job frame");
            let ServerFrame::NodeJobRequest(req) = frame else {
                panic!("expected NodeJobRequest frame");
            };
            assert_eq!(req.kind, NodeJobKind::K8sSnapshot);
            assert_eq!(req.payload["context"], json!("gke_vesper"));
            assert_eq!(req.payload["namespace"], json!("vesper"));
            assert!(req.secrets.is_empty());
            jobs.handle_result(
                "host-1",
                NodeJobResult {
                    job_id: req.job_id,
                    kind: NodeJobKind::K8sSnapshot,
                    ok: true,
                    output: json!({
                        "provider": "gcp",
                        "active_context": "gke_vesper",
                        "collected_at": "2026-12-19T23:00:00Z",
                        "elapsed_ms": 120,
                        "total_pods": 0,
                        "truncated": false,
                        "rogue_secret": "should-be-dropped",
                        "contexts": [],
                        "nodes": [],
                        "deployments": [],
                        "replica_sets": [],
                        "pods": [],
                        "services": [],
                        "ingresses": []
                    }),
                    error: None,
                },
            );
        });

        let (status, body) = call_route(
            state,
            "/api/v1/k8s/snapshot?context=gke_vesper&namespace=vesper&node_id=host-1",
            test_user(ws),
            None,
        )
        .await;
        responder.await.unwrap();

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["available"], json!(true));
        assert_eq!(body["tainted"], json!(true));
        assert_eq!(body["runner_node_id"], json!("host-1"));
        assert_eq!(body["snapshot"]["provider"], json!("gcp"));
        assert!(body["snapshot"].get("rogue_secret").is_none());
    }

    #[tokio::test]
    async fn helm_requires_an_explicit_workspace_runner_and_valid_review() {
        let state = test_state();
        let ws = Uuid::now_v7();
        let uri = "/api/v1/k8s/releases?context=dev&node_id=host";
        let companion = CompanionAuth {
            device_id: Uuid::now_v7(),
            owner_scope: false,
        };
        assert_eq!(
            call_route(state.clone(), uri, test_user(ws), Some(companion))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        for query in ["&version=1.0.0", "&release=vesper&version=latest"] {
            assert_eq!(
                call_route(state.clone(), &format!("{uri}{query}"), test_user(ws), None)
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        let _wild = register_node(&state, ws, "wild", vec!["job:*"]);
        let _foreign = register_node(&state, Uuid::now_v7(), "foreign", vec!["job:helm_review"]);
        let mut conn = register_node(&state, ws, "host", vec!["job:helm_review"]);
        for id in ["wild", "foreign", "missing"] {
            let (_, body) =
                call_route(state.clone(), &uri.replace("host", id), test_user(ws), None).await;
            assert!(body["review"].is_null() && body["reason"].is_string());
        }
        let jobs = Arc::clone(&state.node_jobs);
        let responder = tokio::spawn(async move {
            for revision in [1, 0] {
                let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
                    panic!("wrong frame")
                };
                assert_eq!(req.kind, NodeJobKind::HelmReview);
                assert_eq!(req.payload["context"], "dev");
                assert!(req.secrets.is_empty());
                jobs.handle_result("host",NodeJobResult{job_id:req.job_id,kind:req.kind,ok:true,error:None,output:json!({
                    "installed":[{"release":"vesper","version":"0.9.9","revision":revision,"status":"deployed","raw":"private"}],
                    "preview":null,"extra":"private"
                })});
            }
        });
        let (status, body) = call_route(state.clone(), uri, test_user(ws), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["tainted"], true);
        assert_eq!(body["review"]["installed"][0]["revision"], 1);
        assert!(!body.to_string().contains("private"));
        assert_eq!(
            call_route(state, uri, test_user(ws), None).await.0,
            StatusCode::CONFLICT
        );
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn control_preview_strips_host_evidence_and_rejects_invalid_checks() {
        let state = test_state();
        let ws = Uuid::now_v7();
        let uri = "/api/v1/k8s/releases?context=dev&node_id=host&release=vesper&version=1.2.3";
        let mut conn = register_node(&state, ws, "host", vec!["job:helm_review"]);
        let jobs = Arc::clone(&state.node_jobs);
        let responder = tokio::spawn(async move {
            for signature in ["unknown", "untrusted text"] {
                let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
                    panic!("wrong frame")
                };
                assert_eq!(req.kind, NodeJobKind::HelmReview);
                assert_eq!(req.payload["release"], "vesper");
                assert!(req.secrets.is_empty());
                jobs.handle_result("host",NodeJobResult{
                    job_id:req.job_id, kind:req.kind, ok:true, error:None,
                    output:json!({
                        "installed":[],
                        "preview":{"release":"vesper","version":"1.2.3","chart_sha256":"b".repeat(64),
                            "values_sha256":"c".repeat(64),"changes":[],"secrets_omitted":false},
                        "readiness":{
                            "checked_at":chrono::Utc::now().timestamp(),"deployment":"failed","storage":"unknown",
                            "permissions":"unknown","backup":"unknown","migration":"init_container",
                            "chart_signature":signature,"image_signature":"passed","pod_uid_sha256":"d".repeat(64),
                            "raw":"private values","control_plane_activity":{"turns":42}
                        }
                    })
                });
            }
        });
        let (status, body) = call_route(state.clone(), uri, test_user(ws), None).await;
        assert_eq!(status, StatusCode::OK);
        let report = &body["review"]["readiness"];
        assert_eq!(report["deployment"], "failed");
        assert!(report.get("pod_uid_sha256").is_none());
        assert!(report.get("raw").is_none());
        assert!(report.get("control_plane_activity").is_none());
        assert!(body["control_plane_activity"].is_null());
        assert_eq!(
            call_route(state, uri, test_user(ws), None).await.0,
            StatusCode::CONFLICT
        );
        responder.await.unwrap();
    }

    async fn post_runner(
        state: AppState,
        user: User,
        action: &str,
        body: Value,
        companion: bool,
    ) -> (StatusCode, Value) {
        post_action(
            state,
            user,
            &format!("runner-deployments/{action}"),
            body,
            companion,
        )
        .await
    }
    async fn post_action(
        state: AppState,
        user: User,
        action: &str,
        body: Value,
        companion: bool,
    ) -> (StatusCode, Value) {
        let mut req = Request::post(format!("/api/v1/k8s/{action}"))
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut().insert(user);
        if companion {
            req.extensions_mut().insert(CompanionAuth {
                device_id: Uuid::now_v7(),
                owner_scope: false,
            });
        }
        let resp = router().with_state(state).oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn runner_deploy_requires_owner_explicit_host_and_fixed_release() {
        let ws = Uuid::now_v7();
        let mut state = test_state();
        let _wild = register_node(&state, ws, "wild", vec!["job:*", "job:helm_review"]);
        let _foreign = register_node(&state, Uuid::now_v7(), "foreign", vec!["job:runner_deploy"]);
        let mut body = json!({"node_id":"wild","context":"dev","version":"1.2.3"});
        assert_eq!(
            post_runner(state.clone(), test_user(ws), "prepare", body.clone(), true)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        state.anonymous_api = true;
        assert_eq!(
            post_runner(state.clone(), test_user(ws), "prepare", body.clone(), false)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        state.anonymous_api = false;
        for node in ["wild", "foreign", "missing"] {
            body["node_id"] = json!(node);
            assert_eq!(
                post_runner(state.clone(), test_user(ws), "prepare", body.clone(), false)
                    .await
                    .0,
                StatusCode::CONFLICT
            );
        }
        for tag in ["--set", "tag,other=bad", "two words", "../etc"] {
            body["image_tag"] = json!(tag);
            assert_eq!(
                post_runner(state.clone(), test_user(ws), "prepare", body.clone(), false)
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        body["release"] = json!("vesper");
        assert_eq!(
            post_runner(state.clone(), test_user(ws), "prepare", body, false)
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let wrong = json!({"node_id":"host","context":"dev","confirm_release":"vesper","plan_id":"a".repeat(32)});
        assert_eq!(
            post_runner(state, test_user(ws), "approve", wrong, false)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn runner_deploy_accepts_only_a_matching_receipt_and_hides_raw_output() {
        let ws = Uuid::now_v7();
        let state = test_state();
        let mut conn = register_node(&state, ws, "host", vec!["job:runner_deploy"]);
        let jobs = Arc::clone(&state.node_jobs);
        let user = test_user(ws);
        let owner = user.id;
        let responder = tokio::spawn(async move {
            for id in ["a", "b"] {
                let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
                    panic!("unexpected frame")
                };
                assert_eq!(req.kind, NodeJobKind::RunnerDeploy);
                assert_eq!(req.workspace_id, ws.to_string());
                assert_eq!(req.payload["owner_id"], owner.to_string());
                assert_eq!(req.payload["command"]["action"], "approve");
                assert!(req.secrets.is_empty());
                jobs.handle_result("host",NodeJobResult{kind:req.kind,job_id:req.job_id,ok:true,error:None,output:json!({
                    "operations":[{"plan_id":id.repeat(32),"version":"1.2.3","started_at":100,"updated_at":101,"stage":"checking","previous_revision":2,"stderr":"private"}],
                    "values":"private"
                })});
            }
        });
        let body = json!({"node_id":"host","context":"dev","plan_id":"a".repeat(32),"confirm_release":"vesper-runner"});
        let (status, receipt) =
            post_runner(state.clone(), user.clone(), "approve", body.clone(), false).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(receipt["report"]["operations"][0]["stage"], "checking");
        assert!(!receipt.to_string().contains("private"));
        assert_eq!(
            post_runner(state, user, "approve", body, false).await.0,
            StatusCode::CONFLICT
        );
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn control_upgrade_requires_consent_capability_and_api_owned_evidence() {
        let ws = Uuid::now_v7();
        let mut state = test_state();
        let _wild = register_node(&state, ws, "host", vec!["job:*", "job:runner_deploy"]);
        let body = json!({"node_id":"host","context":"dev","confirm_release":"vesper","plan_id":"a".repeat(32),"acknowledge_downtime":true});
        let route = "control-plane-upgrades/approve";
        let post = |s, b, c| post_action(s, test_user(ws), route, b, c);
        assert_eq!(
            post(state.clone(), body.clone(), true).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post(state.clone(), body.clone(), false).await.0,
            StatusCode::CONFLICT
        );
        for (key, value, status) in [
            (
                "confirm_release",
                json!("vesper-runner"),
                StatusCode::BAD_REQUEST,
            ),
            (
                "acknowledge_downtime",
                json!(false),
                StatusCode::BAD_REQUEST,
            ),
            (
                "instance",
                json!({"schema":123}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let mut invalid = body.clone();
            invalid[key] = value;
            assert_eq!(post(state.clone(), invalid, false).await.0, status);
        }
        state.anonymous_api = true;
        assert_eq!(post(state, body, false).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn control_upgrade_history_survives_pod_change_and_filters_host_output() {
        let ws = Uuid::now_v7();
        let state = test_state();
        let mut conn = register_node(&state, ws, "host", vec!["job:control_plane_upgrade"]);
        let jobs = state.node_jobs.clone();
        let responder = tokio::spawn(async move {
            for stage in ["reconnecting", "applying_policy"] {
                let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
                    panic!("unexpected frame")
                };
                assert_eq!(req.kind, NodeJobKind::ControlPlaneUpgrade);
                assert!(req.payload["instance"].is_null() && req.secrets.is_empty());
                assert_eq!(req.payload["target"]["command"]["action"], "history");
                jobs.handle_result("host",NodeJobResult{kind:req.kind,job_id:req.job_id,ok:true,error:None,output:json!({
                    "operations":[{"plan_id":"a".repeat(32),"version":"1.2.3","started_at":100,"updated_at":101,"stage":stage,"previous_revision":2,"stderr":"private"}],
                    "values":"private"
                })});
            }
        });
        let url = "/api/v1/k8s/control-plane-upgrades?node_id=host&context=dev";
        let (status, data) = call_route(state.clone(), url, test_user(ws), None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!data.to_string().contains("private"));
        assert_eq!(data["report"]["operations"][0]["stage"], "reconnecting");
        assert_eq!(
            call_route(state, url, test_user(ws), None).await.0,
            StatusCode::CONFLICT
        );
        responder.await.unwrap();
    }

    #[tokio::test]
    async fn upgrade_checks_all_workspaces_without_disclosing_foreign_activity() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let mut state = test_state();
        state.pool = db.pool.clone();
        assert!(readiness::idle_schema(&state).await.is_some());
        sqlx::query("WITH ws AS (
            INSERT INTO workspaces(name,slug) VALUES ('Other','other') RETURNING id
        ), agent AS (
            INSERT INTO agents(workspace_id,name,handle)
            SELECT id,'Other','other' FROM ws RETURNING id,workspace_id
        ) INSERT INTO runs (workspace_id,agent_id,mode,state,resolved_spec,harness,model,purpose)
          SELECT workspace_id,id,'managed','running','{}'::jsonb,'codex','test','research' FROM agent")
            .execute(&state.pool).await.unwrap();
        let local = readiness::activity(&state.pool, Uuid::now_v7(), false)
            .await
            .unwrap();
        assert_eq!(serde_json::to_value(local).unwrap()["background_runs"], 0);
        assert!(readiness::idle_schema(&state).await.is_none());
        db.close().await;
    }
}
