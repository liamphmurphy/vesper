//! `vesper-harness agy-policy`: the native replacement for `agy_policy.py`,
//! with the same stdin/stdout contract, requests, output bytes and exit code
//! (always 0).
//!
//! - PreToolUse (fail closed): agy writes `{"toolCall": {"name", "args"}}`;
//!   the call is renamed to Vesper's tool names (`antigravity_tool`) and
//!   sent to the tool-policy endpoint; anything but an explicit allow, and
//!   any failure, prints a deny.
//! - PreInvocation / PostInvocation (ACP mode): claim pending mid-turn
//!   steers and inject them as user messages (fail open).
//! - Stop (ACP mode): a late steer continues the turn; otherwise, while
//!   background tasks run, wait for a completion notification in the
//!   conversation's `undelivered/` directory (or the wait slice) and continue
//!   so `agy acp` doesn't end the turn and kill the command.
//!
//! Known, harmless differences from the Python: the request timeouts bound
//! the whole request (urllib bounds each socket operation), and urllib's own
//! headers (`User-Agent: Python-urllib/…`, `Connection: close`) aren't sent.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::{antigravity_tool, json_truthy};

/// How long a steer claim waits before giving up (fail open).
const STEER_TIMEOUT: Duration = Duration::from_secs(3);
/// The Stop hook's default wait for a background task, below its 300 s hook
/// timeout.
pub const AGY_STOP_WAIT_DEFAULT_SECS: &str = "240";
/// How often the Stop hook looks for a completion notification.
const STOP_POLL: f64 = 0.2;
/// The Stop hook's wait when a notification is already pending or there is
/// no directory to watch.
const STOP_SHORT_WAIT: f64 = 2.0;

const UNAVAILABLE: &str =
    "Vesper tool policy is unavailable. Do not run this tool; end the turn and ask for help.";
const TASK_FINISHED: &str = "A background task finished. Review its output and continue your turn.";
const TASKS_RUNNING: &str = "Background tasks are still running. Check their status or wait for them to finish before ending your turn.";
const LATE_STEER: &str =
    "The person sent a mid-turn steer while you were wrapping up. Address it before finishing:\n\n";

/// What the hook read from `os.environ`.
#[derive(Clone, Debug, Default)]
pub struct AgyHookEnv {
    /// `VESPER_POLICY_URL`.
    pub policy_url: Option<String>,
    /// `VESPER_POLICY_TOKEN`.
    pub policy_token: Option<String>,
    /// `VESPER_STEER_URL`.
    pub steer_url: Option<String>,
    /// `VESPER_SUBAGENT_JOB_ID`.
    pub subagent_job: Option<String>,
    /// `VESPER_PROJECT_DIR`.
    pub project_dir: Option<String>,
    /// `VESPER_AGY_ACP`.
    pub acp: Option<String>,
    /// `VESPER_AGY_STOP_WAIT_SECONDS`.
    pub stop_wait: Option<String>,
    pub policy_timeout: Duration,
    pub steer_timeout: Duration,
}

impl AgyHookEnv {
    pub fn from_env() -> AgyHookEnv {
        let var = |k: &str| std::env::var(k).ok();
        AgyHookEnv {
            policy_url: var("VESPER_POLICY_URL"),
            policy_token: var("VESPER_POLICY_TOKEN"),
            steer_url: var("VESPER_STEER_URL"),
            subagent_job: var("VESPER_SUBAGENT_JOB_ID"),
            project_dir: var("VESPER_PROJECT_DIR")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            acp: var("VESPER_AGY_ACP"),
            stop_wait: var("VESPER_AGY_STOP_WAIT_SECONDS"),
            policy_timeout: crate::policy::timeout_from(
                var("VESPER_POLICY_TIMEOUT_SECS").as_deref(),
            ),
            steer_timeout: STEER_TIMEOUT,
        }
    }

    fn acp(&self) -> bool {
        self.acp.as_deref() == Some("1")
    }
}

/// Python's `str.strip()`: Unicode white space plus the ASCII separators
/// (U+001C..U+001F) Python also counts.
fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Reads the hook event from stdin and prints the hook's answer.
pub async fn agy_policy<R, W>(env: &AgyHookEnv, mut stdin: R, mut stdout: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut raw = Vec::new();
    let event = match stdin.read_to_end(&mut raw).await {
        Ok(_) => serde_json::from_slice::<Value>(&raw).ok(),
        Err(_) => None,
    };
    let answer = match event {
        Some(Value::Object(e)) if e.get("hookEventName") == Some(&Value::from("Stop")) => {
            handle_stop(env, &e).await
        }
        Some(Value::Object(e))
            if matches!(
                e.get("hookEventName").and_then(Value::as_str),
                Some("PreInvocation" | "PostInvocation")
            ) =>
        {
            let post = e.get("hookEventName") == Some(&Value::from("PostInvocation"));
            handle_invocation(env, post).await
        }
        event => pre_tool_use(env, event).await,
    };
    stdout.write_all(answer.as_bytes()).await?;
    stdout.write_all(b"\n").await?;
    stdout.flush().await
}

fn decision(d: &str, reason: Option<Value>) -> String {
    let mut m = Map::new();
    m.insert("decision".into(), Value::from(d));
    if let Some(r) = reason {
        m.insert("reason".into(), r);
    }
    Value::Object(m).to_string()
}

async fn pre_tool_use(env: &AgyHookEnv, event: Option<Value>) -> String {
    match ask_policy(env, event).await {
        Ok(None) => {
            // In ACP mode answer "allow" (not "auto_approve") so agy still
            // sends session/request_permission and RunSession's CheckTool runs
            // as a second gate, while this hook keeps blocking denied writes
            // early.
            decision(if env.acp() { "allow" } else { "auto_approve" }, None)
        }
        Ok(Some(reason)) => decision("deny", Some(reason)),
        Err(e) => {
            tracing::debug!(error = %e, "agy tool policy unavailable");
            decision("deny", Some(Value::from(UNAVAILABLE)))
        }
    }
}

/// `None` to allow, `Some(reason)` to deny with whatever reason the server
/// sent; `Err` for anything that left no decision.
async fn ask_policy(env: &AgyHookEnv, event: Option<Value>) -> Result<Option<Value>, String> {
    let event = event.ok_or("hook event is not JSON")?;
    let call = event
        .as_object()
        .and_then(|e| e.get("toolCall"))
        .ok_or("no toolCall")?
        .as_object()
        .ok_or("toolCall is not an object")?;
    let empty = Map::new();
    let args = call
        .get("args")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let name = call
        .get("name")
        .ok_or("no toolCall.name")?
        .as_str()
        .ok_or("toolCall.name is not a string")?;
    let (tool, input) = antigravity_tool(name, Some(args));
    let token = env
        .policy_token
        .as_deref()
        .ok_or("missing VESPER_POLICY_TOKEN")?;
    let url = env
        .policy_url
        .as_deref()
        .ok_or("missing VESPER_POLICY_URL")?;
    let mut payload = json!({
        "tool": tool,
        "input": input.map_or(Value::Null, Value::Object),
    });
    if let Some(dir) = env
        .project_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        payload["project_dir"] = Value::String(dir.to_owned());
    }
    let body = payload.to_string();
    let mut extra = Vec::new();
    if let Some(job) = env.subagent_job.as_deref().filter(|j| !j.is_empty()) {
        extra.push(("X-Vesper-Subagent-Job", job));
    }
    let answer = post_json(url, token, body, &extra, env.policy_timeout).await?;
    let answer = answer.as_object().ok_or("decision is not an object")?;
    if answer.get("decision") == Some(&Value::from("allow")) {
        return Ok(None);
    }
    Ok(Some(
        answer
            .get("reason")
            .cloned()
            .unwrap_or_else(|| Value::from("Vesper denied the tool")),
    ))
}

/// POSTs `body` with the bearer token and decodes the JSON answer. Redirects
/// are refused: credentials must never follow one to another origin. Any
/// status outside 2xx fails, as urllib raised for it.
async fn post_json(
    url: &str,
    token: &str,
    body: String,
    extra: &[(&str, &str)],
    timeout: Duration,
) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .body(body);
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("status {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// Claims pending mid-turn steers. Fails open ("") so a transient network
/// error never blocks a turn; subagent runs never drain parent chat steers.
async fn claim_steers(env: &AgyHookEnv) -> String {
    let steer_url = py_strip(env.steer_url.as_deref().unwrap_or(""));
    let token = py_strip(env.policy_token.as_deref().unwrap_or(""));
    let job = py_strip(env.subagent_job.as_deref().unwrap_or(""));
    if steer_url.is_empty() || token.is_empty() || !job.is_empty() {
        return String::new();
    }
    let Ok(body) = post_json(steer_url, token, "{}".into(), &[], env.steer_timeout).await else {
        return String::new();
    };
    match body.as_object().and_then(|b| b.get("combined")) {
        Some(Value::String(s)) => py_strip(s).to_string(),
        _ => String::new(),
    }
}

async fn handle_invocation(env: &AgyHookEnv, post: bool) -> String {
    let steers = claim_steers(env).await;
    if steers.is_empty() {
        return "{}".into();
    }
    let mut out = Map::new();
    out.insert("injectSteps".into(), json!([{"userMessage": steers}]));
    if post {
        out.insert("terminationBehavior".into(), Value::from("force_continue"));
    }
    Value::Object(out).to_string()
}

/// Python's `float()` of a string: surrounding white space, `inf`/`nan` and
/// underscores between digits are accepted.
fn py_float(s: &str) -> Option<f64> {
    let s = py_strip(s);
    if s.contains('_') {
        let b = s.as_bytes();
        let ok = b.iter().enumerate().all(|(i, c)| {
            *c != b'_'
                || (i > 0
                    && i + 1 < b.len()
                    && b[i - 1].is_ascii_digit()
                    && b[i + 1].is_ascii_digit())
        });
        if !ok {
            return None;
        }
        return s.replace('_', "").parse().ok();
    }
    s.parse().ok()
}

fn list_undelivered(dir: &Path) -> HashSet<OsString> {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.file_name())).collect(),
        Err(_) => HashSet::new(),
    }
}

async fn handle_stop(env: &AgyHookEnv, event: &Map<String, Value>) -> String {
    let allow = || decision("allow", None);
    let cont = |reason: String| decision("continue", Some(Value::String(reason)));
    let no_tool_call = event.get("terminationReason") == Some(&Value::from("NO_TOOL_CALL"));
    if no_tool_call {
        let steers = claim_steers(env).await;
        if !steers.is_empty() {
            return cont(format!("{LATE_STEER}{steers}"));
        }
    }
    let fully_idle = event.get("fullyIdle").is_none_or(json_truthy);
    if fully_idle || !no_tool_call {
        return allow();
    }
    let Some(mut max_wait) = py_float(
        env.stop_wait
            .as_deref()
            .unwrap_or(AGY_STOP_WAIT_DEFAULT_SECS),
    ) else {
        return allow();
    };
    if max_wait < 0.0 {
        max_wait = 0.0;
    }
    let undelivered: Option<PathBuf> = match event.get("artifactDirectoryPath") {
        Some(v) if json_truthy(v) => match v.as_str() {
            Some(dir) => Some(
                Path::new(dir)
                    .join(".system_generated")
                    .join("messages")
                    .join("undelivered"),
            ),
            // os.path.join of a non-string raised, which allowed the stop.
            None => return allow(),
        },
        _ => None,
    };
    let first_execution = !event.get("executionNum").is_some_and(json_truthy);
    let initial = undelivered
        .as_deref()
        .map(list_undelivered)
        .unwrap_or_default();

    // A completion notification that landed before this hook started on the
    // initial yield: continue at once so agy delivers it.
    if !initial.is_empty() && first_execution {
        return cont(TASK_FINISHED.into());
    }

    // Wait for a new notification (bounded below the hook's timeout) so long
    // commands don't burn model turns polling. The arithmetic follows
    // Python's floats: min() keeps its first argument unless the second is
    // smaller, and a NaN budget never waits.
    let budget = if undelivered.is_none() || !initial.is_empty() {
        if STOP_SHORT_WAIT < max_wait {
            STOP_SHORT_WAIT
        } else {
            max_wait
        }
    } else {
        max_wait
    };
    let start = Instant::now();
    let mut completed = false;
    loop {
        let elapsed = start.elapsed().as_secs_f64();
        if elapsed.partial_cmp(&budget) != Some(std::cmp::Ordering::Less) {
            break;
        }
        let current = undelivered
            .as_deref()
            .map(list_undelivered)
            .unwrap_or_default();
        if current.difference(&initial).next().is_some() {
            completed = true;
            break;
        }
        let remaining = budget - start.elapsed().as_secs_f64();
        if remaining <= 0.0 {
            break;
        }
        let nap = if remaining < STOP_POLL {
            remaining
        } else {
            STOP_POLL
        };
        if let Ok(d) = Duration::try_from_secs_f64(nap) {
            tokio::time::sleep(d).await;
        }
    }
    cont(
        if completed {
            TASK_FINISHED
        } else {
            TASKS_RUNNING
        }
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_python() {
        for (s, want) in [
            (" 5 ", Some(5.0)),
            ("0.25", Some(0.25)),
            ("1_000", Some(1000.0)),
            ("1__0", None),
            ("_1", None),
            ("inf", Some(f64::INFINITY)),
            ("-1", Some(-1.0)),
            ("x", None),
        ] {
            assert_eq!(py_float(s), want, "{s}");
        }
        assert!(py_float("nan").is_some_and(f64::is_nan));
    }

    #[test]
    fn strip_like_python() {
        assert_eq!(py_strip("\u{1c} a \u{85}\n"), "a");
    }
}
