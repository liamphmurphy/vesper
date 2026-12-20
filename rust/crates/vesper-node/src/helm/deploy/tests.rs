use super::*;
use std::os::unix::fs::PermissionsExt;
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

fn fixture() -> (tempfile::TempDir, RunnerDeployHandler) {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("fixture");
    let dir = root.path().join("k8s/vesper");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("runner-values.yaml"), "replicas: 1").unwrap();
    fs::write(dir.join("runner-networkpolicy.yaml"),"apiVersion: networking.k8s.io/v1\nkind: NetworkPolicy\nmetadata: {namespace: vesper, name: vesper-runner-to-control-plane}\nspec: {podSelector: {matchLabels: {app.kubernetes.io/instance: vesper-runner}}, egress: []}").unwrap();
    fs::write(&bin,r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
case "$1" in
  --kube-context=dev)
    test "$2 $3" = "--namespace vesper"
    shift 3
    case "$1" in
      list)
        case "$*" in *--pending*) ;; *) exit 3;; esac
        if test -f pending; then
          echo '[{"name":"vesper-runner","chart":"vesper-runner-1.2.3","revision":3,"status":"pending-upgrade"}]'
        elif test -f existing && test -f installed; then
          echo '[{"name":"vesper-runner","chart":"vesper-runner-1.2.3","revision":3,"status":"deployed"}]'
        elif test -f existing; then
          echo '[{"name":"vesper-runner","chart":"vesper-runner-1.2.1","revision":2,"status":"deployed"}]'
        elif test -f installed; then
          echo '[{"name":"vesper-runner","chart":"vesper-runner-1.2.3","revision":1,"status":"deployed"}]'
        else echo '[]'; fi;;
      get)
        test "$*" = 'get manifest vesper-runner --revision 2'
        echo 'apiVersion: apps/v1
kind: StatefulSet
metadata: {name: vesper-runner, namespace: vesper}
spec: {replicas: 2}'
        if test -f foreign; then
            echo '---
apiVersion: v1
kind: ServiceAccount
metadata: {name: unrelated}'
        fi;;
      pull)
        test "$2" = "oci://ghcr.io/liamphmurphy/charts/vesper-runner"
        test "$3 $5 $6" = "--destination --version 1.2.3"
        echo archive > "$4/vesper-runner-1.2.3.tgz";;
      template)
        test "$2" = vesper-runner
        if test -f existing; then test "$8" = --is-upgrade; fi
        test "$6 $7" = '--set-string image.tag=v1.2.4'
        echo 'apiVersion: apps/v1
kind: StatefulSet
metadata: {name: vesper-runner, namespace: vesper}
spec: {replicas: 1}' ;;
      upgrade)
        test "$2 $3" = '--install vesper-runner'
        test -f "$4" && test -f "$6"
        test "$6" != "$PWD/k8s/vesper/runner-values.yaml"
        test -f policy
        shift 6
        test "$*" = '--reset-values --no-hooks --skip-crds --wait --timeout 600s --set-string image.tag=v1.2.4'
        echo helm >>writes
        test ! -f fail || exit 2
        touch installed;;
      *) exit 3;;
    esac;;
  --context=dev)
    shift
    case "$*" in
      'get namespace vesper -o jsonpath={.metadata.uid}') echo namespace-id;;
      '-n vesper get networkpolicy vesper-runner-to-control-plane --ignore-not-found -o json') exit 0;;
      '-n vesper apply -f '*)
        test -f "$5"
        echo policy >>writes
        touch policy;;
      '-n vesper rollout status statefulset/vesper-runner --timeout=90s') test -f installed;;
      *) exit 3;;
    esac;;
  *) exit 4;;
esac
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = KubectlSnapshotConfig {
        kubectl_bin: bin.clone(),
        path_env: "/usr/bin:/bin".into(),
        home_dir: None,
        kubeconfig_env: None,
        timeout: Duration::from_secs(5),
    };
    let helm = HelmReviewHandler {
        receipt: None,
        cfg,
        helm: bin,
        infra: Some(root.path().into()),
        slots: Arc::new(Semaphore::new(1)),
    };
    let host = RunnerDeployHandler {
        helm,
        root: root.path().join("journal"),
        pending: Default::default(),
        context: "dev".into(),
    };
    (root, host)
}
fn request(command: DeployCommand) -> RunnerDeployRequest {
    RunnerDeployRequest {
        context: "dev".into(),
        node_id: "mac".into(),
        owner_id: "owner".into(),
        command,
    }
}
async fn review(host: &RunnerDeployHandler) -> RunnerDeployRequest {
    let cmd = request(DeployCommand::Prepare {
        version: "1.2.3".into(),
        image_tag: Some("v1.2.4".into()),
    });
    let report = host.run("ws", &cmd).await.unwrap();
    assert!(report.valid_for(&cmd));
    let plan = report.plan.unwrap();
    assert_eq!(plan.preview.changes.len(), 2);
    request(DeployCommand::Approve {
        plan_id: plan.plan_id,
    })
}
async fn completed(host: &RunnerDeployHandler) -> DeployStage {
    for _ in 0..250 {
        let stage = host
            .run("ws", &request(DeployCommand::History))
            .await
            .unwrap()
            .operations[0]
            .stage;
        if !stage.active() {
            return stage;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("worker did not settle")
}

#[tokio::test]
async fn runner_deploy_outlives_session_and_records_exactly_one_receipt() {
    let (root, host) = fixture();
    let approve = review(&host).await;
    assert!(!root.path().join("writes").exists());
    let cancel = CancellationToken::new();
    let kind = NodeJobKind::RunnerDeploy;
    let ctx = NodeJobContext::new(
        "job".into(),
        kind,
        cancel.clone(),
        unbounded_channel().1,
        unbounded_channel().0,
    );
    let result = host
        .handle(
            ctx,
            NodeJobRequest {
                job_id: "job".into(),
                workspace_id: "ws".into(),
                kind,
                payload: serde_json::to_value(&approve).unwrap(),
                secrets: Default::default(),
            },
        )
        .await;
    assert!(result.ok);
    cancel.cancel();
    assert_eq!(host.run("ws", &approve).await.unwrap().operations.len(), 1);
    assert_eq!(completed(&host).await, Succeeded);
    let restarted = RunnerDeployHandler {
        pending: Default::default(),
        ..host
    };
    assert_eq!(
        restarted.run("ws", &approve).await.unwrap().operations[0].stage,
        Succeeded
    );
    assert_eq!(
        fs::read_to_string(root.path().join("writes")).unwrap(),
        "policy\nhelm\n"
    );
}

#[tokio::test]
async fn runner_deploy_denies_cross_target_expired_and_changed_inputs() {
    let (root, host) = fixture();
    let approve = review(&host).await;
    assert!(host.run("foreign", &approve).await.is_err());
    let mut other = approve.clone();
    other.context = "prod".into();
    assert!(host.run("ws", &other).await.is_err());
    other = approve.clone();
    other.owner_id = "other".into();
    assert!(host.run("ws", &other).await.is_err());
    host.pending.lock().await.as_mut().unwrap().plan.expires_at = 1;
    assert!(host.run("ws", &approve).await.is_err());
    let approve = review(&host).await;
    fs::write(
        root.path().join("k8s/vesper/runner-values.yaml"),
        "replicas: 2",
    )
    .unwrap();
    host.run("ws", &approve).await.unwrap();
    assert_eq!(completed(&host).await, Stale);
    let approve = review(&host).await;
    fs::write(root.path().join("k8s/vesper/runner-networkpolicy.yaml"),"apiVersion: networking.k8s.io/v1\nkind: NetworkPolicy\nmetadata: {namespace: vesper, name: vesper-runner-to-control-plane}\nspec: {podSelector: {matchLabels: {app.kubernetes.io/instance: vesper-runner}}, egress: [{}]}").unwrap();
    host.run("ws", &approve).await.unwrap();
    assert_eq!(completed(&host).await, Stale);
    assert!(!root.path().join("writes").exists());
}

#[tokio::test]
async fn runner_deploy_records_partial_failure_and_never_replays_after_host_loss() {
    let (root, host) = fixture();
    fs::write(root.path().join("fail"), "fail").unwrap();
    let approve = review(&host).await;
    host.run("ws", &approve).await.unwrap();
    assert_eq!(completed(&host).await, UpgradeFailed);
    let dir = fs::read_dir(&host.root)
        .unwrap()
        .flatten()
        .find(|entry| entry.path().is_dir())
        .unwrap()
        .path();
    let mut journal = Journal::open(dir).unwrap();
    journal.record(Upgrading).unwrap();
    assert_eq!(
        host.run("ws", &approve).await.unwrap().operations[0].stage,
        Upgrading
    );
    drop(journal);
    assert_eq!(
        host.run("ws", &approve).await.unwrap().operations[0].stage,
        Interrupted
    );
    assert_eq!(
        fs::read_to_string(root.path().join("writes")).unwrap(),
        "policy\nhelm\n"
    );
}

#[tokio::test]
async fn runner_deploy_verifies_upgrades_and_refuses_foreign_removals() {
    let (root, host) = fixture();
    fs::write(root.path().join("existing"), "").unwrap();
    let approve = review(&host).await;
    host.run("ws", &approve).await.unwrap();
    assert_eq!(completed(&host).await, Succeeded);
    let (root, host) = fixture();
    for file in ["existing", "foreign"] {
        fs::write(root.path().join(file), "").unwrap();
    }
    let cmd = request(DeployCommand::Prepare {
        version: "1.2.3".into(),
        image_tag: Some("v1.2.4".into()),
    });
    assert_eq!(host.run("ws", &cmd).await.unwrap_err(), "scope");
    assert!(!root.path().join("writes").exists());
}

#[tokio::test]
async fn runner_deploy_excludes_other_callers_and_pending_releases() {
    let (root, host) = fixture();
    let cmd = request(DeployCommand::Prepare {
        version: "1.2.3".into(),
        image_tag: Some("v1.2.4".into()),
    });
    let lock = Journal::open(host.root.join("another-owner")).unwrap();
    assert_eq!(host.run("ws", &cmd).await.unwrap_err(), "busy");
    drop(lock);
    fs::write(root.path().join("pending"), "").unwrap();
    assert_eq!(host.run("ws", &cmd).await.unwrap_err(), "unhealthy");
    assert!(!root.path().join("writes").exists());
}
