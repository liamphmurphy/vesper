//! Lightweight cross-platform host resource and sandbox detection for node
//! telemetry (`NodeHello` and `Heartbeat`).
//!
//! Uses only stdlib APIs, Linux procfs, and standard macOS `sysctl` / `vm_stat`
//! commands so no `unsafe` code or platform-specific crates are required.

use vesper_node_proto::{NodeResourceStats, NodeSandboxKind};

/// Collects a best-effort snapshot of CPU cores, memory, and 1-minute load average.
#[must_use]
pub fn collect_host_resources() -> NodeResourceStats {
    let cpu_cores = std::thread::available_parallelism()
        .ok()
        .and_then(|n| u32::try_from(n.get()).ok())
        .filter(|n| *n > 0);
    let (memory_total_bytes, memory_available_bytes, load_1m) = detect_memory_and_load();
    NodeResourceStats {
        cpu_cores,
        memory_total_bytes,
        memory_available_bytes,
        load_1m,
    }
}

/// Maps a runner backend and sandbox mode into the wire [`NodeSandboxKind`].
#[must_use]
pub fn detect_node_sandbox_kind(is_microvm: bool, bwrap_active: bool) -> NodeSandboxKind {
    if is_microvm {
        NodeSandboxKind::Vm
    } else if bwrap_active {
        NodeSandboxKind::Bwrap
    } else {
        NodeSandboxKind::None
    }
}

#[cfg(target_os = "linux")]
fn detect_memory_and_load() -> (Option<u64>, Option<u64>, Option<f64>) {
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let (total, avail) = parse_linux_meminfo(&meminfo);
    let loadavg = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load = parse_linux_loadavg(&loadavg);
    (total, avail, load)
}

#[cfg(target_os = "macos")]
fn detect_memory_and_load() -> (Option<u64>, Option<u64>, Option<f64>) {
    let total = run_stdout("sysctl", &["-n", "hw.memsize"])
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|n| *n > 0);
    let avail = run_stdout("vm_stat", &[]).and_then(|s| parse_macos_vm_stat_available(&s));
    let load = run_stdout("sysctl", &["-n", "vm.loadavg"]).and_then(|s| parse_macos_loadavg(&s));
    (total, avail, load)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn detect_memory_and_load() -> (Option<u64>, Option<u64>, Option<f64>) {
    (None, None, None)
}

#[cfg(target_os = "macos")]
fn run_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Parses `MemTotal` and `MemAvailable` (in KiB) from `/proc/meminfo`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_linux_meminfo(contents: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut avail = None;
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = parse_kib_bytes(rest);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail = parse_kib_bytes(rest);
        }
    }
    (total, avail)
}

#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_kib_bytes(rest: &str) -> Option<u64> {
    let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
    kib.checked_mul(1024)
}

/// Parses the 1-minute load average from `/proc/loadavg`.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
pub(crate) fn parse_linux_loadavg(contents: &str) -> Option<f64> {
    let v: f64 = contents.split_whitespace().next()?.parse().ok()?;
    v.is_finite().then_some(v)
}

/// Parses the 1-minute load average from macOS `sysctl -n vm.loadavg` (`{ 1.23 2.34 3.45 }`).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn parse_macos_loadavg(contents: &str) -> Option<f64> {
    let inner = contents.trim().trim_matches(|c| c == '{' || c == '}');
    let v: f64 = inner.split_whitespace().next()?.parse().ok()?;
    v.is_finite().then_some(v)
}

/// Estimates available memory (free + inactive + speculative pages) from `vm_stat`.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn parse_macos_vm_stat_available(contents: &str) -> Option<u64> {
    let mut lines = contents.lines();
    let header = lines.next()?;
    let page_size: u64 = header
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let mut pages = 0u64;
    let mut saw_any = false;
    for line in lines {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        if matches!(
            key.trim(),
            "Pages free" | "Pages inactive" | "Pages speculative"
        ) && let Ok(n) = val.trim().trim_end_matches('.').parse::<u64>()
        {
            pages = pages.saturating_add(n);
            saw_any = true;
        }
    }
    saw_any.then(|| pages.saturating_mul(page_size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_meminfo_and_loadavg() {
        let meminfo = "MemTotal:       16384000 kB\nMemFree:         2000000 kB\nMemAvailable:    8192000 kB\n";
        let (total, avail) = parse_linux_meminfo(meminfo);
        assert_eq!(total, Some(16_384_000 * 1024));
        assert_eq!(avail, Some(8_192_000 * 1024));
        assert_eq!(
            parse_linux_loadavg("1.42 0.98 0.55 2/412 9912\n"),
            Some(1.42)
        );
        assert_eq!(parse_linux_loadavg(""), None);
    }

    #[test]
    fn parses_macos_loadavg_and_vm_stat() {
        assert_eq!(parse_macos_loadavg("{ 2.15 1.80 1.40 }\n"), Some(2.15));
        let vm = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               1000.
Pages active:                             5000.
Pages inactive:                           2000.
Pages speculative:                         500.
";
        assert_eq!(
            parse_macos_vm_stat_available(vm),
            Some((1000 + 2000 + 500) * 16_384)
        );
        assert_eq!(parse_macos_vm_stat_available("unrecognized"), None);
    }

    #[test]
    fn sandbox_kind_distinguishes_vm_bwrap_and_none() {
        assert_eq!(detect_node_sandbox_kind(true, false), NodeSandboxKind::Vm);
        assert_eq!(
            detect_node_sandbox_kind(false, true),
            NodeSandboxKind::Bwrap
        );
        assert_eq!(
            detect_node_sandbox_kind(false, false),
            NodeSandboxKind::None
        );
    }
}
