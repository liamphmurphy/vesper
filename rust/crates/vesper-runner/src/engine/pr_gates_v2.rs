//! PR Quality Gates v2 engine helpers: runner build identity, once-per-run
//! capability probes (`needs`), shared `artifact:<id>` cross-lane builder and
//! host tarball cache, memory-aware Cargo settings, failure detail formatting,
//! and Postgres content-addressed `pr_gate_results` caching.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;
use uuid::Uuid;

use super::backend::{ExecSpec, shell_quote};
use super::execution::{Ctx, cancellable, db};
use super::microvm_git::copy_guest_file_to_host;
use super::process::capture_process_streaming;
use super::push_staging::{last_line, parse_repo};
use super::runner_lifecycle::Runner;
use crate::chatmodels::subscription::go_path_clean;
use crate::prgates::GATE_BUILD;
use crate::prgates::config::{
    ArtifactSpec, CommandSpec, DEFAULT_COMMAND_TIMEOUT_S, ResolvedConfig, effective_lane,
    match_any_glob,
};
use crate::prgates::eval::{
    GateResult, OUTCOME_DEFERRED, OUTCOME_ERROR, OUTCOME_NOT_APPLICABLE, STATUS_FAILED,
    STATUS_SKIPPED, SubcommandResult, clip_tail,
};
use crate::store::pr_gate_results::{
    NewPrGateResult, StoredPrGateResult, get_pr_gate_result, upsert_pr_gate_result,
};

/// Maximum size of a cached artifact archive copied between guest and host (256 MiB).
const MAX_ARTIFACT_ARCHIVE_BYTES: u64 = 256 << 20;

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Returns the runner's build identifier: `cfg_version.trim()` when non-empty,
/// else compile-time `VESPER_GIT_SHA` or `CARGO_PKG_VERSION`.
pub fn runner_build_commit(cfg_version: &str) -> String {
    let trimmed = cfg_version.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(sha) = option_env!("VESPER_GIT_SHA") {
        let sha = sha.trim();
        if !sha.is_empty() {
            return sha.to_string();
        }
    }
    env!("CARGO_PKG_VERSION").to_string()
}

/// Memory-derived default `CARGO_BUILD_JOBS` for a Tier 2 gate inside a VM/host
/// with `mem_mb` MiB of total RAM. After splitting `vesper-client` into 10 layered
/// subcrates, peak single-`rustc` RSS dropped from ~5.0 GiB to ~1.76 GiB (~2.45 GiB
/// combined at 2 jobs), so 8 GiB no-swap microVMs safely run 2 parallel Cargo jobs
/// across all Tier 2 gates while retaining the automatic 1-job OOM retry fallback.
pub fn gate_cargo_jobs_for(_gate_id: &str, mem_mb: u64) -> &'static str {
    if mem_mb >= 14_000 {
        "4"
    } else if mem_mb >= 7_000 {
        "2"
    } else {
        "1"
    }
}

/// Parses `MemTotal: <kb> kB` from Linux `/proc/meminfo` into MiB.
pub fn parse_memtotal_mb(meminfo: &str) -> Option<u64> {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb_str = rest.split_whitespace().next()?;
            let kb = kb_str.parse::<u64>().ok()?;
            if kb > 0 {
                return Some((kb / 1024).max(1));
            }
        }
    }
    None
}

/// Probes total guest memory in MiB once per gate evaluation (honoring
/// `RUNNER_MEMORY_MB` if set, otherwise `/proc/meminfo`, fallback `8192`).
pub async fn probe_guest_memory_mb(
    r: &Runner,
    ctx: &Ctx,
    run_id: Uuid,
    env: &HashMap<String, String>,
) -> u64 {
    if let Some(raw) = env.get("RUNNER_MEMORY_MB")
        && let Ok(mb) = raw.trim().parse::<u64>()
        && mb > 0
    {
        return mb;
    }
    if !r.backend.isolates() {
        if let Ok(text) = tokio::fs::read_to_string("/proc/meminfo").await
            && let Some(mb) = parse_memtotal_mb(&text)
        {
            return mb;
        }
        return 8192;
    }
    let (out, _code, _timed_out, err) = r
        .run_gate_script_streaming_v2(
            ctx,
            run_id,
            "vesper-pr-gate-mem",
            "cat /proc/meminfo 2>/dev/null || true",
            env,
            &[],
            Duration::from_secs(5),
            None,
        )
        .await;
    if err.is_none()
        && let Some(mb) = parse_memtotal_mb(&out)
    {
        return mb;
    }
    8192
}

/// Whether `err` is a generic `"exit <N>"` status message rather than an
/// explicit infrastructure/watchdog error like OOM or timeout.
pub fn is_plain_exit_err(err: &str) -> bool {
    err.strip_prefix("exit ").is_some_and(|rest| {
        let digits = rest.strip_prefix('-').unwrap_or(rest);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Formats up to ~`max_bytes` of failure detail, preserving BOTH the tail of
/// command output AND any non-exit error string (such as MicroVM cgroup OOM
/// `"out of memory: killed at the 8 GiB memory limit"` or `"timed out after ..."`).
pub fn format_failure_detail(out: &str, err: &str, max_bytes: usize) -> String {
    let err = err.trim();
    if err.is_empty() || is_plain_exit_err(err) {
        let tail = clip_tail(out, max_bytes);
        if tail.is_empty() {
            return err.to_string();
        }
        return tail;
    }
    let trimmed_out = out.trim();
    if trimmed_out.is_empty() {
        return err.to_string();
    }
    if trimmed_out.contains(err) {
        return clip_tail(trimmed_out, max_bytes);
    }
    let budget = max_bytes.saturating_sub(err.len() + 1).max(256);
    let tail = clip_tail(trimmed_out, budget);
    format!("{tail}\n{err}")
}

// ---------------------------------------------------------------------------
// Capability probes (`needs`)

/// Per-evaluation cache of capability probe outcomes (`linux`, `toolchain`,
/// `test-db`, `build-cache`, `mac`, `apple-sysroot`, `gpui`) so each
/// capability is probed at most once across concurrent Tier 2 gates.
#[derive(Default)]
pub struct CapabilityProbes {
    results: tokio::sync::Mutex<HashMap<String, Result<(), String>>>,
    /// Capabilities this run's environment doesn't provide at all, with why:
    /// a host run on a Mac has no `mac` bridge and no test database. A check
    /// CI also runs (`ci_job`) is deferred to CI when it needs one of these;
    /// a capability whose probe merely failed still fails the check.
    unavailable: StdMutex<HashMap<String, String>>,
    inflight: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// Why a capability probe didn't pass.
enum ProbeFailure {
    /// The environment doesn't provide the capability.
    Unavailable(String),
    /// The capability is configured, but checking it failed.
    Failed(String),
}

/// Exit code the `mac` probes use when `VESPER_MACOS=1` is not set.
const MAC_DISABLED_EXIT: i32 = 10;
/// Exit code the `mac` probes use when no `mac` command is on PATH.
const MAC_MISSING_EXIT: i32 = 11;
const MAC_DISABLED: &str = "macOS capability (VESPER_MACOS=1) is not enabled for this run";
const MAC_MISSING: &str = "no `mac` command on PATH in this run's environment";
/// Shell prelude for the `mac` probes: whether `mac` can be used at all.
const MAC_AVAILABLE_SCRIPT: &str = r#"if [ "${VESPER_MACOS:-}" != "1" ]; then
  echo "VESPER_MACOS_DISABLED"
  exit 10
fi
command -v mac >/dev/null 2>&1 || exit 11
"#;

/// Exit code the `gpui` probe uses when GPUI's native libraries are missing.
const GPUI_LIBS_MISSING_EXIT: i32 = 12;
/// Whether GPUI (`rust/vesper-gpui`) can build here: always on macOS; on
/// Linux when pkg-config finds the font, keyboard and windowing libraries
/// its `-sys` crates link.
const GPUI_LIBS_SCRIPT: &str = r#"case "$(uname -s)" in
Darwin) exit 0 ;;
Linux)
  if ! command -v pkg-config >/dev/null 2>&1; then
    echo "no pkg-config on PATH"
    exit 12
  fi
  missing=""
  for lib in fontconfig freetype2 xkbcommon xkbcommon-x11 wayland-client xcb x11; do
    pkg-config --exists "$lib" || missing="$missing $lib"
  done
  if [ -n "$missing" ]; then
    echo "pkg-config can't find:$missing"
    exit 12
  fi
  ;;
*)
  echo "GPUI doesn't build on $(uname -s)"
  exit 12
  ;;
esac
"#;

/// Classifies a failed `mac` probe by its exit code.
fn mac_probe_failure(code: Option<i32>, out: &str, failed: String) -> ProbeFailure {
    if code == Some(MAC_DISABLED_EXIT) || out.contains("VESPER_MACOS_DISABLED") {
        ProbeFailure::Unavailable(MAC_DISABLED.into())
    } else if code == Some(MAC_MISSING_EXIT) {
        ProbeFailure::Unavailable(MAC_MISSING.into())
    } else {
        ProbeFailure::Failed(failed)
    }
}

impl CapabilityProbes {
    /// Caches `res` for `cap` (unless cancelled) and returns it as the
    /// probe result, remembering an unavailable capability for
    /// [`Self::deferral_reason`].
    async fn settle(
        &self,
        ctx: &Ctx,
        cap: String,
        res: Result<(), ProbeFailure>,
    ) -> Result<(), String> {
        let res = match res {
            Ok(()) => Ok(()),
            Err(ProbeFailure::Failed(err)) => Err(err),
            Err(ProbeFailure::Unavailable(err)) => {
                if !ctx.is_cancelled() {
                    lock(&self.unavailable).insert(cap.clone(), err.clone());
                }
                Err(err)
            }
        };
        if !ctx.is_cancelled() {
            self.results.lock().await.insert(cap, res.clone());
        }
        res
    }

    /// Why `cmd` is left to CI in this run: the first of `caps` (its
    /// [`required_capabilities`]) a probe found this environment doesn't
    /// provide. `None` when `cmd` has no `ci_job` to run it instead, or
    /// nothing it needs is missing.
    pub fn deferral_reason(&self, cmd: &CommandSpec, caps: &[String]) -> Option<String> {
        if cmd.ci_job.trim().is_empty() {
            return None;
        }
        let unavailable = lock(&self.unavailable);
        caps.iter()
            .find_map(|cap| unavailable.get(&cap.trim().to_ascii_lowercase()))
            .map(|why| format!("{why}; CI job {} runs it", cmd.ci_job.trim()))
    }

    /// Whether a probe found `cap` missing from this environment (rather
    /// than failing to check it).
    pub fn is_unavailable(&self, cap: &str) -> bool {
        lock(&self.unavailable).contains_key(&cap.trim().to_ascii_lowercase())
    }

    fn key_lock(&self, cap: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = lock(&self.inflight);
        Arc::clone(
            map.entry(cap.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Fast pre-flight check for a non-artifact capability before launching
    /// slow Tier 2 pools.
    ///
    /// For `mac`, this only verifies that `VESPER_MACOS=1` is enabled and a
    /// `mac` command is on PATH, so missing-capability runs fail immediately
    /// (<1s) without delaying healthy runs on a 60–120s cold Tart VM boot (the
    /// full `mac /usr/bin/true && mac swift --version` probe still runs lazily
    /// in the `mac` lane). All other capabilities delegate to [`Self::probe`]
    /// and warm the per-evaluation probe cache.
    pub async fn preflight_probe(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        cap: &str,
        env: &HashMap<String, String>,
        networks: &[String],
    ) -> Result<(), String> {
        let cap_norm = cap.trim().to_ascii_lowercase();
        if cap_norm.is_empty() || cap_norm == "linux" {
            return Ok(());
        }
        if cap_norm != "mac" {
            return self.probe(r, ctx, run_id, &cap_norm, env, networks).await;
        }
        if let Some(cached) = self.results.lock().await.get(&cap_norm).cloned() {
            return cached;
        }
        let kl = self.key_lock(&cap_norm);
        let _guard = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err("context canceled".into()),
            g = kl.lock() => g,
        };
        if let Some(cached) = self.results.lock().await.get(&cap_norm).cloned() {
            return cached;
        }
        let (out, code, _to, err) = r
            .run_gate_script_streaming_v2(
                ctx,
                run_id,
                "vesper-preflight-mac",
                MAC_AVAILABLE_SCRIPT,
                env,
                networks,
                Duration::from_secs(5),
                None,
            )
            .await;
        if let Some(e) = err {
            let failed = format!(
                "macOS pre-flight probe failed: {}",
                last_line(&out, Some(&e))
            );
            let res = Err(mac_probe_failure(code, &out, failed));
            return self.settle(ctx, cap_norm, res).await;
        }
        // Intentionally do NOT cache Ok(()) for `mac`: `prepare_command` must
        // still run the full `mac /usr/bin/true && mac swift --version` check
        // in the `mac` lane once Tier 2 starts.
        Ok(())
    }

    /// Probes a single non-artifact capability `cap` inside the workspace.
    pub async fn probe(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        cap: &str,
        env: &HashMap<String, String>,
        networks: &[String],
    ) -> Result<(), String> {
        let cap_norm = cap.trim().to_ascii_lowercase();
        if cap_norm.is_empty() || cap_norm == "linux" {
            return Ok(());
        }
        if let Some(cached) = self.results.lock().await.get(&cap_norm).cloned() {
            return cached;
        }
        let kl = self.key_lock(&cap_norm);
        let _guard = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return Err("context canceled".into()),
            g = kl.lock() => g,
        };
        if let Some(cached) = self.results.lock().await.get(&cap_norm).cloned() {
            return cached;
        }

        let res = Self::run_single_probe(r, ctx, run_id, &cap_norm, env, networks).await;
        self.settle(ctx, cap_norm, res).await
    }

    async fn run_single_probe(
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        cap: &str,
        env: &HashMap<String, String>,
        networks: &[String],
    ) -> Result<(), ProbeFailure> {
        match cap {
            "linux" => Ok(()),
            "toolchain" => {
                let (out, _code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-toolchain",
                        "cargo --version && rustc --version",
                        env,
                        networks,
                        Duration::from_secs(10),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    return Err(ProbeFailure::Failed(format!(
                        "Rust toolchain (cargo/rustc) is not available on PATH: {}",
                        last_line(&out, Some(&e))
                    )));
                }
                Ok(())
            }
            "test-db" => {
                let script = r#"if [ -z "${TEST_DATABASE_URL:-}" ]; then
  exit 2
fi
if command -v python3 >/dev/null 2>&1; then
  python3 -c '
import os, socket
from urllib.parse import urlparse
u = urlparse(os.environ["TEST_DATABASE_URL"])
if u.hostname:
    s = socket.create_connection((u.hostname, u.port or 5432), timeout=2.0)
    s.close()
'
fi
"#;
                let (out, code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-testdb",
                        script,
                        env,
                        networks,
                        Duration::from_secs(3),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    if code == Some(2)
                        && env
                            .get("TEST_DATABASE_URL")
                            .is_none_or(|v| v.trim().is_empty())
                    {
                        return Err(ProbeFailure::Unavailable(
                            "TEST_DATABASE_URL is not configured for database tests".into(),
                        ));
                    }
                    return Err(ProbeFailure::Failed(format!(
                        "TEST_DATABASE_URL probe failed: {}",
                        last_line(&out, Some(&e))
                    )));
                }
                Ok(())
            }
            "build-cache" => {
                let script = r#"if [ -n "${SCCACHE_WEBDAV_ENDPOINT:-}" ]; then
  if command -v curl >/dev/null 2>&1; then
    code=$(curl -sS -o /dev/null -w '%{http_code}' -X PROPFIND --max-time 3 "$SCCACHE_WEBDAV_ENDPOINT" || true)
    if [ "$code" = "405" ] || [ "$code" = "403" ] || [ "$code" = "500" ] || [ "$code" = "502" ]; then
      echo "sccache WebDAV endpoint $SCCACHE_WEBDAV_ENDPOINT returned HTTP $code" >&2
      exit 1
    fi
  fi
  if command -v sccache >/dev/null 2>&1; then
    sccache --show-stats >/dev/null
  fi
fi
"#;
                let (out, _code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-cache",
                        script,
                        env,
                        networks,
                        Duration::from_secs(5),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    return Err(ProbeFailure::Failed(format!(
                        "build-cache probe failed: {}",
                        last_line(&out, Some(&e))
                    )));
                }
                Ok(())
            }
            "mac" => {
                let script = format!(
                    "{MAC_AVAILABLE_SCRIPT}mac /usr/bin/true && mac swift --version >/dev/null\n"
                );
                // Allow up to 180s so a cold Tart macOS VM boot (60-120s) passes,
                // while HostSandboxMac Seatbelt or missing-binary errors still fail in <1s.
                let (out, code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-mac",
                        &script,
                        env,
                        networks,
                        Duration::from_secs(180),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    let failed = format!(
                        "macOS probe (mac /usr/bin/true && mac swift --version) failed: {}",
                        last_line(&out, Some(&e))
                    );
                    return Err(mac_probe_failure(code, &out, failed));
                }
                Ok(())
            }
            "apple-sysroot" => {
                let script = r#"if command -v rustup >/dev/null 2>&1; then
  exit 0
fi
sys=$(rustc --print sysroot 2>/dev/null) && [ -n "$sys" ] && [ -d "$sys/lib/rustlib/aarch64-apple-darwin" ]
"#;
                let (out, _code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-apple-sysroot",
                        script,
                        env,
                        networks,
                        Duration::from_secs(15),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    return Err(ProbeFailure::Failed(format!(
                        "Apple Rust target sysroot (aarch64-apple-darwin or rustup) is not available: {}",
                        last_line(&out, Some(&e))
                    )));
                }
                Ok(())
            }
            "gpui" => {
                let (out, code, _to, err) = r
                    .run_gate_script_streaming_v2(
                        ctx,
                        run_id,
                        "vesper-probe-gpui",
                        GPUI_LIBS_SCRIPT,
                        env,
                        networks,
                        Duration::from_secs(10),
                        None,
                    )
                    .await;
                if let Some(e) = err {
                    let why = last_line(&out, Some(&e));
                    return Err(if code == Some(GPUI_LIBS_MISSING_EXIT) {
                        ProbeFailure::Unavailable(format!(
                            "GPUI's native build libraries aren't installed here ({why})"
                        ))
                    } else {
                        ProbeFailure::Failed(format!("GPUI build library probe failed: {why}"))
                    });
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared `artifact:<id>` Builder & Host Cache

type ArtifactOnceCell = Arc<OnceCell<Result<(), String>>>;
type ArtifactCellMap = StdMutex<HashMap<String, ArtifactOnceCell>>;

/// Coordinates building, host-caching, restoring, and macOS handoff of shared
/// `version: 2` `artifacts` (`needs: [artifact:<id>]`) across concurrent gates.
pub struct ArtifactManager {
    artifacts: HashMap<String, ArtifactSpec>,
    repo_key: String,
    head_sha: String,
    checkout_dir: String,
    rust_build_lane: String,
    built: ArtifactCellMap,
    mac_staged: ArtifactCellMap,
}

impl ArtifactManager {
    pub fn new(
        resolved: &ResolvedConfig,
        repo_key: String,
        head_sha: String,
        checkout_dir: String,
    ) -> Self {
        let mut artifacts = HashMap::new();
        for art in &resolved.config.artifacts {
            artifacts.insert(art.id.clone(), art.clone());
        }
        let mut has_linux_rust = false;
        let mut has_rust = false;
        let cmds = &resolved.config.commands;
        for c in cmds
            .build
            .iter()
            .chain(&cmds.lint)
            .chain(&cmds.tests)
            .chain(&cmds.codegen)
        {
            match effective_lane(c).as_str() {
                "linux-rust" => has_linux_rust = true,
                "rust" => has_rust = true,
                _ => {}
            }
        }
        let rust_build_lane = if has_rust && !has_linux_rust {
            "rust".to_string()
        } else {
            "linux-rust".to_string()
        };
        Self {
            artifacts,
            repo_key,
            head_sha,
            checkout_dir,
            rust_build_lane,
            built: StdMutex::new(HashMap::new()),
            mac_staged: StdMutex::new(HashMap::new()),
        }
    }

    pub fn artifacts_map(&self) -> &HashMap<String, ArtifactSpec> {
        &self.artifacts
    }

    pub fn required_capabilities_for_command(&self, cmd: &CommandSpec) -> Vec<String> {
        required_capabilities(cmd, &self.artifacts)
    }

    fn built_cell(&self, id: &str) -> Arc<OnceCell<Result<(), String>>> {
        let mut map = lock(&self.built);
        Arc::clone(
            map.entry(id.to_string())
                .or_insert_with(|| Arc::new(OnceCell::new())),
        )
    }

    fn mac_staged_cell(&self, id: &str) -> Arc<OnceCell<Result<(), String>>> {
        let mut map = lock(&self.mac_staged);
        Arc::clone(
            map.entry(id.to_string())
                .or_insert_with(|| Arc::new(OnceCell::new())),
        )
    }

    fn host_cache_path(&self, art_id: &str, stamp: &str) -> PathBuf {
        std::env::temp_dir()
            .join("vesper-pr-gate-artifacts")
            .join(sha256_hex(self.repo_key.as_bytes()))
            .join(art_id)
            .join(format!("{stamp}.tar.gz"))
    }

    /// Ensures `artifact:<art_id>` is available in `checkout_dir` (and staged
    /// into `mac` once if `consumer_needs_mac` is true).
    #[allow(clippy::too_many_arguments)]
    pub async fn ensure_artifact<F>(
        &self,
        r: &Runner,
        eval_ctx: &Ctx,
        run_id: Uuid,
        probes: &CapabilityProbes,
        art_id: &str,
        consumer_needs_mac: bool,
        mem_mb: u64,
        env: &HashMap<String, String>,
        networks: &[String],
        lane_lock_fn: F,
    ) -> Result<(), String>
    where
        F: Fn(&str) -> Arc<tokio::sync::Mutex<()>>,
    {
        let Some(art) = self.artifacts.get(art_id).cloned() else {
            return Err(format!("unknown artifact {art_id:?}"));
        };

        let cell = self.built_cell(&art.id);
        let build_res = cell
            .get_or_init(|| async {
                self.build_or_restore_once(
                    r,
                    eval_ctx,
                    run_id,
                    probes,
                    &art,
                    mem_mb,
                    env,
                    networks,
                    &lane_lock_fn,
                )
                .await
            })
            .await
            .clone();
        build_res?;

        if consumer_needs_mac {
            let mac_cell = self.mac_staged_cell(&art.id);
            let mac_res = mac_cell
                .get_or_init(|| async {
                    self.stage_into_mac_once(
                        r,
                        eval_ctx,
                        run_id,
                        &art,
                        env,
                        networks,
                        &lane_lock_fn,
                    )
                    .await
                })
                .await
                .clone();
            mac_res?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_or_restore_once<F>(
        &self,
        r: &Runner,
        eval_ctx: &Ctx,
        run_id: Uuid,
        probes: &CapabilityProbes,
        art: &ArtifactSpec,
        mem_mb: u64,
        env: &HashMap<String, String>,
        networks: &[String],
        lane_lock_fn: &F,
    ) -> Result<(), String>
    where
        F: Fn(&str) -> Arc<tokio::sync::Mutex<()>>,
    {
        for need in &art.needs {
            if need.starts_with("artifact:") {
                continue;
            }
            probes
                .probe(r, eval_ctx, run_id, need, env, networks)
                .await?;
        }

        let stamp = self
            .compute_artifact_stamp(r, eval_ctx, run_id, art, env, networks)
            .await?;

        if self
            .guest_has_stamped_outputs(r, eval_ctx, run_id, art, &stamp, env, networks)
            .await
        {
            return Ok(());
        }

        let cache_path = self.host_cache_path(&art.id, &stamp);
        if tokio::fs::metadata(&cache_path)
            .await
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            if self
                .restore_from_host_cache(r, eval_ctx, run_id, art, &stamp, &cache_path, env)
                .await
                .is_ok()
            {
                return Ok(());
            }
            let _ = tokio::fs::remove_file(&cache_path).await;
        }

        // Cache miss: acquire the `"linux-rust"` (or `"rust"`) lane lock so
        // cross-compilation never contends on `rust/target/.cargo-lock` with
        // concurrent `rust-lint` / `rust-tests` checks.
        let rust_mu = lane_lock_fn(&self.rust_build_lane);
        let _rust_guard = tokio::select! {
            biased;
            () = eval_ctx.cancel.cancelled() => return Err("context canceled".into()),
            g = rust_mu.lock() => g,
        };

        let mut build_env = env.clone();
        build_env.insert("CARGO_INCREMENTAL".into(), "0".into());
        build_env.insert(
            "CARGO_BUILD_JOBS".into(),
            gate_cargo_jobs_for(GATE_BUILD, mem_mb).into(),
        );

        let timeout_s = if art.timeout_seconds > 0 {
            art.timeout_seconds
        } else {
            DEFAULT_COMMAND_TIMEOUT_S
        };
        let timeout = Duration::from_secs(u64::try_from(timeout_s).unwrap_or(300));
        let mut script = String::from("set -eu\n");
        if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
        }
        script.push_str(&art.build);
        script.push('\n');

        let (out, _code, _to, err) = r
            .run_gate_script_streaming_v2(
                eval_ctx,
                run_id,
                "vesper-pr-gate-artifact",
                &script,
                &build_env,
                networks,
                timeout,
                None,
            )
            .await;
        if let Some(e) = err {
            return Err(format!(
                "artifact {} build failed: {}",
                art.id,
                last_line(&out, Some(&e))
            ));
        }

        // Record stamp inside workspace and best-effort archive outputs to host cache.
        self.save_to_host_cache(r, eval_ctx, run_id, art, &stamp, &cache_path, env, networks)
            .await;
        Ok(())
    }

    async fn compute_artifact_stamp(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        art: &ArtifactSpec,
        env: &HashMap<String, String>,
        networks: &[String],
    ) -> Result<String, String> {
        if !art.key.trim().is_empty() {
            let mut script = String::from("set -eu\n");
            if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
                script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
            }
            script.push_str(&art.key);
            script.push('\n');
            let (out, _code, _to, err) = r
                .run_gate_script_streaming_v2(
                    ctx,
                    run_id,
                    "vesper-artifact-key",
                    &script,
                    env,
                    networks,
                    Duration::from_secs(15),
                    None,
                )
                .await;
            if let Some(e) = err {
                return Err(format!(
                    "artifact {} key command failed: {}",
                    art.id,
                    last_line(&out, Some(&e))
                ));
            }
            let raw = out
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or_default();
            if !raw.is_empty() {
                let safe = raw.len() <= 80
                    && raw
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
                return Ok(if safe {
                    raw.to_string()
                } else {
                    sha256_hex(raw.as_bytes())
                });
            }
        }
        let payload = serde_json::to_vec(&(&art.id, &art.build, &self.head_sha))
            .unwrap_or_else(|_| format!("{}:{}:{}", art.id, art.build, self.head_sha).into_bytes());
        Ok(sha256_hex(&payload))
    }

    fn quoted_outputs(art: &ArtifactSpec) -> String {
        art.outputs
            .iter()
            .map(|o| shell_quote(o))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[allow(clippy::too_many_arguments)]
    async fn guest_has_stamped_outputs(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        art: &ArtifactSpec,
        stamp: &str,
        env: &HashMap<String, String>,
        networks: &[String],
    ) -> bool {
        let stamp_file = format!(".vesper-run/artifact-stamp-{}", art.id);
        let mut script = String::from("set -eu\n");
        if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
        }
        script.push_str(&format!(
            "[ -f {} ] && [ \"$(cat {})\" = {} ]\n",
            shell_quote(&stamp_file),
            shell_quote(&stamp_file),
            shell_quote(stamp)
        ));
        for out in &art.outputs {
            script.push_str(&format!("[ -e {} ]\n", shell_quote(out)));
        }
        let (_out, _code, _to, err) = r
            .run_gate_script_streaming_v2(
                ctx,
                run_id,
                "vesper-artifact-check",
                &script,
                env,
                networks,
                Duration::from_secs(5),
                None,
            )
            .await;
        err.is_none()
    }

    #[allow(clippy::too_many_arguments)]
    async fn restore_from_host_cache(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        art: &ArtifactSpec,
        stamp: &str,
        cache_path: &Path,
        env: &HashMap<String, String>,
    ) -> Result<(), String> {
        let stamp_file = format!(".vesper-run/artifact-stamp-{}", art.id);
        if !r.backend.isolates() {
            let cache_str = cache_path
                .to_str()
                .ok_or_else(|| "invalid cache path".to_string())?;
            let mut script = String::from("set -eu\n");
            if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
                script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
            }
            script.push_str(&format!("tar -xzf {}\n", shell_quote(cache_str)));
            for out in &art.outputs {
                script.push_str(&format!("[ -e {} ]\n", shell_quote(out)));
            }
            script.push_str(&format!(
                "mkdir -p .vesper-run && printf '%s' {} > {}\n",
                shell_quote(stamp),
                shell_quote(&stamp_file)
            ));
            let (_out, _code, _to, err) = r
                .run_gate_script_streaming_v2(
                    ctx,
                    run_id,
                    "vesper-artifact-restore",
                    &script,
                    env,
                    &[],
                    Duration::from_secs(60),
                    None,
                )
                .await;
            return match err {
                Some(e) => Err(e),
                None => Ok(()),
            };
        }

        // Isolating backend (MicroVM): stream tarball into guest stdin and unpack.
        let id = run_id.to_string();
        r.backend
            .ensure_workspace(&ctx.cancel, &id)
            .await
            .map_err(|e| e.to_string())?;
        let mut script = String::from("set -eu\n");
        if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
        }
        let restore_tar = format!(".vesper-run/artifact-restore-{}.tar.gz", art.id);
        script.push_str(&format!(
            "mkdir -p .vesper-run\ncat > {q}\ntar -xzf {q}\nrm -f {q}\n",
            q = shell_quote(&restore_tar)
        ));
        for out in &art.outputs {
            script.push_str(&format!("[ -e {} ]\n", shell_quote(out)));
        }
        script.push_str(&format!(
            "printf '%s' {} > {}\n",
            shell_quote(stamp),
            shell_quote(&stamp_file)
        ));

        let mut run_env = env.clone();
        run_env.insert("VESPER_RUN_ID".into(), id.clone());
        let short = Uuid::new_v4().to_string();
        let spec = ExecSpec {
            name: format!(
                "vesper-artifact-restore-{}",
                short.get(..8).unwrap_or(&short)
            ),
            argv: vec!["sh".into(), "-c".into(), script],
            env: run_env,
            ..Default::default()
        };
        let proc = r
            .backend
            .start(&ctx.cancel, &id, spec)
            .await
            .map_err(|e| e.to_string())?;
        let stdin = proc.take_stdin();
        let send_fut = async move {
            let Some(mut w) = stdin else {
                return Err("guest process stdin unavailable".to_string());
            };
            let mut f = tokio::fs::File::open(cache_path)
                .await
                .map_err(|e| e.to_string())?;
            tokio::io::copy(&mut f, &mut w)
                .await
                .map_err(|e| e.to_string())?;
            w.shutdown().await.map_err(|e| e.to_string())?;
            Ok(())
        };
        let (send_res, (_out, code, wait_err)) = tokio::join!(
            send_fut,
            capture_process_streaming(ctx, proc.as_ref(), None)
        );
        send_res?;
        if let Some(e) = wait_err {
            return Err(e);
        }
        if code != 0 {
            return Err(format!("exit {code}"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn save_to_host_cache(
        &self,
        r: &Runner,
        ctx: &Ctx,
        run_id: Uuid,
        art: &ArtifactSpec,
        stamp: &str,
        cache_path: &Path,
        env: &HashMap<String, String>,
        networks: &[String],
    ) {
        let Some(parent) = cache_path.parent() else {
            return;
        };
        if tokio::fs::create_dir_all(parent).await.is_err() {
            return;
        }
        let stamp_file = format!(".vesper-run/artifact-stamp-{}", art.id);
        let outputs_q = Self::quoted_outputs(art);
        let tmp_host = parent.join(format!(".tmp-{}.tar.gz", Uuid::new_v4().simple()));

        if !r.backend.isolates() {
            let Some(tmp_str) = tmp_host.to_str() else {
                return;
            };
            let mut script = String::from("set -eu\n");
            if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
                script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
            }
            script.push_str(&format!(
                "mkdir -p .vesper-run && printf '%s' {} > {}\ntar -czf {} {outputs_q}\n",
                shell_quote(stamp),
                shell_quote(&stamp_file),
                shell_quote(tmp_str)
            ));
            let (_out, _code, _to, err) = r
                .run_gate_script_streaming_v2(
                    ctx,
                    run_id,
                    "vesper-artifact-save",
                    &script,
                    env,
                    networks,
                    Duration::from_secs(60),
                    None,
                )
                .await;
            if err.is_none() {
                let _ = tokio::fs::rename(&tmp_host, cache_path).await;
            } else {
                let _ = tokio::fs::remove_file(&tmp_host).await;
            }
            return;
        }

        let guest_tar_name = format!(".vesper-run/artifact-save-{}.tar.gz", art.id);
        let guest_rel_from_ws = if self.checkout_dir.is_empty() || self.checkout_dir == "." {
            guest_tar_name.clone()
        } else {
            go_path_clean(&format!("{}/{guest_tar_name}", self.checkout_dir))
        };
        let mut script = String::from("set -eu\n");
        if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
        }
        script.push_str(&format!(
            "mkdir -p .vesper-run && printf '%s' {} > {}\nrm -f {}\ntar -czf {} {outputs_q}\n",
            shell_quote(stamp),
            shell_quote(&stamp_file),
            shell_quote(&guest_tar_name),
            shell_quote(&guest_tar_name)
        ));
        let (_out, _code, _to, err) = r
            .run_gate_script_streaming_v2(
                ctx,
                run_id,
                "vesper-artifact-pack",
                &script,
                env,
                networks,
                Duration::from_secs(60),
                None,
            )
            .await;
        if err.is_none() {
            let copied = copy_guest_file_to_host(
                &ctx.cancel,
                r.backend.as_ref(),
                &run_id.to_string(),
                &guest_rel_from_ws,
                &tmp_host,
                MAX_ARTIFACT_ARCHIVE_BYTES,
            )
            .await;
            if copied.is_ok() {
                let _ = tokio::fs::rename(&tmp_host, cache_path).await;
            } else {
                let _ = tokio::fs::remove_file(&tmp_host).await;
            }
        }
        let cleanup = format!("rm -f {}", shell_quote(&guest_rel_from_ws));
        let _ = r
            .run_gate_script_streaming_v2(
                ctx,
                run_id,
                "vesper-artifact-pack-rm",
                &cleanup,
                env,
                &[],
                Duration::from_secs(10),
                None,
            )
            .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_into_mac_once<F>(
        &self,
        r: &Runner,
        eval_ctx: &Ctx,
        run_id: Uuid,
        art: &ArtifactSpec,
        env: &HashMap<String, String>,
        networks: &[String],
        lane_lock_fn: &F,
    ) -> Result<(), String>
    where
        F: Fn(&str) -> Arc<tokio::sync::Mutex<()>>,
    {
        let mac_mu = lane_lock_fn("mac");
        let _mac_guard = tokio::select! {
            biased;
            () = eval_ctx.cancel.cancelled() => return Err("context canceled".into()),
            g = mac_mu.lock() => g,
        };

        let handoff = format!(".vesper-art-{}.tar.gz", art.id);
        let outputs_q = Self::quoted_outputs(art);
        let handoff_q = shell_quote(&handoff);
        let mac_unpack = format!("tar -xzf {handoff_q} && rm -f {handoff_q}");
        let mut script = String::from("set -eu\n");
        if !self.checkout_dir.is_empty() && self.checkout_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(&self.checkout_dir)));
        }
        script.push_str(&format!(
            "rm -f {handoff_q}\ntar -czf {handoff_q} {outputs_q}\nmac sh -c {}\nrm -f {handoff_q}\n",
            shell_quote(&mac_unpack)
        ));
        let (out, _code, _to, err) = r
            .run_gate_script_streaming_v2(
                eval_ctx,
                run_id,
                "vesper-artifact-mac-stage",
                &script,
                env,
                networks,
                Duration::from_secs(120),
                None,
            )
            .await;
        if let Some(e) = err {
            return Err(format!(
                "stage artifact {} to mac failed: {}",
                art.id,
                last_line(&out, Some(&e))
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Content-addressed `pr_gate_results` helpers

/// Canonical repository cache key for `pr_gate_results`.
pub fn compute_repo_key(repo_url: &str, ws_key: &str, dir: &str) -> String {
    let trimmed = repo_url.trim();
    if !trimmed.is_empty() {
        if let Some((owner, name)) = parse_repo(trimmed) {
            return format!(
                "github.com/{}/{}",
                owner.to_ascii_lowercase(),
                name.to_ascii_lowercase()
            );
        }
        return trimmed
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .to_ascii_lowercase();
    }
    format!("{ws_key}:{}", go_path_clean(dir))
}

/// Content-addressed definition hash of one Tier 2 command check.
pub fn compute_check_hash(gate_id: &str, cmd: &CommandSpec) -> String {
    #[derive(Serialize)]
    struct CheckDef<'a> {
        gate_id: &'a str,
        id: &'a str,
        name: &'a str,
        dir: String,
        run: &'a str,
        needs: &'a [String],
        when_changed: &'a [String],
        skip_if_only: &'a [String],
    }
    let bytes = serde_json::to_vec(&CheckDef {
        gate_id,
        id: &cmd.id,
        name: &cmd.name,
        dir: go_path_clean(&cmd.dir),
        run: cmd.run.trim(),
        needs: &cmd.needs,
        when_changed: &cmd.when_changed,
        skip_if_only: &cmd.skip_if_only,
    })
    .unwrap_or_default();
    sha256_hex(&bytes)
}

/// Probes `rustc -vV && cargo -V` once per gate evaluation and hashes it with
/// `runner_commit`.
pub async fn probe_toolchain_hash(
    r: &Runner,
    ctx: &Ctx,
    run_id: Uuid,
    runner_commit: &str,
    env: &HashMap<String, String>,
) -> String {
    let (out, _code, _to, err) = r
        .run_gate_script_streaming_v2(
            ctx,
            run_id,
            "vesper-pr-gate-tc",
            "rustc -vV && cargo -V",
            env,
            &[],
            Duration::from_secs(10),
            None,
        )
        .await;
    let tc = if err.is_none() && !out.trim().is_empty() {
        out.trim()
    } else {
        "no-rust"
    };
    sha256_hex(format!("{tc}\n{runner_commit}").as_bytes())
}

/// Runs `git ls-tree -r -z <head_sha>` once per gate evaluation, returning
/// `(raw_entry_line, rel_path)` pairs for input-tree hashing.
pub async fn load_head_ls_tree(
    r: &Runner,
    ctx: &Ctx,
    run_id: Uuid,
    dir: &str,
    head_sha: &str,
) -> Option<Vec<(String, String)>> {
    let git_dir = if dir == "." { "" } else { dir };
    let (out, cut, code) = r
        .git_cmd(
            ctx,
            &run_id.to_string(),
            git_dir,
            None,
            8 << 20,
            &["ls-tree", "-r", "-z", head_sha],
        )
        .await
        .ok()?;
    if code != 0 || cut {
        return None;
    }
    let mut entries = Vec::new();
    for raw in out.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(raw).into_owned();
        let Some((_meta, path)) = line.split_once('\t') else {
            continue;
        };
        entries.push((line.clone(), path.to_string()));
    }
    Some(entries)
}

/// Hashes the `git ls-tree` lines of `entries` relevant to `cmd`, excluding
/// paths matched by `cmd.skip_if_only` and filtering to `cmd.when_changed` when
/// non-empty.
pub fn compute_input_tree_hash(entries: &[(String, String)], cmd: &CommandSpec) -> String {
    let mut hasher = Sha256::new();
    for (line, path) in entries {
        if !cmd.skip_if_only.is_empty() && match_any_glob(&cmd.skip_if_only, path) {
            continue;
        }
        if !cmd.when_changed.is_empty() && !match_any_glob(&cmd.when_changed, path) {
            continue;
        }
        hasher.update(line.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

/// A passing check verdict buffered during Tier 2 execution and flushed to
/// `pr_gate_results` once post-Tier-2 clean-worktree verification succeeds.
#[derive(Debug, Clone)]
pub struct PendingPersistentGateResult {
    pub repo_key: String,
    pub check_hash: String,
    pub toolchain_hash: String,
    pub tree_hash: String,
    pub check_id: String,
    pub summary: String,
    pub duration_ms: i64,
    pub runner_commit: String,
}

/// Looks up a cached passing row in `pr_gate_results`.
pub async fn lookup_persistent_gate_result(
    r: &Runner,
    ctx: &Ctx,
    repo_key: &str,
    check_hash: &str,
    toolchain_hash: &str,
    tree_hash: &str,
) -> Option<StoredPrGateResult> {
    if repo_key.is_empty()
        || check_hash.is_empty()
        || toolchain_hash.is_empty()
        || tree_hash.is_empty()
    {
        return None;
    }
    match cancellable(ctx, async {
        get_pr_gate_result(&r.pool, repo_key, check_hash, toolchain_hash, tree_hash)
            .await
            .map_err(db)
    })
    .await
    {
        Ok(found) => found,
        Err(err) => {
            tracing::debug!(%err, "lookup pr_gate_results");
            None
        }
    }
}

/// Flushes buffered passing hermetic check verdicts into `pr_gate_results`.
pub async fn flush_persistent_gate_results(
    r: &Runner,
    ctx: &Ctx,
    rows: &[PendingPersistentGateResult],
) {
    for row in rows {
        let params = NewPrGateResult {
            repo_key: &row.repo_key,
            check_hash: &row.check_hash,
            toolchain_hash: &row.toolchain_hash,
            tree_hash: &row.tree_hash,
            check_id: &row.check_id,
            summary: &row.summary,
            duration_ms: row.duration_ms,
            runner_commit: &row.runner_commit,
        };
        if let Err(err) = cancellable(ctx, async {
            upsert_pr_gate_result(&r.pool, &params).await.map_err(db)
        })
        .await
        {
            tracing::warn!(check_id = %row.check_id, %err, "upsert pr_gate_results");
        }
    }
}

/// Collects normalized non-artifact capability names required by `cmd`
/// (including capabilities inherited from any `artifact:<id>` dependency).
/// Excludes `"linux"`, which is always satisfied locally.
pub fn required_capabilities(
    cmd: &CommandSpec,
    artifacts: &HashMap<String, ArtifactSpec>,
) -> Vec<String> {
    let mut caps = Vec::new();
    let mut push_cap = |raw: &str| {
        let norm = raw.trim().to_ascii_lowercase();
        if !norm.is_empty() && norm != "linux" && !caps.contains(&norm) {
            caps.push(norm);
        }
    };
    for need in &cmd.needs {
        if let Some(art_id) = need.trim().strip_prefix("artifact:") {
            if let Some(art) = artifacts.get(art_id) {
                for art_need in &art.needs {
                    if !art_need.trim().starts_with("artifact:") {
                        push_cap(art_need);
                    }
                }
            }
        } else {
            push_cap(need);
        }
    }
    caps
}

/// Deterministic summary explaining why a Tier 2 gate was skipped after a
/// pre-flight capability check failed.
pub fn format_preflight_skip_summary(failed_caps: &BTreeMap<String, String>) -> String {
    if let Some((cap, err)) = failed_caps.iter().next() {
        format!("Skipped: pre-flight capability check failed ({cap}: {err})")
    } else {
        "Skipped: pre-flight capability check failed".into()
    }
}

/// Builds the [`GateResult`] for a matched Tier 2 command gate when one or
/// more required capabilities failed pre-flight checks.
///
/// Commands whose required capabilities failed are marked `STATUS_FAILED` /
/// `OUTCOME_ERROR` (`probe_failed`), `where: ci` commands stay deferred, and
/// unaffected local commands are marked `STATUS_SKIPPED` so slow pools never
/// launch for a run already guaranteed to end inconclusive.
pub fn build_preflight_gate_result(
    matched: &[CommandSpec],
    artifacts: &HashMap<String, ArtifactSpec>,
    failed_caps: &BTreeMap<String, String>,
    source: &str,
) -> GateResult {
    let mut subcmds = Vec::with_capacity(matched.len());
    let mut first_fail: Option<(&CommandSpec, &str)> = None;
    for cmd in matched {
        if cmd.run_where.eq_ignore_ascii_case("ci") {
            let ci_label = if cmd.ci_job.is_empty() {
                "where: ci".into()
            } else {
                format!("ci: {}", cmd.ci_job)
            };
            subcmds.push(SubcommandResult {
                name: cmd.name.clone(),
                command: ci_label,
                status: STATUS_SKIPPED.into(),
                outcome: OUTCOME_DEFERRED.into(),
                ..SubcommandResult::default()
            });
            continue;
        }
        let reqs = required_capabilities(cmd, artifacts);
        if let Some((_, err)) = reqs
            .iter()
            .find_map(|cap| failed_caps.get(cap).map(|e| (cap, e.as_str())))
        {
            if first_fail.is_none() {
                first_fail = Some((cmd, err));
            }
            subcmds.push(SubcommandResult {
                name: cmd.name.clone(),
                command: cmd.run.clone(),
                status: STATUS_FAILED.into(),
                outcome: OUTCOME_ERROR.into(),
                cause_code: "probe_failed".into(),
                ..SubcommandResult::default()
            });
        } else {
            subcmds.push(SubcommandResult {
                name: cmd.name.clone(),
                command: cmd.run.clone(),
                status: STATUS_SKIPPED.into(),
                outcome: OUTCOME_NOT_APPLICABLE.into(),
                ..SubcommandResult::default()
            });
        }
    }
    if let Some((cmd, err)) = first_fail {
        GateResult {
            status: STATUS_FAILED.into(),
            outcome: OUTCOME_ERROR.into(),
            cause_code: "probe_failed".into(),
            summary: format!("{} could not run ({err})", cmd.name),
            detail: err.to_string(),
            command: cmd.run.clone(),
            source: source.into(),
            subcommands: subcmds,
            ..GateResult::default()
        }
    } else {
        GateResult {
            status: STATUS_SKIPPED.into(),
            outcome: OUTCOME_NOT_APPLICABLE.into(),
            summary: format_preflight_skip_summary(failed_caps),
            source: source.into(),
            subcommands: subcmds,
            ..GateResult::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prgates::{GATE_LINT, GATE_TESTS};

    #[test]
    fn gate_cargo_jobs_for_scales_with_vm_memory() {
        assert_eq!(gate_cargo_jobs_for(GATE_BUILD, 4096), "1");
        assert_eq!(gate_cargo_jobs_for(GATE_LINT, 4096), "1");
        assert_eq!(gate_cargo_jobs_for(GATE_BUILD, 8192), "2");
        assert_eq!(gate_cargo_jobs_for(GATE_LINT, 8192), "2");
        assert_eq!(gate_cargo_jobs_for(GATE_TESTS, 8192), "2");
        assert_eq!(gate_cargo_jobs_for(GATE_BUILD, 16384), "4");
    }

    #[test]
    fn required_capabilities_collects_direct_and_artifact_needs_excluding_linux() {
        let mut artifacts = HashMap::new();
        artifacts.insert(
            "rust-ffi".into(),
            ArtifactSpec {
                id: "rust-ffi".into(),
                needs: vec!["linux".into(), "apple-sysroot".into()],
                ..ArtifactSpec::default()
            },
        );
        let cmd = CommandSpec {
            name: "macOS Swift build".into(),
            needs: vec!["mac".into(), "artifact:rust-ffi".into(), "LINUX".into()],
            ..CommandSpec::default()
        };
        assert_eq!(
            required_capabilities(&cmd, &artifacts),
            vec!["mac".to_string(), "apple-sysroot".to_string()]
        );
    }

    #[tokio::test]
    async fn only_ci_covered_checks_missing_a_need_are_deferred() {
        let probes = CapabilityProbes::default();
        let ctx = Ctx::new(tokio_util::sync::CancellationToken::new());
        let unavailable = mac_probe_failure(Some(MAC_DISABLED_EXIT), "", "boom".into());
        assert!(
            probes
                .settle(&ctx, "mac".into(), Err(unavailable))
                .await
                .is_err()
        );
        let broken = mac_probe_failure(Some(1), "", "mac swift --version exited 1".into());
        assert!(matches!(broken, ProbeFailure::Failed(_)));
        let failed = ProbeFailure::Failed("TEST_DATABASE_URL probe failed: refused".into());
        assert!(
            probes
                .settle(&ctx, "test-db".into(), Err(failed))
                .await
                .is_err()
        );

        let mac = |ci_job: &str| CommandSpec {
            name: "macOS Swift build".into(),
            needs: vec!["mac".into()],
            ci_job: ci_job.into(),
            ..CommandSpec::default()
        };
        let reason = probes
            .deferral_reason(&mac("macos"), &["mac".into()])
            .expect("a CI-covered check missing `mac` is deferred");
        assert!(reason.contains("VESPER_MACOS") && reason.ends_with("CI job macos runs it"));
        assert_eq!(
            probes.deferral_reason(&mac(""), &["mac".into()]),
            None,
            "a check CI doesn't run must fail closed"
        );
        assert_eq!(
            probes.deferral_reason(&mac("rust"), &["test-db".into()]),
            None,
            "a configured capability whose probe failed is a failure, not a deferral"
        );
        assert!(probes.is_unavailable("MAC"));
        assert!(!probes.is_unavailable("test-db"));
    }

    /// Runs [`GPUI_LIBS_SCRIPT`] with stub `uname` and `pkg-config`
    /// commands; `missing` lists the libraries pkg-config can't find.
    fn gpui_probe_with(os: &str, missing: &[&str]) -> (Option<i32>, String) {
        let bin = tempfile::TempDir::new().unwrap();
        let stub = |name: &str, body: String| {
            let path = bin.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        };
        stub("uname", format!("echo {os}"));
        let cases: String = missing
            .iter()
            .map(|lib| format!("{lib}) exit 1 ;; "))
            .collect();
        stub(
            "pkg-config",
            format!("case \"$2\" in {cases}*) exit 0 ;; esac"),
        );
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(GPUI_LIBS_SCRIPT)
            .env("PATH", bin.path())
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    #[test]
    fn gpui_probe_reports_the_missing_linux_libraries() {
        assert_eq!(gpui_probe_with("Darwin", &["xcb"]).0, Some(0));
        assert_eq!(gpui_probe_with("Linux", &[]).0, Some(0));
        let (code, out) = gpui_probe_with("Linux", &["xcb", "wayland-client"]);
        assert_eq!(code, Some(GPUI_LIBS_MISSING_EXIT), "{out}");
        assert_eq!(out.trim(), "pkg-config can't find: wayland-client xcb");
        assert_eq!(
            gpui_probe_with("FreeBSD", &[]).0,
            Some(GPUI_LIBS_MISSING_EXIT)
        );
    }

    #[test]
    fn preflight_gate_result_fails_blocked_commands_and_skips_siblings() {
        let artifacts = HashMap::new();
        let failed_caps = BTreeMap::from([(
            "mac".to_string(),
            "macOS capability (VESPER_MACOS=1) is not enabled for this run".to_string(),
        )]);
        let cmds = vec![
            CommandSpec {
                name: "Rust binaries build".into(),
                run: "make build-rust-bins-changed".into(),
                needs: vec!["linux".into(), "toolchain".into()],
                ..CommandSpec::default()
            },
            CommandSpec {
                name: "macOS Swift build".into(),
                run: "mac make -C macos swift-build".into(),
                needs: vec!["mac".into()],
                ..CommandSpec::default()
            },
            CommandSpec {
                name: "Live stack e2e".into(),
                run_where: "ci".into(),
                ci_job: "macos-e2e".into(),
                ..CommandSpec::default()
            },
        ];
        let res =
            build_preflight_gate_result(&cmds, &artifacts, &failed_caps, ".vesper/gates.yaml");
        assert_eq!(res.status, STATUS_FAILED);
        assert_eq!(res.outcome, OUTCOME_ERROR);
        assert_eq!(res.cause_code, "probe_failed");
        assert_eq!(res.subcommands.len(), 3);
        assert_eq!(res.subcommands[0].status, STATUS_SKIPPED);
        assert_eq!(res.subcommands[0].outcome, OUTCOME_NOT_APPLICABLE);
        assert_eq!(res.subcommands[1].status, STATUS_FAILED);
        assert_eq!(res.subcommands[1].outcome, OUTCOME_ERROR);
        assert_eq!(res.subcommands[1].cause_code, "probe_failed");
        assert_eq!(res.subcommands[2].status, STATUS_SKIPPED);
        assert_eq!(res.subcommands[2].outcome, OUTCOME_DEFERRED);

        // A gate whose commands don't require the failed capability is skipped cleanly.
        let lint_cmds = vec![CommandSpec {
            name: "Rust fmt & clippy".into(),
            run: "make lint-rust-changed".into(),
            needs: vec!["linux".into(), "toolchain".into()],
            ..CommandSpec::default()
        }];
        let lint_res =
            build_preflight_gate_result(&lint_cmds, &artifacts, &failed_caps, ".vesper/gates.yaml");
        assert_eq!(lint_res.status, STATUS_SKIPPED);
        assert_eq!(lint_res.outcome, OUTCOME_NOT_APPLICABLE);
        assert!(
            lint_res
                .summary
                .contains("pre-flight capability check failed")
        );
        assert_eq!(lint_res.subcommands[0].status, STATUS_SKIPPED);
    }
}
