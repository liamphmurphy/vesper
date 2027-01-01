//! `vesper-harness agy-launch [--config PATH] PROGRAM ARGS…`: the native
//! replacement for `agy_launch.py`. It installs the turn's agy configuration
//! into a fresh home that links the real one (`isolated_home`, which every
//! installing config sets), clears a policy hook an older launcher leaked
//! into the real home, then execs the program; on any failure it prints the same
//! `{"event": "result", "result": {"status": "ERROR", …}}` line, writes the
//! message to stderr and exits 1, so the turn fails closed with a reason.
//!
//! agy reads its permission rules, MCP servers and hooks from files under
//! `$HOME`; the MCP bearer token is substituted from the environment so it
//! is never written into the workspace. The fresh home links everything
//! else from the real one, so sign-in, conversations and the person's own
//! hooks and settings carry over.
//!
//! Differences from the Python, all deliberate:
//! - The default config is `<cwd>/.vesper-run/agy-config.json` and a
//!   `--config` path that doesn't exist falls back to `<cwd>/.vesper-run/`
//!   (the script's directory in Python; turns run in the workspace, so the
//!   paths are the same).
//! - Messages for malformed config files (invalid JSON, non-object
//!   `settings`) come from serde rather than Python's json module; Vesper
//!   never writes such a file. Integers beyond 64 bits and NaN in the base
//!   settings/hooks files aren't kept as Python kept them.
//! - The program is exec'd with SIGPIPE and SIGXFSZ ignored, as a Python
//!   parent leaves them, so agy sees the same signal dispositions.
//! - glibc's execvp runs a script without a `#!` line through /bin/sh where
//!   Python's os.execvp failed with ENOEXEC.

use std::ffi::CString;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Map, Value, json};

use super::{json_truthy, json_type_name};

/// Why the launcher couldn't start the program; the message is what the
/// Python launcher printed after "Vesper Antigravity setup: ".
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct LaunchError(pub String);

/// The program to exec, once the configuration is installed.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// The isolated home to export as `HOME`, when the config asks for one.
    pub home: Option<PathBuf>,
}

/// Python's `repr()` of a str, as its exception messages quote file names.
fn py_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `str(OSError)`: `[Errno N] strerror: 'file'` (`-> 'file2'` for two).
fn os_error(e: &std::io::Error, file: Option<&Path>, file2: Option<&Path>) -> LaunchError {
    let Some(code) = e.raw_os_error() else {
        return LaunchError(e.to_string());
    };
    let text = std::io::Error::from_raw_os_error(code).to_string();
    let strerror = text
        .strip_suffix(&format!(" (os error {code})"))
        .unwrap_or(&text);
    let mut msg = format!("[Errno {code}] {strerror}");
    if let Some(f) = file {
        msg.push_str(&format!(": {}", py_repr(&f.to_string_lossy())));
        if let Some(f2) = file2 {
            msg.push_str(&format!(" -> {}", py_repr(&f2.to_string_lossy())));
        }
    }
    LaunchError(msg)
}

/// `str(KeyError(key))`.
fn key_error(key: &str) -> LaunchError {
    LaunchError(py_repr(key))
}

fn get<'a>(cfg: &'a Map<String, Value>, key: &str) -> Result<&'a Value, LaunchError> {
    cfg.get(key).ok_or_else(|| key_error(key))
}

/// `os.path.join(a, b)` for a relative `b`.
fn join(a: &Path, b: &str) -> PathBuf {
    if a.as_os_str().is_empty() || a.as_os_str().as_bytes().ends_with(b"/") {
        PathBuf::from(format!("{}{b}", a.to_string_lossy()))
    } else {
        PathBuf::from(format!("{}/{b}", a.to_string_lossy()))
    }
}

/// `os.makedirs(path, mode, exist_ok=True)`: parents with the default mode,
/// the leaf with `mode`.
fn makedirs(path: &Path, mode: u32) -> Result<(), LaunchError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        makedirs(parent, 0o777)?;
    }
    match fs::DirBuilder::new().mode(mode).create(path) {
        Ok(()) => Ok(()),
        Err(_) if path.is_dir() => Ok(()),
        Err(e) => Err(os_error(&e, Some(path), None)),
    }
}

const TEMP_CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";

/// Eight random characters, as Python's tempfile names its files.
fn random_suffix() -> String {
    uuid::Uuid::new_v4()
        .as_bytes()
        .iter()
        .take(8)
        .map(|b| TEMP_CHARS[usize::from(*b) % TEMP_CHARS.len()] as char)
        .collect()
}

/// How many names tempfile tries before giving up (`os.TMP_MAX`).
const TMP_MAX: usize = 238_328;

/// Writes `data` as pretty JSON into `path` through an owner-only temp
/// file in the same directory, replaced atomically.
fn write(path: &Path, data: &Value) -> Result<(), LaunchError> {
    let dir = path.parent().unwrap_or(Path::new(""));
    makedirs(dir, 0o700)?;
    let body = serde_json::to_string_pretty(data).map_err(|e| LaunchError(e.to_string()))?;
    for _ in 0..TMP_MAX {
        let tmp = join(dir, &format!("tmp{}", random_suffix()));
        let mut f = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(os_error(&e, Some(&tmp), None)),
        };
        f.write_all(body.as_bytes())
            .and_then(|()| f.flush())
            .map_err(|e| os_error(&e, None, None))?;
        drop(f);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .map_err(|e| os_error(&e, Some(&tmp), None))?;
        return fs::rename(&tmp, path).map_err(|e| os_error(&e, Some(&tmp), Some(path)));
    }
    Err(LaunchError(
        "[Errno 17] No usable temporary file name found".into(),
    ))
}

/// Loads the JSON object at `path`, or `{}` for anything else.
fn load(path: &Path) -> Map<String, Value> {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

fn link_except(src_dir: &Path, dst_dir: &Path, excluded: &[&str]) -> Result<(), LaunchError> {
    makedirs(dst_dir, 0o700)?;
    if !src_dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(src_dir).map_err(|e| os_error(&e, Some(src_dir), None))?;
    for entry in entries {
        let entry = entry.map_err(|e| os_error(&e, Some(src_dir), None))?;
        let name = entry.file_name();
        if excluded.iter().any(|x| name.as_bytes() == x.as_bytes()) {
            continue;
        }
        let name = name.to_string_lossy();
        let src = join(src_dir, &name);
        let dst = join(dst_dir, &name);
        if !dst.exists() && fs::symlink_metadata(&dst).is_err() {
            std::os::unix::fs::symlink(&src, &dst)
                .map_err(|e| os_error(&e, Some(&src), Some(&dst)))?;
        }
    }
    Ok(())
}

/// `tempfile.gettempdir()`'s candidates, in order.
fn temp_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["TMPDIR", "TEMP", "TMP"]
        .iter()
        .filter_map(|k| std::env::var_os(k).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .collect();
    dirs.extend(["/tmp", "/var/tmp", "/usr/tmp"].map(PathBuf::from));
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd);
    }
    dirs
}

/// `tempfile.mkdtemp(prefix="vesper-agy-home-")`, then chmod 0700.
fn make_isolated_home() -> Result<PathBuf, LaunchError> {
    let mut last = None;
    for base in temp_dirs() {
        let base = std::path::absolute(&base).unwrap_or(base);
        for _ in 0..TMP_MAX {
            let dir = join(&base, &format!("vesper-agy-home-{}", random_suffix()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                        .map_err(|e| os_error(&e, Some(&dir), None))?;
                    return Ok(dir);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    last = Some(os_error(&e, Some(&dir), None));
                    break;
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| LaunchError("No usable temporary directory found".into())))
}

/// Subdirectories under `~/.gemini/antigravity-cli` where `agy` writes
/// resumable conversation state. Pre-created in `real_home` before linking so
/// a fresh microVM (or first-time host) persists conversations instead of
/// dropping them inside the throwaway isolated home.
const CONVERSATION_STATE_DIRS: [&str; 4] = ["conversations", "brain", "implicit", "annotations"];

/// SQLite files under `~/.gemini/antigravity-cli` that `agy` creates on first
/// conversation. Linked even before they exist so SQLite opens create them in
/// `real_home` rather than the throwaway isolated home.
const CONVERSATION_STATE_FILES: [&str; 3] = [
    "conversation_summaries.db",
    "conversation_summaries.db-wal",
    "conversation_summaries.db-shm",
];

fn isolate_home(real_home: &Path) -> Result<PathBuf, LaunchError> {
    let iso = make_isolated_home()?;
    link_except(real_home, &iso, &[".gemini"])?;
    let gemini = join(real_home, ".gemini");
    let iso_gemini = join(&iso, ".gemini");
    link_except(&gemini, &iso_gemini, &["antigravity-cli", "config"])?;
    let real_cli = join(&gemini, "antigravity-cli");
    let iso_cli = join(&iso_gemini, "antigravity-cli");
    for dir in CONVERSATION_STATE_DIRS {
        makedirs(&join(&real_cli, dir), 0o700)?;
    }
    // `mcp/` is agy's per-server tool-schema cache, rewritten every launch.
    // Shared, a turn could read another turn's (or the person's own) tool
    // list, and turns running at once would overwrite each other's files.
    link_except(&real_cli, &iso_cli, &["settings.json", "mcp"])?;
    for file in CONVERSATION_STATE_FILES {
        let src = join(&real_cli, file);
        let dst = join(&iso_cli, file);
        if !dst.exists() && fs::symlink_metadata(&dst).is_err() {
            std::os::unix::fs::symlink(&src, &dst)
                .map_err(|e| os_error(&e, Some(&src), Some(&dst)))?;
        }
    }
    link_except(
        &join(&gemini, "config"),
        &join(&iso_gemini, "config"),
        &["mcp_config.json", "hooks.json"],
    )?;
    Ok(iso)
}

/// `os.path.expanduser("~")`.
fn expand_home() -> PathBuf {
    let home = match std::env::var_os("HOME") {
        Some(h) => h,
        None => match std::env::home_dir() {
            Some(h) => h.into_os_string(),
            None => return PathBuf::from("~"),
        },
    };
    let bytes = home.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b'/' {
        end -= 1;
    }
    if end == 0 {
        return PathBuf::from("/");
    }
    PathBuf::from(std::ffi::OsStr::from_bytes(&bytes[..end]))
}

fn install(cfg: &Map<String, Value>, home: &Path, base_home: &Path) -> Result<(), LaunchError> {
    let token_env = get(cfg, "token_env")?;
    let token = match token_env {
        Value::String(k) => std::env::var(k).unwrap_or_default(),
        other => {
            return Err(LaunchError(format!(
                "str expected, not {}",
                json_type_name(other)
            )));
        }
    };
    // Settings: ours win; the permission lists are replaced, never merged, so
    // a stale allow rule can't outlive the policy this turn was given.
    let cli = |h: &Path| join(&join(h, ".gemini"), "antigravity-cli");
    let config = |h: &Path| join(&join(h, ".gemini"), "config");
    let mut settings = load(&join(&cli(base_home), "settings.json"));
    settings.remove("modelProvider");
    match get(cfg, "settings")? {
        Value::Object(ours) => {
            for (k, v) in ours {
                settings.insert(k.clone(), v.clone());
            }
        }
        other => {
            return Err(LaunchError(format!(
                "'{}' object is not iterable",
                json_type_name(other)
            )));
        }
    }
    write(&join(&cli(home), "settings.json"), &Value::Object(settings))?;

    // The token is substituted into the serialized servers.
    let servers_json = get(cfg, "mcp_servers")?
        .to_string()
        .replace("{{token}}", &token);
    let servers: Value =
        serde_json::from_str(&servers_json).map_err(|e| LaunchError(e.to_string()))?;
    write(
        &join(&config(home), "mcp_config.json"),
        &json!({"mcpServers": servers}),
    )?;

    let mut hooks = load(&join(&config(base_home), "hooks.json"));
    let command = get(cfg, "hook_command")?.clone();
    let hook = |timeout: u32| json!({"command": command, "timeout": timeout});
    // The policy hook may be held open for an approval: the wait plus 15 s.
    let policy_timeout = policy_hook_timeout(std::env::var("VESPER_POLICY_TIMEOUT_SECS").ok());
    let mut policy_hook = Map::new();
    policy_hook.insert("enabled".into(), Value::Bool(true));
    policy_hook.insert(
        "PreToolUse".into(),
        json!([{"matcher": "*", "hooks": [hook(policy_timeout)]}]),
    );
    // In ACP mode agy resolves session/prompt as soon as the model yields
    // even while a background run_command is still running; the Stop hook
    // holds the turn open until it finishes. PreInvocation and
    // PostInvocation claim pending mid-turn steers.
    if std::env::var("VESPER_AGY_ACP").as_deref() == Ok("1") {
        policy_hook.insert("PreInvocation".into(), json!([hook(10)]));
        policy_hook.insert("PostInvocation".into(), json!([hook(10)]));
        policy_hook.insert("Stop".into(), json!([hook(300)]));
    }
    hooks.insert("vesper-policy".into(), Value::Object(policy_hook));
    write(&join(&config(home), "hooks.json"), &Value::Object(hooks))
}

/// Removes a `vesper-policy` hook that an earlier, non-isolated turn left in
/// the real home. The hook belongs to one turn's policy endpoint; left behind
/// it denies every tool call agy makes outside Vesper. Only that key is
/// touched, and the file is rewritten only when it is there.
fn scrub_leaked_policy_hook(real_home: &Path) -> Result<(), LaunchError> {
    let path = join(&join(&join(real_home, ".gemini"), "config"), "hooks.json");
    let mut hooks = load(&path);
    if hooks.remove("vesper-policy").is_none() {
        return Ok(());
    }
    write(&path, &Value::Object(hooks))
}

/// The PreToolUse hook's timeout: 20 s, or the approval wait (the raw
/// `VESPER_POLICY_TIMEOUT_SECS`) plus 15 s when that is a positive integer.
fn policy_hook_timeout(raw: Option<String>) -> u32 {
    match raw.and_then(|s| s.trim().parse::<u32>().ok()) {
        Some(n) if n > 0 => n.saturating_add(15),
        _ => 20,
    }
}

/// `shutil.which(program)`: the path that would run, if any.
fn which(program: &str) -> Option<PathBuf> {
    let runnable = |p: &Path| p.exists() && executable(p) && !p.is_dir();
    if program.contains('/') {
        let p = PathBuf::from(program);
        return runnable(&p).then_some(p);
    }
    let path = match std::env::var_os("PATH") {
        Some(p) => p,
        None => "/bin:/usr/bin".into(),
    };
    if path.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    for dir in path.as_bytes().split(|b| *b == b':') {
        if !seen.insert(dir.to_vec()) {
            continue;
        }
        let dir = Path::new(std::ffi::OsStr::from_bytes(dir));
        let candidate = join(dir, program);
        if runnable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// `os.access(p, X_OK)`: the real user may execute it.
fn executable(p: &Path) -> bool {
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: c is a valid NUL-terminated path that outlives the call.
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// Installs the configuration (when it asks for it) and resolves what to
/// exec. `cwd` stands for the Python script's directory's parent: the
/// default config is `<cwd>/.vesper-run/agy-config.json`.
pub fn prepare_launch(args: &[String], cwd: &Path) -> Result<Launch, LaunchError> {
    let script_dir = join(cwd, ".vesper-run");
    let mut cfg_path = join(&script_dir, "agy-config.json");
    let mut args = args;
    if args.len() >= 2 && args[0] == "--config" {
        let cfg_arg = &args[1];
        args = &args[2..];
        let p = Path::new(cfg_arg);
        cfg_path = if p.is_absolute() || p.exists() {
            p.to_path_buf()
        } else {
            // os.path.basename: everything after the last slash.
            let base = cfg_arg.rsplit('/').next().unwrap_or(cfg_arg);
            join(&script_dir, base)
        };
    }
    let Some((program, rest)) = args.split_first() else {
        return Err(LaunchError(
            "agy_launch.py: missing program argument".into(),
        ));
    };
    let raw = fs::read(&cfg_path).map_err(|e| os_error(&e, Some(&cfg_path), None))?;
    let cfg: Value = serde_json::from_slice(&raw).map_err(|e| LaunchError(e.to_string()))?;
    let Value::Object(cfg) = cfg else {
        return Err(LaunchError(format!(
            "'{}' object has no attribute 'get'",
            json_type_name(&cfg)
        )));
    };
    let mut home = None;
    if cfg.get("install").is_some_and(json_truthy) {
        let real_home = expand_home();
        let isolated = cfg.get("isolated_home").is_some_and(json_truthy);
        let target = if isolated {
            isolate_home(&real_home)?
        } else {
            real_home.clone()
        };
        install(&cfg, &target, &real_home)?;
        if isolated {
            scrub_leaked_policy_hook(&real_home)?;
            home = Some(target);
        }
    }
    // execvp's own error for a missing program names no file, which reads as
    // a problem with the configuration above.
    if which(program).is_none() {
        return Err(LaunchError(format!(
            "{program} isn't installed in the agent image; rebuild agent-base"
        )));
    }
    Ok(Launch {
        program: program.clone(),
        args: rest.to_vec(),
        home,
    })
}

/// Replaces this process with the program. Returns only on failure.
fn exec(l: &Launch) -> LaunchError {
    let mut cmd = std::process::Command::new(&l.program);
    cmd.args(&l.args);
    if let Some(home) = &l.home {
        cmd.env("HOME", home);
    }
    // SAFETY: the closure runs between fork and exec and only calls
    // signal(2), which is async-signal-safe. Rust's runtime resets SIGPIPE
    // before exec; a Python parent left SIGPIPE and SIGXFSZ ignored, and agy
    // inherited that.
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            Ok(())
        });
    }
    let e = cmd.exec();
    os_error(&e, None, None)
}

/// `vesper-harness agy-launch`: installs, then execs; on failure prints the
/// launcher's result line and exits 1.
pub fn agy_launch_main(args: &[String]) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => return fail(&os_error(&e, None, None)),
    };
    let err = match prepare_launch(args, &cwd) {
        Ok(l) => exec(&l),
        Err(e) => e,
    };
    fail(&err)
}

fn fail(err: &LaunchError) -> ExitCode {
    let message = format!("Vesper Antigravity setup: {err}");
    let line = json!({
        "event": "result",
        "result": {
            "status": "ERROR",
            "error": message,
        }
    })
    .to_string();
    // Nothing can be reported if stdout or stderr is gone; the exit code
    // still fails the turn.
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    let _ = writeln!(std::io::stderr(), "{message}");
    ExitCode::from(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_reprs() {
        assert_eq!(py_repr("a/b"), "'a/b'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'b\"c\n"), "'a\\'b\"c\\n'");
    }

    #[test]
    fn policy_hook_timeout_defaults_unless_a_wait_is_set() {
        assert_eq!(policy_hook_timeout(None), 20);
        assert_eq!(policy_hook_timeout(Some("0".into())), 20);
        assert_eq!(policy_hook_timeout(Some("junk".into())), 20);
        assert_eq!(policy_hook_timeout(Some("600".into())), 615);
    }

    #[test]
    fn isolated_home_keeps_its_own_settings_and_tool_schema_cache() {
        let real = std::env::temp_dir().join(format!("vesper-agy-real-{}", random_suffix()));
        let cli = real.join(".gemini").join("antigravity-cli");
        fs::create_dir_all(cli.join("mcp").join("vesper")).expect("mcp dir");
        fs::create_dir_all(cli.join("brain")).expect("brain dir");
        fs::write(cli.join("settings.json"), "{}").expect("settings");
        fs::write(cli.join("mcp").join("vesper").join("whoami.json"), "{}").expect("schema");

        let iso = isolate_home(&real).expect("isolate home");
        let iso_cli = iso.join(".gemini").join("antigravity-cli");
        let brain = fs::symlink_metadata(iso_cli.join("brain")).expect("brain linked");
        let mcp = fs::symlink_metadata(iso_cli.join("mcp"));
        let settings = fs::symlink_metadata(iso_cli.join("settings.json"));
        fs::remove_dir_all(&iso).expect("remove isolated home");
        fs::remove_dir_all(&real).expect("remove real home");

        assert!(brain.file_type().is_symlink());
        assert!(mcp.is_err(), "mcp/ must not be shared with the real home");
        assert!(settings.is_err(), "settings.json must not be shared");
    }

    #[test]
    fn isolated_home_persists_conversation_state_on_fresh_home() {
        let real = std::env::temp_dir().join(format!("vesper-agy-fresh-{}", random_suffix()));
        let cli = real.join(".gemini").join("antigravity-cli");
        fs::create_dir_all(&cli).expect("cli dir");
        // Fresh microVM: only the injected login file exists before Turn 1.
        fs::write(cli.join("antigravity-oauth-token"), "tok").expect("oauth token");

        let iso = isolate_home(&real).expect("isolate home");
        let iso_cli = iso.join(".gemini").join("antigravity-cli");
        for dir in CONVERSATION_STATE_DIRS {
            let meta = fs::symlink_metadata(iso_cli.join(dir)).expect("dir linked");
            assert!(meta.file_type().is_symlink(), "{dir} must be a symlink");
        }
        for file in CONVERSATION_STATE_FILES {
            let meta = fs::symlink_metadata(iso_cli.join(file)).expect("file linked");
            assert!(meta.file_type().is_symlink(), "{file} must be a symlink");
        }

        // Writing through the isolated home persists into real_home even after
        // the ephemeral isolated home is removed.
        fs::write(iso_cli.join("conversations").join("s1.pb"), "state").expect("write conv");
        fs::write(iso_cli.join("conversation_summaries.db"), "sqlite").expect("write db");
        fs::remove_dir_all(&iso).expect("remove isolated home");

        assert_eq!(
            fs::read_to_string(cli.join("conversations").join("s1.pb")).expect("persisted conv"),
            "state"
        );
        assert_eq!(
            fs::read_to_string(cli.join("conversation_summaries.db")).expect("persisted db"),
            "sqlite"
        );
        fs::remove_dir_all(&real).expect("remove real home");
    }

    #[test]
    fn os_errors_read_like_python() {
        let e = std::io::Error::from_raw_os_error(2);
        assert_eq!(
            os_error(&e, Some(Path::new("/x/agy-config.json")), None).0,
            "[Errno 2] No such file or directory: '/x/agy-config.json'"
        );
        assert_eq!(key_error("token_env").0, "'token_env'");
    }
}
