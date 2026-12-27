//! Where a turn's PreToolUse hook sends each tool call, and the command that
//! runs it.
//!
//! In native mode the command comes from `Workspace::policy_hook_command`, the argv prefix of the
//! native `vesper-harness` binary the guest agent ships (`policy-check` /
//! `no-tools`, same stdin/stdout contract, see `crate::policy`), and no file
//! is written. With an empty prefix the hook falls back to python mode: the turn
//! writes `tool_hook.py` (or `no_tools_hook.py`) into the workspace and runs it
//! with `python3`, and `hook_files` returns the script for the adapter to write.

use std::collections::BTreeMap;

use super::{HarnessError, Workspace};

/// The shared hook's workspace path in python mode.
pub const TOOL_HOOK_PATH: &str = ".vesper-run/tool-policy.py";

/// Python policy bridge (fails closed). Only written in python mode.
pub const TOOL_HOOK_SCRIPT: &[u8] = include_bytes!("../../assets/tool_hook.py");
/// Python hook for a turn with no tools. Only written in python mode.
pub const NO_TOOLS_HOOK_SCRIPT: &[u8] = include_bytes!("../../assets/no_tools_hook.py");

/// Which hook a turn runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyHook {
    /// Ask Vesper's tool-policy endpoint about every call.
    Check,
    /// Deny every call without asking (a turn with no tools).
    NoTools,
}

impl PolicyHook {
    /// The `vesper-harness` subcommand that implements this hook.
    pub fn subcommand(self) -> &'static str {
        match self {
            PolicyHook::Check => "policy-check",
            PolicyHook::NoTools => "no-tools",
        }
    }

    /// The python script for this hook.
    pub fn script(self) -> &'static [u8] {
        match self {
            PolicyHook::Check => TOOL_HOOK_SCRIPT,
            PolicyHook::NoTools => NO_TOOLS_HOOK_SCRIPT,
        }
    }
}

/// POSIX single-quoting, as used in the python command:
/// `it's` → `'it'"'"'s'`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// Lexical path cleaning, `/`-separated.
fn clean_path(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// Joins the non-empty elements joined by `/`, cleaned; "" when
/// every element is empty.
fn join_path(a: &str, b: &str) -> String {
    let parts: Vec<&str> = [a, b].into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    clean_path(&parts.join("/"))
}

/// `filepath.Abs(filepath.Join(dir, rel))`: hooks execute inside the
/// workspace, so a relative workspace path would otherwise be appended to
/// itself. Container paths are already absolute.
fn hook_path(dir: &str, rel: &str) -> Result<String, HarnessError> {
    let joined = join_path(dir, rel);
    if joined.starts_with('/') {
        return Ok(joined);
    }
    let cwd = std::env::current_dir().map_err(|e| HarnessError::HookPath(e.to_string()))?;
    let cwd = cwd
        .to_str()
        .ok_or_else(|| HarnessError::HookPath("working directory is not UTF-8".into()))?;
    Ok(clean_path(&format!("{cwd}/{joined}")))
}

/// The hook command and the path reported for it. Python mode runs the
/// script at `rel`; native mode runs `policy_hook_command` plus the hook's
/// subcommand and reports the binary as the path.
fn hook_command(
    ws: &Workspace,
    rel: &str,
    hook: PolicyHook,
) -> Result<(String, String), HarnessError> {
    match ws.policy_hook_command.first() {
        None => {
            let path = hook_path(&ws.dir, rel)?;
            Ok((format!("python3 {}", shell_quote(&path)), path))
        }
        Some(bin) => {
            let mut parts: Vec<String> = ws
                .policy_hook_command
                .iter()
                .map(|a| shell_quote(a))
                .collect();
            parts.push(hook.subcommand().to_string());
            Ok((parts.join(" "), bin.clone()))
        }
    }
}

/// Just `VESPER_POLICY_HOOK_PATH` and `VESPER_POLICY_HOOK_COMMAND`, for a turn
/// with no tools and no MCP URL (nothing for the hook to call).
pub fn hook_command_environment(
    ws: &Workspace,
    rel: &str,
    hook: PolicyHook,
) -> Result<BTreeMap<String, String>, HarnessError> {
    let (command, path) = hook_command(ws, rel, hook)?;
    Ok(BTreeMap::from([
        ("VESPER_POLICY_HOOK_PATH".to_string(), path),
        ("VESPER_POLICY_HOOK_COMMAND".to_string(), command),
    ]))
}

/// The policy hook's environment for the shared hook path: the policy and
/// steer-claim URLs derived from the MCP URL, the policy token, and the hook
/// command.
pub fn hook_environment(ws: &Workspace) -> Result<BTreeMap<String, String>, HarnessError> {
    hook_environment_at(ws, TOOL_HOOK_PATH, PolicyHook::Check)
}

/// `hook_environment` for a hook at another workspace path (per-tag configs)
/// or of another kind.
pub fn hook_environment_at(
    ws: &Workspace,
    rel: &str,
    hook: PolicyHook,
) -> Result<BTreeMap<String, String>, HarnessError> {
    let mut u = url::Url::parse(&ws.mcp_url).map_err(|_| HarnessError::InvalidMcpUrl)?;
    if u.scheme().is_empty() || u.host_str().is_none_or(str::is_empty) {
        return Err(HarnessError::InvalidMcpUrl);
    }
    let base = u
        .path()
        .strip_suffix("/mcp")
        .unwrap_or(u.path())
        .to_string();
    let policy_path = join_path(&base, "api/v1/agent/tool-policy");
    let steer_base = policy_path
        .strip_suffix("api/v1/agent/tool-policy")
        .unwrap_or(&policy_path);
    let steer_path = join_path(
        steer_base.strip_suffix('/').unwrap_or(steer_base),
        "api/v1/agent/steers/claim",
    );
    u.set_query(None);
    u.set_fragment(None);
    let mut steer = u.clone();
    u.set_path(&policy_path);
    steer.set_path(&steer_path);
    let mut env = hook_command_environment(ws, rel, hook)?;
    env.insert("VESPER_POLICY_URL".into(), u.to_string());
    env.insert("VESPER_STEER_URL".into(), steer.to_string());
    env.insert("VESPER_POLICY_TOKEN".into(), ws.policy_token().to_string());
    if !ws.dir.trim().is_empty() {
        env.insert("VESPER_PROJECT_DIR".into(), ws.dir.trim().to_string());
    }
    if ws.policy_wait_secs > 0 {
        env.insert(
            "VESPER_POLICY_TIMEOUT_SECS".into(),
            ws.policy_wait_secs.to_string(),
        );
    }
    Ok(env)
}

/// The files a turn writes for its hook: the python script at `rel` in
/// python mode, nothing when the native binary runs it.
pub fn hook_files(ws: &Workspace, rel: &str, hook: PolicyHook) -> BTreeMap<String, Vec<u8>> {
    if ws.policy_hook_command.is_empty() {
        BTreeMap::from([(rel.to_string(), hook.script().to_vec())])
    } else {
        BTreeMap::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_mode_matches_go() {
        let ws = Workspace {
            dir: "/work space/it's".into(),
            mcp_url: "http://api:8000/base/mcp?x=1#f".into(),
            token: "tok".into(),
            policy_token: "ptok".into(),
            ..Workspace::default()
        };
        let env = hook_environment(&ws).unwrap();
        let golden: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../testdata/golden/hook_env.json")).unwrap();
        assert_eq!(env, golden);
        assert_eq!(
            hook_files(&ws, TOOL_HOOK_PATH, PolicyHook::Check)[TOOL_HOOK_PATH],
            TOOL_HOOK_SCRIPT
        );
    }

    #[test]
    fn native_mode_runs_the_binary() {
        let ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            policy_hook_command: vec!["/opt/vesper/bin/vesper-harness".into()],
            ..Workspace::default()
        };
        let env = hook_environment(&ws).unwrap();
        assert_eq!(
            env["VESPER_POLICY_HOOK_COMMAND"],
            "'/opt/vesper/bin/vesper-harness' policy-check"
        );
        assert_eq!(
            env["VESPER_POLICY_HOOK_PATH"],
            "/opt/vesper/bin/vesper-harness"
        );
        assert_eq!(
            env["VESPER_POLICY_URL"],
            "http://api:8000/api/v1/agent/tool-policy"
        );
        assert_eq!(
            env["VESPER_STEER_URL"],
            "http://api:8000/api/v1/agent/steers/claim"
        );
        assert_eq!(env["VESPER_POLICY_TOKEN"], "tok");
        assert!(hook_files(&ws, TOOL_HOOK_PATH, PolicyHook::Check).is_empty());
        let none = hook_command_environment(&ws, "x", PolicyHook::NoTools).unwrap();
        assert_eq!(
            none["VESPER_POLICY_HOOK_COMMAND"],
            "'/opt/vesper/bin/vesper-harness' no-tools"
        );
    }

    #[test]
    fn policy_wait_sets_the_timeout_env_only_when_positive() {
        let mut ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            ..Workspace::default()
        };
        assert!(
            !hook_environment(&ws)
                .unwrap()
                .contains_key("VESPER_POLICY_TIMEOUT_SECS")
        );
        assert_eq!(ws.policy_hook_timeout(20), 20);
        ws.policy_wait_secs = 600;
        assert_eq!(
            hook_environment(&ws).unwrap()["VESPER_POLICY_TIMEOUT_SECS"],
            "600"
        );
        assert_eq!(ws.policy_hook_timeout(20), 615);
    }

    #[test]
    fn invalid_mcp_urls() {
        for bad in ["", "not a url", "mailto:x@y", "/relative/mcp"] {
            let ws = Workspace {
                mcp_url: bad.into(),
                ..Workspace::default()
            };
            assert!(
                matches!(hook_environment(&ws), Err(HarnessError::InvalidMcpUrl)),
                "{bad}"
            );
        }
    }

    #[test]
    fn relative_workspaces_resolve_against_the_cwd() {
        let ws = Workspace {
            dir: "runs/../ws".into(),
            ..Workspace::default()
        };
        let env = hook_command_environment(&ws, TOOL_HOOK_PATH, PolicyHook::Check).unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            env["VESPER_POLICY_HOOK_PATH"],
            format!("{}/ws/.vesper-run/tool-policy.py", cwd.display())
        );
    }

    #[test]
    fn paths() {
        assert_eq!(clean_path("/a/./b/../c/"), "/a/c");
        assert_eq!(clean_path("../a"), "../a");
        assert_eq!(clean_path("/.."), "/");
        assert_eq!(join_path("", "api/v1"), "api/v1");
        assert_eq!(join_path("/base", "api"), "/base/api");
    }
}
