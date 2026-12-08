//! dockerd inside the Linux guest and the per-turn guard sockets
//! (docker_linux.go).

use std::collections::BTreeMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Read as _;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{Request, StatusCode};
use socket2::{Domain, SockAddr, Socket, Type};
use tokio::process::Command;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::PORT_DOCKER;

use super::bind::DOCKER_BIND_DIR;
use super::engine::{Engine, UnixEngine, empty_body};
use super::errno::errno_text;
use super::gojson::go_quote;
use super::guard::{DockerGuard, cleanup_docker_turn};
use super::{DockerError, server, valid_guard_key};
use crate::exec_tracker::ExecTracker;

/// dockerd's own socket: root-only, reached by the host through the vsock
/// bridge and by turns only through their guard.
pub const DOCKER_RAW_SOCK: &str = "/var/run/docker-raw.sock";
const CONTAINERD_SOCK: &str = "/run/containerd/containerd.sock";
/// Containers resolve names through the agent's DNS stub on this address.
const GUEST_DUMMY_IP: &str = "10.255.255.1";
/// Holds one socket per turn. It is traversable but not listable, so a
/// process can open only a socket whose name it was given.
pub const DOCKER_GUARD_DIR: &str = "/run/vesper-docker";

struct DockerState {
    started: bool,
    mirror: String,
}

/// Held across the whole start so two RPCs can't race two dockerds.
static DOCKER: tokio::sync::Mutex<DockerState> = tokio::sync::Mutex::const_new(DockerState {
    started: false,
    mirror: String::new(),
});

/// The open guards by turn key.
static GUARDS: Mutex<BTreeMap<String, Arc<DockerGuard>>> = Mutex::new(BTreeMap::new());

fn io_text(e: &std::io::Error) -> String {
    e.raw_os_error().map_or_else(|| e.to_string(), errno_text)
}

/// `ensureDockerd`: starts containerd and dockerd once (tracked, so the
/// orphan reaper leaves them alone), waits until dockerd answers, and opens
/// the host's vsock bridge to its socket.
pub async fn ensure_dockerd(
    cancel: &CancellationToken,
    execs: &Arc<ExecTracker>,
    registry_mirror: &str,
) -> Result<(), DockerError> {
    let mut state = DOCKER.lock().await;
    if state.started
        && ping_unix_http(DOCKER_RAW_SOCK).await
        && (registry_mirror.is_empty() || registry_mirror == state.mirror)
    {
        return Ok(());
    }

    for dir in [
        "/etc/docker",
        "/var/lib/docker",
        "/var/run",
        "/run/containerd",
    ] {
        if let Err(e) = DirBuilder::new().recursive(true).mode(0o755).create(dir) {
            tracing::debug!(dir, error = %e, "create docker dir");
        }
    }

    if !ping_unix_socket_exists(CONTAINERD_SOCK).await {
        start_tracked_child(execs, "containerd", &[], "/var/log/containerd.log")
            .map_err(|e| DockerError(format!("start containerd: {e}")))?;
        wait_for_socket(cancel, CONTAINERD_SOCK, Duration::from_secs(10))
            .await
            .map_err(|e| DockerError(format!("containerd socket: {e}")))?;
    }

    if !ping_unix_http(DOCKER_RAW_SOCK).await {
        let mut cfg = serde_json::Map::new();
        cfg.insert("data-root".into(), "/var/lib/docker".into());
        cfg.insert("dns".into(), serde_json::json!([GUEST_DUMMY_IP]));
        cfg.insert("storage-driver".into(), "overlay2".into());
        cfg.insert(
            "hosts".into(),
            serde_json::json!([format!("unix://{DOCKER_RAW_SOCK}")]),
        );
        cfg.insert("containerd".into(), CONTAINERD_SOCK.into());
        if !registry_mirror.is_empty() {
            cfg.insert(
                "registry-mirrors".into(),
                serde_json::json!([registry_mirror]),
            );
            if let Some(host) = extract_host_port(registry_mirror) {
                cfg.insert("insecure-registries".into(), serde_json::json!([host]));
            }
            state.mirror = registry_mirror.to_owned();
        }
        let cfg_bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(cfg))
            .map_err(|e| DockerError(e.to_string()))?;
        let path = "/etc/docker/daemon.json";
        let write = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &cfg_bytes));
        write.map_err(|e| DockerError(format!("open {path}: {}", io_text(&e))))?;

        start_tracked_child(
            execs,
            "dockerd",
            &["--config-file=/etc/docker/daemon.json"],
            "/var/log/dockerd.log",
        )
        .map_err(|e| DockerError(format!("start dockerd: {e}")))?;

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if ping_unix_http(DOCKER_RAW_SOCK).await {
                break;
            }
            if cancel.is_cancelled() {
                return Err(DockerError("context canceled".into()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !ping_unix_http(DOCKER_RAW_SOCK).await {
            let mut log_tail = String::new();
            if let Ok(mut f) = std::fs::File::open("/var/log/dockerd.log") {
                let mut raw = Vec::new();
                if f.read_to_end(&mut raw).is_ok() {
                    log_tail = String::from_utf8_lossy(&raw).into_owned();
                }
            }
            return Err(DockerError(format!(
                "dockerd did not become ready: {log_tail}"
            )));
        }
    }

    if !state.started {
        start_docker_vsock_bridge()
            .map_err(|e| DockerError(format!("docker vsock bridge: {e}")))?;
        state.started = true;
    }
    Ok(())
}

/// `extractHostPort`: the host:port of a mirror URL, trusted for plain HTTP.
fn extract_host_port(raw: &str) -> Option<String> {
    let u = raw.strip_prefix("http://").unwrap_or(raw);
    let u = u.strip_prefix("https://").unwrap_or(u);
    let host = u.split('/').next().unwrap_or("");
    (!host.is_empty()).then(|| host.to_owned())
}

async fn ping_unix_socket_exists(p: &str) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(200),
            tokio::net::UnixStream::connect(p)
        )
        .await,
        Ok(Ok(_))
    )
}

async fn ping_unix_http(sock: &str) -> bool {
    let engine = UnixEngine::new(sock);
    let mut req = Request::new(empty_body());
    *req.uri_mut() = http::Uri::from_static("/_ping");
    req.headers_mut()
        .insert("host", http::HeaderValue::from_static("docker"));
    matches!(
        tokio::time::timeout(Duration::from_millis(500), engine.round_trip(req)).await,
        Ok(Ok(res)) if res.status() == StatusCode::OK
    )
}

async fn wait_for_socket(cancel: &CancellationToken, p: &str, d: Duration) -> Result<(), String> {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if ping_unix_socket_exists(p).await {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err("context canceled".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("timed out waiting for {p}"))
}

/// `startTrackedChild`: starts a daemon with its output appended to a log,
/// tracked until it exits so the orphan reaper doesn't take its status.
/// Go tracks under the tracker's lock as it forks; `ExecTracker` exposes no
/// such lock, so a daemon dying within microseconds of starting could be
/// reaped before it is tracked (its wait then just ends early).
fn start_tracked_child(
    execs: &Arc<ExecTracker>,
    prog: &str,
    args: &[&str],
    log: &str,
) -> Result<(), String> {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o644)
        .open(log);
    match out.and_then(|f| Ok((f.try_clone()?, f))) {
        Ok((a, b)) => {
            cmd.stdout(Stdio::from(a)).stderr(Stdio::from(b));
        }
        Err(e) => tracing::debug!(log, error = %e, "open daemon log"),
    }
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!(
            "exec: {}: executable file not found in $PATH",
            go_quote(prog.as_bytes())
        ),
        _ => format!("fork/exec {prog}: {}", io_text(&e)),
    })?;
    let pid = child.id().and_then(|p| i32::try_from(p).ok());
    if let Some(pid) = pid {
        execs.track(pid);
    }
    let execs = Arc::clone(execs);
    tokio::spawn(async move {
        if let Err(e) = child.wait().await {
            tracing::debug!(error = %e, "wait for docker daemon");
        }
        if let Some(pid) = pid {
            execs.untrack(pid);
        }
    });
    Ok(())
}

/// `openDockerGuard`: serves the turn's Docker API on its own socket.
/// Opening a key that is already open returns the same socket.
pub async fn open_docker_guard(key: &str) -> Result<String, DockerError> {
    if !valid_guard_key(key) {
        return Err(DockerError(format!(
            "invalid docker guard key {}",
            go_quote(key.as_bytes())
        )));
    }
    let sock = format!("{DOCKER_GUARD_DIR}/{key}.sock");
    let mut guards = GUARDS.lock().unwrap_or_else(|e| e.into_inner());
    if guards.contains_key(key) {
        return Ok(sock);
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o711)
        .create(DOCKER_GUARD_DIR)
        .map_err(|e| DockerError(format!("mkdir {DOCKER_GUARD_DIR}: {}", io_text(&e))))?;
    std::fs::set_permissions(DOCKER_GUARD_DIR, std::fs::Permissions::from_mode(0o711))
        .map_err(|e| DockerError(format!("chmod {DOCKER_GUARD_DIR}: {}", io_text(&e))))?;
    let _ = std::fs::remove_file(&sock);
    let listener = tokio::net::UnixListener::bind(&sock)
        .map_err(|e| DockerError(format!("listen unix {sock}: bind: {}", io_text(&e))))?;
    // Turns run as uid 1000.
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o666))
        .map_err(|e| DockerError(format!("chmod {sock}: {}", io_text(&e))))?;
    let guard = Arc::new(
        DockerGuard::new(key, Arc::new(UnixEngine::new(DOCKER_RAW_SOCK)))
            .with_bind_root(format!("{DOCKER_BIND_DIR}/{key}")),
    );
    guards.insert(key.to_owned(), Arc::clone(&guard));
    drop(guards);
    tokio::spawn(server::serve(guard, listener));
    Ok(sock)
}

/// `closeDockerGuard`: stops the turn's socket, then removes what it
/// created and unpins its binds.
pub async fn close_docker_guard(cancel: &CancellationToken, key: &str) -> Result<(), DockerError> {
    if !valid_guard_key(key) {
        return Err(DockerError(format!(
            "invalid docker guard key {}",
            go_quote(key.as_bytes())
        )));
    }
    let entry = GUARDS.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    if let Some(guard) = &entry {
        guard.close();
    }
    let _ = std::fs::remove_file(format!("{DOCKER_GUARD_DIR}/{key}.sock"));
    let cleanup = if ping_unix_socket_exists(DOCKER_RAW_SOCK).await {
        cleanup_docker_turn(&UnixEngine::new(DOCKER_RAW_SOCK), key, cancel).await
    } else {
        Ok(())
    };
    if let Some(guard) = &entry {
        guard.unmount_binds();
    }
    cleanup.map_err(DockerError)
}

/// The host reaches dockerd's raw socket over vsock (CID 2 only). Blocking
/// threads: tokio has no vsock type and the bridge carries only the host's
/// own image pulls and service starts.
fn start_docker_vsock_bridge() -> Result<(), String> {
    let listener = Socket::new(Domain::VSOCK, Type::STREAM, None)
        .map_err(|e| format!("socket: {}", io_text(&e)))?;
    listener
        .bind(&SockAddr::vsock(libc::VMADDR_CID_ANY, PORT_DOCKER))
        .map_err(|e| format!("bind: {}", io_text(&e)))?;
    listener
        .listen(128)
        .map_err(|e| format!("listen: {}", io_text(&e)))?;
    std::thread::Builder::new()
        .name("docker-vsock".into())
        .spawn(move || {
            loop {
                let (conn, addr) = match listener.accept() {
                    Ok(c) => c,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        tracing::warn!(error = %e, "docker vsock bridge stopped");
                        return;
                    }
                };
                // Security: only the host (CID 2) may reach dockerd's raw socket.
                if addr.as_vsock_address().map(|(cid, _)| cid) != Some(2) {
                    continue;
                }
                let spawned = std::thread::Builder::new()
                    .name("docker-vsock-conn".into())
                    .spawn(move || bridge_unix(conn));
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "docker vsock bridge thread");
                }
            }
        })
        .map_err(|e| format!("spawn: {e}"))?;
    Ok(())
}

/// `bridgeUnix`: copies both ways, closing each write side as its reader
/// ends so half-closes reach dockerd and the host.
fn bridge_unix(client: Socket) {
    let up = match std::os::unix::net::UnixStream::connect(DOCKER_RAW_SOCK) {
        Ok(u) => u,
        Err(e) => {
            tracing::debug!(sock = DOCKER_RAW_SOCK, error = %e, "bridge unix dial failed");
            return;
        }
    };
    let (client_r, up_w) = match (client.try_clone(), up.try_clone()) {
        (Ok(c), Ok(u)) => (c, u),
        _ => return,
    };
    let upstream = std::thread::spawn(move || {
        let _ = std::io::copy(&mut &client_r, &mut &up_w);
        let _ = up_w.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut &up, &mut &client);
    let _ = client.shutdown(std::net::Shutdown::Write);
    let _ = upstream.join();
}
