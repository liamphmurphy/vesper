//! Host virtualization/sandbox capability detection and narrow cross-platform OS adapters.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Minimum Darwin kernel major version required for Apple Virtualization.framework (macOS 15).
pub const MIN_DARWIN_MAJOR: i64 = 24;

/// mDNS service type advertised by Vesper for companion discovery.
pub const VESPER_MDNS_SERVICE_TYPE: &str = "_vesper._tcp";

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("platform tool unavailable: {0}")]
    Unavailable(String),
    #[error("platform command failed: {0}")]
    CommandFailed(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Virtualization and sandbox capabilities of the desktop host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCapabilities {
    pub os: String,
    pub arch: String,
    pub darwin_major: Option<i64>,
    pub has_kvm: bool,
    pub vm_driver: Option<String>,
    pub has_bwrap: bool,
    pub supports_virtualization: bool,
    pub unavailable_reason: Option<String>,
    pub unavailable_next_step: Option<String>,
}

impl HostCapabilities {
    /// Probes the current machine for OS, architecture, `/dev/kvm`, VM drivers, and `bwrap`.
    pub fn detect() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::detect_with_exe_dir(exe_dir.as_deref())
    }

    /// Same as [`Self::detect`], checking `exe_dir` first for bundled Linux
    /// VM drivers (tarball and AppImage layouts).
    pub fn detect_with_exe_dir(exe_dir: Option<&Path>) -> Self {
        let os = std::env::consts::OS.to_string();
        let arch = normalize_arch(std::env::consts::ARCH).to_string();
        let darwin_major = if os == "macos" {
            detect_darwin_major()
        } else {
            None
        };
        let has_kvm = if os == "linux" {
            probe_kvm_accessible(Path::new("/dev/kvm"))
        } else {
            false
        };
        let has_bwrap = if os == "linux" {
            find_executable("bwrap").is_some()
        } else {
            false
        };
        let vm_driver = if os == "macos" {
            if find_executable("vesper-vz").is_some() {
                Some("vesper-vz".to_string())
            } else {
                Some("apple-vz".to_string())
            }
        } else if os == "linux" {
            let search_dirs = system_search_dirs();
            find_linux_vm_driver(exe_dir, &search_dirs)
        } else {
            None
        };

        Self::evaluate(&os, &arch, darwin_major, has_kvm, vm_driver, has_bwrap)
    }

    /// Pure capability evaluator for deterministic unit tests across platforms.
    pub fn evaluate(
        os: &str,
        arch: &str,
        darwin_major: Option<i64>,
        has_kvm: bool,
        vm_driver: Option<String>,
        has_bwrap: bool,
    ) -> Self {
        let norm_os = os.to_ascii_lowercase();
        let norm_arch = normalize_arch(arch).to_string();

        match norm_os.as_str() {
            "macos" | "darwin" => {
                let ok_arch = norm_arch == "arm64";
                let ok_darwin = darwin_major.is_none_or(|m| m >= MIN_DARWIN_MAJOR);
                if ok_arch && ok_darwin {
                    Self {
                        os: "macos".to_string(),
                        arch: norm_arch,
                        darwin_major,
                        has_kvm: false,
                        vm_driver: vm_driver.or_else(|| Some("apple-vz".to_string())),
                        has_bwrap: false,
                        supports_virtualization: true,
                        unavailable_reason: None,
                        unavailable_next_step: None,
                    }
                } else {
                    Self {
                        os: "macos".to_string(),
                        arch: norm_arch,
                        darwin_major,
                        has_kvm: false,
                        vm_driver,
                        has_bwrap: false,
                        supports_virtualization: false,
                        unavailable_reason: Some(
                            "This Mac can't run Vesper's microVMs.".to_string(),
                        ),
                        unavailable_next_step: Some(
                            "Vesper needs Apple Silicon with macOS 15 or later.".to_string(),
                        ),
                    }
                }
            }
            "linux" => {
                if (has_kvm && vm_driver.is_some()) || has_bwrap {
                    Self {
                        os: "linux".to_string(),
                        arch: norm_arch,
                        darwin_major: None,
                        has_kvm,
                        vm_driver,
                        has_bwrap,
                        supports_virtualization: true,
                        unavailable_reason: None,
                        unavailable_next_step: None,
                    }
                } else if has_kvm {
                    Self {
                        os: "linux".to_string(),
                        arch: norm_arch,
                        darwin_major: None,
                        has_kvm,
                        vm_driver,
                        has_bwrap,
                        supports_virtualization: false,
                        unavailable_reason: Some(
                            "KVM is available, but no Linux VM driver or sandbox tool was found."
                                .to_string(),
                        ),
                        unavailable_next_step: Some(
                            "Install cloud-hypervisor or firecracker for microVMs, or install bubblewrap (bwrap) for rootless sandboxes."
                                .to_string(),
                        ),
                    }
                } else {
                    Self {
                        os: "linux".to_string(),
                        arch: norm_arch,
                        darwin_major: None,
                        has_kvm,
                        vm_driver,
                        has_bwrap,
                        supports_virtualization: false,
                        unavailable_reason: Some(
                            "Neither KVM virtualization (/dev/kvm) nor bubblewrap (bwrap) is available on this Linux host."
                                .to_string(),
                        ),
                        unavailable_next_step: Some(
                            "Enable /dev/kvm (add your user to the kvm group) and install cloud-hypervisor/firecracker, or install bubblewrap (bwrap)."
                                .to_string(),
                        ),
                    }
                }
            }
            other => Self {
                os: other.to_string(),
                arch: norm_arch,
                darwin_major,
                has_kvm,
                vm_driver,
                has_bwrap,
                supports_virtualization: false,
                unavailable_reason: Some(format!(
                    "Local sandbox isolation is not supported on {other}."
                )),
                unavailable_next_step: Some(
                    "Use macOS (Apple Silicon, macOS 15+) or Linux with KVM or bubblewrap."
                        .to_string(),
                ),
            },
        }
    }
}

fn normalize_arch(arch: &str) -> &str {
    match arch {
        "aarch64" | "arm64" => "arm64",
        "x86_64" | "amd64" => "x86_64",
        other => other,
    }
}

fn probe_kvm_accessible(path: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

fn detect_darwin_major() -> Option<i64> {
    let output = Command::new("uname").arg("-r").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let release = String::from_utf8_lossy(&output.stdout);
    release.trim().split('.').next()?.parse::<i64>().ok()
}

fn system_search_dirs() -> Vec<PathBuf> {
    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for fallback in ["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin"] {
        let p = PathBuf::from(fallback);
        if !search_dirs.contains(&p) {
            search_dirs.push(p);
        }
    }
    search_dirs
}

fn find_linux_vm_driver(exe_dir: Option<&Path>, search_dirs: &[PathBuf]) -> Option<String> {
    for name in ["cloud-hypervisor", "firecracker"] {
        if let Some(dir) = exe_dir
            && is_executable_file(&dir.join(name))
        {
            return Some(name.to_string());
        }
    }
    for name in ["cloud-hypervisor", "firecracker"] {
        if search_dirs
            .iter()
            .any(|dir| is_executable_file(&dir.join(name)))
        {
            return Some(name.to_string());
        }
    }
    None
}

fn find_executable(name: &str) -> Option<PathBuf> {
    for dir in system_search_dirs() {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Advertises Vesper on the local network over mDNS/DNS-SD.
pub trait MdnsAdvertiser: Send {
    fn advertise(
        &mut self,
        service_name: &str,
        port: u16,
        txt: &[(&str, &str)],
    ) -> Result<(), PlatformError>;
    fn stop(&mut self) -> Result<(), PlatformError>;
}

/// Linux Avahi mDNS advertiser spawning `avahi-publish-service`.
#[derive(Debug)]
pub struct AvahiMdnsAdvertiser {
    binary: PathBuf,
    child: Option<Child>,
}

impl AvahiMdnsAdvertiser {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("avahi-publish-service"),
            child: None,
        }
    }

    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
            child: None,
        }
    }
}

impl Default for AvahiMdnsAdvertiser {
    fn default() -> Self {
        Self::new()
    }
}

impl MdnsAdvertiser for AvahiMdnsAdvertiser {
    fn advertise(
        &mut self,
        service_name: &str,
        port: u16,
        txt: &[(&str, &str)],
    ) -> Result<(), PlatformError> {
        self.stop()?;
        let mut cmd = Command::new(&self.binary);
        cmd.arg(service_name)
            .arg(VESPER_MDNS_SERVICE_TYPE)
            .arg(port.to_string());
        for (k, v) in txt {
            cmd.arg(format!("{k}={v}"));
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                PlatformError::Unavailable("avahi-publish-service not found".into())
            } else {
                PlatformError::Io(err)
            }
        })?;
        self.child = Some(child);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), PlatformError> {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        Ok(())
    }
}

impl Drop for AvahiMdnsAdvertiser {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// No-op mDNS advertiser for headless/test environments.
#[derive(Debug, Default)]
pub struct NoopMdnsAdvertiser;

impl MdnsAdvertiser for NoopMdnsAdvertiser {
    fn advertise(
        &mut self,
        _service_name: &str,
        _port: u16,
        _txt: &[(&str, &str)],
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// Sends desktop notifications to the user.
pub trait NotificationSink: Send + Sync {
    fn send(&self, title: &str, body: &str) -> Result<(), PlatformError>;
}

/// Linux freedesktop notification sink invoking `notify-send`.
#[derive(Debug, Clone)]
pub struct NotifySendSink {
    binary: PathBuf,
    app_name: String,
}

impl NotifySendSink {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("notify-send"),
            app_name: "Vesper".to_string(),
        }
    }

    pub fn with_binary(binary: impl Into<PathBuf>, app_name: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
            app_name: app_name.into(),
        }
    }
}

impl Default for NotifySendSink {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationSink for NotifySendSink {
    fn send(&self, title: &str, body: &str) -> Result<(), PlatformError> {
        let output = Command::new(&self.binary)
            .args(["--app-name", &self.app_name, "--", title, body])
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    PlatformError::Unavailable("notify-send not found".into())
                } else {
                    PlatformError::Io(err)
                }
            })?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(PlatformError::CommandFailed(if stderr.is_empty() {
                format!("notify-send exited with {}", output.status)
            } else {
                stderr
            }))
        }
    }
}

/// No-op notification sink for headless/test environments.
#[derive(Debug, Default)]
pub struct NoopNotificationSink;

impl NotificationSink for NoopNotificationSink {
    fn send(&self, _title: &str, _body: &str) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// File change event produced by a [`FolderWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderWatchEvent {
    Created(PathBuf),
    Modified(PathBuf),
    Removed(PathBuf),
}

/// Portable directory watcher interface.
pub trait FolderWatcher: Send {
    fn poll(&mut self) -> Result<Vec<FolderWatchEvent>, PlatformError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<SystemTime>,
}

/// Portable polling fallback for [`FolderWatcher`] that snapshots a directory tree.
#[derive(Debug)]
pub struct PollingFolderWatcher {
    root: PathBuf,
    snapshot: BTreeMap<PathBuf, FileFingerprint>,
}

impl PollingFolderWatcher {
    /// Creates a watcher initialized with the current contents of `root`.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, PlatformError> {
        let root = root.into();
        let snapshot = scan_dir(&root)?;
        Ok(Self { root, snapshot })
    }
}

impl FolderWatcher for PollingFolderWatcher {
    fn poll(&mut self) -> Result<Vec<FolderWatchEvent>, PlatformError> {
        let current = scan_dir(&self.root)?;
        let mut events = Vec::new();

        for (path, fp) in &current {
            match self.snapshot.get(path) {
                None => events.push(FolderWatchEvent::Created(path.clone())),
                Some(prev) if prev != fp => events.push(FolderWatchEvent::Modified(path.clone())),
                Some(_) => {}
            }
        }
        for path in self.snapshot.keys() {
            if !current.contains_key(path) {
                events.push(FolderWatchEvent::Removed(path.clone()));
            }
        }

        self.snapshot = current;
        Ok(events)
    }
}

fn scan_dir(root: &Path) -> Result<BTreeMap<PathBuf, FileFingerprint>, PlatformError> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return Ok(out);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            if meta.is_dir() {
                stack.push(path);
            } else {
                out.insert(
                    path,
                    FileFingerprint {
                        len: meta.len(),
                        modified: meta.modified().ok(),
                    },
                );
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_macos_arm64_and_x86_64() {
        let arm = HostCapabilities::evaluate("macos", "arm64", Some(24), false, None, false);
        assert!(arm.supports_virtualization);
        assert_eq!(arm.vm_driver.as_deref(), Some("apple-vz"));
        assert!(arm.unavailable_reason.is_none());

        let old_mac = HostCapabilities::evaluate("macos", "arm64", Some(23), false, None, false);
        assert!(!old_mac.supports_virtualization);
        assert!(old_mac.unavailable_reason.is_some());

        let intel = HostCapabilities::evaluate("macos", "x86_64", Some(24), false, None, false);
        assert!(!intel.supports_virtualization);
        assert_eq!(
            intel.unavailable_reason.as_deref(),
            Some("This Mac can't run Vesper's microVMs.")
        );
    }

    #[test]
    fn evaluates_linux_kvm_bwrap_and_unisolated() {
        let kvm = HostCapabilities::evaluate(
            "linux",
            "x86_64",
            None,
            true,
            Some("cloud-hypervisor".into()),
            false,
        );
        assert!(kvm.supports_virtualization);
        assert!(kvm.unavailable_reason.is_none());

        let bwrap = HostCapabilities::evaluate("linux", "x86_64", None, false, None, true);
        assert!(bwrap.supports_virtualization);
        assert!(bwrap.unavailable_reason.is_none());

        let kvm_no_driver = HostCapabilities::evaluate("linux", "x86_64", None, true, None, false);
        assert!(!kvm_no_driver.supports_virtualization);
        assert!(
            kvm_no_driver
                .unavailable_next_step
                .as_deref()
                .unwrap()
                .contains("cloud-hypervisor")
        );

        let none = HostCapabilities::evaluate("linux", "x86_64", None, false, None, false);
        assert!(!none.supports_virtualization);
        assert!(
            none.unavailable_reason
                .as_deref()
                .unwrap()
                .contains("/dev/kvm")
        );
    }

    #[test]
    fn polling_folder_watcher_detects_create_modify_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let mut watcher = PollingFolderWatcher::new(tmp.path()).unwrap();
        assert!(watcher.poll().unwrap().is_empty());

        let file = tmp.path().join("note.txt");
        std::fs::write(&file, "hello").unwrap();
        assert_eq!(
            watcher.poll().unwrap(),
            vec![FolderWatchEvent::Created(file.clone())]
        );

        std::fs::write(&file, "hello world").unwrap();
        assert_eq!(
            watcher.poll().unwrap(),
            vec![FolderWatchEvent::Modified(file.clone())]
        );

        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            watcher.poll().unwrap(),
            vec![FolderWatchEvent::Removed(file)]
        );
    }

    #[cfg(unix)]
    #[test]
    fn finds_bundled_linux_vm_driver_beside_executable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("bin");
        let path_dir = tmp.path().join("path");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let make_exec = |p: &Path| {
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        };

        assert_eq!(
            find_linux_vm_driver(Some(&exe_dir), std::slice::from_ref(&path_dir)),
            None
        );

        make_exec(&path_dir.join("firecracker"));
        assert_eq!(
            find_linux_vm_driver(Some(&exe_dir), std::slice::from_ref(&path_dir)).as_deref(),
            Some("firecracker")
        );

        // Non-executable sibling is ignored.
        std::fs::write(exe_dir.join("cloud-hypervisor"), "not-exec").unwrap();
        assert_eq!(
            find_linux_vm_driver(Some(&exe_dir), std::slice::from_ref(&path_dir)).as_deref(),
            Some("firecracker")
        );

        make_exec(&exe_dir.join("cloud-hypervisor"));
        assert_eq!(
            find_linux_vm_driver(Some(&exe_dir), std::slice::from_ref(&path_dir)).as_deref(),
            Some("cloud-hypervisor")
        );
    }
}
