//! Physical vs apparent runner storage accounting, orphan directory inspection,
//! and storage-prune contracts for `StateDir/runs/`, `mac-sandbox/`, caches,
//! and VM images.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::disk::{DiskUsage, disk_usage};

/// Grace period before an unrecognized directory under `StateDir/runs/` or
/// `StateDir/spares/` is reaped as an orphan, preventing races with runs
/// mid-creation.
pub const ORPHAN_DIR_GRACE: Duration = Duration::from_secs(15 * 60);

/// Default retention window for failed/cancelled non-chat run workspaces.
pub const DEFAULT_FAILED_WORKSPACE_TTL: Duration = Duration::from_secs(72 * 3600);

/// Default window after which repeated checkpoint failures are abandoned so
/// workspace disk can be reclaimed.
pub const DEFAULT_CHECKPOINT_RETRY_TTL: Duration = Duration::from_secs(24 * 3600);

/// Default soft physical disk cap for `StateDir/runs/` (100 GiB).
pub const DEFAULT_MAX_RUNS_DISK_BYTES: u64 = 100 * 1024 * 1024 * 1024;

/// Physical vs apparent byte breakdown for one storage category.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageCategoryUsage {
    pub category: String,
    pub path: String,
    pub physical_bytes: u64,
    pub apparent_bytes: u64,
    pub item_count: u64,
}

/// Complete physical/apparent storage breakdown for a runner host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerStorageReport {
    pub total_physical_bytes: u64,
    pub total_apparent_bytes: u64,
    pub runs_budget_bytes: u64,
    pub runs_over_budget: bool,
    pub categories: Vec<StorageCategoryUsage>,
}

/// One directory entry observed under `StateDir/runs/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunDirEntry {
    pub name: String,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub allocated_bytes: u64,
    pub apparent_bytes: u64,
    pub active: bool,
    pub has_legacy_macos_dir: bool,
    pub macos_allocated_bytes: u64,
}

/// One per-run staging directory under `StateDir/mac-sandbox/runs/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacSandboxRunDirEntry {
    pub name: String,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub allocated_bytes: u64,
    pub active: bool,
}

/// One ephemeral Desktop Playground overlay directory under
/// `StateDir/desktop-playgrounds/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPlaygroundDirEntry {
    pub name: String,
    pub path: PathBuf,
    pub modified: SystemTime,
    pub allocated_bytes: u64,
    pub active: bool,
}

/// Outcome of a storage prune pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoragePruneResult {
    pub target: String,
    pub freed_bytes: u64,
    pub removed_items: usize,
}

/// Storage inspection and pruning operations implemented by disk-backed runner
/// backends (specifically [`super::microvm_backend::MicroVm`]).
pub trait RunnerStorageBackend: Send + Sync {
    /// Lists every directory under `StateDir/runs/` with physical accounting.
    fn list_run_dirs(&self) -> io::Result<Vec<RunDirEntry>>;

    /// Removes an orphaned or stale directory directly under `StateDir/runs/`.
    /// Refuses if a VM is currently active for `name`. Returns freed physical bytes.
    fn remove_orphan_run_dir(&self, name: &str) -> io::Result<u64>;

    /// Removes a legacy `runs/<run_id>/macos/` guest disk directory, returning
    /// freed physical bytes.
    fn remove_legacy_macos_dir(&self, run_id: &str) -> io::Result<u64>;

    /// Lists per-run staging directories under `StateDir/mac-sandbox/runs/`.
    fn list_mac_sandbox_run_dirs(&self) -> io::Result<Vec<MacSandboxRunDirEntry>>;

    /// Removes an idle per-run staging directory under `StateDir/mac-sandbox/runs/`.
    fn remove_mac_sandbox_run_dir(&self, name: &str) -> io::Result<u64>;

    /// Lists ephemeral Desktop Playground overlay directories under
    /// `StateDir/desktop-playgrounds/`.
    fn list_desktop_playground_dirs(&self) -> io::Result<Vec<DesktopPlaygroundDirEntry>> {
        Ok(Vec::new())
    }

    /// Removes an idle ephemeral Desktop Playground overlay directory under
    /// `StateDir/desktop-playgrounds/`. Returns freed physical bytes.
    fn remove_desktop_playground_dir(&self, _name: &str) -> io::Result<u64> {
        Ok(0)
    }

    /// Reaps `StateDir/spares/` subdirectories not owned by an active spare VM
    /// whose mtime is older than `grace`. Returns `(freed_bytes, removed_count)`.
    fn reap_stale_spares(&self, grace: Duration) -> io::Result<(u64, usize)>;

    /// Reaps stale temporary files (`*.tmp`, `*.restore`) and incomplete orphan
    /// directories under `StateDir/desktops/` older than `grace`, never removing
    /// valid user desktops or named APFS snapshots.
    fn reap_stale_desktop_artifacts(&self, _grace: Duration) -> io::Result<(u64, usize)> {
        Ok((0, 0))
    }

    /// Computes physical vs apparent storage breakdown across runner categories.
    fn storage_breakdown(&self, runs_budget_bytes: u64) -> RunnerStorageReport;

    /// Executes an on-demand storage prune (`idle_vm_disks`, `legacy_macos`,
    /// `mac_sandbox`, `orphans`, `all`).
    fn prune_storage(&self, target: &str) -> io::Result<StoragePruneResult>;
}

fn dir_modified(path: &Path) -> SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn count_direct_entries(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().count() as u64)
        .unwrap_or(0)
}

fn category_usage(name: &str, path: &Path, item_count: Option<u64>) -> StorageCategoryUsage {
    let usage = disk_usage(path).unwrap_or_default();
    StorageCategoryUsage {
        category: name.to_string(),
        path: path.display().to_string(),
        physical_bytes: usage.allocated_bytes,
        apparent_bytes: usage.apparent_bytes,
        item_count: item_count.unwrap_or(usage.file_count),
    }
}

/// Computes the standard storage breakdown for a runner `state_dir` (and
/// optional separate `vm_dir` / `cache_dir`).
pub fn inspect_state_dir_storage(
    state_dir: &Path,
    cache_dir: Option<&Path>,
    vm_dir: Option<&Path>,
    runs_budget_bytes: u64,
) -> RunnerStorageReport {
    inspect_state_dir_storage_with_blobs(state_dir, cache_dir, vm_dir, None, runs_budget_bytes)
}

/// Computes the storage breakdown for a runner `state_dir` including an
/// optional local `blob_dir` (`BLOB_DIR`).
pub fn inspect_state_dir_storage_with_blobs(
    state_dir: &Path,
    cache_dir: Option<&Path>,
    vm_dir: Option<&Path>,
    blob_dir: Option<&Path>,
    runs_budget_bytes: u64,
) -> RunnerStorageReport {
    let runs_dir = state_dir.join("runs");
    let desktops_dir = state_dir.join("desktops");
    let desktop_playgrounds_dir = state_dir.join("desktop-playgrounds");
    let custom_apps_dir = state_dir.join("custom-apps");
    let mac_sandbox_dir = state_dir.join("mac-sandbox");
    let cache_root = cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| state_dir.join("cache"));
    let build_cache_dir = cache_root.join("build");
    let git_cache_dir = cache_root.join("git");
    let lfs_cache_dir = cache_root.join("lfs");

    // Pull-through cache excludes `build/`, `git/`, and `lfs/` subdirs so
    // categories don't double-count.
    let mut pt_usage = DiskUsage::default();
    for bucket in ["goproxy", "npm", "nix", "oci", "crates"] {
        if let Ok(u) = disk_usage(&cache_root.join(bucket)) {
            pt_usage.allocated_bytes = pt_usage.allocated_bytes.saturating_add(u.allocated_bytes);
            pt_usage.apparent_bytes = pt_usage.apparent_bytes.saturating_add(u.apparent_bytes);
            pt_usage.file_count = pt_usage.file_count.saturating_add(u.file_count);
        }
    }

    let runs = category_usage("runs", &runs_dir, Some(count_direct_entries(&runs_dir)));
    let desktops = category_usage(
        "desktops",
        &desktops_dir,
        Some(count_direct_entries(&desktops_dir)),
    );
    let desktop_overlays = category_usage(
        "desktop_overlays",
        &desktop_playgrounds_dir,
        Some(count_direct_entries(&desktop_playgrounds_dir)),
    );
    let custom_apps = category_usage(
        "custom_apps",
        &custom_apps_dir,
        Some(count_direct_entries(&custom_apps_dir)),
    );
    let mac_sandbox = category_usage(
        "mac_sandbox",
        &mac_sandbox_dir,
        Some(count_direct_entries(&mac_sandbox_dir.join("runs"))),
    );
    let pull_through = StorageCategoryUsage {
        category: "cache_pull_through".to_string(),
        path: cache_root.display().to_string(),
        physical_bytes: pt_usage.allocated_bytes,
        apparent_bytes: pt_usage.apparent_bytes,
        item_count: pt_usage.file_count,
    };
    let cache_build = category_usage("cache_build", &build_cache_dir, None);
    let cache_git = category_usage(
        "cache_git",
        &git_cache_dir,
        Some(count_direct_entries(&git_cache_dir)),
    );
    let cache_lfs = category_usage("cache_lfs", &lfs_cache_dir, None);

    // VM images + templates + spares.
    let mut vm_usage = DiskUsage::default();
    let templates_dir = state_dir.join("templates");
    let spares_dir = state_dir.join("spares");
    for extra in [&templates_dir, &spares_dir] {
        if let Ok(u) = disk_usage(extra) {
            vm_usage.allocated_bytes = vm_usage.allocated_bytes.saturating_add(u.allocated_bytes);
            vm_usage.apparent_bytes = vm_usage.apparent_bytes.saturating_add(u.apparent_bytes);
            vm_usage.file_count = vm_usage.file_count.saturating_add(u.file_count);
        }
    }
    let vm_images_path = if let Some(vd) = vm_dir {
        // Avoid double-counting if vm_dir == state_dir.
        if vd != state_dir {
            for name in [
                "vmlinux",
                "rootfs.ext4",
                "desktop-base.erofs",
                "macos-golden",
            ] {
                if let Ok(u) = disk_usage(&vd.join(name)) {
                    vm_usage.allocated_bytes =
                        vm_usage.allocated_bytes.saturating_add(u.allocated_bytes);
                    vm_usage.apparent_bytes =
                        vm_usage.apparent_bytes.saturating_add(u.apparent_bytes);
                    vm_usage.file_count = vm_usage.file_count.saturating_add(u.file_count);
                }
            }
        } else {
            for name in [
                "vmlinux",
                "rootfs.ext4",
                "desktop-base.erofs",
                "macos-golden",
            ] {
                if let Ok(u) = disk_usage(&state_dir.join(name)) {
                    vm_usage.allocated_bytes =
                        vm_usage.allocated_bytes.saturating_add(u.allocated_bytes);
                    vm_usage.apparent_bytes =
                        vm_usage.apparent_bytes.saturating_add(u.apparent_bytes);
                    vm_usage.file_count = vm_usage.file_count.saturating_add(u.file_count);
                }
            }
        }
        vd.display().to_string()
    } else {
        state_dir.display().to_string()
    };
    let vm_images = StorageCategoryUsage {
        category: "vm_images".to_string(),
        path: vm_images_path,
        physical_bytes: vm_usage.allocated_bytes,
        apparent_bytes: vm_usage.apparent_bytes,
        item_count: vm_usage.file_count,
    };

    let budgeted_physical = runs
        .physical_bytes
        .saturating_add(desktop_overlays.physical_bytes);
    let runs_over_budget = runs_budget_bytes > 0 && budgeted_physical > runs_budget_bytes;
    let mut categories = vec![
        runs,
        desktops,
        desktop_overlays,
        custom_apps,
        mac_sandbox,
        pull_through,
        cache_build,
        cache_git,
        cache_lfs,
        vm_images,
    ];
    if let Some(bd) = blob_dir.filter(|p| !p.as_os_str().is_empty() && !p.starts_with(state_dir)) {
        categories.push(category_usage("blobs", bd, None));
    }
    let total_physical_bytes = categories
        .iter()
        .fold(0u64, |acc, c| acc.saturating_add(c.physical_bytes));
    let total_apparent_bytes = categories
        .iter()
        .fold(0u64, |acc, c| acc.saturating_add(c.apparent_bytes));

    RunnerStorageReport {
        total_physical_bytes,
        total_apparent_bytes,
        runs_budget_bytes,
        runs_over_budget,
        categories,
    }
}

/// Scans `StateDir/runs/` and returns one [`RunDirEntry`] per child directory.
pub fn scan_run_dirs(
    state_dir: &Path,
    is_active: impl Fn(&str) -> bool,
) -> io::Result<Vec<RunDirEntry>> {
    let runs_dir = state_dir.join("runs");
    let rd = match std::fs::read_dir(&runs_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let usage = disk_usage(&path).unwrap_or_default();
        let macos_dir = path.join("macos");
        let has_legacy_macos_dir = macos_dir.is_dir();
        let macos_allocated_bytes = if has_legacy_macos_dir {
            disk_usage(&macos_dir)
                .map(|u| u.allocated_bytes)
                .unwrap_or(0)
        } else {
            0
        };
        out.push(RunDirEntry {
            active: is_active(&name),
            modified: dir_modified(&path),
            allocated_bytes: usage.allocated_bytes,
            apparent_bytes: usage.apparent_bytes,
            has_legacy_macos_dir,
            macos_allocated_bytes,
            name,
            path,
        });
    }
    Ok(out)
}

/// Scans `StateDir/mac-sandbox/runs/` and returns one entry per child directory.
pub fn scan_mac_sandbox_run_dirs(
    state_dir: &Path,
    is_active: impl Fn(&str) -> bool,
) -> io::Result<Vec<MacSandboxRunDirEntry>> {
    let dir = state_dir.join("mac-sandbox").join("runs");
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let allocated_bytes = disk_usage(&path).map(|u| u.allocated_bytes).unwrap_or(0);
        out.push(MacSandboxRunDirEntry {
            active: is_active(&name),
            modified: dir_modified(&path),
            allocated_bytes,
            name,
            path,
        });
    }
    Ok(out)
}

/// Scans `StateDir/desktop-playgrounds/` and returns one entry per child
/// directory.
pub fn scan_desktop_playground_dirs(
    state_dir: &Path,
    is_active: impl Fn(&str) -> bool,
) -> io::Result<Vec<DesktopPlaygroundDirEntry>> {
    let dir = state_dir.join("desktop-playgrounds");
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let allocated_bytes = disk_usage(&path).map(|u| u.allocated_bytes).unwrap_or(0);
        out.push(DesktopPlaygroundDirEntry {
            active: is_active(&name),
            modified: dir_modified(&path),
            allocated_bytes,
            name,
            path,
        });
    }
    Ok(out)
}

/// High-level storage grouping (`runs`, `desktop_overlays`, `cache`, `blobs`)
/// derived from a runner storage category array (plus optional local
/// `BLOB_DIR` fallback when the runner report omits `blobs`).
pub fn summarize_storage_groups(
    categories: &[serde_json::Value],
    fallback_blob_dir: Option<&Path>,
) -> serde_json::Value {
    let mut runs = (0u64, 0u64, 0u64);
    let mut desktop_overlays = (0u64, 0u64, 0u64);
    let mut cache = (0u64, 0u64, 0u64);
    let mut blobs = (0u64, 0u64, 0u64);
    let mut saw_blobs = false;

    for cat in categories {
        let name = cat.get("category").and_then(|v| v.as_str()).unwrap_or("");
        let phys = cat
            .get("physical_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let app = cat
            .get("apparent_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let items = cat.get("item_count").and_then(|v| v.as_u64()).unwrap_or(0);
        let acc = match name {
            "runs" | "mac_sandbox" => &mut runs,
            "desktop_overlays" | "desktops" => &mut desktop_overlays,
            "cache_pull_through" | "cache_build" | "cache_git" | "cache_lfs" => &mut cache,
            "blobs" => {
                saw_blobs = true;
                &mut blobs
            }
            _ => continue,
        };
        acc.0 = acc.0.saturating_add(phys);
        acc.1 = acc.1.saturating_add(app);
        acc.2 = acc.2.saturating_add(items);
    }

    if !saw_blobs
        && let Some(bd) = fallback_blob_dir.filter(|p| !p.as_os_str().is_empty())
        && let Ok(u) = disk_usage(bd)
    {
        blobs = (u.allocated_bytes, u.apparent_bytes, u.file_count);
    }

    let group = |(p, a, n): (u64, u64, u64)| {
        serde_json::json!({
            "physical_bytes": p,
            "apparent_bytes": a,
            "item_count": n,
        })
    };
    serde_json::json!({
        "runs": group(runs),
        "desktop_overlays": group(desktop_overlays),
        "cache": group(cache),
        "blobs": group(blobs),
    })
}

/// Formats bytes concisely for human-readable CLI output (`vesper doctor --storage`).
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a [`RunnerStorageReport`] as a readable CLI table.
pub fn format_storage_report(report: &RunnerStorageReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "vesper runner storage — physical: {}  apparent: {}",
        format_bytes(report.total_physical_bytes),
        format_bytes(report.total_apparent_bytes),
    );
    if report.runs_budget_bytes > 0 {
        let status = if report.runs_over_budget {
            "OVER BUDGET"
        } else {
            "within budget"
        };
        let _ = writeln!(
            out,
            "runs/ physical cap: {} ({status})",
            format_bytes(report.runs_budget_bytes)
        );
    } else {
        let _ = writeln!(out, "runs/ physical cap: unlimited");
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "  {:<20} {:>12} {:>12} {:>8}  PATH",
        "CATEGORY", "PHYSICAL", "APPARENT", "ITEMS"
    );
    for cat in &report.categories {
        let _ = writeln!(
            out,
            "  {:<20} {:>12} {:>12} {:>8}  {}",
            cat.category,
            format_bytes(cat.physical_bytes),
            format_bytes(cat.apparent_bytes),
            cat.item_count,
            cat.path,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::os::unix::fs::FileExt;

    #[test]
    fn inspect_state_dir_reports_physical_vs_apparent_categories() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let runs = tmp.path().join("runs").join("run-1");
        std::fs::create_dir_all(runs.join("macos")).expect("mkdir runs");
        // Sparse 16 MiB file inside runs/run-1
        let sparse = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(runs.join("workspace.ext4"))
            .expect("open sparse");
        sparse.set_len(16 << 20).expect("set_len");
        sparse.write_all_at(b"z", (16 << 20) - 1).expect("write");
        drop(sparse);
        std::fs::write(runs.join("macos").join("disk.img"), vec![1u8; 64 << 10]).expect("macos");

        std::fs::create_dir_all(tmp.path().join("cache/crates")).expect("mkdir crates");
        std::fs::write(
            tmp.path().join("cache/crates/foo.crate"),
            vec![2u8; 32 << 10],
        )
        .expect("crate");
        std::fs::create_dir_all(tmp.path().join("cache/build/repo-a")).expect("mkdir build");
        std::fs::write(
            tmp.path().join("cache/build/repo-a/obj"),
            vec![3u8; 48 << 10],
        )
        .expect("build");
        std::fs::create_dir_all(tmp.path().join("cache/git/mirror.git")).expect("mkdir git");
        std::fs::write(
            tmp.path().join("cache/git/mirror.git/pack"),
            vec![4u8; 16 << 10],
        )
        .expect("git");

        let report = inspect_state_dir_storage(tmp.path(), None, None, 1024);
        let runs_cat = report
            .categories
            .iter()
            .find(|c| c.category == "runs")
            .expect("runs cat");
        assert!(runs_cat.apparent_bytes >= 16 << 20);
        assert!(runs_cat.physical_bytes < runs_cat.apparent_bytes);
        assert!(report.runs_over_budget);

        let pt = report
            .categories
            .iter()
            .find(|c| c.category == "cache_pull_through")
            .expect("pt");
        assert!(pt.physical_bytes > 0);
        let bld = report
            .categories
            .iter()
            .find(|c| c.category == "cache_build")
            .expect("build");
        assert!(bld.physical_bytes > 0);
        let git = report
            .categories
            .iter()
            .find(|c| c.category == "cache_git")
            .expect("git");
        assert!(git.physical_bytes > 0);

        // Verify unified desktops, custom_apps, and desktop-base.erofs accounting.
        std::fs::create_dir_all(tmp.path().join("desktops/dt-1")).expect("mkdir desktops");
        std::fs::write(
            tmp.path().join("desktops/dt-1/overlay.ext4"),
            vec![5u8; 32 << 10],
        )
        .expect("desktop overlay");
        std::fs::create_dir_all(tmp.path().join("custom-apps/app-1")).expect("mkdir apps");
        std::fs::write(
            tmp.path().join("custom-apps/app-1/workspace.ext4"),
            vec![6u8; 16 << 10],
        )
        .expect("app disk");
        std::fs::write(tmp.path().join("desktop-base.erofs"), vec![7u8; 64 << 10])
            .expect("desktop image");
        let report2 = inspect_state_dir_storage(tmp.path(), None, Some(tmp.path()), 1024);
        assert!(
            report2
                .categories
                .iter()
                .find(|c| c.category == "desktops")
                .expect("desktops cat")
                .physical_bytes
                > 0
        );
        assert!(
            report2
                .categories
                .iter()
                .find(|c| c.category == "custom_apps")
                .expect("custom_apps cat")
                .physical_bytes
                > 0
        );
        assert!(
            report2
                .categories
                .iter()
                .find(|c| c.category == "vm_images")
                .expect("vm_images cat")
                .physical_bytes
                >= 64 << 10
        );

        let text = format_storage_report(&report);
        assert!(text.contains("OVER BUDGET"));
        assert!(text.contains("cache_build"));
        assert!(text.contains("cache_git"));
        assert!(text.contains("cache_lfs"));
        assert!(text.contains("desktop_overlays"));
    }

    #[test]
    fn storage_separates_runs_desktop_overlays_cache_lfs_and_blobs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let blobs = tempfile::tempdir().expect("blobs tempdir");

        std::fs::create_dir_all(tmp.path().join("runs/r1")).unwrap();
        std::fs::write(tmp.path().join("runs/r1/disk.img"), vec![1u8; 32 << 10]).unwrap();
        std::fs::create_dir_all(tmp.path().join("desktop-playgrounds/pg-1")).unwrap();
        std::fs::write(
            tmp.path().join("desktop-playgrounds/pg-1/overlay.ext4"),
            vec![2u8; 48 << 10],
        )
        .unwrap();
        std::fs::create_dir_all(tmp.path().join("cache/lfs/ab/cd")).unwrap();
        std::fs::write(tmp.path().join("cache/lfs/ab/cd/obj"), vec![3u8; 64 << 10]).unwrap();
        std::fs::write(blobs.path().join("asset.bin"), vec![4u8; 24 << 10]).unwrap();

        let report = inspect_state_dir_storage_with_blobs(
            tmp.path(),
            None,
            None,
            Some(blobs.path()),
            1024 * 1024,
        );
        let find = |name: &str| {
            report
                .categories
                .iter()
                .find(|c| c.category == name)
                .unwrap_or_else(|| panic!("missing category {name}"))
        };
        assert!(find("runs").physical_bytes > 0);
        assert!(find("desktop_overlays").physical_bytes > 0);
        assert_eq!(find("desktop_overlays").item_count, 1);
        assert!(find("cache_lfs").physical_bytes > 0);
        assert!(find("blobs").physical_bytes > 0);

        let cats_json: Vec<serde_json::Value> = report
            .categories
            .iter()
            .map(|c| serde_json::to_value(c).unwrap())
            .collect();
        let groups = summarize_storage_groups(&cats_json, None);
        assert!(groups["runs"]["physical_bytes"].as_u64().unwrap() > 0);
        assert!(
            groups["desktop_overlays"]["physical_bytes"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(groups["cache"]["physical_bytes"].as_u64().unwrap() > 0);
        assert!(groups["blobs"]["physical_bytes"].as_u64().unwrap() > 0);
    }
}
