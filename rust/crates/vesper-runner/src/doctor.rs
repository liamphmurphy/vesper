//! Runtime health diagnostics and safe idempotent repair actions (`vesper doctor`
//! and `GET /api/v1/doctor`, `POST /api/v1/doctor/repair`).
//!
//! Port of `server/internal/doctor/doctor.go`.

use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::heartbeat;

pub const STATUS_OK: &str = "ok";
pub const STATUS_WARN: &str = "warn";
pub const STATUS_ERROR: &str = "error";

/// A single diagnostic check returned by `vesper doctor` and the Runtime Health Popover
/// (Go `doctor.Check`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub id: String,
    pub name: String,
    pub category: String,
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repair_action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repair_label: String,
}

/// Aggregates all runtime health checks into a single snapshot (Go `doctor.Report`).
///
/// Preserves the exact wire JSON key `go_version` expected by the Swift macOS app
/// (`DoctorReport` in `rust/vesper-client/domain-api-schemas.yaml`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub overall: String,
    pub checked_at: DateTime<Utc>,
    pub host_os: String,
    #[serde(rename = "go_version")]
    pub go_version: String,
    pub checks: Vec<Check>,
}

/// Rolls up individual check statuses into the worst status (Go `doctor.ComputeOverall`).
pub fn compute_overall(checks: &[Check]) -> &'static str {
    let mut overall = STATUS_OK;
    for c in checks {
        match c.status.as_str() {
            STATUS_ERROR => return STATUS_ERROR,
            STATUS_WARN => overall = STATUS_WARN,
            _ => {}
        }
    }
    overall
}

/// Summary of the workspace's Messaging Bridge config for [`BridgeInspector`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeConfigSummary {
    pub enabled: bool,
    pub transport: String,
    pub allowlisted_count: usize,
}

/// Transport readiness reported by [`BridgeInspector::health`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BridgeTransportHealth {
    pub name: String,
    pub available: bool,
    pub detail: String,
}

/// Optional messaging-bridge hook so `vesper-runner` does not depend on `vesper-comms`.
pub trait BridgeInspector: Send + Sync {
    fn get_config(&self, ws_id: Uuid) -> BoxFuture<'_, Result<BridgeConfigSummary, String>>;
    fn health(&self) -> BoxFuture<'_, Vec<BridgeTransportHealth>>;
    fn sync_needs_you(&self) -> BoxFuture<'_, Result<(), String>>;
}

/// Local network discovery snapshot (matching Go `companion.NetworkInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkInfo {
    pub lan_addresses: Vec<String>,
    pub tailscale_addresses: Vec<String>,
    pub tailscale_dns: String,
}

/// Runs live diagnostics and safe repair actions against Vesper's runtime (Go `doctor.Service`).
pub struct Service {
    pool: Option<PgPool>,
    bridge: Option<Arc<dyn BridgeInspector>>,
    heartbeat: Option<Arc<heartbeat::Service>>,
}

impl Service {
    pub fn new(
        pool: Option<PgPool>,
        bridge: Option<Arc<dyn BridgeInspector>>,
        heartbeat: Option<Arc<heartbeat::Service>>,
    ) -> Self {
        Self {
            pool,
            bridge,
            heartbeat,
        }
    }

    /// Executes all 6 runtime health checks for a workspace (`ws_id` may be
    /// `Uuid::nil()` when invoked from standalone CLI mode).
    pub async fn run(&self, ws_id: Uuid) -> Report {
        let checks = vec![
            self.check_postgres().await,
            self.check_vm_runtime(),
            self.check_local_models(ws_id).await,
            self.check_tailscale().await,
            self.check_messaging_bridge(ws_id).await,
            self.check_heartbeat(ws_id).await,
        ];
        Report {
            overall: compute_overall(&checks).to_string(),
            checked_at: Utc::now(),
            host_os: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
            go_version: format!("rust-{}", env!("CARGO_PKG_VERSION")),
            checks,
        }
    }

    /// Runs a safe, idempotent repair/re-seed action and returns a refreshed [`Report`]
    /// along with a human-readable summary message.
    pub async fn repair(&self, ws_id: Uuid, action: &str) -> Result<(Report, String), String> {
        match action.trim() {
            "reseed_defaults" => {
                if let Some(pool) = &self.pool
                    && ws_id != Uuid::nil()
                {
                    sqlx::query(
                        "INSERT INTO heartbeat_configs (workspace_id) VALUES ($1) \
                         ON CONFLICT (workspace_id) DO NOTHING",
                    )
                    .bind(ws_id)
                    .execute(pool)
                    .await
                    .map_err(|e| format!("reseed heartbeat_configs: {e}"))?;

                    sqlx::query(
                        "INSERT INTO messaging_bridge_configs (workspace_id) VALUES ($1) \
                         ON CONFLICT (workspace_id) DO NOTHING",
                    )
                    .bind(ws_id)
                    .execute(pool)
                    .await
                    .map_err(|e| format!("reseed messaging_bridge_configs: {e}"))?;
                }
                let rep = self.run(ws_id).await;
                Ok((
                    rep,
                    "Re-seeded default workspace runtime configs.".to_string(),
                ))
            }
            "sync_needs_you" => {
                if let Some(bridge) = &self.bridge {
                    bridge
                        .sync_needs_you()
                        .await
                        .map_err(|e| format!("sync needs_you: {e}"))?;
                }
                let rep = self.run(ws_id).await;
                Ok((
                    rep,
                    "Synchronized Needs You items with Messaging Bridge.".to_string(),
                ))
            }
            "run_heartbeat" => {
                if let Some(hb) = &self.heartbeat
                    && ws_id != Uuid::nil()
                {
                    hb.run_check(ws_id)
                        .await
                        .map_err(|e| format!("run heartbeat: {e}"))?;
                }
                let rep = self.run(ws_id).await;
                Ok((rep, "Evaluated Heartbeat Digest snapshot.".to_string()))
            }
            "refresh_network" => {
                let _ = discover_network().await;
                let rep = self.run(ws_id).await;
                Ok((
                    rep,
                    "Refreshed Tailscale and LAN network discovery.".to_string(),
                ))
            }
            other => Err(format!("unknown repair action {other:?}")),
        }
    }

    async fn check_postgres(&self) -> Check {
        let mut c = Check {
            id: "postgres".to_string(),
            name: "Postgres & Schema".to_string(),
            category: "database".to_string(),
            ..Check::default()
        };
        let Some(pool) = &self.pool else {
            c.status = STATUS_WARN.to_string();
            c.summary = "No database pool attached".to_string();
            c.detail =
                "Set DATABASE_URL or start Vesper in app/serve mode to inspect embedded Postgres."
                    .to_string();
            return c;
        };
        let start = Instant::now();
        let ping_res = tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool),
        )
        .await;
        match ping_res {
            Err(_) => {
                c.status = STATUS_ERROR.to_string();
                c.summary = "Postgres unreachable".to_string();
                c.detail = "timed out after 2s".to_string();
                return c;
            }
            Ok(Err(e)) => {
                c.status = STATUS_ERROR.to_string();
                c.summary = "Postgres unreachable".to_string();
                c.detail = e.to_string();
                return c;
            }
            Ok(Ok(_)) => {}
        }
        let latency_ms = start.elapsed().as_millis();
        let ver_res = tokio::time::timeout(
            Duration::from_secs(2),
            sqlx::query_scalar::<_, i64>(
                "SELECT COALESCE(MAX(version_id), 0) FROM goose_db_version WHERE is_applied = TRUE",
            )
            .fetch_one(pool),
        )
        .await;
        let latest_version = match ver_res {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                c.status = STATUS_ERROR.to_string();
                c.summary = "Schema version query failed".to_string();
                c.detail = e.to_string();
                return c;
            }
            Err(_) => {
                c.status = STATUS_ERROR.to_string();
                c.summary = "Schema version query failed".to_string();
                c.detail = "timed out after 2s".to_string();
                return c;
            }
        };
        c.status = STATUS_OK.to_string();
        c.summary = format!("Connected ({latency_ms}ms) · migration v{latest_version}");
        c
    }

    fn check_vm_runtime(&self) -> Check {
        let backend = std::env::var("RUNNER_BACKEND")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "auto".to_string());
        let mut c = Check {
            id: "vm_runtime".to_string(),
            name: "Runner & MicroVM Image".to_string(),
            category: "runtime".to_string(),
            status: STATUS_OK.to_string(),
            summary: format!("Backend: {backend}"),
            ..Check::default()
        };
        if let Ok(vm_dir) = std::env::var("VESPER_VM_IMAGE_DIR") {
            let trimmed = vm_dir.trim();
            if !trimmed.is_empty() {
                match std::fs::metadata(trimmed) {
                    Ok(_) => {
                        c.detail = format!("MicroVM image directory present at {trimmed}");
                    }
                    Err(err) => {
                        c.status = STATUS_WARN.to_string();
                        c.summary = format!("Backend: {backend} (VM image dir missing)");
                        c.detail =
                            format!("Configured VESPER_VM_IMAGE_DIR {trimmed:?} not found: {err}");
                    }
                }
            }
        }
        c
    }

    async fn check_local_models(&self, ws_id: Uuid) -> Check {
        let mut c = Check {
            id: "local_models".to_string(),
            name: "Local Models (Ollama / MLX)".to_string(),
            category: "runtime".to_string(),
            ..Check::default()
        };
        if let Some(pool) = &self.pool
            && ws_id != Uuid::nil()
        {
            match sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM local_model_providers WHERE workspace_id = $1 AND enabled = TRUE",
            )
            .bind(ws_id)
            .fetch_one(pool)
            .await
            {
                Ok(count) if count > 0 => {
                    c.status = STATUS_OK.to_string();
                    c.summary = format!("{count} local provider(s) configured");
                    return c;
                }
                Ok(_) => {}
                Err(err) => {
                    c.status = STATUS_ERROR.to_string();
                    c.summary = "Local model provider query failed".to_string();
                    c.detail = err.to_string();
                    return c;
                }
            }
        }
        // Quick non-blocking local Ollama probe (250ms timeout).
        if let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_millis(250))
            .build()
            && let Ok(resp) = client.get("http://127.0.0.1:11434/api/tags").send().await
            && resp.status().is_success()
        {
            c.status = STATUS_OK.to_string();
            c.summary = "Local Ollama reachable on 127.0.0.1:11434".to_string();
            return c;
        }
        c.status = STATUS_WARN.to_string();
        c.summary = "No local Ollama/MLX provider detected".to_string();
        c.detail =
            "Optional: start Ollama or MLX and add it in Settings → Local Models.".to_string();
        c
    }

    async fn check_tailscale(&self) -> Check {
        let mut c = Check {
            id: "tailscale".to_string(),
            name: "Tailscale & Companion Network".to_string(),
            category: "network".to_string(),
            repair_action: "refresh_network".to_string(),
            repair_label: "Re-probe".to_string(),
            ..Check::default()
        };
        let net_info = discover_network().await;
        if !net_info.tailscale_dns.trim().is_empty() {
            c.status = STATUS_OK.to_string();
            c.summary = format!("Tailscale MagicDNS: {}", net_info.tailscale_dns.trim());
            return c;
        }
        if let Some(first_lan) = net_info.lan_addresses.first() {
            c.status = STATUS_OK.to_string();
            c.summary = format!("LAN reachable ({first_lan})");
            c.detail = "Tailscale not active; iOS Companion can still connect over local Wi-Fi."
                .to_string();
            return c;
        }
        c.status = STATUS_WARN.to_string();
        c.summary = "Loopback only (no Tailscale or LAN IP detected)".to_string();
        c
    }

    async fn check_messaging_bridge(&self, ws_id: Uuid) -> Check {
        let mut c = Check {
            id: "messaging_bridge".to_string(),
            name: "Messaging Bridge".to_string(),
            category: "integrations".to_string(),
            repair_action: "sync_needs_you".to_string(),
            repair_label: "Sync Now".to_string(),
            ..Check::default()
        };
        let Some(bridge) = &self.bridge else {
            c.status = STATUS_WARN.to_string();
            c.summary = "Messaging Bridge inactive".to_string();
            return c;
        };
        if ws_id == Uuid::nil() {
            c.status = STATUS_WARN.to_string();
            c.summary = "Messaging Bridge inactive".to_string();
            return c;
        }
        let cfg = match bridge.get_config(ws_id).await {
            Ok(cfg) => cfg,
            Err(err) => {
                c.status = STATUS_WARN.to_string();
                c.summary = "Could not load Messaging Bridge config".to_string();
                c.detail = err;
                return c;
            }
        };
        if !cfg.enabled {
            c.status = STATUS_OK.to_string();
            c.summary = format!("Disabled ({})", cfg.transport);
            c.detail =
                "Enable in Settings → Messaging Bridge when you want iMessage or Signal triage."
                    .to_string();
            return c;
        }
        let health_list = bridge.health().await;
        if let Some(m) = health_list.into_iter().find(|h| h.name == cfg.transport)
            && !m.available
        {
            c.status = STATUS_WARN.to_string();
            c.summary = format!("{} enabled, transport not ready", cfg.transport);
            c.detail = m.detail;
            return c;
        }
        c.status = STATUS_OK.to_string();
        c.summary = format!(
            "{} ready · {} allowlisted sender(s)",
            cfg.transport, cfg.allowlisted_count
        );
        c
    }

    async fn check_heartbeat(&self, ws_id: Uuid) -> Check {
        let mut c = Check {
            id: "heartbeat".to_string(),
            name: "Heartbeat Digest".to_string(),
            category: "integrations".to_string(),
            repair_action: "run_heartbeat".to_string(),
            repair_label: "Run Check".to_string(),
            ..Check::default()
        };
        let Some(hb) = &self.heartbeat else {
            c.status = STATUS_WARN.to_string();
            c.summary = "Heartbeat service inactive".to_string();
            return c;
        };
        if ws_id == Uuid::nil() {
            c.status = STATUS_WARN.to_string();
            c.summary = "Heartbeat service inactive".to_string();
            return c;
        }
        match hb.get_config(ws_id).await {
            Ok(cfg) => {
                c.status = STATUS_OK.to_string();
                c.summary = format!(
                    "Threshold {}/100 · every {}m",
                    cfg.urgency_threshold, cfg.interval_minutes
                );
                c
            }
            Err(_) => {
                c.status = STATUS_WARN.to_string();
                c.summary = "Could not load Heartbeat config".to_string();
                c.repair_action = "reseed_defaults".to_string();
                c.repair_label = "Re-seed".to_string();
                c
            }
        }
    }
}

/// Renders a compact CLI table for `vesper doctor` (Go `doctor.FormatText`).
pub fn format_text(rep: &Report) -> String {
    let mut b = String::new();
    let _ = writeln!(
        b,
        "vesper doctor — overall: {} ({}, {})",
        rep.overall.to_uppercase(),
        rep.host_os,
        rep.go_version
    );
    for c in &rep.checks {
        let icon = match c.status.as_str() {
            STATUS_WARN => "WARN",
            STATUS_ERROR => "ERR ",
            _ => "OK  ",
        };
        let _ = writeln!(b, "  [{icon}] {:<30} {}", c.name, c.summary);
        if !c.detail.is_empty() {
            let _ = writeln!(b, "         {}", c.detail);
        }
    }
    b
}

/// Renders the report as indented JSON for `vesper doctor --json` (Go `doctor.FormatJSON`).
pub fn format_json(rep: &Report) -> Result<String, serde_json::Error> {
    serde_json::to_string_pretty(rep)
}

/// Best-effort local LAN + Tailscale network discovery (matching Go `companion.DiscoverNetwork`).
pub async fn discover_network() -> NetworkInfo {
    let mut info = NetworkInfo::default();
    if let Some(ip) = primary_lan_ipv4() {
        if is_tailscale_ipv4(ip) {
            info.tailscale_addresses.push(ip.to_string());
        } else if is_private_lan_ipv4(ip) {
            info.lan_addresses.push(ip.to_string());
        }
    }
    if let Some((dns, ips)) = discover_tailscale_status().await {
        if !dns.is_empty() {
            info.tailscale_dns = dns;
        }
        for ip in ips {
            if !info.tailscale_addresses.contains(&ip) {
                info.tailscale_addresses.push(ip);
            }
        }
    }
    info.lan_addresses.sort();
    info.tailscale_addresses.sort();
    info
}

fn primary_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("1.1.1.1:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_link_local() => Some(v4),
        _ => None,
    }
}

fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

fn is_private_lan_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

async fn discover_tailscale_status() -> Option<(String, Vec<String>)> {
    let bin = find_tailscale_bin()?;
    let fut = tokio::process::Command::new(bin)
        .args(["status", "--json"])
        .output();
    let out = tokio::time::timeout(Duration::from_millis(800), fut)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    #[derive(Deserialize)]
    struct SelfNode {
        #[serde(default, rename = "DNSName")]
        dns_name: String,
        #[serde(default, rename = "TailscaleIPs")]
        tailscale_ips: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "Self")]
        self_node: Option<SelfNode>,
    }
    let parsed: Status = serde_json::from_slice(&out.stdout).ok()?;
    let node = parsed.self_node?;
    let dns = node.dns_name.trim().trim_end_matches('.').to_string();
    let ips = node
        .tailscale_ips
        .into_iter()
        .filter(|s| s.parse::<Ipv4Addr>().is_ok())
        .collect();
    Some((dns, ips))
}

fn find_tailscale_bin() -> Option<String> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join("tailscale");
            if cand.is_file() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    const MAC_APP_CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
    if Path::new(MAC_APP_CLI).is_file() {
        return Some(MAC_APP_CLI.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct FakeBridge {
        cfg: BridgeConfigSummary,
        health: Vec<BridgeTransportHealth>,
        sync_calls: AtomicUsize,
    }

    impl BridgeInspector for FakeBridge {
        fn get_config(&self, _ws_id: Uuid) -> BoxFuture<'_, Result<BridgeConfigSummary, String>> {
            let cfg = self.cfg.clone();
            Box::pin(async move { Ok(cfg) })
        }

        fn health(&self) -> BoxFuture<'_, Vec<BridgeTransportHealth>> {
            let h = self.health.clone();
            Box::pin(async move { h })
        }

        fn sync_needs_you(&self) -> BoxFuture<'_, Result<(), String>> {
            self.sync_calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn compute_overall_rolls_up_worst_status() {
        let mk = |s: &str| Check {
            status: s.to_string(),
            ..Check::default()
        };
        assert_eq!(compute_overall(&[mk(STATUS_OK), mk(STATUS_OK)]), STATUS_OK);
        assert_eq!(
            compute_overall(&[mk(STATUS_OK), mk(STATUS_WARN)]),
            STATUS_WARN
        );
        assert_eq!(
            compute_overall(&[mk(STATUS_WARN), mk(STATUS_ERROR)]),
            STATUS_ERROR
        );
    }

    #[tokio::test]
    async fn run_and_repair_without_db_and_wire_json_has_go_version() {
        let bridge = Arc::new(FakeBridge {
            cfg: BridgeConfigSummary {
                enabled: true,
                transport: "imessage".to_string(),
                allowlisted_count: 2,
            },
            health: vec![BridgeTransportHealth {
                name: "imessage".to_string(),
                available: true,
                detail: String::new(),
            }],
            sync_calls: AtomicUsize::new(0),
        });
        let svc = Service::new(None, Some(bridge.clone()), None);
        let ws = Uuid::new_v4();

        let rep = svc.run(ws).await;
        assert_eq!(rep.checks.len(), 6);
        let pg = rep.checks.iter().find(|c| c.id == "postgres").unwrap();
        assert_eq!(pg.status, STATUS_WARN);
        let br = rep
            .checks
            .iter()
            .find(|c| c.id == "messaging_bridge")
            .unwrap();
        assert_eq!(br.status, STATUS_OK);
        assert!(br.summary.contains("2 allowlisted sender(s)"));

        // Verify wire JSON preserves `go_version` for Swift DoctorReport compatibility.
        let json_str = format_json(&rep).unwrap();
        let val: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert!(val.get("go_version").is_some(), "{json_str}");
        assert!(val.get("runtime_version").is_none(), "{json_str}");

        let text = format_text(&rep);
        assert!(text.contains("vesper doctor"));
        assert!(text.contains("Postgres & Schema"));

        // Repair actions: sync_needs_you, reseed_defaults, run_heartbeat, refresh_network, unknown.
        let (rep2, msg) = svc.repair(ws, "sync_needs_you").await.unwrap();
        assert_eq!(rep2.checks.len(), 6);
        assert!(msg.contains("Synchronized"));
        assert_eq!(bridge.sync_calls.load(Ordering::SeqCst), 1);

        let (_, msg) = svc.repair(ws, "reseed_defaults").await.unwrap();
        assert!(msg.contains("Re-seeded"));

        let (_, msg) = svc.repair(ws, "run_heartbeat").await.unwrap();
        assert!(msg.contains("Heartbeat"));

        let (_, msg) = svc.repair(ws, "refresh_network").await.unwrap();
        assert!(msg.contains("Tailscale"));

        let err = svc.repair(ws, "bogus").await.unwrap_err();
        assert!(err.contains("unknown repair action"));
    }

    #[tokio::test]
    async fn run_and_repair_with_database() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let ws: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('doc-rust-test', 'Doctor Rust') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO local_model_providers (workspace_id, name, kind, base_url, enabled) \
             VALUES ($1, 'Local Ollama', 'ollama', 'http://127.0.0.1:11434', TRUE)",
        )
        .bind(ws)
        .execute(&db.pool)
        .await
        .unwrap();

        let hb = Arc::new(heartbeat::Service::new(Some(db.pool.clone()), None));
        let svc = Service::new(Some(db.pool.clone()), None, Some(hb));

        let rep = svc.run(ws).await;
        let pg = rep.checks.iter().find(|c| c.id == "postgres").unwrap();
        assert_eq!(pg.status, STATUS_OK, "{pg:?}");
        let lm = rep.checks.iter().find(|c| c.id == "local_models").unwrap();
        assert_eq!(lm.status, STATUS_OK, "{lm:?}");
        assert!(lm.summary.contains("1 local provider"));

        let (repaired, msg) = svc.repair(ws, "reseed_defaults").await.unwrap();
        assert!(!msg.is_empty());
        assert_eq!(repaired.checks.len(), 6);
    }
}
