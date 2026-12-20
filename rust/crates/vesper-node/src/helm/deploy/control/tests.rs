use super::*;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn fixture() -> (tempfile::TempDir, Control, UpgradeRequest) {
    let (root, helm, _) = readiness::tests::fixture();
    for bin in ["crane", "cosign"] {
        fs::hard_link(&helm.helm, root.path().join(bin)).unwrap();
    }
    let receipt = json!({"context":"dev","namespace_uid":"ns-id","claim_uid":"pvc-id","release_revision":2,
        "captured_at":now()-300,"restored_at":now()-100,"database_restored":true,"blobs_restored":true,"secrets_key_verified":true});
    fs::write(root.path().join("receipt"), receipt.to_string()).unwrap();
    let host = RunnerDeployHandler {
        helm,
        context: "dev".into(),
        root: root.path().join("journal"),
        pending: Default::default(),
    };
    let control = Control {
        host,
        health: "https://example.invalid/api/v1/health".parse().unwrap(),
        generation: Default::default(),
        pending: Default::default(),
    };
    let req = UpgradeRequest {
        target: RunnerDeployRequest {
            context: "dev".into(),
            node_id: "host".into(),
            owner_id: "owner".into(),
            command: DeployCommand::Prepare {
                version: "1.0.1".into(),
                image_tag: None,
            },
        },
        instance: Some(Instance {
            schema: 288,
            version: "1.0.0".into(),
            pod_sha256: hex::encode(Sha256::digest("pod-private")),
        }),
    };
    (root, control, req)
}

async fn wait(control: &Control, req: &UpgradeRequest, expected: DeployStage) {
    let history = UpgradeRequest {
        target: RunnerDeployRequest {
            command: DeployCommand::History,
            ..req.target.clone()
        },
        instance: None,
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let stage = control.run("ws", &history).await.unwrap().operations[0].stage;
            if stage == expected {
                return;
            }
            assert!(stage.active(), "expected {expected:?}, got {stage:?}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn helm_upgrade_rechecks_inputs_and_binds_consent() {
    let (dir, control, mut req) = fixture();
    req.instance.as_mut().unwrap().schema = 290;
    assert_eq!(control.run("ws", &req).await.unwrap_err(), "checks");
    req.instance.as_mut().unwrap().schema = 288;
    let plan = control.run("ws", &req).await.unwrap().plan.unwrap();
    req.target.command = DeployCommand::Approve {
        plan_id: plan.plan_id,
    };
    assert_eq!(control.run("other", &req).await.unwrap_err(), "expired");
    fs::write(
        dir.path().join("k8s/vesper/control-plane-values.yaml"),
        "changed",
    )
    .unwrap();
    control.run("ws", &req).await.unwrap();
    wait(&control, &req, Stale).await;
    assert!(!dir.path().join("writes").exists());
}

#[tokio::test]
async fn helm_upgrade_survives_lost_receipt_and_requires_reconnection() {
    let (dir, mut control, mut req) = fixture();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    control.health = format!("http://{}/api/v1/health", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let plan = control.run("ws", &req).await.unwrap().plan.unwrap();
    req.target.command = DeployCommand::Approve {
        plan_id: plan.plan_id,
    };
    drop(control.run("ws", &req).await.unwrap());
    wait(&control, &req, Reconnecting).await;
    let duplicate = control.run("ws", &req).await.unwrap();
    assert_eq!(duplicate.operations.len(), 1);
    assert_eq!(duplicate.operations[0].stage, Reconnecting);
    control.generation.fetch_add(1, Ordering::Release);
    let api = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0; 1024];
        let n = stream.read(&mut buf).await.unwrap();
        let get = std::str::from_utf8(&buf[..n]).unwrap();
        assert!(
            get.starts_with("GET /api/v1/health ")
                && !get.to_lowercase().contains("authorization:")
        );
        let body=json!({"status":"ok","version":"1.0.1","checks":{"postgres":{"ok":true},"s3":{"ok":true}}}).to_string();
        stream
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    });
    wait(&control, &req, Succeeded).await;
    api.await.unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("writes")).unwrap(),
        "write\n"
    );
}

#[test]
fn helm_upgrade_denies_secret_rotation_storage_and_unpinned_images() {
    let (root, _, _) = fixture();
    let deployment = fs::read_to_string(root.path().join("deployment")).unwrap();
    let before = format!(
        "{deployment}\n---\napiVersion: v1\nkind: Secret\ntype: Opaque\nmetadata: {{name: db, namespace: vesper, labels: {{app.kubernetes.io/component: postgresql}}}}\ndata: {{key: sample}}\n"
    );
    let digest = "a".repeat(64);
    let after = before.replace("vesper:1.0.1", &format!("vesper@sha256:{digest}"));
    let check = |s: &str| check_render(before.as_bytes(), s.as_bytes(), &digest, "1.0.1", 289);
    assert_eq!(check(&after).unwrap(), "api");
    for bad in [
        &before,
        &after.replace("sample", "changed"),
        &after.replace("claimName: data", "claimName: other"),
        &after.replace("namespace: vesper", "namespace: other"),
    ] {
        assert_eq!(check(bad), Err("scope"));
    }
}
