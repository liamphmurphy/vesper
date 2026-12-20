//! A deployment is owned by the opted-in host, independent of the HTTP
//! request and Node Link session. Only an explicit approval starts a write.
use super::*;
use DeployStage::*;
use std::{
    fs::{self, File},
    io::Write,
};
use tokio::sync::Mutex;
use uuid::Uuid;

mod control;
pub use control::register_control_upgrade;

const RELEASE: &str = "vesper-runner";
const PLAN_SECONDS: i64 = 600;
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Plans are intentionally ephemeral. Losing the host requires a new review.
/// A durable operation is committed *before* any attempt to change the cluster.
struct Ticket {
    scope: String,
    plan: RunnerPlan,
    target: String,
    comparison: [u8; 32],
}

#[derive(Clone)]
pub struct RunnerDeployHandler {
    helm: HelmReviewHandler,
    context: String,
    root: PathBuf,
    pending: Arc<Mutex<Option<Ticket>>>,
}

struct Journal {
    dir: PathBuf,
    history: Vec<DeployOperation>,
    lock: Option<File>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // A concurrent fork can briefly retain a duplicate descriptor before
        // exec. Release our lock explicitly at the end of the operation.
        if let Some(file) = &self.lock {
            let _ = file.unlock();
        }
    }
}

impl Journal {
    fn open(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir).map_err(|_| "journal")?;
        // A host has one deployment target. Keep receipts private to the
        // caller, but serialize writes across owners and workspace enrollments.
        let root = dir.parent().ok_or("journal")?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("operation.lock"))
            .map_err(|_| "journal")?;
        let lock = match file.try_lock() {
            Ok(()) => Some(file),
            Err(std::fs::TryLockError::WouldBlock) => None,
            Err(_) => return Err("journal"),
        };
        let history = match fs::read(dir.join("history.json")) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(|_| "journal")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err("journal"),
        };
        let mut journal = Self { dir, history, lock };
        // An active entry without a live lock is an interrupted host process.
        // A command may have reached the cluster. Never replay it.
        if journal.lock.is_some() && journal.history.first().is_some_and(|o| o.stage.active()) {
            journal.record(Interrupted)?;
        }
        Ok(journal)
    }
    fn begin(
        &mut self,
        plan_id: &str,
        version: &str,
        image_tag: Option<String>,
        revision: u32,
    ) -> Result<()> {
        let started_at = now();
        self.history.insert(
            0,
            DeployOperation {
                plan_id: plan_id.to_owned(),
                version: version.to_owned(),
                image_tag,
                previous_revision: revision,
                started_at,
                updated_at: started_at,
                stage: Checking,
            },
        );
        self.history.truncate(DeployReport::HISTORY_LIMIT);
        self.record(Checking)
    }
    fn record(&mut self, stage: DeployStage) -> Result<()> {
        if self.lock.is_none() {
            return Err("busy");
        }
        let op = self.history.first_mut().ok_or("journal")?;
        op.stage = stage;
        op.updated_at = now().max(op.started_at);
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| "journal")?;
        serde_json::to_writer(&mut tmp, &self.history).map_err(|_| "journal")?;
        tmp.flush()
            .and_then(|()| tmp.as_file().sync_all())
            .map_err(|_| "journal")?;
        tmp.persist(self.dir.join("history.json"))
            .map_err(|_| "journal")?;
        #[cfg(unix)]
        File::open(&self.dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| "journal")?;
        Ok(())
    }
}

pub(super) fn runner_resources(before: &Objects, after: &Objects) -> bool {
    after.contains_key(&("StatefulSet".into(), RELEASE.into()))
        && before.iter().chain(after).all(|((kind, name), obj)| {
            let api = match kind.as_str() {
                "StatefulSet" => "apps/v1",
                "ServiceAccount" => "v1",
                "NetworkPolicy" => "networking.k8s.io/v1",
                "PodDisruptionBudget" => "policy/v1",
                _ => return false,
            };
            name == RELEASE && obj["apiVersion"] == api
        })
}

impl RunnerDeployHandler {
    pub fn discover(path: &str, data_dir: &Path) -> Option<Self> {
        // Do not let the in-cluster runner replace itself.
        if std::env::var_os("KUBERNETES_SERVICE_HOST").is_some() {
            return None;
        }
        let context = std::env::var("RUNNER_VESPER_DEPLOY_CONTEXT").ok()?;
        if vesper_node_proto::validate_k8s_context_name(&context).ok()? != context {
            return None;
        }
        let helm = HelmReviewHandler::discover(path)?;
        helm.infra.as_ref()?;
        Some(Self {
            helm,
            context,
            root: data_dir.join("runner-deployments"),
            pending: Default::default(),
        })
    }

    fn kubectl(&self) -> Command {
        let mut cmd = cluster_command(&self.helm.cfg, &self.helm.cfg.kubectl_bin);
        cmd.arg(format!("--context={}", self.context));
        cmd
    }

    fn request(&self, version: &str) -> HelmReviewRequest {
        HelmReviewRequest {
            release: Some(HelmRelease::Runner),
            version: Some(version.to_owned()),
            context: self.context.clone(),
        }
    }

    async fn inspect(
        &self,
        scope: String,
        version: &str,
        image_tag: Option<String>,
    ) -> Result<(Ticket, Prepared)> {
        let req = self.request(version);
        let ns = output(
            self.kubectl().args([
                "get",
                "namespace",
                "vesper",
                "-o",
                "jsonpath={.metadata.uid}",
            ]),
            "namespace",
        )
        .await?;
        if ns.is_empty() || ns.len() > 256 {
            return Err("namespace");
        }
        let installed = self.helm.list(&req).await?;
        let mut runners = installed
            .iter()
            .filter(|r| r.release == HelmRelease::Runner);
        let current = runners.next();
        if runners.next().is_some() || current.is_some_and(|r| r.status != "deployed") {
            return Err("unhealthy");
        }
        let package = self
            .helm
            .prepare(&req, HelmRelease::Runner, current, image_tag.as_deref())
            .await?;
        let policy = package.policy.as_ref().ok_or("policy")?;
        // The auxiliary policy is a single, namespaced object. Don't apply
        // unreviewed metadata, arbitrary extra manifests or cluster-wide kinds.
        if policy.doc["apiVersion"] != "networking.k8s.io/v1"
            || policy.doc.as_object().is_none_or(|obj| obj.len() != 4)
            || policy.doc["metadata"]
                .as_object()
                .is_none_or(|obj| obj.len() != 2)
            || policy.doc["spec"]["podSelector"]["matchLabels"]["app.kubernetes.io/instance"]
                != RELEASE
            || !policy.runner_scope
            || package.preview.secrets_omitted
        {
            return Err("scope");
        }
        let plan = RunnerPlan {
            plan_id: Uuid::new_v4().simple().to_string(),
            expires_at: now() + PLAN_SECONDS,
            previous_revision: current.map_or(0, |r| r.revision),
            image_tag,
            policy_sha256: policy.digest.clone(),
            preview: package.preview.clone(),
        };
        Ok((
            Ticket {
                scope,
                plan,
                target: hex::encode(Sha256::digest(ns)),
                comparison: policy.comparison,
            },
            package,
        ))
    }

    async fn run(&self, workspace: &str, req: &RunnerDeployRequest) -> Result<DeployReport> {
        if req.context != self.context || !req.valid() {
            return Err("context");
        }
        let scope = hex::encode(Sha256::digest(
            serde_json::to_vec(&(workspace, &req.owner_id, &req.node_id, &self.context))
                .map_err(|_| "invalid")?,
        ));
        let mut journal = Journal::open(self.root.join(&scope))?;
        let mut report = DeployReport {
            plan: None,
            operations: journal.history.clone(),
        };
        match &req.command {
            DeployCommand::History => {}
            DeployCommand::Prepare { version, image_tag } => {
                if journal.lock.is_none() {
                    return Err("busy");
                }
                let (ticket, _) = self.inspect(scope, version, image_tag.clone()).await?;
                report.plan = Some(ticket.plan.clone());
                if !report.valid_for(req) {
                    return Err("invalid");
                }
                *self.pending.lock().await = Some(ticket);
            }
            DeployCommand::Approve { plan_id } => {
                // Retransmitting the same approval only retrieves its status.
                if report.operations.iter().any(|o| o.plan_id == *plan_id) {
                    return Ok(report);
                }
                if journal.lock.is_none() {
                    return Err("busy");
                }
                let ticket = self
                    .pending
                    .lock()
                    .await
                    .take_if(|t| t.scope == scope && t.plan.plan_id == *plan_id)
                    .ok_or("expired")?;
                if now() >= ticket.plan.expires_at {
                    return Err("expired");
                }
                journal.begin(
                    plan_id,
                    &ticket.plan.preview.version,
                    ticket.plan.image_tag.clone(),
                    ticket.plan.previous_revision,
                )?;
                report.operations = journal.history.clone();
                let host = self.clone();
                // No await between recording consent and transferring ownership.
                // Session cancellation may drop the receipt, never the worker.
                tokio::spawn(async move {
                    let stage = host
                        .apply(&ticket, &mut journal)
                        .await
                        .unwrap_or(Interrupted);
                    if journal.record(stage).is_err() {
                        tracing::error!("could not persist runner deployment result")
                    }
                });
            }
        }
        Ok(report)
    }

    async fn apply(&self, ticket: &Ticket, journal: &mut Journal) -> Result<DeployStage> {
        let plan = &ticket.plan;
        let version = &plan.preview.version;
        let check = self.inspect(ticket.scope.clone(), version, plan.image_tag.clone());
        let Ok(Ok((mut fresh, package))) =
            tokio::time::timeout(Duration::from_secs(60), check).await
        else {
            return Ok(CheckFailed);
        };
        fresh.plan.plan_id.clone_from(&plan.plan_id);
        fresh.plan.expires_at = plan.expires_at;
        if fresh.plan != *plan
            || fresh.target != ticket.target
            || fresh.comparison != ticket.comparison
            || now() >= plan.expires_at
        {
            return Ok(Stale);
        }
        let policy = package.policy.as_ref().ok_or("policy")?;
        journal.record(ApplyingPolicy)?;
        let mut apply = self.kubectl();
        apply
            .args(["-n", "vesper", "apply", "-f"])
            .arg(&policy.path);
        if !succeeds(&mut apply, 60).await {
            return Ok(PolicyFailed);
        }
        journal.record(Upgrading)?;
        let req = self.request(version);
        let mut helm = self.helm.command(&req);
        helm.args(["upgrade", "--install", RELEASE])
            .arg(&package.chart)
            .arg("-f")
            .arg(package.dir.path().join("values.yaml"))
            .args([
                "--reset-values",
                "--no-hooks",
                "--skip-crds",
                "--wait",
                "--timeout",
                "600s",
            ]);
        if let Some(tag) = &plan.image_tag {
            helm.arg("--set-string").arg(format!("image.tag={tag}"));
        }
        if !succeeds(&mut helm, 660).await {
            return Ok(UpgradeFailed);
        }
        journal.record(Verifying)?;
        let mut rollout_cmd = self.kubectl();
        let rollout = output(
            rollout_cmd.args([
                "-n",
                "vesper",
                "rollout",
                "status",
                "statefulset/vesper-runner",
                "--timeout=90s",
            ]),
            "rollout",
        );
        if !matches!(
            tokio::time::timeout(Duration::from_secs(100), rollout).await,
            Ok(Ok(_))
        ) {
            return Ok(VerificationFailed);
        }
        let status = tokio::time::timeout(Duration::from_secs(30), self.helm.list(&req)).await;
        let Ok(Ok(rows)) = status else {
            return Ok(VerificationFailed);
        };
        if rows.iter().any(|r| {
            r.release == HelmRelease::Runner
                && r.status == "deployed"
                && r.version == *version
                && Some(r.revision) == plan.previous_revision.checked_add(1)
        }) {
            Ok(Succeeded)
        } else {
            Ok(VerificationFailed)
        }
    }
}

async fn succeeds(cmd: &mut Command, seconds: u64) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(seconds), output(cmd, "command")).await,
        Ok(Ok(_))
    )
}

impl NodeJobHandler for RunnerDeployHandler {
    fn handle(&self, ctx: NodeJobContext, req: NodeJobRequest) -> BoxNodeFuture<NodeJobResult> {
        let host = self.clone();
        Box::pin(async move {
            let work = async {
                if req.kind != NodeJobKind::RunnerDeploy || !req.secrets.is_empty() {
                    return Err("invalid");
                }
                let q: RunnerDeployRequest =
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
