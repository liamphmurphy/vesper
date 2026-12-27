//! The native PreToolUse hooks, replacing `tool_hook.py` and
//! `no_tools_hook.py` with identical behavior: same input (the hook event as
//! JSON on stdin, or `--check` for the whoami probe), same request to
//! Vesper's tool-policy endpoint, same stdout bytes, exit code 0, and fail
//! closed on any error. `vesper-harness policy-check` and `vesper-harness
//! no-tools` (src/bin) run them; `core::tool_hook` wires them into the CLIs.
//!
//! Known, harmless differences from the Python: the 15 s timeout bounds the
//! whole request (urllib's bounds each socket operation), and members of
//! JSON objects echoed from the event (`tool_input`) or the server (a
//! non-string `reason`) come out with sorted keys rather than as received.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// How long the hook waits for Vesper before denying.
pub const POLICY_TIMEOUT: Duration = Duration::from_secs(15);

/// What the hook says when it can't get a decision.
pub const POLICY_UNAVAILABLE_REASON: &str =
    "Vesper tool policy is unavailable. Do not run this tool; end the turn and ask for help.";

/// The deny reason of a turn with no tools.
pub const NO_TOOLS_REASON: &str = "This turn has no tools.";

/// The hook's environment: what tool_hook.py read from `os.environ`.
#[derive(Clone, Debug)]
pub struct PolicyEnv {
    /// `VESPER_POLICY_URL`.
    pub url: Option<String>,
    /// `VESPER_POLICY_TOKEN`.
    pub token: Option<String>,
    /// `VESPER_SUBAGENT_JOB_ID`; empty means none.
    pub subagent_job: String,
    /// `VESPER_PROJECT_DIR`; absolute turn working directory when known.
    pub project_dir: Option<String>,
    pub timeout: Duration,
}

impl PolicyEnv {
    pub fn from_env() -> PolicyEnv {
        PolicyEnv {
            url: std::env::var("VESPER_POLICY_URL").ok(),
            token: std::env::var("VESPER_POLICY_TOKEN").ok(),
            subagent_job: std::env::var("VESPER_SUBAGENT_JOB_ID").unwrap_or_default(),
            project_dir: std::env::var("VESPER_PROJECT_DIR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            timeout: timeout_from(std::env::var("VESPER_POLICY_TIMEOUT_SECS").ok().as_deref()),
        }
    }
}

/// Grace past the approval wait, so Vesper's own "not approved in time"
/// answer reaches the hook before the hook gives up.
pub const POLICY_WAIT_GRACE: Duration = Duration::from_secs(5);

/// The approval wait (`VESPER_POLICY_TIMEOUT_SECS`, a positive integer) plus
/// [`POLICY_WAIT_GRACE`], else the default. The Python hooks do the same.
pub fn timeout_from(raw: Option<&str>) -> Duration {
    match raw.and_then(|s| s.trim().parse::<u64>().ok()) {
        Some(n) if n > 0 => Duration::from_secs(n) + POLICY_WAIT_GRACE,
        _ => POLICY_TIMEOUT,
    }
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    #[test]
    fn timeout_env_overrides_only_when_positive() {
        assert_eq!(timeout_from(None), POLICY_TIMEOUT);
        assert_eq!(timeout_from(Some("")), POLICY_TIMEOUT);
        assert_eq!(timeout_from(Some("0")), POLICY_TIMEOUT);
        assert_eq!(timeout_from(Some("x")), POLICY_TIMEOUT);
        assert_eq!(timeout_from(Some("600")), Duration::from_secs(605));
    }
}

/// Why no decision came back; every variant denies with the same reason.
#[derive(Debug, thiserror::Error)]
enum Unavailable {
    #[error("hook event: {0}")]
    Event(String),
    #[error("missing {0}")]
    Env(&'static str),
    #[error("request: {0}")]
    Http(#[from] reqwest::Error),
    #[error("status {0}")]
    Status(reqwest::StatusCode),
    #[error("decision: {0}")]
    Decision(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What the hook prints for a deny.
fn deny_line(reason: &Value) -> String {
    let body = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    });
    format!("{body}\n")
}

/// Whether the hook's arguments are exactly `--check` (Python compared
/// `sys.argv[1:] == ["--check"]`).
pub fn is_check(args: &[String]) -> bool {
    args.len() == 1 && args[0] == "--check"
}

/// Asks Vesper about one tool call and prints the hook's answer: `{}` to
/// allow, a PreToolUse deny otherwise. With `--check` it asks about
/// `mcp__vesper__whoami` instead of reading stdin. Errors writing stdout are
/// returned; every other failure denies.
pub async fn policy_check<R, W>(
    args: &[String],
    env: &PolicyEnv,
    stdin: R,
    mut stdout: W,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let line = match decide(args, env, stdin).await {
        Ok(None) => "{}\n".to_string(),
        Ok(Some(reason)) => deny_line(&reason),
        Err(e) => {
            tracing::debug!(error = %e, "tool policy unavailable");
            deny_line(&Value::from(POLICY_UNAVAILABLE_REASON))
        }
    };
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await
}

/// `None` to allow, `Some(reason)` to deny. The reason is whatever JSON the
/// server sent (Python passed it through untouched).
async fn decide<R: AsyncRead + Unpin>(
    args: &[String],
    env: &PolicyEnv,
    mut stdin: R,
) -> Result<Option<Value>, Unavailable> {
    let event: Value = if is_check(args) {
        serde_json::json!({"tool_name": "mcp__vesper__whoami", "tool_input": {}})
    } else {
        let mut raw = Vec::new();
        stdin.read_to_end(&mut raw).await?;
        serde_json::from_slice(&raw).map_err(|e| Unavailable::Event(e.to_string()))?
    };
    let Value::Object(event) = event else {
        return Err(Unavailable::Event("not an object".into()));
    };
    let tool = event
        .get("tool_name")
        .ok_or(Unavailable::Event("no tool_name".into()))?;
    let input = event
        .get("tool_input")
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new()));
    request(env, tool, input).await
}

/// Apply the same endpoint, decision format, redirect restrictions and
/// failure behavior as the command-line hook to protocol permission calls.
pub fn session_policy(env: PolicyEnv) -> crate::session::PolicyFn {
    use crate::session::PolicyDecision;
    std::sync::Arc::new(move |tool, input| {
        let env = env.clone();
        Box::pin(async move {
            match request(&env, &Value::String(tool), Value::Object(input)).await {
                Ok(None) => PolicyDecision::Allow,
                Ok(Some(reason)) => PolicyDecision::Deny(
                    reason
                        .as_str()
                        .unwrap_or("Vesper denied the tool")
                        .to_owned(),
                ),
                Err(_) => PolicyDecision::Deny(POLICY_UNAVAILABLE_REASON.to_owned()),
            }
        })
    })
}

async fn request(
    env: &PolicyEnv,
    tool: &Value,
    input: Value,
) -> Result<Option<Value>, Unavailable> {
    let token = env
        .token
        .as_deref()
        .ok_or(Unavailable::Env("VESPER_POLICY_TOKEN"))?;
    let url = env
        .url
        .as_deref()
        .ok_or(Unavailable::Env("VESPER_POLICY_URL"))?;
    let mut payload = json!({ "tool": tool, "input": input });
    if let Some(dir) = env
        .project_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["project_dir"] = Value::String(dir.to_owned());
    }
    let body = payload.to_string();
    let client = reqwest::Client::builder()
        // Credentials must never follow a redirect to another origin.
        .redirect(reqwest::redirect::Policy::none())
        .timeout(env.timeout)
        .build()?;
    let mut req = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body);
    if !env.subagent_job.is_empty() {
        req = req.header("X-Vesper-Subagent-Job", env.subagent_job.as_str());
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        return Err(Unavailable::Status(resp.status()));
    }
    let decision: Value = serde_json::from_slice(&resp.bytes().await?)
        .map_err(|e| Unavailable::Decision(e.to_string()))?;
    let Value::Object(decision) = decision else {
        return Err(Unavailable::Decision("not an object".into()));
    };
    if decision.get("decision") == Some(&Value::from("allow")) {
        return Ok(None);
    }
    Ok(Some(
        decision
            .get("reason")
            .cloned()
            .unwrap_or_else(|| Value::from("Vesper denied the tool")),
    ))
}

/// The hook of a turn with no tools: denies every call without asking
/// Vesper; `--check` passes the preflight.
pub async fn no_tools<R, W>(args: &[String], mut stdin: R, mut stdout: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let line = if is_check(args) {
        "{}\n".to_string()
    } else {
        // Drain the event so the CLI never sees a broken pipe.
        tokio::io::copy(&mut stdin, &mut tokio::io::sink()).await?;
        deny_line(&Value::from(NO_TOOLS_REASON))
    };
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await
}
