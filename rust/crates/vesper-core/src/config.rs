//! Process configuration from the environment, Variable names, defaults, parsing and error
//! messages are stable so existing environments keep working.
//!
//! [`Config::from_lookup`] reads through a lookup function so tests don't
//! touch the process environment; [`Config::from_env`] is the real one.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::error::go_quote;

/// A configuration error; the message names the variable at fault.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(String);

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// HTTP listen address, e.g. `:8000` (`API_ADDR`).
    pub addr: String,
    pub database_url: String,
    pub blob: BlobConfig,
    /// `SEARCH_INDEX_DIR`: the keyword search index (a rebuildable cache of
    /// Postgres). Defaults to `search-index` beside `BLOB_DIR`, never inside
    /// it: export treats every directory there as a bucket.
    pub search_index_dir: PathBuf,
    pub seed: bool,
    pub version: String,
    /// The local user created when `SEED=false` (first boot only).
    pub local_user_name: String,
    pub local_user_email: String,
    /// Encrypts stored secrets (base64, 32 bytes). Empty = secrets disabled.
    pub secrets_key: String,
    /// Serves the person-facing API without a browser session
    /// (`VESPER_NO_SIGNIN`), for a disposable local instance. Loading refuses
    /// it unless `public_url` is a loopback address.
    pub no_sign_in: bool,
    /// Lets phones sign in and use paired device tokens (`COMPANION_ENABLED`,
    /// default on). A standalone server is already reachable and every device
    /// token is approved from a signed-in browser, so there is no listener to
    /// opt into; turning it off refuses phones and leaves CLI/desktop devices.
    pub companion_enabled: bool,
    /// How agents and browsers reach the app.
    pub public_url: String,
    /// Where the person's browser opens the app, for sign-in links.
    pub web_url: String,
    /// The Node design worker (`DESIGN_WORKER_URL`, `DESIGN_WORKER_TOKEN`).
    /// With no token, renders are unavailable.
    pub design_worker_url: String,
    pub design_worker_token: String,
    pub runner: RunnerConfig,
    /// How often open PRs are polled, in seconds (0 disables).
    pub pr_sync_interval_secs: i64,
    /// How often personal memories are consolidated, in seconds (0 disables).
    pub memory_consolidate_interval_secs: i64,
    /// Continue a main agent in a fresh session once its context reaches
    /// this many tokens (`ROLLOVER_CONTEXT_TOKENS`); 0 never rolls over.
    pub rollover_context_tokens: i64,
}

/// One model's token prices in USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ModelPrice {
    #[serde(rename = "input_per_million")]
    pub input: f64,
    #[serde(rename = "cached_input_per_million")]
    pub cached_input: f64,
    #[serde(rename = "output_per_million")]
    pub output: f64,
}

/// Configures `vesper runner`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerConfig {
    pub model_prices: HashMap<String, ModelPrice>,
    /// `microvm`, `bwrap`, `auto`, or `fake` (stand-in harnesses on the host, for tests).
    pub backend: String,
    /// MicroVM hypervisor driver (`RUNNER_VM_DRIVER`): `auto`, `vz`, `kvm`,
    /// `cloud-hypervisor`, or `firecracker`.
    pub vm_driver: String,
    /// Optional explicit Linux KVM VMM binary (`VESPER_KVM_BIN`).
    pub kvm_bin: String,
    /// Optional explicit `virtiofsd` sidecar binary (`VESPER_VIRTIOFSD_BIN`).
    pub virtiofsd_bin: String,
    pub max_concurrent: i64,
    /// How turns reach the API's `/mcp`.
    pub mcp_url: String,
    /// microvm: per-VM memory limit.
    pub memory_mb: i64,
    /// microvm: per-VM process limit, 0 = none.
    pub pids_limit: i64,
    /// fake: run workspaces.
    pub data_dir: String,
    /// fake: stand-ins for `claude` and `codex`.
    pub claude_bin: String,
    pub codex_bin: String,
    /// fake: stand-in for `agy`. Optional: without it Antigravity is
    /// unavailable on that instance.
    pub antigravity_bin: String,
    pub vm_dir: String,
    pub kernel_path: String,
    pub rootfs_path: String,
    pub cpus: i64,
    pub warm_ttl: Duration,
    /// VMs kept booted ahead of new runs (0 turns it off).
    pub spare_vms: i64,
    /// How long an idle Personal Assistant chat keeps its run and workspace.
    pub chat_idle_ttl: Duration,
    /// Bounds on how long a run waits at a provider limit.
    pub max_hold: Duration,
    pub max_hold_attempts: i64,
    /// Give ticket runs a generated repository map (`RUNNER_REPO_MAP`).
    pub repo_map: bool,
    /// Absolute folder for host-folder workspaces (microvm).
    pub host_workspaces: String,
    /// Extra root certificates every VM trusts (`RUNNER_EXTRA_CA_FILE`).
    pub extra_ca_files: Vec<String>,
    /// Ports the runner serves chats' playgrounds on.
    pub playground_ports: Vec<u16>,
    /// Stops a playground unused this long.
    pub playground_idle_ttl: Duration,
    /// How long failed/cancelled non-chat run workspaces stay on disk before
    /// automatic cleanup (`RUNNER_FAILED_WORKSPACE_TTL_H`, default 72h; 0 = keep).
    pub failed_workspace_ttl: Duration,
    /// How long a run with repeated checkpoint errors retries before abandoning
    /// its checkpoint so its workspace can be reclaimed (`RUNNER_CHECKPOINT_RETRY_TTL_H`,
    /// default 24h; 0 = unlimited).
    pub checkpoint_retry_ttl: Duration,
    /// Soft physical disk cap on `StateDir/runs/` in GiB (`RUNNER_MAX_RUNS_DISK_GB`,
    /// default 100; 0 = unlimited).
    pub max_runs_disk_gb: u64,
    /// Default sparse overlay disk size for newly created Desktop VMs in GiB
    /// (`RUNNER_DESKTOP_OVERLAY_GB`, default 4, hard max 64).
    pub desktop_overlay_gb: u64,
    /// Cap on the shared `crates.io` pull-through cache in GiB
    /// (`RUNNER_CRATES_CACHE_MAX_GB`, default 8; 0 = unlimited).
    pub crates_cache_max_gb: u64,
    /// Cap on the per-repo compiled Rust build cache (`sccache`) in GiB
    /// (`RUNNER_BUILD_CACHE_MAX_GB`, default 12; 0 = unlimited).
    pub build_cache_max_gb: u64,
    /// Max age for unreferenced build cache artifacts in days
    /// (`RUNNER_BUILD_CACHE_MAX_AGE_DAYS`, default 14; 0 = unlimited).
    pub build_cache_max_age_days: u64,
    /// Cap on the host bare git mirror cache in GiB
    /// (`RUNNER_GIT_CACHE_MAX_GB`, default 10; 0 = unlimited).
    pub git_cache_max_gb: u64,
    /// Max age for unreferenced bare git mirrors in days
    /// (`RUNNER_GIT_CACHE_MAX_AGE_DAYS`, default 30; 0 = unlimited).
    pub git_cache_max_age_days: u64,
    /// Cap on the host pull-through Git LFS object cache in GiB
    /// (`RUNNER_LFS_CACHE_MAX_GB`, default 16; 0 = unlimited).
    pub lfs_cache_max_gb: u64,
    pub macos: MacOsConfig,
}

/// Configures the host `sandbox-exec` macOS build backend (`mac`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacOsConfig {
    /// `sandbox` (default) or `off` (`RUNNER_MACOS_MODE`).
    pub mode: String,
}

/// Blob store bucket holding staged Git LFS objects awaiting push request
/// approval or auto-ship.
pub const BLOB_LFS_STAGING_BUCKET: &str = "lfs-staging";

/// Default comma-separated `BLOB_BUCKETS` list created at startup.
pub const DEFAULT_BLOB_BUCKETS: &str = "artifacts,run-logs,lfs-staging";

/// Configures the local-directory blob store: one subdirectory per bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobConfig {
    /// `BLOB_DIR`: the store's root directory.
    pub dir: PathBuf,
    pub buckets: Vec<String>,
    /// Holds uploaded artifact files (one of `buckets`).
    pub artifact_bucket: String,
}

/// Reports whether `backend` runs harnesses inside an isolated sandbox (a
/// microVM or bubblewrap sandbox) rather than unisolated host fake mode.
pub fn isolates_backend(backend: &str) -> bool {
    matches!(backend, "microvm" | "bwrap" | "auto")
}

/// Bounds `RUNNER_PLAYGROUND_PORTS`: each is a running app.
const MAX_PLAYGROUND_PORTS: usize = 20;

const PRICE_KEYS: [&str; 3] = [
    "input_per_million",
    "cached_input_per_million",
    "output_per_million",
];

impl Config {
    /// Loads configuration from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let host_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self::from_lookup(|k| std::env::var(k).ok(), host_cpus)
    }

    /// Loads configuration through `lookup` (a variable's value, or `None`
    /// when unset), sizing CPU defaults for `host_cpus` logical CPUs.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
        host_cpus: usize,
    ) -> Result<Self, ConfigError> {
        let env = Env(&lookup);
        let public_url = env.str("PUBLIC_URL", "http://localhost:8080");
        let web_url = env
            .str("WEB_URL", &public_url)
            .trim_end_matches('/')
            .to_owned();
        let mut c = Config {
            addr: env.str("API_ADDR", ":8000"),
            database_url: env.str(
                "DATABASE_URL",
                "postgres://vesper:vesper@localhost:5432/vesper?sslmode=disable",
            ),
            blob: BlobConfig {
                dir: PathBuf::from(env.str("BLOB_DIR", ".vesper-run/blobs")),
                buckets: split_list(&env.str("BLOB_BUCKETS", DEFAULT_BLOB_BUCKETS)),
                artifact_bucket: env.str("BLOB_ARTIFACT_BUCKET", "artifacts"),
            },
            search_index_dir: PathBuf::new(),
            seed: false,
            version: env.str("VESPER_VERSION", &env.str("LAZYAGENTS_VERSION", "dev")),
            local_user_name: env.str("LOCAL_USER_NAME", "Local user"),
            local_user_email: env.str("LOCAL_USER_EMAIL", "me@localhost"),
            secrets_key: env.str("SECRETS_KEY", ""),
            no_sign_in: false,
            companion_enabled: true,
            public_url,
            web_url,
            design_worker_url: env.str(
                "DESIGN_WORKER_URL",
                "http://127.0.0.1:3000/internal/designs",
            ),
            design_worker_token: env.str("DESIGN_WORKER_TOKEN", ""),
            runner: RunnerConfig::default_for(&env),
            pr_sync_interval_secs: 0,
            memory_consolidate_interval_secs: 0,
            rollover_context_tokens: 0,
        };
        c.seed = env.bool("SEED", false)?;
        c.no_sign_in = env.bool("VESPER_NO_SIGNIN", false)?;
        if c.no_sign_in && !loopback_url(&c.public_url) {
            return Err(err(format!(
                "config: VESPER_NO_SIGNIN lets anyone who reaches the API act as you; it's only for a local instance, and PUBLIC_URL={} isn't a loopback address",
                go_quote(&c.public_url)
            )));
        }
        c.companion_enabled = env.bool("COMPANION_ENABLED", true)?;
        c.runner.load(&env, host_cpus)?;
        c.pr_sync_interval_secs = env.int("PR_SYNC_INTERVAL_S", 60)?;
        c.memory_consolidate_interval_secs =
            env.int("MEMORY_CONSOLIDATE_INTERVAL_S", 6 * 60 * 60)?;
        c.rollover_context_tokens = env.int("ROLLOVER_CONTEXT_TOKENS", 0)?;
        if c.rollover_context_tokens < 0 {
            return Err(err(format!(
                "config: ROLLOVER_CONTEXT_TOKENS={} must be 0 (off) or a token count",
                c.rollover_context_tokens
            )));
        }
        c.search_index_dir = match lookup("SEARCH_INDEX_DIR").filter(|v| !v.trim().is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => default_search_index_dir(&c.blob.dir),
        };
        Ok(c)
    }
}

/// `search-index` beside the blob store (`.vesper-run/search-index` for the
/// default `.vesper-run/blobs`).
pub fn default_search_index_dir(blob_dir: &std::path::Path) -> PathBuf {
    match blob_dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("search-index"),
        _ => PathBuf::from("search-index"),
    }
}

impl RunnerConfig {
    /// The string settings, which can't fail; `load` fills in the rest.
    fn default_for(env: &Env<'_>) -> Self {
        Self {
            model_prices: HashMap::new(),
            backend: env.str("RUNNER_BACKEND", "microvm"),
            vm_driver: env.str("RUNNER_VM_DRIVER", "auto"),
            kvm_bin: env.str("VESPER_KVM_BIN", ""),
            virtiofsd_bin: env.str("VESPER_VIRTIOFSD_BIN", ""),
            max_concurrent: 0,
            mcp_url: String::new(),
            memory_mb: 0,
            pids_limit: 0,
            data_dir: env.str("RUNNER_DATA_DIR", ".vesper-run/runs"),
            claude_bin: env.str("RUNNER_CLAUDE_BIN", ""),
            codex_bin: env.str("RUNNER_CODEX_BIN", ""),
            antigravity_bin: env.str("RUNNER_ANTIGRAVITY_BIN", ""),
            vm_dir: env.str("RUNNER_VM_DIR", ".vesper-run/vm"),
            kernel_path: env.str("RUNNER_KERNEL_PATH", ""),
            rootfs_path: env.str("RUNNER_ROOTFS_PATH", ""),
            cpus: 0,
            warm_ttl: Duration::ZERO,
            spare_vms: 0,
            chat_idle_ttl: Duration::ZERO,
            max_hold: Duration::ZERO,
            max_hold_attempts: 0,
            repo_map: false,
            host_workspaces: String::new(),
            extra_ca_files: Vec::new(),
            playground_ports: Vec::new(),
            playground_idle_ttl: Duration::ZERO,
            failed_workspace_ttl: Duration::ZERO,
            checkpoint_retry_ttl: Duration::ZERO,
            max_runs_disk_gb: 0,
            desktop_overlay_gb: crate::space_resources::DEFAULT_DESKTOP_OVERLAY_GB,
            crates_cache_max_gb: 0,
            build_cache_max_gb: 0,
            build_cache_max_age_days: 0,
            git_cache_max_gb: 0,
            git_cache_max_age_days: 0,
            lfs_cache_max_gb: crate::lfs::DEFAULT_LFS_CACHE_MAX_GB,
            macos: MacOsConfig {
                mode: String::new(),
            },
        }
    }

    /// Parses and validates the runner settings in a fixed order, so the first
    /// error reported is stable.
    fn load(&mut self, env: &Env<'_>, host_cpus: usize) -> Result<(), ConfigError> {
        self.host_workspaces = env.str("RUNNER_HOST_WORKSPACES_DIR", "");
        if !self.host_workspaces.is_empty() && !Path::new(&self.host_workspaces).is_absolute() {
            return Err(err(format!(
                "config: RUNNER_HOST_WORKSPACES_DIR={} must be an absolute path",
                go_quote(&self.host_workspaces)
            )));
        }
        let raw = env.str("RUNNER_EXTRA_CA_FILE", "");
        if !raw.is_empty() {
            for p in std::env::split_paths(&raw) {
                let p = p.to_string_lossy();
                let p = p.trim();
                if p.is_empty() {
                    continue;
                }
                if !Path::new(p).is_absolute() {
                    return Err(err(format!(
                        "config: RUNNER_EXTRA_CA_FILE={} must be an absolute path",
                        go_quote(p)
                    )));
                }
                if !self.extra_ca_files.iter().any(|f| f == p) {
                    self.extra_ca_files.push(p.to_owned());
                }
            }
        }
        self.macos = load_macos_config(env)?;
        match self.backend.as_str() {
            "microvm" | "bwrap" | "auto" => {}
            "fake" => {
                // Fake turns run on the host with no isolation, so they may
                // only ever start stand-in harnesses, never a real CLI on PATH.
                if self.claude_bin.is_empty() || self.codex_bin.is_empty() {
                    return Err(err(
                        "config: RUNNER_BACKEND=fake needs RUNNER_CLAUDE_BIN and RUNNER_CODEX_BIN set to fake harness binaries",
                    ));
                }
            }
            other => {
                return Err(err(format!(
                    "config: RUNNER_BACKEND={} must be microvm, bwrap, auto, or fake (for tests and playgrounds)",
                    go_quote(other)
                )));
            }
        }
        match self.vm_driver.as_str() {
            "auto" | "vz" | "kvm" | "cloud-hypervisor" | "firecracker" => {}
            other => {
                return Err(err(format!(
                    "config: RUNNER_VM_DRIVER={} must be auto, vz, kvm, cloud-hypervisor, or firecracker",
                    go_quote(other)
                )));
            }
        }
        let default_mcp = if self.backend == "fake" || self.backend == "bwrap" {
            "http://localhost:8000/mcp"
        } else {
            "http://api.vesper.internal/mcp"
        };
        self.mcp_url = env.str("RUNNER_MCP_URL", default_mcp);
        self.cpus = env.int("RUNNER_CPUS", default_vm_cpus(host_cpus))?;
        if !(1..=32).contains(&self.cpus) {
            return Err(err("config: RUNNER_CPUS must be 1–32"));
        }
        let warm_ttl = env.int("RUNNER_VM_WARM_TTL_S", 180)?;
        if warm_ttl < 10 {
            return Err(err("config: RUNNER_VM_WARM_TTL_S must be at least 10"));
        }
        self.warm_ttl = secs(warm_ttl);
        self.spare_vms = env.int("RUNNER_VM_SPARES", 1)?;
        if !(0..=4).contains(&self.spare_vms) {
            return Err(err("config: RUNNER_VM_SPARES must be 0–4"));
        }
        let memory = env.int("RUNNER_MEMORY_MB", 8192)?;
        let pids = env.int("RUNNER_PIDS_LIMIT", 4096)?;
        if memory < 0 || pids < 0 {
            return Err(err(
                "config: RUNNER_MEMORY_MB and RUNNER_PIDS_LIMIT can't be negative",
            ));
        }
        (self.memory_mb, self.pids_limit) = (memory, pids);
        self.max_concurrent = env.int("RUNNER_MAX_CONCURRENT", 2)?;
        if !(1..=32).contains(&self.max_concurrent) {
            return Err(err("config: RUNNER_MAX_CONCURRENT must be 1–32"));
        }
        if let Some(raw) = env.get("RUNNER_MODEL_PRICES") {
            self.model_prices = parse_model_prices(&raw)?;
        }
        let ttl = env.int("RUNNER_CHAT_IDLE_TTL_S", 4 * 60 * 60)?;
        if ttl < 60 {
            return Err(err("config: RUNNER_CHAT_IDLE_TTL_S must be at least 60"));
        }
        self.chat_idle_ttl = secs(ttl);
        let hold = env.int("RUNNER_MAX_HOLD_S", 24 * 60 * 60)?;
        if hold < 60 {
            return Err(err("config: RUNNER_MAX_HOLD_S must be at least 60"));
        }
        self.max_hold = secs(hold);
        self.playground_ports = port_list(&env.str("RUNNER_PLAYGROUND_PORTS", ""))?;
        let idle = env.int("RUNNER_PLAYGROUND_IDLE_S", 30 * 60)?;
        if idle < 60 {
            return Err(err("config: RUNNER_PLAYGROUND_IDLE_S must be at least 60"));
        }
        self.playground_idle_ttl = secs(idle);
        self.max_hold_attempts = env.int("RUNNER_MAX_HOLD_ATTEMPTS", 12)?;
        if self.max_hold_attempts < 1 {
            return Err(err("config: RUNNER_MAX_HOLD_ATTEMPTS must be at least 1"));
        }
        self.repo_map = env.bool("RUNNER_REPO_MAP", false)?;
        let failed_ttl_h = env.int("RUNNER_FAILED_WORKSPACE_TTL_H", 72)?;
        if failed_ttl_h < 0 {
            return Err(err(
                "config: RUNNER_FAILED_WORKSPACE_TTL_H can't be negative",
            ));
        }
        self.failed_workspace_ttl = secs(failed_ttl_h.saturating_mul(3600));
        let ckpt_retry_h = env.int("RUNNER_CHECKPOINT_RETRY_TTL_H", 24)?;
        if ckpt_retry_h < 0 {
            return Err(err(
                "config: RUNNER_CHECKPOINT_RETRY_TTL_H can't be negative",
            ));
        }
        self.checkpoint_retry_ttl = secs(ckpt_retry_h.saturating_mul(3600));
        let max_runs_gb = env.int("RUNNER_MAX_RUNS_DISK_GB", 100)?;
        if max_runs_gb < 0 {
            return Err(err("config: RUNNER_MAX_RUNS_DISK_GB can't be negative"));
        }
        self.max_runs_disk_gb = u64::try_from(max_runs_gb).unwrap_or(0);
        let desktop_overlay_gb = env.int(
            "RUNNER_DESKTOP_OVERLAY_GB",
            crate::space_resources::DEFAULT_DESKTOP_OVERLAY_GB as i64,
        )?;
        if !(crate::space_resources::MIN_DESKTOP_OVERLAY_GB as i64
            ..=crate::space_resources::MAX_DESKTOP_OVERLAY_GB as i64)
            .contains(&desktop_overlay_gb)
        {
            return Err(err(format!(
                "config: RUNNER_DESKTOP_OVERLAY_GB must be between {} and {}",
                crate::space_resources::MIN_DESKTOP_OVERLAY_GB,
                crate::space_resources::MAX_DESKTOP_OVERLAY_GB,
            )));
        }
        self.desktop_overlay_gb = u64::try_from(desktop_overlay_gb)
            .unwrap_or(crate::space_resources::DEFAULT_DESKTOP_OVERLAY_GB);
        let crates_max_gb = env.int("RUNNER_CRATES_CACHE_MAX_GB", 8)?;
        if crates_max_gb < 0 {
            return Err(err("config: RUNNER_CRATES_CACHE_MAX_GB can't be negative"));
        }
        self.crates_cache_max_gb = u64::try_from(crates_max_gb).unwrap_or(0);
        let build_max_gb = env.int("RUNNER_BUILD_CACHE_MAX_GB", 12)?;
        if build_max_gb < 0 {
            return Err(err("config: RUNNER_BUILD_CACHE_MAX_GB can't be negative"));
        }
        self.build_cache_max_gb = u64::try_from(build_max_gb).unwrap_or(0);
        let build_max_age_days = env.int("RUNNER_BUILD_CACHE_MAX_AGE_DAYS", 14)?;
        if build_max_age_days < 0 {
            return Err(err(
                "config: RUNNER_BUILD_CACHE_MAX_AGE_DAYS can't be negative",
            ));
        }
        self.build_cache_max_age_days = u64::try_from(build_max_age_days).unwrap_or(0);
        let git_max_gb = env.int("RUNNER_GIT_CACHE_MAX_GB", 10)?;
        if git_max_gb < 0 {
            return Err(err("config: RUNNER_GIT_CACHE_MAX_GB can't be negative"));
        }
        self.git_cache_max_gb = u64::try_from(git_max_gb).unwrap_or(0);
        let git_max_age_days = env.int("RUNNER_GIT_CACHE_MAX_AGE_DAYS", 30)?;
        if git_max_age_days < 0 {
            return Err(err(
                "config: RUNNER_GIT_CACHE_MAX_AGE_DAYS can't be negative",
            ));
        }
        self.git_cache_max_age_days = u64::try_from(git_max_age_days).unwrap_or(0);
        let lfs_max_gb = env.int(
            "RUNNER_LFS_CACHE_MAX_GB",
            i64::try_from(crate::lfs::DEFAULT_LFS_CACHE_MAX_GB).unwrap_or(16),
        )?;
        if lfs_max_gb < 0 {
            return Err(err("config: RUNNER_LFS_CACHE_MAX_GB can't be negative"));
        }
        self.lfs_cache_max_gb = u64::try_from(lfs_max_gb).unwrap_or(0);
        Ok(())
    }
}

fn load_macos_config(env: &Env<'_>) -> Result<MacOsConfig, ConfigError> {
    let raw_mode = env.str("RUNNER_MACOS_MODE", "sandbox");
    let mode = raw_mode.trim().to_ascii_lowercase();
    match mode.as_str() {
        "sandbox" | "off" => Ok(MacOsConfig { mode }),
        "vm" => Err(err(
            "config: RUNNER_MACOS_MODE=vm is no longer supported (the macOS guest-VM path has been retired); use sandbox or off",
        )),
        _ => Err(err(format!(
            "config: RUNNER_MACOS_MODE={} must be sandbox or off",
            go_quote(&raw_mode)
        ))),
    }
}

/// Parses `RUNNER_MODEL_PRICES`, a JSON object of model token prices. A `null`
/// document means no overrides, and every model must give all
/// three prices as non-negative numbers.
fn parse_model_prices(raw: &str) -> Result<HashMap<String, ModelPrice>, ConfigError> {
    let shape = || err("config: RUNNER_MODEL_PRICES must be a JSON object of model token prices");
    let entries = match serde_json::from_str::<Value>(raw).map_err(|_| shape())? {
        Value::Null => return Ok(HashMap::new()),
        Value::Object(entries) => entries,
        _ => return Err(shape()),
    };
    // The whole document is decoded before any entry is checked, so a type
    // error anywhere wins over a missing price.
    for entry in entries.values() {
        match entry {
            Value::Null => {}
            Value::Object(fields) => {
                let typed = PRICE_KEYS
                    .iter()
                    .filter_map(|k| fields.get(*k))
                    .all(|v| v.is_null() || v.is_number());
                if !typed {
                    return Err(shape());
                }
            }
            _ => return Err(shape()),
        }
    }
    let mut prices = HashMap::with_capacity(entries.len());
    for (model, entry) in &entries {
        let fields = entry.as_object();
        let mut values = [0f64; 3];
        for (slot, key) in values.iter_mut().zip(PRICE_KEYS) {
            match fields.and_then(|f| f.get(key)).and_then(Value::as_f64) {
                Some(v) => *slot = v,
                None => {
                    return Err(err(format!("config: model {model} is missing {key}")));
                }
            }
        }
        if values.iter().any(|v| *v < 0.0 || !v.is_finite()) {
            return Err(err(format!("config: invalid token price for {model}")));
        }
        let [input, cached_input, output] = values;
        prices.insert(
            model.clone(),
            ModelPrice {
                input,
                cached_input,
                output,
            },
        );
    }
    Ok(prices)
}

/// Reports whether a URL's host is this machine.
fn loopback_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw) else {
        return false;
    };
    match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

/// Parses `8090-8094` or `8090,8091` into ports.
fn port_list(v: &str) -> Result<Vec<u16>, ConfigError> {
    let bad = || {
        err(format!(
            "config: RUNNER_PLAYGROUND_PORTS={} must be ports or ranges like 8090-8094, at most {MAX_PLAYGROUND_PORTS}",
            go_quote(v)
        ))
    };
    let mut ports: Vec<u16> = Vec::new();
    for part in split_list(v) {
        let (lo, hi) = part.split_once('-').unwrap_or((&part, &part));
        let (Some(a), Some(b)) = (go_atoi(lo.trim()), go_atoi(hi.trim())) else {
            return Err(bad());
        };
        if a < 1 || b > 65535 || a > b || b - a >= MAX_PLAYGROUND_PORTS as i64 {
            return Err(bad());
        }
        for p in a..=b {
            let p = u16::try_from(p).map_err(|_| bad())?;
            if !ports.contains(&p) {
                ports.push(p);
            }
        }
    }
    if ports.len() > MAX_PLAYGROUND_PORTS {
        return Err(bad());
    }
    Ok(ports)
}

/// Sizes a VM's default vCPU count to half the host's logical CPUs, clamped
/// to [4, 8], so parallel builds use multi-core machines without starving
/// the host or other runs.
fn default_vm_cpus(host_cpus: usize) -> i64 {
    i64::try_from(host_cpus / 2).unwrap_or(i64::MAX).clamp(4, 8)
}

fn secs(n: i64) -> Duration {
    Duration::from_secs(u64::try_from(n).unwrap_or(0))
}

fn err(msg: impl Into<String>) -> ConfigError {
    ConfigError(msg.into())
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// An optional sign and decimal digits, nothing else.
fn go_atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn go_parse_bool(s: &str) -> Option<bool> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// Typed reads over a variable lookup, where unset and empty both mean "use
/// the default".
struct Env<'a>(&'a dyn Fn(&str) -> Option<String>);

impl Env<'_> {
    fn get(&self, key: &str) -> Option<String> {
        (self.0)(key).filter(|v| !v.is_empty())
    }

    fn str(&self, key: &str, default: &str) -> String {
        self.get(key).unwrap_or_else(|| default.to_owned())
    }

    fn int(&self, key: &str, default: i64) -> Result<i64, ConfigError> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => go_atoi(&v)
                .ok_or_else(|| err(format!("config: {key}={} is not a number", go_quote(&v)))),
        }
    }

    fn bool(&self, key: &str, default: bool) -> Result<bool, ConfigError> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => go_parse_bool(&v)
                .ok_or_else(|| err(format!("config: {key}={} is not a boolean", go_quote(&v)))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_CPUS: usize = 12;

    fn load(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|k| vars.get(k).cloned(), HOST_CPUS)
    }

    #[test]
    fn defaults() {
        let c = load(&[]).expect("defaults load");
        assert_eq!(c.addr, ":8000");
        assert_eq!(
            c.database_url,
            "postgres://vesper:vesper@localhost:5432/vesper?sslmode=disable"
        );
        assert_eq!(c.blob.dir, PathBuf::from(".vesper-run/blobs"));
        assert_eq!(c.blob.buckets, ["artifacts", "run-logs"]);
        assert_eq!(c.blob.artifact_bucket, "artifacts");
        assert_eq!(c.version, "dev");
        assert_eq!(c.public_url, "http://localhost:8080");
        assert_eq!(c.web_url, "http://localhost:8080");
        assert!(!c.seed && !c.no_sign_in);
        assert!(c.companion_enabled);
        assert!(
            !load(&[("COMPANION_ENABLED", "false")])
                .expect("off")
                .companion_enabled
        );
        let r = &c.runner;
        assert_eq!(r.backend, "microvm");
        assert_eq!(r.vm_driver, "auto");
        assert_eq!(r.kvm_bin, "");
        assert_eq!(r.virtiofsd_bin, "");
        assert!(isolates_backend(&r.backend));
        assert_eq!(r.mcp_url, "http://api.vesper.internal/mcp");
        assert_eq!((r.cpus, r.max_concurrent, r.spare_vms), (6, 2, 1));
        assert_eq!((r.memory_mb, r.pids_limit), (8192, 4096));
        assert_eq!(r.warm_ttl, Duration::from_secs(180));
        assert_eq!(r.chat_idle_ttl, Duration::from_secs(4 * 3600));
        assert_eq!(r.max_hold, Duration::from_secs(24 * 3600));
        assert_eq!(r.playground_idle_ttl, Duration::from_secs(1800));
        assert_eq!(r.max_hold_attempts, 12);
        assert!(r.playground_ports.is_empty() && r.model_prices.is_empty());
        assert_eq!(c.pr_sync_interval_secs, 60);
        assert_eq!(c.memory_consolidate_interval_secs, 6 * 3600);
        assert_eq!(c.rollover_context_tokens, 0);
    }

    #[test]
    fn empty_means_default_and_web_url_is_trimmed() {
        let c = load(&[
            ("API_ADDR", ""),
            ("LAZYAGENTS_VERSION", "legacy"),
            ("PUBLIC_URL", "https://v.example.com"),
            ("WEB_URL", "https://web.example.com//"),
        ])
        .expect("load");
        assert_eq!(c.addr, ":8000");
        assert_eq!(c.version, "legacy");
        assert_eq!(c.web_url, "https://web.example.com");
        let c = load(&[("PUBLIC_URL", "https://v.example.com/")]).expect("load");
        assert_eq!(c.web_url, "https://v.example.com");
    }

    #[test]
    fn bad_numbers_and_bools_name_the_variable() {
        assert_eq!(
            load(&[("RUNNER_CPUS", "lots")])
                .expect_err("rejected")
                .to_string(),
            "config: RUNNER_CPUS=\"lots\" is not a number"
        );
        assert_eq!(
            load(&[("SEED", "yes")]).expect_err("rejected").to_string(),
            "config: SEED=\"yes\" is not a boolean"
        );
        assert!(load(&[("SEED", "T")]).expect("T is true").seed);
        assert_eq!(
            load(&[("RUNNER_CPUS", "+3")]).expect("signed").runner.cpus,
            3
        );
    }

    #[test]
    fn port_list_accepts_ranges_and_lists() {
        for (input, want) in [
            ("", vec![]),
            ("8090-8092", vec![8090, 8091, 8092]),
            ("8090, 8095", vec![8090, 8095]),
            ("8090-8091,8091", vec![8090, 8091]),
        ] {
            assert_eq!(port_list(input).expect(input), want);
        }
        for input in [
            "80a",
            "8092-8090",
            "0",
            "65536",
            "8000-8100",
            "1-5,10-14,20-24,30-34,40-44",
        ] {
            assert!(port_list(input).is_err(), "{input} accepted");
        }
    }

    // No sign-in is for a disposable local instance: anywhere else, anyone
    // who reaches the API would act as the person.
    #[test]
    fn no_sign_in_only_on_loopback() {
        for (url, ok) in [
            ("http://localhost:8080", true),
            ("http://127.0.0.1:3000", true),
            ("http://[::1]:8000", true),
            ("https://vesper.example.com", false),
            ("http://192.168.1.20:8080", false),
            ("http://localhost.example.com/", false),
        ] {
            let got = load(&[("VESPER_NO_SIGNIN", "1"), ("PUBLIC_URL", url)]);
            match (ok, got) {
                (true, Ok(c)) => assert!(c.no_sign_in, "{url}"),
                (false, Err(_)) => {}
                (_, other) => panic!("PUBLIC_URL={url}: {other:?}"),
            }
        }
        let c = load(&[
            ("VESPER_NO_SIGNIN", ""),
            ("PUBLIC_URL", "https://vesper.example.com"),
        ])
        .expect("unset");
        assert!(!c.no_sign_in);
    }

    #[test]
    fn model_price_configuration() {
        for (name, raw, valid) in [
            (
                "complete",
                r#"{"test":{"input_per_million":2,"cached_input_per_million":0.2,"output_per_million":10}}"#,
                true,
            ),
            (
                "negative",
                r#"{"test":{"input_per_million":-2,"cached_input_per_million":0,"output_per_million":10}}"#,
                false,
            ),
            ("incomplete", r#"{"test":{"input_per_million":2}}"#, false),
            (
                "null",
                r#"{"test":{"input_per_million":null,"cached_input_per_million":0,"output_per_million":10}}"#,
                false,
            ),
            (
                "string",
                r#"{"test":{"input_per_million":"2","cached_input_per_million":0,"output_per_million":10}}"#,
                false,
            ),
            ("array", "[]", false),
        ] {
            let got = load(&[("RUNNER_MODEL_PRICES", raw)]);
            if valid {
                let c = got.expect(name);
                assert_eq!(c.runner.model_prices["test"].input, 2.0, "{name}");
            } else {
                assert!(got.is_err(), "{name}: invalid prices accepted");
            }
        }
        assert_eq!(
            load(&[("RUNNER_MODEL_PRICES", r#"{"m":{"input_per_million":2}}"#)])
                .expect_err("incomplete")
                .to_string(),
            "config: model m is missing cached_input_per_million"
        );
        assert!(
            load(&[("RUNNER_MODEL_PRICES", "null")])
                .expect("null document")
                .runner
                .model_prices
                .is_empty()
        );
    }

    #[test]
    fn host_workspaces_must_be_absolute() {
        assert!(load(&[("RUNNER_HOST_WORKSPACES_DIR", "workspaces")]).is_err());
        let c = load(&[("RUNNER_HOST_WORKSPACES_DIR", "/Users/me/vesper/workspaces")])
            .expect("absolute");
        assert_eq!(c.runner.host_workspaces, "/Users/me/vesper/workspaces");
    }

    #[test]
    fn extra_ca_file_must_be_absolute() {
        assert!(load(&[("RUNNER_EXTRA_CA_FILE", "zscaler-root.pem")]).is_err());
        assert!(
            load(&[(
                "RUNNER_EXTRA_CA_FILE",
                "/Users/me/zscaler-root.pem:relative.cer"
            )])
            .is_err()
        );
        let c = load(&[("RUNNER_EXTRA_CA_FILE", "/Users/me/zscaler-root.pem")]).expect("one");
        assert_eq!(c.runner.extra_ca_files, ["/Users/me/zscaler-root.pem"]);
        let c = load(&[(
            "RUNNER_EXTRA_CA_FILE",
            "/Users/me/zscaler-root.pem:/Users/me/zscaler-int.cer:/Users/me/zscaler-root.pem:",
        )])
        .expect("several");
        assert_eq!(
            c.runner.extra_ca_files,
            ["/Users/me/zscaler-root.pem", "/Users/me/zscaler-int.cer"]
        );
    }

    #[test]
    fn spare_vms_default_and_bounds() {
        assert_eq!(load(&[]).expect("default").runner.spare_vms, 1);
        assert_eq!(
            load(&[("RUNNER_VM_SPARES", "0")])
                .expect("off")
                .runner
                .spare_vms,
            0
        );
        for bad in ["-1", "5", "many"] {
            assert!(load(&[("RUNNER_VM_SPARES", bad)]).is_err(), "{bad}");
        }
    }

    #[test]
    fn macos_config_defaults_and_validation() {
        let m = load(&[]).expect("defaults").runner.macos;
        assert_eq!(
            m,
            MacOsConfig {
                mode: "sandbox".into(),
            }
        );
        assert_eq!(
            load(&[("RUNNER_MACOS_MODE", "off")])
                .expect("off")
                .runner
                .macos
                .mode,
            "off"
        );
        let vm_err = load(&[("RUNNER_MACOS_MODE", "vm")]).unwrap_err();
        assert!(vm_err.to_string().contains("retired"), "{vm_err}");
        for bad in ["auto", "invalid"] {
            assert!(
                load(&[("RUNNER_MACOS_MODE", bad)]).is_err(),
                "RUNNER_MACOS_MODE={bad} loaded"
            );
        }
    }

    #[test]
    fn default_vm_cpus_clamps() {
        for (host, want) in [(2, 4), (4, 4), (8, 4), (12, 6), (16, 8), (18, 8), (32, 8)] {
            assert_eq!(default_vm_cpus(host), want, "host {host}");
        }
    }

    // Only isolating backends (microvm, bwrap, auto) run real harnesses. The
    // fake backend runs on the host with no isolation, so it's accepted only
    // with a stand-in for every harness.
    #[test]
    fn runner_backend_is_isolating_or_fake() {
        for (backend, claude, codex, want_mcp) in [
            ("docker", "", "", None),
            ("microvm", "", "", Some("http://api.vesper.internal/mcp")),
            ("bwrap", "", "", Some("http://localhost:8000/mcp")),
            ("auto", "", "", Some("http://api.vesper.internal/mcp")),
            (
                "fake",
                "/fake/claude",
                "/fake/codex",
                Some("http://localhost:8000/mcp"),
            ),
            ("fake", "/fake/claude", "", None),
            ("fake", "", "/fake/codex", None),
            ("fake", "", "", None),
            ("local", "", "", None),
            ("local", "/fake/claude", "/fake/codex", None),
        ] {
            let got = load(&[
                ("RUNNER_BACKEND", backend),
                ("RUNNER_CLAUDE_BIN", claude),
                ("RUNNER_CODEX_BIN", codex),
            ]);
            match (want_mcp, got) {
                (Some(mcp), Ok(c)) => {
                    assert_eq!(c.runner.mcp_url, mcp, "{backend}");
                    assert_eq!(
                        isolates_backend(&c.runner.backend),
                        matches!(backend, "microvm" | "bwrap" | "auto")
                    );
                }
                (None, Err(_)) => {}
                (_, other) => panic!("{backend} claude={claude:?} codex={codex:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn vm_driver_and_kvm_bins_configuration() {
        for driver in ["auto", "vz", "kvm", "cloud-hypervisor", "firecracker"] {
            let c = load(&[
                ("RUNNER_VM_DRIVER", driver),
                ("VESPER_KVM_BIN", "/usr/local/bin/cloud-hypervisor"),
                ("VESPER_VIRTIOFSD_BIN", "/usr/libexec/virtiofsd"),
            ])
            .expect(driver);
            assert_eq!(c.runner.vm_driver, driver);
            assert_eq!(c.runner.kvm_bin, "/usr/local/bin/cloud-hypervisor");
            assert_eq!(c.runner.virtiofsd_bin, "/usr/libexec/virtiofsd");
        }
        let err = load(&[("RUNNER_VM_DRIVER", "qemu")])
            .expect_err("qemu rejected")
            .to_string();
        assert!(err.contains("RUNNER_VM_DRIVER=\"qemu\""), "{err}");
    }

    #[test]
    fn search_index_dir_defaults_beside_blobs() {
        let c = load(&[("BLOB_DIR", "/tmp/vesper/blobs")]).expect("load");
        assert_eq!(
            c.search_index_dir,
            PathBuf::from("/tmp/vesper/search-index")
        );
        let c = load(&[("SEARCH_INDEX_DIR", "/srv/idx")]).expect("load");
        assert_eq!(c.search_index_dir, PathBuf::from("/srv/idx"));
        let c = load(&[]).expect("load");
        assert_eq!(
            c.search_index_dir,
            PathBuf::from(".vesper-run/search-index")
        );
    }

    #[test]
    fn blob_dir_loaded() {
        let c = load(&[("BLOB_DIR", "/tmp/vesper-blobs")]).expect("load");
        assert_eq!(c.blob.dir, PathBuf::from("/tmp/vesper-blobs"));
    }

    #[test]
    fn rollover_tokens_cannot_be_negative() {
        assert_eq!(
            load(&[("ROLLOVER_CONTEXT_TOKENS", "-1")])
                .expect_err("negative")
                .to_string(),
            "config: ROLLOVER_CONTEXT_TOKENS=-1 must be 0 (off) or a token count"
        );
    }

    #[test]
    fn desktop_overlay_gb_defaults_and_validates_bounds() {
        let c = load(&[]).expect("default");
        assert_eq!(
            c.runner.desktop_overlay_gb,
            crate::space_resources::DEFAULT_DESKTOP_OVERLAY_GB
        );
        let c = load(&[("RUNNER_DESKTOP_OVERLAY_GB", "24")]).expect("24 GiB");
        assert_eq!(c.runner.desktop_overlay_gb, 24);
        assert!(load(&[("RUNNER_DESKTOP_OVERLAY_GB", "0")]).is_err());
        assert!(load(&[("RUNNER_DESKTOP_OVERLAY_GB", "65")]).is_err());
    }
}
