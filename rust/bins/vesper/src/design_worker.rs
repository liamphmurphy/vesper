//! Lifecycle supervisor for the bundled headless `design-worker` Node.js
//! subprocess (`design-worker/server.mjs`), mirroring `startDesignWorker` and
//! `resolveDesignWorkerDir` in `server/cmd/vesper/app.go`.

use std::fs::{self, OpenOptions};
use std::net::TcpListener as StdTcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use rand::RngCore as _;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Generates 16 random bytes formatted as a 32-character lowercase hex token,
/// matching Go's `randomHex16()`.
pub fn random_hex_16() -> String {
    let mut bytes = [0_u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|st| st.file_type().is_file() && (st.permissions().mode() & 0o111) != 0)
}

/// Resolves the directory containing `server.mjs`:
/// 1. `VESPER_DESIGN_WORKER_DIR` environment variable
/// 2. `<exe_dir>/../design-worker` and `<exe_dir>/design-worker`
/// 3. `design-worker/dist` (relative to the current working directory)
pub fn resolve_design_worker_dir(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let env_dir = std::env::var("VESPER_DESIGN_WORKER_DIR").ok();
    resolve_design_worker_dir_with(env_dir.as_deref(), exe_dir)
}

fn resolve_design_worker_dir_with(
    env_dir: Option<&str>,
    exe_dir: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(d) = env_dir.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(PathBuf::from(d));
    }
    if let Some(dir) = exe_dir {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("design-worker"));
        }
        candidates.push(dir.join("design-worker"));
    }
    candidates.push(PathBuf::from("design-worker").join("dist"));

    candidates
        .into_iter()
        .find(|dir| dir.join("server.mjs").is_file())
}

/// Resolves the Node.js binary:
/// 1. `VESPER_NODE_BIN` environment variable
/// 2. `<exe_dir>/../node/bin/node`
/// 3. `node` on `PATH`
pub fn resolve_node_bin(exe_dir: Option<&Path>) -> Option<PathBuf> {
    let env_bin = std::env::var("VESPER_NODE_BIN").ok();
    resolve_node_bin_with(env_bin.as_deref(), exe_dir, std::env::var_os("PATH"))
}

fn resolve_node_bin_with(
    env_bin: Option<&str>,
    exe_dir: Option<&Path>,
    path_var: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(raw) = env_bin.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_executable(&p) {
            return Some(p);
        }
    }
    if let Some(parent) = exe_dir.and_then(Path::parent) {
        let bundled = parent.join("node").join("bin").join("node");
        if is_executable(&bundled) {
            return Some(bundled);
        }
    }
    if let Some(path_env) = path_var {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join("node");
            if is_executable(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

/// Supervised `design-worker` Node.js child process listening on loopback.
pub struct DesignWorkerProcess {
    child: Child,
    port: u16,
    url: String,
    token: String,
}

impl DesignWorkerProcess {
    /// Picks a free `127.0.0.1` port, spawns `node server.mjs`, and waits up to
    /// 15 seconds until the TCP listener answers.
    pub async fn start(
        worker_dir: &Path,
        exe_dir: Option<&Path>,
        token: String,
        log_path: Option<&Path>,
    ) -> anyhow::Result<Self> {
        let node_bin = resolve_node_bin(exe_dir)
            .ok_or_else(|| anyhow!("node binary not found (set VESPER_NODE_BIN)"))?;
        Self::start_with_node(&node_bin, worker_dir, token, log_path).await
    }

    async fn start_with_node(
        node_bin: &Path,
        worker_dir: &Path,
        token: String,
        log_path: Option<&Path>,
    ) -> anyhow::Result<Self> {
        let server_mjs = worker_dir.join("server.mjs");
        if !server_mjs.is_file() {
            bail!(
                "design worker entrypoint not found: {}",
                server_mjs.display()
            );
        }

        let port = {
            let ln = StdTcpListener::bind("127.0.0.1:0")
                .context("reserve loopback port for design worker")?;
            ln.local_addr()
                .context("read reserved design worker port")?
                .port()
        };

        let (stdout, stderr) = open_log_stdio(log_path);
        let mut child = Command::new(node_bin)
            .arg(&server_mjs)
            .current_dir(worker_dir)
            .env("NODE_ENV", "production")
            .env("HOST", "127.0.0.1")
            .env("HOSTNAME", "127.0.0.1")
            .env("PORT", port.to_string())
            .env("DESIGN_WORKER_TOKEN", &token)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("spawn design worker via {}", node_bin.display()))?;

        let deadline = tokio::time::Instant::now() + STARTUP_TIMEOUT;
        loop {
            if let Ok(Ok(_stream)) = tokio::time::timeout(
                Duration::from_millis(250),
                TcpStream::connect(("127.0.0.1", port)),
            )
            .await
            {
                break;
            }
            if let Some(status) = child.try_wait()? {
                bail!("design worker exited prematurely ({status})");
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.start_kill();
                let _ = child.wait().await;
                bail!("design worker did not listen on 127.0.0.1:{port} within 15s");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let url = format!("http://127.0.0.1:{port}/internal/designs");
        Ok(Self {
            child,
            port,
            url,
            token,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// The bearer token the worker was started with; the API presents it.
    pub fn token(&self) -> &str {
        &self.token
    }

    pub async fn stop(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, self.child.wait()).await;
    }
}

impl Drop for DesignWorkerProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

fn open_log_stdio(log_path: Option<&Path>) -> (Stdio, Stdio) {
    let Some(path) = log_path else {
        return (Stdio::null(), Stdio::null());
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(file) = OpenOptions::new().create(true).append(true).open(path) else {
        return (Stdio::null(), Stdio::null());
    };
    match file.try_clone() {
        Ok(err_file) => (Stdio::from(file), Stdio::from(err_file)),
        Err(_) => (Stdio::from(file), Stdio::null()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_exec(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn random_hex_16_is_32_lowercase_hex_chars() {
        let a = random_hex_16();
        let b = random_hex_16();
        assert_eq!(a.len(), 32);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(a, b);
    }

    #[test]
    fn resolve_design_worker_dir_prefers_env_then_exe_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let env_dir = tmp.path().join("env-worker");
        let exe_dir = tmp.path().join("bundle/bin");
        let bundle_dir = tmp.path().join("bundle/design-worker");
        fs::create_dir_all(&env_dir).unwrap();
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&bundle_dir).unwrap();
        fs::write(env_dir.join("server.mjs"), "// env").unwrap();
        fs::write(bundle_dir.join("server.mjs"), "// bundle").unwrap();

        assert_eq!(
            resolve_design_worker_dir_with(Some(env_dir.to_str().unwrap()), Some(&exe_dir)),
            Some(env_dir)
        );
        assert_eq!(
            resolve_design_worker_dir_with(None, Some(&exe_dir)),
            Some(bundle_dir)
        );
    }

    #[test]
    fn resolve_node_bin_prefers_env_then_bundled_then_path() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("bundle/bin");
        let env_node = tmp.path().join("custom/node");
        let bundled_node = tmp.path().join("bundle/node/bin/node");
        let path_dir = tmp.path().join("usr-bin");
        let path_node = path_dir.join("node");

        fs::create_dir_all(&exe_dir).unwrap();
        make_exec(&env_node, "#!/bin/sh\n");
        make_exec(&bundled_node, "#!/bin/sh\n");
        make_exec(&path_node, "#!/bin/sh\n");

        let path_var = Some(path_dir.as_os_str().to_os_string());
        assert_eq!(
            resolve_node_bin_with(
                Some(env_node.to_str().unwrap()),
                Some(&exe_dir),
                path_var.clone()
            ),
            Some(env_node)
        );
        assert_eq!(
            resolve_node_bin_with(None, Some(&exe_dir), path_var.clone()),
            Some(bundled_node)
        );
        assert_eq!(resolve_node_bin_with(None, None, path_var), Some(path_node));
    }

    #[tokio::test]
    async fn start_fails_fast_when_worker_exits_early() {
        let tmp = tempfile::tempdir().unwrap();
        let worker_dir = tmp.path().join("worker");
        fs::create_dir_all(&worker_dir).unwrap();
        fs::write(worker_dir.join("server.mjs"), "").unwrap();

        let fake_node = tmp.path().join("fake-node");
        make_exec(&fake_node, "#!/bin/sh\nexit 1\n");

        let err = DesignWorkerProcess::start_with_node(
            &fake_node,
            &worker_dir,
            "tok123".to_string(),
            Some(&tmp.path().join("worker.log")),
        )
        .await
        .err()
        .expect("should fail on premature exit");
        assert!(err.to_string().contains("exited prematurely"), "err={err}");
    }
}
