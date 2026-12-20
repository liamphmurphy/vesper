use super::{Arc, Harness, Uuid, json};
use vesper_node_proto::{NodeAdminState, NodeJobKind, NodeJobResult, NodePowerState, ServerFrame};
use vesper_realtime::node_jobs::NodeJobDispatcher;
use vesper_realtime::node_lease::{NodeLeaseCoordinator, NodeRegistration};

#[tokio::test]
async fn k8s_snapshot_requires_explicit_capable_workspace_node_and_strips_extra_fields() {
    let Some(mut h) = Harness::new().await else {
        return;
    };
    let tool = "k8s_snapshot";

    // Dispatcher offline -> clear conflict error.
    assert!(
        h.call(tool, json!({}))
            .await
            .unwrap_err()
            .mcp_message()
            .contains("offline")
    );

    let leases = Arc::new(NodeLeaseCoordinator::default());
    let jobs = Arc::new(NodeJobDispatcher::new(leases.clone()));
    h.deps.node_jobs = Some(jobs.clone());

    // A legacy wildcard node ("job:*") or a node in another workspace does NOT satisfy k8s_snapshot.
    let _wild = leases
        .register_node(NodeRegistration {
            node_id: "wildcard-runner".into(),
            workspace_id: h.ws,
            name: "wildcard".into(),
            hostname: "host".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["codex".into()],
            capabilities: vec!["job:*".into()],
            slot_limit: 1,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: vec![],
            disk_stats: Default::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "test".into(),
            running_turn_ids: vec![],
            pinned_chat_id: None,
        })
        .unwrap();
    let _foreign = leases
        .register_node(NodeRegistration {
            node_id: "foreign-host".into(),
            workspace_id: Uuid::now_v7(),
            name: "foreign".into(),
            hostname: "foreign".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["host".into()],
            capabilities: vec!["job:k8s_snapshot".into()],
            slot_limit: 1,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: vec![],
            disk_stats: Default::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "test".into(),
            running_turn_ids: vec![],
            pinned_chat_id: None,
        })
        .unwrap();

    assert!(
        h.call(tool, json!({}))
            .await
            .unwrap_err()
            .mcp_message()
            .contains("job:k8s_snapshot")
    );

    // Register an enrolled workspace host node advertising job:k8s_snapshot.
    let mut conn = leases
        .register_node(NodeRegistration {
            node_id: "local-app-host".into(),
            workspace_id: h.ws,
            name: "Mac Host".into(),
            hostname: "macbook".into(),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["host".into()],
            capabilities: vec!["job:k8s_snapshot".into()],
            slot_limit: 2,
            active_slots: 0,
            power_state: NodePowerState::Ac,
            ac_only: false,
            admin_state: NodeAdminState::Active,
            tailscale_addrs: vec![],
            disk_stats: Default::default(),
            sandbox_kind: Default::default(),
            resources: Default::default(),
            version: "test".into(),
            running_turn_ids: vec![],
            pinned_chat_id: None,
        })
        .unwrap();

    // Flag injection and foreign node_id are rejected before dispatching any frame.
    assert!(
        h.call(tool, json!({"context": "--kubeconfig=/etc/shadow"}))
            .await
            .is_err()
    );
    assert!(
        h.call(tool, json!({"namespace": "Bad_Namespace"}))
            .await
            .is_err()
    );
    assert!(
        h.call(tool, json!({"node_id": "foreign-host"}))
            .await
            .is_err()
    );
    assert!(conn.rx.try_recv().is_err());

    let respond = async {
        let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
            panic!("expected k8s_snapshot job request")
        };
        assert_eq!(req.kind, NodeJobKind::K8sSnapshot);
        assert_eq!(req.workspace_id, h.ws.to_string());
        assert!(req.secrets.is_empty());
        assert_eq!(
            req.payload,
            json!({"context": "gke_proj_us-west1-a_vesper", "namespace": "vesper"})
        );
        assert!(jobs.handle_result(
            "local-app-host",
            NodeJobResult {
                job_id: req.job_id,
                kind: req.kind,
                ok: true,
                output: json!({
                    "contexts": [{
                        "name": "gke_proj_us-west1-a_vesper",
                        "auth_kind": "exec",
                        "provider_hint": "gcp",
                        "is_current": true,
                        "smuggled_secret": "MUST_BE_DROPPED"
                    }],
                    "active_context": "gke_proj_us-west1-a_vesper",
                    "provider": "gcp",
                    "regions": ["us-west1"],
                    "zones": ["us-west1-a"],
                    "namespace_scope": "vesper",
                    "collected_at": "2026-12-19T22:00:00Z",
                    "elapsed_ms": 580,
                    "nodes": [{"name": "gke-pool-1", "provider": "gcp", "ready": true}],
                    "deployments": [{
                        "namespace": "vesper",
                        "name": "vesper-api",
                        "desired_replicas": 1,
                        "ready_replicas": 1,
                        "updated_replicas": 1,
                        "available_replicas": 1
                    }],
                    "replica_sets": [],
                    "pods": [{
                        "namespace": "vesper",
                        "name": "vesper-api-abc",
                        "deployment_name": "vesper-api",
                        "phase": "Running",
                        "ready_containers": 1,
                        "total_containers": 1,
                        "restarts": 0,
                        "raw_env_leak": "MUST_BE_DROPPED"
                    }],
                    "services": [],
                    "ingresses": [],
                    "total_pods": 1,
                    "truncated": false,
                    "unexpected_top_level": "MUST_BE_DROPPED"
                }),
                error: None,
            }
        ));
    };

    let (reply, ()) = tokio::join!(
        h.call(
            tool,
            json!({"context": "gke_proj_us-west1-a_vesper", "namespace": "vesper"}),
        ),
        respond
    );
    let reply = reply.unwrap();
    assert_eq!(reply["runner_node_id"], "local-app-host");
    assert_eq!(reply["tainted"], true);
    assert_eq!(reply["snapshot"]["provider"], "gcp");
    assert_eq!(
        reply["snapshot"]["pods"][0]["deployment_name"],
        "vesper-api"
    );

    let dumped = serde_json::to_string(&reply).unwrap();
    assert!(
        !dumped.contains("MUST_BE_DROPPED"),
        "server sanitizer left unknown fields in {dumped}"
    );
}
