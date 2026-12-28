//! OS-agnostic graphical desktop VM lifecycle manager and display stream seam.
//!
//! Linux desktop microVMs boot `desktop-base.erofs` (headless `labwc` +
//! `vesper-guest-agent` from PR 1) and stream frames over `AF_VSOCK`
//! `PORT_DISPLAY = 2001`. The domain types (`DesktopOs`, `DesktopTransportKind`,
//! `DesktopControlMode`) and [`DesktopVmBackend`] trait deliberately abstract
//! guest OS and display transport behind `Box<dyn ByteStream>` so macOS guests
//! (PR 4: `VZMacOSBootLoader` + ScreenCaptureKit) and Windows 11 ARM64 guests
//! (PR 5: `VZEFIBootLoader` + TCP/RDP bridge) slot in without rewriting the
//! HTTP API, WebSocket bridge, or native Swift `MTKView` UI.

use std::collections::HashMap;
use std::fs;
use std::io::Cursor as IoCursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use image::{ColorType, ImageFormat};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;
use vesper_guest_proto::display::{
    CAP_JPEG, CAP_RAW_BGRA, CAP_WEBP, DISPLAY_PROTO_VERSION, DisplayClientMsg, DisplayServerMsg,
    FrameTiles, ScrollAxis, TileEncoding, read_server_msg, write_client_msg,
};
use vesper_guest_proto::{ExecReq, PORT_DISPLAY, StartDesktopReq};

use crate::engine::disk;
use crate::engine::sandbox_shared::{DevPty, HOME_PATH, WORKSPACE_PATH};
use crate::engine::terminal_shared::{
    DEV_PROFILE_PATH, DEV_TERMINAL_LANG, GuestPty, RepoSpec, collect_output, term_size,
};
use crate::engine::vm_runtime::{self, VmRuntimeServices};
use crate::microvm::Egress;
use crate::microvm::driver::{BoxFuture, ByteStream, DriveSpec, Driver, Vm, VmConfig};

const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 800;
const DEFAULT_SCALE_X100: u16 = 200;
const DEFAULT_CPUS: u32 = 4;
const DEFAULT_MEMORY_MB: u64 = 4096;
const DEFAULT_OVERLAY_BYTES: u64 = 4 << 30; // 4 GiB sparse overlay disk

/// Guest operating system family for a graphical desktop VM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopOs {
    #[default]
    Linux,
    MacOS,
    Windows,
}

impl DesktopOs {
    pub fn default_transport(self) -> DesktopTransportKind {
        match self {
            Self::Linux | Self::MacOS => DesktopTransportKind::Vsock,
            Self::Windows => DesktopTransportKind::Tcp,
        }
    }
}

/// Underlying display/input stream transport between host and guest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopTransportKind {
    #[default]
    Vsock,
    Tcp,
}

/// Explicit 3-state human/agent control mode (Solo-First default: `You`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopControlMode {
    /// Solo private human control — no agent observation or input injection.
    #[default]
    You,
    /// Read-only agent observation (`desktop_observe`), zero input injection.
    Watch,
    /// Shared Co-Pilot drive (`desktop_act`), snapped back to `You` on Take Over.
    CoPilot,
}

/// Default initial interaction mode for a unified desktop/workspace VM.
///
/// `Terminal` boots without launching `labwc` (`desktop_active = false`, zero
/// compositor overhead) and lazily invokes `OP_START_DESKTOP` only when the
/// user switches to Desktop mode or opens `/stream`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopMode {
    #[default]
    Desktop,
    Terminal,
}

/// Request to apply a Nix / dotfiles / repository overlay inside a unified VM
/// (replaces the standalone `/dev` workspace provisioning pipeline).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesktopDevOverlayReq {
    #[serde(default)]
    pub nix_packages: Vec<String>,
    #[serde(default)]
    pub custom_zshrc: String,
    #[serde(default)]
    pub custom_tmux_conf: String,
    #[serde(default)]
    pub custom_gitconfig: String,
    #[serde(default)]
    pub repos: Vec<RepoSpec>,
}

/// Request to clone/fetch a repository branch and focus a tmux shell window
/// inside a running Desktop VM without clobbering uncommitted local changes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DesktopOpenBranchReq {
    pub repo_url: String,
    pub branch: String,
    #[serde(default)]
    pub pr_number: i32,
    #[serde(default)]
    pub directory: String,
}

/// Combined output and exit status from an in-VM provisioning script.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopScriptResult {
    pub output: String,
    pub exit_code: i32,
}

/// One live PNG frame captured from a running desktop VM over `PORT_DISPLAY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopFrameCapture {
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub png_bytes: Vec<u8>,
}

/// One structured Co-Pilot input action injected over `PORT_DISPLAY`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DesktopAction {
    Move {
        x: u32,
        y: u32,
    },
    Click {
        x: u32,
        y: u32,
    },
    DoubleClick {
        x: u32,
        y: u32,
    },
    RightClick {
        x: u32,
        y: u32,
    },
    Drag {
        x: u32,
        y: u32,
        to_x: u32,
        to_y: u32,
    },
    Scroll {
        x: u32,
        y: u32,
        #[serde(default)]
        delta_x: i32,
        #[serde(default)]
        delta_y: i32,
    },
    Type {
        text: String,
    },
    Key {
        key: String,
    },
    Hotkey {
        keys: Vec<String>,
    },
    Wait {
        ms: u64,
    },
}

/// Lifecycle state of a desktop VM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopVmState {
    Starting,
    Running,
    Stopping,
    #[default]
    Stopped,
    Error,
}

/// One APFS copy-on-write (`clonefile`) checkpoint of a desktop VM's overlay disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopSnapshotInfo {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub size_bytes: u64,
}

/// Serialized metadata for one graphical desktop VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopVmInfo {
    pub id: String,
    pub name: String,
    pub os: DesktopOs,
    pub transport: DesktopTransportKind,
    pub state: DesktopVmState,
    pub control_mode: DesktopControlMode,
    #[serde(default)]
    pub default_mode: DesktopMode,
    #[serde(default)]
    pub desktop_active: bool,
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(default)]
    pub nix_packages: Vec<String>,
    #[serde(default)]
    pub host_shares: Vec<String>,
    /// Explicit Auth Profile IDs attached to this Desktop VM.
    #[serde(default)]
    pub auth_profile_ids: Vec<uuid::Uuid>,
    /// Per-VM toggle: when true, expose all discovered `host_local` auth
    /// profiles through the host credential broker (`auth.vesper.internal`).
    #[serde(default)]
    pub mirror_host_auth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// Configured sparse overlay disk capacity in bytes (0 on legacy metadata
    /// falls back to the manager default).
    #[serde(default)]
    pub overlay_bytes: u64,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub snapshots: Vec<DesktopSnapshotInfo>,
}

/// Backend capability summary advertised by `GET /api/v1/desktops`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopCapabilities {
    pub available: bool,
    pub has_desktop_image: bool,
    pub supported_os: Vec<DesktopOs>,
    pub planned_os: Vec<DesktopOs>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Specification for creating a new graphical desktop VM.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateDesktopSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub os: DesktopOs,
    #[serde(default)]
    pub default_mode: DesktopMode,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub scale_x100: u16,
    #[serde(default)]
    pub cpus: u32,
    #[serde(default)]
    pub memory_mb: u64,
    #[serde(default)]
    pub nix_packages: Vec<String>,
    #[serde(default)]
    pub host_shares: Vec<String>,
    #[serde(default)]
    pub auth_profile_ids: Vec<uuid::Uuid>,
    #[serde(default)]
    pub mirror_host_auth: bool,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    /// Requested sparse overlay disk size in bytes; 0 uses the manager default
    /// (from `RUNNER_DESKTOP_OVERLAY_GB` or 4 GiB). Clamped to 1..=64 GiB.
    #[serde(default)]
    pub overlay_bytes: u64,
    #[serde(default)]
    pub session_cmd: String,
    #[serde(default)]
    pub auto_start: bool,
}

/// OS-agnostic desktop VM backend contract consumed by `vesper-http`.
pub trait DesktopVmBackend: Send + Sync {
    fn capabilities(&self) -> DesktopCapabilities;
    fn list_desktops(&self) -> BoxFuture<'_, Vec<DesktopVmInfo>>;
    fn get_desktop(&self, id: &str) -> BoxFuture<'_, Option<DesktopVmInfo>>;
    fn create_desktop(
        &self,
        spec: CreateDesktopSpec,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    fn start_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    fn stop_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    fn delete_desktop(&self, id: &str) -> BoxFuture<'_, Result<(), String>>;
    fn set_control_mode(
        &self,
        id: &str,
        mode: DesktopControlMode,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    fn create_snapshot(
        &self,
        id: &str,
        name: String,
    ) -> BoxFuture<'_, Result<DesktopSnapshotInfo, String>>;
    fn restore_snapshot(
        &self,
        id: &str,
        snapshot_id: &str,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    /// Lazily starts the guest Wayland compositor (`OP_START_DESKTOP`) if the
    /// VM is running in terminal-first mode without an active display session.
    fn ensure_desktop_session(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>>;
    /// Opens an interactive vsock PTY (`tmux` / `bash -l`) inside a running VM.
    fn open_pty(
        &self,
        id: &str,
        cols: u16,
        rows: u16,
    ) -> BoxFuture<'_, Result<Box<dyn DevPty>, String>>;
    /// Applies Nix packages, dotfiles, and git repo sync inside a running VM.
    fn sync_dev_overlay(
        &self,
        id: &str,
        req: DesktopDevOverlayReq,
    ) -> BoxFuture<'_, Result<DesktopScriptResult, String>>;
    /// Clones/fetches a branch inside a running VM (refusing to clobber dirty
    /// working trees) and opens a tmux shell window in that checkout.
    fn open_branch(
        &self,
        id: &str,
        req: DesktopOpenBranchReq,
    ) -> BoxFuture<'_, Result<DesktopScriptResult, String>>;
    /// Opens a raw binary `PORT_DISPLAY` byte stream to a running desktop VM.
    fn open_display_stream(&self, id: &str) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>>;

    /// Captures one PNG frame from a running desktop VM over `PORT_DISPLAY`
    /// without checking `control_mode` (used by human-initiated Send Frame and
    /// internally by [`observe_desktop`](Self::observe_desktop)).
    fn capture_frame_png(&self, id: &str) -> BoxFuture<'_, Result<DesktopFrameCapture, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let dims = self
                .get_desktop(&id)
                .await
                .map(|i| (i.width, i.height, i.scale_x100))
                .unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT, DEFAULT_SCALE_X100));
            let mut stream = self.open_display_stream(&id).await?;
            capture_one_frame_png(&mut stream, dims.0, dims.1, dims.2).await
        })
    }

    /// Captures a live PNG observation while strictly enforcing the
    /// `you | watch | co_pilot` privacy boundary (`You` is always rejected).
    fn observe_desktop(
        &self,
        id: &str,
    ) -> BoxFuture<'_, Result<(DesktopVmInfo, DesktopFrameCapture), String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let info = self
                .get_desktop(&id)
                .await
                .ok_or_else(|| format!("desktop {id} not found"))?;
            if info.control_mode == DesktopControlMode::You {
                return Err(
                    "desktop is in private 'you' mode; switch control mode to 'watch' or 'co_pilot' to allow agent observation"
                        .to_owned(),
                );
            }
            let frame = self.capture_frame_png(&id).await?;
            Ok((info, frame))
        })
    }

    /// Injects one Co-Pilot input action over `PORT_DISPLAY`, strictly requiring
    /// `control_mode == DesktopControlMode::CoPilot` and aborting immediately if
    /// the human triggers Take Over (`You`) before execution.
    fn inject_action(
        &self,
        id: &str,
        action: DesktopAction,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let info = self
                .get_desktop(&id)
                .await
                .ok_or_else(|| format!("desktop {id} not found"))?;
            if info.control_mode != DesktopControlMode::CoPilot {
                let mode = match info.control_mode {
                    DesktopControlMode::You => "you",
                    DesktopControlMode::Watch => "watch",
                    DesktopControlMode::CoPilot => "co_pilot",
                };
                return Err(format!(
                    "desktop is in '{mode}' mode; switch control mode to 'co_pilot' to allow input injection"
                ));
            }
            if let DesktopAction::Wait { ms } = action {
                tokio::time::sleep(Duration::from_millis(ms.clamp(50, 10_000))).await;
                return self
                    .get_desktop(&id)
                    .await
                    .ok_or_else(|| format!("desktop {id} not found"));
            }
            let mut stream = self.open_display_stream(&id).await?;
            let (extent_w, extent_h) =
                handshake_display_client(&mut stream, info.width, info.height, info.scale_x100)
                    .await?;
            // Re-verify Co-Pilot lock right before dispatching input in case human pressed Take Over.
            let fresh = self
                .get_desktop(&id)
                .await
                .ok_or_else(|| format!("desktop {id} not found"))?;
            if fresh.control_mode != DesktopControlMode::CoPilot {
                return Err(
                    "co-pilot action aborted: human took over control (switched back to 'you')"
                        .to_owned(),
                );
            }
            dispatch_desktop_action(&mut stream, &action, extent_w.max(1), extent_h.max(1)).await?;
            Ok(fresh)
        })
    }
}

/// Configuration for [`DesktopVmManager`].
#[derive(Clone)]
pub struct DesktopVmManagerConfig {
    pub driver: Arc<dyn Driver>,
    pub state_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub desktop_rootfs_path: PathBuf,
    /// Shared runner egress, pull-through caches, CA certs, and Nix config.
    pub runtime: Option<VmRuntimeServices>,
    /// Default sparse overlay disk size in bytes (`0` falls back to
    /// [`DEFAULT_OVERLAY_BYTES`] / 4 GiB; clamped to 1..=64 GiB).
    pub default_overlay_bytes: u64,
}

struct ManagedDesktop {
    info: DesktopVmInfo,
    session_cmd: String,
    vm: Option<Arc<dyn Vm>>,
    /// Keeps the hardened vsock egress alive for the VM's lifetime.
    _egress: Option<Arc<Egress>>,
}

/// Manages persistent graphical desktop microVMs under `{state_dir}/desktops/{id}/`.
pub struct DesktopVmManager {
    cfg: DesktopVmManagerConfig,
    desktops: Mutex<HashMap<String, ManagedDesktop>>,
}

impl DesktopVmManager {
    pub fn new(cfg: DesktopVmManagerConfig) -> Self {
        let mut initial = HashMap::new();
        let root = cfg.state_dir.join("desktops");
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let meta_path = entry.path().join("desktop.json");
                if let Ok(raw) = fs::read_to_string(&meta_path)
                    && let Ok(mut info) = serde_json::from_str::<DesktopVmInfo>(&raw)
                {
                    // Process-owned VM handles do not survive across a fresh manager init;
                    // mark previously running entries stopped until explicitly started.
                    if matches!(
                        info.state,
                        DesktopVmState::Running
                            | DesktopVmState::Starting
                            | DesktopVmState::Stopping
                    ) {
                        info.state = DesktopVmState::Stopped;
                    }
                    info.desktop_active = false;
                    initial.insert(
                        info.id.clone(),
                        ManagedDesktop {
                            info,
                            session_cmd: String::new(),
                            vm: None,
                            _egress: None,
                        },
                    );
                }
            }
        }
        Self {
            cfg,
            desktops: Mutex::new(initial),
        }
    }

    fn vm_dir(&self, id: &str) -> PathBuf {
        self.cfg.state_dir.join("desktops").join(id)
    }

    fn overlay_path(&self, id: &str) -> PathBuf {
        self.vm_dir(id).join("overlay.ext4")
    }

    fn snapshots_dir(&self, id: &str) -> PathBuf {
        self.vm_dir(id).join("snapshots")
    }

    fn persist_info(&self, info: &DesktopVmInfo) -> Result<(), String> {
        let dir = self.vm_dir(&info.id);
        fs::create_dir_all(&dir).map_err(|e| format!("create desktop dir: {e}"))?;
        let tmp = dir.join("desktop.json.tmp");
        let dst = dir.join("desktop.json");
        let bytes = serde_json::to_vec_pretty(info)
            .map_err(|e| format!("serialize desktop metadata: {e}"))?;
        fs::write(&tmp, bytes).map_err(|e| format!("write desktop metadata: {e}"))?;
        fs::rename(&tmp, &dst).map_err(|e| format!("commit desktop metadata: {e}"))?;
        Ok(())
    }

    fn resolve_overlay_bytes(&self, requested: u64) -> u64 {
        let min_bytes =
            vesper_core::space_resources::MIN_DESKTOP_OVERLAY_GB.saturating_mul(1 << 30);
        let max_bytes =
            vesper_core::space_resources::MAX_DESKTOP_OVERLAY_GB.saturating_mul(1 << 30);
        let default_bytes = if self.cfg.default_overlay_bytes == 0 {
            DEFAULT_OVERLAY_BYTES
        } else {
            self.cfg.default_overlay_bytes
        };
        let raw = if requested == 0 {
            default_bytes
        } else {
            requested
        };
        raw.clamp(min_bytes, max_bytes)
    }

    fn ensure_overlay_disk(&self, id: &str, overlay_bytes: u64) -> Result<PathBuf, String> {
        let path = self.overlay_path(id);
        let size = self.resolve_overlay_bytes(overlay_bytes);
        vm_runtime::ensure_sparse_ext4_disk(&path, size, "vesper-home")
    }

    fn guest_shell_env(&self) -> HashMap<String, String> {
        let mut env = self
            .cfg
            .runtime
            .as_ref()
            .map(VmRuntimeServices::base_env)
            .unwrap_or_default();
        env.entry("HOME".into())
            .or_insert_with(|| HOME_PATH.to_owned());
        env.entry("USER".into())
            .or_insert_with(|| "node".to_owned());
        env.entry("LOGNAME".into())
            .or_insert_with(|| "node".to_owned());
        env.entry("TMPDIR".into())
            .or_insert_with(|| "/tmp".to_owned());
        env.entry("LANG".into())
            .or_insert_with(|| DEV_TERMINAL_LANG.to_owned());
        env.entry("NIX_REMOTE".into())
            .or_insert_with(|| "daemon".to_owned());
        env.entry("PATH".into()).or_insert_with(|| {
            format!(
                "{DEV_PROFILE_PATH}/bin:{HOME_PATH}/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin"
            )
        });
        env
    }

    /// Stops every currently running desktop VM (called on runner shutdown).
    pub async fn stop_all(&self) {
        let running: Vec<(Arc<dyn Vm>, bool)> = {
            let mut guard = self.desktops.lock().await;
            let mut list = Vec::new();
            for entry in guard.values_mut() {
                if let Some(vm) = entry.vm.take() {
                    list.push((vm, entry.info.desktop_active));
                    entry.info.state = DesktopVmState::Stopped;
                    entry.info.desktop_active = false;
                    entry._egress = None;
                    let _ = self.persist_info(&entry.info);
                }
            }
            list
        };
        for (vm, had_desktop) in running {
            let pre = had_desktop.then(|| {
                let c = vm.client();
                async move {
                    let _ = c.stop_desktop().await;
                }
            });
            vm_runtime::stop_vm_bounded(&vm, pre, Duration::from_secs(3)).await;
        }
    }

    fn resolved_desktop_rootfs_path(&self) -> PathBuf {
        if self
            .cfg
            .desktop_rootfs_path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return self.cfg.desktop_rootfs_path.clone();
        }
        resolve_desktop_rootfs_path(&self.cfg.desktop_rootfs_path)
    }

    async fn boot_linux_vm(
        &self,
        info: &DesktopVmInfo,
        session_cmd: &str,
    ) -> Result<(Arc<dyn Vm>, Option<Arc<Egress>>, bool), String> {
        if !self.cfg.kernel_path.exists() {
            return Err(format!(
                "microVM kernel missing at {} — run deploy/microvm/build-images.sh --kernel",
                self.cfg.kernel_path.display()
            ));
        }
        let desktop_rootfs_path = self.resolved_desktop_rootfs_path();
        if !desktop_rootfs_path.exists() {
            return Err(format!(
                "desktop rootfs image missing at {} — run deploy/microvm/build-images.sh --desktop-rootfs",
                desktop_rootfs_path.display()
            ));
        }
        let overlay = self.ensure_overlay_disk(&info.id, info.overlay_bytes)?;
        let needs_overlay_format =
            !self.cfg.driver.is_memory() && !vm_runtime::has_ext4_magic(&overlay);
        let mut drives = vec![
            DriveSpec {
                path: desktop_rootfs_path,
                read_only: true,
            },
            DriveSpec {
                path: overlay,
                read_only: false,
            },
        ];
        let mut listeners = HashMap::new();
        let egress = self.cfg.runtime.as_ref().map(|rt| {
            drives.extend(rt.cache_drives.iter().cloned());
            let eg = rt.build_egress();
            listeners = eg.listeners();
            eg
        });
        let shares = vm_runtime::build_host_virtiofs_shares(&info.host_shares)?;

        let vm_cfg = VmConfig {
            kernel_path: self.cfg.kernel_path.clone(),
            // Leave empty so the driver (VesperVZ / KVM) uses its tested default
            // kernel command line with console diagnostics instead of `quiet`.
            command_line: String::new(),
            cpus: info.cpus.clamp(1, 16),
            memory_bytes: info.memory_mb.clamp(512, 65536) << 20,
            drives,
            shares,
            listeners,
            boot_timeout: Duration::from_secs(20),
        };
        let vm = self
            .cfg
            .driver
            .start(vm_cfg)
            .await
            .map_err(|e| format!("boot desktop microVM: {e}"))?;

        if needs_overlay_format && let Err(e) = format_and_mount_home_overlay(&vm).await {
            let _ = vm.stop().await;
            return Err(e);
        }

        if let Some(rt) = &self.cfg.runtime
            && let Err(e) = vm_runtime::bootstrap_guest_runtime(&vm, rt).await
        {
            let _ = vm.stop().await;
            return Err(e);
        }

        // Terminal-first VMs keep OP_START_DESKTOP strictly lazy (zero labwc
        // CPU/RAM until the user switches to Desktop mode or opens /stream).
        let desktop_active = if info.default_mode == DesktopMode::Desktop {
            let client = vm.client();
            let req = StartDesktopReq {
                width: info.width,
                height: info.height,
                scale_x100: info.scale_x100,
                session_cmd: session_cmd.to_owned(),
            };
            if let Err(e) = client.start_desktop(&req).await {
                let _ = vm.stop().await;
                return Err(format!("start guest Wayland compositor: {e}"));
            }
            true
        } else {
            false
        };
        Ok((vm, egress, desktop_active))
    }
}

impl DesktopVmBackend for DesktopVmManager {
    fn capabilities(&self) -> DesktopCapabilities {
        let has_image = self.resolved_desktop_rootfs_path().exists();
        DesktopCapabilities {
            available: true,
            has_desktop_image: has_image,
            supported_os: vec![DesktopOs::Linux],
            planned_os: vec![DesktopOs::MacOS, DesktopOs::Windows],
            note: if has_image {
                None
            } else {
                Some(
                    "Build desktop-base.erofs via `deploy/microvm/build-images.sh --desktop-rootfs` to boot Linux desktops."
                        .to_owned(),
                )
            },
        }
    }

    fn list_desktops(&self) -> BoxFuture<'_, Vec<DesktopVmInfo>> {
        Box::pin(async move {
            let guard = self.desktops.lock().await;
            let mut out: Vec<DesktopVmInfo> =
                guard.values().map(|entry| entry.info.clone()).collect();
            out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
            out
        })
    }

    fn get_desktop(&self, id: &str) -> BoxFuture<'_, Option<DesktopVmInfo>> {
        let id = id.to_owned();
        Box::pin(async move {
            let guard = self.desktops.lock().await;
            guard.get(&id).map(|e| e.info.clone())
        })
    }

    fn create_desktop(
        &self,
        spec: CreateDesktopSpec,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        Box::pin(async move {
            match spec.os {
                DesktopOs::MacOS => {
                    return Err(
                        "macOS graphical desktop VMs are planned for PR 4 (VZMacOSBootLoader + ScreenCaptureKit)."
                            .to_owned(),
                    );
                }
                DesktopOs::Windows => {
                    return Err(
                        "Windows 11 ARM64 desktop VMs are planned for PR 5 (VZEFIBootLoader + RDP/TCP bridge)."
                            .to_owned(),
                    );
                }
                DesktopOs::Linux => {}
            }

            let id = Uuid::now_v7().to_string();
            let trimmed = spec.name.trim();
            let name = if trimmed.is_empty() {
                format!("linux-desktop-{}", &id[id.len().saturating_sub(4)..])
            } else {
                trimmed.chars().take(64).collect()
            };
            // Validate requested host VirtIOFS shares up front before creating disk state.
            let _ = vm_runtime::build_host_virtiofs_shares(&spec.host_shares)?;

            let info = DesktopVmInfo {
                id: id.clone(),
                name,
                os: spec.os,
                transport: spec.os.default_transport(),
                state: DesktopVmState::Stopped,
                control_mode: DesktopControlMode::You,
                default_mode: spec.default_mode,
                desktop_active: false,
                width: if spec.width == 0 {
                    DEFAULT_WIDTH
                } else {
                    spec.width.clamp(320, 4096)
                },
                height: if spec.height == 0 {
                    DEFAULT_HEIGHT
                } else {
                    spec.height.clamp(240, 4096)
                },
                scale_x100: if spec.scale_x100 == 0 {
                    DEFAULT_SCALE_X100
                } else {
                    spec.scale_x100.clamp(100, 300)
                },
                cpus: if spec.cpus == 0 {
                    DEFAULT_CPUS
                } else {
                    spec.cpus.clamp(1, 16)
                },
                memory_mb: if spec.memory_mb == 0 {
                    DEFAULT_MEMORY_MB
                } else {
                    spec.memory_mb.clamp(512, 32768)
                },
                nix_packages: spec.nix_packages,
                host_shares: spec.host_shares,
                auth_profile_ids: spec.auth_profile_ids,
                mirror_host_auth: spec.mirror_host_auth,
                chat_id: spec.chat_id,
                space_id: spec.space_id,
                overlay_bytes: self.resolve_overlay_bytes(spec.overlay_bytes),
                created_at: Utc::now(),
                error: None,
                snapshots: Vec::new(),
            };

            self.ensure_overlay_disk(&id, info.overlay_bytes)?;
            self.persist_info(&info)?;
            {
                let mut guard = self.desktops.lock().await;
                guard.insert(
                    id.clone(),
                    ManagedDesktop {
                        info: info.clone(),
                        session_cmd: spec.session_cmd,
                        vm: None,
                        _egress: None,
                    },
                );
            }

            if spec.auto_start {
                self.start_desktop(&id).await
            } else {
                Ok(info)
            }
        })
    }

    fn start_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let (snapshot_info, session_cmd) = {
                let mut guard = self.desktops.lock().await;
                let entry = guard
                    .get_mut(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                if entry.info.state == DesktopVmState::Running && entry.vm.is_some() {
                    return Ok(entry.info.clone());
                }
                entry.info.state = DesktopVmState::Starting;
                entry.info.error = None;
                (entry.info.clone(), entry.session_cmd.clone())
            };

            match self.boot_linux_vm(&snapshot_info, &session_cmd).await {
                Ok((vm, egress, desktop_active)) => {
                    let mut guard = self.desktops.lock().await;
                    let Some(entry) = guard.get_mut(&id) else {
                        drop(guard);
                        let _ = vm.stop().await;
                        return Err(format!("desktop {id} was deleted during startup"));
                    };
                    entry.vm = Some(vm);
                    entry._egress = egress;
                    entry.info.state = DesktopVmState::Running;
                    entry.info.desktop_active = desktop_active;
                    entry.info.error = None;
                    let updated = entry.info.clone();
                    let _ = self.persist_info(&updated);
                    Ok(updated)
                }
                Err(err) => {
                    let mut guard = self.desktops.lock().await;
                    if let Some(entry) = guard.get_mut(&id) {
                        entry.vm = None;
                        entry._egress = None;
                        entry.info.state = DesktopVmState::Error;
                        entry.info.desktop_active = false;
                        entry.info.error = Some(err.clone());
                        let _ = self.persist_info(&entry.info);
                    }
                    Err(err)
                }
            }
        })
    }

    fn stop_desktop(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let (vm, had_desktop) = {
                let mut guard = self.desktops.lock().await;
                let entry = guard
                    .get_mut(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry.info.state = DesktopVmState::Stopping;
                let had_desktop = entry.info.desktop_active;
                entry.info.desktop_active = false;
                entry._egress = None;
                (entry.vm.take(), had_desktop)
            };
            if let Some(vm) = vm {
                let pre = had_desktop.then(|| {
                    let c = vm.client();
                    async move {
                        let _ = c.stop_desktop().await;
                    }
                });
                vm_runtime::stop_vm_bounded(&vm, pre, Duration::from_secs(3)).await;
            }
            let mut guard = self.desktops.lock().await;
            let entry = guard
                .get_mut(&id)
                .ok_or_else(|| format!("desktop {id} not found"))?;
            entry.info.state = DesktopVmState::Stopped;
            entry.info.error = None;
            let updated = entry.info.clone();
            let _ = self.persist_info(&updated);
            Ok(updated)
        })
    }

    fn delete_desktop(&self, id: &str) -> BoxFuture<'_, Result<(), String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let vm = {
                let mut guard = self.desktops.lock().await;
                let entry = guard
                    .remove(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry.vm
            };
            if let Some(vm) = vm {
                let _ = vm.stop().await;
            }
            let dir = self.vm_dir(&id);
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
            Ok(())
        })
    }

    fn set_control_mode(
        &self,
        id: &str,
        mode: DesktopControlMode,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let mut guard = self.desktops.lock().await;
            let entry = guard
                .get_mut(&id)
                .ok_or_else(|| format!("desktop {id} not found"))?;
            entry.info.control_mode = mode;
            let updated = entry.info.clone();
            self.persist_info(&updated)?;
            Ok(updated)
        })
    }

    fn create_snapshot(
        &self,
        id: &str,
        name: String,
    ) -> BoxFuture<'_, Result<DesktopSnapshotInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let vm_opt = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry.vm.clone()
            };
            // Flush guest page cache before cloning the overlay disk for crash-consistency.
            if let Some(vm) = vm_opt {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    vm.client().sync_and_drop_caches(),
                )
                .await;
            }

            let src = self.overlay_path(&id);
            if !src.exists() {
                return Err("desktop overlay disk missing".to_owned());
            }
            let snap_id = Uuid::now_v7().to_string();
            let snap_dir = self.snapshots_dir(&id);
            fs::create_dir_all(&snap_dir).map_err(|e| format!("create snapshots dir: {e}"))?;
            let dst = snap_dir.join(format!("{snap_id}.ext4"));
            disk::clone_file(&src, &dst).map_err(|e| format!("clone APFS snapshot: {e}"))?;
            let size_bytes = disk::allocated_bytes(&dst).unwrap_or(0);
            let clean_name = if name.trim().is_empty() {
                format!("snap-{}", Utc::now().format("%H%M%S"))
            } else {
                name.trim().chars().take(48).collect()
            };
            let snap = DesktopSnapshotInfo {
                id: snap_id,
                name: clean_name,
                created_at: Utc::now(),
                size_bytes,
            };

            let mut guard = self.desktops.lock().await;
            let entry = guard
                .get_mut(&id)
                .ok_or_else(|| format!("desktop {id} not found"))?;
            entry.info.snapshots.push(snap.clone());
            self.persist_info(&entry.info)?;
            Ok(snap)
        })
    }

    fn restore_snapshot(
        &self,
        id: &str,
        snapshot_id: &str,
    ) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        let snapshot_id = snapshot_id.to_owned();
        Box::pin(async move {
            let was_running = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                if !entry.info.snapshots.iter().any(|s| s.id == snapshot_id) {
                    return Err(format!("snapshot {snapshot_id} not found"));
                }
                entry.info.state == DesktopVmState::Running
            };

            if was_running {
                let _ = self.stop_desktop(&id).await?;
            }

            let snap_path = self.snapshots_dir(&id).join(format!("{snapshot_id}.ext4"));
            if !snap_path.exists() {
                return Err(format!("snapshot file {} missing", snap_path.display()));
            }
            let overlay = self.overlay_path(&id);
            vm_runtime::atomic_clone_replace(&snap_path, &overlay)?;

            if was_running {
                self.start_desktop(&id).await
            } else {
                let guard = self.desktops.lock().await;
                guard
                    .get(&id)
                    .map(|e| e.info.clone())
                    .ok_or_else(|| format!("desktop {id} not found"))
            }
        })
    }

    fn ensure_desktop_session(&self, id: &str) -> BoxFuture<'_, Result<DesktopVmInfo, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let (vm, req) = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                let vm = entry
                    .vm
                    .clone()
                    .ok_or_else(|| format!("desktop {id} is not running"))?;
                if entry.info.desktop_active {
                    return Ok(entry.info.clone());
                }
                let req = StartDesktopReq {
                    width: entry.info.width,
                    height: entry.info.height,
                    scale_x100: entry.info.scale_x100,
                    session_cmd: entry.session_cmd.clone(),
                };
                (vm, req)
            };
            vm.client()
                .start_desktop(&req)
                .await
                .map_err(|e| format!("start guest Wayland compositor: {e}"))?;
            let mut guard = self.desktops.lock().await;
            let entry = guard
                .get_mut(&id)
                .ok_or_else(|| format!("desktop {id} not found"))?;
            entry.info.desktop_active = true;
            let updated = entry.info.clone();
            let _ = self.persist_info(&updated);
            Ok(updated)
        })
    }

    fn open_pty(
        &self,
        id: &str,
        cols: u16,
        rows: u16,
    ) -> BoxFuture<'_, Result<Box<dyn DevPty>, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let vm = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry
                    .vm
                    .clone()
                    .ok_or_else(|| format!("desktop {id} is not running"))?
            };
            let (r_cols, r_rows) = term_size(i32::from(cols), i32::from(rows), 120, 36);
            let mut env = self.guest_shell_env();
            env.insert("TERM".into(), "xterm-256color".into());
            let cmd = "if command -v tmux >/dev/null 2>&1; then exec tmux -u new-session -A -s main; fi; exec bash -l";
            let rp = vm
                .client()
                .start_exec(&ExecReq {
                    argv: vec!["sh".into(), "-c".into(), cmd.to_owned()],
                    env: env.into_iter().collect(),
                    dir: WORKSPACE_PATH.to_owned(),
                    uid: 1000,
                    gid: 1000,
                    tty: true,
                    rows: r_rows,
                    cols: r_cols,
                    ..ExecReq::default()
                })
                .await
                .map_err(|e| format!("open guest PTY: {e}"))?;
            let pty = GuestPty::new(rp, None, false).map_err(|e| format!("init guest PTY: {e}"))?;
            Ok(Box::new(pty) as Box<dyn DevPty>)
        })
    }

    fn sync_dev_overlay(
        &self,
        id: &str,
        req: DesktopDevOverlayReq,
    ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let vm = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry
                    .vm
                    .clone()
                    .ok_or_else(|| format!("desktop {id} is not running"))?
            };
            let script = build_dev_overlay_script(&req);
            let env = self.guest_shell_env();
            let mut rp = vm
                .client()
                .start_exec(&ExecReq {
                    argv: vec!["sh".into(), "-c".into(), script],
                    env: env.into_iter().collect(),
                    dir: WORKSPACE_PATH.to_owned(),
                    uid: 1000,
                    gid: 1000,
                    ..ExecReq::default()
                })
                .await
                .map_err(|e| format!("start dev overlay script: {e}"))?;
            let _ = rp.stdin().close().await;
            let out = tokio::time::timeout(
                Duration::from_secs(10 * 60),
                collect_output(rp.take_stdout(), rp.take_stderr(), 2 << 20),
            )
            .await
            .map_err(|_| "dev overlay sync timed out".to_owned())?;
            let exit = rp
                .wait()
                .await
                .map_err(|e| format!("wait dev overlay script: {e}"))?;
            if !req.nix_packages.is_empty() {
                let mut guard = self.desktops.lock().await;
                if let Some(entry) = guard.get_mut(&id) {
                    entry.info.nix_packages = req.nix_packages;
                    let _ = self.persist_info(&entry.info);
                }
            }
            Ok(DesktopScriptResult {
                output: String::from_utf8_lossy(&out).into_owned(),
                exit_code: i32::try_from(exit.code).unwrap_or(-1),
            })
        })
    }

    fn open_branch(
        &self,
        id: &str,
        req: DesktopOpenBranchReq,
    ) -> BoxFuture<'_, Result<DesktopScriptResult, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            let script = build_open_branch_script(&req)?;
            let vm = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry
                    .vm
                    .clone()
                    .ok_or_else(|| format!("desktop {id} is not running"))?
            };
            let env = self.guest_shell_env();
            let mut rp = vm
                .client()
                .start_exec(&ExecReq {
                    argv: vec!["sh".into(), "-c".into(), script],
                    env: env.into_iter().collect(),
                    dir: WORKSPACE_PATH.to_owned(),
                    uid: 1000,
                    gid: 1000,
                    ..ExecReq::default()
                })
                .await
                .map_err(|e| format!("start open-branch script: {e}"))?;
            let _ = rp.stdin().close().await;
            let out = tokio::time::timeout(
                Duration::from_secs(5 * 60),
                collect_output(rp.take_stdout(), rp.take_stderr(), 2 << 20),
            )
            .await
            .map_err(|_| "open-branch script timed out".to_owned())?;
            let exit = rp
                .wait()
                .await
                .map_err(|e| format!("wait open-branch script: {e}"))?;
            Ok(DesktopScriptResult {
                output: String::from_utf8_lossy(&out).into_owned(),
                exit_code: i32::try_from(exit.code).unwrap_or(-1),
            })
        })
    }

    fn open_display_stream(&self, id: &str) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>> {
        let id = id.to_owned();
        Box::pin(async move {
            // Ensure Wayland compositor is started lazily before dialing PORT_DISPLAY.
            let _ = self.ensure_desktop_session(&id).await?;
            let vm = {
                let guard = self.desktops.lock().await;
                let entry = guard
                    .get(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry
                    .vm
                    .clone()
                    .ok_or_else(|| format!("desktop {id} is not running"))?
            };
            tokio::time::timeout(Duration::from_secs(5), vm.dial_vsock(PORT_DISPLAY))
                .await
                .map_err(|_| "timed out dialing guest PORT_DISPLAY".to_owned())?
                .map_err(|e| format!("dial guest PORT_DISPLAY: {e}"))
        })
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn build_dev_overlay_script(req: &DesktopDevOverlayReq) -> String {
    let mut lines = vec![
        "set -eu".to_owned(),
        format!("mkdir -p {WORKSPACE_PATH} {HOME_PATH}"),
    ];
    if !req.custom_zshrc.is_empty() {
        lines.push(format!(
            "printf '%s' {} > {HOME_PATH}/.zshrc",
            sh_quote(&req.custom_zshrc)
        ));
    }
    if !req.custom_tmux_conf.is_empty() {
        lines.push(format!(
            "printf '%s' {} > {HOME_PATH}/.tmux.conf",
            sh_quote(&req.custom_tmux_conf)
        ));
    }
    if !req.custom_gitconfig.is_empty() {
        lines.push(format!(
            "printf '%s' {} > {HOME_PATH}/.gitconfig",
            sh_quote(&req.custom_gitconfig)
        ));
    }
    let clean_pkgs: Vec<String> = req
        .nix_packages
        .iter()
        .map(|p| p.trim())
        .filter(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'#'))
        })
        .map(|p| {
            if p.contains('#') {
                sh_quote(p)
            } else {
                sh_quote(&format!("nixpkgs#{p}"))
            }
        })
        .collect();
    if !clean_pkgs.is_empty() {
        lines.push(format!(
            "if command -v nix >/dev/null 2>&1; then nix profile install --profile {DEV_PROFILE_PATH} {}; fi",
            clean_pkgs.join(" ")
        ));
    }
    for repo in &req.repos {
        let url = repo.repo_url.trim();
        let dir = repo.directory.trim();
        if url.is_empty() || dir.is_empty() || dir.contains("..") || dir.starts_with('/') {
            continue;
        }
        let target = format!("{WORKSPACE_PATH}/{dir}");
        lines.push(format!(
            "if [ -d {t}/.git ]; then git -C {t} fetch --prune || true; else git clone {u} {t}; fi",
            t = sh_quote(&target),
            u = sh_quote(url)
        ));
    }
    lines.join("\n")
}

fn sanitize_repo_dir(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    out.trim_matches(|c| c == '-' || c == '.').to_owned()
}

fn derive_repo_dir(repo_url: &str) -> String {
    let trimmed = repo_url.trim().trim_end_matches('/');
    let tail = trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("")
        .strip_suffix(".git")
        .unwrap_or_else(|| trimmed.rsplit(['/', ':']).next().unwrap_or(""));
    let clean = sanitize_repo_dir(tail);
    if clean.is_empty() {
        "repo".to_owned()
    } else {
        clean
    }
}

fn normalize_repo_url(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("ssh://git@") {
        s = rest.to_owned();
    } else if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        s = match rest.find('/') {
            Some(slash) => match rest[..slash].rfind('@') {
                Some(at) => rest[at + 1..].to_owned(),
                None => rest.to_owned(),
            },
            None => rest.to_owned(),
        };
    } else if let Some(rest) = s.strip_prefix("git@")
        && let Some((host, path)) = rest.split_once(':')
    {
        s = format!("{host}/{path}");
    }
    while s.ends_with('/') {
        s.pop();
    }
    if let Some(stripped) = s.strip_suffix(".git") {
        s = stripped.to_owned();
    }
    s
}

fn build_open_branch_script(req: &DesktopOpenBranchReq) -> Result<String, String> {
    let repo_url = req.repo_url.trim();
    if repo_url.is_empty()
        || repo_url.starts_with('-')
        || repo_url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid repo_url".to_owned());
    }
    let branch = req.branch.trim();
    if branch.is_empty()
        || branch.starts_with('-')
        || branch.contains("..")
        || branch.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid branch".to_owned());
    }
    let dir = if req.directory.trim().is_empty() {
        derive_repo_dir(repo_url)
    } else {
        let d = req.directory.trim();
        if d.contains("..")
            || d.starts_with('/')
            || d.contains('/')
            || d.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err("invalid directory".to_owned());
        }
        d.to_owned()
    };

    let alt_dir = format!("{dir}-pr");
    let norm_target = normalize_repo_url(repo_url);
    let win_name = sanitize_repo_dir(&dir);
    let win_name = if win_name.is_empty() {
        "repo".to_owned()
    } else {
        win_name
    };

    let fetch_cmd = if req.pr_number > 0 {
        format!(
            "git -C \"$dest\" fetch --quiet origin -- \"+refs/heads/$branch:refs/remotes/origin/$branch\" 2>/dev/null || git -C \"$dest\" fetch --quiet origin -- \"+refs/pull/{}/head:refs/remotes/origin/$branch\"",
            req.pr_number
        )
    } else {
        "git -C \"$dest\" fetch --quiet origin -- \"+refs/heads/$branch:refs/remotes/origin/$branch\""
            .to_owned()
    };

    Ok(format!(
        r#"set -eu
umask 022
mkdir -p {ws}
norm_url() {{
  printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | sed -E 's#^ssh://git@([^/]+)/#\1/#; s#^https?://([^@/]+@)?([^/]+)/#\2/#; s#^git@([^:]+):(.*)$#\1/\2#; s#\.git$##; s#/+$##'
}}
dest={dest}
target_norm={target_norm}
if [ -d "$dest/.git" ]; then
  cur_norm=$(norm_url "$(git -C "$dest" remote get-url origin 2>/dev/null || true)")
  if [ -n "$cur_norm" ] && [ "$cur_norm" != "$target_norm" ]; then
    dest={alt_dest}
  fi
fi
if [ ! -d "$dest/.git" ]; then
  git clone --quiet -- {repo_url} "$dest"
fi
branch={branch}
{fetch_cmd}
cur_branch=$(git -C "$dest" symbolic-ref --short HEAD 2>/dev/null || true)
dirty=$(git -C "$dest" status --porcelain)
if [ "$cur_branch" = "$branch" ]; then
  head_sha=$(git -C "$dest" rev-parse HEAD)
  remote_sha=$(git -C "$dest" rev-parse "refs/remotes/origin/$branch")
  if [ "$head_sha" != "$remote_sha" ]; then
    if git -C "$dest" merge-base --is-ancestor "$head_sha" "$remote_sha"; then
      git -C "$dest" merge --ff-only --quiet "refs/remotes/origin/$branch"
    else
      printf '%s\n' "Local branch '$branch' in $dest has diverged from origin/$branch." >&2
      exit 1
    fi
  fi
else
  if [ -n "$dirty" ]; then
    printf '%s\n' "$dest has uncommitted changes on ${{cur_branch:-HEAD}}; commit or stash them before switching to $branch." >&2
    exit 1
  fi
  if git -C "$dest" show-ref --verify --quiet "refs/heads/$branch"; then
    git -C "$dest" checkout --quiet "$branch"
    git -C "$dest" merge --ff-only --quiet "refs/remotes/origin/$branch"
  else
    git -C "$dest" checkout --quiet -b "$branch" --track "refs/remotes/origin/$branch"
  fi
fi
pane_cmd='if command -v zsh >/dev/null 2>&1; then exec zsh -l; else exec bash -l; fi'
if command -v tmux >/dev/null 2>&1; then
  if tmux has-session -t main 2>/dev/null; then
    tmux new-window -t main -n {win_name} -c "$dest" "$pane_cmd"
  else
    tmux new-session -d -s main -n {win_name} -c "$dest" "$pane_cmd"
  fi
fi
"#,
        ws = WORKSPACE_PATH,
        dest = sh_quote(&format!("{WORKSPACE_PATH}/{dir}")),
        alt_dest = sh_quote(&format!("{WORKSPACE_PATH}/{alt_dir}")),
        target_norm = sh_quote(&norm_target),
        repo_url = sh_quote(repo_url),
        branch = sh_quote(branch),
        fetch_cmd = fetch_cmd,
        win_name = sh_quote(&win_name),
    ))
}

/// Formats an uninitialized sparse `/dev/vdb` overlay disk as `ext4` (`vesper-home`)
/// inside the newly booted guest (needed on macOS hosts lacking `mkfs.ext4`) and
/// mounts it on `/home/node` immediately so even the first session persists.
async fn format_and_mount_home_overlay(vm: &Arc<dyn Vm>) -> Result<(), String> {
    let client = vm.client();
    let mut proc = tokio::time::timeout(
        Duration::from_secs(10),
        client.start_exec(&ExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-ec".into(),
                "/sbin/mkfs.ext4 -L vesper-home -F -q /dev/vdb && mkdir -p /home/node && mount -t ext4 -o noatime,nosuid,nodev /dev/vdb /home/node && chown 1000:1000 /home/node".into(),
            ],
            ..ExecReq::default()
        }),
    )
    .await
    .map_err(|_| "timed out starting ext4 overlay formatter".to_owned())?
    .map_err(|e| format!("start ext4 overlay formatter: {e}"))?;

    let mut out_rx = proc.take_stdout();
    let mut err_rx = proc.take_stderr();
    let out_task = tokio::spawn(async move {
        if let Some(ref mut r) = out_rx {
            let _ = tokio::io::copy(r, &mut tokio::io::sink()).await;
        }
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut r) = err_rx {
            use tokio::io::AsyncReadExt;
            let _ = r.take(16 << 10).read_to_end(&mut buf).await;
        }
        buf
    });

    let exit = tokio::time::timeout(Duration::from_secs(30), proc.wait())
        .await
        .map_err(|_| "timed out formatting desktop home overlay (/dev/vdb)".to_owned())?
        .map_err(|e| format!("wait for ext4 overlay formatter: {e}"))?;
    let _ = out_task.await;
    let err_bytes = err_task.await.unwrap_or_default();
    if exit.code != 0 {
        let stderr = String::from_utf8_lossy(&err_bytes);
        return Err(format!(
            "format desktop home overlay (/dev/vdb) exited {}: {}",
            exit.code,
            stderr.trim()
        ));
    }
    Ok(())
}

/// Resolves the `desktop-base.erofs` image path:
/// 1. Explicit `VESPER_DESKTOP_ROOTFS_PATH` env var override
/// 2. Sibling `desktop-base.erofs` adjacent to `agent-base.erofs` (if present)
/// 3. `$VESPER_IMAGES_DIR/desktop-base.erofs` (if set and present)
/// 4. `~/.cache/vesper/images/desktop-base.erofs` built by `make mac-app` / `build-images.sh`
/// 5. Fallback sibling path adjacent to `agent-base.erofs`
pub fn resolve_desktop_rootfs_path(agent_rootfs_path: &Path) -> PathBuf {
    if let Ok(override_path) = std::env::var("VESPER_DESKTOP_ROOTFS_PATH")
        && !override_path.trim().is_empty()
    {
        return PathBuf::from(override_path.trim());
    }
    let sibling = agent_rootfs_path.parent().map_or_else(
        || PathBuf::from("desktop-base.erofs"),
        |p| p.join("desktop-base.erofs"),
    );
    if sibling.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
        return sibling;
    }
    if let Ok(images_dir) = std::env::var("VESPER_IMAGES_DIR")
        && !images_dir.trim().is_empty()
    {
        let candidate = PathBuf::from(images_dir.trim()).join("desktop-base.erofs");
        if candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() > 0)
        {
            return candidate;
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        let cached = PathBuf::from(home.trim())
            .join(".cache")
            .join("vesper")
            .join("images")
            .join("desktop-base.erofs");
        if cached.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
            return cached;
        }
    }
    sibling
}

const EVDEV_BTN_LEFT: u32 = 0x110;
const EVDEV_BTN_RIGHT: u32 = 0x111;
const EVDEV_KEY_LEFTSHIFT: u32 = 42;
const EVDEV_KEY_LEFTCTRL: u32 = 29;
const EVDEV_KEY_LEFTALT: u32 = 56;
const EVDEV_KEY_LEFTMETA: u32 = 125;

async fn handshake_display_client(
    stream: &mut Box<dyn ByteStream>,
    width: u32,
    height: u32,
    scale_x100: u16,
) -> Result<(u32, u32), String> {
    write_client_msg(
        stream,
        &DisplayClientMsg::ClientHello {
            proto_version: DISPLAY_PROTO_VERSION,
            width: if width == 0 { DEFAULT_WIDTH } else { width },
            height: if height == 0 { DEFAULT_HEIGHT } else { height },
            scale_x100: if scale_x100 == 0 {
                DEFAULT_SCALE_X100
            } else {
                scale_x100
            },
            preferred_encoding: TileEncoding::RawBgra,
            capabilities: CAP_RAW_BGRA | CAP_JPEG | CAP_WEBP,
        },
    )
    .await
    .map_err(|e| format!("send ClientHello: {e}"))?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return Err("timed out waiting for ServerHello".to_owned());
        }
        let msg = tokio::time::timeout(remain, read_server_msg(stream))
            .await
            .map_err(|_| "timed out reading ServerHello".to_owned())?
            .map_err(|e| format!("read ServerHello: {e}"))?;
        match msg {
            DisplayServerMsg::ServerHello { width, height, .. } => return Ok((width, height)),
            DisplayServerMsg::ErrorNotice { code, message } => {
                return Err(format!("guest display error {code}: {message}"));
            }
            _ => {}
        }
    }
}

/// Handshakes over `PORT_DISPLAY`, requests a keyframe, and encodes the first
/// received `FrameTiles` message as PNG bytes.
pub async fn capture_one_frame_png(
    stream: &mut Box<dyn ByteStream>,
    width: u32,
    height: u32,
    scale_x100: u16,
) -> Result<DesktopFrameCapture, String> {
    let _ = handshake_display_client(stream, width, height, scale_x100).await?;
    write_client_msg(stream, &DisplayClientMsg::RequestKeyframe)
        .await
        .map_err(|e| format!("send RequestKeyframe: {e}"))?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            return Err("timed out waiting for guest desktop frame".to_owned());
        }
        let msg = tokio::time::timeout(remain, read_server_msg(stream))
            .await
            .map_err(|_| "timed out reading guest desktop frame".to_owned())?
            .map_err(|e| format!("read guest desktop frame: {e}"))?;
        match msg {
            DisplayServerMsg::FrameTiles(ft) => return render_frame_tiles_to_png(&ft),
            DisplayServerMsg::ErrorNotice { code, message } => {
                return Err(format!("guest display error {code}: {message}"));
            }
            _ => {}
        }
    }
}

/// Composites a [`FrameTiles`] message into an RGBA8 canvas and encodes it as PNG.
pub fn render_frame_tiles_to_png(ft: &FrameTiles) -> Result<DesktopFrameCapture, String> {
    if ft.width == 0 || ft.height == 0 {
        return Err("guest sent empty frame dimensions".to_owned());
    }
    let w = usize::try_from(ft.width).map_err(|_| "frame width overflow".to_owned())?;
    let h = usize::try_from(ft.height).map_err(|_| "frame height overflow".to_owned())?;
    let total = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "frame buffer size overflow".to_owned())?;
    let mut rgba = vec![0u8; total];
    let fb_stride = w * 4;

    for tile in &ft.tiles {
        let tw = usize::try_from(tile.width).map_err(|_| "tile width overflow".to_owned())?;
        let th = usize::try_from(tile.height).map_err(|_| "tile height overflow".to_owned())?;
        let tx = usize::try_from(tile.x).map_err(|_| "tile x overflow".to_owned())?;
        let ty = usize::try_from(tile.y).map_err(|_| "tile y overflow".to_owned())?;
        if tx.saturating_add(tw) > w || ty.saturating_add(th) > h {
            return Err("tile exceeds framebuffer bounds".to_owned());
        }
        match tile.encoding {
            TileEncoding::RawBgra => {
                let stride =
                    usize::try_from(tile.stride).map_err(|_| "tile stride overflow".to_owned())?;
                let row_bytes = tw * 4;
                if stride < row_bytes || tile.data.len() < stride.saturating_mul(th) {
                    return Err("raw tile payload truncated".to_owned());
                }
                for row in 0..th {
                    let src_row = &tile.data[row * stride..row * stride + row_bytes];
                    let dst_off = (ty + row) * fb_stride + tx * 4;
                    for px in 0..tw {
                        let s = px * 4;
                        let d = dst_off + s;
                        rgba[d] = src_row[s + 2]; // R
                        rgba[d + 1] = src_row[s + 1]; // G
                        rgba[d + 2] = src_row[s]; // B
                        rgba[d + 3] = src_row[s + 3]; // A
                    }
                }
            }
            TileEncoding::Jpeg | TileEncoding::Webp => {
                let fmt = if tile.encoding == TileEncoding::Jpeg {
                    ImageFormat::Jpeg
                } else {
                    ImageFormat::WebP
                };
                let decoded = image::load_from_memory_with_format(&tile.data, fmt)
                    .map_err(|e| format!("decode compressed tile: {e}"))?
                    .to_rgba8();
                let raw = decoded.as_raw();
                let copy_w = tw.min(decoded.width() as usize);
                let copy_h = th.min(decoded.height() as usize);
                for row in 0..copy_h {
                    let src_off = row * (decoded.width() as usize) * 4;
                    let dst_off = (ty + row) * fb_stride + tx * 4;
                    rgba[dst_off..dst_off + copy_w * 4]
                        .copy_from_slice(&raw[src_off..src_off + copy_w * 4]);
                }
            }
            TileEncoding::ZlibBgra => {
                return Err("unexpected ZlibBgra tile when client negotiated RawBgra".to_owned());
            }
        }
    }

    let mut out = IoCursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut out,
        &rgba,
        ft.width,
        ft.height,
        ColorType::Rgba8,
        ImageFormat::Png,
    )
    .map_err(|e| format!("encode frame PNG: {e}"))?;

    Ok(DesktopFrameCapture {
        width: ft.width,
        height: ft.height,
        scale_x100: ft.scale_x100,
        png_bytes: out.into_inner(),
    })
}

async fn send_client_msg(
    stream: &mut Box<dyn ByteStream>,
    msg: DisplayClientMsg,
) -> Result<(), String> {
    write_client_msg(stream, &msg)
        .await
        .map_err(|e| format!("send input message: {e}"))
}

async fn dispatch_desktop_action(
    stream: &mut Box<dyn ByteStream>,
    action: &DesktopAction,
    extent_w: u32,
    extent_h: u32,
) -> Result<(), String> {
    match action {
        DesktopAction::Move { x, y } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
        }
        DesktopAction::Click { x, y } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_LEFT,
                    pressed: true,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_LEFT,
                    pressed: false,
                },
            )
            .await?;
        }
        DesktopAction::DoubleClick { x, y } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            for _ in 0..2 {
                send_client_msg(
                    stream,
                    DisplayClientMsg::PointerButton {
                        button: EVDEV_BTN_LEFT,
                        pressed: true,
                    },
                )
                .await?;
                send_client_msg(
                    stream,
                    DisplayClientMsg::PointerButton {
                        button: EVDEV_BTN_LEFT,
                        pressed: false,
                    },
                )
                .await?;
            }
        }
        DesktopAction::RightClick { x, y } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_RIGHT,
                    pressed: true,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_RIGHT,
                    pressed: false,
                },
            )
            .await?;
        }
        DesktopAction::Drag { x, y, to_x, to_y } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_LEFT,
                    pressed: true,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*to_x).min(extent_w),
                    y: (*to_y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::PointerButton {
                    button: EVDEV_BTN_LEFT,
                    pressed: false,
                },
            )
            .await?;
        }
        DesktopAction::Scroll {
            x,
            y,
            delta_x,
            delta_y,
        } => {
            send_client_msg(
                stream,
                DisplayClientMsg::PointerMove {
                    x: (*x).min(extent_w),
                    y: (*y).min(extent_h),
                    extent_w,
                    extent_h,
                },
            )
            .await?;
            if *delta_y != 0 {
                send_client_msg(
                    stream,
                    DisplayClientMsg::PointerScroll {
                        axis: ScrollAxis::Vertical,
                        delta_120: *delta_y,
                    },
                )
                .await?;
            }
            if *delta_x != 0 {
                send_client_msg(
                    stream,
                    DisplayClientMsg::PointerScroll {
                        axis: ScrollAxis::Horizontal,
                        delta_120: *delta_x,
                    },
                )
                .await?;
            }
        }
        DesktopAction::Type { text } => {
            for ch in text.chars().take(1024) {
                let Some((code, shift)) = ascii_char_to_evdev(ch) else {
                    continue;
                };
                if shift {
                    send_client_msg(
                        stream,
                        DisplayClientMsg::KeyEvent {
                            evdev_keycode: EVDEV_KEY_LEFTSHIFT,
                            pressed: true,
                        },
                    )
                    .await?;
                    send_client_msg(
                        stream,
                        DisplayClientMsg::Modifiers {
                            depressed: 1,
                            latched: 0,
                            locked: 0,
                            group: 0,
                        },
                    )
                    .await?;
                }
                send_client_msg(
                    stream,
                    DisplayClientMsg::KeyEvent {
                        evdev_keycode: code,
                        pressed: true,
                    },
                )
                .await?;
                send_client_msg(
                    stream,
                    DisplayClientMsg::KeyEvent {
                        evdev_keycode: code,
                        pressed: false,
                    },
                )
                .await?;
                if shift {
                    send_client_msg(
                        stream,
                        DisplayClientMsg::KeyEvent {
                            evdev_keycode: EVDEV_KEY_LEFTSHIFT,
                            pressed: false,
                        },
                    )
                    .await?;
                    send_client_msg(
                        stream,
                        DisplayClientMsg::Modifiers {
                            depressed: 0,
                            latched: 0,
                            locked: 0,
                            group: 0,
                        },
                    )
                    .await?;
                }
            }
        }
        DesktopAction::Key { key } => {
            let code = key_name_to_evdev(key)
                .ok_or_else(|| format!("unsupported desktop key name: {key}"))?;
            send_client_msg(
                stream,
                DisplayClientMsg::KeyEvent {
                    evdev_keycode: code,
                    pressed: true,
                },
            )
            .await?;
            send_client_msg(
                stream,
                DisplayClientMsg::KeyEvent {
                    evdev_keycode: code,
                    pressed: false,
                },
            )
            .await?;
        }
        DesktopAction::Hotkey { keys } => {
            if keys.is_empty() {
                return Err("hotkey requires at least one key".to_owned());
            }
            let mut codes = Vec::with_capacity(keys.len());
            let mut mod_mask = 0u32;
            for k in keys {
                let code = key_name_to_evdev(k)
                    .ok_or_else(|| format!("unsupported desktop key name: {k}"))?;
                mod_mask |= evdev_modifier_bit(code);
                codes.push(code);
            }
            for &code in &codes {
                send_client_msg(
                    stream,
                    DisplayClientMsg::KeyEvent {
                        evdev_keycode: code,
                        pressed: true,
                    },
                )
                .await?;
            }
            if mod_mask != 0 {
                send_client_msg(
                    stream,
                    DisplayClientMsg::Modifiers {
                        depressed: mod_mask,
                        latched: 0,
                        locked: 0,
                        group: 0,
                    },
                )
                .await?;
            }
            for &code in codes.iter().rev() {
                send_client_msg(
                    stream,
                    DisplayClientMsg::KeyEvent {
                        evdev_keycode: code,
                        pressed: false,
                    },
                )
                .await?;
            }
            if mod_mask != 0 {
                send_client_msg(
                    stream,
                    DisplayClientMsg::Modifiers {
                        depressed: 0,
                        latched: 0,
                        locked: 0,
                        group: 0,
                    },
                )
                .await?;
            }
        }
        DesktopAction::Wait { .. } => {}
    }
    Ok(())
}

fn evdev_modifier_bit(evdev: u32) -> u32 {
    match evdev {
        EVDEV_KEY_LEFTSHIFT | 54 => 1 << 0,
        EVDEV_KEY_LEFTCTRL | 97 => 1 << 2,
        EVDEV_KEY_LEFTALT | 100 => 1 << 3,
        EVDEV_KEY_LEFTMETA | 126 => 1 << 6,
        _ => 0,
    }
}

/// Maps common key names (case-insensitive) to Linux evdev keycodes.
pub fn key_name_to_evdev(name: &str) -> Option<u32> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.len() == 1
        && let Some(ch) = lower.chars().next()
        && let Some((code, _)) = ascii_char_to_evdev(ch)
    {
        return Some(code);
    }
    let code = match lower.as_str() {
        "escape" | "esc" => 1,
        "backspace" | "bksp" => 14,
        "tab" => 15,
        "return" | "enter" => 28,
        "ctrl" | "control" | "leftctrl" => EVDEV_KEY_LEFTCTRL,
        "shift" | "leftshift" => EVDEV_KEY_LEFTSHIFT,
        "alt" | "option" | "leftalt" => EVDEV_KEY_LEFTALT,
        "meta" | "super" | "cmd" | "command" | "win" => EVDEV_KEY_LEFTMETA,
        "space" => 57,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "home" => 102,
        "up" | "arrowup" => 103,
        "pageup" | "pgup" => 104,
        "left" | "arrowleft" => 105,
        "right" | "arrowright" => 106,
        "end" => 107,
        "down" | "arrowdown" => 108,
        "pagedown" | "pgdn" => 109,
        "delete" | "del" => 111,
        _ => return None,
    };
    Some(code)
}

/// Maps printable US-ANSI ASCII characters + newline/tab to `(evdev_keycode, shift)`.
pub fn ascii_char_to_evdev(ch: char) -> Option<(u32, bool)> {
    let pair = match ch {
        'a'..='z' => {
            let codes = [
                30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22,
                47, 17, 45, 21, 44,
            ];
            (codes[(ch as usize) - ('a' as usize)], false)
        }
        'A'..='Z' => {
            let (code, _) = ascii_char_to_evdev(ch.to_ascii_lowercase())?;
            (code, true)
        }
        '1' => (2, false),
        '2' => (3, false),
        '3' => (4, false),
        '4' => (5, false),
        '5' => (6, false),
        '6' => (7, false),
        '7' => (8, false),
        '8' => (9, false),
        '9' => (10, false),
        '0' => (11, false),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        '\\' => (43, false),
        '|' => (43, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        ' ' => (57, false),
        '\n' | '\r' => (28, false),
        '\t' => (15, false),
        _ => return None,
    };
    Some(pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::driver::MemDriver;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vesper_guest_proto::{
        ExecExit, FRAME_EXEC_EXIT, FRAME_REQ, FRAME_STDOUT, Frame, OP_EXEC_START, OP_START_DESKTOP,
        OP_STOP_DESKTOP, OP_SYNC_AND_DROP_CACHES, PORT_RPC, Request, StartDesktopResp, read_frame,
        write_frame, write_response,
    };

    fn setup_mem_manager(tmp: &Path) -> (DesktopVmManager, Arc<AtomicUsize>) {
        let kernel = tmp.join("vmlinux");
        let rootfs = tmp.join("desktop-base.erofs");
        fs::write(&kernel, b"fake-kernel").unwrap();
        fs::write(&rootfs, b"fake-desktop-erofs").unwrap();

        let desktop_starts = Arc::new(AtomicUsize::new(0));
        let starts_clone = Arc::clone(&desktop_starts);
        let driver = Arc::new(MemDriver::new());
        driver.listen(
            PORT_RPC,
            Arc::new(move |mut stream| {
                let starts_clone = Arc::clone(&starts_clone);
                tokio::spawn(async move {
                    let f = read_frame(&mut stream).await.unwrap();
                    assert_eq!(f.frame_type, FRAME_REQ);
                    let req: Request = serde_json::from_slice(&f.data).unwrap();
                    match req.op.as_str() {
                        OP_START_DESKTOP => {
                            starts_clone.fetch_add(1, Ordering::SeqCst);
                            let resp = StartDesktopResp {
                                wayland_display: "wayland-0".into(),
                                width: 1280,
                                height: 800,
                                scale_x100: 200,
                                port: PORT_DISPLAY,
                            };
                            write_response(&mut stream, f.id, Some(&resp))
                                .await
                                .unwrap();
                        }
                        OP_STOP_DESKTOP | OP_SYNC_AND_DROP_CACHES => {
                            write_response::<_, ()>(&mut stream, f.id, None)
                                .await
                                .unwrap();
                        }
                        OP_EXEC_START => {
                            let exec_req: ExecReq =
                                serde_json::from_str(req.v.unwrap().get()).unwrap();
                            write_response::<_, ()>(&mut stream, f.id, None)
                                .await
                                .unwrap();
                            let reply = if exec_req.tty {
                                b"pty-ready\n".to_vec()
                            } else {
                                b"overlay-synced\n".to_vec()
                            };
                            write_frame(
                                &mut stream,
                                &Frame {
                                    frame_type: FRAME_STDOUT,
                                    id: f.id,
                                    data: reply.into(),
                                },
                            )
                            .await
                            .unwrap();
                            let exit = serde_json::to_vec(&ExecExit {
                                code: 0,
                                error: String::new(),
                                oom_killed: false,
                            })
                            .unwrap();
                            write_frame(
                                &mut stream,
                                &Frame {
                                    frame_type: FRAME_EXEC_EXIT,
                                    id: f.id,
                                    data: exit.into(),
                                },
                            )
                            .await
                            .unwrap();
                        }
                        other => panic!("unexpected RPC op {other}"),
                    }
                });
            }),
        );
        driver.listen(
            PORT_DISPLAY,
            Arc::new(|mut stream| {
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 4];
                    let _ = stream.read_exact(&mut buf).await;
                    let _ = stream.write_all(&buf).await;
                });
            }),
        );

        let mgr = DesktopVmManager::new(DesktopVmManagerConfig {
            driver,
            state_dir: tmp.join("state"),
            kernel_path: kernel,
            desktop_rootfs_path: rootfs,
            runtime: None,
            default_overlay_bytes: 0,
        });
        (mgr, desktop_starts)
    }

    #[tokio::test]
    async fn desktop_lifecycle_control_mode_snapshots_and_stream() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, desktop_starts) = setup_mem_manager(tmp.path());

        // Rejects macOS / Windows cleanly until PR 4 / PR 5 while keeping enum OS-agnostic.
        assert!(
            mgr.create_desktop(CreateDesktopSpec {
                os: DesktopOs::MacOS,
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            mgr.create_desktop(CreateDesktopSpec {
                os: DesktopOs::Windows,
                ..Default::default()
            })
            .await
            .is_err()
        );

        // Create and auto-start a Linux desktop VM (Solo-First default: You).
        let attached_auth_id = uuid::Uuid::new_v4();
        let vm = mgr
            .create_desktop(CreateDesktopSpec {
                name: "ubuntu-dev-gui".into(),
                os: DesktopOs::Linux,
                auth_profile_ids: vec![attached_auth_id],
                mirror_host_auth: true,
                auto_start: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(vm.state, DesktopVmState::Running);
        assert_eq!(vm.control_mode, DesktopControlMode::You);
        assert_eq!(vm.transport, DesktopTransportKind::Vsock);
        assert_eq!(vm.auth_profile_ids, vec![attached_auth_id]);
        assert!(vm.mirror_host_auth);

        // Dial PORT_DISPLAY through the OS-agnostic ByteStream seam.
        let mut stream = mgr.open_display_stream(&vm.id).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        stream.write_all(b"ping").await.unwrap();
        let mut echoed = [0u8; 4];
        stream.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"ping");

        // Switch control mode: You -> Watch -> CoPilot -> You.
        let watched = mgr
            .set_control_mode(&vm.id, DesktopControlMode::Watch)
            .await
            .unwrap();
        assert_eq!(watched.control_mode, DesktopControlMode::Watch);

        // Create and restore APFS snapshot.
        let snap = mgr
            .create_snapshot(&vm.id, "clean-boot".into())
            .await
            .unwrap();
        assert_eq!(snap.name, "clean-boot");
        let restored = mgr.restore_snapshot(&vm.id, &snap.id).await.unwrap();
        assert_eq!(restored.state, DesktopVmState::Running);

        // Stop and delete cleanly.
        assert_eq!(desktop_starts.load(Ordering::SeqCst), 2); // initial boot + post-restore boot
        let stopped = mgr.stop_desktop(&vm.id).await.unwrap();
        assert_eq!(stopped.state, DesktopVmState::Stopped);
        assert!(!stopped.desktop_active);
        mgr.delete_desktop(&vm.id).await.unwrap();
        assert!(mgr.list_desktops().await.is_empty());
    }

    #[tokio::test]
    async fn terminal_mode_keeps_desktop_lazy_opens_pty_and_syncs_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, desktop_starts) = setup_mem_manager(tmp.path());

        // Boot a Terminal-first unified workspace VM: zero OP_START_DESKTOP calls.
        let vm = mgr
            .create_desktop(CreateDesktopSpec {
                name: "nix-dev-box".into(),
                os: DesktopOs::Linux,
                default_mode: DesktopMode::Terminal,
                auto_start: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(vm.state, DesktopVmState::Running);
        assert_eq!(vm.default_mode, DesktopMode::Terminal);
        assert!(!vm.desktop_active);
        assert_eq!(desktop_starts.load(Ordering::SeqCst), 0);

        // Open interactive vsock PTY directly without starting Wayland.
        let mut pty = mgr.open_pty(&vm.id, 120, 36).await.unwrap();
        use tokio::io::AsyncReadExt;
        let mut out = vec![0u8; 32];
        let n = pty.read(&mut out).await.unwrap();
        assert_eq!(&out[..n], b"pty-ready\n");
        let _ = pty.close().await;
        assert_eq!(desktop_starts.load(Ordering::SeqCst), 0);

        // Apply Nix / dotfiles / repo overlay script.
        let sync = mgr
            .sync_dev_overlay(
                &vm.id,
                DesktopDevOverlayReq {
                    nix_packages: vec!["ripgrep".into(), "neovim".into()],
                    custom_zshrc: "export EDITOR=nvim\n".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(sync.exit_code, 0);
        assert_eq!(sync.output, "overlay-synced\n");
        let updated = mgr.get_desktop(&vm.id).await.unwrap();
        assert_eq!(updated.nix_packages, vec!["ripgrep", "neovim"]);

        // Switching to Desktop mode lazily invokes OP_START_DESKTOP once and dials PORT_DISPLAY.
        let mut stream = mgr.open_display_stream(&vm.id).await.unwrap();
        use tokio::io::AsyncWriteExt;
        stream.write_all(b"lazy").await.unwrap();
        let mut echoed = [0u8; 4];
        stream.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, b"lazy");
        assert_eq!(desktop_starts.load(Ordering::SeqCst), 1);
        assert!(mgr.get_desktop(&vm.id).await.unwrap().desktop_active);

        mgr.stop_all().await;
        assert_eq!(
            mgr.get_desktop(&vm.id).await.unwrap().state,
            DesktopVmState::Stopped
        );
    }

    #[tokio::test]
    async fn open_branch_validates_inputs_and_executes_in_running_vm() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _starts) = setup_mem_manager(tmp.path());

        let vm = mgr
            .create_desktop(CreateDesktopSpec {
                name: "branch-box".into(),
                os: DesktopOs::Linux,
                default_mode: DesktopMode::Terminal,
                auto_start: true,
                ..Default::default()
            })
            .await
            .unwrap();

        assert!(
            mgr.open_branch(
                &vm.id,
                DesktopOpenBranchReq {
                    repo_url: String::new(),
                    branch: "main".into(),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert!(
            mgr.open_branch(
                &vm.id,
                DesktopOpenBranchReq {
                    repo_url: "https://github.com/liamphmurphy/vesper.git".into(),
                    branch: "../bad".into(),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );
        assert!(
            mgr.open_branch(
                &vm.id,
                DesktopOpenBranchReq {
                    repo_url: "https://github.com/liamphmurphy/vesper.git".into(),
                    branch: "feat/test".into(),
                    directory: "../escape".into(),
                    ..Default::default()
                }
            )
            .await
            .is_err()
        );

        let res = mgr
            .open_branch(
                &vm.id,
                DesktopOpenBranchReq {
                    repo_url: "https://github.com/liamphmurphy/vesper.git".into(),
                    branch: "feat/test".into(),
                    pr_number: 42,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.exit_code, 0);

        let script = build_open_branch_script(&DesktopOpenBranchReq {
            repo_url: "https://github.com/liamphmurphy/vesper.git".into(),
            branch: "feat/test".into(),
            pr_number: 42,
            ..Default::default()
        })
        .unwrap();
        assert!(script.contains("/workspace/vesper"));
        assert!(script.contains("refs/pull/42/head"));
        assert!(script.contains("tmux new-window -t main"));
        assert!(!script.contains("nvim"));
    }

    #[test]
    fn capabilities_pick_up_desktop_rootfs_built_after_manager_init() {
        let tmp = tempfile::tempdir().unwrap();
        let kernel = tmp.path().join("vmlinux");
        let rootfs = tmp.path().join("desktop-base.erofs");
        fs::write(&kernel, b"fake-kernel").unwrap();

        let mgr = DesktopVmManager::new(DesktopVmManagerConfig {
            driver: Arc::new(MemDriver::new()),
            state_dir: tmp.path().join("state"),
            kernel_path: kernel,
            desktop_rootfs_path: rootfs.clone(),
            runtime: None,
            default_overlay_bytes: 0,
        });
        assert!(!mgr.capabilities().has_desktop_image);

        fs::write(&rootfs, b"fake-erofs").unwrap();
        assert!(mgr.capabilities().has_desktop_image);
    }

    #[tokio::test]
    async fn create_desktop_honors_custom_overlay_bytes_and_clamps_to_hard_max() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _) = setup_mem_manager(tmp.path());

        let info = mgr
            .create_desktop(CreateDesktopSpec {
                name: "game-dev".into(),
                overlay_bytes: 24 << 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(info.overlay_bytes, 24 << 30);
        let overlay = tmp
            .path()
            .join("state")
            .join("desktops")
            .join(&info.id)
            .join("overlay.ext4");
        assert_eq!(fs::metadata(&overlay).unwrap().len(), 24 << 30);

        // Over-limit request is clamped to server hard max (64 GiB).
        let clamped = mgr
            .create_desktop(CreateDesktopSpec {
                name: "huge".into(),
                overlay_bytes: 128 << 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(clamped.overlay_bytes, 64 << 30);
    }
}
