//! Edge vs. Mesh local-model locality classification, fail-closed Local-Only
//! privacy target validation, and `MeshLocalModelOffer` discovery from enrolled
//! `runner_nodes` capabilities (`inference:mlx`, `inference:ollama:<model>`).

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;
use vesper_db::models::RunnerNode;
use vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS;
use vesper_harness::local::{
    KIND_APPLE_FOUNDATION, KIND_MLX, KIND_OLLAMA, KIND_OPENAI_COMPAT, is_loopback_url,
};

use super::Provider;

/// Execution locality of a local/offline model endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalModelLocality {
    /// Strictly on-device / client-loopback model execution (`apple_foundation`,
    /// `127.0.0.0/8`, `localhost`, `[::1]`). Raw prompts never cross a network link.
    Edge,
    /// Private LAN, private Tailscale tailnet, or enrolled workspace compute-node
    /// (`runner_nodes`) advertising `inference:*` capabilities.
    Mesh,
}

impl LocalModelLocality {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Edge => "edge",
            Self::Mesh => "mesh",
        }
    }
}

impl fmt::Display for LocalModelLocality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Descriptor for a local model capability advertised by an enrolled compute node
/// (`runner_nodes.capabilities`), consumable by workflows and Eval Lab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshLocalModelOffer {
    pub node_id: String,
    pub node_name: String,
    pub os: String,
    pub arch: String,
    /// Normalized local provider kind (`"mlx"`, `"ollama"`, `"openai_compat"`).
    pub provider_kind: String,
    /// Advertised model identifier (e.g. `"qwen2.5-coder:32b"`), or `None` when the node
    /// advertises a runtime-wide capability such as `"inference:mlx"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// Canonical capability selector matched by the Plane 2 node scheduler
    /// (e.g. `"inference:mlx"` or `"inference:ollama:qwen2.5-coder:32b"`).
    pub capability: String,
    /// Always [`LocalModelLocality::Mesh`] for compute-node advertised inference endpoints.
    pub locality: LocalModelLocality,
    /// Node-reported Tailscale tailnet addresses, if enrolled on a private tailnet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tailscale_addrs: Vec<String>,
    /// Free execution slots currently available on the compute node.
    pub available_slots: i32,
    /// `true` when the node is `"active"`, non-revoked, within the 45s heartbeat window,
    /// not paused on battery (`ac_only && battery`), and has `available_slots > 0`.
    pub schedulable: bool,
}

fn parse_http_scheme_and_host(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim().split('#').next().unwrap_or_default();
    let (scheme, rest) = raw.split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return None;
    }
    let without_query = rest.split('?').next().unwrap_or_default();
    let authority = without_query.split('/').next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        let end = bracketed.find(']')?;
        &bracketed[..end]
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let trimmed = host.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    Some((scheme_lower, trimmed))
}

fn unmap_ip(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(addr, IpAddr::V4),
        v4 => v4,
    }
}

fn in_v4_cidr(addr: Ipv4Addr, net: [u8; 4], prefix_bits: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - prefix_bits).unwrap_or(0);
    (u32::from(addr) & mask) == (u32::from(Ipv4Addr::from(net)) & mask)
}

fn in_v6_prefix16(addr: Ipv6Addr, first_segment: u16, prefix_bits: u32) -> bool {
    let mask = u16::MAX.checked_shl(16 - prefix_bits).unwrap_or(0);
    (addr.segments()[0] & mask) == (first_segment & mask)
}

fn is_forbidden_ip(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_multicast() || in_v4_cidr(v4, [169, 254, 0, 0], 16)
        }
        IpAddr::V6(v6) => {
            v6.is_unspecified() || v6.is_multicast() || in_v6_prefix16(v6, 0xfe80, 10)
        }
    }
}

fn is_metadata_host(host: &str) -> bool {
    host == "metadata"
        || host == "metadata.google.internal"
        || host.ends_with(".metadata.google.internal")
}

/// Whether `base_url` targets a strict on-device loopback endpoint
/// (`127.0.0.0/8`, `[::1]`, `localhost`, or `*.localhost`).
#[must_use]
pub fn is_edge_loopback_url(base_url: &str) -> bool {
    if is_loopback_url(base_url) {
        return true;
    }
    let Some((_, host)) = parse_http_scheme_and_host(base_url) else {
        return false;
    };
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| unmap_ip(ip).is_loopback())
}

/// Whether `base_url` targets a private Tailscale tailnet endpoint (`100.64.0.0/10`,
/// Tailscale IPv6 ULA `fd7a:115c:a1e0::/48`, or `*.ts.net`).
#[must_use]
pub fn is_private_tailnet_url(base_url: &str) -> bool {
    let Some((_, host)) = parse_http_scheme_and_host(base_url) else {
        return false;
    };
    if is_metadata_host(&host) {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = unmap_ip(ip);
        if is_forbidden_ip(ip) {
            return false;
        }
        return match ip {
            IpAddr::V4(v4) => in_v4_cidr(v4, [100, 64, 0, 0], 10),
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
            }
        };
    }
    host.ends_with(".ts.net") && host.len() > ".ts.net".len()
}

/// Whether `base_url` targets a private LAN or private Tailscale mesh host
/// (RFC1918, Tailscale CGNAT, IPv6 ULA `fc00::/7`, `*.ts.net`, `*.local`,
/// or `host.docker.internal`), excluding loopback and public internet addresses.
#[must_use]
pub fn is_private_mesh_url(base_url: &str) -> bool {
    if is_edge_loopback_url(base_url) {
        return false;
    }
    let Some((_, host)) = parse_http_scheme_and_host(base_url) else {
        return false;
    };
    if is_metadata_host(&host) {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let ip = unmap_ip(ip);
        if is_forbidden_ip(ip) || ip.is_loopback() {
            return false;
        }
        return match ip {
            IpAddr::V4(v4) => {
                in_v4_cidr(v4, [10, 0, 0, 0], 8)
                    || in_v4_cidr(v4, [172, 16, 0, 0], 12)
                    || in_v4_cidr(v4, [192, 168, 0, 0], 16)
                    || in_v4_cidr(v4, [100, 64, 0, 0], 10)
            }
            IpAddr::V6(v6) => in_v6_prefix16(v6, 0xfc00, 7),
        };
    }
    host == "host.docker.internal"
        || (host.ends_with(".local") && host.len() > ".local".len())
        || (host.ends_with(".ts.net") && host.len() > ".ts.net".len())
}

/// Classifies a configured provider `(kind, base_url)` into [`LocalModelLocality::Edge`]
/// or [`LocalModelLocality::Mesh`], returning `None` if `base_url` points to a non-local
/// remote/cloud internet endpoint or an invalid/forbidden host.
///
/// - `apple_foundation` (on empty or loopback `base_url`) and any loopback URL
///   (`127.0.0.1`, `localhost`, `[::1]`) -> `Some(LocalModelLocality::Edge)`.
/// - Private LAN / Tailscale providers -> `Some(LocalModelLocality::Mesh)`.
/// - Remote public HTTPS endpoints (e.g. `https://api.openai.com/v1`) -> `None`.
#[must_use]
pub fn classify_provider_locality(kind: &str, base_url: &str) -> Option<LocalModelLocality> {
    let trimmed_kind = kind.trim();
    let trimmed_url = base_url.trim();

    if trimmed_kind.eq_ignore_ascii_case(KIND_APPLE_FOUNDATION) {
        if trimmed_url.is_empty() || is_edge_loopback_url(trimmed_url) {
            return Some(LocalModelLocality::Edge);
        }
        if is_private_mesh_url(trimmed_url) {
            return Some(LocalModelLocality::Mesh);
        }
        return None;
    }

    if is_edge_loopback_url(trimmed_url) {
        return Some(LocalModelLocality::Edge);
    }
    if is_private_mesh_url(trimmed_url) {
        return Some(LocalModelLocality::Mesh);
    }
    None
}

/// Enforces Local-Only privacy locks against an execution target's [`LocalModelLocality`].
///
/// Accepts either `LocalModelLocality` directly or `Option<LocalModelLocality>` (where `None`
/// represents a non-local remote/cloud endpoint):
/// - When `local_only_locked == false`, all targets are permitted.
/// - When `local_only_locked == true`:
///   - `Some(LocalModelLocality::Edge)` is always permitted.
///   - `Some(LocalModelLocality::Mesh)` is permitted only when `allow_mesh_on_private_tailnet`
///     is `true`.
///   - `None` (cloud / public remote endpoint) is always rejected fail-closed.
pub fn validate_local_only_privacy_target(
    locality: impl Into<Option<LocalModelLocality>>,
    local_only_locked: bool,
    allow_mesh_on_private_tailnet: bool,
) -> Result<(), AppError> {
    if !local_only_locked {
        return Ok(());
    }
    match locality.into() {
        Some(LocalModelLocality::Edge) => Ok(()),
        Some(LocalModelLocality::Mesh) if allow_mesh_on_private_tailnet => Ok(()),
        Some(LocalModelLocality::Mesh) => Err(AppError::conflict(
            "local-only privacy lock is active: mesh model endpoints require private tailnet mesh execution to be enabled; use an on-device edge model",
        )),
        None => Err(AppError::conflict(
            "local-only privacy lock is active: non-local remote or cloud endpoints are not permitted",
        )),
    }
}

/// Validates a [`Provider`] against an active Local-Only privacy lock, ensuring remote public
/// HTTPS `openai_compat` endpoints never receive raw prompts from privacy-locked sessions/spaces.
pub fn validate_local_only_provider(
    provider: &Provider,
    local_only_locked: bool,
    allow_mesh_on_private_tailnet: bool,
) -> Result<Option<LocalModelLocality>, AppError> {
    let locality = classify_provider_locality(&provider.kind, &provider.base_url);
    validate_local_only_privacy_target(locality, local_only_locked, allow_mesh_on_private_tailnet)?;
    Ok(locality)
}

/// Parses an enrolled compute node capability token (`inference:<kind>` or
/// `inference:<kind>:<model_id>`) into `(normalized_provider_kind, optional_model_id)`.
///
/// Preserves colons inside model tags such as `"inference:ollama:qwen2.5-coder:32b"`.
#[must_use]
pub fn parse_inference_capability(capability: &str) -> Option<(String, Option<String>)> {
    let trimmed = capability.trim();
    if trimmed.len() <= "inference:".len() {
        return None;
    }
    let (prefix, rest) = trimmed.split_at_checked("inference:".len())?;
    if !prefix.eq_ignore_ascii_case("inference:") {
        return None;
    }

    let (raw_kind, raw_model) = match rest.split_once(':') {
        Some((k, m)) => {
            let model = m.trim();
            if model.is_empty() {
                return None;
            }
            let normalized_model = if model == "*" {
                None
            } else {
                Some(model.to_owned())
            };
            (k.trim(), normalized_model)
        }
        None => (rest.trim(), None),
    };

    let provider_kind = match raw_kind.to_ascii_lowercase().as_str() {
        KIND_MLX => KIND_MLX.to_owned(),
        KIND_OLLAMA => KIND_OLLAMA.to_owned(),
        KIND_OPENAI_COMPAT | "llama_cpp" | "llama.cpp" | "llamacpp" | "lmstudio" | "lm_studio" => {
            KIND_OPENAI_COMPAT.to_owned()
        }
        _ => return None,
    };

    Some((provider_kind, raw_model))
}

/// Job routing requires a concrete, canonical offer. Discovery may also
/// contain runtime-wide selectors, which cannot authorize an arbitrary model.
#[must_use]
pub fn mesh_inference_model(capability: &str) -> Option<String> {
    let (kind, model) = parse_inference_capability(capability)?;
    let model = model?;
    if capability != format!("inference:{kind}:{model}")
        || matches!(
            model.to_ascii_lowercase().as_str(),
            "apple_foundation" | "apple-foundation" | "foundation"
        )
        || model.contains(['*', '\n', '\r'])
    {
        return None;
    }
    Some(model)
}

fn is_node_schedulable_for_inference(node: &RunnerNode, now: DateTime<Utc>) -> bool {
    if node.revoked_at.is_some() || node.state.trim() != "active" {
        return false;
    }
    if node.ac_only && node.power_state.trim().eq_ignore_ascii_case("battery") {
        return false;
    }
    if node.active_slots >= node.slot_limit {
        return false;
    }
    let cutoff = now - Duration::seconds(NODE_HEARTBEAT_STALE_SECS);
    node.last_heartbeat_at.is_some_and(|hb| hb > cutoff)
}

/// Converts enrolled `runner_nodes` rows and their advertised `inference:*` capabilities
/// into [`MeshLocalModelOffer`] descriptors for workflows and Eval Lab.
#[must_use]
pub fn discover_mesh_local_models(
    nodes: &[RunnerNode],
    now: DateTime<Utc>,
) -> Vec<MeshLocalModelOffer> {
    let mut offers = Vec::new();
    let mut seen: HashSet<(String, String, Option<String>)> = HashSet::new();

    for node in nodes {
        if node.revoked_at.is_some() {
            continue;
        }
        let available_slots = node.slot_limit.saturating_sub(node.active_slots).max(0);
        let schedulable = is_node_schedulable_for_inference(node, now);

        for raw_cap in &node.capabilities {
            let Some((provider_kind, model_id)) = parse_inference_capability(raw_cap) else {
                continue;
            };
            let canonical_cap = match &model_id {
                Some(m) => format!("inference:{provider_kind}:{m}"),
                None => format!("inference:{provider_kind}"),
            };
            let dedup_key = (node.id.clone(), provider_kind.clone(), model_id.clone());
            if !seen.insert(dedup_key) {
                continue;
            }

            offers.push(MeshLocalModelOffer {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                os: node.os.clone(),
                arch: node.arch.clone(),
                provider_kind,
                model_id,
                capability: canonical_cap,
                locality: LocalModelLocality::Mesh,
                tailscale_addrs: node.tailscale_addrs.clone(),
                available_slots,
                schedulable,
            });
        }
    }

    offers.sort_by(|a, b| {
        b.schedulable
            .cmp(&a.schedulable)
            .then_with(|| b.available_slots.cmp(&a.available_slots))
            .then_with(|| a.node_id.cmp(&b.node_id))
            .then_with(|| a.provider_kind.cmp(&b.provider_kind))
            .then_with(|| a.model_id.cmp(&b.model_id))
    });
    offers
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn sample_runner_node(id: &str, capabilities: Vec<&str>, now: DateTime<Utc>) -> RunnerNode {
        RunnerNode {
            labels: vec![],
            id: id.into(),
            workspace_id: Uuid::nil(),
            name: format!("Node {id}"),
            hostname: format!("{id}.ts.net"),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends: vec!["microvm".into(), "local".into()],
            capabilities: capabilities.into_iter().map(str::to_owned).collect(),
            slot_limit: 4,
            active_slots: 1,
            power_state: "ac".into(),
            ac_only: true,
            state: "active".into(),
            tailscale_addrs: vec!["100.64.10.20".into()],
            disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
            token_hash: vec![0_u8; 32],
            enrolled_at: now - Duration::minutes(5),
            last_heartbeat_at: Some(now - Duration::seconds(5)),
            revoked_at: None,
        }
    }

    #[test]
    fn classifies_edge_vs_mesh_vs_remote_providers() {
        // Edge: apple_foundation and loopback hosts (127.0.0.1, localhost, [::1]).
        assert_eq!(
            classify_provider_locality(KIND_APPLE_FOUNDATION, ""),
            Some(LocalModelLocality::Edge)
        );
        assert_eq!(
            classify_provider_locality(KIND_APPLE_FOUNDATION, "http://127.0.0.1:51234/v1"),
            Some(LocalModelLocality::Edge)
        );
        assert_eq!(
            classify_provider_locality(KIND_OLLAMA, "http://127.0.0.1:11434/v1"),
            Some(LocalModelLocality::Edge)
        );
        assert_eq!(
            classify_provider_locality(KIND_MLX, "http://localhost:8080/v1"),
            Some(LocalModelLocality::Edge)
        );
        assert_eq!(
            classify_provider_locality(KIND_OPENAI_COMPAT, "http://[::1]:8000/v1"),
            Some(LocalModelLocality::Edge)
        );

        // Mesh: RFC1918 LAN, mDNS .local, Tailscale CGNAT 100.64.0.0/10, and *.ts.net.
        assert_eq!(
            classify_provider_locality(KIND_OLLAMA, "http://192.168.1.50:11434/v1"),
            Some(LocalModelLocality::Mesh)
        );
        assert_eq!(
            classify_provider_locality(KIND_MLX, "http://mac-studio.local:8080/v1"),
            Some(LocalModelLocality::Mesh)
        );
        assert_eq!(
            classify_provider_locality(KIND_OLLAMA, "http://100.88.12.4:11434/v1"),
            Some(LocalModelLocality::Mesh)
        );
        assert_eq!(
            classify_provider_locality(KIND_OPENAI_COMPAT, "https://gpu-box.tailnet.ts.net/v1"),
            Some(LocalModelLocality::Mesh)
        );
        assert!(is_private_tailnet_url("http://100.88.12.4:11434/v1"));
        assert!(is_private_tailnet_url("https://gpu-box.tailnet.ts.net/v1"));
        assert!(!is_private_tailnet_url("http://192.168.1.50:11434/v1"));

        // Non-local remote/cloud or forbidden metadata hosts return None.
        assert_eq!(
            classify_provider_locality(KIND_OPENAI_COMPAT, "https://api.openai.com/v1"),
            None
        );
        assert_eq!(
            classify_provider_locality(KIND_OPENAI_COMPAT, "https://openrouter.ai/api/v1"),
            None
        );
        assert_eq!(
            classify_provider_locality(KIND_APPLE_FOUNDATION, "https://evil.example.com/v1"),
            None
        );
        assert_eq!(
            classify_provider_locality(KIND_OLLAMA, "http://169.254.169.254/latest/meta-data"),
            None
        );
    }

    #[test]
    fn enforces_local_only_privacy_lock_fail_closed() {
        // Unlocked scope allows Edge, Mesh, and remote cloud endpoints.
        assert!(validate_local_only_privacy_target(LocalModelLocality::Edge, false, false).is_ok());
        assert!(validate_local_only_privacy_target(LocalModelLocality::Mesh, false, false).is_ok());
        assert!(validate_local_only_privacy_target(None, false, false).is_ok());

        // Locked scope always permits Edge.
        assert!(validate_local_only_privacy_target(LocalModelLocality::Edge, true, false).is_ok());
        assert!(validate_local_only_privacy_target(LocalModelLocality::Edge, true, true).is_ok());

        // Locked scope permits Mesh ONLY when allow_mesh_on_private_tailnet is enabled.
        assert!(validate_local_only_privacy_target(LocalModelLocality::Mesh, true, false).is_err());
        assert!(validate_local_only_privacy_target(LocalModelLocality::Mesh, true, true).is_ok());

        // Locked scope NEVER permits non-local remote/cloud endpoints even if mesh is allowed!
        assert!(validate_local_only_privacy_target(None, true, false).is_err());
        assert!(validate_local_only_privacy_target(None, true, true).is_err());
    }

    #[test]
    fn mesh_inference_preserves_model_tags_and_rejects_apple_and_broad_selectors() {
        assert_eq!(
            mesh_inference_model("inference:ollama:qwen:32b").as_deref(),
            Some("qwen:32b")
        );
        for cap in [
            "inference:mlx",
            "inference:mlx:*",
            "inference:apple_foundation:model",
            "inference:openai_compat:foundation",
            "inference:ollama:apple_foundation",
            "123456789🦀",
        ] {
            assert!(mesh_inference_model(cap).is_none(), "{cap}");
        }
    }

    #[test]
    fn parses_inference_capabilities_and_discovers_mesh_local_model_offers() {
        assert_eq!(
            parse_inference_capability("inference:mlx"),
            Some(("mlx".into(), None))
        );
        assert_eq!(
            parse_inference_capability("inference:ollama:qwen2.5-coder:32b"),
            Some(("ollama".into(), Some("qwen2.5-coder:32b".into())))
        );
        assert_eq!(
            parse_inference_capability("inference:ollama:*"),
            Some(("ollama".into(), None))
        );
        assert_eq!(
            parse_inference_capability("inference:llamacpp:DeepSeek-R1-Distill-Qwen-14B"),
            Some((
                "openai_compat".into(),
                Some("DeepSeek-R1-Distill-Qwen-14B".into())
            ))
        );
        assert_eq!(parse_inference_capability("vm:mac"), None);
        assert_eq!(parse_inference_capability("inference:"), None);
        assert_eq!(parse_inference_capability("inference:ollama:"), None);
        assert_eq!(parse_inference_capability("inference:unknown:foo"), None);

        let now = Utc::now();
        let active_studio = sample_runner_node(
            "mac-studio-1",
            vec![
                "apple_hv",
                "inference:mlx",
                "inference:ollama:qwen2.5-coder:32b",
                "inference:ollama:qwen2.5-coder:32b", // duplicate must be deduplicated
            ],
            now,
        );

        let mut battery_laptop = sample_runner_node(
            "mac-laptop-1",
            vec!["inference:mlx:mlx-community/Llama-3.3-70B-4bit"],
            now,
        );
        battery_laptop.power_state = "battery".into(); // ac_only = true -> not currently schedulable

        let mut revoked_node =
            sample_runner_node("revoked-1", vec!["inference:ollama:phi4:14b"], now);
        revoked_node.revoked_at = Some(now);

        let offers =
            discover_mesh_local_models(&[battery_laptop, active_studio, revoked_node], now);
        assert_eq!(offers.len(), 3);

        // Schedulable studio offers sort ahead of battery-paused laptop offer.
        assert_eq!(offers[0].node_id, "mac-studio-1");
        assert_eq!(offers[0].provider_kind, "mlx");
        assert_eq!(offers[0].model_id, None);
        assert_eq!(offers[0].capability, "inference:mlx");
        assert_eq!(offers[0].locality, LocalModelLocality::Mesh);
        assert_eq!(offers[0].available_slots, 3);
        assert!(offers[0].schedulable);

        assert_eq!(offers[1].node_id, "mac-studio-1");
        assert_eq!(offers[1].provider_kind, "ollama");
        assert_eq!(offers[1].model_id.as_deref(), Some("qwen2.5-coder:32b"));
        assert_eq!(offers[1].capability, "inference:ollama:qwen2.5-coder:32b");
        assert!(offers[1].schedulable);

        assert_eq!(offers[2].node_id, "mac-laptop-1");
        assert_eq!(offers[2].provider_kind, "mlx");
        assert_eq!(
            offers[2].model_id.as_deref(),
            Some("mlx-community/Llama-3.3-70B-4bit")
        );
        assert!(!offers[2].schedulable);
    }
}
