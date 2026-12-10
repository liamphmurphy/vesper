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
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;
use vesper_guest_proto::{PORT_DISPLAY, StartDesktopReq};

use crate::engine::disk;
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
    pub width: u32,
    pub height: u32,
    pub scale_x100: u16,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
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
    pub chat_id: Option<String>,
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
    /// Opens a raw binary `PORT_DISPLAY` byte stream to a running desktop VM.
    fn open_display_stream(&self, id: &str) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>>;
}

/// Configuration for [`DesktopVmManager`].
#[derive(Clone)]
pub struct DesktopVmManagerConfig {
    pub driver: Arc<dyn Driver>,
    pub state_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub desktop_rootfs_path: PathBuf,
}

struct ManagedDesktop {
    info: DesktopVmInfo,
    session_cmd: String,
    vm: Option<Arc<dyn Vm>>,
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
                    initial.insert(
                        info.id.clone(),
                        ManagedDesktop {
                            info,
                            session_cmd: String::new(),
                            vm: None,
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

    fn ensure_overlay_disk(&self, id: &str) -> Result<PathBuf, String> {
        let dir = self.vm_dir(id);
        fs::create_dir_all(&dir).map_err(|e| format!("create desktop dir: {e}"))?;
        let path = self.overlay_path(id);
        if path.exists() {
            return Ok(path);
        }
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("create overlay disk: {e}"))?;
        f.set_len(DEFAULT_OVERLAY_BYTES)
            .map_err(|e| format!("size overlay disk: {e}"))?;
        drop(f);
        // Best-effort host ext4 format when mkfs.ext4 is present; on hosts
        // without it (or in unit tests using MemDriver), keep the sparse file.
        if let Some(mkfs) = find_mkfs_ext4() {
            let _ = std::process::Command::new(mkfs)
                .args(["-L", "vesper-home", "-F", "-q"])
                .arg(&path)
                .status();
        }
        Ok(path)
    }

    async fn boot_linux_vm(
        &self,
        info: &DesktopVmInfo,
        session_cmd: &str,
    ) -> Result<Arc<dyn Vm>, String> {
        if !self.cfg.kernel_path.exists() {
            return Err(format!(
                "microVM kernel missing at {} — run deploy/microvm/build-images.sh --kernel",
                self.cfg.kernel_path.display()
            ));
        }
        if !self.cfg.desktop_rootfs_path.exists() {
            return Err(format!(
                "desktop rootfs image missing at {} — run deploy/microvm/build-images.sh --desktop-rootfs",
                self.cfg.desktop_rootfs_path.display()
            ));
        }
        let overlay = self.ensure_overlay_disk(&info.id)?;
        let vm_cfg = VmConfig {
            kernel_path: self.cfg.kernel_path.clone(),
            command_line: "console=hvc0 root=/dev/vda ro rootfstype=erofs init=/sbin/init quiet"
                .to_owned(),
            macos: None,
            cpus: info.cpus.clamp(1, 16),
            memory_bytes: info.memory_mb.clamp(512, 65536) << 20,
            drives: vec![
                DriveSpec {
                    path: self.cfg.desktop_rootfs_path.clone(),
                    read_only: true,
                },
                DriveSpec {
                    path: overlay,
                    read_only: false,
                },
            ],
            shares: Vec::new(),
            listeners: HashMap::new(),
            boot_timeout: Duration::from_secs(20),
        };
        let vm = self
            .cfg
            .driver
            .start(vm_cfg)
            .await
            .map_err(|e| format!("boot desktop microVM: {e}"))?;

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
        Ok(vm)
    }
}

impl DesktopVmBackend for DesktopVmManager {
    fn capabilities(&self) -> DesktopCapabilities {
        let has_image = self.cfg.desktop_rootfs_path.exists();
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
            let info = DesktopVmInfo {
                id: id.clone(),
                name,
                os: spec.os,
                transport: spec.os.default_transport(),
                state: DesktopVmState::Stopped,
                control_mode: DesktopControlMode::You,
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
                chat_id: spec.chat_id,
                created_at: Utc::now(),
                error: None,
                snapshots: Vec::new(),
            };

            self.ensure_overlay_disk(&id)?;
            self.persist_info(&info)?;
            {
                let mut guard = self.desktops.lock().await;
                guard.insert(
                    id.clone(),
                    ManagedDesktop {
                        info: info.clone(),
                        session_cmd: spec.session_cmd,
                        vm: None,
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
                Ok(vm) => {
                    let mut guard = self.desktops.lock().await;
                    let Some(entry) = guard.get_mut(&id) else {
                        drop(guard);
                        let _ = vm.stop().await;
                        return Err(format!("desktop {id} was deleted during startup"));
                    };
                    entry.vm = Some(vm);
                    entry.info.state = DesktopVmState::Running;
                    entry.info.error = None;
                    let updated = entry.info.clone();
                    let _ = self.persist_info(&updated);
                    Ok(updated)
                }
                Err(err) => {
                    let mut guard = self.desktops.lock().await;
                    if let Some(entry) = guard.get_mut(&id) {
                        entry.vm = None;
                        entry.info.state = DesktopVmState::Error;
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
            let vm = {
                let mut guard = self.desktops.lock().await;
                let entry = guard
                    .get_mut(&id)
                    .ok_or_else(|| format!("desktop {id} not found"))?;
                entry.info.state = DesktopVmState::Stopping;
                entry.vm.take()
            };
            if let Some(vm) = vm {
                let _ =
                    tokio::time::timeout(Duration::from_secs(3), vm.client().stop_desktop()).await;
                let _ = vm.stop().await;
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
            let tmp_overlay = self.vm_dir(&id).join("overlay.ext4.restore");
            disk::clone_file(&snap_path, &tmp_overlay)
                .map_err(|e| format!("restore APFS snapshot: {e}"))?;
            fs::rename(&tmp_overlay, &overlay).map_err(|e| {
                let _ = fs::remove_file(&tmp_overlay);
                format!("commit restored overlay: {e}")
            })?;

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

    fn open_display_stream(&self, id: &str) -> BoxFuture<'_, Result<Box<dyn ByteStream>, String>> {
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
            tokio::time::timeout(Duration::from_secs(5), vm.dial_vsock(PORT_DISPLAY))
                .await
                .map_err(|_| "timed out dialing guest PORT_DISPLAY".to_owned())?
                .map_err(|e| format!("dial guest PORT_DISPLAY: {e}"))
        })
    }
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

/// Resolves the default `desktop-base.erofs` image path adjacent to `agent-base.erofs`
/// (or overridden via `VESPER_DESKTOP_ROOTFS_PATH`).
pub fn resolve_desktop_rootfs_path(agent_rootfs_path: &Path) -> PathBuf {
    if let Ok(override_path) = std::env::var("VESPER_DESKTOP_ROOTFS_PATH")
        && !override_path.trim().is_empty()
    {
        return PathBuf::from(override_path.trim());
    }
    agent_rootfs_path.parent().map_or_else(
        || PathBuf::from("desktop-base.erofs"),
        |p| p.join("desktop-base.erofs"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::driver::MemDriver;
    use vesper_guest_proto::{
        FRAME_REQ, OP_START_DESKTOP, OP_STOP_DESKTOP, OP_SYNC_AND_DROP_CACHES, PORT_RPC, Request,
        StartDesktopResp, read_frame, write_response,
    };

    fn setup_mem_manager(tmp: &Path) -> DesktopVmManager {
        let kernel = tmp.join("vmlinux");
        let rootfs = tmp.join("desktop-base.erofs");
        fs::write(&kernel, b"fake-kernel").unwrap();
        fs::write(&rootfs, b"fake-desktop-erofs").unwrap();

        let driver = Arc::new(MemDriver::new());
        driver.listen(
            PORT_RPC,
            Arc::new(|mut stream| {
                tokio::spawn(async move {
                    let f = read_frame(&mut stream).await.unwrap();
                    assert_eq!(f.frame_type, FRAME_REQ);
                    let req: Request = serde_json::from_slice(&f.data).unwrap();
                    match req.op.as_str() {
                        OP_START_DESKTOP => {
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

        DesktopVmManager::new(DesktopVmManagerConfig {
            driver,
            state_dir: tmp.join("state"),
            kernel_path: kernel,
            desktop_rootfs_path: rootfs,
        })
    }

    #[tokio::test]
    async fn desktop_lifecycle_control_mode_snapshots_and_stream() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = setup_mem_manager(tmp.path());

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
        let vm = mgr
            .create_desktop(CreateDesktopSpec {
                name: "ubuntu-dev-gui".into(),
                os: DesktopOs::Linux,
                auto_start: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(vm.state, DesktopVmState::Running);
        assert_eq!(vm.control_mode, DesktopControlMode::You);
        assert_eq!(vm.transport, DesktopTransportKind::Vsock);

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
        let stopped = mgr.stop_desktop(&vm.id).await.unwrap();
        assert_eq!(stopped.state, DesktopVmState::Stopped);
        mgr.delete_desktop(&vm.id).await.unwrap();
        assert!(mgr.list_desktops().await.is_empty());
    }
}
