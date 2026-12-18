//! Cross-platform Server Profile storage, failover candidate resolution, and
//! remote authentication flows (owner device token, browser pairing, and
//! companion pairing URI/code redemption).
use async_channel::Receiver;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use vesper_client_api::services::remote_auth::{
    ApiRemoteDeviceToken, api_parse_companion_pairing_uri,
};
use vesper_client_store::profiles::{
    CrEndpointCandidate, CrProfileKind, CrProfileStore, CrServerProfile, CrTransportKind,
    cr_candidate_endpoints_for_profile, cr_is_loopback_url, cr_profile_embedded_default,
    cr_profile_paired_companion, cr_profile_remote_authenticated, cr_validate_profile,
};
use vesper_transport::{AuthConfig, Method, Profile, TransportError, VesperHttpClient};

#[derive(Debug, Clone)]
pub enum RemoteAuthEvent {
    Verify {
        code: String,
        verify_url: String,
    },
    Approved {
        profile: Box<CrServerProfile>,
        token: String,
        endpoint: String,
    },
    Failed(String),
}

pub struct PreviewParams<'a> {
    pub auth_tab: usize,
    pub profile_name: &'a str,
    pub server_url: &'a str,
    pub device_name: &'a str,
    pub pairing_input: &'a str,
    pub tailscale_hosts_raw: &'a str,
    pub contribute_local_runner: bool,
    pub runner_ac_only: bool,
}

#[derive(Debug, Clone)]
pub struct OwnerLoginParams {
    pub profile_name: String,
    pub server_url: String,
    pub device_name: String,
    pub login: String,
    pub password: String,
    pub tailscale_hosts: Vec<String>,
    pub contribute_local_runner: bool,
    pub runner_ac_only: bool,
}

#[derive(Debug, Clone)]
pub struct BrowserPairingParams {
    pub profile_name: String,
    pub server_url: String,
    pub device_name: String,
    pub tailscale_hosts: Vec<String>,
    pub contribute_local_runner: bool,
    pub runner_ac_only: bool,
}

#[derive(Debug, Clone)]
pub struct PairingCodeParams {
    pub profile_name: String,
    pub server_url: String,
    pub device_name: String,
    pub pairing_input: String,
    pub tailscale_hosts: Vec<String>,
    pub contribute_local_runner: bool,
    pub runner_ac_only: bool,
}

pub fn default_device_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME")
        && !name.trim().is_empty()
    {
        return name.trim().to_owned();
    }
    if cfg!(target_os = "macos") {
        "Mac".into()
    } else {
        "Linux Desktop".into()
    }
}

pub fn platform_tag(remote: bool) -> &'static str {
    match (cfg!(target_os = "macos"), remote) {
        (true, false) => "macos-owner",
        (true, true) => "macos-remote",
        (false, false) => "linux-owner",
        (false, true) => "linux-remote",
    }
}

#[cfg_attr(feature = "snapshots", allow(dead_code))]
pub fn profile_store_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("VESPER_USER_DATA_DIR").filter(|s| !s.is_empty()) {
        let dir = PathBuf::from(dir);
        return dir
            .is_absolute()
            .then(|| dir.join("cache").join("profiles.sqlite"));
    }
    #[cfg(target_os = "macos")]
    if crate::shell::host::managed() {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        if !home.is_absolute() {
            return None;
        }
        return Some(home.join("Library/Application Support/vesper-desktop/cache/profiles.sqlite"));
    }
    super::directory().map(|dir| dir.join("profiles.sqlite"))
}

#[cfg_attr(feature = "snapshots", allow(dead_code))]
pub fn open_profile_store() -> Option<Arc<CrProfileStore>> {
    let path = profile_store_path()?;
    CrProfileStore::open(path.to_string_lossy().into_owned()).ok()
}

pub fn seed_embedded_profile(store: &CrProfileStore, fallback_url: Option<&str>) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let candidate = fallback_url.unwrap_or("http://127.0.0.1:8080");
    let embedded_url = if cr_is_loopback_url(candidate.to_owned()) {
        candidate.to_owned()
    } else {
        "http://127.0.0.1:8080".to_owned()
    };
    let profiles = store.list();
    if !profiles
        .iter()
        .any(|p| p.kind == CrProfileKind::EmbeddedMac)
    {
        let embedded = cr_profile_embedded_default(embedded_url);
        let activate = store.active_profile().is_none();
        let _ = store.upsert(embedded, activate);
    }
}

pub fn scratch_tokens_path() -> Option<PathBuf> {
    let dir = std::env::var_os("VESPER_USER_DATA_DIR").filter(|s| !s.is_empty())?;
    let dir = PathBuf::from(dir);
    dir.is_absolute()
        .then(|| dir.join("cache").join("profile-tokens-scratch.json"))
}

pub fn read_scratch_token(path: &Path, profile_id: &str) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let map: BTreeMap<String, String> = serde_json::from_slice(&bytes).ok()?;
    map.get(profile_id).filter(|s| !s.is_empty()).cloned()
}

pub fn write_scratch_token(path: &Path, profile_id: &str, token: &str) -> std::io::Result<()> {
    let mut map: BTreeMap<String, String> = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    map.insert(profile_id.to_owned(), token.to_owned());
    let bytes = serde_json::to_vec(&map).map_err(std::io::Error::other)?;
    super::atomic(path, &bytes)
}

pub fn remove_scratch_token(path: &Path, profile_id: &str) -> std::io::Result<()> {
    let mut map: BTreeMap<String, String> = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    map.remove(profile_id);
    let bytes = serde_json::to_vec(&map).map_err(std::io::Error::other)?;
    super::atomic(path, &bytes)
}

pub fn normalize_server_url(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_owned()
}

pub fn parse_tailscale_hosts(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == '\n' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn resolved_profile_name(explicit: &str, fallback: &str) -> String {
    let trimmed = explicit.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    if let Ok(url) = url::Url::parse(fallback)
        && let Some(host) = url.host_str()
        && !host.is_empty()
    {
        return host.to_owned();
    }
    if fallback.trim().is_empty() {
        "Remote Vesper Server".into()
    } else {
        fallback.trim().to_owned()
    }
}

pub fn uses_tailscale(profile: &CrServerProfile) -> bool {
    if !profile.tailscale_hosts.is_empty() {
        return true;
    }
    let lower = profile.url.to_ascii_lowercase();
    lower.contains(".ts.net") || lower.contains("100.")
}

pub fn topology_label(kind: CrProfileKind) -> &'static str {
    match kind {
        CrProfileKind::EmbeddedMac => "Embedded Local Mac",
        CrProfileKind::RemoteServer => "Remote Vesper Server",
        CrProfileKind::PairedCompanion => "Paired Remote Host",
    }
}

pub fn transport_label(kind: CrTransportKind) -> &'static str {
    match kind {
        CrTransportKind::Local => "Loopback",
        CrTransportKind::Lan => "LAN",
        CrTransportKind::Remote => "HTTPS",
        CrTransportKind::Tailscale => "Tailscale",
    }
}

pub fn endpoint_summary(profile: &CrServerProfile) -> String {
    if !profile.url.trim().is_empty() {
        return profile.url.clone();
    }
    cr_candidate_endpoints_for_profile(profile.clone(), vec![])
        .into_iter()
        .next()
        .map(|c| c.url)
        .unwrap_or_default()
}

pub fn preview_candidates(p: PreviewParams<'_>) -> Vec<CrEndpointCandidate> {
    let ts_extra = parse_tailscale_hosts(p.tailscale_hosts_raw);
    let device = if p.device_name.trim().is_empty() {
        default_device_name()
    } else {
        p.device_name.trim().to_owned()
    };
    let trimmed_pairing = p.pairing_input.trim();
    if p.auth_tab == 2
        && trimmed_pairing.starts_with("vesper-pair://")
        && let Ok(parsed) = api_parse_companion_pairing_uri(trimmed_pairing.to_owned())
    {
        let mut ts = parsed.tailscale_hosts;
        for host in ts_extra {
            if !ts.contains(&host) {
                ts.push(host);
            }
        }
        let preview = cr_profile_paired_companion(
            "preview".into(),
            device,
            resolved_profile_name(p.profile_name, &parsed.name),
            parsed.port,
            parsed.cert_sha256,
            parsed.lan_hosts,
            ts,
            (!parsed.bonjour_service.is_empty()).then_some(parsed.bonjour_service),
        );
        return cr_candidate_endpoints_for_profile(preview, vec![]);
    }
    let normalized = normalize_server_url(p.server_url);
    if normalized.is_empty() {
        return vec![];
    }
    let preview = cr_profile_remote_authenticated(
        "preview".into(),
        resolved_profile_name(p.profile_name, &normalized),
        normalized,
        "preview".into(),
        device,
        ts_extra,
        p.contribute_local_runner,
        p.runner_ac_only,
    );
    cr_candidate_endpoints_for_profile(preview, vec![])
}

pub fn profile_to_transport(profile: &CrServerProfile, endpoint: String, token: String) -> Profile {
    let auth = if token.starts_with("vcd_") || token.starts_with("vcmp_") {
        AuthConfig::Bearer { token }
    } else {
        AuthConfig::Cookie {
            cookie_name: "vesper_session".into(),
            token,
        }
    };
    Profile {
        url: endpoint,
        auth,
        tls_pin: profile.tls_pin_sha256.clone().filter(|s| !s.is_empty()),
        lan_hosts: profile.lan_hosts.clone(),
        tailscale_hosts: profile.tailscale_hosts.clone(),
        port: profile.port,
        bonjour_service: profile.bonjour_service.clone(),
        device_id: profile.device_id.clone(),
        device_name: profile.device_name.clone(),
        contribute_local_runner: profile.contribute_local_runner,
        runner_ac_only: profile.runner_ac_only,
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn clean_device(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        default_device_name()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Serialize)]
struct DeviceTokenBody<'a> {
    login: &'a str,
    password: &'a str,
    device_name: &'a str,
    platform: &'a str,
}

#[derive(Deserialize)]
struct CompanionPairPayload {
    device_id: String,
    #[serde(default)]
    device_name: String,
    device_token: String,
    #[serde(default)]
    host_name: String,
}

pub fn exchange_owner_login(params: OwnerLoginParams) -> Receiver<RemoteAuthEvent> {
    let (tx, rx) = async_channel::bounded(2);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send_blocking(RemoteAuthEvent::Failed(
                "Could not start network task.".into(),
            ));
            return;
        };
        rt.block_on(async {
            let base = normalize_server_url(&params.server_url);
            if let Err(err) = crate::live::origin(&base) {
                let _ = tx.send(RemoteAuthEvent::Failed(err.into())).await;
                return;
            }
            let device = clean_device(&params.device_name);
            let client = match VesperHttpClient::new(base.clone(), None) {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                    return;
                }
            };
            let body = DeviceTokenBody {
                login: params.login.trim(),
                password: &params.password,
                device_name: &device,
                platform: platform_tag(false),
            };
            let res: Result<ApiRemoteDeviceToken, TransportError> = tokio::time::timeout(
                Duration::from_secs(15),
                client.request_json(Method::POST, "/api/v1/auth/device-token", Some(&body), &[]),
            )
            .await
            .unwrap_or_else(|_| Err(TransportError::AuthTimedOut));
            match res {
                Ok(exchanged) if !exchanged.device_token.is_empty() => {
                    let dev_id = if exchanged.device_id.is_empty() {
                        uuid::Uuid::new_v4().to_string()
                    } else {
                        exchanged.device_id
                    };
                    let mut profile = cr_profile_remote_authenticated(
                        format!("remote-{dev_id}"),
                        resolved_profile_name(&params.profile_name, &base),
                        base.clone(),
                        dev_id,
                        if exchanged.device_name.is_empty() {
                            device
                        } else {
                            exchanged.device_name
                        },
                        params.tailscale_hosts,
                        params.contribute_local_runner,
                        if params.contribute_local_runner {
                            params.runner_ac_only
                        } else {
                            true
                        },
                    );
                    profile.updated_at_ms = now_ms();
                    if let Err(e) = cr_validate_profile(profile.clone()) {
                        let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                        return;
                    }
                    let _ = tx
                        .send(RemoteAuthEvent::Approved {
                            profile: Box::new(profile),
                            token: exchanged.device_token,
                            endpoint: base,
                        })
                        .await;
                }
                Ok(_) => {
                    let _ = tx
                        .send(RemoteAuthEvent::Failed(
                            "Server returned an empty device token.".into(),
                        ))
                        .await;
                }
                Err(e) => {
                    let _ = tx
                        .send(RemoteAuthEvent::Failed(format_transport_error(e)))
                        .await;
                }
            }
        });
    });
    rx
}

pub fn start_browser_pairing(params: BrowserPairingParams) -> Receiver<RemoteAuthEvent> {
    let (tx, rx) = async_channel::bounded(4);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send_blocking(RemoteAuthEvent::Failed(
                "Could not start network task.".into(),
            ));
            return;
        };
        rt.block_on(async {
            let base = normalize_server_url(&params.server_url);
            if let Err(err) = crate::live::origin(&base) {
                let _ = tx.send(RemoteAuthEvent::Failed(err.into())).await;
                return;
            }
            let device = clean_device(&params.device_name);
            let tx_verify = tx.clone();
            let base_for_verify = base.clone();
            let auth = vesper_transport::browser_link_login(
                &base,
                &device,
                platform_tag(false),
                Duration::from_secs(2),
                Duration::from_secs(300),
                move |start| {
                    if !start.code.is_empty()
                        && start
                            .code
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    {
                        let verify_url = format!("{base_for_verify}/auth/cli/{}", start.code);
                        let _ = tx_verify.try_send(RemoteAuthEvent::Verify {
                            code: start.code.clone(),
                            verify_url,
                        });
                    }
                },
            );
            let result = tokio::select! {
                _ = tx.closed() => return,
                result = tokio::time::timeout(Duration::from_secs(310), auth) => result,
            };
            match result {
                Ok(Ok(transport_profile)) => {
                    let token = match transport_profile.auth {
                        AuthConfig::Bearer { token } if !token.is_empty() => token,
                        _ => {
                            let _ = tx
                                .send(RemoteAuthEvent::Failed(
                                    "Pairing approved, but server returned an empty device token."
                                        .into(),
                                ))
                                .await;
                            return;
                        }
                    };
                    let dev_id = transport_profile
                        .device_id
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                    let mut profile = cr_profile_remote_authenticated(
                        format!("remote-{dev_id}"),
                        resolved_profile_name(&params.profile_name, &base),
                        base.clone(),
                        dev_id,
                        transport_profile.device_name.unwrap_or(device),
                        params.tailscale_hosts,
                        params.contribute_local_runner,
                        if params.contribute_local_runner {
                            params.runner_ac_only
                        } else {
                            true
                        },
                    );
                    profile.updated_at_ms = now_ms();
                    if let Err(e) = cr_validate_profile(profile.clone()) {
                        let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                        return;
                    }
                    let _ = tx
                        .send(RemoteAuthEvent::Approved {
                            profile: Box::new(profile),
                            token,
                            endpoint: base,
                        })
                        .await;
                }
                Ok(Err(e)) => {
                    let _ = tx
                        .send(RemoteAuthEvent::Failed(format_transport_error(e)))
                        .await;
                }
                Err(_) => {
                    let _ = tx
                        .send(RemoteAuthEvent::Failed(
                            "Pairing code expired. Start a new browser pairing session.".into(),
                        ))
                        .await;
                }
            }
        });
    });
    rx
}

pub fn redeem_pairing(params: PairingCodeParams) -> Receiver<RemoteAuthEvent> {
    let (tx, rx) = async_channel::bounded(2);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send_blocking(RemoteAuthEvent::Failed(
                "Could not start network task.".into(),
            ));
            return;
        };
        rt.block_on(async {
            let trimmed = params.pairing_input.trim().to_owned();
            let device = clean_device(&params.device_name);
            if trimmed.starts_with("vesper-pair://") {
                let parsed = match api_parse_companion_pairing_uri(trimmed) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                        return;
                    }
                };
                let mut merged_ts = parsed.tailscale_hosts.clone();
                for host in params.tailscale_hosts {
                    if !merged_ts.contains(&host) {
                        merged_ts.push(host);
                    }
                }
                let bootstrap = cr_profile_paired_companion(
                    "bootstrap".into(),
                    device.clone(),
                    if parsed.name.is_empty() {
                        "Paired Vesper Host".into()
                    } else {
                        parsed.name.clone()
                    },
                    parsed.port,
                    parsed.cert_sha256.clone(),
                    parsed.lan_hosts.clone(),
                    merged_ts.clone(),
                    (!parsed.bonjour_service.is_empty()).then(|| parsed.bonjour_service.clone()),
                );
                let candidates = cr_candidate_endpoints_for_profile(bootstrap, vec![]);
                if candidates.is_empty() {
                    let _ = tx
                        .send(RemoteAuthEvent::Failed(
                            "Pairing URI contained no reachable LAN or Tailscale hosts.".into(),
                        ))
                        .await;
                    return;
                }
                let mut last_err = None;
                for candidate in candidates {
                    let client = match VesperHttpClient::new(candidate.url.clone(), None) {
                        Ok(c) => c,
                        Err(e) => {
                            last_err = Some(e.to_string());
                            continue;
                        }
                    };
                    let body = serde_json::json!({
                        "code": parsed.code,
                        "device_name": device,
                        "platform": platform_tag(true),
                    });
                    let res: Result<CompanionPairPayload, TransportError> = tokio::time::timeout(
                        Duration::from_secs(12),
                        client.request_json(
                            Method::POST,
                            "/api/v1/companion/pair",
                            Some(&body),
                            &[],
                        ),
                    )
                    .await
                    .unwrap_or_else(|_| Err(TransportError::AuthTimedOut));
                    match res {
                        Ok(redeemed) if !redeemed.device_token.is_empty() => {
                            let host_fallback = if redeemed.host_name.is_empty() {
                                parsed.name.clone()
                            } else {
                                redeemed.host_name
                            };
                            let mut profile = cr_profile_paired_companion(
                                redeemed.device_id,
                                if redeemed.device_name.is_empty() {
                                    device
                                } else {
                                    redeemed.device_name
                                },
                                resolved_profile_name(&params.profile_name, &host_fallback),
                                parsed.port,
                                parsed.cert_sha256,
                                parsed.lan_hosts,
                                merged_ts,
                                (!parsed.bonjour_service.is_empty())
                                    .then_some(parsed.bonjour_service),
                            );
                            profile.contribute_local_runner = params.contribute_local_runner;
                            profile.runner_ac_only = if params.contribute_local_runner {
                                params.runner_ac_only
                            } else {
                                true
                            };
                            profile.updated_at_ms = now_ms();
                            if let Err(e) = cr_validate_profile(profile.clone()) {
                                let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                                return;
                            }
                            let _ = tx
                                .send(RemoteAuthEvent::Approved {
                                    profile: Box::new(profile),
                                    token: redeemed.device_token,
                                    endpoint: candidate.url,
                                })
                                .await;
                            return;
                        }
                        Ok(_) => {
                            last_err = Some("Server returned an empty device token.".into());
                        }
                        Err(e) => {
                            last_err = Some(format_transport_error(e));
                        }
                    }
                }
                let _ = tx
                    .send(RemoteAuthEvent::Failed(
                        last_err.unwrap_or_else(|| "Could not reach paired host.".into()),
                    ))
                    .await;
            } else {
                let base = normalize_server_url(&params.server_url);
                if let Err(err) = crate::live::origin(&base) {
                    let _ = tx.send(RemoteAuthEvent::Failed(err.into())).await;
                    return;
                }
                let client = match VesperHttpClient::new(base.clone(), None) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                        return;
                    }
                };
                let body = serde_json::json!({
                    "code": trimmed,
                    "device_name": device,
                    "platform": platform_tag(true),
                });
                let res: Result<CompanionPairPayload, TransportError> = tokio::time::timeout(
                    Duration::from_secs(15),
                    client.request_json(Method::POST, "/api/v1/companion/pair", Some(&body), &[]),
                )
                .await
                .unwrap_or_else(|_| Err(TransportError::AuthTimedOut));
                match res {
                    Ok(redeemed) if !redeemed.device_token.is_empty() => {
                        let fallback = if redeemed.host_name.is_empty() {
                            base.clone()
                        } else {
                            redeemed.host_name
                        };
                        let mut profile = cr_profile_remote_authenticated(
                            format!("remote-{}", redeemed.device_id),
                            resolved_profile_name(&params.profile_name, &fallback),
                            base.clone(),
                            redeemed.device_id,
                            if redeemed.device_name.is_empty() {
                                device
                            } else {
                                redeemed.device_name
                            },
                            params.tailscale_hosts,
                            params.contribute_local_runner,
                            if params.contribute_local_runner {
                                params.runner_ac_only
                            } else {
                                true
                            },
                        );
                        profile.updated_at_ms = now_ms();
                        if let Err(e) = cr_validate_profile(profile.clone()) {
                            let _ = tx.send(RemoteAuthEvent::Failed(e.to_string())).await;
                            return;
                        }
                        let _ = tx
                            .send(RemoteAuthEvent::Approved {
                                profile: Box::new(profile),
                                token: redeemed.device_token,
                                endpoint: base,
                            })
                            .await;
                    }
                    Ok(_) => {
                        let _ = tx
                            .send(RemoteAuthEvent::Failed(
                                "Server returned an empty device token.".into(),
                            ))
                            .await;
                    }
                    Err(e) => {
                        let _ = tx
                            .send(RemoteAuthEvent::Failed(format_transport_error(e)))
                            .await;
                    }
                }
            }
        });
    });
    rx
}

pub fn probe_profile_endpoint(
    profile: CrServerProfile,
    token: String,
) -> Receiver<Result<String, String>> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            let _ = tx.send_blocking(Err("Could not start health check.".into()));
            return;
        };
        rt.block_on(async {
            let candidates = cr_candidate_endpoints_for_profile(profile.clone(), vec![]);
            for candidate in candidates {
                let transport =
                    profile_to_transport(&profile, candidate.url.clone(), token.clone());
                if let Ok(client) = VesperHttpClient::from_profile(&transport)
                    && client.probe_health(Duration::from_secs(6)).await
                {
                    let _ = tx.send(Ok(candidate.url)).await;
                    return;
                }
            }
            let _ = tx
                .send(Err(format!(
                    "Couldn’t reach {} on any configured endpoint; kept current server active.",
                    profile.name
                )))
                .await;
        });
    });
    rx
}

fn format_transport_error(err: TransportError) -> String {
    match err {
        TransportError::AuthDenied => "Pairing request was denied.".into(),
        TransportError::AuthExpired => {
            "Pairing code expired. Start a new browser pairing session.".into()
        }
        TransportError::AuthTimedOut => "Server timed out. Check the URL and try again.".into(),
        TransportError::Unauthorized { .. } => {
            "Invalid username, password, or pairing code.".into()
        }
        TransportError::HttpStatus { status, message } => {
            if message.is_empty() {
                format!("Server returned HTTP {status}.")
            } else {
                message
            }
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_parsing_and_preview_ordering_match_native_profiles() {
        assert_eq!(
            parse_tailscale_hosts("vesper.tailnet.ts.net, 100.64.0.10\nbackup.ts.net"),
            vec!["vesper.tailnet.ts.net", "100.64.0.10", "backup.ts.net"]
        );
        let candidates = preview_candidates(PreviewParams {
            auth_tab: 0,
            profile_name: "Studio",
            server_url: "https://vesper.example.com/",
            device_name: "Mac",
            pairing_input: "",
            tailscale_hosts_raw: "vesper.tailnet.ts.net, 100.64.0.10",
            contribute_local_runner: false,
            runner_ac_only: true,
        });
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0].url, "https://vesper.example.com");
        assert_eq!(candidates[1].url, "https://vesper.tailnet.ts.net");
        assert_eq!(candidates[1].transport, CrTransportKind::Tailscale);
        assert_eq!(candidates[2].url, "https://100.64.0.10");
    }

    #[test]
    fn scratch_tokens_round_trip_and_remove_cleanly() {
        let dir = std::env::temp_dir().join(format!("gpui-profile-tokens-{}", std::process::id()));
        let path = dir.join("profile-tokens-scratch.json");
        write_scratch_token(&path, "remote-a", "vcd_secret_1").unwrap();
        write_scratch_token(&path, "remote-b", "vcd_secret_2").unwrap();
        assert_eq!(
            read_scratch_token(&path, "remote-a").as_deref(),
            Some("vcd_secret_1")
        );
        remove_scratch_token(&path, "remote-a").unwrap();
        assert!(read_scratch_token(&path, "remote-a").is_none());
        assert_eq!(
            read_scratch_token(&path, "remote-b").as_deref(),
            Some("vcd_secret_2")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn profile_to_transport_preserves_bearer_vs_cookie_and_pin() {
        let mut p = cr_profile_remote_authenticated(
            "remote-1".into(),
            "Studio".into(),
            "https://vesper.tailnet.ts.net".into(),
            "dev-1".into(),
            "Workstation".into(),
            vec!["100.64.0.10".into()],
            true,
            true,
        );
        p.tls_pin_sha256 = Some("deadbeef".into());
        let t = profile_to_transport(&p, p.url.clone(), "vcd_tok".into());
        assert!(matches!(t.auth, AuthConfig::Bearer { ref token } if token == "vcd_tok"));
        assert_eq!(t.tls_pin.as_deref(), Some("deadbeef"));
        assert!(t.contribute_local_runner);
        assert!(t.runner_ac_only);

        let local = profile_to_transport(&p, "http://127.0.0.1:8080".into(), "cookie_val".into());
        assert!(
            matches!(local.auth, AuthConfig::Cookie { ref token, .. } if token == "cookie_val")
        );
    }
}
