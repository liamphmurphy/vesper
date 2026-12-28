//! Plan mode's write guard: a Plan mode turn whose writes the OS holds may
//! run shell commands, because nothing they do can change the person's work.
//!
//! | Sandbox | How the checkout is held |
//! |---|---|
//! | [`NodeSandboxMode::Contained`] | the checkout is granted read-only instead of read-write ([`crate::contained`]) |
//! | [`NodeSandboxMode::Process`] on macOS | `sandbox-exec` with [`seatbelt_profile`]: file writes only to scratch, temp and harness state |
//! | anything else | not guarded: the turn keeps its read-only tools and no shell |
//!
//! The node advertises what it guards
//! ([`vesper_node_proto::plan_write_guard_capability`]) and the control
//! plane's tool policy lets a Plan turn's shell calls through only on a node
//! that does, so both sides go by [`guards`].

use std::path::{Path, PathBuf};

use crate::NodeError;
use crate::executor::NodeSandboxMode;

/// The Seatbelt front end every macOS ships (deprecated as a CLI, still the
/// supported way Codex and Claude Code sandbox commands).
#[cfg(target_os = "macos")]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Harness state under `$HOME` a guarded turn may still write: sessions,
/// settings refreshes and logins (the same names [`crate::contained`] keeps
/// out of grants).
#[cfg(any(target_os = "macos", test))]
const HARNESS_STATE: &[&str] = &[".claude", ".codex", ".gemini"];
/// Claude Code rewrites `~/.claude.json` atomically, through sibling files
/// named after it, so the guard allows that name as a prefix.
#[cfg(any(target_os = "macos", test))]
const HARNESS_STATE_FILE_PREFIXES: &[&str] = &[".claude.json"];
/// Caches and the Keychain under `$HOME`: never the person's work, and a
/// harness that can't save a refreshed login there signs the person out.
#[cfg(any(target_os = "macos", test))]
const HOME_CACHES: &[&str] = &[
    "Library/Caches",
    "Library/Keychains",
    ".cache",
    ".local/state",
];
/// System temp locations (macOS resolves `/tmp` and `/var` to `/private`).
#[cfg(target_os = "macos")]
const SYSTEM_TEMP: &[&str] = &[
    "/dev",
    "/private/tmp",
    "/private/var/tmp",
    "/private/var/folders",
];

/// Whether a Plan mode turn in `mode` runs with its writes held by the OS.
#[must_use]
pub fn guards(mode: NodeSandboxMode) -> bool {
    match mode {
        NodeSandboxMode::Contained => true,
        NodeSandboxMode::Process => host_guard_available(),
        NodeSandboxMode::Bwrap => false,
    }
}

/// The isolations a node in `mode` guards Plan turns of. A host node runs
/// both `host` and `contained` turns; a contained one runs every host-class
/// turn contained.
#[must_use]
pub fn guarded_isolations(mode: NodeSandboxMode) -> Vec<&'static str> {
    use vesper_node_proto::{ISOLATION_CONTAINED, ISOLATION_HOST};
    match mode {
        NodeSandboxMode::Contained => vec![ISOLATION_HOST, ISOLATION_CONTAINED],
        NodeSandboxMode::Process if guards(mode) => vec![ISOLATION_HOST, ISOLATION_CONTAINED],
        NodeSandboxMode::Process => vec![ISOLATION_CONTAINED],
        NodeSandboxMode::Bwrap => Vec::new(),
    }
}

/// Whether `sandbox-exec` enforces a write guard on this machine: checked
/// once by guarding a real write. It fails inside another Seatbelt sandbox.
#[must_use]
pub fn host_guard_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| match probe_host_guard() {
            Ok(()) => true,
            Err(why) => {
                tracing::info!(%why, "Plan mode write guard unavailable on this host");
                false
            }
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Guards a write to a read-only directory and one to a writable one, and
/// checks only the second landed.
#[cfg(target_os = "macos")]
fn probe_host_guard() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let root = std::fs::canonicalize(tmp.path()).map_err(|e| e.to_string())?;
    let (held, open) = (root.join("held"), root.join("open"));
    for dir in [&held, &open] {
        std::fs::create_dir(dir).map_err(|e| e.to_string())?;
    }
    // A failed redirect on `:` would end a POSIX shell: hold it in a subshell.
    let script = format!(
        "(: > '{}') 2>/dev/null; : > '{}'",
        held.join("x").display(),
        open.join("x").display()
    );
    let argv = seatbelt_argv(
        std::slice::from_ref(&open),
        std::slice::from_ref(&held),
        None,
        vec!["/bin/sh".into(), "-c".into(), script],
    )
    .map_err(|e| e.to_string())?;
    let status = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("{SANDBOX_EXEC}: {e}"))?;
    match (
        status.success(),
        held.join("x").exists(),
        open.join("x").exists(),
    ) {
        (true, false, true) => Ok(()),
        (_, true, _) => Err("sandbox-exec let a held write through".into()),
        _ => Err(format!("sandbox self-test exited with {status}")),
    }
}

/// `argv` under `sandbox-exec` with [`seatbelt_profile`].
pub(crate) fn seatbelt_argv(
    writable: &[PathBuf],
    held: &[PathBuf],
    home: Option<&Path>,
    argv: Vec<String>,
) -> Result<Vec<String>, NodeError> {
    #[cfg(target_os = "macos")]
    {
        let mut out = vec![
            SANDBOX_EXEC.to_owned(),
            "-p".to_owned(),
            seatbelt_profile(writable, held, home)?,
        ];
        out.extend(argv);
        Ok(out)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (writable, held, home, argv);
        Err(NodeError::InvalidInput(
            "the Plan mode write guard needs macOS on a host node".into(),
        ))
    }
}

/// A Seatbelt profile that changes nothing about what a host process may do
/// except write files: only to `writable`, system temp, and the harness's
/// own state and caches under `home`. `held` (the checkout) stays read-only
/// even inside one of those, since a checkout may live under temp. Sending
/// Apple Events is refused too: another app would write on the turn's behalf.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn seatbelt_profile(
    writable: &[PathBuf],
    held: &[PathBuf],
    home: Option<&Path>,
) -> Result<String, NodeError> {
    let mut grants = Vec::new();
    #[cfg(target_os = "macos")]
    for dir in SYSTEM_TEMP {
        grants.push(format!("(subpath {})", sbpl_string(Path::new(dir))?));
    }
    for dir in writable {
        grants.push(format!("(subpath {})", sbpl_string(&resolved(dir))?));
    }
    if let Some(home) = home {
        let home = resolved(home);
        for rel in HARNESS_STATE.iter().chain(HOME_CACHES) {
            grants.push(format!("(subpath {})", sbpl_string(&home.join(rel))?));
        }
        for prefix in HARNESS_STATE_FILE_PREFIXES {
            let path = home.join(prefix);
            let text = path.to_str().ok_or_else(|| not_utf8(&path))?;
            grants.push(format!("(regex #\"^{}\")", regex_escape(text)?));
        }
    }
    let mut holds = Vec::new();
    for dir in held {
        holds.push(format!("(subpath {})", sbpl_string(&resolved(dir))?));
    }
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    profile.push_str(&format!("(allow file-write*\n  {})\n", grants.join("\n  ")));
    if !holds.is_empty() {
        profile.push_str(&format!("(deny file-write*\n  {})\n", holds.join("\n  ")));
    }
    profile.push_str("(deny appleevent-send)\n");
    Ok(profile)
}

/// Seatbelt matches resolved paths (`/var` is `/private/var` on macOS).
#[cfg(any(target_os = "macos", test))]
fn resolved(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(any(target_os = "macos", test))]
fn not_utf8(path: &Path) -> NodeError {
    NodeError::InvalidInput(format!(
        "the Plan mode write guard can't name {}: not UTF-8",
        path.display()
    ))
}

/// `path` as an SBPL string literal.
#[cfg(any(target_os = "macos", test))]
fn sbpl_string(path: &Path) -> Result<String, NodeError> {
    let text = path.to_str().ok_or_else(|| not_utf8(path))?;
    if text.contains(['\n', '\r', '\0']) {
        return Err(NodeError::InvalidInput(format!(
            "the Plan mode write guard can't name {text:?}"
        )));
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// `text` as a literal inside an SBPL `#"…"` regex, which can't hold a quote.
#[cfg(any(target_os = "macos", test))]
fn regex_escape(text: &str) -> Result<String, NodeError> {
    if text.contains(['"', '\n', '\r', '\0']) {
        return Err(NodeError::InvalidInput(format!(
            "the Plan mode write guard can't name {text:?}"
        )));
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_grants_writes_and_holds_the_checkout_last() {
        let profile = seatbelt_profile(
            &[PathBuf::from("/nonexistent/cache")],
            &[PathBuf::from("/nonexistent/ws \"q\"")],
            Some(Path::new("/nonexistent/home.d")),
        )
        .unwrap();
        let deny_all = profile.find("(deny file-write*)\n").unwrap();
        let grants = profile.find("(allow file-write*").unwrap();
        let hold = profile.rfind("(deny file-write*\n").unwrap();
        assert!(deny_all < grants && grants < hold, "{profile}");
        assert!(
            profile.contains("(subpath \"/nonexistent/cache\")"),
            "{profile}"
        );
        assert!(
            profile[hold..].contains("(subpath \"/nonexistent/ws \\\"q\\\"\")"),
            "{profile}"
        );
        assert!(profile.contains("(subpath \"/nonexistent/home.d/.claude\")"));
        assert!(profile.contains("(regex #\"^/nonexistent/home\\.d/\\.claude\\.json\")"));
        assert!(profile.contains("(deny appleevent-send)"));
    }

    #[test]
    fn profile_refuses_paths_it_cannot_quote() {
        let err = seatbelt_profile(&[PathBuf::from("/a\nb")], &[], None).unwrap_err();
        assert!(err.to_string().contains("can't name"), "{err}");
        let err = seatbelt_profile(&[], &[], Some(Path::new("/h\"ome"))).unwrap_err();
        assert!(err.to_string().contains("can't name"), "{err}");
    }

    #[test]
    fn only_contained_and_guarded_hosts_advertise() {
        assert_eq!(
            guarded_isolations(NodeSandboxMode::Contained),
            ["host", "contained"]
        );
        assert!(guarded_isolations(NodeSandboxMode::Bwrap).is_empty());
        let host = guarded_isolations(NodeSandboxMode::Process);
        assert!(host.contains(&"contained"));
        assert_eq!(host.contains(&"host"), host_guard_available());
        assert_eq!(host_guard_available(), cfg!(target_os = "macos"));
    }

    // The real thing: a guarded shell can't touch the checkout, however it
    // tries, but still writes scratch and temp.
    #[cfg(target_os = "macos")]
    #[test]
    fn guarded_shell_writes_scratch_but_never_the_checkout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (ws, cache) = (root.join("ws"), root.join("cache"));
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(ws.join("keep.txt"), "original").unwrap();
        let script = "set +e; \
            echo changed > keep.txt; sed -i '' s/original/x/ keep.txt; rm -f keep.txt; \
            mv keep.txt moved.txt; touch new.txt; mkdir newdir; touch .git/index.lock; \
            echo ok > \"$CACHE/out\"; exit 0";
        let argv = seatbelt_argv(
            std::slice::from_ref(&cache),
            std::slice::from_ref(&ws),
            None,
            vec!["/bin/sh".into(), "-c".into(), script.into()],
        )
        .unwrap();
        let status = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .current_dir(&ws)
            .env("CACHE", &cache)
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read_to_string(ws.join("keep.txt")).unwrap(),
            "original"
        );
        for gone in ["moved.txt", "new.txt", "newdir", ".git/index.lock"] {
            assert!(!ws.join(gone).exists(), "{gone} was written");
        }
        assert_eq!(std::fs::read_to_string(cache.join("out")).unwrap(), "ok\n");
    }
}
