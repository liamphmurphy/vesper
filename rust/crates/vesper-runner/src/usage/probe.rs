//! Active usage checks through each harness CLI's control protocol: Claude's
//! `get_usage` control request, Codex app-server's `account/rateLimits/read`
//! and `agy -p /usage`. None sends a prompt or spends tokens. Ported from
//! `server/internal/usage/probe.go`.

use std::ffi::{OsStr, OsString};
use std::process::Stdio;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::parse::{
    Snapshot, nullable, parse_antigravity_usage, parse_claude_usage, parse_codex_rate_limits,
};

/// Bounds one CLI check.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(25);

/// The longest line read from a CLI, as Go's `bufio.Scanner` buffer there.
const MAX_LINE: usize = 4 << 20;

/// Why a check gave no reading.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
    /// The CLI has no plan login to read limits for (Go `ErrSignedOut`).
    /// Carries what the CLI did say, e.g. Claude's plan name, for the
    /// signed-out reading the service saves.
    #[error("harness CLI is not signed in to a plan")]
    SignedOut(Box<Snapshot>),
    /// The CLI predates the request (Go `ErrOutdated`).
    #[error("harness CLI is too old to report usage")]
    Outdated,
    /// Anything else: the check failed and is retried later.
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl ProbeError {
    fn failed(msg: impl Into<String>) -> Self {
        Self::Failed(msg.into())
    }

    fn signed_out(harness: &str, now: DateTime<Utc>) -> Self {
        Self::SignedOut(Box::new(Snapshot::empty(harness, now)))
    }
}

/// Starts Claude Code with nothing that could act: no tools, MCP servers,
/// settings files, hooks or saved session. Only control requests are sent.
const CLAUDE_ARGS: [&str; 16] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--tools",
    "",
    "--strict-mcp-config",
    "--mcp-config",
    r#"{"mcpServers":{}}"#,
    "--setting-sources",
    "",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

/// The command that answers a harness's usage check, by binary name.
pub fn argv(harness: &str) -> Result<Vec<String>, ProbeError> {
    let argv: Vec<&str> = match harness {
        HARNESS_CLAUDE_CODE => std::iter::once("claude").chain(CLAUDE_ARGS).collect(),
        HARNESS_CODEX => vec!["codex", "app-server", "-c", "features.plugins=false"],
        HARNESS_ANTIGRAVITY => vec!["agy", "-p", "/usage", "--output-format", "stream-json"],
        _ => return Err(ProbeError::failed("unsupported harness")),
    };
    Ok(argv.into_iter().map(str::to_owned).collect())
}

/// Asks a running [`argv`] process for its allowance over its stdin and
/// stdout. Anything but Claude and Antigravity is spoken to as Codex.
pub async fn converse<W, R>(harness: &str, input: W, out: R) -> Result<Snapshot, ProbeError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    match harness {
        HARNESS_CLAUDE_CODE => converse_claude(input, out, Utc::now).await,
        HARNESS_ANTIGRAVITY => converse_antigravity(out, Utc::now).await,
        _ => converse_codex(input, out, Utc::now).await,
    }
}

/// The variable naming the fake backend's stand-in binary for `harness`.
fn bin_override(harness: &str) -> &'static str {
    match harness {
        HARNESS_CLAUDE_CODE => "RUNNER_CLAUDE_BIN",
        HARNESS_CODEX => "RUNNER_CODEX_BIN",
        HARNESS_ANTIGRAVITY => "RUNNER_ANTIGRAVITY_BIN",
        _ => "",
    }
}

/// Reads a harness's allowance through the fake backend's stand-in binary
/// (`RUNNER_CLAUDE_BIN`, `RUNNER_CODEX_BIN`, `RUNNER_ANTIGRAVITY_BIN`), over
/// the CLI's control protocol. Without one it refuses: the API never runs a
/// real CLI on the host. It never sends a prompt, starts inference, or reads
/// credentials. Dropping the future kills the CLI.
pub async fn probe(harness: &str) -> Result<Snapshot, ProbeError> {
    // Collected first: `VarsOs` can't be held across an await in a Send future.
    let env: Vec<_> = std::env::vars_os().collect();
    probe_with_env(harness, |k| std::env::var_os(k), env).await
}

/// [`probe`] with the process environment passed in, so tests need not
/// change the real one.
async fn probe_with_env(
    harness: &str,
    lookup: impl Fn(&str) -> Option<OsString>,
    base_env: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Snapshot, ProbeError> {
    let argv = argv(harness)?;
    let var = bin_override(harness);
    let bin = lookup(var).unwrap_or_default();
    if bin.is_empty() {
        return Err(ProbeError::failed(format!(
            "usage: {var} is not set; only a fake harness is checked on the host"
        )));
    }
    let talks_back = harness != HARNESS_ANTIGRAVITY;
    let mut cmd = Command::new(&bin);
    cmd.args(&argv[1..])
        // Keep repository instructions, hooks and MCP configs out of the check.
        .current_dir(std::env::temp_dir())
        .env_clear()
        .envs(probe_env(base_env))
        .stdin(if talks_back {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|_| ProbeError::failed("harness CLI could not start"))?;
    let stdin = child.stdin.take();
    let Some(stdout) = child.stdout.take() else {
        return Err(ProbeError::failed("harness CLI could not start"));
    };
    let talk = async {
        match stdin {
            Some(stdin) => converse(harness, stdin, stdout).await,
            None => converse(harness, tokio::io::sink(), stdout).await,
        }
    };
    // Go's context deadline kills the CLI, whose closed stdout ends the
    // conversation; the result is the same "ended" error.
    let result = tokio::time::timeout(PROBE_TIMEOUT, talk)
        .await
        .unwrap_or_else(|_| Err(ended(harness)));
    // stdin was dropped with the conversation; the answer is in, so the CLI
    // is no longer needed.
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

fn ended(harness: &str) -> ProbeError {
    let name = match harness {
        HARNESS_CLAUDE_CODE => "claude",
        HARNESS_ANTIGRAVITY => "antigravity",
        _ => "codex",
    };
    ProbeError::failed(format!("{name} ended before reporting usage"))
}

/// Keeps a parent agent session's variables from steering the check and stops
/// the CLI from updating itself mid-check.
fn probe_env(base: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let mut out: Vec<_> = base
        .into_iter()
        .filter(|(k, _)| {
            let k = k.to_string_lossy();
            k != "CLAUDECODE" && !k.starts_with("CLAUDE_CODE_")
        })
        .collect();
    out.push((
        OsStr::new("DISABLE_AUTOUPDATER").into(),
        OsStr::new("1").into(),
    ));
    out
}

/// Newline-delimited reads that behave like Go's `bufio.Scanner` with a 4 MiB
/// buffer: a trailing `\r` is dropped, and a longer line ends the stream.
struct Lines<R> {
    r: BufReader<R>,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    fn new(r: R) -> Self {
        Self {
            r: BufReader::new(r),
            buf: Vec::new(),
        }
    }

    /// The next line parsed as JSON, skipping lines that aren't; `None` at
    /// the end of the stream or on a read error.
    async fn next_json(&mut self) -> Option<Value> {
        loop {
            self.buf.clear();
            let n = (&mut self.r)
                .take(MAX_LINE as u64)
                .read_until(b'\n', &mut self.buf)
                .await
                .ok()?;
            if n == 0 {
                return None;
            }
            if self.buf.last() == Some(&b'\n') {
                self.buf.pop();
                if self.buf.last() == Some(&b'\r') {
                    self.buf.pop();
                }
            } else if n == MAX_LINE {
                return None;
            }
            if let Ok(v) = serde_json::from_slice(&self.buf) {
                return Some(v);
            }
        }
    }
}

/// Writes one JSON value and a newline, as Go's `json.Encoder` does.
async fn send<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> Result<(), ProbeError> {
    let mut line = serde_json::to_vec(v).map_err(|e| ProbeError::failed(e.to_string()))?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    Ok(())
}

async fn converse_claude<W, R>(
    mut input: W,
    out: R,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<Snapshot, ProbeError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    #[derive(Default, Deserialize)]
    struct Response {
        #[serde(default, deserialize_with = "nullable")]
        subtype: String,
        #[serde(default, deserialize_with = "nullable")]
        request_id: String,
        #[serde(default, deserialize_with = "nullable")]
        error: String,
        #[serde(default)]
        response: Option<Value>,
    }
    #[derive(Deserialize)]
    struct Msg {
        #[serde(default, deserialize_with = "nullable", rename = "type")]
        kind: String,
        #[serde(default, deserialize_with = "nullable")]
        response: Response,
    }
    for req in [
        json!({"type": "control_request", "request_id": "initialize", "request": {"subtype": "initialize"}}),
        json!({"type": "control_request", "request_id": "usage", "request": {"subtype": "get_usage", "skip_behaviors": true}}),
    ] {
        send(&mut input, &req).await?;
    }
    let mut lines = Lines::new(out);
    while let Some(line) = lines.next_json().await {
        let Ok(msg) = Msg::deserialize(&line) else {
            continue;
        };
        if msg.kind != "control_response" || msg.response.request_id != "usage" {
            continue;
        }
        if msg.response.subtype != "success" {
            let e = msg.response.error.to_lowercase();
            if e.contains("unsupported") || e.contains("unknown") {
                return Err(ProbeError::Outdated);
            }
            return Err(ProbeError::failed("claude usage request failed"));
        }
        let snap = parse_claude_usage(&msg.response.response.unwrap_or_default(), now());
        if !snap.available {
            return Err(ProbeError::SignedOut(Box::new(snap)));
        }
        return Ok(snap);
    }
    Err(ProbeError::failed("claude ended before reporting usage"))
}

async fn converse_codex<W, R>(
    mut input: W,
    out: R,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<Snapshot, ProbeError>
where
    W: AsyncWrite + Unpin,
    R: AsyncRead + Unpin,
{
    #[derive(Deserialize)]
    struct RpcError {
        #[serde(default, deserialize_with = "nullable")]
        code: i64,
        #[serde(default, deserialize_with = "nullable")]
        message: String,
    }
    #[derive(Deserialize)]
    struct Msg {
        #[serde(default, deserialize_with = "nullable")]
        id: i64,
        #[serde(default)]
        error: Option<RpcError>,
        #[serde(default)]
        result: Option<Value>,
    }
    send(
        &mut input,
        &json!({"id": 1, "method": "initialize", "params": {"clientInfo": {"name": "vesper_usage", "version": "1.0"}, "capabilities": {}}}),
    )
    .await?;
    let mut lines = Lines::new(out);
    while let Some(line) = lines.next_json().await {
        let Ok(msg) = Msg::deserialize(&line) else {
            continue;
        };
        if msg.id == 0 {
            continue; // notifications
        }
        if let Some(err) = msg.error {
            let m = err.message.to_lowercase();
            if err.code == -32601 || m.contains("unknown variant") || m.contains("method not found")
            {
                return Err(ProbeError::Outdated);
            }
            if m.contains("authentication") || m.contains("not logged in") {
                return Err(ProbeError::signed_out(HARNESS_CODEX, now()));
            }
            return Err(ProbeError::failed("codex usage request failed"));
        }
        match msg.id {
            1 => {
                send(&mut input, &json!({"method": "initialized"})).await?;
                send(
                    &mut input,
                    &json!({"id": 2, "method": "account/rateLimits/read"}),
                )
                .await?;
            }
            2 => {
                let snap = parse_codex_rate_limits(&msg.result.unwrap_or_default(), now());
                if !snap.available {
                    return Err(ProbeError::failed("codex reported no plan limits"));
                }
                return Ok(snap);
            }
            _ => {}
        }
    }
    Err(ProbeError::failed("codex ended before reporting usage"))
}

async fn converse_antigravity<R: AsyncRead + Unpin>(
    out: R,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<Snapshot, ProbeError> {
    #[derive(Deserialize)]
    struct Command {
        #[serde(default, deserialize_with = "nullable")]
        name: String,
    }
    #[derive(Deserialize)]
    struct ResultMsg {
        #[serde(default, deserialize_with = "nullable")]
        status: String,
        #[serde(default, deserialize_with = "nullable")]
        error: String,
        #[serde(default)]
        command: Option<Command>,
    }
    #[derive(Deserialize)]
    struct Msg {
        #[serde(default, deserialize_with = "nullable")]
        event: String,
        #[serde(default)]
        command: Option<Command>,
        #[serde(default)]
        result: Option<ResultMsg>,
    }
    let names_usage = |c: &Option<Command>| c.as_ref().is_some_and(|c| c.name == "usage");
    let mut lines = Lines::new(out);
    while let Some(line) = lines.next_json().await {
        let Ok(msg) = Msg::deserialize(&line) else {
            continue;
        };
        if msg.event == "command_result" && names_usage(&msg.command) {
            return Ok(parse_antigravity_usage(&line, now()));
        }
        let Some(result) = msg.result.filter(|_| msg.event == "result") else {
            continue;
        };
        if result.status.eq_ignore_ascii_case("ERROR") {
            let e = result.error.to_lowercase();
            let any = |needles: &[&str]| needles.iter().any(|n| e.contains(n));
            if any(&[
                "auth",
                "login",
                "logged in",
                "sign in",
                "unauthorized",
                "credential",
            ]) {
                return Err(ProbeError::signed_out(HARNESS_ANTIGRAVITY, now()));
            }
            if any(&["unknown command", "unsupported"]) {
                return Err(ProbeError::Outdated);
            }
            return Err(ProbeError::failed("antigravity usage request failed"));
        }
        if names_usage(&result.command) {
            return Ok(parse_antigravity_usage(&line, now()));
        }
        return Ok(Snapshot::empty(HARNESS_ANTIGRAVITY, now()));
    }
    Err(ProbeError::failed(
        "antigravity ended before reporting usage",
    ))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 9, 18, 0, 0).unwrap()
    }

    /// A stand-in CLI answering each line written to it with canned output.
    /// Returns the ends the caller writes to and reads from; the in-memory
    /// pipes are large enough that several requests can't deadlock.
    fn fake_cli(
        answer: impl Fn(&str) -> Vec<&'static str> + Send + 'static,
    ) -> (DuplexStream, DuplexStream) {
        let (caller_in, cli_in) = tokio::io::duplex(1 << 16);
        let (mut cli_out, caller_out) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let mut lines = BufReader::new(cli_in).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                for o in answer(&line) {
                    if cli_out
                        .write_all(format!("{o}\n").as_bytes())
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
        });
        (caller_in, caller_out)
    }

    #[tokio::test]
    async fn converse_claude_reads_usage() {
        let (input, out) = fake_cli(|line| {
            if line.contains(r#""initialize""#) {
                vec![
                    r#"{"type":"control_response","response":{"subtype":"success","request_id":"initialize","response":{}}}"#,
                ]
            } else if line.contains(r#""get_usage""#) {
                vec![
                    r#"{"type":"system","subtype":"status"}"#,
                    r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"subscription_type":"pro","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":12,"resets_at":"2026-11-09T21:20:00Z"}}}}}"#,
                ]
            } else {
                vec![]
            }
        });
        let s = converse_claude(input, out, now).await.unwrap();
        assert!(
            s.plan == "pro" && s.windows.len() == 1 && s.windows[0].used_percent == 12.0,
            "{s:?}"
        );
    }

    #[tokio::test]
    async fn converse_claude_outdated() {
        let (input, out) = fake_cli(|line| {
            if line.contains(r#""get_usage""#) {
                vec![
                    r#"{"type":"control_response","response":{"subtype":"error","request_id":"usage","error":"Unsupported control request subtype: get_usage"}}"#,
                ]
            } else {
                vec![]
            }
        });
        let err = converse_claude(input, out, now).await.unwrap_err();
        assert!(matches!(err, ProbeError::Outdated), "{err:?}");
    }

    #[tokio::test]
    async fn converse_claude_signed_out_keeps_the_plan() {
        let (input, out) = fake_cli(|line| {
            if line.contains(r#""get_usage""#) {
                vec![
                    r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":{"subscription_type":"pro","rate_limits_available":false}}}"#,
                ]
            } else {
                vec![]
            }
        });
        match converse_claude(input, out, now).await {
            Err(ProbeError::SignedOut(s)) => assert_eq!(s.plan, "pro"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn converse_codex_reads_rate_limits() {
        let (input, out) = fake_cli(|line| {
            if line.contains(r#""initialize""#) {
                vec![
                    r#"{"id":1,"result":{"userAgent":"vesper/0.167.0"}}"#,
                    r#"{"method":"configWarning","params":{}}"#,
                ]
            } else if line.contains(r#""account/rateLimits/read""#) {
                vec![
                    r#"{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":46,"windowDurationMins":300}}}}"#,
                ]
            } else {
                vec![]
            }
        });
        let s = converse_codex(input, out, now).await.unwrap();
        assert!(
            s.windows.len() == 1 && s.windows[0].used_percent == 46.0,
            "{s:?}"
        );
    }

    #[tokio::test]
    async fn converse_codex_signed_out() {
        let (input, out) = fake_cli(|line| {
            if line.contains(r#""initialize""#) {
                vec![r#"{"id":1,"result":{}}"#]
            } else if line.contains(r#""account/rateLimits/read""#) {
                // What codex 0.167.0 answered with no login.
                vec![
                    r#"{"error":{"code":-32600,"message":"codex account authentication required to read rate limits"},"id":2}"#,
                ]
            } else {
                vec![]
            }
        });
        match converse_codex(input, out, now).await {
            Err(ProbeError::SignedOut(s)) => assert_eq!(s.harness, "codex"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn converse_codex_ended() {
        let err = converse_codex(tokio::io::sink(), tokio::io::empty(), now)
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "codex ended before reporting usage");
    }

    #[test]
    fn probe_env_drops_claude_session_variables() {
        let base = [
            ("PATH", "/bin"),
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_ENTRYPOINT", "cli"),
            ("HOME", "/h"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env: Vec<String> = probe_env(base)
            .into_iter()
            .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
            .collect();
        assert_eq!(env.join(" "), "PATH=/bin HOME=/h DISABLE_AUTOUPDATER=1");
    }

    /// The API only ever checks a stand-in harness on the host; with no
    /// RUNNER_*_BIN it must not fall through to a real, logged-in CLI on PATH.
    #[tokio::test]
    async fn probe_refuses_without_fake_binary() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        for name in ["claude", "codex"] {
            let p = dir.path().join(name);
            std::fs::write(&p, "#!/bin/sh\n: >\"$0.ran\"\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = dir.path().as_os_str().to_owned();
        let lookup = |k: &str| match k {
            "PATH" => Some(path.clone()),
            _ => Some(OsString::new()),
        };
        for h in [HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY] {
            let env = [(OsString::from("PATH"), path.clone())];
            assert!(
                probe_with_env(h, lookup, env).await.is_err(),
                "{h}: probed without a fake binary"
            );
        }
        for name in ["claude", "codex"] {
            assert!(
                !dir.path().join(format!("{name}.ran")).exists(),
                "{name} on PATH ran"
            );
        }
    }

    /// A stand-in binary is run with the usage argv and spoken to over stdio.
    #[tokio::test]
    async fn probe_runs_the_stand_in_binary() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("agy");
        let line = r#"{"event":"command_result","command":{"name":"usage","data":{"groups":[{"display_name":"Gemini","window":"5h","used_percentage":28}]}}}"#;
        std::fs::write(
            &bin,
            format!("#!/bin/sh\n[ \"$*\" = '-p /usage --output-format stream-json' ] && [ \"$DISABLE_AUTOUPDATER\" = 1 ] && echo '{line}'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bin = bin.into_os_string();
        let lookup = |k: &str| (k == "RUNNER_ANTIGRAVITY_BIN").then(|| bin.clone());
        let s = probe_with_env(
            HARNESS_ANTIGRAVITY,
            lookup,
            std::env::vars_os().collect::<Vec<_>>(),
        )
        .await
        .unwrap();
        assert!(s.available && s.windows[0].used_percent == 28.0, "{s:?}");
    }

    #[tokio::test]
    async fn converse_antigravity_reads_usage_and_sign_in_errors() {
        let out: &[u8] = br#"{"event":"command_result","command":{"name":"usage","data":{"groups":[{"display_name":"Gemini","window":"5h","used_percentage":28,"reset_time":"2026-11-09T21:20:00Z"}]}}}
"#;
        let s = converse_antigravity(out, now).await.unwrap();
        assert!(
            s.available && s.windows.len() == 1 && s.windows[0].used_percent == 28.0,
            "{s:?}"
        );
        let err_out: &[u8] = br#"{"event":"result","result":{"status":"ERROR","error":"authentication failed or timed out"}}
"#;
        let err = converse_antigravity(err_out, now).await.unwrap_err();
        assert!(matches!(err, ProbeError::SignedOut(_)), "{err:?}");
    }

    #[tokio::test]
    async fn lines_drop_cr_and_skip_non_json() {
        let src: &[u8] = b"not json\r\n{\"a\":1}\r\n{\"b\":2}";
        let mut lines = Lines::new(src);
        assert_eq!(lines.next_json().await, Some(json!({"a":1})));
        assert_eq!(lines.next_json().await, Some(json!({"b":2})));
        assert_eq!(lines.next_json().await, None);
    }
}
