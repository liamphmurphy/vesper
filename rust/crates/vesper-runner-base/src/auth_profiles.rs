//! Core Auth Profiles domain types, config validation, and read-only host
//! auto-discovery scanner (AWS, GCP, Kubernetes).
//!
//! Host auto-discovery strictly inspects non-secret metadata (profile/section
//! names, regions, project IDs, context/cluster names, auth kinds, and file
//! presence). It never reads or returns secret keys, OAuth refresh tokens, or
//! private client keys.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use uuid::Uuid;
use vesper_db::models::AuthProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthProfileKind {
    Aws,
    Gcp,
    K8s,
    Generic,
}

impl AuthProfileKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aws => "aws",
            Self::Gcp => "gcp",
            Self::K8s => "k8s",
            Self::Generic => "generic",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "aws" => Ok(Self::Aws),
            "gcp" => Ok(Self::Gcp),
            "k8s" => Ok(Self::K8s),
            "generic" => Ok(Self::Generic),
            other => Err(format!(
                "invalid auth profile kind {other:?} (expected aws, gcp, k8s, or generic)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthProfileSource {
    HostLocal,
    Vault,
}

impl AuthProfileSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostLocal => "host_local",
            Self::Vault => "vault",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "host_local" => Ok(Self::HostLocal),
            "vault" => Ok(Self::Vault),
            other => Err(format!(
                "invalid auth profile source {other:?} (expected host_local or vault)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthAccessMode {
    #[default]
    ReadOnly,
    ReadWrite,
}

impl AuthAccessMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "read_only" => Ok(Self::ReadOnly),
            "read_write" => Ok(Self::ReadWrite),
            other => Err(format!(
                "invalid access_mode {other:?} (expected read_only or read_write)"
            )),
        }
    }
}

/// Typed `config` payload for `kind = "aws"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwsProfileConfig {
    /// AWS CLI profile name in `~/.aws/config` (required for `host_local`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Optional IAM role ARN to assume via STS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_arn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_duration_secs: Option<u32>,
    /// Optional non-default AWS config file path (host_local only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_file: Option<String>,
    /// When `access_mode = read_only` and `role_arn` is set, defaults to `true`
    /// so the host broker attaches an inline read-only STS session policy.
    /// Advisory when no `role_arn` is configured (e.g. direct SSO permission set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforce_read_only_policy: Option<bool>,
}

impl AwsProfileConfig {
    /// Returns true when the broker should attach an inline read-only STS
    /// session policy on `AssumeRole`.
    pub fn should_attach_read_only_session_policy(&self, access_mode: AuthAccessMode) -> bool {
        access_mode == AuthAccessMode::ReadOnly
            && self
                .role_arn
                .as_deref()
                .is_some_and(|r| !r.trim().is_empty())
            && self.enforce_read_only_policy.unwrap_or(true)
    }
}

/// Typed `config` payload for `kind = "gcp"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcpProfileConfig {
    /// Named configuration under `~/.config/gcloud/configurations/config_<name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impersonate_service_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
}

/// Typed `config` payload for `kind = "k8s"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct K8sProfileConfig {
    /// Non-empty allowlist of kubeconfig context names projected into guests.
    #[serde(default)]
    pub allowed_contexts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubeconfig_path: Option<String>,
    /// Whether persona microVMs route cluster traffic through `k8s.vesper.internal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_proxy: Option<bool>,
    /// Gates `exec` / `port-forward` upgrades in Phase 2's K8s proxy (default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_exec: Option<bool>,
}

/// One declarative `0600` virtual file projected for `kind = "generic"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenericVirtualFile {
    /// Relative path under guest `$HOME` (e.g. `.terraform.d/credentials.tfrc.json`).
    pub path: String,
    /// Optional secret key inside the vault JSON payload (defaults to full payload).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    /// Octal file mode (default `0o600`, clamped to user-only `0o400..=0o600`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// Typed `config` payload for `kind = "generic"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenericProfileConfig {
    #[serde(default)]
    pub files: Vec<GenericVirtualFile>,
    #[serde(default)]
    pub env_vars: Vec<String>,
}

/// Validates a profile slug (`aws:staging`, `k8s:homelab`, `gcp:personal`, etc.).
pub fn validate_profile_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("name must be 1..=64 characters".into());
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err("name must start with a lowercase letter or digit".into());
    }
    if trimmed.contains("..") {
        return Err("name must not contain '..'".into());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ':' | '-' | '_' | '.'))
    {
        return Err(
            "name may only contain lowercase letters, digits, ':', '-', '_', and '.'".into(),
        );
    }
    Ok(trimmed.to_owned())
}

/// Validates and deduplicates extra egress hostnames (`*.amazonaws.com`, `k8s.example.com`).
pub fn validate_egress_allow(hosts: &[String]) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(hosts.len());
    for raw in hosts {
        let h = raw.trim().to_ascii_lowercase();
        if h.is_empty() {
            continue;
        }
        if h.len() > 253
            || h.contains("://")
            || h.contains('/')
            || h.chars().any(char::is_whitespace)
        {
            return Err(format!("invalid egress_allow hostname {raw:?}"));
        }
        let check = h.strip_prefix("*.").unwrap_or(&h);
        if check.is_empty()
            || check.starts_with('.')
            || check.ends_with('.')
            || check.contains('*')
            || !check
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        {
            return Err(format!("invalid egress_allow hostname {raw:?}"));
        }
        if seen.insert(h.clone()) {
            out.push(h);
        }
    }
    Ok(out)
}

fn validate_relative_home_path(raw: &str) -> Result<String, String> {
    let p = raw.trim();
    if p.is_empty() || p.starts_with('/') || p.starts_with('~') || p.contains('\0') {
        return Err(format!(
            "generic file path {raw:?} must be relative to guest $HOME"
        ));
    }
    for comp in Path::new(p).components() {
        match comp {
            std::path::Component::Normal(_) => {}
            _ => {
                return Err(format!(
                    "generic file path {raw:?} must not contain '..' or root prefixes"
                ));
            }
        }
    }
    Ok(p.to_owned())
}

fn validate_env_var_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty()
        || !name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(format!("invalid env var name {raw:?}"));
    }
    Ok(name.to_owned())
}

/// Validates and normalizes `config` against `(kind, source, secret_id)`.
pub fn validate_and_normalize_config(
    kind: AuthProfileKind,
    source: AuthProfileSource,
    secret_id: Option<Uuid>,
    raw_config: &Value,
) -> Result<Value, String> {
    if source == AuthProfileSource::Vault && secret_id.is_none() {
        return Err("vault auth profiles require secret_id".into());
    }
    if source == AuthProfileSource::HostLocal && secret_id.is_some() {
        return Err("host_local auth profiles must not set secret_id".into());
    }

    match kind {
        AuthProfileKind::Aws => {
            let mut cfg: AwsProfileConfig = serde_json::from_value(raw_config.clone())
                .map_err(|e| format!("invalid aws config: {e}"))?;
            cfg.profile_name = cfg
                .profile_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.region = cfg
                .region
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.role_arn = cfg
                .role_arn
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.external_id = cfg
                .external_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.config_file = cfg
                .config_file
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            if source == AuthProfileSource::HostLocal && cfg.profile_name.is_none() {
                return Err("host_local aws profile requires config.profile_name".into());
            }
            if let Some(dur) = cfg.session_duration_secs
                && !(900..=43_200).contains(&dur)
            {
                return Err("aws session_duration_secs must be between 900 and 43200".into());
            }
            serde_json::to_value(cfg).map_err(|e| format!("serialize aws config: {e}"))
        }
        AuthProfileKind::Gcp => {
            let mut cfg: GcpProfileConfig = serde_json::from_value(raw_config.clone())
                .map_err(|e| format!("invalid gcp config: {e}"))?;
            cfg.config_name = cfg
                .config_name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.project = cfg
                .project
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.impersonate_service_account = cfg
                .impersonate_service_account
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.config_dir = cfg
                .config_dir
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            if source == AuthProfileSource::HostLocal && cfg.config_name.is_none() {
                cfg.config_name = Some("default".into());
            }
            serde_json::to_value(cfg).map_err(|e| format!("serialize gcp config: {e}"))
        }
        AuthProfileKind::K8s => {
            let mut cfg: K8sProfileConfig = serde_json::from_value(raw_config.clone())
                .map_err(|e| format!("invalid k8s config: {e}"))?;
            let mut seen = HashSet::new();
            let mut contexts = Vec::new();
            for ctx in cfg.allowed_contexts {
                let c = ctx.trim().to_owned();
                if !c.is_empty() && seen.insert(c.clone()) {
                    contexts.push(c);
                }
            }
            if contexts.is_empty() {
                return Err(
                    "k8s profile requires at least one entry in config.allowed_contexts".into(),
                );
            }
            cfg.allowed_contexts = contexts;
            cfg.default_namespace = cfg
                .default_namespace
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            cfg.kubeconfig_path = cfg
                .kubeconfig_path
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            serde_json::to_value(cfg).map_err(|e| format!("serialize k8s config: {e}"))
        }
        AuthProfileKind::Generic => {
            if source != AuthProfileSource::Vault {
                return Err("generic auth profiles must use source = 'vault'".into());
            }
            let mut cfg: GenericProfileConfig = serde_json::from_value(raw_config.clone())
                .map_err(|e| format!("invalid generic config: {e}"))?;
            for f in &mut cfg.files {
                f.path = validate_relative_home_path(&f.path)?;
                if let Some(m) = f.mode
                    && (m & !0o777 != 0 || m & 0o077 != 0)
                {
                    return Err(format!(
                        "generic file mode {m:#o} must not grant group or world permissions"
                    ));
                }
            }
            let mut env_vars = Vec::with_capacity(cfg.env_vars.len());
            let mut seen = HashSet::new();
            for v in cfg.env_vars {
                let norm = validate_env_var_name(&v)?;
                if seen.insert(norm.clone()) {
                    env_vars.push(norm);
                }
            }
            cfg.env_vars = env_vars;
            if cfg.files.is_empty() && cfg.env_vars.is_empty() {
                return Err(
                    "generic profile requires at least one entry in config.files or config.env_vars"
                        .into(),
                );
            }
            serde_json::to_value(cfg).map_err(|e| format!("serialize generic config: {e}"))
        }
    }
}

/// Host filesystem paths scanned by [`discover_host_auth_profiles`].
#[derive(Debug, Clone)]
pub struct DiscoveryOptions {
    pub home_dir: PathBuf,
    pub aws_config_file: Option<PathBuf>,
    pub aws_credentials_file: Option<PathBuf>,
    pub gcloud_config_dir: Option<PathBuf>,
    pub kubeconfig_env: Option<String>,
}

impl DiscoveryOptions {
    pub fn from_env() -> Self {
        let home_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        let aws_config_file = std::env::var_os("AWS_CONFIG_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let aws_credentials_file = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let gcloud_config_dir = std::env::var_os("CLOUDSDK_CONFIG")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let kubeconfig_env = std::env::var("KUBECONFIG").ok().filter(|v| !v.is_empty());
        Self {
            home_dir,
            aws_config_file,
            aws_credentials_file,
            gcloud_config_dir,
            kubeconfig_env,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAuthProfile {
    pub suggested_name: String,
    pub display_name: String,
    pub kind: AuthProfileKind,
    pub auth_kind: String,
    pub discovered_from: String,
    pub config: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    #[serde(default)]
    pub has_adc: bool,
    #[serde(default)]
    pub requires_proxy: bool,
    #[serde(default)]
    pub already_registered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_profile_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryReport {
    pub candidates: Vec<DiscoveredAuthProfile>,
    pub stale_profile_ids: Vec<Uuid>,
}

/// Scans local host CLI config files in strictly read-only metadata mode and
/// reconciles candidates against `existing` workspace profiles.
pub fn discover_host_auth_profiles(
    opts: &DiscoveryOptions,
    existing: &[AuthProfile],
) -> DiscoveryReport {
    let mut candidates = Vec::new();
    discover_aws(opts, &mut candidates);
    discover_gcp(opts, &mut candidates);
    discover_k8s(opts, &mut candidates);

    let mut matched_existing = HashSet::new();
    for cand in &mut candidates {
        if let Some(ex) = existing.iter().find(|p| profile_matches_candidate(p, cand)) {
            cand.already_registered = true;
            cand.registered_profile_id = Some(ex.id);
            matched_existing.insert(ex.id);
        }
    }

    let stale_profile_ids = existing
        .iter()
        .filter(|p| p.source == AuthProfileSource::HostLocal.as_str())
        .filter(|p| !matched_existing.contains(&p.id))
        .filter(|p| matches!(p.kind.as_str(), "aws" | "gcp" | "k8s"))
        .map(|p| p.id)
        .collect();

    DiscoveryReport {
        candidates,
        stale_profile_ids,
    }
}

fn profile_matches_candidate(existing: &AuthProfile, cand: &DiscoveredAuthProfile) -> bool {
    if existing.source != AuthProfileSource::HostLocal.as_str()
        || existing.kind != cand.kind.as_str()
    {
        return false;
    }
    match cand.kind {
        AuthProfileKind::Aws => {
            existing.config.get("profile_name").and_then(Value::as_str)
                == cand.config.get("profile_name").and_then(Value::as_str)
        }
        AuthProfileKind::Gcp => {
            existing.config.get("config_name").and_then(Value::as_str)
                == cand.config.get("config_name").and_then(Value::as_str)
        }
        AuthProfileKind::K8s => {
            let Some(cand_ctx) = cand
                .config
                .get("allowed_contexts")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
            else {
                return false;
            };
            existing
                .config
                .get("allowed_contexts")
                .and_then(Value::as_array)
                .is_some_and(|ctxs| ctxs.iter().any(|c| c.as_str() == Some(cand_ctx)))
        }
        AuthProfileKind::Generic => false,
    }
}

fn slugify(prefix: &str, raw: &str) -> String {
    let mut tail = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '_' | '.') {
            tail.push(lower);
            prev_dash = false;
        } else if !prev_dash && !tail.is_empty() {
            tail.push('-');
            prev_dash = true;
        }
    }
    let tail = tail.trim_matches(|c| c == '-' || c == '.');
    let tail = if tail.is_empty() { "default" } else { tail };
    let mut full = format!("{prefix}:{tail}");
    if full.len() > 64 {
        full.truncate(64);
    }
    full
}

fn display_path(path: &Path, home_dir: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(home_dir) {
        format!("host:~/{}", rel.display())
    } else {
        format!("host:{}", path.display())
    }
}

fn parse_ini_sections(raw: &str, read_values: bool) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let name = trimmed[1..trimmed.len() - 1].trim().to_owned();
            if !name.is_empty() {
                sections.entry(name.clone()).or_default();
                current = Some(name);
            }
            continue;
        }
        if !read_values {
            continue;
        }
        if let Some(sec) = &current
            && let Some((k, v)) = trimmed.split_once('=')
        {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if !key.is_empty() {
                sections.entry(sec.clone()).or_default().insert(key, val);
            }
        }
    }
    sections
}

fn discover_aws(opts: &DiscoveryOptions, out: &mut Vec<DiscoveredAuthProfile>) {
    let config_path = opts
        .aws_config_file
        .clone()
        .unwrap_or_else(|| opts.home_dir.join(".aws/config"));
    let creds_path = opts
        .aws_credentials_file
        .clone()
        .unwrap_or_else(|| opts.home_dir.join(".aws/credentials"));

    let mut seen_profiles = HashSet::new();

    if let Ok(raw) = fs::read_to_string(&config_path) {
        let sections = parse_ini_sections(&raw, true);
        let from = display_path(&config_path, &opts.home_dir);
        for (sec_name, kv) in sections {
            let profile_name = if sec_name == "default" {
                "default".to_owned()
            } else if let Some(rest) = sec_name.strip_prefix("profile ") {
                rest.trim().to_owned()
            } else {
                // Skip `[sso-session ...]` / `[services ...]` helper stanzas.
                continue;
            };
            if profile_name.is_empty() || !seen_profiles.insert(profile_name.clone()) {
                continue;
            }
            let auth_kind = if kv.contains_key("sso_session") || kv.contains_key("sso_start_url") {
                "sso"
            } else if kv.contains_key("role_arn") {
                "role_arn"
            } else if kv.contains_key("credential_process") {
                "credential_process"
            } else {
                "static"
            };
            let region = kv.get("region").cloned();
            let account = kv.get("sso_account_id").cloned();
            let role_arn = kv.get("role_arn").cloned();
            let cfg = AwsProfileConfig {
                profile_name: Some(profile_name.clone()),
                region: region.clone(),
                role_arn,
                config_file: opts
                    .aws_config_file
                    .as_ref()
                    .map(|p| p.display().to_string()),
                ..Default::default()
            };
            out.push(DiscoveredAuthProfile {
                suggested_name: slugify("aws", &profile_name),
                display_name: format!("AWS · {profile_name}"),
                kind: AuthProfileKind::Aws,
                auth_kind: auth_kind.into(),
                discovered_from: from.clone(),
                config: serde_json::to_value(cfg).unwrap_or_default(),
                region,
                account,
                project: None,
                server_url: None,
                has_adc: false,
                requires_proxy: false,
                already_registered: false,
                registered_profile_id: None,
            });
        }
    }

    // Section headers only — never read key/secret values from ~/.aws/credentials.
    if let Ok(raw) = fs::read_to_string(&creds_path) {
        let sections = parse_ini_sections(&raw, false);
        let from = display_path(&creds_path, &opts.home_dir);
        for profile_name in sections.into_keys() {
            if profile_name.is_empty() || !seen_profiles.insert(profile_name.clone()) {
                continue;
            }
            let cfg = AwsProfileConfig {
                profile_name: Some(profile_name.clone()),
                ..Default::default()
            };
            out.push(DiscoveredAuthProfile {
                suggested_name: slugify("aws", &profile_name),
                display_name: format!("AWS · {profile_name}"),
                kind: AuthProfileKind::Aws,
                auth_kind: "static".into(),
                discovered_from: from.clone(),
                config: serde_json::to_value(cfg).unwrap_or_default(),
                region: None,
                account: None,
                project: None,
                server_url: None,
                has_adc: false,
                requires_proxy: false,
                already_registered: false,
                registered_profile_id: None,
            });
        }
    }
}

fn discover_gcp(opts: &DiscoveryOptions, out: &mut Vec<DiscoveredAuthProfile>) {
    let gcloud_dir = opts
        .gcloud_config_dir
        .clone()
        .unwrap_or_else(|| opts.home_dir.join(".config/gcloud"));
    let configs_dir = gcloud_dir.join("configurations");
    let has_adc = gcloud_dir
        .join("application_default_credentials.json")
        .is_file();

    let Ok(entries) = fs::read_dir(&configs_dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("config_"))
        })
        .collect();
    files.sort();

    for path in files {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let config_name = fname.trim_start_matches("config_").to_owned();
        if config_name.is_empty() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let sections = parse_ini_sections(&raw, true);
        let core = sections.get("core");
        let account = core.and_then(|s| s.get("account")).cloned();
        let project = core.and_then(|s| s.get("project")).cloned();
        let cfg = GcpProfileConfig {
            config_name: Some(config_name.clone()),
            project: project.clone(),
            config_dir: opts
                .gcloud_config_dir
                .as_ref()
                .map(|p| p.display().to_string()),
            ..Default::default()
        };
        out.push(DiscoveredAuthProfile {
            suggested_name: slugify("gcp", &config_name),
            display_name: match &project {
                Some(proj) => format!("GCP · {config_name} ({proj})"),
                None => format!("GCP · {config_name}"),
            },
            kind: AuthProfileKind::Gcp,
            auth_kind: if has_adc { "adc" } else { "gcloud" }.into(),
            discovered_from: display_path(&path, &opts.home_dir),
            config: serde_json::to_value(cfg).unwrap_or_default(),
            region: None,
            account,
            project,
            server_url: None,
            has_adc,
            requires_proxy: false,
            already_registered: false,
            registered_profile_id: None,
        });
    }
}

fn discover_k8s(opts: &DiscoveryOptions, out: &mut Vec<DiscoveredAuthProfile>) {
    let paths: Vec<PathBuf> = match &opts.kubeconfig_env {
        Some(raw) => raw
            .split(':')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect(),
        None => vec![opts.home_dir.join(".kube/config")],
    };

    let mut seen_contexts = HashSet::new();
    for path in paths {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&raw) else {
            continue;
        };
        let from = display_path(&path, &opts.home_dir);

        let mut cluster_servers: BTreeMap<String, String> = BTreeMap::new();
        if let Some(clusters) = doc.get("clusters").and_then(|v| v.as_sequence()) {
            for entry in clusters {
                if let (Some(name), Some(server)) = (
                    entry.get("name").and_then(|v| v.as_str()),
                    entry
                        .get("cluster")
                        .and_then(|c| c.get("server"))
                        .and_then(|v| v.as_str()),
                ) {
                    cluster_servers.insert(name.to_owned(), server.to_owned());
                }
            }
        }

        let mut user_auth_kinds: BTreeMap<String, &'static str> = BTreeMap::new();
        if let Some(users) = doc.get("users").and_then(|v| v.as_sequence()) {
            for entry in users {
                let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let user = entry.get("user");
                let kind = if user.and_then(|u| u.get("exec")).is_some() {
                    "exec"
                } else if user
                    .and_then(|u| u.get("auth-provider"))
                    .and_then(|p| p.get("name"))
                    .and_then(|n| n.as_str())
                    == Some("oidc")
                {
                    "oidc"
                } else if user
                    .and_then(|u| {
                        u.get("client-certificate-data")
                            .or_else(|| u.get("client-certificate"))
                            .or_else(|| u.get("client-key-data"))
                            .or_else(|| u.get("client-key"))
                    })
                    .is_some()
                {
                    "client_cert"
                } else if user
                    .and_then(|u| u.get("token").or_else(|| u.get("tokenFile")))
                    .is_some()
                {
                    "token"
                } else {
                    "unknown"
                };
                user_auth_kinds.insert(name.to_owned(), kind);
            }
        }

        let Some(contexts) = doc.get("contexts").and_then(|v| v.as_sequence()) else {
            continue;
        };
        for entry in contexts {
            let Some(ctx_name) = entry.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if ctx_name.is_empty() || !seen_contexts.insert(ctx_name.to_owned()) {
                continue;
            }
            let ctx = entry.get("context");
            let cluster_name = ctx.and_then(|c| c.get("cluster")).and_then(|v| v.as_str());
            let user_name = ctx.and_then(|c| c.get("user")).and_then(|v| v.as_str());
            let default_namespace = ctx
                .and_then(|c| c.get("namespace"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let server_url = cluster_name.and_then(|n| cluster_servers.get(n)).cloned();
            let auth_kind = user_name
                .and_then(|n| user_auth_kinds.get(n).copied())
                .unwrap_or("unknown");
            let requires_proxy = auth_kind == "client_cert"
                || server_url.as_deref().is_some_and(server_url_is_private);

            let cfg = K8sProfileConfig {
                allowed_contexts: vec![ctx_name.to_owned()],
                default_namespace,
                kubeconfig_path: opts
                    .kubeconfig_env
                    .as_ref()
                    .map(|_| path.display().to_string()),
                use_proxy: requires_proxy.then_some(true),
                allow_exec: Some(false),
            };
            out.push(DiscoveredAuthProfile {
                suggested_name: slugify("k8s", ctx_name),
                display_name: format!("Kubernetes · {ctx_name}"),
                kind: AuthProfileKind::K8s,
                auth_kind: auth_kind.into(),
                discovered_from: from.clone(),
                config: serde_json::to_value(cfg).unwrap_or_default(),
                region: None,
                account: None,
                project: None,
                server_url,
                has_adc: false,
                requires_proxy,
                already_registered: false,
                registered_profile_id: None,
            });
        }
    }
}

/// Returns true when a Kubernetes API server URL targets a loopback, RFC1918,
/// link-local, Tailnet (`100.64.0.0/10` / `.ts.net`), or `.local`/`.internal`
/// address that requires Phase 2's host K8s proxy to reach from a microVM.
pub fn server_url_is_private(server_url: &str) -> bool {
    let Ok(url) = Url::parse(server_url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".ts.net")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
    {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                let [a, b, ..] = v4.octets();
                v4.is_private()
                    || v4.is_loopback()
                    || v4.is_link_local()
                    || (a == 100 && (64..=127).contains(&b))
            }
            IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
        };
    }
    false
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use serde_json::json;

    use super::*;

    #[test]
    fn validates_profile_names_and_egress_hosts() {
        assert_eq!(validate_profile_name("aws:staging").unwrap(), "aws:staging");
        assert_eq!(
            validate_profile_name("k8s:homelab_01.prod").unwrap(),
            "k8s:homelab_01.prod"
        );
        assert!(validate_profile_name("").is_err());
        assert!(validate_profile_name("AWS:Prod").is_err());
        assert!(validate_profile_name("../escape").is_err());
        assert!(validate_profile_name("aws:bad..name").is_err());
        assert!(validate_profile_name("aws staging").is_err());

        assert_eq!(
            validate_egress_allow(&[
                "*.AmazonAWS.com".into(),
                "eks.us-west-2.amazonaws.com".into(),
                "*.amazonaws.com".into(),
            ])
            .unwrap(),
            vec!["*.amazonaws.com", "eks.us-west-2.amazonaws.com"]
        );
        assert!(validate_egress_allow(&["https://example.com".into()]).is_err());
        assert!(validate_egress_allow(&["*.*.example.com".into()]).is_err());
    }

    #[test]
    fn aws_read_only_policy_defaults_on_for_role_arn_and_off_otherwise() {
        let with_role = AwsProfileConfig {
            profile_name: Some("prod".into()),
            role_arn: Some("arn:aws:iam::123456789012:role/Admin".into()),
            ..Default::default()
        };
        assert!(with_role.should_attach_read_only_session_policy(AuthAccessMode::ReadOnly));
        assert!(!with_role.should_attach_read_only_session_policy(AuthAccessMode::ReadWrite));

        let with_role_disabled = AwsProfileConfig {
            enforce_read_only_policy: Some(false),
            ..with_role
        };
        assert!(
            !with_role_disabled.should_attach_read_only_session_policy(AuthAccessMode::ReadOnly)
        );

        let sso_only = AwsProfileConfig {
            profile_name: Some("sso-ro".into()),
            ..Default::default()
        };
        assert!(!sso_only.should_attach_read_only_session_policy(AuthAccessMode::ReadOnly));
    }

    #[test]
    fn validates_configs_per_kind_and_source() {
        assert!(
            validate_and_normalize_config(
                AuthProfileKind::Aws,
                AuthProfileSource::HostLocal,
                None,
                &json!({}),
            )
            .is_err()
        );
        assert!(
            validate_and_normalize_config(
                AuthProfileKind::Aws,
                AuthProfileSource::Vault,
                None,
                &json!({"region": "us-west-2"}),
            )
            .is_err()
        );
        assert!(
            validate_and_normalize_config(
                AuthProfileKind::Generic,
                AuthProfileSource::HostLocal,
                None,
                &json!({"files": [{"path": ".npmrc"}]}),
            )
            .is_err()
        );
        assert!(
            validate_and_normalize_config(
                AuthProfileKind::Generic,
                AuthProfileSource::Vault,
                Some(Uuid::new_v4()),
                &json!({"files": [{"path": "../etc/passwd"}]}),
            )
            .is_err()
        );
        assert!(
            validate_and_normalize_config(
                AuthProfileKind::Generic,
                AuthProfileSource::Vault,
                Some(Uuid::new_v4()),
                &json!({"files": [{"path": ".npmrc", "mode": 0o644}]}),
            )
            .is_err()
        );
        let ok = validate_and_normalize_config(
            AuthProfileKind::Generic,
            AuthProfileSource::Vault,
            Some(Uuid::new_v4()),
            &json!({"files": [{"path": ".terraform.d/credentials.tfrc.json", "mode": 0o600}], "env_vars": ["VAULT_TOKEN"]}),
        )
        .unwrap();
        assert_eq!(ok["env_vars"], json!(["VAULT_TOKEN"]));
    }

    #[test]
    fn host_discovery_extracts_metadata_without_leaking_secrets_and_tracks_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        fs::create_dir_all(home.join(".aws")).unwrap();
        fs::write(
            home.join(".aws/config"),
            r#"
[default]
region = us-west-2
sso_session = corp
sso_account_id = 111122223333

[profile staging]
region = us-east-1
role_arn = arn:aws:iam::444455556666:role/ReadOnly

[sso-session corp]
sso_start_url = https://corp.awsapps.com/start
"#,
        )
        .unwrap();
        fs::write(
            home.join(".aws/credentials"),
            r#"
[legacy-static]
aws_access_key_id = AKIAEXAMPLEKEYSHOULDNOTAPPEAR
aws_secret_access_key = SUPERSECRETVALUE123456
"#,
        )
        .unwrap();

        fs::create_dir_all(home.join(".config/gcloud/configurations")).unwrap();
        fs::write(
            home.join(".config/gcloud/application_default_credentials.json"),
            r#"{"refresh_token":"GCLOUD_SECRET_REFRESH_TOKEN"}"#,
        )
        .unwrap();
        fs::write(
            home.join(".config/gcloud/configurations/config_personal"),
            "[core]\naccount = liam@example.com\nproject = vesper-dev\n",
        )
        .unwrap();

        fs::create_dir_all(home.join(".kube")).unwrap();
        fs::write(
            home.join(".kube/config"),
            r#"
apiVersion: v1
kind: Config
clusters:
  - name: homelab
    cluster:
      server: https://100.88.10.2:6443
  - name: eks-prod
    cluster:
      server: https://abc123.gr7.us-west-2.eks.amazonaws.com
users:
  - name: homelab-admin
    user:
      client-certificate-data: SECRET_CERT_DATA
      client-key-data: SECRET_KEY_DATA
  - name: eks-user
    user:
      exec:
        apiVersion: client.authentication.k8s.io/v1beta1
        command: aws
contexts:
  - name: homelab
    context:
      cluster: homelab
      user: homelab-admin
      namespace: default
  - name: eks-prod
    context:
      cluster: eks-prod
      user: eks-user
"#,
        )
        .unwrap();

        let existing_aws = AuthProfile {
            id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            name: "aws:default".into(),
            display_name: "AWS · default".into(),
            kind: "aws".into(),
            source: "host_local".into(),
            access_mode: "read_only".into(),
            config: json!({"profile_name": "default"}),
            secret_id: None,
            egress_allow: vec![],
            discovered_from: Some("host:~/.aws/config".into()),
            created_by_user_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let stale_aws = AuthProfile {
            id: Uuid::new_v4(),
            name: "aws:deleted".into(),
            config: json!({"profile_name": "no-longer-on-host"}),
            ..existing_aws.clone()
        };

        let opts = DiscoveryOptions {
            home_dir: home.to_path_buf(),
            aws_config_file: None,
            aws_credentials_file: None,
            gcloud_config_dir: None,
            kubeconfig_env: None,
        };

        let report = discover_host_auth_profiles(&opts, &[existing_aws.clone(), stale_aws.clone()]);
        let serialized = serde_json::to_string(&report).unwrap();
        assert!(!serialized.contains("AKIAEXAMPLEKEYSHOULDNOTAPPEAR"));
        assert!(!serialized.contains("SUPERSECRETVALUE123456"));
        assert!(!serialized.contains("GCLOUD_SECRET_REFRESH_TOKEN"));
        assert!(!serialized.contains("SECRET_CERT_DATA"));
        assert!(!serialized.contains("SECRET_KEY_DATA"));

        assert_eq!(report.stale_profile_ids, vec![stale_aws.id]);
        assert_eq!(report.candidates.len(), 6);

        let aws_def = report
            .candidates
            .iter()
            .find(|c| c.suggested_name == "aws:default")
            .unwrap();
        assert_eq!(aws_def.auth_kind, "sso");
        assert!(aws_def.already_registered);
        assert_eq!(aws_def.registered_profile_id, Some(existing_aws.id));

        let aws_legacy = report
            .candidates
            .iter()
            .find(|c| c.suggested_name == "aws:legacy-static")
            .unwrap();
        assert_eq!(aws_legacy.auth_kind, "static");

        let gcp = report
            .candidates
            .iter()
            .find(|c| c.suggested_name == "gcp:personal")
            .unwrap();
        assert!(gcp.has_adc);
        assert_eq!(gcp.project.as_deref(), Some("vesper-dev"));

        let k8s_homelab = report
            .candidates
            .iter()
            .find(|c| c.suggested_name == "k8s:homelab")
            .unwrap();
        assert_eq!(k8s_homelab.auth_kind, "client_cert");
        assert!(k8s_homelab.requires_proxy);

        let k8s_eks = report
            .candidates
            .iter()
            .find(|c| c.suggested_name == "k8s:eks-prod")
            .unwrap();
        assert_eq!(k8s_eks.auth_kind, "exec");
        assert!(!k8s_eks.requires_proxy);
    }
}
