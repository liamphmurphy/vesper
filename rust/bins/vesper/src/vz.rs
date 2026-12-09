//! Discovery and lifecycle helpers for the macOS `vesper-vz`
//! Virtualization.framework helper and microVM kernel/rootfs images.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tokio::process::{Child, Command};

/// JSON response for `GET /api/v1/system/vm-image`, matching `StackController.swift`
/// (`RootfsStatus`) and Go's `server/cmd/vesper/images.go`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootfsStatus {
    pub state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub expected_sha256: String,
    pub downloaded_bytes: i64,
    pub total_bytes: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    pub bytes_per_second: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

impl RootfsStatus {
    pub fn checking() -> Self {
        Self {
            state: "checking".to_owned(),
            path: String::new(),
            expected_sha256: String::new(),
            downloaded_bytes: 0,
            total_bytes: 0,
            bytes_per_second: 0,
            error: String::new(),
        }
    }

    pub fn ready(path: &Path) -> Self {
        let size = fs::metadata(path)
            .ok()
            .and_then(|m| i64::try_from(m.len()).ok())
            .unwrap_or(0);
        Self {
            state: "ready".to_owned(),
            path: path.to_string_lossy().into_owned(),
            expected_sha256: String::new(),
            downloaded_bytes: size,
            total_bytes: size,
            bytes_per_second: 0,
            error: String::new(),
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            state: "error".to_owned(),
            path: String::new(),
            expected_sha256: String::new(),
            downloaded_bytes: 0,
            total_bytes: 0,
            bytes_per_second: 0,
            error: msg.into(),
        }
    }
}

/// Mounts `GET /api/v1/system/vm-image` for the desktop shell's health poll.
pub fn vm_image_router(status: Arc<RwLock<RootfsStatus>>) -> Router {
    Router::new().route(
        "/api/v1/system/vm-image",
        get(move || {
            let status = Arc::clone(&status);
            async move {
                let snap = status
                    .read()
                    .map_or_else(|e| e.into_inner().clone(), |g| g.clone());
                Json(snap)
            }
        }),
    )
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|st| st.file_type().is_file() && (st.permissions().mode() & 0o111) != 0)
}

fn is_nonempty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|st| st.file_type().is_file() && st.len() > 0)
}

/// Resolves the `vesper-vz` Swift helper binary:
/// 1. `explicit` (typically `VESPER_VZ_BIN`)
/// 2. Sibling `<exe_dir>/vesper-vz`
/// 3. Repo staged paths (`macos/staged/bin/vesper-vz`, `../macos/staged/bin/vesper-vz`)
/// 4. `vesper-vz` on `PATH`
pub fn resolve_vz_bin(explicit: Option<&str>, exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_executable(&p) {
            return Some(p);
        }
    }
    if let Some(dir) = exe_dir {
        let sibling = dir.join("vesper-vz");
        if is_executable(&sibling) {
            return Some(sibling);
        }
    }
    for rel in [
        "macos/staged/bin/vesper-vz",
        "../macos/staged/bin/vesper-vz",
    ] {
        let p = PathBuf::from(rel);
        if is_executable(&p) {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("vesper-vz");
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Resolves the Linux arm64 `vmlinux` kernel image, mirroring `ResolveKernelPath`
/// in `server/cmd/vesper/images.go`.
pub fn resolve_kernel_path(
    explicit: &str,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !explicit.trim().is_empty() {
        candidates.push(PathBuf::from(explicit.trim()));
    }
    if let Ok(env_path) = std::env::var("VESPER_KERNEL_PATH")
        && !env_path.trim().is_empty()
    {
        candidates.push(PathBuf::from(env_path.trim()));
    }
    if let Some(dir) = exe_dir {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("images").join("vmlinux"));
        }
        candidates.push(dir.join("images").join("vmlinux"));
    }
    if let Some(dir) = data_dir {
        candidates.push(dir.join("images").join("vmlinux"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        candidates.push(
            PathBuf::from(home)
                .join(".cache")
                .join("vesper")
                .join("images")
                .join("vmlinux"),
        );
    }
    candidates.into_iter().find(|p| is_nonempty_file(p))
}

/// Resolves the `agent-base.erofs` rootfs image from explicit path, data dir,
/// app bundle, or `~/.cache/vesper/images`.
pub fn resolve_rootfs_path(
    explicit: &str,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !explicit.trim().is_empty() {
        candidates.push(PathBuf::from(explicit.trim()));
    }
    if let Ok(env_path) = std::env::var("VESPER_ROOTFS_PATH")
        && !env_path.trim().is_empty()
    {
        candidates.push(PathBuf::from(env_path.trim()));
    }
    if let Some(dir) = data_dir {
        candidates.push(dir.join("images").join("agent-base.erofs"));
    }
    if let Some(dir) = exe_dir {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("images").join("agent-base.erofs"));
        }
        candidates.push(dir.join("images").join("agent-base.erofs"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        candidates.push(
            PathBuf::from(home)
                .join(".cache")
                .join("vesper")
                .join("images")
                .join("agent-base.erofs"),
        );
    }
    candidates.into_iter().find(|p| is_nonempty_file(p))
}

/// Supervised `vesper-vz` helper process listening on a Unix domain socket.
pub struct VzProcess {
    child: Child,
    socket_path: PathBuf,
}

impl VzProcess {
    /// Spawns `vesper-vz --socket <socket_path>` and waits up to 5 seconds for
    /// the socket file to appear while verifying the child stays alive.
    pub async fn spawn(bin: &Path, socket_path: PathBuf) -> anyhow::Result<Self> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create vesper-vz socket dir {}", parent.display()))?;
        }
        let _ = fs::remove_file(&socket_path);

        let mut child = Command::new(bin)
            .arg("--socket")
            .arg(&socket_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawn vesper-vz at {}", bin.display()))?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if socket_path.exists() {
                return Ok(Self { child, socket_path });
            }
            if let Some(status) = child.try_wait()? {
                bail!("vesper-vz exited before binding socket ({status})");
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(anyhow!(
                    "timed out waiting for vesper-vz socket {}",
                    socket_path.display()
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn stop(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(3), self.child.wait()).await;
        let _ = fs::remove_file(&self.socket_path);
    }
}

impl Drop for VzProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = fs::remove_file(&self.socket_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn resolve_vz_bin_prefers_explicit_then_sibling() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("bin");
        let sibling = exe_dir.join("vesper-vz");
        let explicit = tmp.path().join("custom/vesper-vz");
        make_exec(&sibling);
        make_exec(&explicit);

        assert_eq!(
            resolve_vz_bin(Some(explicit.to_str().unwrap()), Some(&exe_dir)),
            Some(explicit)
        );
        assert_eq!(resolve_vz_bin(None, Some(&exe_dir)), Some(sibling));
    }

    #[test]
    fn resolve_kernel_and_rootfs_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let exe_dir = tmp.path().join("bundle/bin");
        let bundle_kernel = tmp.path().join("bundle/images/vmlinux");
        let data_rootfs = data_dir.join("images/agent-base.erofs");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(bundle_kernel.parent().unwrap()).unwrap();
        fs::create_dir_all(data_rootfs.parent().unwrap()).unwrap();
        fs::write(&bundle_kernel, b"kernel").unwrap();
        fs::write(&data_rootfs, b"rootfs").unwrap();

        assert_eq!(
            resolve_kernel_path("", Some(&data_dir), Some(&exe_dir)),
            Some(bundle_kernel)
        );
        assert_eq!(
            resolve_rootfs_path("", Some(&data_dir), Some(&exe_dir)),
            Some(data_rootfs)
        );
    }

    #[test]
    fn rootfs_status_json_matches_swift_contract() {
        let val = serde_json::to_value(RootfsStatus::checking()).unwrap();
        assert_eq!(val["state"], "checking");
        assert_eq!(val["downloadedBytes"], 0);
        assert_eq!(val["totalBytes"], 0);
        assert!(val.get("error").is_none());

        let err_val = serde_json::to_value(RootfsStatus::error("missing image")).unwrap();
        assert_eq!(err_val["state"], "error");
        assert_eq!(err_val["error"], "missing image");
    }
}
