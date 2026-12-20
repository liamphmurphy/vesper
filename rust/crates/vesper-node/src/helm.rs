//! Fixed Helm operations. No user-supplied command lines, local
//! paths or OCI targets. Never return child stderr or raw manifests to the API.
use crate::{
    executor::find_executable_on_path,
    jobs::{BoxNodeFuture, NodeJobContext, NodeJobHandler},
    k8s_snapshot::{KubectlSnapshotConfig, cluster_command, read_bounded},
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{process::Command, sync::Semaphore};
use vesper_node_proto::{NodeJobKind, NodeJobRequest, NodeJobResult, helm::*};

mod deploy;
mod readiness;
pub use deploy::{RunnerDeployHandler, register_control_upgrade};

const LIMIT: usize = 8 * 1024 * 1024;
type Result<T> = std::result::Result<T, &'static str>;
type Objects = BTreeMap<(String, String), Value>;

#[derive(Clone)]
pub struct HelmReviewHandler {
    cfg: KubectlSnapshotConfig,
    helm: PathBuf,
    infra: Option<PathBuf>,
    receipt: Option<PathBuf>,
    slots: Arc<Semaphore>,
}

struct PolicyInputs {
    digest: String,
    comparison: [u8; 32],
    runner_scope: bool,
    path: PathBuf,
    doc: Value,
}

struct Prepared {
    image_digest: Option<String>,
    readiness: Option<ControlPlaneReadiness>,
    preview: HelmPreview,
    chart: PathBuf,
    policy: Option<PolicyInputs>,
    dir: tempfile::TempDir,
}

impl HelmReviewHandler {
    pub fn discover(path: &str) -> Option<Self> {
        Some(Self {
            cfg: KubectlSnapshotConfig::discover(path)?,
            helm: find_executable_on_path("helm", path)?,
            infra: std::env::var_os("RUNNER_VESPER_INFRA_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
            receipt: std::env::var_os("RUNNER_VESPER_BACKUP_RECEIPT").map(PathBuf::from),
            slots: Arc::new(Semaphore::new(2)),
        })
    }

    fn command(&self, req: &HelmReviewRequest) -> Command {
        let mut cmd = cluster_command(&self.cfg, &self.helm);
        cmd.arg(format!("--kube-context={}", req.context))
            .args(["--namespace", "vesper"]);
        cmd
    }

    async fn list(&self, req: &HelmReviewRequest) -> Result<Vec<InstalledRelease>> {
        let raw = output(
            self.command(req)
                // Helm 3 omits pending releases by default. A hidden release
                // must never be mistaken for a first installation.
                .args([
                    "list",
                    "--filter",
                    "^(vesper|vesper-runner)$",
                    "-o",
                    "json",
                    "--deployed",
                    "--failed",
                    "--pending",
                    "--uninstalling",
                    "--uninstalled",
                    "--superseded",
                ]),
            "list",
        )
        .await?;
        installed_releases(&raw)
    }

    async fn review(&self, req: &HelmReviewRequest) -> Result<HelmReview> {
        let _slot = self.slots.acquire().await.map_err(|_| "busy")?;
        let installed = self.list(req).await?;
        let (preview, readiness) = if let Some(release) = req.release {
            let current = installed.iter().find(|i| i.release == release);
            let package = self.prepare(req, release, current, None).await?;
            (Some(package.preview), package.readiness)
        } else {
            (None, None)
        };
        let result = HelmReview {
            installed,
            preview,
            readiness,
        };
        if !result.valid_for(req) {
            return Err("invalid");
        }
        Ok(result)
    }

    async fn prepare(
        &self,
        req: &HelmReviewRequest,
        release: HelmRelease,
        current: Option<&InstalledRelease>,
        image_tag: Option<&str>,
    ) -> Result<Prepared> {
        let infra = self.infra.as_ref().ok_or("values")?;
        let values = infra_file(
            infra,
            match release {
                HelmRelease::ControlPlane => "control-plane-values.yaml",
                HelmRelease::Runner => "runner-values.yaml",
            },
        )
        .await?;
        let temp = tempfile::tempdir().map_err(|_| "scratch")?;
        let values_path = temp.path().join("values.yaml");
        tokio::fs::write(&values_path, &values)
            .await
            .map_err(|_| "scratch")?;
        let mut pull = self.command(req);
        pull.args([
            "pull",
            &format!("oci://ghcr.io/liamphmurphy/charts/{}", release.chart()),
            "--destination",
        ])
        .arg(temp.path());
        if let Some(v) = &req.version {
            pull.arg("--version").arg(v);
        }
        output(&mut pull, "pull").await?;
        let mut files = tokio::fs::read_dir(temp.path())
            .await
            .map_err(|_| "scratch")?;
        let prefix = format!("{}-", release.chart());
        let mut package = None;
        while let Some(entry) = files.next_entry().await.map_err(|_| "scratch")? {
            if let Some(v) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(&prefix))
                .and_then(|s| s.strip_suffix(".tgz"))
                .filter(|v| chart_version(v))
            {
                package = Some((entry.path(), v.to_owned()));
            }
        }
        let (chart, version) = package.ok_or("pull")?;
        if req.version.as_ref().is_some_and(|v| v != &version) {
            return Err("pull");
        }
        let bytes = read_file(&chart).await.map_err(|_| "pull")?;
        let mut render = self.command(req);
        render
            .args(["template", release.name()])
            .arg(&chart)
            .arg("-f")
            .arg(values_path);
        if let Some(tag) = image_tag {
            render.arg("--set-string").arg(format!("image.tag={tag}"));
        }
        let mut omitted = false;
        let mut before = if let Some(installed) = current {
            render.arg("--is-upgrade");
            let raw = output(
                self.command(req).args([
                    "get",
                    "manifest",
                    release.name(),
                    "--revision",
                    &installed.revision.to_string(),
                ]),
                "manifest",
            )
            .await?;
            manifests(&raw, &mut omitted)?
        } else {
            Objects::new()
        };
        let rendered = output(&mut render, "render").await?;
        let mut after = manifests(&rendered, &mut omitted)?;
        let mut policy_inputs = None;
        // deploy-runner applies a separate policy before invoking Helm.
        if release == HelmRelease::Runner {
            let policy = infra_file(infra, "runner-networkpolicy.yaml").await?;
            let doc: Value = serde_yaml::from_slice(&policy).map_err(|_| "policy")?;
            let name = "vesper-runner-to-control-plane";
            if doc["kind"] != "NetworkPolicy"
                || doc["metadata"]["name"] != name
                || doc["metadata"]["namespace"] != "vesper"
                || !doc["spec"].is_object()
            {
                return Err("policy");
            }
            let key = ("NetworkPolicy".to_owned(), name.to_owned());
            // Include removed resources in scope validation. Helm upgrade can
            // delete objects omitted by a new chart version.
            let runner_scope = deploy::runner_resources(&before, &after);
            let live = output(
                cluster_command(&self.cfg, &self.cfg.kubectl_bin)
                    .arg(format!("--context={}", req.context))
                    .args([
                        "-n",
                        "vesper",
                        "get",
                        "networkpolicy",
                        name,
                        "--ignore-not-found",
                        "-o",
                        "json",
                    ]),
                "policy",
            )
            .await?;
            if before.contains_key(&key) || after.contains_key(&key) {
                return Err("policy");
            }
            if !live.is_empty() {
                let current: Value = serde_json::from_slice(&live).map_err(|_| "policy")?;
                if !current["spec"].is_object() {
                    return Err("policy");
                }
                before.insert(key.clone(), current["spec"].clone());
            }
            let policy_path = temp.path().join("policy.yaml");
            tokio::fs::write(&policy_path, &policy)
                .await
                .map_err(|_| "scratch")?;
            after.insert(key, doc["spec"].clone());
            let mut comparison = Sha256::new();
            for objects in [&before, &after] {
                for entry in objects {
                    comparison.update(serde_json::to_vec(&entry).map_err(|_| "manifest")?);
                }
                comparison.update([0]);
            }
            policy_inputs = Some(PolicyInputs {
                digest: hex::encode(Sha256::digest(policy)),
                comparison: comparison.finalize().into(),
                runner_scope,
                path: policy_path,
                doc,
            });
        }
        let preview = HelmPreview {
            release,
            version,
            chart_sha256: hex::encode(Sha256::digest(bytes)),
            values_sha256: hex::encode(Sha256::digest(values)),
            changes: diff(&before, &after),
            secrets_omitted: omitted,
        };
        let (readiness, image_digest) = if release == HelmRelease::ControlPlane {
            let (checks, digest) =
                Box::pin(self.readiness(req, current, &preview, &before, &after, &rendered)).await;
            (Some(checks), digest)
        } else {
            (None, None)
        };
        Ok(Prepared {
            image_digest,
            readiness,
            preview,
            chart,
            policy: policy_inputs,
            dir: temp,
        })
    }
}

impl NodeJobHandler for HelmReviewHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let this = self.clone();
        Box::pin(async move {
            let run = async {
                if req.kind != NodeJobKind::HelmReview || !req.secrets.is_empty() {
                    return Err("invalid");
                }
                let q: HelmReviewRequest =
                    serde_json::from_value(req.payload).map_err(|_| "invalid")?;
                if !q.valid() {
                    return Err("invalid");
                }
                serde_json::to_value(this.review(&q).await?).map_err(|_| "invalid")
            };
            let result = tokio::select! {
                ()=ctx.cancel.cancelled()=>Err("cancelled"),
                r=tokio::time::timeout(Duration::from_secs(45),run)=>r.unwrap_or(Err("timeout")),
            };
            let ok = result.is_ok();
            let error = result.as_ref().err().map(|s| (*s).to_string());
            NodeJobResult {
                job_id: req.job_id,
                kind: req.kind,
                ok,
                error,
                output: result.unwrap_or(Value::Null),
            }
        })
    }
}

async fn output(cmd: &mut Command, error: &'static str) -> Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| error)?;
    let stdout = child.stdout.take().ok_or(error)?;
    let (bytes, truncated) = read_bounded(stdout, LIMIT).await.map_err(|_| error)?;
    if truncated || !child.wait().await.map_err(|_| error)?.success() {
        return Err(error);
    }
    Ok(bytes)
}

async fn read_file(path: &Path) -> Result<Vec<u8>> {
    let file = tokio::fs::File::open(path).await.map_err(|_| "values")?;
    if !file.metadata().await.map_err(|_| "values")?.is_file() {
        return Err("values");
    }
    let (bytes, overflow) = read_bounded(file, LIMIT).await.map_err(|_| "values")?;
    if overflow || bytes.is_empty() {
        return Err("values");
    }
    Ok(bytes)
}

async fn infra_file(root: &Path, file: &str) -> Result<Vec<u8>> {
    let root = tokio::fs::canonicalize(root).await.map_err(|_| "values")?;
    let path = root.join("k8s/vesper").join(file);
    if tokio::fs::canonicalize(&path).await.map_err(|_| "values")? != path {
        return Err("values");
    }
    read_file(&path).await
}

fn installed_releases(raw: &[u8]) -> Result<Vec<InstalledRelease>> {
    let rows: Vec<Value> = serde_json::from_slice(raw).map_err(|_| "list")?;
    let mut result = Vec::new();
    for row in rows {
        let release = match row["name"].as_str() {
            Some("vesper") => HelmRelease::ControlPlane,
            Some("vesper-runner") => HelmRelease::Runner,
            _ => continue,
        };
        let version = row["chart"]
            .as_str()
            .and_then(|s| s.strip_prefix(release.chart()))
            .and_then(|s| s.strip_prefix('-'))
            .ok_or("chart")?;
        let revision = row["revision"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| row["revision"].as_u64().and_then(|n| u32::try_from(n).ok()))
            .filter(|v| *v > 0)
            .ok_or("list")?;
        result.push(InstalledRelease {
            release,
            version: version.into(),
            revision,
            status: row["status"].as_str().ok_or("list")?.into(),
        });
    }
    Ok(result)
}

fn manifests(raw: &[u8], omitted: &mut bool) -> Result<Objects> {
    let mut objects = Objects::new();
    for doc in serde_yaml::Deserializer::from_slice(raw) {
        let obj = Value::deserialize(doc).map_err(|_| "manifest")?;
        if obj.is_null() {
            continue;
        }
        let kind = obj["kind"].as_str().ok_or("manifest")?;
        if kind.eq_ignore_ascii_case("Secret") {
            *omitted = true;
            continue;
        }
        if obj["metadata"]["annotations"]["helm.sh/hook"].is_string() {
            continue;
        }
        if obj["metadata"]["namespace"]
            .as_str()
            .is_some_and(|s| s != "vesper")
        {
            return Err("manifest");
        }
        let key = (
            kind.to_owned(),
            obj["metadata"]["name"]
                .as_str()
                .ok_or("manifest")?
                .to_owned(),
        );
        if objects.insert(key, obj).is_some() {
            return Err("manifest");
        }
    }
    if objects.is_empty() {
        return Err("manifest");
    }
    Ok(objects)
}

fn diff(before: &Objects, after: &Objects) -> Vec<ManifestChange> {
    let mut changes = Vec::new();
    for ((kind, name), v) in after {
        let action = match before.get(&(kind.clone(), name.clone())) {
            Some(old) if old == v => continue,
            Some(_) => ManifestAction::Change,
            None => ManifestAction::Add,
        };
        changes.push(ManifestChange {
            action,
            kind: kind.clone(),
            name: name.clone(),
        });
    }
    for (kind, name) in before.keys().filter(|k| !after.contains_key(*k)) {
        changes.push(ManifestChange {
            action: ManifestAction::Remove,
            kind: kind.clone(),
            name: name.clone(),
        });
    }
    changes
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn helm_rejects_ambiguous_or_foreign_resources() {
        let duplicate =
            b"kind: Service\nmetadata: {name: a}\n---\nkind: Service\nmetadata: {name: a}";
        let foreign = b"kind: Service\nmetadata: {name: a, namespace: another}";
        for manifest in [duplicate.as_slice(), foreign.as_slice()] {
            assert!(manifests(manifest, &mut false).is_err());
        }
        assert!(
            installed_releases(
                br#"[{"name":"vesper","chart":"foreign-1.0.0","status":"deployed","revision":1}]"#
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn helm_preview_uses_only_selected_target_and_returns_a_summary() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("k8s/vesper");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("runner-values.yaml"), "private-values").unwrap();
        std::fs::write(dir.join("runner-networkpolicy.yaml"),"kind: NetworkPolicy\nmetadata: {name: vesper-runner-to-control-plane, namespace: vesper}\nspec: {ingress: []}").unwrap();
        let bin = root.path().join("fixture");
        std::fs::write(&bin,r#"#!/bin/sh
set -eu
case "$*" in
  "--context=sample -n vesper get networkpolicy vesper-runner-to-control-plane --ignore-not-found -o json")
    echo '{"spec":{"ingress":[]}}'
    exit 0;;
esac
test "$1" = "--kube-context=sample"
test "$2 $3" = "--namespace vesper"
shift 3
case "$1" in
  list) echo '[{"name":"vesper-runner","chart":"vesper-runner-1.0.0","status":"deployed","revision":"3"}]' ;;
  pull)
    test "$2" = oci://ghcr.io/liamphmurphy/charts/vesper-runner
    test "$3" = --destination
    test "$5 $6" = "--version 1.0.1"
    echo chart >"$4/vesper-runner-1.0.1.tgz";;
  get)
    test "$*" = 'get manifest vesper-runner --revision 3'
    echo 'kind: Deployment
metadata: {name: runner}
spec: {replicas: 1}
---
kind: Service
metadata: {name: obsolete}' ;;
  template)
    test "$2" = vesper-runner
    test "$4" = -f
    test "$6" = --is-upgrade
    echo 'kind: Deployment
metadata: {name: runner}
spec: {replicas: 2}
---
kind: Service
metadata: {name: new-service}
---
kind: Secret
metadata: {name: private-name}
---
kind: Job
metadata: {name: private-hook, annotations: {helm.sh/hook: pre-install}}' ;;
  *) echo private-error >&2; exit 1;;
esac
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = KubectlSnapshotConfig {
            kubectl_bin: bin.clone(),
            path_env: "/usr/bin:/bin".into(),
            home_dir: None,
            kubeconfig_env: None,
            timeout: Duration::from_secs(5),
        };
        let mut handler = HelmReviewHandler {
            receipt: None,
            cfg,
            helm: bin,
            infra: None,
            slots: Arc::new(Semaphore::new(1)),
        };
        let mut request = HelmReviewRequest {
            context: "sample".into(),
            release: None,
            version: None,
        };
        let list = handler.review(&request).await.unwrap();
        assert_eq!(list.installed[0].revision, 3);
        assert!(list.preview.is_none());
        request.release = Some(HelmRelease::Runner);
        request.version = Some("1.0.1".into());
        assert_eq!(handler.review(&request).await.unwrap_err(), "values");
        handler.infra = Some(root.path().into());
        let review = serde_json::to_value(handler.review(&request).await.unwrap()).unwrap();
        assert_eq!(review["preview"]["secrets_omitted"], true);
        assert_eq!(
            review["preview"]["changes"],
            json!([
                {"action":"change","kind":"Deployment","name":"runner"},
                {"action":"add","kind":"Service","name":"new-service"},
                {"action":"remove","kind":"Service","name":"obsolete"}
            ])
        );
        assert!(!review.to_string().contains("private"));
        request.context = "different".into();
        assert_eq!(handler.review(&request).await.unwrap_err(), "list");
    }
}
