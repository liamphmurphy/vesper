//! Host `sandbox-exec` (Seatbelt) macOS build backend (`HostSandboxMac`).
//!
//! Serves the exact 6 `MAC_PATH_*` endpoints behind `mac.vesper.internal` so
//! `/usr/local/bin/mac` and every harness stay unchanged while eliminating
//! 60–80 GB macOS golden images, per-run `disk.img` APFS clones, and 8–16 GB
//! of pinned VM RAM for trusted repositories.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use bytes::Bytes;
use futures_util::{Stream, TryStreamExt};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::io::{ReaderStream, StreamReader};
use tokio_util::sync::{CancellationToken, DropGuard};
use vesper_guest_proto::{
    ExecExit, FRAME_EXEC_EXIT, FRAME_STDERR, FRAME_STDOUT, Frame, MAC_MAX_MANIFEST_BYTES,
    MAC_PATH_AGENT_LOG, MAC_PATH_EXEC, MAC_PATH_PLAN, MAC_PATH_PULL, MAC_PATH_START,
    MAC_PATH_UPLOAD, MacExecReq, MacFile, MacManifest, MacPlanReq, MacPlanResp, MacPullReq,
    MacStatus, SyncWriter, clean_mac_path, read_mac_manifest, write_json_frame,
};

use super::microvm_hostfolders::safe_vm_run_key;

/// Error returned when a caller invokes `mac --screenshot` (or `screencapture`)
/// while running in host Seatbelt sandbox mode.
pub const SANDBOX_SCREENSHOT_ERROR: &str = "mac: --screenshot is not supported in host sandbox-exec mode (host sandbox builds do not run a virtual display)";

const SANDBOX_SYNCED_FILE: &str = "synced.json";
const SANDBOX_DEFAULT_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const SANDBOX_EXEC_BIN: &str = "/usr/bin/sandbox-exec";

/// Configures [`HostSandboxMac`].
#[derive(Debug, Clone)]
pub struct HostSandboxMacConfig {
    /// Runner `StateDir`; staging and repo caches live under `<state_dir>/mac-sandbox/`.
    pub state_dir: PathBuf,
    /// Optional explicit host home path used solely to emit defense-in-depth
    /// `(deny file-read* ...)` rules on sensitive host directories.
    pub host_home: Option<PathBuf>,
    /// Optional override for `sandbox-exec` binary. On macOS defaults to
    /// `/usr/bin/sandbox-exec`. Setting `use_seatbelt: false` is permitted only
    /// in tests on non-macOS hosts.
    pub sandbox_exec_bin: PathBuf,
    /// Whether to wrap child processes with `/usr/bin/sandbox-exec -f <profile>`.
    /// Always `true` in production on macOS.
    pub use_seatbelt: bool,
    /// Per-command execution timeout (`None` = no hard cap beyond HTTP disconnect).
    pub exec_timeout: Option<Duration>,
}

impl Default for HostSandboxMacConfig {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::new(),
            host_home: std::env::var_os("HOME").map(PathBuf::from),
            sandbox_exec_bin: PathBuf::from(SANDBOX_EXEC_BIN),
            use_seatbelt: cfg!(target_os = "macos"),
            exec_timeout: None,
        }
    }
}

/// Checks whether this host is macOS with `/usr/bin/sandbox-exec` and Xcode or
/// Command Line Tools (`swift` / `clang` / `xcodebuild`) present.
pub fn host_macos_toolchain_available() -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    if !Path::new(SANDBOX_EXEC_BIN).is_file() {
        return false;
    }
    Path::new("/usr/bin/swift").is_file()
        || Path::new("/Library/Developer/CommandLineTools/usr/bin/swift").is_file()
        || Path::new("/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild").is_file()
}

/// Canonical paths baked into a per-execution Seatbelt (`.sb`) profile.
#[derive(Debug, Clone)]
pub struct SeatbeltPaths {
    pub workspace_dir: PathBuf,
    pub repo_cache_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub fake_home_dir: PathBuf,
    pub host_home_dir: Option<PathBuf>,
    /// Host `DARWIN_USER_TEMP_DIR` (`confstr(_CS_DARWIN_USER_TEMP_DIR)`), used
    /// by macOS Foundation (`NSTemporaryDirectory` / `FileManager.default.temporaryDirectory`),
    /// `/usr/bin/xcrun` (which overwrites `$TMPDIR` with it), `xcodebuild`,
    /// and SwiftPM manifest locks.
    pub darwin_user_temp_dir: Option<PathBuf>,
}

/// Public, non-sensitive Xcode EULA acceptance keys stored in
/// `com.apple.dt.Xcode.plist`.
#[cfg(any(target_os = "macos", test))]
const XCODE_LICENSE_KEYS: &[&str] = &[
    "IDELastGMLicenseAgreedTo",
    "IDEXcodeVersionForAgreedToGMLicense",
    "IDELastBetaLicenseAgreedTo",
    "IDEXcodeVersionForAgreedToBetaLicense",
];

#[cfg(target_os = "macos")]
fn host_darwin_user_temp_dir() -> Option<PathBuf> {
    static CACHED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            if let Ok(out) = std::process::Command::new("/usr/bin/getconf")
                .arg("DARWIN_USER_TEMP_DIR")
                .output()
                && out.status.success()
                && let Ok(s) = std::str::from_utf8(&out.stdout)
            {
                let trimmed = s.trim().trim_end_matches('/');
                if !trimmed.is_empty() && trimmed.starts_with('/') {
                    return Some(PathBuf::from(trimmed));
                }
            }
            std::env::var_os("TMPDIR")
                .and_then(|v| v.into_string().ok())
                .map(|s| s.trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty() && s.starts_with('/'))
                .map(PathBuf::from)
        })
        .clone()
}

#[cfg(not(target_os = "macos"))]
fn host_darwin_user_temp_dir() -> Option<PathBuf> {
    None
}

/// Resolves the active macOS developer directory (`DEVELOPER_DIR` env ->
/// `xcode-select -p` -> standard Xcode/CLT locations) so sandboxed builds can
/// invoke toolchain binaries directly without `/usr/bin/xcrun` clobbering
/// `$TMPDIR`.
#[cfg(target_os = "macos")]
fn host_macos_developer_dir() -> Option<PathBuf> {
    if let Ok(dev) = std::env::var("DEVELOPER_DIR") {
        let trimmed = dev.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_dir() {
            return Some(PathBuf::from(trimmed));
        }
    }
    static CACHED: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            if let Ok(out) = std::process::Command::new("/usr/bin/xcode-select")
                .arg("-p")
                .output()
                && out.status.success()
                && let Ok(s) = std::str::from_utf8(&out.stdout)
            {
                let trimmed = s.trim();
                if !trimmed.is_empty() && Path::new(trimmed).is_dir() {
                    return Some(PathBuf::from(trimmed));
                }
            }
            for fallback in [
                "/Applications/Xcode.app/Contents/Developer",
                "/Library/Developer/CommandLineTools",
            ] {
                if Path::new(fallback).is_dir() {
                    return Some(PathBuf::from(fallback));
                }
            }
            None
        })
        .clone()
}

#[cfg(not(target_os = "macos"))]
fn host_macos_developer_dir() -> Option<PathBuf> {
    None
}

/// Returns existing Xcode/CLT toolchain `usr/bin` directories under `dev_dir`
/// in priority order (default toolchain first, then developer tools like
/// `xcodebuild`).
fn toolchain_bin_dirs(dev_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for rel in ["Toolchains/XcodeDefault.xctoolchain/usr/bin", "usr/bin"] {
        let cand = dev_dir.join(rel);
        if cand.is_dir() {
            dirs.push(cand);
        }
    }
    dirs
}

fn shell_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Installs lightweight POSIX shims under `<fake_home>/bin` when running inside
/// macOS Seatbelt (`sandbox-exec`):
///
/// - `swift`: injects `--disable-sandbox` for SwiftPM subcommands
///   (`build`, `test`, `package`, `run`) because macOS forbids nested
///   `sandbox_apply()` inside the outer Vesper Seatbelt profile.
/// - `xcodebuild`: injects `-IDEPackageSupportDisableManifestSandbox=YES`,
///   `-IDEPackageSupportDisablePluginExecutionSandbox=YES`,
///   `SWIFTC_DISABLE_SANDBOX=YES` (disables nested `sandbox-exec` around
///   `swift-plugin-server` macro expansion), and `ENABLE_USER_SCRIPT_SANDBOXING=NO`
///   for the same reason.
///
/// Both shims exec the resolved toolchain binary directly so `/usr/bin/xcrun`
/// never overwrites the isolated per-run `$TMPDIR`.
fn stage_seatbelt_tool_shims(fake_home: &Path, toolchain_dirs: &[PathBuf]) -> Option<PathBuf> {
    let real_swift = toolchain_dirs
        .iter()
        .map(|d| d.join("swift"))
        .find(|p| p.is_file());
    let real_xcodebuild = toolchain_dirs
        .iter()
        .map(|d| d.join("xcodebuild"))
        .find(|p| p.is_file());
    if real_swift.is_none() && real_xcodebuild.is_none() {
        return None;
    }

    let bin_dir = fake_home.join("bin");
    if fs::create_dir_all(&bin_dir).is_err() {
        return None;
    }

    let mut installed = false;
    if let Some(swift_path) = real_swift
        && let Some(swift_str) = swift_path.to_str()
    {
        let script = format!(
            "#!/bin/sh\n\
             # Outer Vesper Seatbelt sandbox already isolates network and host filesystem;\n\
             # macOS forbids nested sandbox_apply(), so inject --disable-sandbox for SwiftPM.\n\
             REAL_SWIFT={quoted}\n\
             case \"${{1:-}}\" in\n\
               build|test|package|run)\n\
                 sub=\"$1\"\n\
                 shift\n\
                 skip=0\n\
                 for arg in \"$@\"; do\n\
                   case \"$arg\" in\n\
                     --disable-sandbox|--help|-h|--version) skip=1 ;;\n\
                   esac\n\
                 done\n\
                 if [ \"$skip\" = \"0\" ]; then\n\
                   exec \"$REAL_SWIFT\" \"$sub\" --disable-sandbox \"$@\"\n\
                 else\n\
                   exec \"$REAL_SWIFT\" \"$sub\" \"$@\"\n\
                 fi\n\
                 ;;\n\
               *)\n\
                 exec \"$REAL_SWIFT\" \"$@\"\n\
                 ;;\n\
             esac\n",
            quoted = shell_single_quote(swift_str),
        );
        if write_executable_script(&bin_dir.join("swift"), &script).is_ok() {
            installed = true;
        }
    }

    if let Some(xb_path) = real_xcodebuild
        && let Some(xb_str) = xb_path.to_str()
    {
        let script = format!(
            "#!/bin/sh\n\
             # Outer Vesper Seatbelt sandbox forbids nested SwiftPM manifest/plugin,\n\
             # swiftc macro-plugin, and user-script sandboxes.\n\
             REAL_XCODEBUILD={quoted}\n\
             skip=0\n\
             has_manifest=0\n\
             has_plugin=0\n\
             has_swiftc=0\n\
             has_script=0\n\
             for arg in \"$@\"; do\n\
               case \"$arg\" in\n\
                 -help|--help|-h|-version|-usage|-showsdks|-checkFirstLaunchStatus|-runFirstLaunch|-license|-create-xcframework) skip=1 ;;\n\
                 -IDEPackageSupportDisableManifestSandbox|-IDEPackageSupportDisableManifestSandbox=*|IDEPackageSupportDisableManifestSandbox=*) has_manifest=1 ;;\n\
                 -IDEPackageSupportDisablePluginExecutionSandbox|-IDEPackageSupportDisablePluginExecutionSandbox=*|IDEPackageSupportDisablePluginExecutionSandbox=*) has_plugin=1 ;;\n\
                 SWIFTC_DISABLE_SANDBOX=*) has_swiftc=1 ;;\n\
                 ENABLE_USER_SCRIPT_SANDBOXING=*) has_script=1 ;;\n\
               esac\n\
             done\n\
             if [ \"$skip\" = \"1\" ]; then\n\
               exec \"$REAL_XCODEBUILD\" \"$@\"\n\
             fi\n\
             if [ \"$has_plugin\" = \"0\" ]; then\n\
               set -- -IDEPackageSupportDisablePluginExecutionSandbox=YES \"$@\"\n\
             fi\n\
             if [ \"$has_manifest\" = \"0\" ]; then\n\
               set -- -IDEPackageSupportDisableManifestSandbox=YES \"$@\"\n\
             fi\n\
             if [ \"$has_swiftc\" = \"0\" ]; then\n\
               set -- \"$@\" SWIFTC_DISABLE_SANDBOX=YES\n\
             fi\n\
             if [ \"$has_script\" = \"0\" ]; then\n\
               set -- \"$@\" ENABLE_USER_SCRIPT_SANDBOXING=NO\n\
             fi\n\
             exec \"$REAL_XCODEBUILD\" \"$@\"\n",
            quoted = shell_single_quote(xb_str),
        );
        if write_executable_script(&bin_dir.join("xcodebuild"), &script).is_ok() {
            installed = true;
        }
    }

    installed.then_some(bin_dir)
}

fn write_executable_script(path: &Path, content: &str) -> io::Result<()> {
    fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Builds the sandbox `PATH`: optional shim dir first, then resolved Xcode/CLT
/// toolchain bin dirs (ahead of `/usr/bin` so `swift`/`swiftc`/`clang`/
/// `xcodebuild` bypass `/usr/bin/xcrun`), then `SANDBOX_DEFAULT_PATH`.
fn build_sandbox_path(shim_dir: Option<&Path>, toolchain_dirs: &[PathBuf]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(dir) = shim_dir {
        parts.push(dir.display().to_string());
    }
    for dir in toolchain_dirs {
        parts.push(dir.display().to_string());
    }
    parts.push(SANDBOX_DEFAULT_PATH.to_owned());
    parts.join(":")
}

#[cfg(any(target_os = "macos", test))]
fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Extracts ONLY the 4 public Xcode EULA acceptance keys from an XML1
/// `com.apple.dt.Xcode.plist`, returning a minimal XML plist containing no
/// personal or IDE state (no Apple IDs, tokens, or recent workspace paths).
#[cfg(any(target_os = "macos", test))]
fn extract_xcode_license_xml(xml: &str) -> Option<String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    let mut dict_depth: usize = 0;
    let mut in_key = false;
    let mut in_string = false;
    let mut pending_license_key: Option<String> = None;
    let mut cur_text = String::new();
    let mut found: Vec<(String, String)> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.name();
                let tag = name.as_ref();
                if tag == "dict" {
                    dict_depth += 1;
                    pending_license_key = None;
                } else if dict_depth == 1 && tag == "key" {
                    in_key = true;
                    cur_text.clear();
                } else if dict_depth == 1 && tag == "string" && pending_license_key.is_some() {
                    in_string = true;
                    cur_text.clear();
                } else if dict_depth == 1 {
                    // Non-string value for a top-level key: drop any pending license key.
                    pending_license_key = None;
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name();
                let tag = name.as_ref();
                if tag == "dict" {
                    dict_depth = dict_depth.saturating_sub(1);
                } else if tag == "key" && in_key {
                    in_key = false;
                    let k = cur_text.trim().to_owned();
                    if XCODE_LICENSE_KEYS.contains(&k.as_str()) {
                        pending_license_key = Some(k);
                    } else {
                        pending_license_key = None;
                    }
                } else if tag == "string" && in_string {
                    in_string = false;
                    if let Some(k) = pending_license_key.take() {
                        let v = cur_text.trim().to_owned();
                        if !v.is_empty() && !found.iter().any(|(ek, _)| ek == &k) {
                            found.push((k, v));
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_key || in_string {
                    cur_text.push_str(e.as_ref());
                }
            }
            Ok(Event::Empty(e)) => {
                if dict_depth == 1 && e.name().as_ref() != "key" {
                    pending_license_key = None;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    if found.is_empty() {
        return None;
    }
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n",
    );
    for (k, v) in found {
        out.push_str(&format!(
            "\t<key>{}</key>\n\t<string>{}</string>\n",
            escape_xml_text(&k),
            escape_xml_text(&v),
        ));
    }
    out.push_str("</dict>\n</plist>\n");
    Some(out)
}

/// Copies ONLY the 4 public Xcode EULA acceptance keys from the host user's
/// `~/Library/Preferences/com.apple.dt.Xcode.plist` into `fake_home` when the
/// user accepted the license via Xcode.app GUI rather than system-wide `sudo
/// xcodebuild -license accept`.
#[cfg(target_os = "macos")]
fn sync_xcode_license_plist(host_home: Option<&Path>, fake_home: &Path) {
    let dst = fake_home.join("Library/Preferences/com.apple.dt.Xcode.plist");
    if dst.exists() {
        return;
    }
    let Some(host_home) = host_home else { return };
    let src = host_home.join("Library/Preferences/com.apple.dt.Xcode.plist");
    if !src.is_file() {
        return;
    }
    let Ok(out) = std::process::Command::new("/usr/bin/plutil")
        .args(["-convert", "xml1", "-o", "-"])
        .arg(&src)
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let Ok(xml) = std::str::from_utf8(&out.stdout) else {
        return;
    };
    let Some(filtered) = extract_xcode_license_xml(xml) else {
        return;
    };
    if let Some(parent) = dst.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(dst, filtered);
}

#[cfg(not(target_os = "macos"))]
fn sync_xcode_license_plist(_host_home: Option<&Path>, _fake_home: &Path) {}

fn validate_sb_path(path: &Path) -> io::Result<String> {
    let s = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 sandbox path"))?;
    if s.is_empty()
        || !s.starts_with('/')
        || s.contains('"')
        || s.contains('\\')
        || s.contains('\n')
        || s.contains('\r')
        || s.contains('\0')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sandbox path contains forbidden characters: {s:?}"),
        ));
    }
    Ok(s.to_owned())
}

fn canonical_or_clean(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(p) => Ok(p),
        Err(_) => {
            if path.is_absolute() {
                Ok(path.to_path_buf())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "sandbox path must be absolute",
                ))
            }
        }
    }
}

fn collect_ancestor_literals(paths: &[&str]) -> Vec<String> {
    let mut ancestors = BTreeSet::new();
    for raw in paths {
        let mut cur = Path::new(raw).parent();
        while let Some(parent) = cur {
            if let Some(s) = parent.to_str()
                && !s.is_empty()
            {
                ancestors.insert(s.to_owned());
            }
            cur = parent.parent();
        }
    }
    ancestors.into_iter().collect()
}

/// Generates a strict network-off macOS Seatbelt (`.sb`) sandbox profile for
/// one command execution.
///
/// Rejects any path containing quotes, backslashes, CR/LF, or NUL bytes so
/// untrusted repo names or directories can never inject Seatbelt S-expressions.
pub fn generate_seatbelt_profile(paths: &SeatbeltPaths) -> io::Result<String> {
    let ws = validate_sb_path(&canonical_or_clean(&paths.workspace_dir)?)?;
    let cache = validate_sb_path(&canonical_or_clean(&paths.repo_cache_dir)?)?;
    let tmp = validate_sb_path(&canonical_or_clean(&paths.tmp_dir)?)?;
    let fake_home = validate_sb_path(&canonical_or_clean(&paths.fake_home_dir)?)?;

    let mut deny_home_lines = String::new();
    if let Some(host_home) = &paths.host_home_dir
        && let Ok(canon_home) = canonical_or_clean(host_home)
        && let Ok(hh) = validate_sb_path(&canon_home)
    {
        for sensitive in [
            ".ssh",
            ".aws",
            ".gnupg",
            "Library/Keychains",
            "Library/Application Support/vesper-desktop",
            "Documents",
            "Desktop",
            "Downloads",
        ] {
            deny_home_lines.push_str(&format!("  (subpath \"{hh}/{sensitive}\")\n"));
        }
    }

    let mut ancestor_meta_lines = String::new();
    for ancestor in collect_ancestor_literals(&[&ws, &cache, &tmp, &fake_home]) {
        ancestor_meta_lines.push_str(&format!("  (literal \"{ancestor}\")\n"));
    }

    let mut darwin_tmp_block = String::new();
    if let Some(darwin_tmp_raw) = &paths.darwin_user_temp_dir {
        let canon = canonical_or_clean(darwin_tmp_raw)?;
        let clean = validate_sb_path(&canon)?;
        let trimmed = clean.trim_end_matches('/');
        if !trimmed.is_empty() {
            darwin_tmp_block = format!(
                ";; macOS Foundation (NSTemporaryDirectory / FileManager.default.temporaryDirectory),\n\
                 ;; /usr/bin/xcrun (which resets TMPDIR to confstr(_CS_DARWIN_USER_TEMP_DIR)),\n\
                 ;; xcodebuild, and SwiftPM lockfiles unconditionally read/write inside the host's\n\
                 ;; per-UID DARWIN_USER_TEMP_DIR (/private/var/folders/<xx>/<yy>/T). Allow that\n\
                 ;; single temp directory while keeping /tmp, host $HOME, vesper-desktop, and\n\
                 ;; network access strictly denied.\n\
                 (allow file-read* file-write*\n\
                   (subpath \"{trimmed}\")\n\
                 )\n"
            );
        }
    }

    // Minimal documented mach-lookup set empirically required by swiftc, clang,
    // ld, xcodebuild, xctest, and codesign on macOS.
    let profile = format!(
        r#"(version 1)
(deny default)

;; Hard no-network guarantee: blocks TCP, UDP, and external Unix sockets.
(deny network*)

;; Process execution and self-signaling for compiler/test subprocess trees.
(allow process-exec process-fork)
(allow signal (target self))
(allow sysctl-read)
(allow mach-lookup
  (global-name "com.apple.CoreServices.coreservicesd")
  (global-name "com.apple.SecurityServer")
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.distributed_notifications@Uv3")
  (global-name "com.apple.dt.xcodebuild")
  (global-name "com.apple.CoreSimulator.CoreSimulatorService")
  (global-name "com.apple.trustd.agent")
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.cfprefsd.daemon")
)

;; Restricted read access: system/developer toolchains, Xcode EULA preference
;; plists, and macOS symlink/select roots (/var/select/developer_dir,
;; /private/var/select/sh) needed by /bin/sh and xcrun/xcode-select/make/swift.
;; Blanket $HOME and blanket /Library/Preferences are never granted.
(allow file-read-metadata)
(allow file-read*
  (literal "/")
  (literal "/var")
  (literal "/etc")
  (literal "/private")
  (literal "/private/var")
  (subpath "/System")
  (subpath "/usr")
  (subpath "/bin")
  (subpath "/sbin")
  (subpath "/Library/Developer")
  (subpath "/Library/Apple")
  (literal "/Library/Preferences/com.apple.dt.Xcode.plist")
  (literal "/Library/Preferences/com.apple.dt.xcodebuild.plist")
  (literal "/Library/Preferences/.GlobalPreferences.plist")
  (subpath "/Applications")
  (subpath "/opt/homebrew")
  (subpath "/private/var/db")
  (subpath "/private/var/select")
  (subpath "/var/select")
  (subpath "/private/etc")
  (literal "/dev/null")
  (literal "/dev/urandom")
  (literal "/dev/random")
  (literal "/dev/zero")
)

;; Defense-in-depth explicit denies on sensitive host user directories.
;; Placed BEFORE the per-run sandbox carve-out below because Seatbelt evaluates
;; matching rules last-match-wins: this denies all of host $HOME's sensitive
;; trees (including vesper-desktop's DB, blobs, and sibling runs) while still
;; allowing this run to read/write its own isolated sandbox directories.
{deny_block}
;; Allow stat/lstat on exact literal ancestor directories of this run's sandbox
;; paths so getcwd(3)/realpath(3) succeed when state_dir lives inside
;; ~/Library/Application Support/vesper-desktop, without granting readdir or
;; file-read-data on those ancestor directories.
{ancestor_meta_block}
;; Strict sandbox boundary: only this run's staging workspace, its repo cache,
;; its per-exec TMPDIR, its fake HOME, and null/dtrace devices.
(allow file-read*
  (subpath "{ws}")
  (subpath "{cache}")
  (subpath "{tmp}")
  (subpath "{fake_home}")
)
(allow file-write*
  (subpath "{ws}")
  (subpath "{cache}")
  (subpath "{tmp}")
  (subpath "{fake_home}")
  (literal "/dev/null")
  (literal "/dev/dtracehelper")
)
{darwin_tmp_block}"#,
        ws = ws,
        cache = cache,
        tmp = tmp,
        fake_home = fake_home,
        deny_block = if deny_home_lines.is_empty() {
            String::new()
        } else {
            format!("(deny file-read* file-write*\n{deny_home_lines})\n")
        },
        ancestor_meta_block = if ancestor_meta_lines.is_empty() {
            String::new()
        } else {
            format!("(allow file-read-metadata\n{ancestor_meta_lines})\n")
        },
        darwin_tmp_block = darwin_tmp_block
    );
    Ok(profile)
}

/// Host Seatbelt macOS build backend.
pub struct HostSandboxMac {
    cfg: HostSandboxMacConfig,
    /// Serializes sync/upload mutations per run.
    run_sync_locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Serializes concurrent `mac` builds sharing one repo's build cache.
    repo_build_locks: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Active cancellation tokens per run so `stop`/`close` tears down child
    /// process groups immediately.
    active_cancels: StdMutex<HashMap<String, Vec<CancellationToken>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl HostSandboxMac {
    pub fn new(cfg: HostSandboxMacConfig) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            run_sync_locks: StdMutex::default(),
            repo_build_locks: StdMutex::default(),
            active_cancels: StdMutex::default(),
            closed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Serves `run_id`'s `mac.vesper.internal` API using host Seatbelt execution.
    pub fn handler(self: &Arc<Self>, run_id: &str, repo_key: Option<&str>) -> Router {
        let run = run_id.to_owned();
        let repo = repo_key.map(str::to_owned);
        let route =
            |h: fn(Arc<HostSandboxMac>, String, Option<String>, Request) -> HandlerFuture| {
                let (sb, r, rk) = (Arc::clone(self), run.clone(), repo.clone());
                post(move |req: Request| h(Arc::clone(&sb), r.clone(), rk.clone(), req))
            };
        Router::new()
            .route(
                MAC_PATH_START,
                route(|sb, run, rk, req| Box::pin(sb.serve_start(run, rk, req))),
            )
            .route(
                MAC_PATH_PLAN,
                route(|sb, run, rk, req| Box::pin(sb.serve_plan(run, rk, req))),
            )
            .route(
                MAC_PATH_UPLOAD,
                route(|sb, run, rk, req| Box::pin(sb.serve_upload(run, rk, req))),
            )
            .route(
                MAC_PATH_EXEC,
                route(|sb, run, rk, req| Box::pin(sb.serve_exec(run, rk, req))),
            )
            .route(
                MAC_PATH_PULL,
                route(|sb, run, rk, req| Box::pin(sb.serve_pull(run, rk, req))),
            )
            .route(
                MAC_PATH_AGENT_LOG,
                route(|sb, run, rk, req| Box::pin(sb.serve_agent_log(run, rk, req))),
            )
    }

    pub async fn stop(&self, run_id: &str) {
        let tokens = {
            let mut map = self
                .active_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.remove(run_id).unwrap_or_default()
        };
        for t in tokens {
            t.cancel();
        }
    }

    pub async fn remove_run(&self, run_id: &str) {
        self.stop(run_id).await;
        if let Ok(dir) = self.run_root(run_id) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    pub async fn stop_all(&self) {
        let all: Vec<CancellationToken> = {
            let mut map = self
                .active_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.drain().flat_map(|(_, v)| v).collect()
        };
        for t in all {
            t.cancel();
        }
    }

    pub async fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.stop_all().await;
    }

    fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn sandbox_root(&self) -> io::Result<PathBuf> {
        if self.cfg.state_dir.as_os_str().is_empty() {
            return Err(io::Error::other("mac-sandbox: StateDir is required"));
        }
        Ok(self.cfg.state_dir.join("mac-sandbox"))
    }

    pub fn run_root(&self, run_id: &str) -> io::Result<PathBuf> {
        let key = safe_vm_run_key(run_id)?;
        Ok(self.sandbox_root()?.join("runs").join(key))
    }

    pub fn run_workspace(&self, run_id: &str) -> io::Result<PathBuf> {
        Ok(self.run_root(run_id)?.join("workspace"))
    }

    pub fn repo_cache_dir(&self, run_id: &str, repo_key: Option<&str>) -> io::Result<PathBuf> {
        let scope = repo_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(run_id);
        let hash = repo_cache_hash(scope);
        Ok(self.sandbox_root()?.join("repos").join(hash))
    }

    fn run_sync_lock(&self, run_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self
            .run_sync_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(map.entry(run_id.to_owned()).or_default())
    }

    fn repo_build_lock(&self, repo_hash_key: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self
            .repo_build_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(map.entry(repo_hash_key.to_owned()).or_default())
    }

    fn register_cancel(&self, run_id: &str, token: &CancellationToken) {
        let mut map = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(run_id.to_owned())
            .or_default()
            .push(token.clone());
    }

    async fn serve_start(
        self: Arc<Self>,
        run_id: String,
        repo_key: Option<String>,
        _req: Request,
    ) -> Response {
        if self.is_closed() {
            return ndjson_status("error", "mac: host sandbox is shutting down");
        }
        if let Err(e) = self.ensure_run_dirs(&run_id, repo_key.as_deref()) {
            return ndjson_status("error", &format!("mac: prepare sandbox dirs: {e}"));
        }
        ndjson_status("ready", "")
    }

    fn ensure_run_dirs(
        &self,
        run_id: &str,
        repo_key: Option<&str>,
    ) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
        let root = self.run_root(run_id)?;
        let ws = root.join("workspace");
        let fake_home = root.join("home");
        let repo_cache = self.repo_cache_dir(run_id, repo_key)?;
        fs::create_dir_all(&ws)?;
        fs::create_dir_all(&fake_home)?;
        fs::create_dir_all(repo_cache.join("module-cache"))?;
        fs::create_dir_all(repo_cache.join("swiftpm-cache"))?;
        fs::create_dir_all(repo_cache.join("derived-data"))?;
        Ok((ws, fake_home, repo_cache))
    }

    async fn serve_plan(
        self: Arc<Self>,
        run_id: String,
        _repo_key: Option<String>,
        req: Request,
    ) -> Response {
        let dir = match self.run_root(&run_id) {
            Ok(d) => d,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let Ok(body) = axum::body::to_bytes(req.into_body(), MAC_MAX_MANIFEST_BYTES).await else {
            return http_error(
                http::StatusCode::BAD_REQUEST,
                "mac: bad plan: body too large",
            );
        };
        let plan: MacPlanReq = match decode_first(&body) {
            Ok(p) => p,
            Err(e) => {
                return http_error(
                    http::StatusCode::BAD_REQUEST,
                    &format!("mac: bad plan: {e}"),
                );
            }
        };
        let files = match clean_manifest(&plan) {
            Ok((_, files)) => files,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e),
        };
        let synced = match load_synced(&dir) {
            Ok(s) => s,
            Err(e) => return http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        let need: Vec<String> = files
            .iter()
            .filter(|f| synced.get(&f.path) != Some(*f))
            .map(|f| f.path.clone())
            .collect();
        json_response(&MacPlanResp { need })
    }

    async fn serve_upload(
        self: Arc<Self>,
        run_id: String,
        repo_key: Option<String>,
        req: Request,
    ) -> Response {
        if self.is_closed() {
            return http_error(
                http::StatusCode::SERVICE_UNAVAILABLE,
                "mac: host sandbox is shutting down",
            );
        }
        let stream = req.into_body().into_data_stream().map_err(io::Error::other);
        let mut body = BufReader::with_capacity(64 << 10, StreamReader::new(stream));
        let m = match read_mac_manifest(&mut body).await {
            Ok(m) => m,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let (root, files) = match clean_manifest(&m) {
            Ok(c) => c,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e),
        };
        let run_root = match self.run_root(&run_id) {
            Ok(d) => d,
            Err(e) => return http_error(http::StatusCode::BAD_REQUEST, &e.to_string()),
        };
        let (ws, _, _) = match self.ensure_run_dirs(&run_id, repo_key.as_deref()) {
            Ok(dirs) => dirs,
            Err(e) => return http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        let sync_lock = self.run_sync_lock(&run_id);
        let _sync_guard = sync_lock.lock().await;

        let ise = |e: String| http_error(http::StatusCode::INTERNAL_SERVER_ERROR, &e);
        let mut synced = match load_synced(&run_root) {
            Ok(s) => s,
            Err(e) => return ise(e.to_string()),
        };
        let next: HashMap<String, MacFile> =
            files.into_iter().map(|f| (f.path.clone(), f)).collect();
        let mut stale: Vec<String> = synced
            .keys()
            .filter(|p| !next.contains_key(*p) && under_mac_root(p, &root))
            .cloned()
            .collect();
        stale.sort();
        for rel in &stale {
            let target = ws.join(rel);
            if let Ok(meta) = fs::symlink_metadata(&target) {
                if meta.file_type().is_dir() {
                    let _ = fs::remove_dir_all(&target);
                } else {
                    let _ = fs::remove_file(&target);
                }
            }
            synced.remove(rel);
        }

        // Read tar payload into memory (or stream to tar -xpf - inside workspace).
        let mut tar_bytes = Vec::new();
        if let Err(e) = body.read_to_end(&mut tar_bytes).await {
            let _ = save_synced(&run_root, &synced);
            return ise(format!("mac: read upload archive: {e}"));
        }
        if !tar_bytes.is_empty() {
            let ws_clone = ws.clone();
            let extract_res =
                tokio::task::spawn_blocking(move || extract_safe_tar(&ws_clone, &tar_bytes))
                    .await
                    .unwrap_or_else(|e| Err(io::Error::other(e)));
            if let Err(e) = extract_res {
                let _ = save_synced(&run_root, &synced);
                return ise(format!("mac: extract files in host sandbox: {e}"));
            }
        }
        synced.extend(next);
        if let Err(e) = save_synced(&run_root, &synced) {
            return ise(e.to_string());
        }
        http::StatusCode::NO_CONTENT.into_response()
    }

    async fn serve_exec(
        self: Arc<Self>,
        run_id: String,
        repo_key: Option<String>,
        req: Request,
    ) -> Response {
        if self.is_closed() {
            return http_error(
                http::StatusCode::SERVICE_UNAVAILABLE,
                "mac: host sandbox is shutting down",
            );
        }
        let bad = |m: &str| http_error(http::StatusCode::BAD_REQUEST, m);
        let Ok(body) = axum::body::to_bytes(req.into_body(), 1 << 20).await else {
            return bad("mac: bad exec request: body too large");
        };
        let req: MacExecReq = match decode_first(&body) {
            Ok(r) => r,
            Err(e) => return bad(&format!("mac: bad exec request: {e}")),
        };
        if req.argv.first().is_none_or(String::is_empty) {
            return bad("mac: no command");
        }
        if is_screenshot_invocation(&req.argv) {
            return http_error(http::StatusCode::BAD_REQUEST, SANDBOX_SCREENSHOT_ERROR);
        }
        let rel_dir = match clean_mac_path(&req.dir, true) {
            Ok(d) => d,
            Err(e) => return bad(&e.to_string()),
        };
        for k in req.env.keys() {
            if k.is_empty() || k.contains(['=', '\0']) {
                return bad(&format!("mac: invalid env name {k:?}"));
            }
        }

        let (ws, fake_home, repo_cache) = match self.ensure_run_dirs(&run_id, repo_key.as_deref()) {
            Ok(dirs) => dirs,
            Err(e) => {
                return http_error(
                    http::StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("mac: prepare sandbox dirs: {e}"),
                );
            }
        };
        let cwd = if rel_dir.is_empty() {
            ws.clone()
        } else {
            ws.join(&rel_dir)
        };
        if !cwd.exists() {
            let _ = fs::create_dir_all(&cwd);
        }

        let exec_id = uuid::Uuid::new_v4().to_string();
        let tmp_dir = match self.run_root(&run_id) {
            Ok(r) => r.join("tmp").join(&exec_id),
            Err(e) => return bad(&e.to_string()),
        };
        if let Err(e) = fs::create_dir_all(&tmp_dir) {
            return http_error(
                http::StatusCode::INTERNAL_SERVER_ERROR,
                &format!("mac: create exec tmpdir: {e}"),
            );
        }

        sync_xcode_license_plist(self.cfg.host_home.as_deref(), &fake_home);
        let profile_text = match generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: ws.clone(),
            repo_cache_dir: repo_cache.clone(),
            tmp_dir: tmp_dir.clone(),
            fake_home_dir: fake_home.clone(),
            host_home_dir: self.cfg.host_home.clone(),
            darwin_user_temp_dir: host_darwin_user_temp_dir(),
        }) {
            Ok(p) => p,
            Err(e) => {
                let _ = fs::remove_dir_all(&tmp_dir);
                return http_error(
                    http::StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("mac: build seatbelt profile: {e}"),
                );
            }
        };
        let profile_path = tmp_dir.join("profile.sb");
        if let Err(e) = fs::write(&profile_path, &profile_text) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return http_error(
                http::StatusCode::INTERNAL_SERVER_ERROR,
                &format!("mac: write seatbelt profile: {e}"),
            );
        }

        let repo_lock_key = repo_cache
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&run_id)
            .to_owned();
        let build_lock = self.repo_build_lock(&repo_lock_key);

        let ctx = CancellationToken::new();
        self.register_cancel(&run_id, &ctx);
        let guard = ctx.clone().drop_guard();

        // Build scrubbed host command.
        let dev_dir = host_macos_developer_dir();
        let toolchain_dirs = dev_dir
            .as_deref()
            .map(toolchain_bin_dirs)
            .unwrap_or_default();
        let shim_dir = if self.cfg.use_seatbelt {
            stage_seatbelt_tool_shims(&fake_home, &toolchain_dirs)
        } else {
            None
        };
        let fake_home_str = fake_home.display().to_string();
        let mut env: HashMap<String, String> = HashMap::new();
        env.insert(
            "PATH".into(),
            build_sandbox_path(shim_dir.as_deref(), &toolchain_dirs),
        );
        env.insert("LANG".into(), "en_US.UTF-8".into());
        env.insert("HOME".into(), fake_home_str.clone());
        // Apple CoreFoundation/Foundation (NSHomeDirectory) ignores $HOME and
        // reads getpwuid()->pw_dir unless CFFIXED_USER_HOME is set, which
        // otherwise causes SwiftPM and xcodebuild to hit Seatbelt denials under
        // host ~/Library/Caches and ~/Library/Developer/Xcode/DerivedData.
        env.insert("CFFIXED_USER_HOME".into(), fake_home_str);
        env.insert("TMPDIR".into(), tmp_dir.display().to_string());
        env.insert("VESPER_MAC_SANDBOX".into(), "1".into());
        env.insert(
            "CLANG_MODULE_CACHE_PATH".into(),
            repo_cache.join("module-cache").display().to_string(),
        );
        env.insert(
            "SWIFT_MODULE_CACHE".into(),
            repo_cache.join("module-cache").display().to_string(),
        );
        env.insert(
            "SWIFTPM_CACHE_PATH".into(),
            repo_cache.join("swiftpm-cache").display().to_string(),
        );
        env.insert(
            "SWIFTPM_MODULECACHE_OVERRIDE".into(),
            repo_cache.join("module-cache").display().to_string(),
        );
        if let Some(dev_dir) = dev_dir {
            env.insert("DEVELOPER_DIR".into(), dev_dir.display().to_string());
        }
        for (k, v) in req.env {
            env.insert(k, v);
        }

        let use_seatbelt = self.cfg.use_seatbelt;
        let sb_bin = self.cfg.sandbox_exec_bin.clone();
        let exec_timeout = self.cfg.exec_timeout;
        let argv = req.argv;

        let (wr, rd) = tokio::io::duplex(64 << 10);
        let sw = Arc::new(SyncWriter::new(wr));

        tokio::spawn(async move {
            let _repo_guard = build_lock.lock().await;
            let exit = run_sandboxed_command(
                use_seatbelt,
                &sb_bin,
                &profile_path,
                &argv,
                &cwd,
                &env,
                exec_timeout,
                &ctx,
                &sw,
            )
            .await;
            let _ = write_json_frame(&sw, FRAME_EXEC_EXIT, 0, &exit).await;
            let _ = fs::remove_dir_all(&tmp_dir);
        });

        let mut resp = Response::new(Body::from_stream(GuardedStream {
            inner: ReaderStream::new(rd),
            _guard: guard,
        }));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/octet-stream"),
        );
        resp
    }

    async fn serve_pull(
        self: Arc<Self>,
        run_id: String,
        _repo_key: Option<String>,
        req: Request,
    ) -> Response {
        let bad = |m: &str| http_error(http::StatusCode::BAD_REQUEST, m);
        let Ok(body) = axum::body::to_bytes(req.into_body(), 1 << 20).await else {
            return bad("mac: bad pull request: body too large");
        };
        let req: MacPullReq = match decode_first(&body) {
            Ok(r) => r,
            Err(e) => return bad(&format!("mac: bad pull request: {e}")),
        };
        if req.paths.is_empty() {
            return bad("mac: nothing to pull");
        }
        let ws = match self.run_workspace(&run_id) {
            Ok(w) => w,
            Err(e) => return bad(&e.to_string()),
        };
        let mut argv: Vec<String> = vec!["tar".into(), "-cf".into(), "-".into()];
        for p in &req.paths {
            match clean_mac_path(p, false) {
                Ok(c) => argv.push(format!("./{c}")),
                Err(e) => return bad(&e.to_string()),
            }
        }
        let ctx = CancellationToken::new();
        let guard = ctx.clone().drop_guard();
        let (wr, rd) = tokio::io::duplex(64 << 10);
        let sw = Arc::new(SyncWriter::new(wr));
        let mut env = HashMap::new();
        env.insert("PATH".into(), SANDBOX_DEFAULT_PATH.into());

        tokio::spawn(async move {
            let exit = run_sandboxed_command(
                false,
                Path::new(""),
                Path::new(""),
                &argv,
                &ws,
                &env,
                Some(Duration::from_secs(60)),
                &ctx,
                &sw,
            )
            .await;
            let _ = write_json_frame(&sw, FRAME_EXEC_EXIT, 0, &exit).await;
        });

        let mut resp = Response::new(Body::from_stream(GuardedStream {
            inner: ReaderStream::new(rd),
            _guard: guard,
        }));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("application/octet-stream"),
        );
        resp
    }

    async fn serve_agent_log(
        self: Arc<Self>,
        run_id: String,
        repo_key: Option<String>,
        _req: Request,
    ) -> Response {
        let ws = self
            .run_workspace(&run_id)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let cache = self
            .repo_cache_dir(&run_id, repo_key.as_deref())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let text = format!(
            "mac: running in host sandbox-exec mode\nworkspace: {ws}\nrepo_cache: {cache}\n"
        );
        let mut resp = Response::new(Body::from(text));
        resp.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        resp
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_sandboxed_command(
    use_seatbelt: bool,
    sandbox_exec_bin: &Path,
    profile_path: &Path,
    argv: &[String],
    cwd: &Path,
    env: &HashMap<String, String>,
    timeout: Option<Duration>,
    ctx: &CancellationToken,
    sw: &Arc<SyncWriter<tokio::io::DuplexStream>>,
) -> ExecExit {
    let mut cmd = if use_seatbelt {
        let mut c = Command::new(sandbox_exec_bin);
        c.arg("-f").arg(profile_path).arg("--").args(argv);
        c
    } else {
        let Some((prog, args)) = argv.split_first() else {
            return ExecExit {
                code: -1,
                error: "mac: no command".into(),
                ..ExecExit::default()
            };
        };
        let mut c = Command::new(prog);
        c.args(args);
        c
    };

    cmd.current_dir(cwd)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ExecExit {
                code: -1,
                error: format!("mac: spawn host sandbox command: {e}"),
                ..ExecExit::default()
            };
        }
    };

    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let pump_out = {
        let sw = Arc::clone(sw);
        async move {
            let Some(mut src) = stdout else { return };
            let mut buf = vec![0u8; 32 << 10];
            loop {
                match src.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        let f = Frame::new(FRAME_STDOUT, 0, Bytes::copy_from_slice(&buf[..n]));
                        if sw.write_frame(&f).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    };
    let pump_err = {
        let sw = Arc::clone(sw);
        async move {
            let Some(mut src) = stderr else { return };
            let mut buf = vec![0u8; 32 << 10];
            loop {
                match src.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        let f = Frame::new(FRAME_STDERR, 0, Bytes::copy_from_slice(&buf[..n]));
                        if sw.write_frame(&f).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    };

    let outcome = {
        let wait_all = async {
            let (status, (), ()) = tokio::join!(child.wait(), pump_out, pump_err);
            status
        };
        match timeout {
            Some(limit) => tokio::select! {
                res = wait_all => Ok(res),
                () = ctx.cancelled() => {
                    kill_process_group(pid);
                    Err("cancelled")
                }
                () = tokio::time::sleep(limit) => {
                    kill_process_group(pid);
                    Err("timeout")
                }
            },
            None => tokio::select! {
                res = wait_all => Ok(res),
                () = ctx.cancelled() => {
                    kill_process_group(pid);
                    Err("cancelled")
                }
            },
        }
    };

    if outcome.is_err() {
        // Reap the killed process group leader immediately so no zombie lingers.
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }

    match outcome {
        Ok(Ok(status)) => {
            let code = i64::from(status.code().unwrap_or(-1));
            ExecExit {
                code,
                ..ExecExit::default()
            }
        }
        Ok(Err(e)) => ExecExit {
            code: -1,
            error: format!("mac: wait host sandbox command: {e}"),
            ..ExecExit::default()
        },
        Err("timeout") => ExecExit {
            code: -1,
            error: "mac: command timed out in host sandbox".into(),
            ..ExecExit::default()
        },
        Err(_) => ExecExit {
            code: -1,
            error: "mac: command cancelled".into(),
            ..ExecExit::default()
        },
    }
}

#[cfg(unix)]
fn kill_process_group(pid: Option<u32>) {
    if let Some(p) = pid
        && let Ok(pgid) = i32::try_from(p)
        && pgid > 0
    {
        // SAFETY: `killpg` sends SIGKILL to the process group we created via
        // `process_group(0)`.
        unsafe {
            libc::killpg(pgid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: Option<u32>) {}

/// Detects `mac --screenshot` (which sends `/bin/sh -c ... screencapture ...`)
/// or direct `screencapture` invocations so host sandbox mode refuses them
/// cleanly instead of touching the user's live desktop.
pub fn is_screenshot_invocation(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let prog = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first.as_str());
    if prog == "screencapture" {
        return true;
    }
    if matches!(prog, "sh" | "bash" | "zsh")
        && argv.get(1).is_some_and(|a| a == "-c")
        && argv
            .get(2)
            .is_some_and(|script| script.contains("screencapture"))
    {
        return true;
    }
    false
}

/// Computes a deterministic 16-byte hex hash identifying a repo's build cache.
pub fn repo_cache_hash(repo_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(repo_key.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..16])
}

/// Safely extracts an uploaded tar archive into `dst_root`, rejecting absolute
/// paths, `..` traversal, and symlinks pointing outside `dst_root`.
fn extract_safe_tar(dst_root: &Path, tar_bytes: &[u8]) -> io::Result<()> {
    let mut archive = tar::Archive::new(std::io::Cursor::new(tar_bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let rel = entry.path()?.into_owned();
        if rel.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tar archive contains absolute path",
            ));
        }
        for comp in rel.components() {
            if matches!(
                comp,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "tar archive contains path traversal",
                ));
            }
        }
        let target = dst_root.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        // Remove existing file/symlink at target before unpacking so a replaced
        // entry never follows an old symlink.
        if let Ok(meta) = fs::symlink_metadata(&target)
            && !meta.file_type().is_dir()
        {
            let _ = fs::remove_file(&target);
        }
        entry.unpack(&target)?;
    }
    Ok(())
}

type HandlerFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>;

struct GuardedStream<S> {
    inner: S,
    _guard: DropGuard,
}

impl<S: Stream + Unpin> Stream for GuardedStream<S> {
    type Item = S::Item;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.inner).poll_next(cx)
    }
}

fn ndjson_status(status: &str, message: &str) -> Response {
    let mut b = serde_json::to_vec(&MacStatus {
        status: status.into(),
        message: message.into(),
    })
    .unwrap_or_default();
    b.push(b'\n');
    let mut resp = Response::new(Body::from(b));
    resp.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/x-ndjson"),
    );
    resp
}

fn http_error(status: http::StatusCode, msg: &str) -> Response {
    (
        status,
        [(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!("{msg}\n"),
    )
        .into_response()
}

fn json_response<T: serde::Serialize>(v: &T) -> Response {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    resp
}

fn decode_first<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(body);
    T::deserialize(&mut de)
}

fn clean_manifest(m: &MacManifest) -> Result<(String, Vec<MacFile>), String> {
    let root = clean_mac_path(&m.root, true).map_err(|e| format!("mac: root: {e}"))?;
    let mut out = Vec::with_capacity(m.files.len());
    for f in &m.files {
        let p = clean_mac_path(&f.path, false).map_err(|e| format!("mac: {}: {e}", f.path))?;
        if !under_mac_root(&p, &root) {
            return Err(format!("mac: {} is outside root {:?}", f.path, m.root));
        }
        out.push(MacFile {
            path: p,
            size: f.size,
            mode: f.mode,
            mtime_ns: f.mtime_ns,
        });
    }
    Ok((root, out))
}

fn under_mac_root(p: &str, root: &str) -> bool {
    root.is_empty() || p == root || p.starts_with(&format!("{root}/"))
}

fn load_synced(dir: &Path) -> io::Result<HashMap<String, MacFile>> {
    let path = dir.join(SANDBOX_SYNCED_FILE);
    let data = match fs::read(&path) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&data).or_else(|_| Ok(HashMap::new()))
}

fn save_synced(dir: &Path, synced: &HashMap<String, MacFile>) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let data = serde_json::to_vec(synced).map_err(io::Error::other)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join(format!("{SANDBOX_SYNCED_FILE}.{ts}.tmp"));
    fs::write(&tmp, data)?;
    fs::rename(&tmp, dir.join(SANDBOX_SYNCED_FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use tower::ServiceExt as _;
    use vesper_guest_proto::{read_frame, write_mac_manifest};

    use crate::engine::mac_backend::{MacBackend, MacBackendRouter, MacOsMode};

    fn test_sandbox(dir: &Path) -> Arc<HostSandboxMac> {
        HostSandboxMac::new(HostSandboxMacConfig {
            state_dir: dir.to_path_buf(),
            host_home: Some(PathBuf::from("/Users/testuser")),
            use_seatbelt: false,
            ..HostSandboxMacConfig::default()
        })
    }

    #[test]
    fn seatbelt_profile_denies_network_and_sensitive_home_paths_and_rejects_injection() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        let cache = tmp.path().join("cache");
        let exec_tmp = tmp.path().join("tmp");
        let fake_home = tmp.path().join("home");
        for d in [&ws, &cache, &exec_tmp, &fake_home] {
            fs::create_dir_all(d).expect("mkdir");
        }
        let profile = generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: ws.clone(),
            repo_cache_dir: cache.clone(),
            tmp_dir: exec_tmp.clone(),
            fake_home_dir: fake_home.clone(),
            host_home_dir: Some(PathBuf::from("/Users/alice")),
            darwin_user_temp_dir: Some(PathBuf::from("/private/var/folders/qx/abc123/T/")),
        })
        .expect("generate profile");

        assert!(profile.contains("(version 1)"));
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains("(literal \"/var\")"));
        assert!(profile.contains("(subpath \"/private/var/select\")"));
        assert!(profile.contains("(subpath \"/var/select\")"));
        assert!(profile.contains("(global-name \"com.apple.cfprefsd.daemon\")"));
        assert!(!profile.contains("com.apple.cfprefsd.agent"));
        assert!(profile.contains("(literal \"/Library/Preferences/com.apple.dt.Xcode.plist\")"));
        assert!(profile.contains("(subpath \"/private/var/folders/qx/abc123/T\")"));
        assert!(
            !profile.contains("[."),
            "Seatbelt POSIX ERE rejects '[.' as an unterminated collating element"
        );
        assert!(
            !profile.contains("-]"),
            "Seatbelt libsandbox rejects trailing '-]' in bracket expressions as an unterminated range"
        );
        assert!(profile.contains("/Users/alice/.ssh"));
        assert!(profile.contains("/Users/alice/.aws"));
        assert!(profile.contains("/Users/alice/Library/Keychains"));
        assert!(profile.contains("/Users/alice/Library/Application Support/vesper-desktop"));
        assert!(profile.contains("(allow file-write*"));

        // Seatbelt evaluates rules last-match-wins: when state_dir lives under
        // ~/Library/Application Support/vesper-desktop (production layout), the
        // per-run sandbox read/write allow rules and literal ancestor metadata
        // rules MUST come AFTER the vesper-desktop deny block so the run can
        // read/write its own workspace and call getcwd(3) while sibling paths
        // in vesper-desktop remain denied.
        let prod_ws = PathBuf::from(
            "/Users/alice/Library/Application Support/vesper-desktop/vm/mac-sandbox/runs/r1/workspace",
        );
        let prod_cache = PathBuf::from(
            "/Users/alice/Library/Application Support/vesper-desktop/vm/mac-sandbox/repos/repo1",
        );
        let prod_tmp = PathBuf::from(
            "/Users/alice/Library/Application Support/vesper-desktop/vm/mac-sandbox/runs/r1/tmp/e1",
        );
        let prod_home = PathBuf::from(
            "/Users/alice/Library/Application Support/vesper-desktop/vm/mac-sandbox/runs/r1/home",
        );
        let prod_profile = generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: prod_ws.clone(),
            repo_cache_dir: prod_cache,
            tmp_dir: prod_tmp,
            fake_home_dir: prod_home,
            host_home_dir: Some(PathBuf::from("/Users/alice")),
            darwin_user_temp_dir: None,
        })
        .expect("generate production-layout profile");

        assert!(
            !prod_profile.contains("[."),
            "Seatbelt POSIX ERE rejects '[.' as an unterminated collating element"
        );

        let deny_pos = prod_profile
            .find("(deny file-read* file-write*")
            .expect("deny block present");
        let meta_pos = prod_profile
            .find("(literal \"/Users/alice/Library/Application Support/vesper-desktop\")")
            .expect("ancestor metadata literal present");
        let ws_allow_pos = prod_profile
            .find(&format!("(subpath \"{}\")", prod_ws.display()))
            .expect("workspace allow present");
        assert!(
            deny_pos < meta_pos && meta_pos < ws_allow_pos,
            "workspace read/write carve-out and ancestor metadata must appear after vesper-desktop deny:\n{prod_profile}"
        );

        // Path with quote or newline must be rejected to prevent S-expression injection.
        let bad = generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: PathBuf::from("/tmp/evil\") (allow network*"),
            repo_cache_dir: cache.clone(),
            tmp_dir: exec_tmp.clone(),
            fake_home_dir: fake_home.clone(),
            host_home_dir: None,
            darwin_user_temp_dir: None,
        });
        assert!(bad.is_err(), "quotes in sandbox path must be rejected");

        let bad_darwin_tmp = generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: ws,
            repo_cache_dir: cache,
            tmp_dir: exec_tmp,
            fake_home_dir: fake_home,
            host_home_dir: None,
            darwin_user_temp_dir: Some(PathBuf::from("/var/folders/x\") (allow network*")),
        });
        assert!(
            bad_darwin_tmp.is_err(),
            "quotes in darwin_user_temp_dir must be rejected"
        );
    }

    #[test]
    fn extract_xcode_license_xml_keeps_only_public_license_keys() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>DVTDeveloperAccountEmail</key>
  <string>alice@example.com</string>
  <key>IDELastGMLicenseAgreedTo</key>
  <string>EA1972</string>
  <key>IDEXcodeVersionForAgreedToGMLicense</key>
  <string>16.4</string>
  <key>NestedDict</key>
  <dict>
    <key>IDELastBetaLicenseAgreedTo</key>
    <string>SHOULD_NOT_LEAK_NESTED</string>
  </dict>
  <key>IDERecentWorkspacePaths</key>
  <array><string>/Users/alice/secret-project</string></array>
</dict>
</plist>"#;
        let filtered = extract_xcode_license_xml(xml).expect("license keys extracted");
        assert!(filtered.contains("<key>IDELastGMLicenseAgreedTo</key>"));
        assert!(filtered.contains("<string>EA1972</string>"));
        assert!(filtered.contains("<key>IDEXcodeVersionForAgreedToGMLicense</key>"));
        assert!(filtered.contains("<string>16.4</string>"));
        assert!(!filtered.contains("alice@example.com"));
        assert!(!filtered.contains("secret-project"));
        assert!(!filtered.contains("SHOULD_NOT_LEAK_NESTED"));
        assert!(
            extract_xcode_license_xml(
                "<plist><dict><key>Other</key><string>x</string></dict></plist>"
            )
            .is_none()
        );
    }

    #[test]
    fn screenshot_detection_catches_vesper_mac_and_direct_screencapture() {
        assert!(is_screenshot_invocation(&[
            "/usr/sbin/screencapture".into(),
            "-x".into(),
            "shot.png".into()
        ]));
        assert!(is_screenshot_invocation(&[
            "/bin/sh".into(),
            "-c".into(),
            "screencapture -x -t png \"$1\"".into(),
            "sh".into(),
            "shot.png".into(),
        ]));
        assert!(!is_screenshot_invocation(&["swift".into(), "test".into(),]));
    }

    #[tokio::test]
    async fn sandbox_http_roundtrip_start_plan_upload_exec_pull_and_screenshot_refusal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sb = test_sandbox(tmp.path());
        let app = sb.handler("run-123", Some("github.com/acme/app"));

        // 1. /v1/start returns ready immediately.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_START)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::OK);
        let start_bytes = axum::body::to_bytes(resp.into_body(), 1 << 16)
            .await
            .unwrap();
        let status: MacStatus =
            serde_json::from_slice(start_bytes.trim_ascii_end()).expect("status json");
        assert_eq!(status.status, "ready");

        // 2. /v1/sync/plan reports new file needed.
        let manifest = MacManifest {
            root: String::new(),
            files: vec![MacFile {
                path: "hello.txt".into(),
                size: 5,
                mode: 0o644,
                mtime_ns: 1_700_000_000_000_000_000,
            }],
        };
        let plan_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_PLAN)
                    .body(Body::from(serde_json::to_vec(&manifest).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(plan_resp.status(), http::StatusCode::OK);
        let plan: MacPlanResp = serde_json::from_slice(
            &axum::body::to_bytes(plan_resp.into_body(), 1 << 16)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(plan.need, vec!["hello.txt"]);

        // 3. /v1/sync/upload extracts tar into staging workspace.
        let mut upload_payload = Vec::new();
        write_mac_manifest(&mut upload_payload, &manifest)
            .await
            .unwrap();
        {
            let mut tar_buf = Vec::new();
            let mut builder = tar::Builder::new(&mut tar_buf);
            let mut header = tar::Header::new_gnu();
            header.set_size(5);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "hello.txt", &b"hello"[..])
                .unwrap();
            builder.finish().unwrap();
            drop(builder);
            upload_payload.extend_from_slice(&tar_buf);
        }
        let upload_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_UPLOAD)
                    .body(Body::from(upload_payload))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(upload_resp.status(), http::StatusCode::NO_CONTENT);

        // 4. /v1/exec runs command inside staged workspace and writes an output file.
        let exec_req = MacExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "cat hello.txt && printf '%s' '-out' > result.txt && printf '%s' \"$TEST_FLAG\""
                    .into(),
            ],
            dir: String::new(),
            env: [("TEST_FLAG".into(), ":ok".into())].into_iter().collect(),
        };
        let exec_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::from(serde_json::to_vec(&exec_req).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(exec_resp.status(), http::StatusCode::OK);
        let raw_frames = axum::body::to_bytes(exec_resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let mut cursor = std::io::Cursor::new(raw_frames.as_ref());
        let mut stdout = Vec::new();
        let mut exit_code = None;
        while let Ok(frame) = read_frame(&mut cursor).await {
            match frame.frame_type {
                FRAME_STDOUT => stdout.extend_from_slice(&frame.data),
                FRAME_EXEC_EXIT => {
                    let ex: ExecExit = serde_json::from_slice(&frame.data).unwrap();
                    exit_code = Some(ex.code);
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(exit_code, Some(0));
        assert_eq!(String::from_utf8_lossy(&stdout), "hello:ok");

        // 5. /v1/pull streams result.txt back as a tar archive.
        let pull_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_PULL)
                    .body(Body::from(
                        serde_json::to_vec(&MacPullReq {
                            paths: vec!["result.txt".into()],
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pull_resp.status(), http::StatusCode::OK);
        let pull_frames = axum::body::to_bytes(pull_resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let mut pull_cur = std::io::Cursor::new(pull_frames.as_ref());
        let mut tar_out = Vec::new();
        while let Ok(frame) = read_frame(&mut pull_cur).await {
            if frame.frame_type == FRAME_STDOUT {
                tar_out.extend_from_slice(&frame.data);
            } else if frame.frame_type == FRAME_EXEC_EXIT {
                break;
            }
        }
        let mut archive = tar::Archive::new(std::io::Cursor::new(tar_out));
        let mut pulled = String::new();
        for entry in archive.entries().unwrap() {
            let mut e = entry.unwrap();
            if e.path().unwrap().to_string_lossy().ends_with("result.txt") {
                std::io::Read::read_to_string(&mut e, &mut pulled).unwrap();
            }
        }
        assert_eq!(pulled, "-out");

        // 6. --screenshot / screencapture is explicitly refused in sandbox mode.
        let shot_req = MacExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "screencapture -x shot.png".into(),
            ],
            ..Default::default()
        };
        let shot_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::from(serde_json::to_vec(&shot_req).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(shot_resp.status(), http::StatusCode::BAD_REQUEST);
        let shot_msg = String::from_utf8_lossy(
            &axum::body::to_bytes(shot_resp.into_body(), 1 << 16)
                .await
                .unwrap(),
        )
        .into_owned();
        assert!(shot_msg.contains("not supported in host sandbox-exec mode"));

        // 7. Untrusted repository (allow_host_sandbox = false) is refused.
        let router = MacBackendRouter::new(MacOsMode::Sandbox, Some(sb.clone()));
        let untrusted_app = router.handler("run-123", Some("github.com/thirdparty/repo"), false);
        let denied_resp = untrusted_app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::from(serde_json::to_vec(&exec_req).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied_resp.status(), http::StatusCode::FORBIDDEN);

        // 8. remove_run cleans up staging directory.
        sb.remove_run("run-123").await;
        assert!(!sb.run_root("run-123").unwrap().exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sandbox_cancel_kills_entire_process_group_including_grandchildren() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sb = test_sandbox(tmp.path());
        let app = sb.handler("run-killpg", Some("github.com/acme/killpg"));
        let pid_file = tmp.path().join("grandchild.pid");

        // Spawn a background grandchild (`sleep 60`) in the same process group
        // and record its PID so we can assert `killpg(SIGKILL)` kills it too.
        let script = format!("sleep 60 & echo $! > '{}' ; wait", pid_file.display());
        let exec_req = MacExecReq {
            argv: vec!["/bin/sh".into(), "-c".into(), script],
            ..Default::default()
        };
        let app_c = app.clone();
        let exec_task = tokio::spawn(async move {
            let resp = app_c
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(MAC_PATH_EXEC)
                        .body(Body::from(serde_json::to_vec(&exec_req).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap()
        });

        // Wait until the grandchild PID file appears.
        let mut grandchild_pid: Option<i32> = None;
        for _ in 0..100 {
            if let Ok(raw) = std::fs::read_to_string(&pid_file)
                && let Ok(p) = raw.trim().parse::<i32>()
                && p > 0
            {
                grandchild_pid = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let gpid = grandchild_pid.expect("grandchild pid should be recorded");

        // Cancel the run via HostSandboxMac::stop -> triggers ctx.cancel() -> killpg(SIGKILL).
        sb.stop("run-killpg").await;
        let frames = tokio::time::timeout(Duration::from_secs(5), exec_task)
            .await
            .expect("exec should terminate promptly after stop")
            .expect("join");
        let mut saw_cancel_exit = false;
        let mut cur = std::io::Cursor::new(frames.as_ref());
        while let Ok(f) = read_frame(&mut cur).await {
            if f.frame_type == FRAME_EXEC_EXIT {
                let ex: ExecExit = serde_json::from_slice(&f.data).unwrap();
                assert_ne!(ex.code, 0);
                assert!(
                    ex.error.contains("cancelled"),
                    "unexpected error: {}",
                    ex.error
                );
                saw_cancel_exit = true;
            }
        }
        assert!(
            saw_cancel_exit,
            "expected FRAME_EXEC_EXIT after cancellation"
        );

        // Verify grandchild is dead (kill(gpid, 0) fails with ESRCH within 1s).
        let mut dead = false;
        for _ in 0..50 {
            let rc = unsafe { libc::kill(gpid, 0) };
            if rc != 0 {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            dead,
            "grandchild pid {gpid} survived process-group cancellation"
        );
    }

    #[cfg(unix)]
    #[test]
    fn seatbelt_tool_shims_inject_disable_sandbox_and_bypass_xcrun() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dev_dir = tmp.path().join("Xcode's Dev/Contents/Developer");
        let tc_bin = dev_dir.join("Toolchains/XcodeDefault.xctoolchain/usr/bin");
        let dev_bin = dev_dir.join("usr/bin");
        let fake_home = tmp.path().join("fake home");
        fs::create_dir_all(&tc_bin).expect("mkdir tc_bin");
        fs::create_dir_all(&dev_bin).expect("mkdir dev_bin");
        fs::create_dir_all(&fake_home).expect("mkdir fake_home");

        write_executable_script(
            &tc_bin.join("swift"),
            "#!/bin/sh\nprintf 'SWIFT:%s\\n' \"$*\"\n",
        )
        .expect("write fake swift");
        write_executable_script(
            &dev_bin.join("xcodebuild"),
            "#!/bin/sh\nprintf 'XCODEBUILD:%s\\n' \"$*\"\n",
        )
        .expect("write fake xcodebuild");

        let dirs = toolchain_bin_dirs(&dev_dir);
        assert_eq!(dirs, vec![tc_bin.clone(), dev_bin.clone()]);

        let shim_dir =
            stage_seatbelt_tool_shims(&fake_home, &dirs).expect("shims staged in fake_home/bin");
        assert_eq!(shim_dir, fake_home.join("bin"));

        let path = build_sandbox_path(Some(&shim_dir), &dirs);
        assert!(path.starts_with(&format!("{}:", shim_dir.display())));
        let tc_pos = path.find(&tc_bin.display().to_string()).expect("tc_bin");
        let usr_pos = path.find("/usr/bin:").expect("default /usr/bin");
        assert!(
            tc_pos < usr_pos,
            "toolchain usr/bin must precede /usr/bin to bypass /usr/bin/xcrun"
        );

        let run_shim = |bin: &str, args: &[&str]| -> String {
            let out = std::process::Command::new(shim_dir.join(bin))
                .args(args)
                .output()
                .expect("run shim");
            assert!(out.status.success(), "{bin} failed: {:?}", out.stderr);
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };

        // swift non-SwiftPM invocations pass through untouched.
        assert_eq!(run_shim("swift", &["--version"]), "SWIFT:--version");
        // SwiftPM subcommands automatically get --disable-sandbox.
        assert_eq!(
            run_shim("swift", &["build", "--target", "VesperCore"]),
            "SWIFT:build --disable-sandbox --target VesperCore"
        );
        assert_eq!(
            run_shim("swift", &["test", "--filter", "SmokeTests"]),
            "SWIFT:test --disable-sandbox --filter SmokeTests"
        );
        assert_eq!(
            run_shim("swift", &["package", "--package-path", "macos", "describe"]),
            "SWIFT:package --disable-sandbox --package-path macos describe"
        );
        // Existing --disable-sandbox or --help/--version skips injection.
        assert_eq!(
            run_shim("swift", &["test", "--disable-sandbox", "--filter", "Bar"]),
            "SWIFT:test --disable-sandbox --filter Bar"
        );
        assert_eq!(
            run_shim("swift", &["package", "--help"]),
            "SWIFT:package --help"
        );

        // xcodebuild gets `=`-syntax SwiftPM + swiftc + script sandbox overrides unless skipped.
        assert_eq!(
            run_shim("xcodebuild", &["-project", "App.xcodeproj", "build"]),
            "XCODEBUILD:-IDEPackageSupportDisableManifestSandbox=YES -IDEPackageSupportDisablePluginExecutionSandbox=YES -project App.xcodeproj build SWIFTC_DISABLE_SANDBOX=YES ENABLE_USER_SCRIPT_SANDBOXING=NO"
        );
        assert_eq!(run_shim("xcodebuild", &["-version"]), "XCODEBUILD:-version");
        assert_eq!(
            run_shim("xcodebuild", &["-showsdks"]),
            "XCODEBUILD:-showsdks"
        );
        assert_eq!(
            run_shim(
                "xcodebuild",
                &[
                    "-IDEPackageSupportDisableManifestSandbox=NO",
                    "-project",
                    "App.xcodeproj",
                    "SWIFTC_DISABLE_SANDBOX=NO",
                ]
            ),
            "XCODEBUILD:-IDEPackageSupportDisablePluginExecutionSandbox=YES -IDEPackageSupportDisableManifestSandbox=NO -project App.xcodeproj SWIFTC_DISABLE_SANDBOX=NO ENABLE_USER_SCRIPT_SANDBOXING=NO"
        );
    }

    #[tokio::test]
    async fn serve_exec_sets_cffixed_user_home_and_vesper_mac_sandbox_env() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sb = test_sandbox(tmp.path());
        let app = sb.handler("env-test-run", Some("github.com/acme/env"));

        let req = MacExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "printf 'HOME=%s\\nCF=%s\\nSB=%s\\n' \"$HOME\" \"$CFFIXED_USER_HOME\" \"$VESPER_MAC_SANDBOX\""
                    .into(),
            ],
            ..Default::default()
        };
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(MAC_PATH_EXEC)
                    .body(Body::from(serde_json::to_vec(&req).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), http::StatusCode::OK);
        let frames = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let mut stdout = String::new();
        let mut cur = std::io::Cursor::new(frames.as_ref());
        while let Ok(f) = read_frame(&mut cur).await {
            if f.frame_type == FRAME_STDOUT {
                stdout.push_str(&String::from_utf8_lossy(&f.data));
            }
        }
        let mut home = String::new();
        let mut cf = String::new();
        let mut sb_flag = String::new();
        for line in stdout.lines() {
            if let Some(v) = line.strip_prefix("HOME=") {
                home = v.to_owned();
            } else if let Some(v) = line.strip_prefix("CF=") {
                cf = v.to_owned();
            } else if let Some(v) = line.strip_prefix("SB=") {
                sb_flag = v.to_owned();
            }
        }
        assert!(!home.is_empty(), "HOME must be set:\n{stdout}");
        assert_eq!(
            cf, home,
            "CFFIXED_USER_HOME must equal sandbox HOME so Foundation/SwiftPM/xcodebuild stay in fake_home"
        );
        assert_eq!(sb_flag, "1");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_sandbox_exec_compiles_profile_with_darwin_user_temp_block() {
        if !Path::new(SANDBOX_EXEC_BIN).is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let ws = tmp.path().join("ws");
        let cache = tmp.path().join("cache");
        let exec_tmp = tmp.path().join("tmp");
        let fake_home = tmp.path().join("home");
        let darwin_tmp = tmp.path().join("darwin-user-temp");
        for d in [&ws, &cache, &exec_tmp, &fake_home, &darwin_tmp] {
            fs::create_dir_all(d).expect("mkdir");
        }
        let profile = generate_seatbelt_profile(&SeatbeltPaths {
            workspace_dir: ws,
            repo_cache_dir: cache,
            tmp_dir: exec_tmp,
            fake_home_dir: fake_home,
            host_home_dir: std::env::var_os("HOME").map(PathBuf::from),
            darwin_user_temp_dir: Some(darwin_tmp.clone()),
        })
        .expect("generate seatbelt profile");
        let canon = canonical_or_clean(&darwin_tmp).expect("canon");
        assert!(profile.contains(&format!("(subpath \"{}\")", canon.display())));
        assert!(!profile.contains("[."));

        let out = std::process::Command::new(SANDBOX_EXEC_BIN)
            .arg("-p")
            .arg(&profile)
            .arg("/usr/bin/true")
            .output()
            .expect("spawn sandbox-exec");
        assert!(
            out.status.success(),
            "sandbox-exec rejected generated profile (status {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_seatbelt_blocks_network_and_host_home_and_allows_workspace_write() {
        if !Path::new(SANDBOX_EXEC_BIN).is_file() {
            return;
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let sb = HostSandboxMac::new(HostSandboxMacConfig {
            state_dir: tmp.path().to_path_buf(),
            use_seatbelt: true,
            exec_timeout: Some(Duration::from_secs(15)),
            ..HostSandboxMacConfig::default()
        });
        let app = sb.handler("macos-sec-test", Some("github.com/acme/sec"));

        let run_exec = |cmd: &str| {
            let app = app.clone();
            let cmd = cmd.to_owned();
            async move {
                let req = MacExecReq {
                    argv: vec!["/bin/sh".into(), "-c".into(), cmd],
                    ..Default::default()
                };
                let resp = app
                    .oneshot(
                        Request::builder()
                            .method(Method::POST)
                            .uri(MAC_PATH_EXEC)
                            .body(Body::from(serde_json::to_vec(&req).unwrap()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let frames = axum::body::to_bytes(resp.into_body(), 1 << 20)
                    .await
                    .unwrap();
                let mut cur = std::io::Cursor::new(frames.as_ref());
                while let Ok(f) = read_frame(&mut cur).await {
                    if f.frame_type == FRAME_EXEC_EXIT {
                        let ex: ExecExit = serde_json::from_slice(&f.data).unwrap();
                        return ex.code;
                    }
                }
                -1
            }
        };

        // Positive: reading/writing inside workspace, getcwd(3), and /var/select
        // resolution (used by /bin/sh and xcrun/xcode-select) succeed.
        assert_eq!(
            run_exec("pwd >/dev/null && echo ok > inside.txt && cat inside.txt").await,
            0
        );
        if Path::new("/var/select/developer_dir").exists() {
            assert_eq!(
                run_exec("xcode-select -p >/dev/null").await,
                0,
                "xcode-select must resolve /var/select/developer_dir inside Seatbelt sandbox"
            );
        }
        if Path::new("/usr/bin/swift").is_file() {
            assert_eq!(
                run_exec("swift --version >/dev/null && /usr/bin/swift --version >/dev/null").await,
                0,
                "both direct toolchain swift and /usr/bin/swift (xcrun) must succeed inside Seatbelt sandbox"
            );
        }

        // Negative 1: outbound network must fail.
        assert_ne!(
            run_exec("curl -sS --max-time 2 https://example.com >/dev/null 2>&1").await,
            0,
            "network access must be denied inside Seatbelt sandbox"
        );

        // Negative 2: reading host ~/.ssh or writing /tmp/outside must fail.
        if let Some(real_home) = std::env::var_os("HOME") {
            let ssh_dir = PathBuf::from(real_home).join(".ssh");
            if ssh_dir.exists() {
                assert_ne!(
                    run_exec(&format!("ls {:?}", ssh_dir)).await,
                    0,
                    "reading host ~/.ssh must be denied inside Seatbelt sandbox"
                );
            }
        }
        assert_ne!(
            run_exec("touch /tmp/vesper-seatbelt-escape-test").await,
            0,
            "writing outside staging/cache/TMPDIR must be denied"
        );
    }
}
