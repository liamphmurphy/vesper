use super::{Arc, Harness, json};
use vesper_node_proto::{NodeAdminState, NodeJobKind, NodeJobResult, NodePowerState, ServerFrame};
use vesper_realtime::node_jobs::NodeJobDispatcher;
use vesper_realtime::node_lease::{NodeLeaseCoordinator, NodeRegistration};

#[tokio::test]
async fn mesh_inference_checks_scope_before_dispatch_and_sends_only_prompt_and_model() {
    let Some(mut h) = Harness::new().await else {
        return;
    };
    let cap = "inference:ollama:qwen:32b";
    let args = json!({"prompt":"hello","capability":cap});
    let tool = "mesh_inference";
    assert!(
        h.call(tool, args.clone())
            .await
            .unwrap_err()
            .mcp_message()
            .contains("disabled")
    );
    let leases = Arc::new(NodeLeaseCoordinator::default());
    let jobs = Arc::new(NodeJobDispatcher::new(leases.clone()));
    h.deps.node_jobs = Some(jobs.clone());
    let mut conn = leases
        .register_node(NodeRegistration {
            node_id: "runner".into(),
            workspace_id: h.ws,
            name: "runner".into(),
            hostname: "host".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["codex".into()],
            capabilities: vec!["job:inference".into(), cap.into()],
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
    let catalog = h.call("list_local_models", json!({})).await.unwrap();
    assert_eq!(catalog["mesh_capabilities"], json!([cap]));
    let svc = h.deps.local_models.as_ref().unwrap();
    svc.set_space_local_only(h.ws, h.space, true).await.unwrap();
    assert!(
        h.call(tool, args.clone())
            .await
            .unwrap_err()
            .mcp_message()
            .contains("local-only")
    );
    svc.set_space_local_only(h.ws, h.space, false)
        .await
        .unwrap();
    assert!(
        h.call(
            tool,
            json!({"prompt":"hello","capability":"inference:ollama:qwen:7b"})
        )
        .await
        .is_err()
    );
    assert!(conn.rx.try_recv().is_err());
    let respond = async {
        let ServerFrame::NodeJobRequest(req) = conn.rx.recv().await.unwrap() else {
            panic!("expected inference job")
        };
        assert_eq!(req.kind, NodeJobKind::Inference);
        assert_eq!(req.workspace_id, h.ws.to_string());
        assert!(req.secrets.is_empty());
        assert_eq!(req.payload, args);
        assert!(jobs.handle_result(
            "runner",
            NodeJobResult {
                job_id: req.job_id,
                kind: req.kind,
                ok: true,
                output: json!({"content":"world","usage":{"prompt_tokens":3,"junk":"x"}}),
                error: None
            }
        ));
    };
    let (reply, ()) = tokio::join!(h.call(tool, args.clone()), respond);
    let reply = reply.unwrap();
    assert_eq!(reply["content"], "world");
    assert_eq!(reply["usage"], json!({"prompt_tokens":3}));
}
