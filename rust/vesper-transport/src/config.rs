//! Profile configuration (`~/.config/vesper-tui/config.toml`) supporting both
//! local and Tailscale Vesper servers with bearer, cookie, or loopback no-auth modes.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;
use vesper_client_api::client::ApiAuthMethod;
use vesper_client_store::profiles::{
    CrEndpointCandidate, CrProfileAuthMode, CrProfileKind, CrServerProfile, candidate_endpoints_ref,
};

use crate::error::{Result, TransportError};

/// Authentication method stored in a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuthConfig {
    Bearer {
        token: String,
    },
    Cookie {
        #[serde(default = "default_cookie_name")]
        cookie_name: String,
        token: String,
    },
    NoAuth,
}

fn default_cookie_name() -> String {
    "vesper_session".to_string()
}

impl AuthConfig {
    pub fn to_api_auth(&self) -> Option<ApiAuthMethod> {
        match self {
            AuthConfig::Bearer { token } => Some(ApiAuthMethod::Bearer {
                token: token.clone(),
            }),
            AuthConfig::Cookie { cookie_name, token } => Some(ApiAuthMethod::Cookie {
                cookie_name: cookie_name.clone(),
                token: token.clone(),
            }),
            AuthConfig::NoAuth => None,
        }
    }
}

/// A named Vesper server connection profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub url: String,
    pub auth: AuthConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tailscale_hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonjour_service: Option<String>,
    #[serde(default)]
    pub contribute_local_runner: bool,
    #[serde(default = "default_true")]
    pub runner_ac_only: bool,
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            url: String::new(),
            auth: AuthConfig::NoAuth,
            tls_pin: None,
            device_id: None,
            device_name: None,
            lan_hosts: Vec::new(),
            tailscale_hosts: Vec::new(),
            port: 0,
            bonjour_service: None,
            contribute_local_runner: false,
            runner_ac_only: true,
        }
    }
}

impl Profile {
    /// Validates the profile URL and enforces that `NoAuth` is only used on loopback hosts.
    pub fn validate(&self) -> Result<()> {
        let parsed = Url::parse(&self.url)?;
        if matches!(self.auth, AuthConfig::NoAuth) && !is_loopback_url(&parsed) {
            return Err(TransportError::NonLoopbackNoAuth {
                url: self.url.clone(),
            });
        }
        Ok(())
    }

    /// Converts this transport profile into a portable [`CrServerProfile`].
    pub fn to_server_profile(&self, id: &str) -> CrServerProfile {
        let auth_mode = match self.auth {
            AuthConfig::Bearer { .. } => CrProfileAuthMode::Bearer,
            AuthConfig::Cookie { .. } => CrProfileAuthMode::Cookie,
            AuthConfig::NoAuth => CrProfileAuthMode::NoAuth,
        };
        let has_failover_hosts = !self.lan_hosts.is_empty() || !self.tailscale_hosts.is_empty();
        let kind = if self.tls_pin.is_some() && has_failover_hosts {
            CrProfileKind::PairedCompanion
        } else if !has_failover_hosts
            && Url::parse(&self.url)
                .ok()
                .is_some_and(|u| is_loopback_url(&u))
        {
            CrProfileKind::EmbeddedMac
        } else {
            CrProfileKind::RemoteServer
        };
        CrServerProfile {
            id: id.to_string(),
            name: id.to_string(),
            kind,
            auth_mode,
            url: self.url.clone(),
            lan_hosts: self.lan_hosts.clone(),
            tailscale_hosts: self.tailscale_hosts.clone(),
            port: self.port,
            bonjour_service: self.bonjour_service.clone(),
            tls_pin_sha256: self.tls_pin.clone(),
            device_id: self.device_id.clone(),
            device_name: self.device_name.clone(),
            contribute_local_runner: self.contribute_local_runner,
            runner_ac_only: self.runner_ac_only,
            updated_at_ms: 0,
        }
    }

    /// Returns priority-ordered candidate endpoints (Bonjour LAN -> saved LAN -> primary URL -> Tailscale).
    pub fn candidate_endpoints(&self, bonjour_lan_hosts: &[String]) -> Vec<CrEndpointCandidate> {
        candidate_endpoints_ref(&self.to_server_profile("profile"), bonjour_lan_hosts)
    }
}

/// Top-level `config.toml` structure.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransportConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

impl TransportConfig {
    pub fn default_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("vesper-tui").join("config.toml");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("vesper-tui")
                .join("config.toml");
        }
        PathBuf::from("config.toml")
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let cfg: Self = toml::from_str(&raw)?;
        Ok(cfg)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        fs::write(path, content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn upsert_profile(&mut self, name: impl Into<String>, profile: Profile, set_default: bool) {
        let name = name.into();
        if set_default || self.default_profile.is_none() {
            self.default_profile = Some(name.clone());
        }
        self.profiles.insert(name, profile);
    }

    pub fn resolve_profile<'a>(
        &'a self,
        requested: Option<&'a str>,
    ) -> Result<(&'a str, &'a Profile)> {
        let name = requested
            .or(self.default_profile.as_deref())
            .ok_or_else(|| TransportError::ProfileNotFound {
                name: "<default>".to_string(),
            })?;
        let profile = self
            .profiles
            .get(name)
            .ok_or_else(|| TransportError::ProfileNotFound {
                name: name.to_string(),
            })?;
        profile.validate()?;
        Ok((name, profile))
    }
}

pub fn is_loopback_url(url: &Url) -> bool {
    match url.host_str() {
        Some(host) => {
            host.eq_ignore_ascii_case("localhost")
                || host == "127.0.0.1"
                || host == "::1"
                || host == "[::1]"
        }
        None => false,
    }
}
