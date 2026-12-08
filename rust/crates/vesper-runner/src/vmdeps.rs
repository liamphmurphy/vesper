//! Domain model, validation, policy rules, and Hydra channel resolver for
//! dynamic microVM Nix packages, runtime capabilities, pinned nixpkgs
//! revisions, and the workspace approved toolbox.
//!
//! Ported from `server/internal/vmdeps/vmdeps.go` and
//! `server/internal/vmdeps/resolver.go`.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

// NixPolicy controls whether a persona may install pinned Nix packages inside
// its isolated microVM.
pub const NIX_POLICY_ASK: &str = "ask";
pub const NIX_POLICY_AUTO: &str = "auto";
pub const NIX_POLICY_DISABLED: &str = "disabled";

// CapabilityMode controls whether a persona may use a runtime VM capability.
pub const CAP_MODE_OFF: &str = "off";
pub const CAP_MODE_ASK: &str = "ask";
pub const CAP_MODE_ALLOW: &str = "allow";

// Runtime capabilities that can be gated per persona and granted per chat or
// persona via an approval card.
pub const CAP_DOCKER: &str = "vm:docker";
pub const CAP_UNFREE: &str = "vm:unfree";
pub const CAP_MAC: &str = "vm:mac";

// Request kinds for vm_dependency_requests.
pub const KIND_NIX_PACKAGES: &str = "nix_packages";
pub const KIND_CAPABILITY: &str = "capability";
pub const KIND_SPACE_PACKAGES: &str = "space_packages";

// Request lifecycle states for vm_dependency_requests.
pub const STATE_PENDING: &str = "pending";
pub const STATE_APPROVED: &str = "approved";
pub const STATE_INSTALLING: &str = "installing";
pub const STATE_INSTALLED: &str = "installed";
pub const STATE_DENIED: &str = "denied";
pub const STATE_FAILED: &str = "failed";
pub const STATE_EXPIRED: &str = "expired";

// Decision scopes returned by user approval or automatic resolution.
pub const SCOPE_ONCE: &str = "once";
pub const SCOPE_REPO: &str = "repo";
pub const SCOPE_SPACE: &str = "space";
pub const SCOPE_ALWAYS: &str = "always";
pub const SCOPE_CHAT: &str = "chat";
pub const SCOPE_PERSONA: &str = "persona";
pub const SCOPE_AUTO: &str = "auto";
pub const SCOPE_TOOLBOX: &str = "toolbox";
pub const SCOPE_DENY: &str = "deny";

// Default pinned nixpkgs channel, verified fallback commit revision, and
// auto-refresh policy shipped with Vesper so all microVMs resolve identical
// store hashes and hit the host pull-through Nix cache
// (http://cache.vesper.internal/nix) even offline.
pub const DEFAULT_NIXPKGS_CHANNEL: &str = "nixos-unstable";
pub const DEFAULT_NIXPKGS_REV: &str = "c555305170f8bdcc9d420912c04cdf3d6d61d08c";
const DEFAULT_NIXPKGS_SHORT_REV: &str = "c555305";
pub const LEGACY_INVALID_NIXPKGS_REV: &str = "8f3e2c1a9b4402e79c5a2c7c8d64024f50e1c9a2";
pub const DEFAULT_AUTO_UPDATE: bool = true;
pub const DEFAULT_REFRESH_INTERVAL_DAYS: i32 = 14;
pub const MIN_REFRESH_INTERVAL_DAYS: i32 = 1;
pub const MAX_REFRESH_INTERVAL_DAYS: i32 = 90;

pub const MAX_PREINSTALLED_PACKAGES: usize = 32;
pub const MAX_SPACE_PACKAGES: usize = 64;
pub const MAX_TOOLBOX_PACKAGES: usize = 100;
pub const MAX_REQUEST_PACKAGES: usize = 16;
pub const MAX_REASON_RUNES: usize = 500;

/// NixOS's Hydra-backed channel publication host.
/// `GET <base>/<channel>/git-revision` redirects to `releases.nixos.org` and
/// returns the plain 40-character hex commit SHA whose binaries are already
/// built and published on `cache.nixos.org`.
pub const DEFAULT_CHANNELS_BASE_URL: &str = "https://channels.nixos.org";

const DEFAULT_RESOLVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_GIT_REVISION_BYTES: usize = 128;

#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static vmdeps regex")
}

/// Allows nixpkgs attribute paths like `"rustc"`, `"pkg-config"`,
/// `"python3Packages.numpy"`, `"nodePackages.typescript"`, `"llvmPackages_19.clang"`.
static NIX_ATTR_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9._+-]{0,95}$"));
static NIXPKGS_REV_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9a-f]{7,40}$"));
static NIXPKGS_FULL_REV_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9a-f]{40}$"));
static CHANNEL_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$"));

/// Stores per-persona microVM dependency and runtime capability policies in
/// `personas.vm_deps` (JSONB).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaConfig {
    #[serde(default)]
    pub nix_policy: String,
    #[serde(default)]
    pub docker: String,
    #[serde(default)]
    pub unfree: String,
    #[serde(default)]
    pub mac: String,
    #[serde(default)]
    pub preinstalled_packages: Vec<String>,
}

/// Returns the default microVM dependency policy for a persona based on
/// whether it has coding enabled (`can_code`).
pub fn default_persona_config(can_code: bool) -> PersonaConfig {
    if can_code {
        PersonaConfig {
            nix_policy: NIX_POLICY_ASK.to_owned(),
            docker: CAP_MODE_ALLOW.to_owned(),
            unfree: CAP_MODE_ASK.to_owned(),
            mac: CAP_MODE_ALLOW.to_owned(),
            preinstalled_packages: Vec::new(),
        }
    } else {
        PersonaConfig {
            nix_policy: NIX_POLICY_DISABLED.to_owned(),
            docker: CAP_MODE_ASK.to_owned(),
            unfree: CAP_MODE_OFF.to_owned(),
            mac: CAP_MODE_OFF.to_owned(),
            preinstalled_packages: Vec::new(),
        }
    }
}

/// Decodes `personas.vm_deps` JSONB with sensible defaults for any omitted
/// field so existing personas behave cleanly without backfill churn.
pub fn parse_persona_config(raw: &[u8], can_code: bool) -> PersonaConfig {
    let def = default_persona_config(can_code);
    if raw.is_empty() || raw == b"{}" || raw == b"null" {
        return def;
    }

    #[derive(Deserialize)]
    struct Wire {
        nix_policy: Option<String>,
        docker: Option<String>,
        unfree: Option<String>,
        mac: Option<String>,
        preinstalled_packages: Option<Vec<String>>,
    }

    let Ok(wire) = serde_json::from_slice::<Wire>(raw) else {
        return def;
    };
    let mut out = def;
    if let Some(p) = wire.nix_policy.filter(|p| valid_nix_policy(p)) {
        out.nix_policy = p;
    }
    if let Some(m) = wire.docker.filter(|m| valid_cap_mode(m)) {
        out.docker = m;
    }
    if let Some(m) = wire.unfree.filter(|m| valid_cap_mode(m)) {
        out.unfree = m;
    }
    if let Some(m) = wire.mac.filter(|m| valid_cap_mode(m)) {
        out.mac = m;
    }
    if let Some(clean) = wire
        .preinstalled_packages
        .and_then(|pkgs| normalize_nix_package_list(&pkgs, MAX_PREINSTALLED_PACKAGES).ok())
    {
        out.preinstalled_packages = clean;
    }
    out
}

/// Validates and normalizes a persona's `vm_deps` config.
pub fn validate_persona_config(
    cfg: PersonaConfig,
    can_code: bool,
) -> Result<PersonaConfig, AppError> {
    let def = default_persona_config(can_code);
    let mut out = cfg;
    if out.nix_policy.trim().is_empty() {
        out.nix_policy = def.nix_policy;
    }
    if !valid_nix_policy(&out.nix_policy) {
        return Err(AppError::invalid(
            "vm_deps.nix_policy",
            "must be ask, auto, or disabled",
        ));
    }
    if out.docker.trim().is_empty() {
        out.docker = def.docker;
    }
    if !valid_cap_mode(&out.docker) {
        return Err(AppError::invalid(
            "vm_deps.docker",
            "must be off, ask, or allow",
        ));
    }
    if out.unfree.trim().is_empty() {
        out.unfree = def.unfree;
    }
    if !valid_cap_mode(&out.unfree) {
        return Err(AppError::invalid(
            "vm_deps.unfree",
            "must be off, ask, or allow",
        ));
    }
    if out.mac.trim().is_empty() {
        out.mac = def.mac;
    }
    if !valid_cap_mode(&out.mac) {
        return Err(AppError::invalid(
            "vm_deps.mac",
            "must be off, ask, or allow",
        ));
    }
    out.preinstalled_packages =
        normalize_nix_package_list(&out.preinstalled_packages, MAX_PREINSTALLED_PACKAGES)?;
    Ok(out)
}

impl PersonaConfig {
    /// Returns the configured mode (`off`/`ask`/`allow`) for `capability`.
    pub fn capability_mode_for(&self, capability: &str) -> &str {
        match capability {
            CAP_DOCKER => &self.docker,
            CAP_UNFREE => &self.unfree,
            CAP_MAC => &self.mac,
            _ => CAP_MODE_OFF,
        }
    }

    /// Returns a copy of `self` with `capability` set to `allow`.
    pub fn with_capability_allowed(&self, capability: &str) -> Self {
        let mut out = self.clone();
        match capability {
            CAP_DOCKER => out.docker = CAP_MODE_ALLOW.to_owned(),
            CAP_UNFREE => out.unfree = CAP_MODE_ALLOW.to_owned(),
            CAP_MAC => out.mac = CAP_MODE_ALLOW.to_owned(),
            _ => {}
        }
        out
    }
}

/// Stores Space-wide microVM Nix package dependencies in `chat_spaces.vm_deps`
/// (JSONB) so every VM started in a Space shares the same pinned toolchain.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceConfig {
    #[serde(default)]
    pub nix_packages: Vec<String>,
}

/// Returns an empty `SpaceConfig`.
pub fn default_space_config() -> SpaceConfig {
    SpaceConfig {
        nix_packages: Vec::new(),
    }
}

/// Decodes `chat_spaces.vm_deps` JSONB with safe defaults.
pub fn parse_space_config(raw: &[u8]) -> SpaceConfig {
    let mut out = default_space_config();
    if raw.is_empty() {
        return out;
    }

    #[derive(Deserialize)]
    struct Wire {
        nix_packages: Option<Vec<String>>,
    }

    let Ok(wire) = serde_json::from_slice::<Wire>(raw) else {
        return out;
    };
    if let Some(clean) = wire
        .nix_packages
        .and_then(|pkgs| normalize_nix_package_list(&pkgs, MAX_SPACE_PACKAGES).ok())
    {
        out.nix_packages = clean;
    }
    out
}

/// Validates and normalizes user-submitted Space VM dependency configuration.
pub fn normalize_space_config(input: SpaceConfig) -> Result<SpaceConfig, AppError> {
    let nix_packages = normalize_nix_package_list(&input.nix_packages, MAX_SPACE_PACKAGES)?;
    Ok(SpaceConfig { nix_packages })
}

impl SpaceConfig {
    /// Merges `pkgs` into `self.nix_packages` without duplicates, returning the
    /// updated config and the list of newly added package names.
    pub fn add_packages(&self, pkgs: &[String]) -> Result<(SpaceConfig, Vec<String>), AppError> {
        let clean = normalize_nix_package_list(pkgs, MAX_SPACE_PACKAGES)?;
        let mut existing = self.nix_packages.clone();
        let mut added = Vec::new();
        for p in clean {
            if existing.contains(&p) {
                continue;
            }
            if existing.len() >= MAX_SPACE_PACKAGES {
                return Err(AppError::invalid(
                    "packages",
                    format!("space toolchain is full (max {MAX_SPACE_PACKAGES} packages)"),
                ));
            }
            existing.push(p.clone());
            added.push(p);
        }
        existing.sort();
        Ok((
            SpaceConfig {
                nix_packages: existing,
            },
            added,
        ))
    }

    /// Applies an add/remove or replace update to `self.nix_packages` and
    /// reports whether the resulting package list changed and which packages
    /// were newly added.
    pub fn apply_patch(
        &self,
        add: &[String],
        remove: &[String],
        replace: bool,
    ) -> Result<(SpaceConfig, Vec<String>, bool), AppError> {
        let clean_add = normalize_nix_package_list(add, MAX_SPACE_PACKAGES)?;
        let clean_remove = normalize_nix_package_list(remove, MAX_SPACE_PACKAGES)?;
        let remove_set: HashSet<&str> = clean_remove.iter().map(String::as_str).collect();

        let mut next = if replace {
            let mut v = Vec::with_capacity(clean_add.len());
            for p in clean_add {
                if !remove_set.contains(p.as_str()) {
                    v.push(p);
                }
            }
            v
        } else {
            let mut v = Vec::with_capacity(self.nix_packages.len() + clean_add.len());
            for p in &self.nix_packages {
                if !remove_set.contains(p.as_str()) {
                    v.push(p.clone());
                }
            }
            for p in clean_add {
                if remove_set.contains(p.as_str()) || v.contains(&p) {
                    continue;
                }
                if v.len() >= MAX_SPACE_PACKAGES {
                    return Err(AppError::invalid(
                        "packages",
                        format!("space toolchain is full (max {MAX_SPACE_PACKAGES} packages)"),
                    ));
                }
                v.push(p);
            }
            v
        };

        next.sort();
        let mut added = Vec::new();
        for p in &next {
            if !self.nix_packages.contains(p) {
                added.push(p.clone());
            }
        }
        let changed = self.nix_packages != next;
        Ok((SpaceConfig { nix_packages: next }, added, changed))
    }
}

/// Stores workspace-wide nixpkgs pinning, auto-refresh policy, rollback state,
/// and the globally approved Nix toolbox in `workspaces.vm_deps_config` (JSONB).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    pub nixpkgs_channel: String,
    pub nixpkgs_rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at: Option<DateTime<Utc>>,
    pub auto_update: bool,
    pub refresh_interval_days: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub previous_nixpkgs_rev: String,
    #[serde(default)]
    pub approved_toolbox: Vec<String>,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        default_workspace_config()
    }
}

/// Returns the default pinned nixpkgs revision, bi-weekly Hydra auto-update
/// policy, and an empty workspace toolbox.
pub fn default_workspace_config() -> WorkspaceConfig {
    WorkspaceConfig {
        nixpkgs_channel: DEFAULT_NIXPKGS_CHANNEL.to_owned(),
        nixpkgs_rev: DEFAULT_NIXPKGS_REV.to_owned(),
        pinned_at: None,
        auto_update: DEFAULT_AUTO_UPDATE,
        refresh_interval_days: DEFAULT_REFRESH_INTERVAL_DAYS,
        previous_nixpkgs_rev: String::new(),
        approved_toolbox: Vec::new(),
    }
}

/// Decodes `workspaces.vm_deps_config` JSONB with defaults and self-heals the
/// legacy placeholder nixpkgs revision.
pub fn parse_workspace_config(raw: &[u8]) -> WorkspaceConfig {
    let def = default_workspace_config();
    if raw.is_empty() || raw == b"{}" || raw == b"null" {
        return def;
    }

    #[derive(Deserialize)]
    struct Wire {
        nixpkgs_channel: Option<String>,
        nixpkgs_rev: Option<String>,
        pinned_at: Option<DateTime<Utc>>,
        auto_update: Option<bool>,
        refresh_interval_days: Option<i32>,
        previous_nixpkgs_rev: Option<String>,
        approved_toolbox: Option<Vec<String>>,
    }

    let Ok(wire) = serde_json::from_slice::<Wire>(raw) else {
        return def;
    };
    let mut cfg = def.clone();
    if let Some(ch_raw) = wire.nixpkgs_channel {
        let ch = ch_raw.trim();
        if !ch.is_empty() && CHANNEL_RE.is_match(ch) {
            cfg.nixpkgs_channel = ch.to_owned();
        }
    }
    let rev = wire
        .nixpkgs_rev
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let healed_legacy_rev = rev == LEGACY_INVALID_NIXPKGS_REV;
    if rev.is_empty() || healed_legacy_rev || !NIXPKGS_REV_RE.is_match(&rev) {
        cfg.nixpkgs_rev = def.nixpkgs_rev;
        if healed_legacy_rev {
            // Clear pinned_at so the runner bootstraps a fresh Hydra pin immediately,
            // and upgrade the old default channel paired with the broken placeholder.
            cfg.pinned_at = None;
            if cfg.nixpkgs_channel == "nixos-25.05" {
                cfg.nixpkgs_channel = def.nixpkgs_channel;
            }
        } else {
            cfg.pinned_at = wire.pinned_at;
        }
    } else {
        cfg.nixpkgs_rev = rev;
        cfg.pinned_at = wire.pinned_at;
    }
    if let Some(auto_update) = wire.auto_update {
        cfg.auto_update = auto_update;
    }
    if let Some(days) = wire
        .refresh_interval_days
        .filter(|d| (MIN_REFRESH_INTERVAL_DAYS..=MAX_REFRESH_INTERVAL_DAYS).contains(d))
    {
        cfg.refresh_interval_days = days;
    }
    let prev = wire
        .previous_nixpkgs_rev
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !prev.is_empty()
        && prev != LEGACY_INVALID_NIXPKGS_REV
        && prev != cfg.nixpkgs_rev
        && NIXPKGS_REV_RE.is_match(&prev)
    {
        cfg.previous_nixpkgs_rev = prev;
    }
    if let Some(toolbox) = wire.approved_toolbox {
        match normalize_nix_package_list(&toolbox, MAX_TOOLBOX_PACKAGES) {
            Ok(clean) => cfg.approved_toolbox = clean,
            Err(_) => cfg.approved_toolbox = Vec::new(),
        }
    }
    cfg
}

impl WorkspaceConfig {
    /// Returns the configured Hydra auto-refresh cadence.
    pub fn refresh_interval(&self) -> Duration {
        let days = if (MIN_REFRESH_INTERVAL_DAYS..=MAX_REFRESH_INTERVAL_DAYS)
            .contains(&self.refresh_interval_days)
        {
            self.refresh_interval_days
        } else {
            DEFAULT_REFRESH_INTERVAL_DAYS
        };
        Duration::days(i64::from(days))
    }

    /// Reports whether `self` is due for an automatic Hydra channel lookup at
    /// `now`. Workspaces with `auto_update` disabled return `false`.
    pub fn needs_refresh(&self, now: DateTime<Utc>) -> bool {
        if !self.auto_update {
            return false;
        }
        let Some(pinned_at) = self.pinned_at else {
            return true;
        };
        if self.nixpkgs_rev.is_empty() || self.nixpkgs_rev == LEGACY_INVALID_NIXPKGS_REV {
            return true;
        }
        now.signed_duration_since(pinned_at) >= self.refresh_interval()
    }

    /// Applies a 40-character Hydra-resolved revision at `now`. Always stamps
    /// `pinned_at` so unchanged channels aren't re-polled immediately, and
    /// records the previous valid revision for 1-click rollback when rev
    /// advances.
    pub fn apply_resolved_rev(
        &self,
        raw_rev: &str,
        now: DateTime<Utc>,
    ) -> Result<(WorkspaceConfig, bool), AppError> {
        let rev = validate_full_nixpkgs_rev(raw_rev)?;
        let mut out = self.clone();
        out.pinned_at = Some(now);
        let old_rev = self.nixpkgs_rev.trim().to_ascii_lowercase();
        if rev == old_rev {
            return Ok((out, false));
        }
        if !old_rev.is_empty()
            && old_rev != LEGACY_INVALID_NIXPKGS_REV
            && NIXPKGS_REV_RE.is_match(&old_rev)
        {
            out.previous_nixpkgs_rev = old_rev;
        }
        out.nixpkgs_rev = rev;
        Ok((out, true))
    }

    /// Reverts `nixpkgs_rev` to `previous_nixpkgs_rev` and pauses `auto_update`
    /// so the next background tick does not immediately advance back to the
    /// broken rev.
    pub fn rollback(&self, now: DateTime<Utc>) -> Result<WorkspaceConfig, AppError> {
        let prev = self.previous_nixpkgs_rev.trim().to_ascii_lowercase();
        if prev.is_empty() || prev == LEGACY_INVALID_NIXPKGS_REV || !NIXPKGS_REV_RE.is_match(&prev)
        {
            return Err(AppError::conflict(
                "no previous nixpkgs revision is available to roll back to",
            ));
        }
        let cur = self.nixpkgs_rev.trim().to_ascii_lowercase();
        let mut out = self.clone();
        out.nixpkgs_rev = prev.clone();
        if !cur.is_empty()
            && cur != prev
            && cur != LEGACY_INVALID_NIXPKGS_REV
            && NIXPKGS_REV_RE.is_match(&cur)
        {
            out.previous_nixpkgs_rev = cur;
        } else {
            out.previous_nixpkgs_rev.clear();
        }
        out.auto_update = false;
        out.pinned_at = Some(now);
        Ok(out)
    }

    /// Returns the first 7 characters of `previous_nixpkgs_rev`, or `""`.
    pub fn previous_short_rev(&self) -> &str {
        let prev = self.previous_nixpkgs_rev.trim();
        prefix_chars(prev, 7)
    }

    /// Returns the canonical pinned GitHub flake reference for nixpkgs.
    pub fn flake_ref(&self) -> String {
        let rev = self.nixpkgs_rev.trim();
        let rev = if rev.is_empty() {
            DEFAULT_NIXPKGS_REV
        } else {
            rev
        };
        format!("github:NixOS/nixpkgs/{rev}")
    }

    /// Returns the first 7 characters of the pinned revision for display.
    pub fn short_rev(&self) -> &str {
        let rev = self.nixpkgs_rev.trim();
        if rev.is_empty() {
            return DEFAULT_NIXPKGS_SHORT_REV;
        }
        prefix_chars(rev, 7)
    }

    /// Adds `raw` to `approved_toolbox` if not already present.
    pub fn add_toolbox_package(
        &self,
        raw: &str,
    ) -> Result<(WorkspaceConfig, String, bool), AppError> {
        let pkg = valid_nix_attr(raw)?;
        let mut out = self.clone();
        if out.approved_toolbox.contains(&pkg) {
            return Ok((out, pkg, false));
        }
        if out.approved_toolbox.len() >= MAX_TOOLBOX_PACKAGES {
            return Err(AppError::invalid(
                "packages",
                format!("workspace toolbox is full (max {MAX_TOOLBOX_PACKAGES} packages)"),
            ));
        }
        out.approved_toolbox.push(pkg.clone());
        out.approved_toolbox.sort();
        Ok((out, pkg, true))
    }

    /// Removes `raw` from `approved_toolbox`.
    pub fn remove_toolbox_package(&self, raw: &str) -> (WorkspaceConfig, bool) {
        let Ok(pkg) = valid_nix_attr(raw) else {
            return (self.clone(), false);
        };
        let Some(idx) = self.approved_toolbox.iter().position(|p| p == &pkg) else {
            return (self.clone(), false);
        };
        let mut out = self.clone();
        out.approved_toolbox.remove(idx);
        (out, true)
    }
}

fn prefix_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// Checks a hex git commit SHA for manual nixpkgs pinning.
pub fn validate_nixpkgs_rev(raw: &str) -> Result<String, AppError> {
    let rev = raw.trim().to_ascii_lowercase();
    if !NIXPKGS_REV_RE.is_match(&rev) {
        return Err(AppError::invalid(
            "nixpkgs_rev",
            "must be a 7–40 character lowercase hex commit hash",
        ));
    }
    Ok(rev)
}

/// Checks a full 40-character lowercase hex git commit SHA returned by
/// `channels.nixos.org`.
pub fn validate_full_nixpkgs_rev(raw: &str) -> Result<String, AppError> {
    let rev = raw.trim().to_ascii_lowercase();
    if !NIXPKGS_FULL_REV_RE.is_match(&rev) {
        return Err(AppError::invalid(
            "nixpkgs_rev",
            "must be a 40-character lowercase hex commit hash",
        ));
    }
    Ok(rev)
}

/// Checks a workspace nixpkgs refresh cadence in days.
pub fn validate_refresh_interval_days(days: i32) -> Result<i32, AppError> {
    if !(MIN_REFRESH_INTERVAL_DAYS..=MAX_REFRESH_INTERVAL_DAYS).contains(&days) {
        return Err(AppError::invalid(
            "refresh_interval_days",
            format!(
                "must be between {MIN_REFRESH_INTERVAL_DAYS} and {MAX_REFRESH_INTERVAL_DAYS} days"
            ),
        ));
    }
    Ok(days)
}

/// Checks a nixpkgs channel label such as `"nixos-25.05"`.
pub fn validate_nixpkgs_channel(raw: &str) -> Result<String, AppError> {
    let ch = raw.trim();
    if !CHANNEL_RE.is_match(ch) {
        return Err(AppError::invalid(
            "nixpkgs_channel",
            format!("invalid channel name {raw:?}"),
        ));
    }
    Ok(ch.to_owned())
}

/// Reports whether `p` is a valid Nix package installation policy.
pub fn valid_nix_policy(p: &str) -> bool {
    matches!(p, NIX_POLICY_ASK | NIX_POLICY_AUTO | NIX_POLICY_DISABLED)
}

/// Reports whether `m` is a valid runtime capability mode.
pub fn valid_cap_mode(m: &str) -> bool {
    matches!(m, CAP_MODE_OFF | CAP_MODE_ASK | CAP_MODE_ALLOW)
}

/// Reports whether `cap_name` is a known VM runtime capability.
pub fn valid_capability(cap_name: &str) -> bool {
    matches!(cap_name, CAP_DOCKER | CAP_UNFREE | CAP_MAC)
}

/// Validates and normalizes a nixpkgs attribute name. Callers may pass either
/// bare attributes (`"rustc"`, `"python3Packages.numpy"`) or flake form
/// (`"nixpkgs#rustc"`); both normalize to the bare attribute name.
pub fn valid_nix_attr(raw: &str) -> Result<String, AppError> {
    let s = raw.trim();
    let s = s.strip_prefix("nixpkgs#").unwrap_or(s);
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains("..")
        || s.starts_with('-')
        || !NIX_ATTR_RE.is_match(s)
    {
        return Err(AppError::invalid(
            "packages",
            format!(
                "invalid nixpkgs attribute {raw:?} (use names like rustc, pkg-config, python3Packages.numpy)"
            ),
        ));
    }
    Ok(s.to_owned())
}

/// Validates, deduplicates, and sorts a list of nixpkgs attribute names up to
/// `max_count`.
pub fn normalize_nix_package_list(
    raw: &[String],
    max_count: usize,
) -> Result<Vec<String>, AppError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        if item.trim().is_empty() {
            continue;
        }
        let attr = valid_nix_attr(item)?;
        if !seen.insert(attr.clone()) {
            continue;
        }
        out.push(attr);
        if max_count > 0 && out.len() > max_count {
            return Err(AppError::invalid(
                "packages",
                format!("at most {max_count} Nix packages allowed"),
            ));
        }
    }
    out.sort();
    Ok(out)
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

/// Tracks per-package materialization progress and cache hit metadata inside
/// `vm_dependency_requests.progress` JSONB.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageProgress {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// `"pending"` | `"syncing"` | `"installed"` | `"failed"`
    pub status: String,
    /// `"hit"` | `"miss"` | `"unknown"`
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cache_state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub store_path: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Stored in `vm_dependency_requests.progress` JSONB.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestProgress {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<PackageProgress>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub cache_hits: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub cache_misses: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Builds the `/etc/nix/registry.json` content that pins the `nixpkgs` flake
/// identifier to the given GitHub commit revision inside microVMs.
pub fn nix_registry_json(rev: &str) -> Result<Vec<u8>, AppError> {
    let clean = validate_nixpkgs_rev(rev)?;
    let doc = serde_json::json!({
        "version": 2,
        "flakes": [
            {
                "from": {
                    "type": "indirect",
                    "id": "nixpkgs",
                },
                "to": {
                    "type": "github",
                    "owner": "NixOS",
                    "repo": "nixpkgs",
                    "rev": clean,
                },
            }
        ],
    });
    let mut bytes = serde_json::to_vec_pretty(&doc).map_err(AppError::internal)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Returns human-readable boundary descriptions for approval cards and audit UI.
pub fn capability_boundary_notes(capability: &str) -> (String, Vec<&'static str>) {
    match capability {
        CAP_DOCKER => (
            "Docker (sandboxed in-guest dockerd)".to_owned(),
            vec![
                "Uses in-guest dockerd behind per-turn dockerGuard (never exposes macOS host socket)",
                "Blocks privileged containers, host namespaces, and binds outside /workspace; reaped on exit",
            ],
        ),
        CAP_UNFREE => (
            "Unfree Nix packages".to_owned(),
            vec![
                "Sets NIXPKGS_ALLOW_UNFREE=1 for approved package materialization in this VM",
                "Still runs unprivileged (uid 1000) through Vesper's pinned nixpkgs and downward cache",
            ],
        ),
        CAP_MAC => (
            "macOS guest VM (mac)".to_owned(),
            vec![
                "Syncs git-tracked files into an offline macOS guest VM with no network or credentials",
                "Runs Xcode/Swift build commands and only returns files explicitly pulled via mac --pull",
            ],
        ),
        other => (format!("Capability {other}"), Vec::new()),
    }
}

/// Resolves a NixOS channel name (such as `"nixos-unstable"`) to its latest
/// Hydra-published 40-character nixpkgs git commit SHA.
pub trait ChannelResolver: Send + Sync {
    fn resolve_channel<'a>(
        &'a self,
        channel: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, AppError>> + Send + 'a>>;
}

/// Resolves nixpkgs channel pins from `channels.nixos.org`.
#[derive(Clone, Debug)]
pub struct HydraChannelResolver {
    pub base_url: String,
    pub http_client: Option<Client>,
}

impl Default for HydraChannelResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl HydraChannelResolver {
    /// Constructs a resolver targeting `channels.nixos.org`.
    pub fn new() -> Self {
        let http_client = Client::builder()
            .timeout(DEFAULT_RESOLVE_TIMEOUT)
            .build()
            .ok();
        Self {
            base_url: DEFAULT_CHANNELS_BASE_URL.to_owned(),
            http_client,
        }
    }

    /// Constructs a resolver targeting a custom base URL (e.g. a local test server).
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            ..Self::new()
        }
    }

    /// Fetches `<base_url>/<channel>/git-revision`, following redirects to
    /// `releases.nixos.org`, and validates the returned 40-character hex commit
    /// SHA.
    pub async fn resolve_channel(&self, channel: &str) -> Result<String, AppError> {
        let ch = validate_nixpkgs_channel(channel)?;
        let base = self.base_url.trim().trim_end_matches('/');
        let base = if base.is_empty() {
            DEFAULT_CHANNELS_BASE_URL
        } else {
            base
        };
        let endpoint = format!("{base}/{ch}/git-revision");

        let client = match &self.http_client {
            Some(c) => c.clone(),
            None => Client::builder()
                .timeout(DEFAULT_RESOLVE_TIMEOUT)
                .build()
                .map_err(|e| AppError::internal(format!("build nixpkgs channel request: {e}")))?,
        };

        let mut res = client
            .get(&endpoint)
            .header(reqwest::header::USER_AGENT, "vesper-nixpkgs-resolver")
            .send()
            .await
            .map_err(|e| AppError::internal(format!("resolve nixpkgs channel {ch:?}: {e}")))?;

        let status = res.status();
        if status != reqwest::StatusCode::OK {
            return Err(AppError::internal(format!(
                "resolve nixpkgs channel {ch:?}: upstream returned HTTP {}",
                status.as_u16()
            )));
        }

        let mut body = Vec::with_capacity(MAX_GIT_REVISION_BYTES);
        while body.len() < MAX_GIT_REVISION_BYTES {
            match res.chunk().await {
                Ok(Some(chunk)) => {
                    let remaining = MAX_GIT_REVISION_BYTES - body.len();
                    let take = chunk.len().min(remaining);
                    body.extend_from_slice(&chunk[..take]);
                }
                Ok(None) => break,
                Err(e) => {
                    return Err(AppError::internal(format!(
                        "read nixpkgs channel {ch:?} revision: {e}"
                    )));
                }
            }
        }

        let body_str = String::from_utf8_lossy(&body);
        let rev = validate_full_nixpkgs_rev(&body_str).map_err(|e| {
            AppError::internal(format!("invalid revision from channel {ch:?}: {e}"))
        })?;
        Ok(rev)
    }
}

impl ChannelResolver for HydraChannelResolver {
    fn resolve_channel<'a>(
        &'a self,
        channel: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, AppError>> + Send + 'a>> {
        Box::pin(Self::resolve_channel(self, channel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::http::{StatusCode, header};
    use axum::routing::get;
    use chrono::TimeZone;
    use tokio::net::TcpListener;

    fn ss(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn valid_nix_attr_cases() {
        let valid = [
            ("rustc", "rustc"),
            ("nixpkgs#cargo", "cargo"),
            ("  pkg-config  ", "pkg-config"),
            ("python3Packages.numpy", "python3Packages.numpy"),
            ("llvmPackages_19.clang", "llvmPackages_19.clang"),
            ("nixpkgs#g++", "g++"),
            ("nodejs_22", "nodejs_22"),
        ];
        for (input, want) in valid {
            let got = valid_nix_attr(input).unwrap_or_else(|e| {
                panic!("valid_nix_attr({input:?}) err = {e}, want {want:?}");
            });
            assert_eq!(got, want, "valid_nix_attr({input:?})");
        }

        let invalid = [
            "",
            "   ",
            "nixpkgs#",
            "../etc/passwd",
            "foo; rm -rf /",
            "--impure",
            "github:evil/flake#pkg",
            "foo bar",
            "a..b",
        ];
        for input in invalid {
            assert!(
                valid_nix_attr(input).is_err(),
                "valid_nix_attr({input:?}) expected error"
            );
        }
    }

    #[test]
    fn persona_config_defaults_and_validation() {
        let coding = parse_persona_config(&[], true);
        assert_eq!(coding.nix_policy, NIX_POLICY_ASK);
        assert_eq!(coding.docker, CAP_MODE_ALLOW);
        assert_eq!(coding.unfree, CAP_MODE_ASK);
        assert_eq!(coding.mac, CAP_MODE_ALLOW);

        let non_coding = parse_persona_config(&[], false);
        assert_eq!(non_coding.nix_policy, NIX_POLICY_DISABLED);
        assert_eq!(non_coding.docker, CAP_MODE_ASK);
        assert_eq!(non_coding.unfree, CAP_MODE_OFF);
        assert_eq!(non_coding.mac, CAP_MODE_OFF);

        let raw = br#"{"nix_policy":"auto","docker":"ask","unfree":"allow","mac":"off","preinstalled_packages":["nixpkgs#cargo","rustc","cargo"]}"#;
        let parsed = parse_persona_config(raw, true);
        assert_eq!(parsed.nix_policy, NIX_POLICY_AUTO);
        assert_eq!(parsed.docker, CAP_MODE_ASK);
        assert_eq!(parsed.unfree, CAP_MODE_ALLOW);
        assert_eq!(parsed.mac, CAP_MODE_OFF);
        assert_eq!(parsed.preinstalled_packages, ss(&["cargo", "rustc"]));

        assert!(
            validate_persona_config(
                PersonaConfig {
                    nix_policy: "yolo".into(),
                    ..Default::default()
                },
                true,
            )
            .is_err()
        );
        assert!(
            validate_persona_config(
                PersonaConfig {
                    docker: "root".into(),
                    ..Default::default()
                },
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn workspace_config_toolbox_and_registry() {
        let cfg = parse_workspace_config(&[]);
        assert_eq!(cfg.nixpkgs_rev, DEFAULT_NIXPKGS_REV);
        assert_eq!(cfg.nixpkgs_channel, DEFAULT_NIXPKGS_CHANNEL);

        let (cfg, pkg, added) = cfg.add_toolbox_package("nixpkgs#rustc").unwrap();
        assert!(added);
        assert_eq!(pkg, "rustc");

        let (cfg, _, added) = cfg.add_toolbox_package("rustc").unwrap();
        assert!(!added, "duplicate add_toolbox_package should be no-op");

        let (cfg, removed) = cfg.remove_toolbox_package("rustc");
        assert!(removed);
        assert!(cfg.approved_toolbox.is_empty());

        let reg = nix_registry_json(DEFAULT_NIXPKGS_REV).unwrap();
        let _parsed: serde_json::Value = serde_json::from_slice(&reg).unwrap();
        let reg_str = String::from_utf8(reg).unwrap();
        assert!(reg_str.contains(DEFAULT_NIXPKGS_REV));
        assert!(reg_str.contains("\"nixpkgs\""));
    }

    #[test]
    fn workspace_config_self_heals_legacy_rev_and_tracks_auto_update() {
        let now = Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap();

        // Empty config defaults to nixos-unstable, auto_update=true, bi-weekly (14d).
        let def = parse_workspace_config(&[]);
        assert_eq!(def.nixpkgs_channel, "nixos-unstable");
        assert_eq!(def.nixpkgs_rev, DEFAULT_NIXPKGS_REV);
        assert!(def.auto_update);
        assert_eq!(def.refresh_interval_days, 14);
        assert!(
            def.needs_refresh(now),
            "default config with None pinned_at should need bootstrap refresh"
        );

        // Legacy placeholder SHA paired with nixos-25.05 self-heals to nixos-unstable
        // + real compiled-in fallback and clears pinned_at for immediate bootstrap.
        let legacy_raw = format!(
            r#"{{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"{LEGACY_INVALID_NIXPKGS_REV}","pinned_at":"2026-12-05T00:00:00Z","approved_toolbox":["jq"]}}"#
        );
        let healed = parse_workspace_config(legacy_raw.as_bytes());
        assert_eq!(healed.nixpkgs_channel, DEFAULT_NIXPKGS_CHANNEL);
        assert_eq!(healed.nixpkgs_rev, DEFAULT_NIXPKGS_REV);
        assert!(healed.pinned_at.is_none());
        assert!(healed.auto_update);
        assert!(healed.needs_refresh(now));
        assert_eq!(healed.approved_toolbox, ss(&["jq"]));

        // Explicit auto_update=false and custom pin must be preserved.
        let manual_raw = br#"{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"deadbeef1234","auto_update":false,"refresh_interval_days":7}"#;
        let manual = parse_workspace_config(manual_raw);
        assert!(!manual.auto_update);
        assert_eq!(manual.nixpkgs_channel, "nixos-25.05");
        assert_eq!(manual.nixpkgs_rev, "deadbeef1234");
        assert_eq!(manual.refresh_interval_days, 7);
        assert!(!manual.needs_refresh(now));

        // apply_resolved_rev records previous_nixpkgs_rev when rev advances and updates pinned_at.
        const REV_A: &str = "1111111111111111111111111111111111111111";
        const REV_B: &str = "2222222222222222222222222222222222222222";
        let (cfg1, changed) = def.apply_resolved_rev(REV_A, now).unwrap();
        assert!(changed);
        assert_eq!(cfg1.nixpkgs_rev, REV_A);
        assert_eq!(cfg1.previous_nixpkgs_rev, DEFAULT_NIXPKGS_REV);
        assert!(
            !cfg1.needs_refresh(now + Duration::days(13)),
            "should not refresh before 14 days"
        );
        assert!(
            cfg1.needs_refresh(now + Duration::days(14)),
            "should refresh once 14 days have elapsed"
        );

        // Re-resolving the same rev keeps previous_nixpkgs_rev and stamps pinned_at.
        let (cfg_same, changed) = cfg1
            .apply_resolved_rev(REV_A, now + Duration::days(15))
            .unwrap();
        assert!(!changed);
        assert_eq!(cfg_same.previous_nixpkgs_rev, DEFAULT_NIXPKGS_REV);

        // Advancing to REV_B saves REV_A as previous_nixpkgs_rev; rollback swaps back and pauses auto_update.
        let (cfg2, changed) = cfg1
            .apply_resolved_rev(REV_B, now + Duration::days(15))
            .unwrap();
        assert!(changed);
        assert_eq!(cfg2.nixpkgs_rev, REV_B);
        assert_eq!(cfg2.previous_nixpkgs_rev, REV_A);

        let rolled = cfg2.rollback(now + Duration::days(16)).unwrap();
        assert_eq!(rolled.nixpkgs_rev, REV_A);
        assert_eq!(rolled.previous_nixpkgs_rev, REV_B);
        assert!(!rolled.auto_update);
        assert!(
            !rolled.needs_refresh(now + Duration::days(100)),
            "rolled back config must pause auto_update so runner does not re-advance"
        );
    }

    #[test]
    fn space_config_normalize_add_and_apply_patch() {
        let cfg = parse_space_config(&[]);
        assert!(cfg.nix_packages.is_empty());

        let (cfg, added) = cfg
            .add_packages(&ss(&["nixpkgs#rustc", "cargo", "rustc"]))
            .unwrap();
        assert_eq!(added, ss(&["cargo", "rustc"]));
        assert_eq!(cfg.nix_packages, ss(&["cargo", "rustc"]));

        // Merge add + remove
        let (next, newly_added, changed) = cfg
            .apply_patch(&ss(&["pkg-config", "cargo"]), &ss(&["rustc"]), false)
            .unwrap();
        assert!(changed);
        assert_eq!(newly_added, ss(&["pkg-config"]));
        assert_eq!(next.nix_packages, ss(&["cargo", "pkg-config"]));

        // No-op merge reports changed=false
        let (_same, newly_added, changed) = next.apply_patch(&ss(&["cargo"]), &[], false).unwrap();
        assert!(!changed);
        assert!(newly_added.is_empty());

        // Replace mode sets the exact list
        let (replaced, newly_added, changed) = next
            .apply_patch(&ss(&["go", "protobuf"]), &[], true)
            .unwrap();
        assert!(changed);
        assert_eq!(newly_added.len(), 2);
        assert_eq!(replaced.nix_packages, ss(&["go", "protobuf"]));

        // Invalid nixpkgs attribute is rejected
        assert!(
            next.apply_patch(&ss(&["rustc; rm -rf /"]), &[], false)
                .is_err()
        );
    }

    #[tokio::test]
    async fn hydra_channel_resolver_follows_redirect_and_validates_sha() {
        const WANT_SHA: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

        let app = Router::new()
            .route(
                "/nixos-unstable/git-revision",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/releases/nixos-unstable/git-revision")],
                    )
                }),
            )
            .route(
                "/releases/nixos-unstable/git-revision",
                get(|| async { format!("{WANT_SHA}\n") }),
            )
            .route(
                "/bad-sha/git-revision",
                get(|| async { "not-a-valid-sha\n" }),
            )
            .route("/short-sha/git-revision", get(|| async { "deadbeef\n" }));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let resolver = HydraChannelResolver::with_base_url(format!("http://{addr}"));

        let got = resolver.resolve_channel("nixos-unstable").await.unwrap();
        assert_eq!(got, WANT_SHA);

        let err = resolver
            .resolve_channel("missing-channel")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("404"),
            "expected 404 error, got {err}"
        );
        assert!(resolver.resolve_channel("bad-sha").await.is_err());
        assert!(resolver.resolve_channel("short-sha").await.is_err());
        assert!(resolver.resolve_channel("../escape").await.is_err());

        server.abort();
    }
}
