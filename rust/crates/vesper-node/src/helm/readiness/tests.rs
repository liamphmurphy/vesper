#![allow(clippy::unwrap_used)]

use super::*;
use serde_json::json;

#[test]
fn receipt_requires_the_same_target_and_a_recent_complete_restore() {
    let mut r = RestoreReceipt {
        context: "dev".into(),
        namespace_uid: "ns".into(),
        claim_uid: "claim".into(),
        release_revision: 2,
        captured_at: 100,
        restored_at: 110,
        database_restored: true,
        blobs_restored: true,
        secrets_key_verified: true,
    };
    assert_eq!(
        r.assess("dev", "ns", "claim", 2, 150),
        (Check::Passed, Some(100))
    );
    for (context, ns, pvc, revision, now) in [
        ("prod", "ns", "claim", 2, 150),
        ("dev", "other", "claim", 2, 150),
        ("dev", "ns", "new", 2, 150),
        ("dev", "ns", "claim", 3, 150),
        ("dev", "ns", "claim", 2, 109),
        ("dev", "ns", "claim", 2, 86_501),
    ] {
        assert_eq!(r.assess(context, ns, pvc, revision, now).0, Check::Failed);
    }
    r.blobs_restored = false;
    assert_eq!(r.assess("dev", "ns", "claim", 2, 150).0, Check::Failed);
}

#[test]
fn migration_detection_distinguishes_disabled_hooks_and_mismatched_images() {
    let hook = br#"kind: Job
metadata:
  annotations: {helm.sh/hook: 'pre-install,pre-upgrade'}
spec:
  template:
    spec:
      containers: [{name: migrate, command: [vesper, migrate], image: test}]"#;
    let init = json!({"initContainers":[{"name":"migrate","command":["vesper","migrate"],"image":"test"}]});
    assert_eq!(migration(hook, &Value::Null, "test"), MigrationMode::Hook);
    assert_eq!(migration(b"", &init, "test"), MigrationMode::InitContainer);
    assert_eq!(migration(hook, &init, "test"), MigrationMode::Unknown);
    assert_eq!(
        migration(hook, &Value::Null, "other"),
        MigrationMode::Unknown
    );
    assert_eq!(
        migration(b"", &Value::Null, "test"),
        MigrationMode::Disabled
    );
}

#[test]
fn a_signed_manifest_must_reference_the_reviewed_archive() {
    let manifest = br#"{"layers":[{"mediaType":"application/vnd.cncf.helm.chart.content.v1.tar+gzip","digest":"sha256:abc"}]}"#;
    let digest = hex::encode(Sha256::digest(manifest));
    assert!(chart_layer(manifest, &digest, "abc"));
    assert!(!chart_layer(manifest, &digest, "replaced"));
    assert!(!chart_layer(manifest, "other", "abc"));
}

#[cfg(unix)]
pub(in crate::helm) fn fixture() -> (tempfile::TempDir, HelmReviewHandler, HelmReviewRequest) {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("k8s/vesper");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("control-plane-values.yaml"), "private-values").unwrap();
    let bin = root.path().join("fixture");
    let manifest = r#"apiVersion: apps/v1
kind: Deployment
metadata: {name: api, namespace: vesper, annotations: {vesper.dev/schema-version: "289"}}
spec:
  replicas: 1
  strategy: {type: Recreate}
  template:
    spec:
      volumes: [{name: blobs, persistentVolumeClaim: {claimName: data}}]
      containers: [{name: vesper-control-plane, env: [{name: VESPER_VERSION, value: '1.0.1'}], image: 'ghcr.io/liamphmurphy/vesper:1.0.1'}]
      initContainers: [{name: migrate, env: [{name: VESPER_VERSION, value: '1.0.1'}], image: 'ghcr.io/liamphmurphy/vesper:1.0.1', command: [vesper, migrate]}]"#;
    std::fs::write(root.path().join("deployment"), manifest).unwrap();
    let layer =
        json!({"layers":[{"mediaType":"application/vnd.cncf.helm.chart.content.v1.tar+gzip",
            "digest":format!("sha256:{}",hex::encode(Sha256::digest("archive")))}]})
        .to_string();
    let digest = hex::encode(Sha256::digest(layer.as_bytes()));
    std::fs::write(root.path().join("layer"), layer).unwrap();
    std::fs::write(root.path().join("digest"), format!("sha256:{digest}")).unwrap();
    std::fs::write(&bin, r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
echo "$*" >> commands
case "$1" in
  --kube-context=dev)
    test "$2 $3" = "--namespace vesper"
    shift 3
    case "$1" in
      list) if test -f installed; then
          echo '[{"name":"vesper","chart":"vesper-control-plane-1.0.1","status":"deployed","revision":3}]'
        else echo '[{"name":"vesper","chart":"vesper-control-plane-1.0.0","status":"deployed","revision":2}]'; fi;;
      pull) printf archive > "$4/vesper-control-plane-1.0.1.tgz";;
      get) sed 's/1\.0\.1/1.0.0/g' deployment;;
      template) case "$*" in
          *--dry-run=server*) sed "s|vesper:1.0.1|vesper@$(cat digest)|g" deployment;;
          *) cat deployment;;
        esac;;
      upgrade)
        test "$2" = vesper
        test -f "$3" && test -f "$5"
        shift 5
        test "$*" = "--set-string image.digest=$(cat digest) --reset-values --no-hooks --skip-crds --wait --timeout 600s"
        echo write >> writes
        touch installed;;

      *) exit 3;;
    esac;;
  --context=dev)
    if test "$2" = "-n"; then
      test "$*" = "--context=dev -n vesper rollout status deployment/api --timeout=90s"
      test -f installed
      exit 0
    fi
    test "$2" = "--namespace=vesper"
    shift 3
    case "$*" in
      'get deployment api -o json') echo '{"metadata":{"generation":5,"annotations":{"meta.helm.sh/release-name":"vesper"}},"spec":{"replicas":1,"strategy":{"type":"Recreate"},"template":{"spec":{"volumes":[{"name":"blobs","persistentVolumeClaim":{"claimName":"data"}}]}}},"status":{"observedGeneration":5,"replicas":1,"readyReplicas":1,"updatedReplicas":1,"availableReplicas":1}}';;
      'get pvc data -o json') echo '{"metadata":{"uid":"pvc-id"},"status":{"phase":"Bound"}}';;
      'get namespace vesper -o json') echo '{"metadata":{"uid":"ns-id"}}';;
      'get pods -l '*) if test -f installed; then
        printf '{"items":[{"metadata":{"uid":"new"},"spec":{"containers":[{"name":"vesper-control-plane","image":"ghcr.io/liamphmurphy/vesper@%s"}]}}]}' "$(cat digest)"
      else echo '{"items":[{"metadata":{"uid":"pod-private"}}]}'; fi;;
      'auth can-i '*) echo yes;;
      *) exit 4;;
    esac;;
  digest) cat digest;;
  manifest) cat layer;;
  verify)
    test "$2" = "--certificate-identity"
    expected="https://github.com/liamphmurphy/vesper/.github/workflows/release.yml@refs/tags/v1.0.1"
    if test -f expected_identity; then expected="$(cat expected_identity)"; fi
    test "$3" = "$expected"
    test "$5" = "https://token.actions.githubusercontent.com"
    case "$6" in *"@$(cat digest)") exit 0;; *) exit 5;; esac;;
  *) exit 6;;
esac
"#).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let req = HelmReviewRequest {
        release: Some(HelmRelease::ControlPlane),
        version: Some("1.0.1".into()),
        context: "dev".into(),
    };
    let cfg = KubectlSnapshotConfig {
        kubectl_bin: bin.clone(),
        path_env: format!("{}:/usr/bin:/bin", root.path().display()),
        home_dir: None,
        kubeconfig_env: None,
        timeout: Duration::from_secs(5),
    };
    let host = HelmReviewHandler {
        receipt: Some(root.path().join("receipt")),
        cfg,
        helm: bin.clone(),
        infra: Some(root.path().into()),
        slots: Arc::new(Semaphore::new(1)),
    };
    (root, host, req)
}

#[cfg(unix)]
#[tokio::test]
async fn control_plane_review_is_read_only_pinned_and_partial_without_tools() {
    let (root, host, req) = fixture();
    let bin = host.helm.clone();
    let initial = host.review(&req).await.unwrap().readiness.unwrap();
    assert_eq!(initial.chart_signature, Check::Unknown);
    for exe in ["crane", "cosign"] {
        std::fs::hard_link(&bin, root.path().join(exe)).unwrap();
    }
    let review = host.review(&req).await.unwrap();
    let raw = serde_json::to_string(&review).unwrap();
    assert!(!raw.contains("private") && !raw.contains("pvc-id"));
    let report = review.readiness.unwrap();
    assert_eq!(report.target_schema, Some(289));
    assert_eq!(report.migration, MigrationMode::InitContainer);
    assert_eq!(report.storage, Check::Passed);
    assert_eq!(report.deployment, Check::Passed);
    assert_eq!(report.permissions, Check::Passed);
    assert_eq!(report.chart_signature, Check::Passed);
    assert_eq!(report.image_signature, Check::Passed);
    // Legacy tags signed by the retired release-containers.yml still verify.
    std::fs::write(
        root.path().join("expected_identity"),
        "https://github.com/liamphmurphy/vesper/.github/workflows/release-containers.yml@refs/tags/v1.0.1",
    )
    .unwrap();
    let legacy = host.review(&req).await.unwrap().readiness.unwrap();
    assert_eq!(legacy.chart_signature, Check::Passed);
    assert_eq!(legacy.image_signature, Check::Passed);
    // Unrecognized workflow identities are still rejected.
    std::fs::write(
        root.path().join("expected_identity"),
        "https://github.com/liamphmurphy/vesper/.github/workflows/untrusted.yml@refs/tags/v1.0.1",
    )
    .unwrap();
    let untrusted = host.review(&req).await.unwrap().readiness.unwrap();
    assert_eq!(untrusted.chart_signature, Check::Failed);
    assert_eq!(untrusted.image_signature, Check::Failed);
    std::fs::remove_file(root.path().join("expected_identity")).unwrap();
    std::fs::write(root.path().join("layer"), "changed").unwrap();
    assert_eq!(
        host.review(&req)
            .await
            .unwrap()
            .readiness
            .unwrap()
            .chart_signature,
        Check::Failed
    );
    let log = std::fs::read_to_string(root.path().join("commands")).unwrap();
    assert!(
        !log.contains(" apply ")
            && !log.contains(" upgrade ")
            && !log
                .lines()
                .any(|line| line.contains(" get secret") && !line.contains(" auth can-i "))
    );
}
