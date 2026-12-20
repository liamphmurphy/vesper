//! Narrow, read-only Vesper release review. No arbitrary repositories, files,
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManifestAction {
    Add,
    Change,
    Remove,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ManifestChange {
    pub action: ManifestAction,
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HelmPreview {
    pub release: HelmRelease,
    pub version: String,
    pub chart_sha256: String,
    pub values_sha256: String,
    pub changes: Vec<ManifestChange>,
    pub secrets_omitted: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HelmReview {
    pub installed: Vec<InstalledRelease>,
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
        self.installed.len() <= 2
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
