//! Nix packages in a run's VM and the host pull-through caches.
//!
//! A failure is a [`ProgressError`] that carries the progress value and the error together.
//! [`parse_nix_manifest`] is the only part of the test-environment package this file needs.
//!
//! One deviation: a package install's output is drained past the 64 KiB kept.

use std::collections::BTreeMap;
use std::io;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::ExecReq;

use super::microvm_backend::{
    MAX_NIX_MANIFEST_BYTES, MicroVm, guest_err, or_cancelled, path_join, within,
};
use super::microvm_trust::apply_trust_env;
use super::microvm_utility::limit_str;
use super::sandbox_shared::{HOME_PATH, WORKSPACE_PATH};
use crate::microvm::CacheStats;
use crate::microvm::cache::{CACHE_KIND_GIT, CACHE_KIND_LFS, CACHE_KIND_NIX};
use crate::vmdeps::{
    MAX_REQUEST_PACKAGES, MAX_TOOLBOX_PACKAGES, PackageProgress, RequestProgress,
    normalize_nix_package_list, valid_nix_attr,
};

const VM_DEPS_INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const VM_DEPS_MAX_OUTPUT_BYTES: usize = 64 << 10;

/// A failed operation and the progress it made before failing.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct ProgressError<P> {
    pub progress: Box<P>,
    pub error: io::Error,
}

impl<P: Default> From<io::Error> for ProgressError<P> {
    fn from(error: io::Error) -> Self {
        ProgressError {
            progress: Box::default(),
            error,
        }
    }
}

/// Materializes approved Nix packages into a live run's microVM, inspects installed profile
/// packages, and reports/prunes host-side pull-through caches.
pub trait RunDependencyBackend: Send + Sync {
    fn install_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        flake_ref: &'a str,
        pkgs: &'a [String],
        allow_unfree: bool,
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<RequestProgress, ProgressError<RequestProgress>>,
    >;
    fn list_run_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<Vec<String>>>;
    fn prewarm_nix_package<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        flake_ref: &'a str,
        pkg: &'a str,
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<PackageProgress, ProgressError<PackageProgress>>,
    >;
    fn cache_stats(&self) -> CacheStats;
    fn prune_cache(&self, kind: &str) -> io::Result<(i64, usize)>;
    fn set_nixpkgs_rev(&self, rev: &str);
}

/// Pre-warms several nixpkgs attributes inside one ephemeral microVM boot.
pub trait BatchPrewarmBackend: Send + Sync {
    fn prewarm_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        flake_ref: &'a str,
        pkgs: &'a [String],
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<RequestProgress, ProgressError<RequestProgress>>,
    >;
}

/// Host pull-through caches with automatic age and size-cap LRU eviction.
pub trait CacheLruBackend: Send + Sync {
    fn prune_cache_lru(
        &self,
        kind: &str,
        max_age: Duration,
        max_bytes: u64,
    ) -> io::Result<(i64, usize)>;

    /// Evicts stale and over-budget per-repo Rust build cache artifacts.
    fn prune_build_cache_lru(
        &self,
        max_age: Duration,
        max_total_bytes: u64,
        _max_per_repo_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        self.prune_cache_lru(crate::microvm::CACHE_KIND_BUILD, max_age, max_total_bytes)
    }
}

/// `^[A-Za-z0-9][A-Za-z0-9._+/:-]*#[A-Za-z0-9._+-]+$`.
pub fn is_installable(p: &str) -> bool {
    let Some((flake, attr)) = p.split_once('#') else {
        return false;
    };
    let mut fc = flake.chars();
    fc.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && fc.all(|c| c.is_ascii_alphanumeric() || "._+/:-".contains(c))
        && !attr.is_empty()
        && attr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// Lists the installables in a Nix profile's `manifest.json`, in both the list
/// (version 1–2) and map (version 3) layouts (`testenv.ParseNixManifest`).
/// Only flake installables are kept: a store path someone added by hand can't
/// be reinstalled on another machine. `None` when the manifest isn't one.
pub fn parse_nix_manifest(b: &[u8]) -> Option<Vec<String>> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Element {
        #[serde(rename = "attrPath")]
        attr_path: String,
        #[serde(rename = "originalUrl")]
        original_url: String,
    }
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(default)]
        elements: Option<Box<serde_json::value::RawValue>>,
    }
    let m: Manifest = serde_json::from_slice(b).ok()?;
    let raw = m.elements?;
    let elements: Vec<Element> = match serde_json::from_str::<Vec<Element>>(raw.get()) {
        Ok(v) => v,
        Err(_) => serde_json::from_str::<BTreeMap<String, Element>>(raw.get())
            .ok()?
            .into_values()
            .collect(),
    };
    let mut out: Vec<String> = Vec::new();
    for e in elements {
        if e.attr_path.is_empty() || e.original_url.is_empty() {
            continue;
        }
        let flake = e
            .original_url
            .strip_prefix("flake:")
            .unwrap_or(&e.original_url);
        let mut attr = e.attr_path.as_str();
        // legacyPackages.<system>.foo and packages.<system>.foo are what
        // nixpkgs#foo resolves to; keep the portable short form.
        for prefix in ["legacyPackages.", "packages."] {
            if let Some(rest) = attr.strip_prefix(prefix)
                && let Some((_, name)) = rest.split_once('.')
            {
                attr = name;
            }
        }
        let p = format!("{flake}#{attr}");
        if is_installable(&p) && !out.contains(&p) {
            out.push(p);
        }
    }
    out.sort();
    Some(out)
}

/// Maximum number of escalating `--priority` retries when `nix profile install`
/// reports a file collision with an already-installed package.
const MAX_NIX_PRIORITY_RETRIES: u32 = 10;

/// Starting Nix priority for collision retries. Higher numbers mean lower
/// precedence in Nix; starting at 50 stays below nixpkgs's standard wrapped
/// toolchain priority (e.g. `rustc-wrapper` uses `meta.priority = 10`) so
/// existing Space/explicit toolchains keep `bin/` precedence.
const NIX_COLLISION_FALLBACK_PRIORITY: u32 = 50;

/// Detects a Nix profile file-collision error and returns the conflicting
/// priority (defaulting to Nix's default priority `5` when omitted), so the
/// caller can retry at a lower priority (`conflicting + 1`).
pub(crate) fn parse_nix_priority_conflict(detail: &str) -> Option<u32> {
    if !detail.contains("already provides the following file")
        && !detail.contains("conflicting packages have a priority")
    {
        return None;
    }
    if let Some(rest) = detail.split("priority of ").nth(1) {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            return Some(n);
        }
    }
    Some(5)
}

fn ms(since: Instant) -> i64 {
    i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX)
}

impl MicroVm {
    /// Materializes approved nixpkgs attributes into the run's persistent
    /// `/home/node/.nix-profile` (backed by `nix.ext4`) via the in-guest
    /// nix-daemon and Vesper's host pull-through binary cache.
    pub async fn install_nix_packages(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        flake_ref: &str,
        pkgs: &[String],
        allow_unfree: bool,
    ) -> Result<RequestProgress, ProgressError<RequestProgress>> {
        self.install_nix_packages_with_limit(
            ctx,
            run_id,
            flake_ref,
            pkgs,
            allow_unfree,
            MAX_REQUEST_PACKAGES,
        )
        .await
    }

    async fn install_nix_packages_with_limit(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
        flake_ref: &str,
        pkgs: &[String],
        allow_unfree: bool,
        max_count: usize,
    ) -> Result<RequestProgress, ProgressError<RequestProgress>> {
        let clean = normalize_nix_package_list(pkgs, max_count)
            .map_err(|e| io::Error::other(e.to_string()))?;
        if clean.is_empty() {
            return Ok(RequestProgress::default());
        }
        let mut reference = flake_ref.trim().to_string();
        if reference.is_empty() {
            let rev = self.nixpkgs_rev();
            reference = if rev.is_empty() {
                "nixpkgs".to_string()
            } else {
                format!("github:NixOS/nixpkgs/{rev}")
            };
        }

        let rvm = self.acquire_vm(ctx, run_id).await?;
        let res = self
            .install_in_vm(ctx, &rvm, &reference, &clean, allow_unfree)
            .await;
        self.release_vm(&rvm).await;
        res
    }

    async fn install_in_vm(
        &self,
        ctx: &CancellationToken,
        rvm: &std::sync::Arc<super::microvm_backend::RunVm>,
        reference: &str,
        clean: &[String],
        allow_unfree: bool,
    ) -> Result<RequestProgress, ProgressError<RequestProgress>> {
        let vm = rvm
            .st
            .lock()
            .await
            .vm
            .clone()
            .ok_or_else(|| io::Error::other("microvm: VM stopped"))?;
        let client = vm.client();
        let cfg_files: Vec<_> = self
            .nix_conf_file_write()
            .into_iter()
            .chain(self.nix_registry_file_write())
            .collect();
        if !cfg_files.is_empty() {
            or_cancelled(ctx, async {
                client.write_files(cfg_files).await.map_err(guest_err)
            })
            .await
            .map_err(|e| io::Error::other(format!("configure guest nix: {e}")))?;
        }
        if let Err(e) = or_cancelled(ctx, async {
            client.start_nix_daemon().await.map_err(guest_err)
        })
        .await
            && !self.driver_is_memory()
        {
            return Err(io::Error::other(format!("start nix-daemon: {e}")).into());
        }

        let mut env: std::collections::HashMap<String, String> = [
            ("HOME", HOME_PATH.to_string()),
            ("USER", "node".to_string()),
            ("LOGNAME", "node".to_string()),
            ("TMPDIR", "/tmp".to_string()),
            ("NIX_REMOTE", "daemon".to_string()),
            (
                "PATH",
                format!(
                    "{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
                ),
            ),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        self.apply_cache_env(&mut env);
        apply_trust_env(&self.cfg.extra_ca_certs, &mut env);
        if allow_unfree {
            env.insert("NIXPKGS_ALLOW_UNFREE".into(), "1".into());
        }

        let started_all = Instant::now();
        let mut progress = RequestProgress {
            packages: Vec::with_capacity(clean.len()),
            ..RequestProgress::default()
        };

        for pkg in clean {
            let (before_hits, before_misses) = self.nix_cache_counts();
            let pkg_start = Instant::now();
            let mut priority: Option<u32> = None;
            let mut retries = 0u32;

            loop {
                let mut args: Vec<String> = [
                    "nix",
                    "--extra-experimental-features",
                    "nix-command flakes",
                    "profile",
                    "install",
                ]
                .map(String::from)
                .to_vec();
                if let Some(p) = priority {
                    args.push("--priority".into());
                    args.push(p.to_string());
                }
                if allow_unfree {
                    args.push("--impure".into());
                }
                args.push(format!("{reference}#{pkg}"));

                let req = ExecReq {
                    argv: args,
                    env: env.clone().into_iter().collect(),
                    dir: WORKSPACE_PATH.to_string(),
                    uid: 1000,
                    gid: 1000,
                    memory_limit_bytes: self.cfg.memory_mb << 20,
                    pids_limit: self.cfg.pids_limit,
                    cgroup_name: format!("vmdeps-{pkg}"),
                    ..ExecReq::default()
                };
                let started = within(
                    VM_DEPS_INSTALL_TIMEOUT,
                    or_cancelled(ctx, async {
                        client.start_exec(&req).await.map_err(guest_err)
                    }),
                )
                .await;
                let mut rp = match started {
                    Ok(rp) => rp,
                    Err(e) => {
                        progress.packages.push(PackageProgress {
                            name: pkg.clone(),
                            status: "failed".into(),
                            duration_ms: ms(pkg_start),
                            error: e.to_string(),
                            ..PackageProgress::default()
                        });
                        progress.duration_ms = ms(started_all);
                        progress.error = format!("install {pkg}: {e}");
                        return Err(ProgressError {
                            progress: Box::new(progress),
                            error: e,
                        });
                    }
                };
                let _ = rp.stdin().close().await;
                let out_task = limit_str(rp.take_stdout(), VM_DEPS_MAX_OUTPUT_BYTES);
                let err_task = limit_str(rp.take_stderr(), VM_DEPS_MAX_OUTPUT_BYTES);
                let waited = rp.wait().await;
                let out_buf = out_task.await.unwrap_or_default();
                let err_buf = err_task.await.unwrap_or_default();
                rp.close();

                let (code, wait_err) = match &waited {
                    Ok(ex) => (ex.code, None),
                    Err(e) => (0, Some(e.to_string())),
                };
                if waited.is_err() || code != 0 {
                    let mut detail = String::from_utf8_lossy(&err_buf).trim().to_string();
                    if detail.is_empty() {
                        detail = String::from_utf8_lossy(&out_buf).trim().to_string();
                    }
                    if detail.is_empty()
                        && let Some(w) = &wait_err
                    {
                        detail = w.clone();
                    }
                    if detail.is_empty() {
                        detail = format!("exit status {code}");
                    }
                    if retries < MAX_NIX_PRIORITY_RETRIES
                        && let Some(conflict_prio) = parse_nix_priority_conflict(&detail)
                    {
                        let next_prio = priority.map_or(
                            conflict_prio
                                .saturating_add(1)
                                .max(NIX_COLLISION_FALLBACK_PRIORITY),
                            |cur| cur.max(conflict_prio).saturating_add(1),
                        );
                        priority = Some(next_prio);
                        retries += 1;
                        continue;
                    }
                    let (after_hits, after_misses) = self.nix_cache_counts();
                    let d_hits = i32::try_from(after_hits - before_hits).unwrap_or(0);
                    let d_misses = i32::try_from(after_misses - before_misses).unwrap_or(0);
                    progress.cache_hits += d_hits;
                    progress.cache_misses += d_misses;
                    let cache_state = if d_misses > 0 {
                        "miss"
                    } else if d_hits > 0 {
                        "hit"
                    } else {
                        "unknown"
                    };
                    if detail.len() > 600 {
                        let mut cut = detail.len() - 600;
                        while !detail.is_char_boundary(cut) {
                            cut += 1;
                        }
                        detail = detail[cut..].to_string();
                    }
                    progress.packages.push(PackageProgress {
                        name: pkg.clone(),
                        status: "failed".into(),
                        cache_state: cache_state.into(),
                        duration_ms: ms(pkg_start),
                        error: detail.clone(),
                        ..PackageProgress::default()
                    });
                    progress.duration_ms = ms(started_all);
                    progress.error = format!("nix profile install {pkg} failed: {detail}");
                    let error = io::Error::other(progress.error.clone());
                    return Err(ProgressError {
                        progress: Box::new(progress),
                        error,
                    });
                }

                let (after_hits, after_misses) = self.nix_cache_counts();
                let d_hits = i32::try_from(after_hits - before_hits).unwrap_or(0);
                let d_misses = i32::try_from(after_misses - before_misses).unwrap_or(0);
                progress.cache_hits += d_hits;
                progress.cache_misses += d_misses;
                let cache_state = if d_misses > 0 {
                    "miss"
                } else if d_hits > 0 {
                    "hit"
                } else {
                    "unknown"
                };

                progress.packages.push(PackageProgress {
                    name: pkg.clone(),
                    status: "installed".into(),
                    cache_state: cache_state.into(),
                    duration_ms: ms(pkg_start),
                    ..PackageProgress::default()
                });
                break;
            }
        }

        progress.duration_ms = ms(started_all);
        progress.message = format!(
            "Installed {} package(s) into /home/node/.nix-profile",
            clean.len()
        );
        Ok(progress)
    }

    /// The flake installables currently installed in a run VM's
    /// `/home/node/.nix-profile/manifest.json`.
    pub async fn list_run_nix_packages(
        &self,
        ctx: &CancellationToken,
        run_id: &str,
    ) -> io::Result<Vec<String>> {
        let rvm = self.acquire_vm(ctx, run_id).await?;
        let vm = rvm.st.lock().await.vm.clone();
        let raw = match vm {
            Some(vm) => {
                let client = vm.client();
                or_cancelled(ctx, async {
                    client
                        .read_file(
                            &path_join(HOME_PATH, ".nix-profile/manifest.json"),
                            MAX_NIX_MANIFEST_BYTES,
                        )
                        .await
                        .map_err(guest_err)
                })
                .await
                .ok()
            }
            None => None,
        };
        self.release_vm(&rvm).await;
        Ok(raw.and_then(|r| parse_nix_manifest(&r)).unwrap_or_default())
    }

    /// Populates the host pull-through Nix cache by realizing `pkg` in an
    /// ephemeral zero-data utility run so subsequent microVMs get instant
    /// vsock cache hits.
    pub async fn prewarm_nix_package(
        &self,
        ctx: &CancellationToken,
        flake_ref: &str,
        pkg: &str,
    ) -> Result<PackageProgress, ProgressError<PackageProgress>> {
        let clean = valid_nix_attr(pkg).map_err(|e| io::Error::other(e.to_string()))?;
        match self
            .prewarm_nix_packages(ctx, flake_ref, std::slice::from_ref(&clean))
            .await
        {
            Err(e) => {
                let progress =
                    e.progress
                        .packages
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| PackageProgress {
                            name: clean.clone(),
                            status: "failed".into(),
                            error: e.error.to_string(),
                            ..PackageProgress::default()
                        });
                Err(ProgressError {
                    progress: Box::new(progress),
                    error: e.error,
                })
            }
            Ok(prog) => Ok(prog.packages.into_iter().next().unwrap_or(PackageProgress {
                name: clean,
                status: "installed".into(),
                ..PackageProgress::default()
            })),
        }
    }

    /// Realizes one or more nixpkgs attributes in a single ephemeral zero-data
    /// utility microVM so refreshing a multi-package toolbox warms the host
    /// pull-through Nix cache without booting concurrent VMs.
    pub async fn prewarm_nix_packages(
        &self,
        ctx: &CancellationToken,
        flake_ref: &str,
        pkgs: &[String],
    ) -> Result<RequestProgress, ProgressError<RequestProgress>> {
        let clean = normalize_nix_package_list(pkgs, MAX_TOOLBOX_PACKAGES)
            .map_err(|e| io::Error::other(e.to_string()))?;
        if clean.is_empty() {
            return Ok(RequestProgress::default());
        }
        let run_id = if clean.len() == 1 {
            format!("nix-prewarm-{}", clean[0].replace('.', "-"))
        } else {
            "nix-prewarm-toolbox".to_string()
        };
        let res = self
            .install_nix_packages_with_limit(
                ctx,
                &run_id,
                flake_ref,
                &clean,
                false,
                MAX_TOOLBOX_PACKAGES,
            )
            .await;
        // A fresh budget: the caller's context may be spent.
        let cctx = CancellationToken::new();
        let _ = within(
            Duration::from_secs(15),
            self.remove_workspace(&cctx, &run_id),
        )
        .await;
        res
    }

    /// Live host pull-through cache disk usage and hit rates.
    pub fn cache_stats(&self) -> CacheStats {
        let mut stats = self
            .cfg
            .cache_store
            .as_ref()
            .map(|c| c.stats())
            .unwrap_or_default();
        if let Some(gm) = &self.st.git_mirror {
            let bucket = gm.stats();
            stats.total_bytes = stats.total_bytes.saturating_add(bucket.bytes);
            stats.buckets.push(bucket);
        }
        if let Some(lfs) = &self.st.lfs_cache {
            let bucket = lfs.stats();
            stats.total_bytes = stats.total_bytes.saturating_add(bucket.bytes);
            stats.buckets.push(bucket);
        }
        stats
    }

    /// Removes cached pull-through artifacts for `kind` (or all).
    pub fn prune_cache(&self, kind: &str) -> io::Result<(i64, usize)> {
        let trimmed = kind.trim();
        if trimmed == CACHE_KIND_GIT {
            return match &self.st.git_mirror {
                Some(gm) => gm.prune_all(),
                None => Ok((0, 0)),
            };
        }
        if trimmed == CACHE_KIND_LFS {
            return match &self.st.lfs_cache {
                Some(lfs) => lfs.prune_all(),
                None => Ok((0, 0)),
            };
        }
        let (mut freed, mut removed) = match &self.cfg.cache_store {
            None => (0, 0),
            Some(c) => c.prune(trimmed).map_err(io::Error::other)?,
        };
        if (trimmed.is_empty() || trimmed == "all")
            && let Some(gm) = &self.st.git_mirror
        {
            let (gf, gr) = gm.prune_all()?;
            freed = freed.saturating_add(gf);
            removed = removed.saturating_add(gr);
        }
        if (trimmed.is_empty() || trimmed == "all")
            && let Some(lfs) = &self.st.lfs_cache
        {
            let (lf, lr) = lfs.prune_all()?;
            freed = freed.saturating_add(lf);
            removed = removed.saturating_add(lr);
        }
        Ok((freed, removed))
    }

    /// Evicts stale and over-budget artifacts from `kind` using throttled
    /// hit-mtime LRU tracking.
    pub fn prune_cache_lru(
        &self,
        kind: &str,
        max_age: Duration,
        max_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        if kind.trim() == CACHE_KIND_GIT {
            return match &self.st.git_mirror {
                Some(gm) => gm.prune_lru(max_age, max_bytes),
                None => Ok((0, 0)),
            };
        }
        if kind.trim() == CACHE_KIND_LFS {
            return match &self.st.lfs_cache {
                Some(lfs) => lfs.prune_lru(max_age, max_bytes),
                None => Ok((0, 0)),
            };
        }
        match &self.cfg.cache_store {
            None => Ok((0, 0)),
            Some(c) => c
                .prune_lru(kind, max_age, max_bytes)
                .map_err(io::Error::other),
        }
    }

    /// Evicts stale and over-budget compiled Rust build cache artifacts with
    /// both per-repo and total caps.
    pub fn prune_build_cache_lru(
        &self,
        max_age: Duration,
        max_total_bytes: u64,
        max_per_repo_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        match &self.cfg.cache_store {
            None => Ok((0, 0)),
            Some(c) => c
                .prune_build_cache_lru(max_age, max_total_bytes, max_per_repo_bytes)
                .map_err(io::Error::other),
        }
    }

    fn nix_cache_counts(&self) -> (i64, i64) {
        let Some(c) = &self.cfg.cache_store else {
            return (0, 0);
        };
        c.stats()
            .buckets
            .iter()
            .find(|b| b.kind == CACHE_KIND_NIX)
            .map(|b| (b.hits, b.misses))
            .unwrap_or((0, 0))
    }
}

impl RunDependencyBackend for MicroVm {
    fn install_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        flake_ref: &'a str,
        pkgs: &'a [String],
        allow_unfree: bool,
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<RequestProgress, ProgressError<RequestProgress>>,
    > {
        Box::pin(MicroVm::install_nix_packages(
            self,
            ctx,
            run_id,
            flake_ref,
            pkgs,
            allow_unfree,
        ))
    }

    fn list_run_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<Vec<String>>> {
        Box::pin(MicroVm::list_run_nix_packages(self, ctx, run_id))
    }

    fn prewarm_nix_package<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        flake_ref: &'a str,
        pkg: &'a str,
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<PackageProgress, ProgressError<PackageProgress>>,
    > {
        Box::pin(MicroVm::prewarm_nix_package(self, ctx, flake_ref, pkg))
    }

    fn cache_stats(&self) -> CacheStats {
        MicroVm::cache_stats(self)
    }

    fn prune_cache(&self, kind: &str) -> io::Result<(i64, usize)> {
        MicroVm::prune_cache(self, kind)
    }

    fn set_nixpkgs_rev(&self, rev: &str) {
        MicroVm::set_nixpkgs_rev(self, rev);
    }
}

impl BatchPrewarmBackend for MicroVm {
    fn prewarm_nix_packages<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        flake_ref: &'a str,
        pkgs: &'a [String],
    ) -> crate::microvm::driver::BoxFuture<
        'a,
        Result<RequestProgress, ProgressError<RequestProgress>>,
    > {
        Box::pin(MicroVm::prewarm_nix_packages(self, ctx, flake_ref, pkgs))
    }
}

impl CacheLruBackend for MicroVm {
    fn prune_cache_lru(
        &self,
        kind: &str,
        max_age: Duration,
        max_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        MicroVm::prune_cache_lru(self, kind, max_age, max_bytes)
    }

    fn prune_build_cache_lru(
        &self,
        max_age: Duration,
        max_total_bytes: u64,
        max_per_repo_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        MicroVm::prune_build_cache_lru(self, max_age, max_total_bytes, max_per_repo_bytes)
    }
}

#[cfg(test)]
#[path = "microvm_vmdeps_tests.rs"]
mod tests;
