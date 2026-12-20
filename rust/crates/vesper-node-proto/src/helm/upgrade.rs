use super::*;

/// Supplied exclusively by the API after checking instance-wide activity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub pod_sha256: String,
    pub version: String,
    pub schema: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpgradeRequest {
    pub target: RunnerDeployRequest,
    pub instance: Option<Instance>,
}

fn digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn newer_version(next: &str, previous: &str) -> bool {
    // Canonical decimal components have no leading zeros.
    fn parts(s: &str) -> impl Iterator<Item = (usize, &str)> {
        s.split('.').map(|p| (p.len(), p))
    }
    chart_version(next) && chart_version(previous) && parts(next).gt(parts(previous))
}

impl UpgradeRequest {
    pub fn valid(&self) -> bool {
        self.target.valid()
            && match (&self.target.command, &self.instance) {
                (DeployCommand::History, None) => true,
                (command, Some(i)) => {
                    i.schema > 0
                        && digest(&i.pod_sha256)
                        && chart_version(&i.version)
                        && match command {
                            DeployCommand::Prepare {
                                version,
                                image_tag: None,
                            } => newer_version(version, &i.version),
                            DeployCommand::Approve { .. } => true,
                            _ => false,
                        }
                }
                _ => false,
            }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpgradePlan {
    pub plan_id: String,
    pub expires_at: i64,
    pub previous_revision: u32,
    pub previous_version: String,
    pub current_schema: u32,
    pub target_schema: u32,
    pub backup_at: i64,
    pub image_sha256: String,
    pub preview: HelmPreview,
}
pub type UpgradeReport = DeployReport<UpgradePlan>;

impl UpgradeReport {
    pub fn valid_upgrade(&self, req: &UpgradeRequest) -> bool {
        req.valid()
            && self.valid_history()
            && self.operations.iter().all(|o| {
                o.previous_revision > 0
                    && o.image_tag.is_none()
                    && !matches!(
                        o.stage,
                        DeployStage::ApplyingPolicy | DeployStage::PolicyFailed
                    )
            })
            && match (&req.target.command, &self.plan, &req.instance) {
                (DeployCommand::History, None, None) => true,
                (DeployCommand::Approve { plan_id }, None, _) => {
                    self.operations.iter().any(|o| o.plan_id == *plan_id)
                }
                (DeployCommand::Prepare { version, .. }, Some(p), Some(i)) => {
                    plan_id_valid(&p.plan_id)
                        && p.expires_at > 0
                        && p.backup_at > 0
                        && p.previous_revision > 0
                        && p.previous_version == i.version
                        && p.current_schema == i.schema
                        && p.target_schema >= i.schema
                        && digest(&p.image_sha256)
                        && HelmReview {
                            installed: vec![],
                            readiness: None,
                            preview: Some(p.preview.clone()),
                        }
                        .valid_for(&HelmReviewRequest {
                            context: req.target.context.clone(),
                            release: Some(HelmRelease::ControlPlane),
                            version: Some(version.clone()),
                        })
                }
                _ => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn helm_upgrade_only_accepts_forward_stable_versions() {
        assert!(newer_version("1.10.0", "1.9.12"));
        for v in ["1.9.12", "1.9.2", "1.09.13", "latest", "2.0.0-rc"] {
            assert!(!newer_version(v, "1.9.12"));
        }
    }
}
