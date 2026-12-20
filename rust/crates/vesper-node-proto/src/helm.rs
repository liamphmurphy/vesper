//! Vesper release review and separately authorized runner deployments. No arbitrary repositories, files,
//! flags, values or rendered manifest bodies on Node Link.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelmRelease {
    #[serde(rename = "vesper")]
    ControlPlane,
    #[serde(rename = "vesper-runner")]
    Runner,
}

impl HelmRelease {
    pub const fn name(self) -> &'static str {
        match self {
            Self::ControlPlane => "vesper",
            Self::Runner => "vesper-runner",
        }
    }
    pub const fn chart(self) -> &'static str {
        match self {
            Self::ControlPlane => "vesper-control-plane",
            Self::Runner => "vesper-runner",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelmReviewRequest {
    pub context: String,
    pub release: Option<HelmRelease>,
    pub version: Option<String>,
}

impl HelmReviewRequest {
    pub fn valid(&self) -> bool {
        crate::validate_k8s_context_name(&self.context).is_ok_and(|name| name == self.context)
            && self
                .version
                .as_deref()
                .is_none_or(|v| self.release.is_some() && chart_version(v))
    }
}

/// Accept exact stable versions only. Never resolve a caller-provided range.
pub fn chart_version(v: &str) -> bool {
    v.len() <= 48
        && v.split('.').count() == 3
        && v.split('.').all(|p| {
            !p.is_empty()
                && (p == "0" || !p.starts_with('0'))
                && p.bytes().all(|b| b.is_ascii_digit())
        })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InstalledRelease {
    pub release: HelmRelease,
    pub version: String,
    pub revision: u32,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestAction {
    Add,
    Change,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestChange {
    pub action: ManifestAction,
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelmPreview {
    pub release: HelmRelease,
    pub version: String,
    pub chart_sha256: String,
    pub values_sha256: String,
    pub changes: Vec<ManifestChange>,
    pub secrets_omitted: bool,
}

/// Read-only evidence for one control-plane render. There is deliberately
/// no authorization bit. Missing or incomplete checks never enable writes.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Passed,
    Failed,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MigrationMode {
    InitContainer,
    Hook,
    Disabled,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlPlaneReadiness {
    pub checked_at: i64,
    pub deployment: Check,
    pub storage: Check,
    pub permissions: Check,
    pub backup: Check,
    pub backup_at: Option<i64>,
    pub migration: MigrationMode,
    pub target_schema: Option<u32>,
    pub chart_signature: Check,
    pub image_signature: Check,
    // Only for correlating the selected pod with the connected server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pod_uid_sha256: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HelmReview {
    pub installed: Vec<InstalledRelease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness: Option<ControlPlaneReadiness>,
    pub preview: Option<HelmPreview>,
}

impl HelmReview {
    pub fn valid_for(&self, request: &HelmReviewRequest) -> bool {
        let digest = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        let token = |s: &str| {
            !s.is_empty()
                && s.len() <= 253
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        };
        self.readiness.as_ref().is_none_or(|r| {
            request.release == Some(HelmRelease::ControlPlane)
                && r.checked_at > 0
                && r.target_schema != Some(0)
                && r.pod_uid_sha256.as_deref().is_none_or(digest)
                && r.backup_at.is_none_or(|ts| ts > 0 && ts <= r.checked_at)
                && (r.backup != Check::Passed
                    || r.backup_at.is_some_and(|ts| r.checked_at - ts <= 86_400))
        }) && self.installed.len() <= 2
            && self
                .installed
                .iter()
                .all(|i| i.revision > 0 && token(&i.version) && token(&i.status))
            && self
                .installed
                .windows(2)
                .all(|w| w[0].release != w[1].release)
            && match (&self.preview, request.release) {
                (None, None) => true,
                (Some(p), Some(release)) => {
                    p.release == release
                        && chart_version(&p.version)
                        && request.version.as_ref().is_none_or(|v| v == &p.version)
                        && digest(&p.chart_sha256)
                        && digest(&p.values_sha256)
                        && p.changes.len() <= 256
                        && p.changes.iter().all(|c| {
                            token(&c.kind)
                                && !c.kind.eq_ignore_ascii_case("Secret")
                                && token(&c.name)
                        })
                }
                _ => false,
            }
    }
}

/// Explicitly separate review-only nodes from opt-in runner deployment hosts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerDeployRequest {
    pub context: String,
    pub node_id: String,
    pub owner_id: String,
    pub command: DeployCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeployCommand {
    History,
    Prepare {
        version: String,
        image_tag: Option<String>,
    },
    Approve {
        plan_id: String,
    },
}

fn image_tag_valid(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && !tag.starts_with(['-', '.'])
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn plan_id_valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl RunnerDeployRequest {
    pub fn valid(&self) -> bool {
        crate::validate_k8s_context_name(&self.context).is_ok_and(|c| c == self.context)
            && crate::validate_k8s_node_id(&self.node_id).is_ok_and(|id| id == self.node_id)
            && !self.owner_id.is_empty()
            && self.owner_id.len() <= 64
            && match &self.command {
                DeployCommand::History => true,
                DeployCommand::Prepare { version, image_tag } => {
                    chart_version(version) && image_tag.as_deref().is_none_or(image_tag_valid)
                }
                DeployCommand::Approve { plan_id } => plan_id_valid(plan_id),
            }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunnerPlan {
    pub plan_id: String,
    pub expires_at: i64,
    pub previous_revision: u32,
    pub image_tag: Option<String>,
    pub policy_sha256: String,
    pub preview: HelmPreview,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeployStage {
    Checking,
    ApplyingPolicy,
    Upgrading,
    Verifying,
    Reconnecting,
    ReconnectFailed,
    Succeeded,
    Stale,
    CheckFailed,
    PolicyFailed,
    UpgradeFailed,
    VerificationFailed,
    Interrupted,
}
impl DeployStage {
    pub fn active(self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::ApplyingPolicy
                | Self::Upgrading
                | Self::Verifying
                | Self::Reconnecting
        )
    }
}

/// Only bounded metadata crosses Node Link. No subprocess text, manifests or secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeployOperation {
    pub plan_id: String,
    pub version: String,
    pub image_tag: Option<String>,
    pub previous_revision: u32,
    pub started_at: i64,
    pub updated_at: i64,
    pub stage: DeployStage,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct DeployReport<P = RunnerPlan> {
    pub plan: Option<P>,
    pub operations: Vec<DeployOperation>,
}

impl<P> DeployReport<P> {
    fn valid_history(&self) -> bool {
        self.operations.len() <= DeployReport::HISTORY_LIMIT
            && self.operations.iter().all(|o| {
                plan_id_valid(&o.plan_id)
                    && chart_version(&o.version)
                    && o.image_tag.as_deref().is_none_or(image_tag_valid)
                    && o.started_at > 0
                    && o.updated_at >= o.started_at
            })
    }
}
impl DeployReport {
    pub const HISTORY_LIMIT: usize = 10;
    pub fn valid_for(&self, req: &RunnerDeployRequest) -> bool {
        self.valid_history()
            && self.operations.iter().all(|op| {
                !matches!(
                    op.stage,
                    DeployStage::Reconnecting | DeployStage::ReconnectFailed
                )
            })
            && match (&req.command, &self.plan) {
                (DeployCommand::Prepare { version, image_tag }, Some(plan)) => {
                    plan_id_valid(&plan.plan_id)
                        && plan.expires_at > 0
                        && plan.image_tag == *image_tag
                        && plan.policy_sha256.len() == 64
                        && plan.policy_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                        && !plan.preview.secrets_omitted
                        && HelmReview {
                            installed: Vec::new(),
                            readiness: None,
                            preview: Some(plan.preview.clone()),
                        }
                        .valid_for(&HelmReviewRequest {
                            context: req.context.clone(),
                            release: Some(HelmRelease::Runner),
                            version: Some(version.clone()),
                        })
                }
                (DeployCommand::History, None) => true,
                (DeployCommand::Approve { plan_id }, None) => {
                    self.operations.iter().any(|o| o.plan_id == *plan_id)
                }
                _ => false,
            }
    }
}

mod upgrade;
pub use upgrade::*;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helm_only_accepts_pinned_stable_versions() {
        assert!(chart_version("0.9.10"));
        for v in [
            "",
            "1.2",
            "1.*.3",
            "01.0.1",
            "--help",
            "../../path",
            "1.2.3\n",
        ] {
            assert!(!chart_version(v));
        }
    }
}
