//! Portable model and rules for interactive (console) virtual machines.
//!
//! Interactive VMs are full UEFI guests installed from an ISO and driven by a
//! person through a native display console, as opposed to the headless coding
//! microVMs the runner boots from a Vesper kernel. The macOS shell
//! (`macos/Sources/Vesper/Native/VirtualMachines/`) owns the
//! `Virtualization.framework` objects and the AppKit console; everything here
//! is a pure transform it calls at coarse points (create, edit, load, save,
//! window resize, snapshot), never per keystroke or per mouse move.
//!
//! Prefix: `Iv*` (interactive VM).

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Current on-disk schema of `config.json` inside a VM bundle.
pub const IV_CONFIG_SCHEMA_VERSION: u32 = 1;

/// Directory suffix of a VM bundle inside the library root.
const BUNDLE_SUFFIX: &str = ".vesper-vm";

const MIN_MEMORY_MIB: u64 = 1024;
const MIN_DISK_GIB: u32 = 8;
const MAX_DISK_GIB: u32 = 4096;
const MAX_NAME_CHARS: usize = 64;
/// Memory left for macOS and the app when sizing defaults.
const HOST_MEMORY_RESERVE_MIB: u64 = 4096;

/// Display clamps. Width snaps to a multiple of 8 and height to a multiple of
/// 2 so virtio-gpu scanouts keep an aligned stride.
const MIN_DISPLAY_WIDTH: u32 = 640;
const MIN_DISPLAY_HEIGHT: u32 = 480;
const MAX_DISPLAY_WIDTH: u32 = 6016;
const MAX_DISPLAY_HEIGHT: u32 = 3384;
/// Reported pixel density for each scaling mode (VZ uses it for guest DPI hints).
const RETINA_PPI: u32 = 220;
const STANDARD_PPI: u32 = 110;

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

/// Guest operating system family. Drives defaults and hints, not the boot
/// path: every interactive VM boots through UEFI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum IvGuestOs {
    #[default]
    Linux,
    Windows,
    Other,
}

/// How the console maps the window to guest pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum IvDisplayScaling {
    /// One guest pixel per backing (Retina) pixel: sharp, and the guest should
    /// apply its own 2x UI scale.
    #[default]
    Retina,
    /// One guest pixel per point: larger UI with no guest scaling, softer text.
    Standard,
}

/// CPU architecture an installer image appears to target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum IvIsoArch {
    Arm64,
    X86_64,
    #[default]
    Unknown,
}

/// Keyboard shortcut that releases a captured cursor and keyboard back to macOS.
///
/// With no `key_code`, pressing exactly the listed modifiers together releases
/// (the default is Control + Option). With a `key_code` (a macOS virtual key
/// code), the modifiers must be held while that key goes down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct IvReleaseShortcut {
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub option: bool,
    #[serde(default)]
    pub command: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub key_code: Option<u16>,
    /// Display label of `key_code` as the shell saw it (for example "G").
    #[serde(default)]
    pub key_label: Option<String>,
}

impl Default for IvReleaseShortcut {
    fn default() -> Self {
        Self {
            control: true,
            option: true,
            command: false,
            shift: false,
            key_code: None,
            key_label: None,
        }
    }
}

/// A host directory shared into the guest over virtiofs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct IvSharedFolder {
    /// Name the guest sees inside the share (`mount -t virtiofs vesper /mnt`
    /// then `/mnt/<name>`).
    pub name: String,
    pub host_path: String,
    #[serde(default)]
    pub read_only: bool,
}

/// Forward `127.0.0.1:<host_port>` on the Mac to `<guest_ip>:<guest_port>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct IvPortForward {
    pub host_port: u16,
    pub guest_port: u16,
}

/// A saved point the VM can be rolled back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct IvSnapshot {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
    /// Whether the snapshot also holds the running machine's memory and device
    /// state (taken while running); otherwise it restores to a cold boot.
    #[serde(default)]
    pub live: bool,
}

/// Persisted definition of one interactive VM (`<bundle>/config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct IvMachineConfig {
    #[serde(default = "schema_version_default")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub guest_os: IvGuestOs,
    pub cpu_count: u32,
    pub memory_mib: u64,
    pub disk_gib: u32,
    /// ISO (or raw installer image) attached as a USB mass-storage device.
    #[serde(default)]
    pub installer_path: Option<String>,
    /// Whether the installer is attached on the next boot. Ejecting keeps the
    /// path so it can be re-inserted.
    #[serde(default)]
    pub installer_attached: bool,
    #[serde(default = "default_true")]
    pub network_enabled: bool,
    pub mac_address: String,
    #[serde(default = "default_true")]
    pub clipboard_sharing: bool,
    #[serde(default = "default_true")]
    pub audio_output: bool,
    #[serde(default)]
    pub microphone_input: bool,
    #[serde(default)]
    pub display_scaling: IvDisplayScaling,
    /// Resize the guest display to follow the console window.
    #[serde(default = "default_true")]
    pub auto_resize_display: bool,
    /// Boot-time (and fixed, when `auto_resize_display` is off) guest size.
    #[serde(default = "default_display_width")]
    pub display_width: u32,
    #[serde(default = "default_display_height")]
    pub display_height: u32,
    /// Clicking into the console captures the cursor and keyboard.
    #[serde(default = "default_true")]
    pub capture_on_click: bool,
    /// While captured, system shortcuts (⌘Tab, ⌘Space, ⌃→ …) go to the guest.
    #[serde(default = "default_true")]
    pub capture_system_keys: bool,
    #[serde(default)]
    pub release_shortcut: IvReleaseShortcut,
    #[serde(default)]
    pub shared_folders: Vec<IvSharedFolder>,
    #[serde(default)]
    pub port_forwards: Vec<IvPortForward>,
    #[serde(default)]
    pub snapshots: Vec<IvSnapshot>,
    #[serde(default)]
    pub created_at_ms: i64,
}

fn schema_version_default() -> u32 {
    IV_CONFIG_SCHEMA_VERSION
}
fn default_true() -> bool {
    true
}
fn default_display_width() -> u32 {
    1920
}
fn default_display_height() -> u32 {
    1200
}

/// Host and `Virtualization.framework` limits the shell reads at runtime
/// (`VZVirtualMachineConfiguration.minimumAllowedCPUCount` and friends,
/// `ProcessInfo.activeProcessorCount`, `physicalMemory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IvHostLimits {
    pub host_cpu_count: u32,
    pub host_memory_mib: u64,
    pub min_cpu_count: u32,
    pub max_cpu_count: u32,
    pub min_memory_mib: u64,
    pub max_memory_mib: u64,
}

/// Inputs for a brand-new VM. The shell supplies identity and randomness so
/// this stays a deterministic transform.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IvNewMachineRequest {
    pub id: String,
    pub name: String,
    pub guest_os: IvGuestOs,
    pub installer_path: Option<String>,
    /// At least 6 random bytes for the locally administered MAC address.
    pub mac_seed: Vec<u8>,
    pub created_at_ms: i64,
}

/// One problem found by [`iv_validate_config`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IvIssue {
    /// Config field the issue belongs to (for inline placement in a form).
    pub field: String,
    pub message: String,
    /// Blocking issues must be fixed before saving or starting; the rest are
    /// warnings.
    pub blocking: bool,
}

/// File layout of one VM bundle.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IvBundlePaths {
    pub bundle_dir: String,
    pub config: String,
    pub disk: String,
    pub efi_variables: String,
    pub machine_identifier: String,
    pub snapshots_dir: String,
}

/// File layout of one snapshot inside a bundle.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IvSnapshotPaths {
    pub dir: String,
    pub disk: String,
    pub efi_variables: String,
    /// `VZVirtualMachine.saveMachineStateTo(url:)` output (live snapshots only).
    pub machine_state: String,
}

/// Guest display size for the current console geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct IvDisplaySize {
    pub width_px: u32,
    pub height_px: u32,
    pub pixels_per_inch: u32,
}

/// What an installer image's file name suggests.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IvInstallerInfo {
    pub guest_os: IvGuestOs,
    pub arch: IvIsoArch,
    /// Friendly VM name, for example "Ubuntu 24.04".
    pub suggested_name: String,
    pub warnings: Vec<String>,
}

/// Config decode failure surfaced to Swift.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum IvConfigError {
    Invalid { reason: String },
}

impl fmt::Display for IvConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { reason } => write!(f, "invalid VM config: {reason}"),
        }
    }
}

impl std::error::Error for IvConfigError {}

// ---------------------------------------------------------------------------
// Creation, normalization and validation
// ---------------------------------------------------------------------------

/// Builds a new VM definition with sizes picked for the guest and host.
#[uniffi::export]
pub fn iv_new_machine_config(req: IvNewMachineRequest, limits: IvHostLimits) -> IvMachineConfig {
    let usable_mem = limits
        .host_memory_mib
        .saturating_sub(HOST_MEMORY_RESERVE_MIB)
        .max(MIN_MEMORY_MIB);
    let half_cpus = (limits.host_cpu_count / 2).max(1);
    let (cpus, mem, disk) = match req.guest_os {
        IvGuestOs::Linux => (half_cpus.min(4), usable_mem.min(4096), 64),
        IvGuestOs::Windows => (half_cpus.min(4), usable_mem.min(8192), 80),
        IvGuestOs::Other => (half_cpus.min(2), usable_mem.min(2048), 32),
    };
    let installer_path = req
        .installer_path
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    let name = if req.name.trim().is_empty() {
        installer_path
            .as_deref()
            .map(|p| iv_inspect_installer(p.to_string()).suggested_name)
            .unwrap_or_else(|| "Virtual Machine".to_string())
    } else {
        req.name.trim().to_string()
    };
    let cfg = IvMachineConfig {
        schema_version: IV_CONFIG_SCHEMA_VERSION,
        id: req.id,
        name,
        guest_os: req.guest_os,
        cpu_count: cpus,
        memory_mib: mem,
        disk_gib: disk,
        installer_attached: installer_path.is_some(),
        installer_path,
        network_enabled: true,
        mac_address: iv_mac_address_from_seed(req.mac_seed),
        clipboard_sharing: true,
        audio_output: true,
        microphone_input: false,
        display_scaling: IvDisplayScaling::Retina,
        auto_resize_display: true,
        display_width: default_display_width(),
        display_height: default_display_height(),
        capture_on_click: true,
        capture_system_keys: true,
        release_shortcut: IvReleaseShortcut::default(),
        shared_folders: Vec::new(),
        port_forwards: Vec::new(),
        snapshots: Vec::new(),
        created_at_ms: req.created_at_ms,
    };
    iv_normalize_config(cfg, limits)
}

/// Clamps sizes into the host's limits and tidies lists, without judging
/// whether the result is sensible (that's [`iv_validate_config`]).
#[uniffi::export]
pub fn iv_normalize_config(mut cfg: IvMachineConfig, limits: IvHostLimits) -> IvMachineConfig {
    cfg.schema_version = IV_CONFIG_SCHEMA_VERSION;
    cfg.name = cfg.name.trim().chars().take(MAX_NAME_CHARS).collect();
    let (min_cpu, max_cpu) = cpu_bounds(limits);
    cfg.cpu_count = cfg.cpu_count.clamp(min_cpu, max_cpu);
    let (min_mem, max_mem) = memory_bounds(limits);
    cfg.memory_mib = cfg.memory_mib.clamp(min_mem, max_mem);
    cfg.disk_gib = cfg.disk_gib.clamp(MIN_DISK_GIB, MAX_DISK_GIB);
    cfg.display_width = align_down(
        cfg.display_width
            .clamp(MIN_DISPLAY_WIDTH, MAX_DISPLAY_WIDTH),
        8,
    );
    cfg.display_height = align_down(
        cfg.display_height
            .clamp(MIN_DISPLAY_HEIGHT, MAX_DISPLAY_HEIGHT),
        2,
    );
    cfg.installer_path = cfg
        .installer_path
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    if cfg.installer_path.is_none() {
        cfg.installer_attached = false;
    }
    if let Some(mac) = normalize_mac(&cfg.mac_address) {
        cfg.mac_address = mac;
    }
    let mut seen_names = HashSet::new();
    cfg.shared_folders = cfg
        .shared_folders
        .into_iter()
        .filter_map(|mut f| {
            f.host_path = f.host_path.trim().to_string();
            if f.host_path.is_empty() {
                return None;
            }
            let base = if f.name.trim().is_empty() {
                last_path_component(&f.host_path)
            } else {
                f.name.trim().to_string()
            };
            let base = sanitize_share_name(&base);
            let mut name = base.clone();
            let mut n = 2;
            while !seen_names.insert(name.clone()) {
                name = format!("{base}-{n}");
                n += 1;
            }
            f.name = name;
            Some(f)
        })
        .collect();
    let mut seen_ports = HashSet::new();
    cfg.port_forwards
        .retain(|p| p.host_port != 0 && p.guest_port != 0 && seen_ports.insert(p.host_port));
    cfg.snapshots.sort_by_key(|s| s.created_at_ms);
    cfg
}

/// Checks a config before it is saved or booted. `existing_disk_gib` is the
/// current disk size of an already-created VM (disks only grow).
#[uniffi::export]
pub fn iv_validate_config(
    cfg: IvMachineConfig,
    limits: IvHostLimits,
    existing_disk_gib: Option<u32>,
) -> Vec<IvIssue> {
    let mut issues = Vec::new();
    let mut push = |field: &str, message: String, blocking: bool| {
        issues.push(IvIssue {
            field: field.to_string(),
            message,
            blocking,
        });
    };

    let name = cfg.name.trim();
    if name.is_empty() {
        push("name", "Give the VM a name.".into(), true);
    } else if name.chars().count() > MAX_NAME_CHARS {
        push(
            "name",
            format!("Keep the name under {MAX_NAME_CHARS} characters."),
            true,
        );
    }

    let (min_cpu, max_cpu) = cpu_bounds(limits);
    if cfg.cpu_count < min_cpu || cfg.cpu_count > max_cpu {
        push(
            "cpu_count",
            format!("Choose between {min_cpu} and {max_cpu} CPU cores."),
            true,
        );
    } else if cfg.cpu_count >= limits.host_cpu_count && limits.host_cpu_count > 1 {
        push(
            "cpu_count",
            "Giving the VM every core can make macOS sluggish while it's busy.".into(),
            false,
        );
    }

    let (min_mem, max_mem) = memory_bounds(limits);
    if cfg.memory_mib < min_mem || cfg.memory_mib > max_mem {
        push(
            "memory_mib",
            format!(
                "Choose between {} and {} of memory.",
                format_mib(min_mem),
                format_mib(max_mem)
            ),
            true,
        );
    } else if cfg.memory_mib > limits.host_memory_mib.saturating_mul(3) / 4 {
        push(
            "memory_mib",
            "More than three quarters of this Mac's memory may cause swapping.".into(),
            false,
        );
    }
    if cfg.guest_os == IvGuestOs::Windows && cfg.memory_mib < 4096 {
        push(
            "memory_mib",
            "Windows needs at least 4 GB of memory to install.".into(),
            false,
        );
    }

    if cfg.disk_gib < MIN_DISK_GIB || cfg.disk_gib > MAX_DISK_GIB {
        push(
            "disk_gib",
            format!("Choose a disk between {MIN_DISK_GIB} GB and {MAX_DISK_GIB} GB."),
            true,
        );
    }
    if let Some(existing) = existing_disk_gib
        && cfg.disk_gib < existing
    {
        push(
            "disk_gib",
            format!("The disk can grow but not shrink (it's {existing} GB now)."),
            true,
        );
    }
    if cfg.guest_os == IvGuestOs::Windows && cfg.disk_gib < 64 {
        push(
            "disk_gib",
            "Windows 11 setup refuses disks smaller than 64 GB.".into(),
            false,
        );
    }

    if cfg.installer_attached {
        match cfg.installer_path.as_deref() {
            None => push("installer_path", "Choose an installer image.".into(), true),
            Some(p) if !p.starts_with('/') => push(
                "installer_path",
                "The installer path must be absolute.".into(),
                true,
            ),
            Some(p) => {
                for w in iv_inspect_installer(p.to_string()).warnings {
                    push("installer_path", w, false);
                }
            }
        }
    }

    if normalize_mac(&cfg.mac_address).is_none() {
        push("mac_address", "The MAC address is malformed.".into(), true);
    }

    for issue in iv_validate_release_shortcut(cfg.release_shortcut.clone()) {
        push("release_shortcut", issue.message, issue.blocking);
    }

    let mut share_names = HashSet::new();
    for f in &cfg.shared_folders {
        if !f.host_path.starts_with('/') {
            push(
                "shared_folders",
                format!("Shared folder \"{}\" needs an absolute path.", f.name),
                true,
            );
        }
        if !share_names.insert(f.name.as_str()) {
            push(
                "shared_folders",
                format!("Two shared folders are both named \"{}\".", f.name),
                true,
            );
        }
    }

    let mut host_ports = HashSet::new();
    for p in &cfg.port_forwards {
        if p.host_port == 0 || p.guest_port == 0 {
            push(
                "port_forwards",
                "Ports must be between 1 and 65535.".into(),
                true,
            );
        }
        if !host_ports.insert(p.host_port) {
            push(
                "port_forwards",
                format!("Mac port {} is forwarded twice.", p.host_port),
                true,
            );
        }
    }
    if !cfg.port_forwards.is_empty() && !cfg.network_enabled {
        push(
            "port_forwards",
            "Port forwarding needs networking turned on.".into(),
            false,
        );
    }

    issues
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// Serializes a config for `config.json`.
#[uniffi::export]
pub fn iv_encode_config(cfg: IvMachineConfig) -> String {
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_string())
}

/// Parses `config.json`, filling defaults for fields older files lack.
#[uniffi::export]
pub fn iv_decode_config(json: String) -> Result<IvMachineConfig, IvConfigError> {
    let cfg: IvMachineConfig = serde_json::from_str(&json).map_err(|e| IvConfigError::Invalid {
        reason: e.to_string(),
    })?;
    if cfg.schema_version > IV_CONFIG_SCHEMA_VERSION {
        return Err(IvConfigError::Invalid {
            reason: format!(
                "written by a newer Vesper (schema {}, this build reads {})",
                cfg.schema_version, IV_CONFIG_SCHEMA_VERSION
            ),
        });
    }
    if cfg.id.trim().is_empty() {
        return Err(IvConfigError::Invalid {
            reason: "missing id".into(),
        });
    }
    Ok(cfg)
}

// ---------------------------------------------------------------------------
// Paths and snapshots
// ---------------------------------------------------------------------------

/// Layout of the bundle for VM `id` under `library_root`.
#[uniffi::export]
pub fn iv_bundle_paths(library_root: String, id: String) -> IvBundlePaths {
    let root = library_root.trim_end_matches('/');
    let bundle = format!("{root}/{}{BUNDLE_SUFFIX}", sanitize_id(&id));
    IvBundlePaths {
        config: format!("{bundle}/config.json"),
        disk: format!("{bundle}/disk.img"),
        efi_variables: format!("{bundle}/efi-variables.fd"),
        machine_identifier: format!("{bundle}/machine-identifier.bin"),
        snapshots_dir: format!("{bundle}/snapshots"),
        bundle_dir: bundle,
    }
}

/// Whether a library directory entry is a VM bundle.
#[uniffi::export]
pub fn iv_is_bundle_dir_name(name: String) -> bool {
    name.len() > BUNDLE_SUFFIX.len() && name.ends_with(BUNDLE_SUFFIX) && !name.starts_with('.')
}

/// Layout of snapshot `snapshot_id` inside `bundle_dir`.
#[uniffi::export]
pub fn iv_snapshot_paths(bundle_dir: String, snapshot_id: String) -> IvSnapshotPaths {
    let dir = format!(
        "{}/snapshots/{}",
        bundle_dir.trim_end_matches('/'),
        sanitize_id(&snapshot_id)
    );
    IvSnapshotPaths {
        disk: format!("{dir}/disk.img"),
        efi_variables: format!("{dir}/efi-variables.fd"),
        machine_state: format!("{dir}/machine-state.vzvmsave"),
        dir,
    }
}

/// Default name for the next snapshot ("Snapshot 3"), skipping taken names.
#[uniffi::export]
pub fn iv_next_snapshot_name(existing: Vec<IvSnapshot>) -> String {
    let taken: HashSet<String> = existing.iter().map(|s| s.name.to_lowercase()).collect();
    let mut n = existing.len() + 1;
    loop {
        let name = format!("Snapshot {n}");
        if !taken.contains(&name.to_lowercase()) {
            return name;
        }
        n += 1;
    }
}

// ---------------------------------------------------------------------------
// Display
// ---------------------------------------------------------------------------

/// Guest display size for a console area of `view_width_pt` × `view_height_pt`
/// points on a screen with `backing_scale` pixels per point.
#[uniffi::export]
pub fn iv_display_size(
    view_width_pt: f64,
    view_height_pt: f64,
    backing_scale: f64,
    scaling: IvDisplayScaling,
) -> IvDisplaySize {
    let factor = match scaling {
        IvDisplayScaling::Retina if backing_scale.is_finite() && backing_scale >= 1.0 => {
            backing_scale
        }
        _ => 1.0,
    };
    let px = |pt: f64| -> u32 {
        if pt.is_finite() && pt > 0.0 {
            (pt * factor).floor().min(u32::MAX as f64) as u32
        } else {
            0
        }
    };
    let w = align_down(
        px(view_width_pt).clamp(MIN_DISPLAY_WIDTH, MAX_DISPLAY_WIDTH),
        8,
    );
    let h = align_down(
        px(view_height_pt).clamp(MIN_DISPLAY_HEIGHT, MAX_DISPLAY_HEIGHT),
        2,
    );
    let ppi = if factor >= 1.5 {
        RETINA_PPI
    } else {
        STANDARD_PPI
    };
    IvDisplaySize {
        width_px: w,
        height_px: h,
        pixels_per_inch: ppi,
    }
}

// ---------------------------------------------------------------------------
// Release shortcut
// ---------------------------------------------------------------------------

/// Human label for a release shortcut, in macOS glyph order ("⌃⌥", "⌃⇧G").
#[uniffi::export]
pub fn iv_release_shortcut_label(shortcut: IvReleaseShortcut) -> String {
    let mut s = String::new();
    if shortcut.control {
        s.push('⌃');
    }
    if shortcut.option {
        s.push('⌥');
    }
    if shortcut.shift {
        s.push('⇧');
    }
    if shortcut.command {
        s.push('⌘');
    }
    if shortcut.key_code.is_some() {
        let label = shortcut
            .key_label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_uppercase)
            .unwrap_or_else(|| "?".to_string());
        s.push_str(&label);
    }
    s
}

/// Problems with a release shortcut. A shortcut that's too easy to press by
/// accident would steal keys from the guest; one with no modifiers can't be
/// told apart from typing.
#[uniffi::export]
pub fn iv_validate_release_shortcut(shortcut: IvReleaseShortcut) -> Vec<IvIssue> {
    let modifiers = [
        shortcut.control,
        shortcut.option,
        shortcut.command,
        shortcut.shift,
    ]
    .iter()
    .filter(|m| **m)
    .count();
    let mut issues = Vec::new();
    let mut push = |message: &str, blocking: bool| {
        issues.push(IvIssue {
            field: "release_shortcut".into(),
            message: message.into(),
            blocking,
        });
    };
    match (modifiers, shortcut.key_code.is_some()) {
        (0, _) => push(
            "The release shortcut needs at least one modifier key.",
            true,
        ),
        (1, false) => push(
            "A single modifier on its own would release on every use of that key; add a second modifier or a key.",
            true,
        ),
        (1, true) if shortcut.shift => push(
            "Shift plus a key is ordinary typing; use Control, Option or Command.",
            true,
        ),
        _ => {}
    }
    if modifiers == 1 && shortcut.command && shortcut.key_code.is_some() {
        push(
            "Guests use many ⌘ shortcuts; a second modifier avoids releasing by accident.",
            false,
        );
    }
    issues
}

// ---------------------------------------------------------------------------
// Networking
// ---------------------------------------------------------------------------

/// Locally administered unicast MAC address from random bytes.
#[uniffi::export]
pub fn iv_mac_address_from_seed(seed: Vec<u8>) -> String {
    let mut b = [0u8; 6];
    for (i, v) in seed.iter().take(6).enumerate() {
        b[i] = *v;
    }
    // Clear the multicast bit, set the locally administered bit.
    b[0] = (b[0] & 0xFC) | 0x02;
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// The guest's IP address from the contents of macOS's
/// `/var/db/dhcpd_leases` (written by the NAT's DHCP server), matching
/// `mac_address`. The most recent lease wins.
#[uniffi::export]
pub fn iv_guest_ip_from_leases(leases: String, mac_address: String) -> Option<String> {
    let want = normalize_mac(&mac_address)?;
    let mut best: Option<(u64, String)> = None;
    for block in leases.split('{').skip(1) {
        let block = block.split('}').next().unwrap_or("");
        let mut ip = None;
        let mut hw = None;
        let mut lease = 0u64;
        for line in block.lines() {
            let Some((k, v)) = line.trim().split_once('=') else {
                continue;
            };
            match k.trim() {
                "ip_address" => ip = Some(v.trim().to_string()),
                // `1,a:b:c:d:e:f`: hardware type, then octets without leading zeros.
                "hw_address" => hw = v.trim().split_once(',').map(|(_, m)| m.to_string()),
                "lease" => {
                    lease = u64::from_str_radix(v.trim().trim_start_matches("0x"), 16).unwrap_or(0)
                }
                _ => {}
            }
        }
        let (Some(ip), Some(hw)) = (ip, hw) else {
            continue;
        };
        if normalize_mac(&hw).as_deref() != Some(want.as_str()) {
            continue;
        }
        if best.as_ref().is_none_or(|(l, _)| lease >= *l) {
            best = Some((lease, ip));
        }
    }
    best.map(|(_, ip)| ip)
}

// ---------------------------------------------------------------------------
// Installer inspection
// ---------------------------------------------------------------------------

const LINUX_DISTROS: &[(&str, &str)] = &[
    ("ubuntu", "Ubuntu"),
    ("kubuntu", "Kubuntu"),
    ("xubuntu", "Xubuntu"),
    ("debian", "Debian"),
    ("fedora", "Fedora"),
    ("archlinux", "Arch Linux"),
    ("arch", "Arch Linux"),
    ("alpine", "Alpine"),
    ("nixos", "NixOS"),
    ("opensuse", "openSUSE"),
    ("rocky", "Rocky Linux"),
    ("almalinux", "AlmaLinux"),
    ("kali", "Kali Linux"),
    ("linuxmint", "Linux Mint"),
    ("centos", "CentOS"),
    ("manjaro", "Manjaro"),
    ("pop-os", "Pop!_OS"),
    ("elementaryos", "elementary OS"),
    ("void", "Void Linux"),
    ("gentoo", "Gentoo"),
    ("rhel", "Red Hat Enterprise Linux"),
    ("asahi", "Asahi Linux"),
];

/// Guesses guest OS, architecture and a name from an installer's file name,
/// with warnings for images that won't boot on Apple silicon.
#[uniffi::export]
pub fn iv_inspect_installer(path: String) -> IvInstallerInfo {
    let file = last_path_component(&path);
    let lower = file.to_lowercase();
    let stem = lower
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| lower.clone());
    let tokens: Vec<&str> = stem
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter(|t| !t.is_empty())
        .collect();
    let has = |t: &str| tokens.contains(&t);

    let arch =
        if has("arm64") || has("aarch64") || stem.contains("arm64") || stem.contains("aarch64") {
            IvIsoArch::Arm64
        } else if has("amd64")
            || has("x86_64")
            || has("x64")
            || has("i386")
            || has("i686")
            || has("x86")
            || stem.contains("x86_64")
            || stem.contains("amd64")
        {
            IvIsoArch::X86_64
        } else {
            IvIsoArch::Unknown
        };

    let version = tokens.iter().find_map(|t| {
        let t = t.trim_start_matches('v');
        let first = t.chars().next()?;
        (first.is_ascii_digit() && t.chars().all(|c| c.is_ascii_digit() || c == '.'))
            .then(|| t.trim_end_matches('.').to_string())
    });

    let windows = stem.starts_with("win") || has("windows") || stem.contains("windows");
    let (guest_os, base_name) = if windows {
        let ver = if stem.contains("11") {
            " 11"
        } else if stem.contains("10") {
            " 10"
        } else {
            ""
        };
        let server = if stem.contains("server") {
            " Server"
        } else {
            ""
        };
        (IvGuestOs::Windows, format!("Windows{server}{ver}"))
    } else if let Some((_, pretty)) = LINUX_DISTROS
        .iter()
        .find(|(key, _)| has(key) || stem.starts_with(&format!("{key}-")))
    {
        let name = match &version {
            Some(v) => format!("{pretty} {v}"),
            None => pretty.to_string(),
        };
        (IvGuestOs::Linux, name)
    } else {
        let fallback = file
            .rsplit_once('.')
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| file.clone());
        let fallback = if fallback.trim().is_empty() {
            "Virtual Machine".to_string()
        } else {
            fallback.chars().take(MAX_NAME_CHARS).collect()
        };
        (IvGuestOs::Other, fallback)
    };

    let mut warnings = Vec::new();
    if arch == IvIsoArch::X86_64 {
        warnings.push(
            "This looks like an x86-64 image. Apple silicon VMs only boot ARM64 (aarch64) installers."
                .to_string(),
        );
    }
    if guest_os == IvGuestOs::Windows {
        warnings.push(
            "Virtualization.framework has no TPM or Secure Boot, so Windows 11 setup needs its hardware checks bypassed (Shift+F10, then the LabConfig registry keys)."
                .to_string(),
        );
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    if !matches!(ext, "iso" | "img" | "raw" | "dmg" | "cdr") {
        warnings.push(
            "Expected an .iso or raw .img installer; other formats may not attach.".to_string(),
        );
    }

    IvInstallerInfo {
        guest_os,
        arch,
        suggested_name: base_name,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn cpu_bounds(l: IvHostLimits) -> (u32, u32) {
    let min = l.min_cpu_count.max(1);
    let max = l.max_cpu_count.min(l.host_cpu_count.max(1)).max(min);
    (min, max)
}

fn memory_bounds(l: IvHostLimits) -> (u64, u64) {
    let min = l.min_memory_mib.max(MIN_MEMORY_MIB);
    let max = l
        .max_memory_mib
        .min(l.host_memory_mib.saturating_sub(2048))
        .max(min);
    (min, max)
}

fn align_down(v: u32, to: u32) -> u32 {
    v - v % to
}

fn format_mib(mib: u64) -> String {
    if mib >= 1024 && mib.is_multiple_of(1024) {
        format!("{} GB", mib / 1024)
    } else if mib >= 1024 {
        format!("{:.1} GB", mib as f64 / 1024.0)
    } else {
        format!("{mib} MB")
    }
}

fn last_path_component(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

fn sanitize_share_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches(|c| c == '-' || c == '.').to_string();
    if s.is_empty() {
        "share".to_string()
    } else {
        s.chars().take(48).collect()
    }
}

fn sanitize_id(id: &str) -> String {
    let s: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if s.is_empty() {
        "unnamed".to_string()
    } else {
        s
    }
}

/// Lower-case, zero-padded `aa:bb:cc:dd:ee:ff`, or `None` if malformed.
fn normalize_mac(mac: &str) -> Option<String> {
    let parts: Vec<&str> = mac.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = Vec::with_capacity(6);
    for p in parts {
        if p.is_empty() || p.len() > 2 {
            return None;
        }
        out.push(format!("{:02x}", u8::from_str_radix(p, 16).ok()?));
    }
    Some(out.join(":"))
}

#[cfg(test)]
#[path = "interactive_vm_tests.rs"]
mod tests;
