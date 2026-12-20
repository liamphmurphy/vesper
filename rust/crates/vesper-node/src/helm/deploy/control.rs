//! Upgrade the API serving this session. After consent the journal and the
//! external host own the operation, including verification during API downtime.
use super::*;
use crate::jobs::NodeJobRegistry;
use readiness::{IMAGE, deployment, name, named, rollout};
use std::sync::atomic::{AtomicU64, Ordering};

pub fn register_control_upgrade(
    registry: &mut NodeJobRegistry,
    path: &str,
    data_dir: &Path,
    server: &str,
) {
    if std::env::var("RUNNER_VESPER_CONTROL_PLANE_UPGRADE").as_deref() != Ok("1") {
        return;
    }
    let Some(host) = RunnerDeployHandler::discover(path, data_dir) else {
        return;
    };
    let Ok(mut health) = reqwest::Url::parse(server) else {
        return;
    };
    if health.scheme() != "https" || !health.username().is_empty() || health.password().is_some() {
        return;
    }
    health.set_query(None);
    health.set_fragment(None);
    health.set_path("/api/v1/health");
    let generation = registry.generation.clone();
    registry.register(
        NodeJobKind::ControlPlaneUpgrade,
        Arc::new(Control {
            host,
            health,
            generation,
            pending: Default::default(),
        }),
    );
}

#[derive(Clone)]
struct Control {
    host: RunnerDeployHandler,
    health: reqwest::Url,
    generation: Arc<AtomicU64>,
    pending: Arc<Mutex<Option<Approval>>>,
}

#[derive(PartialEq)]
struct Approval {
    scope: String,
    instance: Instance,
    plan: UpgradePlan,
    deployment: String,
    comparison: [u8; 32],
}

impl Control {
    fn request(&self, version: &str) -> HelmReviewRequest {
        HelmReviewRequest {
            release: Some(HelmRelease::ControlPlane),
            ..self.host.request(version)
        }
    }

    async fn inspect(
        &self,
        scope: String,
        instance: &Instance,
        version: &str,
    ) -> Result<(Approval, Prepared)> {
        let helm = &self.host.helm;
        let req = self.request(version);
        let installed = helm.list(&req).await?;
        let current = installed
            .iter()
            .find(|r| r.release == HelmRelease::ControlPlane)
            .filter(|r| {
                r.status == "deployed"
                    && r.version == instance.version
                    && r.revision > 0
                    && newer_version(version, &r.version)
            })
            .ok_or("unhealthy")?;
        let mut package = helm
            .prepare(&req, HelmRelease::ControlPlane, Some(current), None)
            .await?;
        let checks = package.readiness.as_ref().ok_or("checks")?;
        let target_schema = checks.target_schema.ok_or("checks")?;
        if checks.pod_uid_sha256.as_ref() != Some(&instance.pod_sha256)
            || target_schema < instance.schema
            || checks.migration != MigrationMode::InitContainer
            || [
                checks.deployment,
                checks.storage,
                checks.permissions,
                checks.backup,
                checks.chart_signature,
                checks.image_signature,
            ]
            .iter()
            .any(|c| *c != Check::Passed)
        {
            return Err("checks");
        }
        let image_sha256 = package.image_digest.clone().ok_or("checks")?;
        // Use server lookup so the bundled PostgreSQL Secret is preserved.
        // The client-only preview cannot establish this.
        let before = output(
            helm.command(&req).args([
                "get",
                "manifest",
                "vesper",
                "--revision",
                &current.revision.to_string(),
            ]),
            "manifest",
        )
        .await?;
        let after = output(
            helm.command(&req)
                .args(["template", "vesper"])
                .arg(&package.chart)
                .arg("-f")
                .arg(package.dir.path().join("values.yaml"))
                .args([
                    "--is-upgrade",
                    "--dry-run=server",
                    "--set-string",
                    &format!("image.digest=sha256:{image_sha256}"),
                ]),
            "render",
        )
        .await?;
        let deploy = check_render(&before, &after, &image_sha256, version, target_schema)?;
        let mut omitted = false;
        package.preview.changes = diff(
            &manifests(&before, &mut omitted)?,
            &manifests(&after, &mut omitted)?,
        );
        package.preview.secrets_omitted = omitted;
        let plan = UpgradePlan {
            plan_id: Uuid::new_v4().simple().to_string(),
            expires_at: now() + PLAN_SECONDS,
            previous_revision: current.revision,
            previous_version: current.version.clone(),
            current_schema: instance.schema,
            target_schema,
            backup_at: checks.backup_at.ok_or("checks")?,
            image_sha256,
            preview: package.preview.clone(),
        };
        let comparison = Sha256::new()
            .chain_update(before)
            .chain_update([0])
            .chain_update(after)
            .finalize()
            .into();
        Ok((
            Approval {
                scope,
                instance: instance.clone(),
                plan,
                deployment: deploy,
                comparison,
            },
            package,
        ))
    }

    async fn run(&self, workspace: &str, req: &UpgradeRequest) -> Result<UpgradeReport> {
        let q = &req.target;
        if !req.valid() || q.context != self.host.context {
            return Err("context");
        }
        let scope = hex::encode(Sha256::digest(
            serde_json::to_vec(&("vesper", workspace, &q.owner_id, &q.node_id, &q.context))
                .map_err(|_| "invalid")?,
        ));
        let mut journal = Journal::open(self.host.root.join(&scope))?;
        let mut report = UpgradeReport {
            plan: None,
            operations: journal.history.clone(),
        };
        if matches!(q.command, DeployCommand::History) {
            return Ok(report);
        }
        let instance = req.instance.as_ref().ok_or("invalid")?;
        if let DeployCommand::Approve { plan_id } = &q.command
            && report.operations.iter().any(|o| o.plan_id == *plan_id)
        {
            return Ok(report);
        }
        if journal.lock.is_none() {
            return Err("busy");
        }
        match &q.command {
            DeployCommand::Prepare { version, .. } => {
                let (ticket, _) = self.inspect(scope, instance, version).await?;
                report.plan = Some(ticket.plan.clone());
                if !report.valid_upgrade(req) {
                    return Err("invalid");
                }
                *self.pending.lock().await = Some(ticket);
            }
            DeployCommand::Approve { plan_id } => {
                let ticket = self
                    .pending
                    .lock()
                    .await
                    .take_if(|t| t.scope == scope && t.plan.plan_id == *plan_id)
                    .ok_or("expired")?;
                if ticket.instance != *instance || now() >= ticket.plan.expires_at {
                    return Err("expired");
                }
                journal.begin(
                    plan_id,
                    &ticket.plan.preview.version,
                    None,
                    ticket.plan.previous_revision,
                )?;
                report.operations = journal.history.clone();
                let worker = self.clone();
                tokio::spawn(async move {
                    let stage = worker
                        .apply(&ticket, &mut journal)
                        .await
                        .unwrap_or(Interrupted);
                    if journal.record(stage).is_err() {
                        tracing::error!("could not persist control plane upgrade result")
                    }
                });
            }
            DeployCommand::History => {}
        }
        Ok(report)
    }

    async fn apply(&self, ticket: &Approval, journal: &mut Journal) -> Result<DeployStage> {
        let p = &ticket.plan;
        let version = &p.preview.version;
        let check = self.inspect(ticket.scope.clone(), &ticket.instance, version);
        let Ok(Ok((mut fresh, package))) =
            tokio::time::timeout(Duration::from_secs(60), check).await
        else {
            return Ok(CheckFailed);
        };
        fresh.plan.plan_id.clone_from(&p.plan_id);
        fresh.plan.expires_at = p.expires_at;
        if fresh != *ticket || now() >= p.expires_at {
            return Ok(Stale);
        }
        let req = self.request(version);
        let mut cmd = self.host.helm.command(&req);
        cmd.args(["upgrade", "vesper"])
            .arg(&package.chart)
            .arg("-f")
            .arg(package.dir.path().join("values.yaml"))
            .args([
                "--set-string",
                &format!("image.digest=sha256:{}", p.image_sha256),
                "--reset-values",
                "--no-hooks",
                "--skip-crds",
                "--wait",
                "--timeout",
                "600s",
            ]);
        journal.record(Upgrading)?;
        let baseline = self.generation.load(Ordering::Acquire);
        if !succeeds(&mut cmd, 660).await {
            return Ok(UpgradeFailed);
        }
        journal.record(Verifying)?;
        if !matches!(
            tokio::time::timeout(Duration::from_secs(120), self.verify(ticket, &req)).await,
            Ok(Some(true))
        ) {
            return Ok(VerificationFailed);
        }
        journal.record(Reconnecting)?;
        let wait = async {
            loop {
                if self.generation.load(Ordering::Acquire) > baseline
                    && self.healthy(version).await == Some(true)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        };
        Ok(
            if tokio::time::timeout(Duration::from_secs(180), wait)
                .await
                .is_ok()
            {
                Succeeded
            } else {
                ReconnectFailed
            },
        )
    }

    async fn verify(&self, t: &Approval, req: &HelmReviewRequest) -> Option<bool> {
        let helm = &self.host.helm;
        let p = &t.plan;
        if !succeeds(
            self.host.kubectl().args([
                "-n",
                "vesper",
                "rollout",
                "status",
                &format!("deployment/{}", t.deployment),
                "--timeout=90s",
            ]),
            95,
        )
        .await
        {
            return None;
        }
        let installed = helm.list(req).await.ok()?;
        let live = helm.get_object(req, &["deployment", &t.deployment]).await?;
        let pods = helm
            .get_object(
                req,
                &[
                    "pods",
                    "-l",
                    "app.kubernetes.io/instance=vesper,app.kubernetes.io/component=control-plane",
                ],
            )
            .await?;
        let [pod] = pods["items"].as_array()?.as_slice() else {
            return None;
        };
        let uid = pod["metadata"]["uid"].as_str()?;
        Some(
            installed.iter().any(|r| {
                r.release == HelmRelease::ControlPlane
                    && r.version == p.preview.version
                    && r.status == "deployed"
                    && Some(r.revision) == p.previous_revision.checked_add(1)
            }) && rollout(&live) == Check::Passed
                && !uid.is_empty()
                && pod["metadata"]["deletionTimestamp"].is_null()
                && hex::encode(Sha256::digest(uid)) != t.instance.pod_sha256
                && named(&pod["spec"]["containers"], "vesper-control-plane")?["image"]
                    == format!("{IMAGE}@sha256:{}", p.image_sha256),
        )
    }

    async fn healthy(&self, version: &str) -> Option<bool> {
        let mut response = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .ok()?
            .get(self.health.clone())
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > 16384 {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        let health: Value = serde_json::from_slice(&data).ok()?;
        Some(
            health["status"] == "ok"
                && health["checks"]["postgres"]["ok"] == true
                && health["checks"]["s3"]["ok"] == true
                && health["version"].as_str()?.trim_start_matches('v') == version,
        )
    }
}

// Permit only a version change. Compare the actual server render, including
// Secret data, locally. Neither object bodies nor their hashes leave the host.
fn check_render(
    before: &[u8],
    after: &[u8],
    digest: &str,
    version: &str,
    schema: u32,
) -> Result<String> {
    let objects = manifests(after, &mut false).map_err(|_| "scope")?;
    let next = deployment(&objects).ok_or("scope")?;
    let deploy = name(&next["metadata"]["name"]).ok_or("scope")?.to_owned();
    if next["metadata"]["annotations"]["vesper.dev/schema-version"]
        .as_str()
        .and_then(|v| v.parse::<u32>().ok())
        != Some(schema)
    {
        return Err("scope");
    }
    let normalized = |bytes: &[u8], pin: bool| -> Result<Objects> {
        let mut result = Objects::new();
        for doc in serde_yaml::Deserializer::from_slice(bytes) {
            let mut obj = Value::deserialize(doc).map_err(|_| "scope")?;
            if obj.is_null() {
                continue;
            }
            let kind = obj["kind"].as_str().ok_or("scope")?.to_owned();
            let id = name(&obj["metadata"]["name"]).ok_or("scope")?.to_owned();
            let api = match kind.as_str() {
                "Deployment" if id == deploy => "apps/v1",
                "StatefulSet"
                    if obj["metadata"]["labels"]["app.kubernetes.io/component"] == "postgresql" =>
                {
                    "apps/v1"
                }
                "Secret"
                    if obj["type"] == "Opaque"
                        && obj["metadata"]["labels"]["app.kubernetes.io/component"]
                            == "postgresql" =>
                {
                    "v1"
                }
                "Service" | "ServiceAccount" | "PersistentVolumeClaim" => "v1",
                "Ingress" => "networking.k8s.io/v1",
                "HTTPRoute" => "gateway.networking.k8s.io/v1",
                _ => return Err("scope"),
            };
            if obj["apiVersion"] != api
                || obj["metadata"]["namespace"] != "vesper"
                || !obj["metadata"]["annotations"]["helm.sh/hook"].is_null()
            {
                return Err("scope");
            }
            if let Some(labels) = obj["metadata"]["labels"].as_object_mut() {
                labels.remove("app.kubernetes.io/version");
                labels.remove("helm.sh/chart");
            }
            if kind == "Deployment" {
                if let Some(a) = obj["metadata"]["annotations"].as_object_mut() {
                    a.remove("vesper.dev/schema-version");
                    if a.is_empty() {
                        obj["metadata"]
                            .as_object_mut()
                            .ok_or("scope")?
                            .remove("annotations");
                    }
                }
                let pod = &mut obj["spec"]["template"]["spec"];
                for (group, container) in [
                    ("containers", "vesper-control-plane"),
                    ("initContainers", "migrate"),
                ] {
                    let c = pod[group]
                        .as_array_mut()
                        .and_then(|a| a.iter_mut().find(|c| c["name"] == container))
                        .ok_or("scope")?;
                    if pin && c["image"] != format!("{IMAGE}@sha256:{digest}") {
                        return Err("scope");
                    }
                    c["image"] = Value::Null;
                    let env = c["env"].as_array_mut().ok_or("scope")?;
                    let mut vars = env.iter_mut().filter(|e| e["name"] == "VESPER_VERSION");
                    let v = vars.next().ok_or("scope")?;
                    if vars.next().is_some()
                        || (pin && v["value"] != version && v["value"] != format!("v{version}"))
                    {
                        return Err("scope");
                    }
                    v["value"] = Value::Null;
                }
            }
            if result.insert((kind, id), obj).is_some() {
                return Err("scope");
            }
        }
        Ok(result)
    };
    if normalized(before, false)? != normalized(after, true)? {
        return Err("scope");
    }
    Ok(deploy)
}
impl NodeJobHandler for Control {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let host = self.clone();
        Box::pin(async move {
            let work = async {
                if req.kind != NodeJobKind::ControlPlaneUpgrade || !req.secrets.is_empty() {
                    return Err("invalid");
                }
                let q: UpgradeRequest =
                    serde_json::from_value(req.payload).map_err(|_| "invalid")?;
                serde_json::to_value(host.run(&req.workspace_id, &q).await?).map_err(|_| "invalid")
            };
            let result = tokio::select! {
                biased;
                ()=ctx.cancel.cancelled()=>Err("cancelled"),
                r=tokio::time::timeout(Duration::from_secs(45),work)=>r.unwrap_or(Err("timeout")),
            };
            NodeJobResult {
                job_id: req.job_id,
                kind: req.kind,
                ok: result.is_ok(),
                error: result.as_ref().err().map(|s| (*s).to_string()),
                output: result.unwrap_or(Value::Null),
            }
        })
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests;
