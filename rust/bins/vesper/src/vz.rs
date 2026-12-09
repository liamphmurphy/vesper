//! Discovery and lifecycle helpers for the macOS `vesper-vz`
//! Virtualization.framework helper and microVM kernel/rootfs images.

use std::fs;
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::StreamExt as _;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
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

fn update_status(status: &RwLock<RootfsStatus>, f: impl FnOnce(&mut RootfsStatus)) {
    if let Ok(mut guard) = status.write() {
        f(&mut guard);
    }
}

/// Checks `VESPER_ROOTFS_SHA256` or a bundled/cached `agent-base.erofs.sha256`
/// sidecar, mirroring `ExpectedRootfsSHA256` in `server/cmd/vesper/images.go`.
pub fn expected_rootfs_sha256(exe_dir: Option<&Path>, data_dir: Option<&Path>) -> Option<String> {
    if let Ok(raw) = std::env::var("VESPER_ROOTFS_SHA256") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("images").join("agent-base.erofs.sha256"));
        }
        candidates.push(dir.join("images").join("agent-base.erofs.sha256"));
    }
    if let Some(dir) = data_dir {
        candidates.push(dir.join("images").join("agent-base.erofs.sha256"));
    }
    for path in candidates {
        if let Ok(raw) = fs::read_to_string(&path)
            && let Some(first) = raw.split_whitespace().next()
            && first.len() == 64
            && first.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(first.to_ascii_lowercase());
        }
    }
    None
}

fn verify_file_sha256_sync(path: &Path, expected_hex: Option<&str>) -> anyhow::Result<bool> {
    let meta = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if !meta.is_file() || meta.len() == 0 {
        bail!("empty or non-regular file {}", path.display());
    }
    let Some(want) = expected_hex.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(true);
    };
    let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0_u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let got = hex::encode(hasher.finalize());
    Ok(got.eq_ignore_ascii_case(want))
}

async fn verify_file_sha256(path: PathBuf, expected_hex: Option<String>) -> anyhow::Result<bool> {
    tokio::task::spawn_blocking(move || verify_file_sha256_sync(&path, expected_hex.as_deref()))
        .await
        .context("join sha256 verification task")?
}

fn mark_ready(status: &RwLock<RootfsStatus>, path: &Path, expected_sha: Option<&str>) {
    let mut ready = RootfsStatus::ready(path);
    if let Some(sha) = expected_sha {
        ready.expected_sha256 = sha.to_owned();
    }
    update_status(status, |s| *s = ready);
}

fn mark_error(status: &RwLock<RootfsStatus>, msg: &str) {
    update_status(status, |s| {
        s.state = "error".to_owned();
        s.bytes_per_second = 0;
        s.error = msg.to_owned();
    });
}

/// Ensures `agent-base.erofs` is present locally, downloading it from
/// `VESPER_ROOTFS_URL` with live [`RootfsStatus`] progress updates and optional
/// SHA-256 verification when not found locally.
pub async fn ensure_rootfs(
    explicit: &str,
    data_dir: &Path,
    exe_dir: Option<&Path>,
    status: Arc<RwLock<RootfsStatus>>,
) -> anyhow::Result<PathBuf> {
    let download_url = std::env::var("VESPER_ROOTFS_URL").ok();
    let expected_sha = expected_rootfs_sha256(exe_dir, Some(data_dir));
    ensure_rootfs_with_url(
        explicit,
        data_dir,
        exe_dir,
        download_url.as_deref(),
        expected_sha.as_deref(),
        status,
    )
    .await
}

async fn ensure_rootfs_with_url(
    explicit: &str,
    data_dir: &Path,
    exe_dir: Option<&Path>,
    download_url: Option<&str>,
    expected_sha: Option<&str>,
    status: Arc<RwLock<RootfsStatus>>,
) -> anyhow::Result<PathBuf> {
    let expected = expected_sha
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    update_status(&status, |s| {
        s.state = "checking".to_owned();
        s.expected_sha256 = expected.clone().unwrap_or_default();
        s.error.clear();
    });

    if let Some(found) = resolve_rootfs_path(explicit, Some(data_dir), exe_dir) {
        match verify_file_sha256(found.clone(), expected.clone()).await {
            Ok(true) => {
                mark_ready(&status, &found, expected.as_deref());
                return Ok(found);
            }
            Ok(false) => {
                tracing::warn!(
                    path = %found.display(),
                    "local rootfs sha256 mismatch; attempting re-download"
                );
            }
            Err(err) => {
                tracing::warn!(
                    path = %found.display(),
                    err = %err,
                    "local rootfs verification failed; attempting re-download"
                );
            }
        }
    }

    let Some(raw_url) = download_url.map(str::trim).filter(|s| !s.is_empty()) else {
        let msg = "agent-base.erofs not found locally and VESPER_ROOTFS_URL is not set";
        mark_error(&status, msg);
        bail!("{msg}");
    };

    let images_dir = data_dir.join("images");
    if let Err(err) = tokio::fs::create_dir_all(&images_dir).await {
        let msg = format!("create images dir {}: {err}", images_dir.display());
        mark_error(&status, &msg);
        return Err(anyhow!(msg));
    }

    let dest = images_dir.join("agent-base.erofs");
    match download_with_resume(raw_url, &dest, expected.as_deref(), &status).await {
        Ok(()) => {
            mark_ready(&status, &dest, expected.as_deref());
            Ok(dest)
        }
        Err(err) => {
            mark_error(&status, &err.to_string());
            Err(err)
        }
    }
}

async fn download_with_resume(
    raw_url: &str,
    dest: &Path,
    expected_sha: Option<&str>,
    status: &RwLock<RootfsStatus>,
) -> anyhow::Result<()> {
    let part = PathBuf::from(format!("{}.part", dest.display()));
    let client = reqwest::Client::new();

    // At most two attempts: if a stale `.part` triggers 416 Range Not Satisfiable,
    // remove it and retry cleanly from byte 0.
    let (resp, mut offset) = {
        let mut attempt = 0_u8;
        loop {
            attempt += 1;
            let existing = tokio::fs::metadata(&part)
                .await
                .ok()
                .filter(|m| m.is_file())
                .map_or(0, |m| m.len());

            update_status(status, |s| {
                s.state = "downloading".to_owned();
                s.downloaded_bytes = i64::try_from(existing).unwrap_or(i64::MAX);
            });

            let mut req = client.get(raw_url);
            if existing > 0 {
                req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
            }
            let resp = req
                .send()
                .await
                .with_context(|| format!("download rootfs {raw_url}"))?;

            if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && attempt == 1 {
                let _ = tokio::fs::remove_file(&part).await;
                continue;
            }
            if resp.status() != reqwest::StatusCode::OK
                && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT
            {
                bail!("download rootfs {raw_url}: HTTP {}", resp.status().as_u16());
            }
            break (resp, existing);
        }
    };

    let append_mode = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT && offset > 0;
    if !append_mode {
        offset = 0;
    }
    let total_bytes = resp.content_length().map_or(0, |cl| {
        i64::try_from(cl.saturating_add(offset)).unwrap_or(i64::MAX)
    });
    update_status(status, |s| {
        s.downloaded_bytes = i64::try_from(offset).unwrap_or(i64::MAX);
        s.total_bytes = total_bytes;
    });

    let mut open_opts = tokio::fs::OpenOptions::new();
    open_opts.create(true).write(true);
    if append_mode {
        open_opts.append(true);
    } else {
        open_opts.truncate(true);
    }
    let mut file = open_opts
        .open(&part)
        .await
        .with_context(|| format!("open {}", part.display()))?;

    let mut stream = resp.bytes_stream();
    let mut cur = offset;
    let mut window_start = Instant::now();
    let mut window_bytes: u64 = 0;
    let mut smoothed_rate: i64 = 0;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.with_context(|| format!("read rootfs stream {raw_url}"))?;
        if chunk.is_empty() {
            continue;
        }
        file.write_all(&chunk)
            .await
            .with_context(|| format!("write {}", part.display()))?;
        let n = u64::try_from(chunk.len()).unwrap_or(0);
        cur = cur.saturating_add(n);
        window_bytes = window_bytes.saturating_add(n);

        let dt = window_start.elapsed();
        if dt >= Duration::from_millis(300) {
            let secs = dt.as_secs_f64();
            if secs > 0.0 {
                let sample = (window_bytes as f64 / secs) as i64;
                smoothed_rate = if smoothed_rate == 0 {
                    sample
                } else {
                    (smoothed_rate.saturating_mul(3).saturating_add(sample)) / 4
                };
            }
            window_start = Instant::now();
            window_bytes = 0;
        }
        let downloaded = i64::try_from(cur).unwrap_or(i64::MAX);
        update_status(status, |s| {
            s.downloaded_bytes = downloaded;
            s.bytes_per_second = smoothed_rate;
        });
    }

    file.flush().await?;
    file.shutdown().await?;
    drop(file);

    let final_bytes = i64::try_from(cur).unwrap_or(i64::MAX);
    update_status(status, |s| {
        s.state = "verifying".to_owned();
        s.downloaded_bytes = final_bytes;
        if s.total_bytes <= 0 {
            s.total_bytes = final_bytes;
        }
        s.bytes_per_second = 0;
    });

    match verify_file_sha256(part.clone(), expected_sha.map(str::to_owned)).await {
        Ok(true) => {}
        Ok(false) => {
            let _ = tokio::fs::remove_file(&part).await;
            bail!(
                "downloaded rootfs sha256 mismatch (want {})",
                expected_sha.unwrap_or_default()
            );
        }
        Err(err) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(err).context("verify downloaded rootfs");
        }
    }

    tokio::fs::rename(&part, dest)
        .await
        .with_context(|| format!("rename {} to {}", part.display(), dest.display()))?;
    Ok(())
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

    #[tokio::test]
    async fn ensure_rootfs_downloads_verifies_sha256_and_marks_ready() {
        let payload = b"synthetic-erofs-image-bytes-for-testing".to_vec();
        let expected_sha = hex::encode(Sha256::digest(&payload));

        let body = payload.clone();
        let app = Router::new().route(
            "/agent-base.erofs",
            get(move || {
                let body = body.clone();
                async move { body }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let status = Arc::new(RwLock::new(RootfsStatus::checking()));
        let url = format!("http://{addr}/agent-base.erofs");

        let path = ensure_rootfs_with_url(
            "",
            &data_dir,
            None,
            Some(&url),
            Some(&expected_sha),
            Arc::clone(&status),
        )
        .await
        .expect("ensure_rootfs download");

        assert_eq!(path, data_dir.join("images/agent-base.erofs"));
        assert_eq!(fs::read(&path).unwrap(), payload);
        let snap = status.read().unwrap().clone();
        assert_eq!(snap.state, "ready");
        assert_eq!(snap.expected_sha256, expected_sha);
        assert_eq!(snap.downloaded_bytes, payload.len() as i64);
        assert_eq!(snap.total_bytes, payload.len() as i64);

        server.abort();
    }

    #[tokio::test]
    async fn ensure_rootfs_rejects_bad_sha256_and_removes_part() {
        let app = Router::new().route("/agent-base.erofs", get(|| async { b"bad-bytes".to_vec() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let status = Arc::new(RwLock::new(RootfsStatus::checking()));
        let url = format!("http://{addr}/agent-base.erofs");
        let wrong_sha = "0".repeat(64);

        let err = ensure_rootfs_with_url(
            "",
            &data_dir,
            None,
            Some(&url),
            Some(&wrong_sha),
            Arc::clone(&status),
        )
        .await
        .expect_err("sha256 mismatch should fail");
        assert!(err.to_string().contains("sha256 mismatch"), "err={err}");
        assert!(!data_dir.join("images/agent-base.erofs").exists());
        assert!(!data_dir.join("images/agent-base.erofs.part").exists());
        assert_eq!(status.read().unwrap().state, "error");

        server.abort();
    }
}
