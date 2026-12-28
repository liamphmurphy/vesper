//! Server-clamped per-Space resource and storage overrides.
//!
//! Spaces store sparse overrides in `chat_spaces.resource_overrides` (JSONB).
//! Every field is validated against server-side hard caps on write (HTTP API
//! and `propose_space_resources`) and defensively clamped again on read so
//! hand-edited rows or stale proposals can never exceed host safety ceilings.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::AppError;
use crate::lfs::LfsMode;

pub const DEFAULT_DESKTOP_OVERLAY_GB: u64 = 4;
pub const MIN_DESKTOP_OVERLAY_GB: u64 = 1;
pub const MAX_DESKTOP_OVERLAY_GB: u64 = 64;

pub const DEFAULT_GENERATED_MEDIA_QUOTA_GB: u64 = 1;
pub const MIN_GENERATED_MEDIA_QUOTA_GB: u64 = 1;
pub const MAX_GENERATED_MEDIA_QUOTA_GB: u64 = 25;

/// Global per-user safety ceiling across all personal and Space media buckets
/// (25 GiB).
pub const MAX_GLOBAL_GENERATED_MEDIA_STORAGE_BYTES: i64 =
    (MAX_GENERATED_MEDIA_QUOTA_GB as i64) << 30;

pub const DEFAULT_SPACE_STORAGE_MB: u64 = 100;
pub const MIN_SPACE_STORAGE_MB: u64 = 10;
pub const MAX_SPACE_STORAGE_MB: u64 = 2048;

pub const DEFAULT_OUTBOX_MAX_FILES: u64 = 8;
pub const MIN_OUTBOX_MAX_FILES: u64 = 1;
pub const MAX_OUTBOX_MAX_FILES: u64 = 64;

pub const DEFAULT_OUTBOX_MAX_FILE_MB: u64 = 20;
pub const MIN_OUTBOX_MAX_FILE_MB: u64 = 1;
pub const MAX_OUTBOX_MAX_FILE_MB: u64 = 100;

pub const DEFAULT_AUDIO_MAX_OUTPUT_MB: u64 = 25;
pub const MIN_AUDIO_MAX_OUTPUT_MB: u64 = 1;
pub const MAX_AUDIO_MAX_OUTPUT_MB: u64 = 150;

pub const DEFAULT_MAX_HOST_BUNDLE_MB: u64 = 256;
pub const MIN_MAX_HOST_BUNDLE_MB: u64 = 16;
pub const MAX_MAX_HOST_BUNDLE_MB: u64 = 1024;

/// Every override field name recognized in `clear` lists and validation errors.
pub const OVERRIDE_FIELD_NAMES: [&str; 8] = [
    "desktop_overlay_gb",
    "generated_media_quota_gb",
    "space_storage_mb",
    "outbox_max_files",
    "outbox_max_file_mb",
    "audio_max_output_mb",
    "max_host_bundle_mb",
    "lfs_mode",
];

/// Sparse per-Space overrides persisted in `chat_spaces.resource_overrides`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpaceResourceOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_overlay_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_media_quota_gb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_storage_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox_max_files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox_max_file_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_max_output_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_host_bundle_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lfs_mode: Option<LfsMode>,
}

/// Resolved concrete byte/count limits for a Space (or server defaults when no
/// Space or override is present).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveSpaceResources {
    pub desktop_overlay_bytes: u64,
    pub generated_media_quota_bytes: i64,
    pub has_custom_media_quota: bool,
    pub space_storage_bytes: i64,
    pub outbox_max_files: usize,
    pub outbox_max_file_bytes: usize,
    pub audio_max_output_bytes: i64,
    pub max_host_bundle_bytes: u64,
    pub lfs_mode: LfsMode,
}

impl Default for EffectiveSpaceResources {
    fn default() -> Self {
        SpaceResourceOverrides::default().resolve(DEFAULT_DESKTOP_OVERLAY_GB)
    }
}

fn check_range(
    field: &str,
    value: Option<u64>,
    min: u64,
    max: u64,
    unit: &str,
) -> Result<(), AppError> {
    if let Some(v) = value
        && !(min..=max).contains(&v)
    {
        return Err(AppError::invalid(
            field,
            format!("{field} must be between {min} and {max}{unit}"),
        ));
    }
    Ok(())
}

impl SpaceResourceOverrides {
    /// Returns true when no override field is set.
    pub fn is_empty(&self) -> bool {
        self.desktop_overlay_gb.is_none()
            && self.generated_media_quota_gb.is_none()
            && self.space_storage_mb.is_none()
            && self.outbox_max_files.is_none()
            && self.outbox_max_file_mb.is_none()
            && self.audio_max_output_mb.is_none()
            && self.max_host_bundle_mb.is_none()
            && self.lfs_mode.is_none()
    }

    /// Strict validation used on API writes and MCP proposals; rejects any
    /// out-of-range value with a field-specific error rather than silently
    /// clamping.
    pub fn validate(&self) -> Result<(), AppError> {
        check_range(
            "desktop_overlay_gb",
            self.desktop_overlay_gb,
            MIN_DESKTOP_OVERLAY_GB,
            MAX_DESKTOP_OVERLAY_GB,
            " GiB",
        )?;
        check_range(
            "generated_media_quota_gb",
            self.generated_media_quota_gb,
            MIN_GENERATED_MEDIA_QUOTA_GB,
            MAX_GENERATED_MEDIA_QUOTA_GB,
            " GiB",
        )?;
        check_range(
            "space_storage_mb",
            self.space_storage_mb,
            MIN_SPACE_STORAGE_MB,
            MAX_SPACE_STORAGE_MB,
            " MiB",
        )?;
        check_range(
            "outbox_max_files",
            self.outbox_max_files,
            MIN_OUTBOX_MAX_FILES,
            MAX_OUTBOX_MAX_FILES,
            " files",
        )?;
        check_range(
            "outbox_max_file_mb",
            self.outbox_max_file_mb,
            MIN_OUTBOX_MAX_FILE_MB,
            MAX_OUTBOX_MAX_FILE_MB,
            " MiB",
        )?;
        check_range(
            "audio_max_output_mb",
            self.audio_max_output_mb,
            MIN_AUDIO_MAX_OUTPUT_MB,
            MAX_AUDIO_MAX_OUTPUT_MB,
            " MiB",
        )?;
        check_range(
            "max_host_bundle_mb",
            self.max_host_bundle_mb,
            MIN_MAX_HOST_BUNDLE_MB,
            MAX_MAX_HOST_BUNDLE_MB,
            " MiB",
        )?;
        Ok(())
    }

    /// Clamps every present field into server hard bounds (defense in depth on
    /// persisted JSONB reads).
    pub fn clamped(self) -> Self {
        Self {
            desktop_overlay_gb: self
                .desktop_overlay_gb
                .map(|v| v.clamp(MIN_DESKTOP_OVERLAY_GB, MAX_DESKTOP_OVERLAY_GB)),
            generated_media_quota_gb: self
                .generated_media_quota_gb
                .map(|v| v.clamp(MIN_GENERATED_MEDIA_QUOTA_GB, MAX_GENERATED_MEDIA_QUOTA_GB)),
            space_storage_mb: self
                .space_storage_mb
                .map(|v| v.clamp(MIN_SPACE_STORAGE_MB, MAX_SPACE_STORAGE_MB)),
            outbox_max_files: self
                .outbox_max_files
                .map(|v| v.clamp(MIN_OUTBOX_MAX_FILES, MAX_OUTBOX_MAX_FILES)),
            outbox_max_file_mb: self
                .outbox_max_file_mb
                .map(|v| v.clamp(MIN_OUTBOX_MAX_FILE_MB, MAX_OUTBOX_MAX_FILE_MB)),
            audio_max_output_mb: self
                .audio_max_output_mb
                .map(|v| v.clamp(MIN_AUDIO_MAX_OUTPUT_MB, MAX_AUDIO_MAX_OUTPUT_MB)),
            max_host_bundle_mb: self
                .max_host_bundle_mb
                .map(|v| v.clamp(MIN_MAX_HOST_BUNDLE_MB, MAX_MAX_HOST_BUNDLE_MB)),
            lfs_mode: self.lfs_mode,
        }
    }

    /// Parses a stored JSONB value leniently (unknown keys ignored for forward
    /// compatibility) and clamps every known field against server hard caps.
    pub fn parse_clamped(raw: &Value) -> Self {
        let Some(obj) = raw.as_object() else {
            return Self::default();
        };
        let get_u64 = |k: &str| obj.get(k).and_then(Value::as_u64);
        let lfs_mode = obj
            .get("lfs_mode")
            .and_then(Value::as_str)
            .and_then(LfsMode::parse_str);
        Self {
            desktop_overlay_gb: get_u64("desktop_overlay_gb"),
            generated_media_quota_gb: get_u64("generated_media_quota_gb"),
            space_storage_mb: get_u64("space_storage_mb"),
            outbox_max_files: get_u64("outbox_max_files"),
            outbox_max_file_mb: get_u64("outbox_max_file_mb"),
            audio_max_output_mb: get_u64("audio_max_output_mb"),
            max_host_bundle_mb: get_u64("max_host_bundle_mb"),
            lfs_mode,
        }
        .clamped()
    }

    /// Applies a sparse patch plus optional field clears (`clear` resets named
    /// fields back to server defaults). Validates both the patch and clear
    /// field names. Returns `(next, changed)`.
    pub fn apply_patch(
        &self,
        patch: &SpaceResourceOverrides,
        clear_fields: &[String],
    ) -> Result<(Self, bool), AppError> {
        patch.validate()?;
        let mut next = self.clone();
        for raw_field in clear_fields {
            let key = raw_field.trim();
            match key {
                "desktop_overlay_gb" => next.desktop_overlay_gb = None,
                "generated_media_quota_gb" => next.generated_media_quota_gb = None,
                "space_storage_mb" => next.space_storage_mb = None,
                "outbox_max_files" => next.outbox_max_files = None,
                "outbox_max_file_mb" => next.outbox_max_file_mb = None,
                "audio_max_output_mb" => next.audio_max_output_mb = None,
                "max_host_bundle_mb" => next.max_host_bundle_mb = None,
                "lfs_mode" => next.lfs_mode = None,
                other => {
                    return Err(AppError::invalid(
                        "clear",
                        format!(
                            "unknown resource override field {other:?}; valid fields: {}",
                            OVERRIDE_FIELD_NAMES.join(", ")
                        ),
                    ));
                }
            }
        }
        if let Some(v) = patch.desktop_overlay_gb {
            next.desktop_overlay_gb = Some(v);
        }
        if let Some(v) = patch.generated_media_quota_gb {
            next.generated_media_quota_gb = Some(v);
        }
        if let Some(v) = patch.space_storage_mb {
            next.space_storage_mb = Some(v);
        }
        if let Some(v) = patch.outbox_max_files {
            next.outbox_max_files = Some(v);
        }
        if let Some(v) = patch.outbox_max_file_mb {
            next.outbox_max_file_mb = Some(v);
        }
        if let Some(v) = patch.audio_max_output_mb {
            next.audio_max_output_mb = Some(v);
        }
        if let Some(v) = patch.max_host_bundle_mb {
            next.max_host_bundle_mb = Some(v);
        }
        if let Some(v) = patch.lfs_mode {
            next.lfs_mode = Some(v);
        }
        let changed = next != *self;
        Ok((next, changed))
    }

    /// Resolves effective byte/count limits, falling back to
    /// `default_desktop_overlay_gb` (clamped) and server defaults for any
    /// unset override.
    pub fn resolve(&self, default_desktop_overlay_gb: u64) -> EffectiveSpaceResources {
        let clamped = self.clone().clamped();
        let default_overlay =
            default_desktop_overlay_gb.clamp(MIN_DESKTOP_OVERLAY_GB, MAX_DESKTOP_OVERLAY_GB);
        let overlay_gb = clamped.desktop_overlay_gb.unwrap_or(default_overlay);
        let media_gb = clamped
            .generated_media_quota_gb
            .unwrap_or(DEFAULT_GENERATED_MEDIA_QUOTA_GB);
        let space_mb = clamped.space_storage_mb.unwrap_or(DEFAULT_SPACE_STORAGE_MB);
        let outbox_files = clamped.outbox_max_files.unwrap_or(DEFAULT_OUTBOX_MAX_FILES);
        let outbox_mb = clamped
            .outbox_max_file_mb
            .unwrap_or(DEFAULT_OUTBOX_MAX_FILE_MB);
        let audio_mb = clamped
            .audio_max_output_mb
            .unwrap_or(DEFAULT_AUDIO_MAX_OUTPUT_MB);
        let bundle_mb = clamped
            .max_host_bundle_mb
            .unwrap_or(DEFAULT_MAX_HOST_BUNDLE_MB);

        EffectiveSpaceResources {
            desktop_overlay_bytes: overlay_gb.saturating_mul(1 << 30),
            generated_media_quota_bytes: (media_gb as i64).saturating_mul(1 << 30),
            has_custom_media_quota: clamped.generated_media_quota_gb.is_some(),
            space_storage_bytes: (space_mb as i64).saturating_mul(1 << 20),
            outbox_max_files: outbox_files as usize,
            outbox_max_file_bytes: (outbox_mb as usize).saturating_mul(1 << 20),
            audio_max_output_bytes: (audio_mb as i64).saturating_mul(1 << 20),
            max_host_bundle_bytes: bundle_mb.saturating_mul(1 << 20),
            lfs_mode: clamped.lfs_mode.unwrap_or_default(),
        }
    }

    /// Human-readable summary fragments for active overrides (used in prompt
    /// headers, approval receipts, and audit text).
    pub fn summary_parts(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if let Some(v) = self.desktop_overlay_gb {
            parts.push(format!("desktop overlay {v} GiB"));
        }
        if let Some(v) = self.generated_media_quota_gb {
            parts.push(format!("media quota {v} GiB"));
        }
        if let Some(v) = self.space_storage_mb {
            parts.push(format!("space sources {v} MiB"));
        }
        if let Some(v) = self.outbox_max_files {
            parts.push(format!("outbox {v} files"));
        }
        if let Some(v) = self.outbox_max_file_mb {
            parts.push(format!("outbox file {v} MiB"));
        }
        if let Some(v) = self.audio_max_output_mb {
            parts.push(format!("audio output {v} MiB"));
        }
        if let Some(v) = self.max_host_bundle_mb {
            parts.push(format!("push bundle {v} MiB"));
        }
        if let Some(v) = self.lfs_mode {
            parts.push(format!("git LFS {}", v.as_str()));
        }
        parts
    }
}

/// Reads the server-wide default Desktop VM overlay size from
/// `RUNNER_DESKTOP_OVERLAY_GB`, falling back to [`DEFAULT_DESKTOP_OVERLAY_GB`]
/// and clamping within [`MIN_DESKTOP_OVERLAY_GB`..=`MAX_DESKTOP_OVERLAY_GB`].
pub fn server_default_desktop_overlay_gb() -> u64 {
    std::env::var("RUNNER_DESKTOP_OVERLAY_GB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.clamp(MIN_DESKTOP_OVERLAY_GB, MAX_DESKTOP_OVERLAY_GB))
        .unwrap_or(DEFAULT_DESKTOP_OVERLAY_GB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_resolve_to_baseline_limits() {
        let eff = SpaceResourceOverrides::default().resolve(DEFAULT_DESKTOP_OVERLAY_GB);
        assert_eq!(eff.desktop_overlay_bytes, 4 << 30);
        assert_eq!(eff.generated_media_quota_bytes, 1 << 30);
        assert!(!eff.has_custom_media_quota);
        assert_eq!(eff.space_storage_bytes, 100 << 20);
        assert_eq!(eff.outbox_max_files, 8);
        assert_eq!(eff.outbox_max_file_bytes, 20 << 20);
        assert_eq!(eff.audio_max_output_bytes, 25 << 20);
        assert_eq!(eff.max_host_bundle_bytes, 256 << 20);
    }

    #[test]
    fn validate_rejects_above_hard_caps_and_below_minimums() {
        let too_high = [
            SpaceResourceOverrides {
                desktop_overlay_gb: Some(MAX_DESKTOP_OVERLAY_GB + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                generated_media_quota_gb: Some(MAX_GENERATED_MEDIA_QUOTA_GB + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                space_storage_mb: Some(MAX_SPACE_STORAGE_MB + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                outbox_max_files: Some(MAX_OUTBOX_MAX_FILES + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                outbox_max_file_mb: Some(MAX_OUTBOX_MAX_FILE_MB + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                audio_max_output_mb: Some(MAX_AUDIO_MAX_OUTPUT_MB + 1),
                ..Default::default()
            },
            SpaceResourceOverrides {
                max_host_bundle_mb: Some(MAX_MAX_HOST_BUNDLE_MB + 1),
                ..Default::default()
            },
        ];
        for cfg in too_high {
            assert!(
                cfg.validate().is_err(),
                "expected validation error for {cfg:?}"
            );
        }

        let zero_overlay = SpaceResourceOverrides {
            desktop_overlay_gb: Some(0),
            ..Default::default()
        };
        assert!(zero_overlay.validate().is_err());

        let at_max = SpaceResourceOverrides {
            desktop_overlay_gb: Some(MAX_DESKTOP_OVERLAY_GB),
            generated_media_quota_gb: Some(MAX_GENERATED_MEDIA_QUOTA_GB),
            space_storage_mb: Some(MAX_SPACE_STORAGE_MB),
            outbox_max_files: Some(MAX_OUTBOX_MAX_FILES),
            outbox_max_file_mb: Some(MAX_OUTBOX_MAX_FILE_MB),
            audio_max_output_mb: Some(MAX_AUDIO_MAX_OUTPUT_MB),
            max_host_bundle_mb: Some(MAX_MAX_HOST_BUNDLE_MB),
            lfs_mode: Some(LfsMode::Enabled),
        };
        assert!(at_max.validate().is_ok());
    }

    #[test]
    fn parse_clamped_defensively_clamps_out_of_range_json_and_ignores_unknown_keys() {
        let raw = json!({
            "desktop_overlay_gb": 999,
            "outbox_max_files": 0,
            "space_storage_mb": 4096,
            "future_field": 123
        });
        let parsed = SpaceResourceOverrides::parse_clamped(&raw);
        assert_eq!(parsed.desktop_overlay_gb, Some(MAX_DESKTOP_OVERLAY_GB));
        assert_eq!(parsed.outbox_max_files, Some(MIN_OUTBOX_MAX_FILES));
        assert_eq!(parsed.space_storage_mb, Some(MAX_SPACE_STORAGE_MB));
        assert_eq!(parsed.audio_max_output_mb, None);
    }

    #[test]
    fn apply_patch_merges_clears_and_detects_noops() {
        let cur = SpaceResourceOverrides {
            desktop_overlay_gb: Some(24),
            outbox_max_files: Some(32),
            ..Default::default()
        };
        let (next, changed) = cur
            .apply_patch(
                &SpaceResourceOverrides {
                    desktop_overlay_gb: Some(24),
                    ..Default::default()
                },
                &[],
            )
            .unwrap();
        assert!(!changed);
        assert_eq!(next, cur);

        let (next, changed) = cur
            .apply_patch(
                &SpaceResourceOverrides {
                    audio_max_output_mb: Some(100),
                    ..Default::default()
                },
                &["outbox_max_files".into()],
            )
            .unwrap();
        assert!(changed);
        assert_eq!(next.desktop_overlay_gb, Some(24));
        assert_eq!(next.outbox_max_files, None);
        assert_eq!(next.audio_max_output_mb, Some(100));

        assert!(
            cur.apply_patch(&SpaceResourceOverrides::default(), &["bogus".into()])
                .is_err()
        );
    }
}
