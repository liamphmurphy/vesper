//! Advisory checks for one installed control plane. All cluster, registry and
//! restore evidence stays on the host. A missing check cannot authorize a write.
use super::*;
use chrono::Utc;
use futures_util::future::join_all;

pub(super) const IMAGE: &str = "ghcr.io/liamphmurphy/vesper";
const CHART: &str = "ghcr.io/liamphmurphy/charts/vesper-control-plane";

fn check(ok: bool) -> Check {
    if ok { Check::Passed } else { Check::Failed }
}

pub(super) fn named<'a>(items: &'a Value, name: &str) -> Option<&'a Value> {
    items.as_array()?.iter().find(|item| item["name"] == name)
}

pub(super) fn deployment(objects: &Objects) -> Option<&Value> {
    let mut candidates = objects.values().filter(|obj| {
        obj["kind"] == "Deployment"
            && obj["apiVersion"] == "apps/v1"
            && named(
                &obj["spec"]["template"]["spec"]["containers"],
                "vesper-control-plane",
            )
            .is_some()
    });
    let deployment = candidates.next()?;
    candidates.next().is_none().then_some(deployment)
}

pub(super) fn name(value: &Value) -> Option<&str> {
    let s = value.as_str()?;
    (!s.is_empty()
        && s.len() <= 253
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-')))
    .then_some(s)
}

fn claim(obj: &Value) -> Option<&str> {
    let volume = named(&obj["spec"]["template"]["spec"]["volumes"], "blobs")?;
    name(&volume["persistentVolumeClaim"]["claimName"])
}

fn single_writer(obj: &Value) -> bool {
    obj["spec"]["replicas"] == 1 && obj["spec"]["strategy"]["type"] == "Recreate"
}

pub(super) fn rollout(live: &Value) -> Check {
    let status = &live["status"];
    check(
        single_writer(live)
            && live["metadata"]["deletionTimestamp"].is_null()
            && live["metadata"]["generation"].is_u64()
            && status["observedGeneration"] == live["metadata"]["generation"]
            && status["replicas"] == 1
            && status["updatedReplicas"] == 1
            && status["readyReplicas"] == 1
            && status["availableReplicas"] == 1,
    )
}

// Hooks are excluded from the normal preview diff. Look at the original
// render before excluding them, without passing any Job body to the API.
fn migration(rendered: &[u8], pod: &Value, image: &str) -> MigrationMode {
    let mut mode = MigrationMode::Disabled;
    let valid =
        |c: &Value| c["image"] == image && c["command"] == serde_json::json!(["vesper", "migrate"]);
    if let Some(init) = named(&pod["initContainers"], "migrate") {
        if !valid(init) {
            return MigrationMode::Unknown;
        }
        mode = MigrationMode::InitContainer;
    }
    for doc in serde_yaml::Deserializer::from_slice(rendered) {
        let Ok(obj) = Value::deserialize(doc) else {
            return MigrationMode::Unknown;
        };
        let Some(hooks) = obj["metadata"]["annotations"]["helm.sh/hook"].as_str() else {
            continue;
        };
        if !hooks.split(',').any(|h| h.trim() == "pre-upgrade") {
            continue;
        }
        let containers = &obj["spec"]["template"]["spec"]["containers"];
        if obj["kind"] != "Job"
            || mode != MigrationMode::Disabled
            || !named(containers, "migrate").is_some_and(valid)
        {
            return MigrationMode::Unknown;
        }
        mode = MigrationMode::Hook;
    }
    mode
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RestoreReceipt {
    context: String,
    namespace_uid: String,
    claim_uid: String,
    release_revision: u32,
    captured_at: i64,
    restored_at: i64,
    database_restored: bool,
    blobs_restored: bool,
    secrets_key_verified: bool,
}

impl RestoreReceipt {
    fn assess(
        &self,
        context: &str,
        namespace: &str,
        claim: &str,
        revision: u32,
        now: i64,
    ) -> (Check, Option<i64>) {
        if self.context != context
            || namespace.is_empty()
            || self.namespace_uid != namespace
            || claim.is_empty()
            || self.claim_uid != claim
            || self.release_revision != revision
            || self.captured_at <= 0
            || self.captured_at > self.restored_at
            || self.restored_at > now
        {
            return (Check::Failed, None);
        }
        (
            check(
                self.database_restored
                    && self.blobs_restored
                    && self.secrets_key_verified
                    && now - self.captured_at <= 86_400,
            ),
            Some(self.captured_at),
        )
    }
}

async fn restore_receipt(path: Option<&Path>) -> Option<RestoreReceipt> {
    let path = path?;
    if !path.is_absolute() {
        return None;
    }
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if !meta.is_file() || meta.len() > 16_384 {
        return None;
    }
    serde_json::from_slice(&read_file(path).await.ok()?).ok()
}

impl HelmReviewHandler {
    fn kube(&self, req: &HelmReviewRequest) -> Command {
        let mut cmd = cluster_command(&self.cfg, &self.cfg.kubectl_bin);
        cmd.arg(format!("--context={}", req.context))
            .args(["--namespace=vesper", "--request-timeout=6s"]);
        cmd
    }

    pub(super) async fn get_object(&self, req: &HelmReviewRequest, args: &[&str]) -> Option<Value> {
        let raw = output(
            self.kube(req).arg("get").args(args).args(["-o", "json"]),
            "read",
        )
        .await
        .ok()?;
        serde_json::from_slice(&raw).ok()
    }

    async fn permissions(&self, req: &HelmReviewRequest) -> Check {
        // SelfSubjectAccessReview checks access without reading Secret values
        // or exercising any write against the release.
        let probes = [
            ("patch", "deployments.apps"),
            ("create", "secrets"),
            ("get", "secrets"),
            ("list", "secrets"),
            ("update", "secrets"),
        ];
        let results = join_all(probes.into_iter().map(|(verb, resource)| async move {
            output(
                self.kube(req).args(["auth", "can-i", verb, resource]),
                "access",
            )
            .await
        }))
        .await;
        if results
            .iter()
            .all(|r| r.as_deref().is_ok_and(|s| s.trim_ascii() == b"yes"))
        {
            Check::Passed
        } else {
            Check::Unknown
        }
    }

    async fn cluster_checks(
        &self,
        req: &HelmReviewRequest,
        current: &InstalledRelease,
        old: &Value,
        next: &Value,
        report: &mut ControlPlaneReadiness,
    ) {
        let Some(deploy) = name(&old["metadata"]["name"]) else {
            return;
        };
        let (live, pvc, ns, pods, permissions, receipt) = tokio::join!(
            async { self.get_object(req, &["deployment", deploy]).await },
            async { self.get_object(req, &["pvc", claim(old)?]).await },
            self.get_object(req, &["namespace", "vesper"]),
            self.get_object(
                req,
                &[
                    "pods",
                    "-l",
                    "app.kubernetes.io/instance=vesper,app.kubernetes.io/component=control-plane"
                ]
            ),
            self.permissions(req),
            restore_receipt(self.receipt.as_deref()),
        );
        report.permissions = permissions;
        if let Some(items) = pods.as_ref().and_then(|p| p["items"].as_array())
            && let [pod] = items.as_slice()
            && let Some(uid) = pod["metadata"]["uid"].as_str().filter(|s| !s.is_empty())
            && pod["metadata"]["deletionTimestamp"].is_null()
        {
            report.pod_uid_sha256 = Some(hex::encode(Sha256::digest(uid)));
        }
        let Some(live) = live else { return };
        report.deployment = if current.status == "deployed"
            && next["metadata"]["name"] == deploy
            && live["metadata"]["annotations"]["meta.helm.sh/release-name"] == "vesper"
            && single_writer(next)
        {
            rollout(&live)
        } else {
            Check::Failed
        };
        if claim(old).is_none() || claim(old) != claim(&live) || claim(old) != claim(next) {
            report.storage = Check::Failed;
            return;
        }
        let Some(pvc) = pvc else { return };
        report.storage = check(
            pvc["status"]["phase"] == "Bound" && pvc["metadata"]["deletionTimestamp"].is_null(),
        );
        if let (Some(receipt), Some(ns), Some(uid)) = (receipt, ns, pvc["metadata"]["uid"].as_str())
            && let Some(namespace) = ns["metadata"]["uid"].as_str()
        {
            (report.backup, report.backup_at) = receipt.assess(
                &req.context,
                namespace,
                uid,
                current.revision,
                report.checked_at,
            );
        }
    }

    pub(super) async fn readiness(
        &self,
        req: &HelmReviewRequest,
        current: Option<&InstalledRelease>,
        preview: &HelmPreview,
        before: &Objects,
        after: &Objects,
        rendered: &[u8],
    ) -> (ControlPlaneReadiness, Option<String>) {
        let mut report = ControlPlaneReadiness {
            checked_at: Utc::now().timestamp(),
            ..Default::default()
        };
        let Some(next) = deployment(after) else {
            return (report, None);
        };
        let pod = &next["spec"]["template"]["spec"];
        let Some(image) =
            named(&pod["containers"], "vesper-control-plane").and_then(|c| c["image"].as_str())
        else {
            return (report, None);
        };
        report.migration = migration(rendered, pod, image);
        let version = &preview.version;
        let official =
            image == format!("{IMAGE}:{version}") || image == format!("{IMAGE}:v{version}");
        if official {
            report.target_schema = next["metadata"]["annotations"]["vesper.dev/schema-version"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .filter(|n| *n > 0);
        }
        let cluster = async {
            if let (Some(current), Some(old)) = (current, deployment(before)) {
                self.cluster_checks(req, current, old, next, &mut report)
                    .await;
            } else {
                report.deployment = Check::Failed;
            }
        };
        let chart = format!("{CHART}:{version}");
        let timeout = Duration::from_secs(15);
        let (_, chart_result, image_result) = tokio::join!(
            tokio::time::timeout(timeout, cluster),
            tokio::time::timeout(
                timeout,
                self.verify(&chart, version, Some(&preview.chart_sha256))
            ),
            tokio::time::timeout(timeout, async {
                if official {
                    self.verify(image, version, None).await
                } else {
                    (Check::Unknown, None)
                }
            })
        );
        report.chart_signature = chart_result.unwrap_or_default().0;
        let (status, digest) = image_result.unwrap_or_default();
        report.image_signature = status;
        (report, digest)
    }

    async fn verify(
        &self,
        reference: &str,
        version: &str,
        archive: Option<&str>,
    ) -> (Check, Option<String>) {
        let tool = |bin| find_executable_on_path(bin, &self.cfg.path_env);
        let (Some(crane), Some(cosign)) = (tool("crane"), tool("cosign")) else {
            return (Check::Unknown, None);
        };
        let Ok(raw) = output(
            cluster_command(&self.cfg, &crane).args(["digest", reference]),
            "digest",
        )
        .await
        else {
            return (Check::Unknown, None);
        };
        let Some(digest) = std::str::from_utf8(&raw)
            .ok()
            .map(str::trim)
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return (Check::Failed, None);
        };
        let repo = if archive.is_some() { CHART } else { IMAGE };
        let pinned = format!("{repo}@sha256:{digest}");
        if let Some(archive) = archive {
            let Ok(manifest) = output(
                cluster_command(&self.cfg, &crane).args(["manifest", &pinned]),
                "manifest",
            )
            .await
            else {
                return (Check::Unknown, None);
            };
            if !chart_layer(&manifest, digest, archive) {
                return (Check::Failed, None);
            }
        }
        // Releases from v0.9.46+ are signed by the consolidated `release.yml`;
        // fall back to the retired `release-containers.yml` identity so earlier
        // signed tags remain verifiable.
        let identities = [
            format!(
                "https://github.com/liamphmurphy/vesper/.github/workflows/release.yml@refs/tags/v{version}"
            ),
            format!(
                "https://github.com/liamphmurphy/vesper/.github/workflows/release-containers.yml@refs/tags/v{version}"
            ),
        ];
        let mut verified = false;
        for identity in &identities {
            if output(
                cluster_command(&self.cfg, &cosign).args([
                    "verify",
                    "--certificate-identity",
                    identity,
                    "--certificate-oidc-issuer",
                    "https://token.actions.githubusercontent.com",
                    &pinned,
                ]),
                "signature",
            )
            .await
            .is_ok()
            {
                verified = true;
                break;
            }
        }
        (check(verified), verified.then(|| digest.to_owned()))
    }
}

// The signed OCI manifest digest and the fetched chart archive digest are
// different. Require the exact archive as the manifest's only chart layer.
fn chart_layer(bytes: &[u8], digest: &str, archive: &str) -> bool {
    let matches = |data: &[u8]| hex::encode(Sha256::digest(data)) == digest;
    if !matches(bytes) && !bytes.strip_suffix(b"\n").is_some_and(matches) {
        return false;
    }
    let Ok(manifest) = serde_json::from_slice::<Value>(bytes) else {
        return false;
    };
    let Some(layers) = manifest["layers"].as_array() else {
        return false;
    };
    matches!(layers.as_slice(), [layer] if layer["mediaType"] == "application/vnd.cncf.helm.chart.content.v1.tar+gzip"
        && layer["digest"] == format!("sha256:{archive}"))
}

#[cfg(test)]
pub(super) mod tests;
