//! Unified Server Profiles & multi-endpoint candidate resolution shared across
//! macOS (`Vesper.app`), iOS (`VesperCompanion`), `vesper-tui`, and future
//! Linux GUI shells (Plane 3 §3.1).
//!
//! Stores non-secret profile metadata in SQLite (`profiles.sqlite`, WAL mode,
//! `0600` permissions). Secrets (bearer tokens, session cookies) stay in OS
//! Keychain or `0600` CLI config and are injected at connection time.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Error returned by [`CrProfileStore`] and profile validation helpers.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CrProfileError {
    InvalidUrl(String),
    NonLoopbackNoAuth(String),
    NotFound(String),
    Sqlite(String),
    Io(String),
}

impl std::fmt::Display for CrProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid profile URL: {msg}"),
            Self::NonLoopbackNoAuth(url) => {
                write!(f, "no-auth profile requires a loopback URL, got {url}")
            }
            Self::NotFound(id) => write!(f, "server profile not found: {id}"),
            Self::Sqlite(msg) => write!(f, "profile store sqlite error: {msg}"),
            Self::Io(msg) => write!(f, "profile store I/O error: {msg}"),
        }
    }
}

impl std::error::Error for CrProfileError {}

impl From<rusqlite::Error> for CrProfileError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err.to_string())
    }
}

impl From<std::io::Error> for CrProfileError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// Deployment topology represented by a [`CrServerProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum CrProfileKind {
    /// Embedded `vesper app` running on `127.0.0.1` ("This Mac").
    EmbeddedMac,
    /// Standalone remote `vesper serve` reachable over HTTPS / Tailscale.
    RemoteServer,
    /// Paired desktop Mac reachable over pinned-TLS LAN / Bonjour / Tailscale.
    PairedCompanion,
}

impl CrProfileKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::EmbeddedMac => "embedded_mac",
            Self::RemoteServer => "remote_server",
            Self::PairedCompanion => "paired_companion",
        }
    }

    fn from_str(raw: &str) -> Self {
        match raw {
            "embedded_mac" => Self::EmbeddedMac,
            "paired_companion" => Self::PairedCompanion,
            _ => Self::RemoteServer,
        }
    }
}

/// Authentication mode expected by a server profile (secrets stored outside SQLite).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum CrProfileAuthMode {
    /// Loopback-only development / no-signin mode.
    NoAuth,
    /// Browser / desktop session cookie (`vesper_session`).
    Cookie,
    /// Paired device or API bearer token (`Authorization: Bearer …`).
    Bearer,
}

impl CrProfileAuthMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::NoAuth => "no_auth",
            Self::Cookie => "cookie",
            Self::Bearer => "bearer",
        }
    }

    fn from_str(raw: &str) -> Self {
        match raw {
            "no_auth" => Self::NoAuth,
            "cookie" => Self::Cookie,
            _ => Self::Bearer,
        }
    }
}

/// Transport route classification for a resolved endpoint candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum CrTransportKind {
    Local,
    Remote,
    Lan,
    Tailscale,
}

/// Persisted server profile metadata (zero secrets; tokens stay in OS Keychain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct CrServerProfile {
    pub id: String,
    pub name: String,
    pub kind: CrProfileKind,
    pub auth_mode: CrProfileAuthMode,
    /// Primary base URL (e.g. `http://127.0.0.1:8000` or `https://vesper.tailnet.ts.net`).
    /// May be empty for `PairedCompanion` profiles that resolve purely from `lan_hosts`/`tailscale_hosts`.
    pub url: String,
    pub lan_hosts: Vec<String>,
    pub tailscale_hosts: Vec<String>,
    pub port: u16,
    pub bonjour_service: Option<String>,
    pub tls_pin_sha256: Option<String>,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    /// When connected to a `RemoteServer` on macOS, optionally supervise a local `vesper runner`.
    pub contribute_local_runner: bool,
    /// Default power policy when contributing a local runner: run only on AC power.
    pub runner_ac_only: bool,
    pub updated_at_ms: i64,
}

/// One candidate base URL to probe during connection or LAN ↔ Tailscale failover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct CrEndpointCandidate {
    pub url: String,
    pub transport: CrTransportKind,
}

/// Checks whether a URL string targets a loopback host (`localhost`, `127.0.0.1`, `::1`).
#[uniffi::export]
pub fn cr_is_loopback_url(raw_url: String) -> bool {
    is_loopback_url_ref(&raw_url)
}

pub(crate) fn is_loopback_url_ref(raw_url: &str) -> bool {
    let Some(host) = extract_url_host(raw_url) else {
        return false;
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn extract_url_host(raw_url: &str) -> Option<&str> {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().filter(|h| !h.is_empty())
    } else {
        host_port.split(':').next().filter(|h| !h.is_empty())
    }
}

/// Validates a [`CrServerProfile`] before persistence or connection.
#[uniffi::export]
pub fn cr_validate_profile(profile: CrServerProfile) -> Result<(), CrProfileError> {
    validate_profile_ref(&profile)
}

pub(crate) fn validate_profile_ref(profile: &CrServerProfile) -> Result<(), CrProfileError> {
    if profile.id.trim().is_empty() {
        return Err(CrProfileError::InvalidUrl(
            "profile id must not be empty".to_string(),
        ));
    }
    let trimmed_url = profile.url.trim();
    let has_hosts = !profile.lan_hosts.is_empty() || !profile.tailscale_hosts.is_empty();
    if trimmed_url.is_empty() {
        if profile.kind != CrProfileKind::PairedCompanion || !has_hosts || profile.port == 0 {
            return Err(CrProfileError::InvalidUrl(
                "profile must specify a valid http(s) URL or companion host/port".to_string(),
            ));
        }
    } else if extract_url_host(trimmed_url).is_none() {
        return Err(CrProfileError::InvalidUrl(trimmed_url.to_string()));
    }

    if profile.auth_mode == CrProfileAuthMode::NoAuth {
        if trimmed_url.is_empty() || !is_loopback_url_ref(trimmed_url) {
            return Err(CrProfileError::NonLoopbackNoAuth(trimmed_url.to_string()));
        }
        if !profile.tailscale_hosts.is_empty() {
            return Err(CrProfileError::NonLoopbackNoAuth(
                "tailscale hosts cannot use no_auth".to_string(),
            ));
        }
    }
    Ok(())
}

/// Builds the default embedded-Mac profile (`This Mac` on loopback).
#[uniffi::export]
pub fn cr_profile_embedded_default(base_url: String) -> CrServerProfile {
    CrServerProfile {
        id: "embedded-local".to_string(),
        name: "This Mac".to_string(),
        kind: CrProfileKind::EmbeddedMac,
        auth_mode: CrProfileAuthMode::Cookie,
        url: base_url,
        lan_hosts: Vec::new(),
        tailscale_hosts: Vec::new(),
        port: 0,
        bonjour_service: None,
        tls_pin_sha256: None,
        device_id: None,
        device_name: None,
        contribute_local_runner: false,
        runner_ac_only: true,
        updated_at_ms: 0,
    }
}

/// Builds a remote standalone server profile (`vesper serve` over HTTPS / Tailscale).
#[uniffi::export]
pub fn cr_profile_remote(
    id: String,
    name: String,
    url: String,
    auth_mode: CrProfileAuthMode,
    contribute_local_runner: bool,
    runner_ac_only: bool,
) -> CrServerProfile {
    CrServerProfile {
        id,
        name,
        kind: CrProfileKind::RemoteServer,
        auth_mode,
        url,
        lan_hosts: Vec::new(),
        tailscale_hosts: Vec::new(),
        port: 0,
        bonjour_service: None,
        tls_pin_sha256: None,
        device_id: None,
        device_name: None,
        contribute_local_runner,
        runner_ac_only,
        updated_at_ms: 0,
    }
}

/// Builds an authenticated remote standalone server profile (`vesper serve` over
/// HTTPS / Tailscale) paired with a revocable `vcd_` device token.
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn cr_profile_remote_authenticated(
    id: String,
    name: String,
    url: String,
    device_id: String,
    device_name: String,
    tailscale_hosts: Vec<String>,
    contribute_local_runner: bool,
    runner_ac_only: bool,
) -> CrServerProfile {
    CrServerProfile {
        id,
        name,
        kind: CrProfileKind::RemoteServer,
        auth_mode: CrProfileAuthMode::Bearer,
        url,
        lan_hosts: Vec::new(),
        tailscale_hosts,
        port: 0,
        bonjour_service: None,
        tls_pin_sha256: None,
        device_id: Some(device_id),
        device_name: Some(device_name),
        contribute_local_runner,
        runner_ac_only,
        updated_at_ms: 0,
    }
}

/// Builds a paired-companion server profile (pinned TLS + LAN/Bonjour/Tailscale failover).
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn cr_profile_paired_companion(
    device_id: String,
    device_name: String,
    host_name: String,
    port: u16,
    tls_pin_sha256: String,
    lan_hosts: Vec<String>,
    tailscale_hosts: Vec<String>,
    bonjour_service: Option<String>,
) -> CrServerProfile {
    CrServerProfile {
        id: format!("companion-{device_id}"),
        name: host_name,
        kind: CrProfileKind::PairedCompanion,
        auth_mode: CrProfileAuthMode::Bearer,
        url: String::new(),
        lan_hosts,
        tailscale_hosts,
        port,
        bonjour_service,
        tls_pin_sha256: Some(tls_pin_sha256),
        device_id: Some(device_id),
        device_name: Some(device_name),
        contribute_local_runner: false,
        runner_ac_only: true,
        updated_at_ms: 0,
    }
}

fn format_https_host_url(
    raw_host: &str,
    port: u16,
    allow_default_https_port: bool,
) -> Option<String> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return Some(trimmed.trim_end_matches('/').to_string());
    }
    if port == 0 {
        if !allow_default_https_port {
            return None;
        }
        let host = trimmed.trim_end_matches('/');
        if host.is_empty() {
            return None;
        }
        // Raw IPv6 literals contain two or more colons (unlike host:port).
        return if host.matches(':').count() > 1 && !host.starts_with('[') {
            Some(format!("https://[{host}]"))
        } else {
            Some(format!("https://{host}"))
        };
    }
    // Wrap raw IPv6 addresses in brackets.
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        Some(format!("https://[{trimmed}]:{port}"))
    } else {
        Some(format!("https://{trimmed}:{port}"))
    }
}

/// Computes the deduplicated, priority-ordered endpoint candidates for `profile`.
///
/// Priority order:
/// - `EmbeddedMac`: primary local URL.
/// - `PairedCompanion`: live Bonjour LAN hosts -> saved LAN hosts -> primary URL -> Tailscale hosts.
/// - `RemoteServer`: live Bonjour LAN hosts (if any) -> saved LAN hosts -> primary URL -> Tailscale hosts.
#[uniffi::export]
pub fn cr_candidate_endpoints_for_profile(
    profile: CrServerProfile,
    bonjour_lan_hosts: Vec<String>,
) -> Vec<CrEndpointCandidate> {
    candidate_endpoints_ref(&profile, &bonjour_lan_hosts)
}

pub fn candidate_endpoints_ref(
    profile: &CrServerProfile,
    bonjour_lan_hosts: &[String],
) -> Vec<CrEndpointCandidate> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<CrEndpointCandidate> = Vec::new();

    let mut push_unique = |url: String, transport: CrTransportKind| {
        let normalized = url.trim().trim_end_matches('/').to_string();
        if normalized.is_empty() {
            return;
        }
        let key = normalized.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(CrEndpointCandidate {
                url: normalized,
                transport,
            });
        }
    };

    match profile.kind {
        CrProfileKind::EmbeddedMac => {
            if !profile.url.trim().is_empty() {
                push_unique(profile.url.clone(), CrTransportKind::Local);
            }
        }
        CrProfileKind::PairedCompanion | CrProfileKind::RemoteServer => {
            let default_https = profile.kind == CrProfileKind::RemoteServer;
            for h in bonjour_lan_hosts {
                if let Some(url) = format_https_host_url(h, profile.port, default_https) {
                    push_unique(url, CrTransportKind::Lan);
                }
            }
            for h in &profile.lan_hosts {
                if let Some(url) = format_https_host_url(h, profile.port, default_https) {
                    push_unique(url, CrTransportKind::Lan);
                }
            }
            if !profile.url.trim().is_empty() {
                let transport = if is_loopback_url_ref(&profile.url) {
                    CrTransportKind::Local
                } else {
                    CrTransportKind::Remote
                };
                push_unique(profile.url.clone(), transport);
            }
            for h in &profile.tailscale_hosts {
                if let Some(url) = format_https_host_url(h, profile.port, default_https) {
                    push_unique(url, CrTransportKind::Tailscale);
                }
            }
        }
    }

    out
}

/// Durable SQLite store for [`CrServerProfile`] records and the active profile ID.
#[derive(uniffi::Object)]
pub struct CrProfileStore {
    conn: Mutex<Connection>,
}

#[uniffi::export]
impl CrProfileStore {
    /// Opens (or creates) a SQLite profile store at `path` in WAL mode with `0600` permissions.
    #[uniffi::constructor]
    pub fn open(path: String) -> Result<Arc<Self>, CrProfileError> {
        let p = Path::new(&path);
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(p)?;
        init_schema(&conn)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    /// Opens an ephemeral in-memory profile store (ideal for tests).
    #[uniffi::constructor]
    pub fn open_in_memory() -> Result<Arc<Self>, CrProfileError> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Arc::new(Self {
            conn: Mutex::new(conn),
        }))
    }

    /// Lists all saved profiles ordered by name then id.
    pub fn list(&self) -> Vec<CrServerProfile> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, name, kind, auth_mode, url, lan_hosts_json, tailscale_hosts_json, \
             port, bonjour_service, tls_pin_sha256, device_id, device_name, \
             contribute_local_runner, runner_ac_only, updated_at_ms \
             FROM server_profiles ORDER BY name COLLATE NOCASE ASC, id ASC",
        ) else {
            return Vec::new();
        };
        let Ok(rows) = stmt.query_map([], row_to_profile) else {
            return Vec::new();
        };
        rows.filter_map(Result::ok).collect()
    }

    /// Looks up one profile by `id`.
    pub fn get(&self, id: String) -> Option<CrServerProfile> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT id, name, kind, auth_mode, url, lan_hosts_json, tailscale_hosts_json, \
             port, bonjour_service, tls_pin_sha256, device_id, device_name, \
             contribute_local_runner, runner_ac_only, updated_at_ms \
             FROM server_profiles WHERE id = ?1",
            params![id],
            row_to_profile,
        )
        .optional()
        .ok()
        .flatten()
    }

    /// Returns the currently selected active profile ID, if any.
    pub fn active_profile_id(&self) -> Option<String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT value FROM profile_meta WHERE key = 'active_profile_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
    }

    /// Returns the currently selected active [`CrServerProfile`], if any.
    pub fn active_profile(&self) -> Option<CrServerProfile> {
        let active_id = self.active_profile_id()?;
        self.get(active_id)
    }

    /// Validates and inserts or updates `profile`. Sets it active when
    /// `set_active` is true or when no active profile is currently selected.
    pub fn upsert(&self, profile: CrServerProfile, set_active: bool) -> Result<(), CrProfileError> {
        validate_profile_ref(&profile)?;
        let lan_json =
            serde_json::to_string(&profile.lan_hosts).unwrap_or_else(|_| "[]".to_string());
        let ts_json =
            serde_json::to_string(&profile.tailscale_hosts).unwrap_or_else(|_| "[]".to_string());

        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO server_profiles (\
                id, name, kind, auth_mode, url, lan_hosts_json, tailscale_hosts_json, \
                port, bonjour_service, tls_pin_sha256, device_id, device_name, \
                contribute_local_runner, runner_ac_only, updated_at_ms\
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) \
            ON CONFLICT(id) DO UPDATE SET \
                name = excluded.name, \
                kind = excluded.kind, \
                auth_mode = excluded.auth_mode, \
                url = excluded.url, \
                lan_hosts_json = excluded.lan_hosts_json, \
                tailscale_hosts_json = excluded.tailscale_hosts_json, \
                port = excluded.port, \
                bonjour_service = excluded.bonjour_service, \
                tls_pin_sha256 = excluded.tls_pin_sha256, \
                device_id = excluded.device_id, \
                device_name = excluded.device_name, \
                contribute_local_runner = excluded.contribute_local_runner, \
                runner_ac_only = excluded.runner_ac_only, \
                updated_at_ms = excluded.updated_at_ms",
            params![
                profile.id,
                profile.name,
                profile.kind.as_str(),
                profile.auth_mode.as_str(),
                profile.url,
                lan_json,
                ts_json,
                i64::from(profile.port),
                profile.bonjour_service,
                profile.tls_pin_sha256,
                profile.device_id,
                profile.device_name,
                i64::from(profile.contribute_local_runner),
                i64::from(profile.runner_ac_only),
                profile.updated_at_ms,
            ],
        )?;

        let has_active: Option<String> = conn
            .query_row(
                "SELECT value FROM profile_meta WHERE key = 'active_profile_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if set_active || has_active.as_deref().unwrap_or("").is_empty() {
            conn.execute(
                "INSERT INTO profile_meta (key, value) VALUES ('active_profile_id', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![profile.id],
            )?;
        }
        Ok(())
    }

    /// Selects an existing profile as active and returns it.
    pub fn select(&self, id: String) -> Result<CrServerProfile, CrProfileError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let profile = conn
            .query_row(
                "SELECT id, name, kind, auth_mode, url, lan_hosts_json, tailscale_hosts_json, \
                 port, bonjour_service, tls_pin_sha256, device_id, device_name, \
                 contribute_local_runner, runner_ac_only, updated_at_ms \
                 FROM server_profiles WHERE id = ?1",
                params![&id],
                row_to_profile,
            )
            .optional()?
            .ok_or_else(|| CrProfileError::NotFound(id.clone()))?;
        conn.execute(
            "INSERT INTO profile_meta (key, value) VALUES ('active_profile_id', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![profile.id],
        )?;
        Ok(profile)
    }

    /// Removes a profile by `id`. If it was active, selects the next remaining
    /// profile (if any) or clears the active selection.
    pub fn remove(&self, id: String) -> Result<bool, CrProfileError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let affected = conn.execute("DELETE FROM server_profiles WHERE id = ?1", params![&id])?;
        if affected == 0 {
            return Ok(false);
        }
        let current: Option<String> = conn
            .query_row(
                "SELECT value FROM profile_meta WHERE key = 'active_profile_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if current.as_deref() == Some(id.as_str()) {
            let next_id: Option<String> = conn
                .query_row(
                    "SELECT id FROM server_profiles ORDER BY name COLLATE NOCASE ASC, id ASC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()?;
            match next_id {
                Some(nid) => {
                    conn.execute(
                        "INSERT INTO profile_meta (key, value) VALUES ('active_profile_id', ?1) \
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                        params![nid],
                    )?;
                }
                None => {
                    conn.execute(
                        "DELETE FROM profile_meta WHERE key = 'active_profile_id'",
                        [],
                    )?;
                }
            }
        }
        Ok(true)
    }

    /// Resolves priority-ordered candidate endpoints for `profile_id` combined
    /// with any live Bonjour-discovered LAN hosts.
    pub fn candidate_endpoints(
        &self,
        profile_id: String,
        bonjour_lan_hosts: Vec<String>,
    ) -> Vec<CrEndpointCandidate> {
        let Some(profile) = self.get(profile_id) else {
            return Vec::new();
        };
        candidate_endpoints_ref(&profile, &bonjour_lan_hosts)
    }
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         CREATE TABLE IF NOT EXISTS server_profiles (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL,
             kind TEXT NOT NULL,
             auth_mode TEXT NOT NULL,
             url TEXT NOT NULL,
             lan_hosts_json TEXT NOT NULL DEFAULT '[]',
             tailscale_hosts_json TEXT NOT NULL DEFAULT '[]',
             port INTEGER NOT NULL DEFAULT 0,
             bonjour_service TEXT,
             tls_pin_sha256 TEXT,
             device_id TEXT,
             device_name TEXT,
             contribute_local_runner INTEGER NOT NULL DEFAULT 0,
             runner_ac_only INTEGER NOT NULL DEFAULT 1,
             updated_at_ms INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS profile_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );",
    )
}

fn row_to_profile(row: &rusqlite::Row<'_>) -> Result<CrServerProfile, rusqlite::Error> {
    let kind_raw: String = row.get(2)?;
    let auth_raw: String = row.get(3)?;
    let lan_raw: String = row.get(5)?;
    let ts_raw: String = row.get(6)?;
    let port_i64: i64 = row.get(7)?;
    let contrib: i64 = row.get(12)?;
    let ac_only: i64 = row.get(13)?;

    Ok(CrServerProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: CrProfileKind::from_str(&kind_raw),
        auth_mode: CrProfileAuthMode::from_str(&auth_raw),
        url: row.get(4)?,
        lan_hosts: serde_json::from_str(&lan_raw).unwrap_or_default(),
        tailscale_hosts: serde_json::from_str(&ts_raw).unwrap_or_default(),
        port: u16::try_from(port_i64).unwrap_or(0),
        bonjour_service: row.get(8)?,
        tls_pin_sha256: row.get(9)?,
        device_id: row.get(10)?,
        device_name: row.get(11)?,
        contribute_local_runner: contrib != 0,
        runner_ac_only: ac_only != 0,
        updated_at_ms: row.get(14)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_validation_enforces_loopback_for_no_auth() {
        let local_ok = cr_profile_remote(
            "local".into(),
            "Local".into(),
            "http://127.0.0.1:8000".into(),
            CrProfileAuthMode::NoAuth,
            false,
            true,
        );
        assert!(validate_profile_ref(&local_ok).is_ok());

        let remote_bad = cr_profile_remote(
            "prod".into(),
            "Prod".into(),
            "https://vesper.tailnet.ts.net".into(),
            CrProfileAuthMode::NoAuth,
            false,
            true,
        );
        assert!(matches!(
            validate_profile_ref(&remote_bad),
            Err(CrProfileError::NonLoopbackNoAuth(_))
        ));

        let bad_url = cr_profile_remote(
            "broken".into(),
            "Broken".into(),
            "ftp://invalid".into(),
            CrProfileAuthMode::Bearer,
            false,
            true,
        );
        assert!(matches!(
            validate_profile_ref(&bad_url),
            Err(CrProfileError::InvalidUrl(_))
        ));
    }

    #[test]
    fn profile_store_persists_switches_and_resolves_failover_candidates() {
        let store = CrProfileStore::open_in_memory().expect("open");
        let embedded = cr_profile_embedded_default("http://127.0.0.1:8000".into());
        store.upsert(embedded.clone(), false).expect("upsert local");
        assert_eq!(store.active_profile_id().as_deref(), Some("embedded-local"));

        let companion = cr_profile_paired_companion(
            "dev-1".into(),
            "iPhone".into(),
            "Liam's Mac".into(),
            8443,
            "aabbcc".into(),
            vec!["192.168.1.20".into(), "mac.local".into()],
            vec!["liam-mac.tail123.ts.net".into()],
            Some("_vesper._tcp".into()),
        );
        store
            .upsert(companion.clone(), true)
            .expect("upsert companion");
        assert_eq!(
            store.active_profile_id().as_deref(),
            Some("companion-dev-1")
        );

        // Candidate ordering: Bonjour LAN first, then saved LAN (deduped), then Tailscale.
        let cands = store.candidate_endpoints(
            "companion-dev-1".into(),
            vec!["192.168.1.99".into(), "192.168.1.20".into()],
        );
        assert_eq!(
            cands,
            vec![
                CrEndpointCandidate {
                    url: "https://192.168.1.99:8443".into(),
                    transport: CrTransportKind::Lan,
                },
                CrEndpointCandidate {
                    url: "https://192.168.1.20:8443".into(),
                    transport: CrTransportKind::Lan,
                },
                CrEndpointCandidate {
                    url: "https://mac.local:8443".into(),
                    transport: CrTransportKind::Lan,
                },
                CrEndpointCandidate {
                    url: "https://liam-mac.tail123.ts.net:8443".into(),
                    transport: CrTransportKind::Tailscale,
                },
            ]
        );

        // Removing the active profile falls back to the remaining profile.
        assert!(store.remove("companion-dev-1".into()).expect("remove"));
        assert_eq!(store.active_profile_id().as_deref(), Some("embedded-local"));
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn remote_authenticated_profile_validates_and_resolves_tailscale_fallbacks() {
        let profile = cr_profile_remote_authenticated(
            "remote-studio".into(),
            "Studio Server".into(),
            "https://vesper.example.com/".into(),
            "dev-owner-1".into(),
            "Studio Mac".into(),
            vec![
                "vesper.tail123.ts.net".into(),
                "https://100.64.0.10:8443/".into(),
            ],
            true,
            false,
        );
        assert_eq!(profile.kind, CrProfileKind::RemoteServer);
        assert_eq!(profile.auth_mode, CrProfileAuthMode::Bearer);
        assert_eq!(profile.device_id.as_deref(), Some("dev-owner-1"));
        assert_eq!(profile.device_name.as_deref(), Some("Studio Mac"));
        assert!(profile.contribute_local_runner);
        assert!(!profile.runner_ac_only);

        cr_validate_profile(profile.clone()).expect("remote authenticated profile is valid");

        let candidates = cr_candidate_endpoints_for_profile(profile, Vec::new());
        assert_eq!(
            candidates,
            vec![
                CrEndpointCandidate {
                    url: "https://vesper.example.com".into(),
                    transport: CrTransportKind::Remote,
                },
                CrEndpointCandidate {
                    url: "https://vesper.tail123.ts.net".into(),
                    transport: CrTransportKind::Tailscale,
                },
                CrEndpointCandidate {
                    url: "https://100.64.0.10:8443".into(),
                    transport: CrTransportKind::Tailscale,
                },
            ]
        );
    }
}
