//! Local stack health derivation, error classification, and sandbox prep (`Stack/StackHealthLogic.swift`).

use std::sync::OnceLock;

use regex::Regex;

pub const MIN_DARWIN_MAJOR: i64 = 24;
const GB: i64 = 1 << 30;
const MB: i64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrStackPhase {
    Starting,
    Downloading,
    Running,
    Degraded,
    Error,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrStackAction {
    Restart,
    Logs,
    Retry,
    Settings,
    Storage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrRootfsState {
    Checking,
    Downloading,
    Verifying,
    Ready,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrRootfsStatus {
    pub state: ShBrRootfsState,
    pub downloaded_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub bytes_per_second: Option<i64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrStackExitInfo {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stderr_tail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrStackHealthInput {
    pub arch: String,
    pub darwin_major: Option<i64>,
    pub starting: bool,
    pub process_running: bool,
    pub start_error: Option<String>,
    pub exit: Option<ShBrStackExitInfo>,
    pub free_disk_bytes: Option<i64>,
    pub min_free_disk_gb: i64,
    pub image: Option<ShBrRootfsStatus>,
    pub runner_online: Option<bool>,
    pub runner_starting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrHostCapabilities {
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

impl ShBrHostCapabilities {
    /// Derives legacy macOS capabilities from [`ShBrStackHealthInput`] so
    /// existing Swift callers of [`sh_br_stack_derive`] keep identical behavior.
    pub fn legacy_macos(input: &ShBrStackHealthInput) -> Self {
        let supported =
            input.arch == "arm64" && input.darwin_major.is_none_or(|m| m >= MIN_DARWIN_MAJOR);
        Self {
            os: "macos".into(),
            arch: input.arch.clone(),
            darwin_major: input.darwin_major,
            has_kvm: false,
            vm_driver: if supported {
                Some("apple-vz".into())
            } else {
                None
            },
            has_bwrap: false,
            supports_virtualization: supported,
            unavailable_reason: if supported {
                None
            } else {
                Some("This Mac can't run Vesper's microVMs.".into())
            },
            unavailable_next_step: if supported {
                None
            } else {
                Some("Vesper needs Apple Silicon with macOS 15 or later.".into())
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShBrStackHealth {
    pub phase: ShBrStackPhase,
    pub title: String,
    pub message: String,
    pub next_step: Option<String>,
    pub download_fraction: Option<f64>,
    pub actions: Vec<ShBrStackAction>,
    pub downloaded_bytes: Option<i64>,
    pub total_bytes: Option<i64>,
    pub download_bytes_per_second: Option<i64>,
    pub is_verifying_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrClassifiedStackError {
    pub title: String,
    pub message: String,
    pub next_step: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShBrSandboxPrepStage {
    Downloading,
    Verifying,
    Warming,
    Failed,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShBrSandboxPrepState {
    pub stage: ShBrSandboxPrepStage,
    pub fraction: Option<f64>,
    pub downloaded_bytes: i64,
    pub total_bytes: i64,
    pub bytes_per_second: Option<i64>,
    pub error_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrSandboxPrepHeadlines {
    pub pill: String,
    pub card: String,
}

#[uniffi::export]
pub fn sh_br_stack_darwin_major(release: String) -> Option<i64> {
    release.split('.').next()?.parse::<i64>().ok()
}

#[uniffi::export]
pub fn sh_br_stack_format_bytes(n: i64) -> String {
    if n < 0 {
        return "?".to_string();
    }
    if n >= GB {
        return format!("{:.1} GB", n as f64 / GB as f64);
    }
    if n >= MB {
        return format!("{} MB", (n as f64 / MB as f64).round() as i64);
    }
    format!("{} KB", (n as f64 / 1024.0).round() as i64)
}

#[uniffi::export]
pub fn sh_br_stack_format_rate(bytes_per_second: i64) -> String {
    if bytes_per_second >= MB {
        return format!("{:.1} MB/s", bytes_per_second as f64 / MB as f64);
    }
    let kb = ((bytes_per_second as f64 / 1024.0).round() as i64).max(1);
    format!("{kb} KB/s")
}

#[uniffi::export]
pub fn sh_br_stack_format_eta(
    downloaded_bytes: i64,
    total_bytes: i64,
    bytes_per_second: Option<i64>,
) -> Option<String> {
    let rate = bytes_per_second?;
    if rate <= 0 || total_bytes <= downloaded_bytes {
        return None;
    }
    let seconds = ((total_bytes - downloaded_bytes) as f64 / rate as f64).ceil() as i64;
    if seconds <= 1 {
        return Some("~1s".to_string());
    }
    if seconds < 60 {
        return Some(format!("~{seconds}s"));
    }
    let mins = seconds / 60;
    let rem = seconds % 60;
    if rem == 0 {
        Some(format!("~{mins}m"))
    } else {
        Some(format!("~{mins}m {rem}s"))
    }
}

#[uniffi::export]
pub fn sh_br_stack_sandbox_prep_percent(fraction: Option<f64>) -> Option<i64> {
    fraction.map(|f| (f.clamp(0.0, 1.0) * 100.0).round() as i64)
}

#[uniffi::export]
pub fn sh_br_stack_sandbox_prep_bytes_summary(
    downloaded_bytes: i64,
    total_bytes: i64,
) -> Option<String> {
    if total_bytes > 0 {
        return Some(format!(
            "{} / {}",
            sh_br_stack_format_bytes(downloaded_bytes),
            sh_br_stack_format_bytes(total_bytes)
        ));
    }
    if downloaded_bytes > 0 {
        Some(sh_br_stack_format_bytes(downloaded_bytes))
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_br_stack_sandbox_prep_headlines(stage: ShBrSandboxPrepStage) -> ShBrSandboxPrepHeadlines {
    match stage {
        ShBrSandboxPrepStage::Downloading => ShBrSandboxPrepHeadlines {
            pill: "Downloading sandbox image".to_string(),
            card: "Finishing sandbox image download".to_string(),
        },
        ShBrSandboxPrepStage::Verifying => ShBrSandboxPrepHeadlines {
            pill: "Verifying sandbox image…".to_string(),
            card: "Verifying sandbox image checksum".to_string(),
        },
        ShBrSandboxPrepStage::Warming => ShBrSandboxPrepHeadlines {
            pill: "Warming local sandbox…".to_string(),
            card: "Warming local microVM runner".to_string(),
        },
        ShBrSandboxPrepStage::Failed => ShBrSandboxPrepHeadlines {
            pill: "Sandbox download failed".to_string(),
            card: "Sandbox image unavailable".to_string(),
        },
    }
}

#[uniffi::export]
pub fn sh_br_stack_sandbox_prep(
    health: ShBrStackHealth,
    image: Option<ShBrRootfsStatus>,
    runner_online: Option<bool>,
    runner_starting: bool,
) -> Option<ShBrSandboxPrepState> {
    if let Some(img) = image {
        let done = img.downloaded_bytes.unwrap_or(0);
        let total = img.total_bytes.unwrap_or(0);
        match img.state {
            ShBrRootfsState::Downloading => {
                let frac = if total > 0 {
                    Some((done as f64 / total as f64).clamp(0.0, 1.0))
                } else {
                    None
                };
                return Some(ShBrSandboxPrepState {
                    stage: ShBrSandboxPrepStage::Downloading,
                    fraction: frac,
                    downloaded_bytes: done,
                    total_bytes: total,
                    bytes_per_second: img.bytes_per_second,
                    error_detail: None,
                });
            }
            ShBrRootfsState::Verifying => {
                return Some(ShBrSandboxPrepState {
                    stage: ShBrSandboxPrepStage::Verifying,
                    fraction: Some(1.0),
                    downloaded_bytes: done,
                    total_bytes: if total > 0 { total } else { done },
                    bytes_per_second: None,
                    error_detail: None,
                });
            }
            ShBrRootfsState::Error => {
                let detail = img
                    .error
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "The sandbox image couldn't be prepared.".to_string());
                return Some(ShBrSandboxPrepState {
                    stage: ShBrSandboxPrepStage::Failed,
                    fraction: None,
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    bytes_per_second: None,
                    error_detail: Some(detail),
                });
            }
            ShBrRootfsState::Checking => {
                if runner_online == Some(false) {
                    return Some(ShBrSandboxPrepState {
                        stage: ShBrSandboxPrepStage::Warming,
                        fraction: None,
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        bytes_per_second: None,
                        error_detail: None,
                    });
                }
            }
            ShBrRootfsState::Ready => {
                if runner_online == Some(false) && runner_starting {
                    return Some(ShBrSandboxPrepState {
                        stage: ShBrSandboxPrepStage::Warming,
                        fraction: None,
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        bytes_per_second: None,
                        error_detail: None,
                    });
                }
            }
        }
    }
    if health.phase != ShBrStackPhase::Downloading {
        return None;
    }
    if health.is_verifying_image {
        return Some(ShBrSandboxPrepState {
            stage: ShBrSandboxPrepStage::Verifying,
            fraction: Some(1.0),
            downloaded_bytes: health.downloaded_bytes.unwrap_or(0),
            total_bytes: health.total_bytes.unwrap_or(0),
            bytes_per_second: None,
            error_detail: None,
        });
    }
    Some(ShBrSandboxPrepState {
        stage: ShBrSandboxPrepStage::Downloading,
        fraction: health.download_fraction,
        downloaded_bytes: health.downloaded_bytes.unwrap_or(0),
        total_bytes: health.total_bytes.unwrap_or(0),
        bytes_per_second: health.download_bytes_per_second,
        error_detail: None,
    })
}

fn error_patterns() -> &'static [(Regex, &'static str, &'static str, &'static str)] {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str, &'static str, &'static str)>> =
        OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?i)virtualization|VZErrorDomain|com\.apple\.security\.virtualization|hypervisor").unwrap(),
                "Virtualization unavailable",
                "macOS refused to start a virtual machine for runs.",
                "Vesper needs Apple Silicon with macOS 15 or later. A self-built app must sign bin/vesper with deploy/microvm/vz.entitlements (make mac-app does this).",
            ),
            (
                Regex::new(r"(?i)ENOSPC|no space left").unwrap(),
                "Disk full",
                "The data directory ran out of space.",
                "Free up disk space, then restart the stack.",
            ),
            (
                Regex::new(r"(?i)address already in use|EADDRINUSE|bind: ").unwrap(),
                "Port in use",
                "Another program is using Vesper's local port.",
                "Quit the other program (or another Vesper), then restart the stack.",
            ),
            (
                Regex::new(r"(?i)SECRETS_KEY|safeStorage|Keychain").unwrap(),
                "Keychain key unavailable",
                "Vesper couldn't read its secrets key from the macOS Keychain.",
                "Unlock the login keychain and allow Vesper access when macOS asks, then restart the stack.",
            ),
            (
                Regex::new(r"(?i)embedded postgres|postgres|initdb|pg_ctl").unwrap(),
                "Database didn't start",
                "The bundled Postgres failed to start.",
                "Open the logs to see why. If another Vesper is running, quit it first.",
            ),
            (
                Regex::new(r"(?i)Timed out waiting").unwrap(),
                "Stack is slow to start",
                "vesper app didn't report ready within 30 seconds.",
                "Restart the stack; if it keeps timing out, open the logs.",
            ),
        ]
    })
}

#[uniffi::export]
pub fn sh_br_stack_classify_error(text: String) -> ShBrClassifiedStackError {
    for (re, title, message, next_step) in error_patterns() {
        if re.is_match(&text) {
            return ShBrClassifiedStackError {
                title: (*title).to_string(),
                message: (*message).to_string(),
                next_step: (*next_step).to_string(),
            };
        }
    }
    ShBrClassifiedStackError {
        title: "Stack stopped".to_string(),
        message: "The local Vesper stack exited unexpectedly.".to_string(),
        next_step: "Restart the stack. If it keeps stopping, open the logs.".to_string(),
    }
}

#[uniffi::export]
pub fn sh_br_stack_derive(input: ShBrStackHealthInput) -> ShBrStackHealth {
    let host = ShBrHostCapabilities::legacy_macos(&input);
    sh_br_stack_derive_for_host(input, host)
}

#[uniffi::export]
pub fn sh_br_stack_derive_for_host(
    input: ShBrStackHealthInput,
    host: ShBrHostCapabilities,
) -> ShBrStackHealth {
    vesper_client_foundation::ffi_guard::catch_ffi_unwind(
        "sh_br_stack_derive_for_host",
        || stack_derive_for_host_impl(input, host),
        |message| ShBrStackHealth {
            phase: ShBrStackPhase::Error,
            title: "Stack status unavailable".to_string(),
            message,
            next_step: Some("Restart Vesper or inspect the stack logs.".to_string()),
            download_fraction: None,
            actions: vec![ShBrStackAction::Restart, ShBrStackAction::Logs],
            downloaded_bytes: None,
            total_bytes: None,
            download_bytes_per_second: None,
            is_verifying_image: false,
        },
    )
}

fn stack_derive_for_host_impl(
    input: ShBrStackHealthInput,
    host: ShBrHostCapabilities,
) -> ShBrStackHealth {
    let mk = |phase, title: String, message: String, next_step: Option<String>, actions| {
        ShBrStackHealth {
            phase,
            title,
            message,
            next_step: next_step.filter(|s| !s.is_empty()),
            download_fraction: None,
            actions,
            downloaded_bytes: None,
            total_bytes: None,
            download_bytes_per_second: None,
            is_verifying_image: false,
        }
    };

    if !host.supports_virtualization {
        let is_linux = host.os.eq_ignore_ascii_case("linux");
        let is_macos =
            host.os.eq_ignore_ascii_case("macos") || host.os.eq_ignore_ascii_case("darwin");
        let message = host
            .unavailable_reason
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_linux {
                    "Neither KVM virtualization (/dev/kvm) nor bubblewrap (bwrap) is available on this Linux host.".into()
                } else if is_macos {
                    "This Mac can't run Vesper's microVMs.".into()
                } else {
                    format!("Local sandbox isolation is not supported on {}.", host.os)
                }
            });
        let next_step = host
            .unavailable_next_step
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_linux {
                    "Enable /dev/kvm and install cloud-hypervisor or firecracker, or install bubblewrap (bwrap).".into()
                } else if is_macos {
                    "Vesper needs Apple Silicon with macOS 15 or later.".into()
                } else {
                    "Use macOS (Apple Silicon, macOS 15+) or Linux with KVM or bubblewrap.".into()
                }
            });
        return mk(
            ShBrStackPhase::Error,
            "Virtualization unavailable".into(),
            message,
            Some(next_step),
            vec![],
        );
    }

    let low_disk = input
        .free_disk_bytes
        .is_some_and(|b| b < input.min_free_disk_gb * GB);

    if input.start_error.is_some()
        || (input.exit.is_some() && !input.process_running && !input.starting)
    {
        let combined = format!(
            "{}\n{}",
            input.start_error.as_deref().unwrap_or(""),
            input
                .exit
                .as_ref()
                .map(|e| e.stderr_tail.as_str())
                .unwrap_or("")
        );
        let c = sh_br_stack_classify_error(combined);
        let over = low_disk && c.title == "Stack stopped";
        return mk(
            ShBrStackPhase::Error,
            if over {
                "Disk almost full".into()
            } else {
                c.title
            },
            if over {
                format!(
                    "Only {} free in the data directory.",
                    sh_br_stack_format_bytes(input.free_disk_bytes.unwrap_or(0))
                )
            } else {
                c.message
            },
            Some(if over {
                "Free up disk space, then restart the stack.".into()
            } else {
                c.next_step
            }),
            if over {
                vec![
                    ShBrStackAction::Restart,
                    ShBrStackAction::Storage,
                    ShBrStackAction::Logs,
                ]
            } else {
                vec![ShBrStackAction::Restart, ShBrStackAction::Logs]
            },
        );
    }

    if input.starting {
        return mk(
            ShBrStackPhase::Starting,
            "Starting Vesper…".into(),
            "Starting the database, server and runner.".into(),
            None,
            vec![ShBrStackAction::Logs],
        );
    }

    if !input.process_running {
        return mk(
            ShBrStackPhase::Stopped,
            "Stack stopped".into(),
            "The local Vesper stack isn't running.".into(),
            Some("Start it again.".into()),
            vec![ShBrStackAction::Restart, ShBrStackAction::Logs],
        );
    }

    if let Some(image) = input.image {
        match image.state {
            ShBrRootfsState::Downloading => {
                let done = image.downloaded_bytes.unwrap_or(0);
                let total = image.total_bytes.unwrap_or(0);
                return ShBrStackHealth {
                    phase: ShBrStackPhase::Downloading,
                    title: "Downloading the run image".into(),
                    message: if total > 0 {
                        format!(
                            "{} of {}. Runs start once it's done.",
                            sh_br_stack_format_bytes(done),
                            sh_br_stack_format_bytes(total)
                        )
                    } else {
                        format!(
                            "{} so far. Runs start once it's done.",
                            sh_br_stack_format_bytes(done)
                        )
                    },
                    next_step: Some("This happens once, on first launch.".into()),
                    download_fraction: if total > 0 {
                        Some((done as f64 / total as f64).clamp(0.0, 1.0))
                    } else {
                        None
                    },
                    actions: vec![ShBrStackAction::Logs],
                    downloaded_bytes: Some(done),
                    total_bytes: Some(total),
                    download_bytes_per_second: image.bytes_per_second,
                    is_verifying_image: false,
                };
            }
            ShBrRootfsState::Verifying => {
                let done = image.downloaded_bytes.unwrap_or(0);
                let total = image.total_bytes.unwrap_or(done);
                return ShBrStackHealth {
                    phase: ShBrStackPhase::Downloading,
                    title: "Verifying the run image".into(),
                    message: "Checking SHA-256 integrity. Runs start automatically once verified."
                        .into(),
                    next_step: Some("This happens once, on first launch.".into()),
                    download_fraction: Some(1.0),
                    actions: vec![ShBrStackAction::Logs],
                    downloaded_bytes: Some(done),
                    total_bytes: Some(if total > 0 { total } else { done }),
                    download_bytes_per_second: None,
                    is_verifying_image: true,
                };
            }
            ShBrRootfsState::Error => {
                let raw_err = image.error.as_deref().unwrap_or("");
                let detail = if raw_err.is_empty() {
                    "the agent image couldn't be prepared"
                } else {
                    raw_err
                };
                let next_step = if raw_err.contains("VESPER_ROOTFS_URL") {
                    "Build it with deploy/microvm/build-images.sh, or set VESPER_ROOTFS_URL, then restart the stack."
                } else {
                    "Check your connection and disk space, then restart the stack."
                };
                return mk(
                    ShBrStackPhase::Degraded,
                    "Run image unavailable".into(),
                    format!("Chats and runs can't start: {detail}."),
                    Some(next_step.into()),
                    vec![ShBrStackAction::Restart, ShBrStackAction::Logs],
                );
            }
            ShBrRootfsState::Checking | ShBrRootfsState::Ready => {}
        }
    }

    if low_disk {
        return mk(
            ShBrStackPhase::Degraded,
            "Disk almost full".into(),
            format!(
                "Only {} free in the data directory (warning below {} GB).",
                sh_br_stack_format_bytes(input.free_disk_bytes.unwrap_or(0)),
                input.min_free_disk_gb
            ),
            Some("Free up disk space before starting more runs.".into()),
            vec![ShBrStackAction::Storage, ShBrStackAction::Logs],
        );
    }

    if input.runner_online == Some(false) {
        if input.runner_starting {
            return mk(
                ShBrStackPhase::Starting,
                "Starting runner…".into(),
                "The server is up; waiting for the runner to finish starting.".into(),
                None,
                vec![ShBrStackAction::Logs],
            );
        }
        return mk(
            ShBrStackPhase::Degraded,
            "Runner offline".into(),
            "The server is up but its runner isn't, so runs won't start.".into(),
            Some("Restart the stack. If it stays offline, open the logs.".into()),
            vec![ShBrStackAction::Restart, ShBrStackAction::Logs],
        );
    }

    mk(
        ShBrStackPhase::Running,
        "Vesper is running".into(),
        String::new(),
        None,
        vec![ShBrStackAction::Logs],
    )
}

/// Auto-restart guard: at most `max` restarts within `window` seconds.
#[uniffi::export]
pub fn sh_br_stack_should_auto_restart(
    restart_timestamps: Vec<f64>,
    now: f64,
    max: i64,
    window: f64,
) -> bool {
    let recent = restart_timestamps
        .into_iter()
        .filter(|&t| (now - t) < window)
        .count() as i64;
    recent < max
}

/// Decodes log tail bytes as UTF-8 (lossy) and trims the leading partial line when `truncated` is true.
#[uniffi::export]
pub fn sh_br_stack_slice_log_tail(bytes: Vec<u8>, truncated: bool) -> String {
    let text = String::from_utf8_lossy(&bytes);
    if !truncated {
        return text.into_owned();
    }
    if let Some(idx) = text.find('\n') {
        text[idx + 1..].to_string()
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input() -> ShBrStackHealthInput {
        ShBrStackHealthInput {
            arch: "arm64".into(),
            darwin_major: Some(24),
            starting: false,
            process_running: true,
            start_error: None,
            exit: None,
            free_disk_bytes: Some(200 * GB),
            min_free_disk_gb: 10,
            image: Some(ShBrRootfsStatus {
                state: ShBrRootfsState::Ready,
                downloaded_bytes: None,
                total_bytes: None,
                bytes_per_second: None,
                error: None,
            }),
            runner_online: Some(true),
            runner_starting: false,
        }
    }

    #[test]
    fn healthy_and_named_failures() {
        assert_eq!(
            sh_br_stack_derive(base_input()).phase,
            ShBrStackPhase::Running
        );

        let mut x86 = base_input();
        x86.arch = "x86_64".into();
        assert_eq!(sh_br_stack_derive(x86).title, "Virtualization unavailable");

        let mut low = base_input();
        low.process_running = false;
        low.exit = Some(ShBrStackExitInfo {
            code: Some(2),
            signal: None,
            stderr_tail: String::new(),
        });
        low.free_disk_bytes = Some(GB);
        let h = sh_br_stack_derive(low);
        assert_eq!(h.title, "Disk almost full");
        assert!(h.actions.contains(&ShBrStackAction::Storage));

        let mut runner_start = base_input();
        runner_start.runner_online = Some(false);
        runner_start.runner_starting = true;
        assert_eq!(
            sh_br_stack_derive(runner_start).phase,
            ShBrStackPhase::Starting
        );
    }

    #[test]
    fn formatting_eta_restart_and_tail() {
        assert_eq!(sh_br_stack_darwin_major("24.1.0".into()), Some(24));
        assert_eq!(sh_br_stack_darwin_major("garbage".into()), None);
        assert_eq!(sh_br_stack_format_bytes(1536 * MB), "1.5 GB");
        assert_eq!(sh_br_stack_format_bytes(5 * MB), "5 MB");
        assert_eq!(sh_br_stack_format_rate(20 * MB), "20.0 MB/s");
        assert_eq!(
            sh_br_stack_format_eta(0, 125 * MB, Some(MB)),
            Some("~2m 5s".into())
        );
        assert!(sh_br_stack_should_auto_restart(
            vec![999.0, 998.0],
            1000.0,
            3,
            600.0
        ));
        assert!(!sh_br_stack_should_auto_restart(
            vec![999.0, 998.0, 997.0],
            1000.0,
            3,
            600.0
        ));
        assert!(sh_br_stack_should_auto_restart(
            vec![100.0, 200.0, 300.0],
            1000.0,
            3,
            600.0
        ));
        assert_eq!(
            sh_br_stack_slice_log_tail(b"partial\nline three\n".to_vec(), true),
            "line three\n"
        );
    }

    #[test]
    fn capability_driven_host_derivation_for_linux() {
        let mut linux_input = base_input();
        linux_input.arch = "x86_64".into();
        linux_input.darwin_major = None;

        // Linux x86_64 with KVM + cloud-hypervisor derives Running cleanly.
        let kvm_host = ShBrHostCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            darwin_major: None,
            has_kvm: true,
            vm_driver: Some("cloud-hypervisor".into()),
            has_bwrap: false,
            supports_virtualization: true,
            unavailable_reason: None,
            unavailable_next_step: None,
        };
        let running = sh_br_stack_derive_for_host(linux_input.clone(), kvm_host);
        assert_eq!(running.phase, ShBrStackPhase::Running);

        // Linux x86_64 with rootless bwrap derives Starting cleanly when starting=true.
        let mut starting_input = linux_input.clone();
        starting_input.starting = true;
        let bwrap_host = ShBrHostCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            darwin_major: None,
            has_kvm: false,
            vm_driver: None,
            has_bwrap: true,
            supports_virtualization: true,
            unavailable_reason: None,
            unavailable_next_step: None,
        };
        let starting = sh_br_stack_derive_for_host(starting_input, bwrap_host);
        assert_eq!(starting.phase, ShBrStackPhase::Starting);

        // Linux host with neither KVM nor bwrap reports a Linux-specific message (not macOS).
        let unisolated_host = ShBrHostCapabilities {
            os: "linux".into(),
            arch: "x86_64".into(),
            darwin_major: None,
            has_kvm: false,
            vm_driver: None,
            has_bwrap: false,
            supports_virtualization: false,
            unavailable_reason: None,
            unavailable_next_step: None,
        };
        let err = sh_br_stack_derive_for_host(linux_input, unisolated_host);
        assert_eq!(err.phase, ShBrStackPhase::Error);
        assert_eq!(err.title, "Virtualization unavailable");
        assert!(err.message.contains("Linux"));
        assert!(!err.message.contains("This Mac"));
        assert!(
            err.next_step
                .as_deref()
                .is_some_and(|s| s.contains("/dev/kvm") && s.contains("bwrap"))
        );
    }
}
