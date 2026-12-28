//! Compute node enrollment (`enroll_node`), credential persistence (`node.key` +
//! `node.json`), and graceful node drain requests (`request_node_drain`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;
use vesper_harness::agentdef::HARNESSES;
use vesper_node_proto::{
    NodeAdminState, NodeDiskStats, NodePowerState, NodeResourceStats, NodeSandboxKind,
    RUNNER_NODE_ENROLL_PATH, RUNNER_TOKEN_PREFIX,
};

use crate::error::NodeError;

/// File name storing the `0600` revocable `vrn_…` bearer credential.
pub const NODE_KEY_FILENAME: &str = "node.key";

/// File name storing enrolled node metadata (`node_id`, `workspace_id`, `server_url`).
pub const NODE_METADATA_FILENAME: &str = "node.json";

/// Request payload and target `data_dir` for [`enroll_node`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrollNodeRequest {
    #[serde(skip)]
    pub data_dir: PathBuf,
    pub node_id: String,
    pub name: String,
    #[serde(default)]
    pub hostname: String,
    pub os: String,
    pub arch: String,
    #[serde(default)]
    pub backends: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub slot_limit: u32,
    #[serde(default)]
    pub power_state: NodePowerState,
    #[serde(default)]
    pub ac_only: bool,
    #[serde(default)]
    pub tailscale_addrs: Vec<String>,
    #[serde(default)]
    pub disk_stats: NodeDiskStats,
    #[serde(default)]
    pub sandbox_kind: NodeSandboxKind,
    #[serde(default)]
    pub resources: NodeResourceStats,
    #[serde(default)]
    pub version: String,
}

impl EnrollNodeRequest {
    /// Detects default host metadata for enrolling a compute node storing state in `data_dir`.
    #[must_use]
    pub fn detect(data_dir: impl Into<PathBuf>) -> Self {
        let hostname = detect_hostname();
        let node_id = format!("node-{hostname}");
        let mut capabilities = Vec::new();
        if crate::git::detect_verified_git_lfs_binary().is_some() {
            capabilities.push(vesper_node_proto::NODE_CAP_GIT_LFS.to_string());
        }
        Self {
            data_dir: data_dir.into(),
            node_id: node_id.clone(),
            name: node_id,
            hostname,
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            backends: default_node_backends(),
            capabilities,
            slot_limit: 4,
            power_state: NodePowerState::Unknown,
            ac_only: false,
            tailscale_addrs: Vec::new(),
            disk_stats: NodeDiskStats::default(),
            sandbox_kind: NodeSandboxKind::Unknown,
            resources: NodeResourceStats::default(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

/// Detects the current machine's hostname from environment variables with a safe fallback.
#[must_use]
pub fn detect_hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "vesper-runner".to_string())
}

/// Default harness backends advertised by a compute node.
#[must_use]
pub fn default_node_backends() -> Vec<String> {
    HARNESSES.iter().map(|h| (*h).to_string()).collect()
}

/// Persisted JSON metadata written to `<data_dir>/node.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedNodeMetadata {
    pub node_id: String,
    pub workspace_id: String,
    pub server_url: String,
}

/// Enrolled compute node identity and `vrn_…` bearer credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrolledNodeCredentials {
    pub node_id: String,
    pub workspace_id: String,
    pub server_url: String,
    pub node_token: String,
}

/// Drain status returned by [`request_node_drain`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDrainStatus {
    pub node_id: String,
    pub admin_state: NodeAdminState,
    pub active_slots: u32,
}

#[derive(Debug, Serialize)]
struct EnrollRequestWire<'a> {
    enrollment_token: &'a str,
    node_id: &'a str,
    name: &'a str,
    hostname: &'a str,
    os: &'a str,
    arch: &'a str,
    backends: &'a [String],
    capabilities: &'a [String],
    slot_limit: u32,
    power_state: NodePowerState,
    ac_only: bool,
    tailscale_addrs: &'a [String],
    disk_stats: &'a NodeDiskStats,
    sandbox_kind: NodeSandboxKind,
    resources: &'a NodeResourceStats,
    version: &'a str,
}

#[derive(Debug, Default, Deserialize)]
struct NestedNodeWire {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    state: Option<NodeAdminState>,
    #[serde(default)]
    admin_state: Option<NodeAdminState>,
    #[serde(default)]
    active_slots: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
struct EnrollResponseWire {
    #[serde(default)]
    node_token: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    node: Option<NestedNodeWire>,
}

#[derive(Debug, Default, Deserialize)]
struct DrainResponseWire {
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    state: Option<NodeAdminState>,
    #[serde(default)]
    admin_state: Option<NodeAdminState>,
    #[serde(default)]
    active_slots: Option<i64>,
    #[serde(default)]
    node: Option<NestedNodeWire>,
}

/// Validates that `token` carries the required `vrn_` runner-node credential prefix.
pub fn validate_node_token(token: &str) -> Result<String, NodeError> {
    let trimmed = token.trim();
    if !trimmed.starts_with(RUNNER_TOKEN_PREFIX) || trimmed.len() <= RUNNER_TOKEN_PREFIX.len() {
        return Err(NodeError::Auth(format!(
            "invalid runner node token: expected `{RUNNER_TOKEN_PREFIX}…` prefix"
        )));
    }
    Ok(trimmed.to_string())
}

/// Environment variable that, when set to `1`/`true`, allows enrolling against a
/// plain `http://` control plane that is not on a loopback address.
pub const ALLOW_INSECURE_ENROLL_ENV: &str = "VESPER_ALLOW_INSECURE_ENROLL";

fn insecure_enroll_opt_in() -> bool {
    std::env::var(ALLOW_INSECURE_ENROLL_ENV)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// Refuses to send a one-time enrollment token over cleartext `http://` unless the
/// host is a loopback address or `allow_insecure` is set.
pub(crate) fn check_enroll_url_transport(
    base_url: &str,
    allow_insecure: bool,
) -> Result<(), NodeError> {
    let parsed = url::Url::parse(base_url)?;
    match parsed.scheme() {
        "https" => Ok(()),
        "http" => {
            let loopback = match parsed.host() {
                Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                None => false,
            };
            if loopback || allow_insecure {
                Ok(())
            } else {
                Err(NodeError::InvalidInput(format!(
                    "refusing to send an enrollment token over cleartext http:// to a \
                     non-loopback host; use https:// or set {ALLOW_INSECURE_ENROLL_ENV}=1"
                )))
            }
        }
        other => Err(NodeError::InvalidInput(format!(
            "unsupported server_url scheme {other:?} for enrollment (expected https or http)"
        ))),
    }
}

#[cfg(unix)]
async fn tighten_parent_dir_if_owned(
    parent: &Path,
    owner_uid: u32,
) -> Result<bool, std::io::Error> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let parent_uid = fs::metadata(parent).await?.uid();
    if parent_uid != owner_uid {
        // Kubernetes PVCs / emptyDirs mounted with `fsGroup` are group-owned
        // (e.g. `root:65532`), so a non-root pod without CAP_FOWNER gets EPERM
        // from chmod(0700) on the mountpoint. Keep going; the credential file
        // itself is still created 0600 owned by this UID.
        tracing::debug!(
            path = %parent.display(),
            parent_uid,
            owner_uid,
            "skipping 0700 chmod on parent dir not owned by current user"
        );
        return Ok(false);
    }
    fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).await?;
    Ok(true)
}

async fn write_atomic_0600(dest: &Path, contents: &[u8]) -> Result<(), NodeError> {
    let parent = dest.parent().ok_or_else(|| {
        NodeError::InvalidInput(format!(
            "target path has no parent directory: {}",
            dest.display()
        ))
    })?;
    fs::create_dir_all(parent).await?;
    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "node".to_string());
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", Uuid::new_v4()));

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Err(err) = async {
            fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600)).await?;
            // The data dir holds the node's bearer credential: keep it owner-only
            // whenever we own it (skip root-owned fsGroup volume mountpoints).
            let file_uid = file.metadata().await?.uid();
            let _ = tighten_parent_dir_if_owned(parent, file_uid).await?;
            Ok::<(), std::io::Error>(())
        }
        .await
        {
            drop(file);
            let _ = fs::remove_file(&tmp_path).await;
            return Err(NodeError::Io(err));
        }
    }
    if let Err(err) = async {
        file.write_all(contents).await?;
        file.flush().await?;
        file.sync_all().await?;
        Ok::<(), std::io::Error>(())
    }
    .await
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path).await;
        return Err(NodeError::Io(err));
    }
    drop(file);

    if let Err(err) = fs::rename(&tmp_path, dest).await {
        let _ = fs::remove_file(&tmp_path).await;
        return Err(NodeError::Io(err));
    }
    Ok(())
}

/// Redeems a one-time enrollment token against `POST {server_url}/api/v1/runner-nodes/enroll`,
/// validates the returned `vrn_…` credential prefix, and atomically writes `0600`
/// `<data_dir>/node.key` and `<data_dir>/node.json`.
pub async fn enroll_node(
    server_url: &str,
    enroll_token: &str,
    req: &EnrollNodeRequest,
) -> Result<EnrolledNodeCredentials, NodeError> {
    let base_url = server_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err(NodeError::InvalidInput(
            "server_url must not be empty".into(),
        ));
    }
    check_enroll_url_transport(base_url, insecure_enroll_opt_in())?;
    let code = enroll_token.trim();
    if code.is_empty() {
        return Err(NodeError::Auth("enrollment token must not be empty".into()));
    }
    if req.data_dir.as_os_str().is_empty() {
        return Err(NodeError::InvalidInput(
            "EnrollNodeRequest.data_dir must not be empty".into(),
        ));
    }
    let node_id_req = req.node_id.trim();
    if node_id_req.is_empty() {
        return Err(NodeError::InvalidInput("node_id must not be empty".into()));
    }
    let name_req = if req.name.trim().is_empty() {
        node_id_req
    } else {
        req.name.trim()
    };

    let url = format!("{base_url}{RUNNER_NODE_ENROLL_PATH}");
    let wire_req = EnrollRequestWire {
        enrollment_token: code,
        node_id: node_id_req,
        name: name_req,
        hostname: req.hostname.trim(),
        os: req.os.trim(),
        arch: req.arch.trim(),
        backends: &req.backends,
        capabilities: &req.capabilities,
        slot_limit: req.slot_limit,
        power_state: req.power_state,
        ac_only: req.ac_only,
        tailscale_addrs: &req.tailscale_addrs,
        disk_stats: &req.disk_stats,
        sandbox_kind: req.sandbox_kind,
        resources: &req.resources,
        version: req.version.trim(),
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let resp = client
        .post(&url)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {code}"))
        .json(&wire_req)
        .send()
        .await?;

    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        let body = resp.text().await.unwrap_or_default();
        return Err(NodeError::Auth(format!(
            "enrollment rejected ({status}): {body}"
        )));
    }
    if !status.is_success() {
        let code_u16 = status.as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(NodeError::HttpStatus {
            status: code_u16,
            body,
        });
    }

    let wire_resp: EnrollResponseWire = resp.json().await?;
    let raw_node_token = wire_resp
        .node_token
        .or(wire_resp.token)
        .ok_or_else(|| NodeError::Protocol("enroll response missing node_token".into()))?;
    let node_token = validate_node_token(&raw_node_token)?;

    let resolved_node_id = wire_resp
        .node_id
        .or(wire_resp.id)
        .or_else(|| {
            wire_resp
                .node
                .as_ref()
                .and_then(|n| n.node_id.clone().or_else(|| n.id.clone()))
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| node_id_req.to_string());

    let resolved_workspace_id = wire_resp
        .workspace_id
        .or_else(|| wire_resp.node.and_then(|n| n.workspace_id))
        .unwrap_or_default();

    let key_path = req.data_dir.join(NODE_KEY_FILENAME);
    let meta_path = req.data_dir.join(NODE_METADATA_FILENAME);

    let mut key_bytes = node_token.as_bytes().to_vec();
    key_bytes.push(b'\n');
    write_atomic_0600(&key_path, &key_bytes).await?;
    key_bytes.fill(0);
    std::hint::black_box(key_bytes.as_mut_slice());

    let metadata = PersistedNodeMetadata {
        node_id: resolved_node_id.clone(),
        workspace_id: resolved_workspace_id.clone(),
        server_url: base_url.to_string(),
    };
    let mut meta_bytes = serde_json::to_vec_pretty(&metadata)?;
    meta_bytes.push(b'\n');
    write_atomic_0600(&meta_path, &meta_bytes).await?;

    Ok(EnrolledNodeCredentials {
        node_id: resolved_node_id,
        workspace_id: resolved_workspace_id,
        server_url: base_url.to_string(),
        node_token,
    })
}

/// Loads persisted `node.key` (and optional `node.json`) from `data_dir`.
pub async fn load_node_credentials(data_dir: &Path) -> Result<EnrolledNodeCredentials, NodeError> {
    let key_path = data_dir.join(NODE_KEY_FILENAME);
    if !fs::metadata(&key_path).await.is_ok_and(|m| m.is_file()) {
        return Err(NodeError::NotFound(format!(
            "runner node key not found at {}",
            key_path.display()
        )));
    }
    let raw_key = fs::read_to_string(&key_path).await?;
    let node_token = validate_node_token(&raw_key)?;

    let meta_path = data_dir.join(NODE_METADATA_FILENAME);
    if fs::metadata(&meta_path).await.is_ok_and(|m| m.is_file()) {
        let raw_meta = fs::read_to_string(&meta_path).await?;
        let meta: PersistedNodeMetadata = serde_json::from_str(&raw_meta)?;
        Ok(EnrolledNodeCredentials {
            node_id: meta.node_id,
            workspace_id: meta.workspace_id,
            server_url: meta.server_url,
            node_token,
        })
    } else {
        Ok(EnrolledNodeCredentials {
            node_id: String::new(),
            workspace_id: String::new(),
            server_url: String::new(),
            node_token,
        })
    }
}

/// Marks `node_id` as draining on the control plane using its `vrn_…` credential
/// (or owner token) and returns its current [`NodeDrainStatus`].
pub async fn request_node_drain(
    server_url: &str,
    node_token: &str,
    node_id: &str,
) -> Result<NodeDrainStatus, NodeError> {
    let base_url = server_url.trim().trim_end_matches('/');
    if base_url.is_empty() {
        return Err(NodeError::InvalidInput(
            "server_url must not be empty".into(),
        ));
    }
    let tok = validate_node_token(node_token)?;
    let trimmed_id = node_id.trim();
    if trimmed_id.is_empty() {
        return Err(NodeError::InvalidInput("node_id must not be empty".into()));
    }

    let encoded_id: String = url::form_urlencoded::byte_serialize(trimmed_id.as_bytes()).collect();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;
    let payload = serde_json::json!({
        "node_id": trimmed_id,
        "state": "draining",
        "admin_state": "draining",
    });

    let candidate_requests = [
        (
            reqwest::Method::POST,
            format!("{base_url}/api/v1/runner-nodes/{encoded_id}/drain"),
        ),
        (
            reqwest::Method::POST,
            format!("{base_url}/api/v1/runner-nodes/drain"),
        ),
        (
            reqwest::Method::PATCH,
            format!("{base_url}/api/v1/runner-nodes/{encoded_id}"),
        ),
    ];

    let mut last_not_found = None;
    for (method, url) in candidate_requests {
        let resp = client
            .request(method, &url)
            .header(reqwest::header::AUTHORIZATION, format!("Bearer {tok}"))
            .json(&payload)
            .send()
            .await?;

        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND
            || status == reqwest::StatusCode::METHOD_NOT_ALLOWED
        {
            let body = resp.text().await.unwrap_or_default();
            last_not_found = Some((status.as_u16(), body));
            continue;
        }
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            let body = resp.text().await.unwrap_or_default();
            return Err(NodeError::Auth(format!(
                "drain request rejected ({status}): {body}"
            )));
        }
        if !status.is_success() {
            let code_u16 = status.as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(NodeError::HttpStatus {
                status: code_u16,
                body,
            });
        }

        let body_text = resp.text().await.unwrap_or_default();
        if body_text.trim().is_empty() {
            return Ok(NodeDrainStatus {
                node_id: trimmed_id.to_string(),
                admin_state: NodeAdminState::Draining,
                active_slots: 0,
            });
        }

        let wire: DrainResponseWire = serde_json::from_str(&body_text)?;
        let resolved_id = wire
            .node_id
            .or(wire.id)
            .or_else(|| {
                wire.node
                    .as_ref()
                    .and_then(|n| n.node_id.clone().or_else(|| n.id.clone()))
            })
            .unwrap_or_else(|| trimmed_id.to_string());
        let admin_state = wire
            .admin_state
            .or(wire.state)
            .or_else(|| wire.node.as_ref().and_then(|n| n.admin_state.or(n.state)))
            .unwrap_or(NodeAdminState::Draining);
        let active_raw = wire
            .active_slots
            .or_else(|| wire.node.as_ref().and_then(|n| n.active_slots))
            .unwrap_or(0)
            .max(0);
        let active_slots = u32::try_from(active_raw).unwrap_or(u32::MAX);

        return Ok(NodeDrainStatus {
            node_id: resolved_id,
            admin_state,
            active_slots,
        });
    }

    let (status, body) = last_not_found.unwrap_or((404, "drain endpoint not found".into()));
    Err(NodeError::HttpStatus { status, body })
}

/// Requests node drain and polls until `active_slots == 0` or `timeout` elapses.
pub async fn wait_for_node_drained(
    server_url: &str,
    node_token: &str,
    node_id: &str,
    timeout: Duration,
) -> Result<NodeDrainStatus, NodeError> {
    let deadline = Instant::now() + timeout;
    let mut status = request_node_drain(server_url, node_token, node_id).await?;
    while status.active_slots > 0 && Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let sleep_for = remaining.min(Duration::from_millis(500));
        if sleep_for.is_zero() {
            break;
        }
        tokio::time::sleep(sleep_for).await;
        status = request_node_drain(server_url, node_token, node_id).await?;
    }
    Ok(status)
}

#[cfg(test)]
mod transport_tests {
    use super::*;

    #[test]
    fn enrollment_refuses_cleartext_to_remote_hosts() {
        for ok in [
            "https://vesper.example.com",
            "http://127.0.0.1:8000",
            "http://localhost:8080",
            "http://[::1]:9000",
        ] {
            assert!(check_enroll_url_transport(ok, false).is_ok(), "{ok}");
        }
        for bad in ["http://vesper.example.com", "http://100.64.0.2:8000"] {
            let err = check_enroll_url_transport(bad, false).unwrap_err();
            assert!(err.to_string().contains(ALLOW_INSECURE_ENROLL_ENV), "{err}");
            assert!(
                check_enroll_url_transport(bad, true).is_ok(),
                "{bad} opt-in"
            );
        }
        assert!(check_enroll_url_transport("ftp://host", true).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn credential_writes_lock_the_data_dir_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("node-data");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        write_atomic_0600(&dir.join(NODE_KEY_FILENAME), b"vrn_x\n")
            .await
            .unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let key_mode = std::fs::metadata(dir.join(NODE_KEY_FILENAME))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(key_mode, 0o600);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tighten_parent_dir_skips_chmod_when_not_owned_by_current_user() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("pvc-mount");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o775)).unwrap();
        let parent_uid = std::fs::metadata(&dir).unwrap().uid();

        let tightened = tighten_parent_dir_if_owned(&dir, parent_uid.wrapping_add(1))
            .await
            .unwrap();
        assert!(!tightened);
        let mode_after_skip = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after_skip, 0o775);

        let tightened_owned = tighten_parent_dir_if_owned(&dir, parent_uid).await.unwrap();
        assert!(tightened_owned);
        let mode_after_lock = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode_after_lock, 0o700);
    }

    #[test]
    fn enroll_request_wire_deserializes_with_token_alias_without_duplicate_field() {
        #[derive(Debug, Deserialize)]
        struct ServerEnrollRequest {
            #[serde(alias = "token")]
            enrollment_token: Option<String>,
            node_id: String,
        }

        let backends = vec!["claude".to_string()];
        let capabilities = vec!["bwrap".to_string()];
        let tailscale_addrs = Vec::new();
        let disk_stats = NodeDiskStats::default();
        let resources = NodeResourceStats::default();
        let wire = EnrollRequestWire {
            enrollment_token: "vre_test_token",
            node_id: "vesper-runner-0",
            name: "vesper-runner-0",
            hostname: "vesper-runner-0",
            os: "linux",
            arch: "aarch64",
            backends: &backends,
            capabilities: &capabilities,
            slot_limit: 4,
            power_state: NodePowerState::Unknown,
            ac_only: false,
            tailscale_addrs: &tailscale_addrs,
            disk_stats: &disk_stats,
            sandbox_kind: NodeSandboxKind::Bwrap,
            resources: &resources,
            version: "0.8.6",
        };

        let json = serde_json::to_string(&wire).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(
            value.get("token").is_none(),
            "must not emit alias key `token` alongside `enrollment_token`: {json}"
        );
        let parsed: ServerEnrollRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.enrollment_token.as_deref(), Some("vre_test_token"));
        assert_eq!(parsed.node_id, "vesper-runner-0");
    }
}
