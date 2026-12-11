//! Shared VM runtime, disk lifecycle, egress/cache bootstrap, and orphan
//! cleanup primitives shared across Persona Runs (`microvm_backend.rs`),
//! Custom Apps (`microvm_customapp.rs`), Dev Workspaces
//! (`microvm_dev_workspace.rs`), and Unified Desktop VMs (`desktop_vm.rs`).
//!
//! Keeps domain-specific orchestration thin while ensuring every VM surface
//! inherits the same sparse ext4 / APFS `clonefile` helpers, hardened vsock
//! `Egress` + `CacheStore` + `git.vesper.internal` stack, VirtIOFS host-folder
//! sanitization, and bounded shutdown behavior.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use vesper_guest_proto::FileWrite;

use super::disk;
use super::microvm_hostfolders::ensure_safe_host_git_config;
use super::microvm_trust::apply_trust_env;
use crate::microvm::{DriveSpec, Egress, EgressConfig, VirtioFsSpec, Vm};

/// Shared host runtime services extracted from [`super::microvm_backend::MicroVm`]
/// so unified Desktop/Workspace VMs reuse the persona runner's hardened vsock
/// egress, pull-through caches (`nix`/`npm`/`gomod`/`crates`/`oci`/`sccache`),
/// secret-free `git.vesper.internal` proxy, extra CA certificates, and cache
/// drives without maintaining a second networking or caching stack.
#[derive(Clone)]
pub struct VmRuntimeServices {
    pub egress_factory: Arc<dyn Fn() -> Arc<Egress> + Send + Sync>,
    pub cache_drives: Vec<DriveSpec>,
    pub bootstrap_files: Vec<FileWrite>,
    pub shell_env: HashMap<String, String>,
    pub extra_ca_certs: Vec<u8>,
    pub start_nix_daemon: bool,
}

impl VmRuntimeServices {
    /// Builds a fresh hardened [`Egress`] instance for a newly booted VM.
    pub fn build_egress(&self) -> Arc<Egress> {
        (self.egress_factory)()
    }

    /// Returns the shared shell environment (including pull-through cache vars
    /// and extra CA bundle trust vars).
    pub fn base_env(&self) -> HashMap<String, String> {
        let mut env = self.shell_env.clone();
        apply_trust_env(&self.extra_ca_certs, &mut env);
        env
    }
}

/// Convenience builder for a minimal [`VmRuntimeServices`] from an [`EgressConfig`].
pub fn runtime_services_from_egress(egress_cfg: EgressConfig) -> VmRuntimeServices {
    let factory: Arc<dyn Fn() -> Arc<Egress> + Send + Sync> = Arc::new(move || {
        Arc::new(Egress::new(EgressConfig {
            api_handler: egress_cfg.api_handler.clone(),
            cache_handler: egress_cfg.cache_handler.clone(),
            git_handler: egress_cfg.git_handler.clone(),
            resolver: egress_cfg.resolver.clone(),
            test_upstreams: egress_cfg.test_upstreams.clone(),
            ..EgressConfig::default()
        }))
    });
    VmRuntimeServices {
        egress_factory: factory,
        cache_drives: Vec::new(),
        bootstrap_files: Vec::new(),
        shell_env: HashMap::new(),
        extra_ca_certs: Vec::new(),
        start_nix_daemon: false,
    }
}

/// Returns true when `path` contains the ext4 superblock magic (`0xEF53` LE at
/// byte offset `1024 + 0x38`).
pub fn has_ext4_magic(path: &Path) -> bool {
    use std::os::unix::fs::FileExt;
    let Ok(f) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 2];
    f.read_exact_at(&mut buf, 1024 + 0x38).is_ok() && buf == [0x53, 0xEF]
}

/// Ensures a sparse ext4 overlay image exists at `path` with apparent length
/// `size_bytes`. Formats it via `mkfs.ext4` when available on the host; on
/// hosts without `mkfs.ext4` (or in unit tests), retains the sparse file.
pub fn ensure_sparse_ext4_disk(
    path: &Path,
    size_bytes: u64,
    label: &str,
) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create disk parent dir: {e}"))?;
    }
    if path.exists() {
        return Ok(path.to_path_buf());
    }
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| format!("create overlay disk: {e}"))?;
    f.set_len(size_bytes)
        .map_err(|e| format!("size overlay disk: {e}"))?;
    drop(f);
    if let Some(mkfs) = find_mkfs_ext4() {
        let _ = std::process::Command::new(mkfs)
            .args(["-L", label, "-F", "-q"])
            .arg(path)
            .status();
    }
    Ok(path.to_path_buf())
}

/// Atomically restores `dst` from APFS snapshot `src` via `clonefile(2)` (or
/// sparse copy on Linux) into a sibling temp file followed by `fs::rename`,
/// ensuring a crash mid-restore never leaves `dst` truncated or missing.
pub fn atomic_clone_replace(src: &Path, dst: &Path) -> Result<(), String> {
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(".restore");
    let tmp = PathBuf::from(tmp_os);
    disk::clone_file(src, &tmp).map_err(|e| format!("clone snapshot: {e}"))?;
    fs::rename(&tmp, dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("commit restored disk: {e}")
    })
}

/// Validates and converts host directory paths into VirtIOFS share specs
/// (`vesper-host-0`, `vesper-host-1`, ...), neutralizing dangerous repository
/// `.git/config` hooks via [`ensure_safe_host_git_config`].
pub fn build_host_virtiofs_shares(host_paths: &[String]) -> Result<Vec<VirtioFsSpec>, String> {
    let mut out = Vec::with_capacity(host_paths.len());
    for (idx, raw) in host_paths.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(format!(
                "host share path {trimmed:?} must be an absolute path"
            ));
        }
        if !path.is_dir() {
            return Err(format!(
                "host share path {trimmed:?} does not exist or is not a directory"
            ));
        }
        ensure_safe_host_git_config(&path);
        out.push(VirtioFsSpec {
            tag: format!("vesper-host-{idx}"),
            host_dir: path,
            read_only: false,
        });
    }
    Ok(out)
}

/// Bootstraps a newly booted Linux guest VM with shared runtime files
/// (`nix.conf`, `registry.json`, `.cargo/config.toml`), extra CA certificates,
/// and optionally starts `nix-daemon`.
pub async fn bootstrap_guest_runtime(
    vm: &Arc<dyn Vm>,
    services: &VmRuntimeServices,
) -> Result<(), String> {
    let client = vm.client();
    if !services.bootstrap_files.is_empty() {
        tokio::time::timeout(
            Duration::from_secs(10),
            client.write_files(services.bootstrap_files.clone()),
        )
        .await
        .map_err(|_| "timed out writing guest runtime config".to_owned())?
        .map_err(|e| format!("write guest runtime config: {e}"))?;
    }
    if services.start_nix_daemon {
        let _ = tokio::time::timeout(Duration::from_secs(10), client.start_nix_daemon()).await;
    }
    Ok(())
}

/// Gracefully stops a VM with a bounded pre-stop hook timeout followed by
/// `vm.stop()`.
pub async fn stop_vm_bounded<F>(vm: &Arc<dyn Vm>, pre_stop: Option<F>, pre_stop_timeout: Duration)
where
    F: std::future::Future<Output = ()>,
{
    if let Some(fut) = pre_stop {
        let _ = tokio::time::timeout(pre_stop_timeout, fut).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), vm.stop()).await;
}

/// Reaps stale temp files (`*.tmp`, `*.restore`) and incomplete orphan
/// directories (missing `desktop.json` older than `grace`) under
/// `state_dir/desktops/`, without ever deleting valid user desktops or their
/// named APFS snapshots.
pub fn reap_desktop_temp_artifacts(state_dir: &Path, grace: Duration) -> io::Result<(u64, usize)> {
    let root = state_dir.join("desktops");
    let rd = match fs::read_dir(&root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e),
    };
    let now = SystemTime::now();
    let mut freed = 0u64;
    let mut removed = 0usize;

    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);

        if meta.file_type().is_dir() {
            let meta_json = path.join("desktop.json");
            if !meta_json.exists() && age >= grace {
                let bytes = disk::allocated_bytes(&path).unwrap_or(0);
                if fs::remove_dir_all(&path).is_ok() {
                    freed = freed.saturating_add(bytes);
                    removed += 1;
                }
                continue;
            }
            // Inside a valid desktop directory, only remove stale temp files
            // left by interrupted metadata writes or snapshot restores.
            if let Ok(inner) = fs::read_dir(&path) {
                for child in inner.flatten() {
                    let cpath = child.path();
                    let Some(name) = cpath.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !(name.ends_with(".tmp") || name.ends_with(".restore")) {
                        continue;
                    }
                    let c_age = fs::symlink_metadata(&cpath)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|m| now.duration_since(m).ok())
                        .unwrap_or(Duration::ZERO);
                    if c_age < grace {
                        continue;
                    }
                    let bytes = disk::allocated_bytes(&cpath).unwrap_or(0);
                    if fs::remove_file(&cpath).is_ok() {
                        freed = freed.saturating_add(bytes);
                        removed += 1;
                    }
                }
            }
        }
    }
    Ok((freed, removed))
}

fn find_mkfs_ext4() -> Option<PathBuf> {
    for candidate in [
        "/sbin/mkfs.ext4",
        "/usr/sbin/mkfs.ext4",
        "/usr/bin/mkfs.ext4",
    ] {
        let p = Path::new(candidate);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reap_desktop_temp_artifacts_preserves_valid_desktops_and_cleans_orphans() {
        let tmp = tempfile::tempdir().unwrap();
        let desktops = tmp.path().join("desktops");

        // 1. Valid desktop with a stale .restore temp file and a real snapshot.
        let valid = desktops.join("dt-valid");
        fs::create_dir_all(valid.join("snapshots")).unwrap();
        fs::write(valid.join("desktop.json"), b"{}").unwrap();
        fs::write(valid.join("overlay.ext4"), vec![1u8; 4096]).unwrap();
        fs::write(valid.join("snapshots/s1.ext4"), vec![2u8; 4096]).unwrap();
        fs::write(valid.join("overlay.ext4.restore"), vec![3u8; 8192]).unwrap();

        // 2. Crashed orphan directory missing desktop.json.
        let orphan = desktops.join("dt-orphan");
        fs::create_dir_all(&orphan).unwrap();
        fs::write(orphan.join("overlay.ext4"), vec![4u8; 8192]).unwrap();

        let (freed, count) = reap_desktop_temp_artifacts(tmp.path(), Duration::ZERO).unwrap();
        assert_eq!(count, 2);
        assert!(freed > 0);
        assert!(!orphan.exists(), "orphan dir should be reaped");
        assert!(
            !valid.join("overlay.ext4.restore").exists(),
            "stale .restore file should be reaped"
        );
        assert!(valid.join("desktop.json").exists());
        assert!(valid.join("overlay.ext4").exists());
        assert!(valid.join("snapshots/s1.ext4").exists());
    }

    #[test]
    fn build_host_virtiofs_shares_validates_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let ok = build_host_virtiofs_shares(&[tmp.path().display().to_string()]).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].tag, "vesper-host-0");
        assert!(!ok[0].read_only);

        assert!(build_host_virtiofs_shares(&["relative/path".into()]).is_err());
        assert!(build_host_virtiofs_shares(&["/nonexistent/vesper/path/12345".into()]).is_err());
    }

    #[test]
    fn has_ext4_magic_distinguishes_zeroed_sparse_from_formatted_image() {
        use std::os::unix::fs::FileExt;
        let tmp = tempfile::tempdir().unwrap();
        let disk = tmp.path().join("overlay.ext4");
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&disk)
            .unwrap();
        f.set_len(2 * 1024 * 1024).unwrap();
        assert!(!has_ext4_magic(&disk));
        f.write_all_at(&[0x53, 0xEF], 1024 + 0x38).unwrap();
        assert!(has_ext4_magic(&disk));
    }
}
