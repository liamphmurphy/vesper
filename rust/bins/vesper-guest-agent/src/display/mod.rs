//! Graphical Linux desktop supervision (`labwc` headless Wayland compositor)
//! and `PORT_DISPLAY` (`AF_VSOCK` port 2001) streaming server.

pub mod session;
pub mod wayland;
pub mod wl_wire;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::process::Child;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{PORT_DISPLAY, StartDesktopReq, StartDesktopResp};

use crate::agent::Accept;
use crate::display::session::serve_display_conn;
use crate::display::wayland::{DisplayBackend, DisplayGeometry, WaylandBackend};

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 800;
const DEFAULT_SCALE_X100: u16 = 200;
const DEFAULT_WAYLAND_DISPLAY: &str = "wayland-0";
const DEFAULT_RUNTIME_DIR: &str = "/run/user/1000";
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);
const COMPOSITOR_BOOT_TIMEOUT: Duration = Duration::from_secs(10);
const COMPOSITOR_LOG_TAIL_BYTES: usize = 2048;

/// Factory creating a fresh [`DisplayBackend`] per incoming `PORT_DISPLAY` client.
pub type BackendFactory =
    Arc<dyn Fn(&DesktopRuntimeInfo) -> Result<Box<dyn DisplayBackend>, String> + Send + Sync>;

/// Active desktop runtime metadata shared between RPC handlers and `PORT_DISPLAY` sessions.
#[derive(Debug, Clone)]
pub struct DesktopRuntimeInfo {
    pub runtime_dir: PathBuf,
    pub wayland_display: String,
    pub geometry: DisplayGeometry,
}

impl DesktopRuntimeInfo {
    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir.join(&self.wayland_display)
    }
}

struct RunningDesktop {
    info: DesktopRuntimeInfo,
    compositor: Option<Child>,
    audio_daemons: Vec<Child>,
    session_child: Option<Child>,
}

/// Supervises the in-guest headless `labwc` compositor and opens display
/// sessions for host connections arriving on `PORT_DISPLAY = 2001`.
pub struct DesktopManager {
    state: Mutex<Option<RunningDesktop>>,
    backend_factory: BackendFactory,
    runtime_dir: PathBuf,
    compositor_bin: String,
}

impl Default for DesktopManager {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopManager {
    pub fn new() -> Self {
        let factory: BackendFactory = Arc::new(|info| {
            let backend = WaylandBackend::connect(&info.socket_path(), info.geometry)?;
            Ok(Box::new(backend))
        });
        Self {
            state: Mutex::new(None),
            backend_factory: factory,
            runtime_dir: PathBuf::from(DEFAULT_RUNTIME_DIR),
            compositor_bin: "labwc".to_owned(),
        }
    }

    /// Creates a `DesktopManager` with a custom backend factory (used by tests
    /// to run end-to-end `PORT_DISPLAY` sessions without a real `labwc` binary).
    pub fn with_backend_factory(runtime_dir: PathBuf, backend_factory: BackendFactory) -> Self {
        Self {
            state: Mutex::new(None),
            backend_factory,
            runtime_dir,
            compositor_bin: String::new(),
        }
    }

    /// Registers a pre-existing running desktop state (used by tests when
    /// mocking a compositor without spawning `labwc`).
    pub fn register_external_desktop(&self, info: DesktopRuntimeInfo) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(RunningDesktop {
            info,
            compositor: None,
            audio_daemons: Vec::new(),
            session_child: None,
        });
    }

    /// Starts (or reuses) the headless Wayland compositor inside the guest.
    pub async fn start_desktop(&self, req: StartDesktopReq) -> Result<StartDesktopResp, String> {
        let width = if req.width == 0 {
            DEFAULT_WIDTH
        } else {
            req.width
        };
        let height = if req.height == 0 {
            DEFAULT_HEIGHT
        } else {
            req.height
        };
        let scale_x100 = if req.scale_x100 == 0 {
            DEFAULT_SCALE_X100
        } else {
            req.scale_x100
        };

        // Fast path: compositor already running and alive.
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(running) = guard.as_mut() {
                let alive = match running.compositor.as_mut() {
                    Some(child) => matches!(child.try_wait(), Ok(None)),
                    None => true,
                };
                if alive {
                    return Ok(StartDesktopResp {
                        wayland_display: running.info.wayland_display.clone(),
                        width: running.info.geometry.width,
                        height: running.info.geometry.height,
                        scale_x100: running.info.geometry.scale_x100,
                        port: PORT_DISPLAY,
                    });
                }
                *guard = None;
            }
        }

        if self.compositor_bin.is_empty() {
            let info = DesktopRuntimeInfo {
                runtime_dir: self.runtime_dir.clone(),
                wayland_display: DEFAULT_WAYLAND_DISPLAY.to_owned(),
                geometry: DisplayGeometry {
                    width,
                    height,
                    scale_x100,
                },
            };
            self.register_external_desktop(info.clone());
            return Ok(StartDesktopResp {
                wayland_display: info.wayland_display,
                width,
                height,
                scale_x100,
                port: PORT_DISPLAY,
            });
        }

        let info = DesktopRuntimeInfo {
            runtime_dir: self.runtime_dir.clone(),
            wayland_display: DEFAULT_WAYLAND_DISPLAY.to_owned(),
            geometry: DisplayGeometry {
                width,
                height,
                scale_x100,
            },
        };

        prepare_runtime_dir(&info.runtime_dir)?;
        let socket_path = info.socket_path();
        let _ = std::fs::remove_file(&socket_path);
        let log_path = info.runtime_dir.join("labwc.log");

        let mut compositor = spawn_labwc(&self.compositor_bin, &info, &log_path)?;

        // Wait until labwc creates `$XDG_RUNTIME_DIR/wayland-0` or exits early.
        let deadline = tokio::time::Instant::now() + COMPOSITOR_BOOT_TIMEOUT;
        loop {
            if socket_path.exists() {
                break;
            }
            if let Ok(Some(status)) = compositor.try_wait() {
                let tail = read_compositor_log_tail(&log_path, COMPOSITOR_LOG_TAIL_BYTES);
                return Err(if tail.is_empty() {
                    format!("labwc exited before creating Wayland socket ({status})")
                } else {
                    format!("labwc exited before creating Wayland socket ({status}): {tail}")
                });
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = compositor.start_kill();
                let tail = read_compositor_log_tail(&log_path, COMPOSITOR_LOG_TAIL_BYTES);
                return Err(if tail.is_empty() {
                    format!(
                        "timed out waiting for Wayland socket {}",
                        socket_path.display()
                    )
                } else {
                    format!(
                        "timed out waiting for Wayland socket {}: {tail}",
                        socket_path.display()
                    )
                });
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let audio_daemons = spawn_audio_daemons(&info);

        let default_cmd = "if command -v foot >/dev/null 2>&1; then exec foot; fi";
        let session_script = if req.session_cmd.trim().is_empty() {
            default_cmd
        } else {
            req.session_cmd.as_str()
        };
        let session_child = spawn_session_cmd(session_script, &info).ok();

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(RunningDesktop {
            info: info.clone(),
            compositor: Some(compositor),
            audio_daemons,
            session_child,
        });

        Ok(StartDesktopResp {
            wayland_display: info.wayland_display,
            width,
            height,
            scale_x100,
            port: PORT_DISPLAY,
        })
    }

    /// Stops the running compositor and optional session command.
    pub async fn stop_desktop(&self) -> Result<(), String> {
        let taken = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.take()
        };
        if let Some(mut running) = taken {
            if let Some(mut child) = running.session_child.take() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
            for mut daemon in running.audio_daemons.drain(..) {
                let _ = daemon.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(1), daemon.wait()).await;
            }
            if let Some(mut child) = running.compositor.take() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
            let _ = std::fs::remove_file(running.info.socket_path());
        }
        Ok(())
    }

    /// Opens a fresh [`DisplayBackend`] connected to the currently running desktop.
    pub fn open_backend(&self) -> Result<Box<dyn DisplayBackend>, String> {
        let info = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|r| r.info.clone()).ok_or_else(|| {
                "desktop compositor is not running (call start_desktop first)".to_owned()
            })?
        };
        (self.backend_factory)(&info)
    }

    /// Accepts incoming `PORT_DISPLAY` streams until `cancel` is triggered.
    pub async fn serve_listener<L: Accept>(
        self: &Arc<Self>,
        ln: &mut L,
        cancel: CancellationToken,
    ) {
        loop {
            let accepted = tokio::select! {
                () = cancel.cancelled() => return,
                r = ln.accept() => r,
            };
            match accepted {
                Ok(conn) => {
                    let mgr = Arc::clone(self);
                    let conn_cancel = cancel.child_token();
                    tokio::spawn(async move {
                        let backend = match tokio::task::spawn_blocking(move || mgr.open_backend())
                            .await
                        {
                            Ok(Ok(b)) => b,
                            Ok(Err(msg)) => {
                                let mut conn = conn;
                                let _ = vesper_guest_proto::display::write_server_msg(
                                    &mut conn,
                                    &vesper_guest_proto::DisplayServerMsg::ErrorNotice {
                                        code: 503,
                                        message: msg,
                                    },
                                )
                                .await;
                                return;
                            }
                            Err(e) => {
                                tracing::warn!(err = %e, "display backend connect task panicked");
                                return;
                            }
                        };
                        serve_display_conn(conn, backend, conn_cancel).await;
                    });
                }
                Err(e) => {
                    if cancel.is_cancelled() {
                        return;
                    }
                    tracing::warn!(err = %e, "display accept failed");
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(ACCEPT_BACKOFF) => {}
                    }
                }
            }
        }
    }
}

fn prepare_runtime_dir(dir: &PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("create XDG_RUNTIME_DIR {}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(target_os = "linux")]
    {
        // When running as PID 1 (uid 0), hand ownership to uid/gid 1000 (`node`)
        // so the unprivileged labwc process can bind `wayland-0` inside it.
        if unsafe { libc::geteuid() } == 0
            && let Ok(cpath) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())
        {
            // SAFETY: valid NUL-terminated path for chown(2).
            let _ = unsafe { libc::chown(cpath.as_ptr(), 1000, 1000) };
        }
    }
    Ok(())
}

fn spawn_labwc(bin: &str, info: &DesktopRuntimeInfo, log_path: &Path) -> Result<Child, String> {
    let mut cmd = tokio::process::Command::new(bin);
    // Use system defaults in `/etc/xdg/labwc` when the user has not created
    // their own `~/.config/labwc/rc.xml`, while keeping `XDG_CONFIG_HOME`
    // pointed at writable `/home/node/.config` so launched apps (Chromium,
    // Thunar, Mousepad) can persist settings onto the ext4 home overlay.
    let user_labwc_rc = Path::new("/home/node/.config/labwc/rc.xml");
    let sys_labwc_dir = Path::new("/etc/xdg/labwc");
    if !user_labwc_rc.exists() && sys_labwc_dir.is_dir() {
        cmd.arg("-C").arg(sys_labwc_dir);
    }
    let _ = std::fs::create_dir_all("/home/node/.config");
    let _ = std::fs::create_dir_all("/home/node/.cache");
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } == 0 {
            for dir in ["/home/node/.config", "/home/node/.cache"] {
                if let Ok(cpath) = std::ffi::CString::new(dir) {
                    // SAFETY: valid NUL-terminated path for chown(2).
                    let _ = unsafe { libc::chown(cpath.as_ptr(), 1000, 1000) };
                }
            }
        }
    }

    // Explicitly remove WAYLAND_DISPLAY: wlroots/labwc must bind a fresh
    // headless socket (`wayland-0`) rather than trying to nest inside a parent
    // Wayland display.
    cmd.env_remove("WAYLAND_DISPLAY")
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("WLR_HEADLESS_OUTPUTS", "1")
        .env("WLR_NO_HARDWARE_CURSORS", "1")
        .env("LIBSEAT_BACKEND", "noop")
        .env("XDG_CONFIG_HOME", "/home/node/.config")
        .env("XDG_CONFIG_DIRS", "/etc/xdg")
        .env("XDG_CURRENT_DESKTOP", "labwc")
        .env("GDK_BACKEND", "wayland")
        .env("QT_QPA_PLATFORM", "wayland")
        .env("MOZ_ENABLE_WAYLAND", "1")
        .env("XDG_RUNTIME_DIR", &info.runtime_dir)
        .env("HOME", "/home/node")
        .env("USER", "node")
        .stdin(std::process::Stdio::null());

    if let Ok(stderr_file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(log_path)
    {
        #[cfg(target_os = "linux")]
        {
            if unsafe { libc::geteuid() } == 0
                && let Ok(cpath) = std::ffi::CString::new(log_path.as_os_str().as_encoded_bytes())
            {
                // SAFETY: valid NUL-terminated path for chown(2).
                let _ = unsafe { libc::chown(cpath.as_ptr(), 1000, 1000) };
            }
        }
        if let Ok(stdout_file) = stderr_file.try_clone() {
            cmd.stdout(std::process::Stdio::from(stdout_file));
        } else {
            cmd.stdout(std::process::Stdio::null());
        }
        cmd.stderr(std::process::Stdio::from(stderr_file));
    } else {
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
    }

    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } == 0 {
            cmd.uid(1000).gid(1000);
        }
    }

    cmd.spawn()
        .map_err(|e| format!("spawn compositor {bin}: {e}"))
}

fn read_compositor_log_tail(log_path: &Path, max_bytes: usize) -> String {
    let Ok(bytes) = std::fs::read(log_path) else {
        return String::new();
    };
    let slice = if bytes.len() > max_bytes {
        &bytes[bytes.len() - max_bytes..]
    } else {
        &bytes[..]
    };
    String::from_utf8_lossy(slice)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn spawn_audio_daemons(info: &DesktopRuntimeInfo) -> Vec<Child> {
    let mut children = Vec::new();
    for bin in ["pipewire", "wireplumber", "pipewire-pulse"] {
        let mut cmd = tokio::process::Command::new(bin);
        cmd.env("XDG_RUNTIME_DIR", &info.runtime_dir)
            .env("HOME", "/home/node")
            .env("USER", "node")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(target_os = "linux")]
        {
            if unsafe { libc::geteuid() } == 0 {
                cmd.uid(1000).gid(1000);
            }
        }
        if let Ok(child) = cmd.spawn() {
            children.push(child);
        }
    }
    children
}

fn spawn_session_cmd(script: &str, info: &DesktopRuntimeInfo) -> Result<Child, String> {
    let mut cmd = tokio::process::Command::new("/bin/sh");
    cmd.arg("-lc")
        .arg(script)
        .env("XDG_RUNTIME_DIR", &info.runtime_dir)
        .env("XDG_CONFIG_HOME", "/home/node/.config")
        .env("XDG_CONFIG_DIRS", "/etc/xdg")
        .env("XDG_CURRENT_DESKTOP", "labwc")
        .env("GDK_BACKEND", "wayland")
        .env("WAYLAND_DISPLAY", &info.wayland_display)
        .env("HOME", "/home/node")
        .env("USER", "node")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit());

    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::geteuid() } == 0 {
            cmd.uid(1000).gid(1000);
        }
    }

    cmd.spawn()
        .map_err(|e| format!("spawn desktop session cmd: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn test_manager_with_compositor(
        runtime_dir: PathBuf,
        compositor_bin: String,
    ) -> DesktopManager {
        DesktopManager {
            state: Mutex::new(None),
            backend_factory: Arc::new(|_| Err("unused in compositor spawn test".to_owned())),
            runtime_dir,
            compositor_bin,
        }
    }

    #[tokio::test]
    async fn start_desktop_unsets_wayland_display_and_surfaces_labwc_stderr() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("run");
        let fake_bin = tmp.path().join("fake-labwc");
        std::fs::write(
            &fake_bin,
            "#!/bin/sh\n\
             if [ -n \"${WAYLAND_DISPLAY:-}\" ]; then\n\
               echo \"BUG: WAYLAND_DISPLAY was set to $WAYLAND_DISPLAY\" >&2\n\
               exit 99\n\
             fi\n\
             echo \"backend=$WLR_BACKENDS renderer=$WLR_RENDERER seat=$LIBSEAT_BACKEND cursors=$WLR_NO_HARDWARE_CURSORS\" >&2\n\
             echo \"fatal: simulated compositor error\" >&2\n\
             exit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = test_manager_with_compositor(runtime_dir, fake_bin.display().to_string());
        let err = mgr
            .start_desktop(StartDesktopReq::default())
            .await
            .expect_err("fake compositor exiting 1 must return an error");

        assert!(
            !err.contains("BUG: WAYLAND_DISPLAY"),
            "WAYLAND_DISPLAY must be unset for labwc; got: {err}"
        );
        assert!(
            err.contains("backend=headless renderer=pixman seat=noop cursors=1"),
            "expected headless wlroots env vars in diagnostics; got: {err}"
        );
        assert!(
            err.contains("fatal: simulated compositor error"),
            "expected labwc stderr tail in error; got: {err}"
        );
    }

    #[tokio::test]
    async fn start_desktop_succeeds_when_compositor_binds_socket_without_wayland_display() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("run");
        let fake_bin = tmp.path().join("fake-labwc-ok");
        std::fs::write(
            &fake_bin,
            "#!/bin/sh\n\
             if [ -n \"${WAYLAND_DISPLAY:-}\" ]; then exit 99; fi\n\
             : > \"$XDG_RUNTIME_DIR/wayland-0\"\n\
             sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = test_manager_with_compositor(runtime_dir, fake_bin.display().to_string());
        let resp = mgr
            .start_desktop(StartDesktopReq {
                width: 1280,
                height: 800,
                scale_x100: 200,
                session_cmd: "true".to_owned(),
            })
            .await
            .expect("fake compositor creating wayland-0 must succeed");
        assert_eq!(resp.wayland_display, "wayland-0");
        assert_eq!(resp.port, PORT_DISPLAY);
        mgr.stop_desktop().await.unwrap();
    }
}
