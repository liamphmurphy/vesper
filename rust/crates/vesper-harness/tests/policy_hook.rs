//! The native PreToolUse hooks against a fake policy server: the in-process
//! API, the `vesper-harness` binary, and byte parity with the Python hooks.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use vesper_harness::policy::*;

/// One request the fake policy server received.
#[derive(Debug)]
struct Received {
    method: String,
    path: String,
    /// Lower-cased names.
    headers: Vec<(String, String)>,
    body: String,
}

impl Received {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What the fake server answers: a raw status line + headers + body, or a
/// stall longer than any test timeout.
#[derive(Clone)]
enum Reply {
    Http(String, String),
    Stall,
}

fn ok(body: &str) -> Reply {
    Reply::Http("200 OK".into(), body.to_string())
}

/// A one-connection-at-a-time HTTP/1.1 server on loopback, without a web
/// framework, so the test sees exactly what the hook put on the wire.
async fn serve(reply: Reply) -> (String, mpsc::UnboundedReceiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/policy/check",
        listener.local_addr().unwrap()
    );
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let head_end = loop {
                let n = conn.read(&mut chunk).await.unwrap();
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let head = String::from_utf8(buf[..head_end].to_vec()).unwrap();
            let mut lines = head.split("\r\n");
            let mut start = lines.next().unwrap().split(' ');
            let method = start.next().unwrap().to_string();
            let path = start.next().unwrap().to_string();
            let headers: Vec<(String, String)> = lines
                .filter(|l| !l.is_empty())
                .map(|l| {
                    let (k, v) = l.split_once(':').unwrap();
                    (k.trim().to_ascii_lowercase(), v.trim().to_string())
                })
                .collect();
            let len: usize = headers
                .iter()
                .find(|(k, _)| k == "content-length")
                .map_or(0, |(_, v)| v.parse().unwrap());
            while buf.len() < head_end + len {
                let n = conn.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
            }
            let body = String::from_utf8(buf[head_end..head_end + len].to_vec()).unwrap();
            let _ = tx.send(Received {
                method,
                path,
                headers,
                body,
            });
            match &reply {
                Reply::Stall => tokio::time::sleep(Duration::from_secs(30)).await,
                Reply::Http(status, body) => {
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    conn.write_all(resp.as_bytes()).await.unwrap();
                }
            }
        }
    });
    (url, rx)
}

fn env(url: &str) -> PolicyEnv {
    PolicyEnv {
        url: Some(url.to_string()),
        token: Some("tok-123".into()),
        subagent_job: String::new(),
        project_dir: None,
        timeout: Duration::from_secs(5),
    }
}

async fn run_check(args: &[&str], env: &PolicyEnv, stdin: &str) -> String {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    policy_check(&args, env, stdin.as_bytes(), &mut out)
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

fn deny(reason: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        })
    )
}

fn parse_json(s: &str) -> Value {
    serde_json::from_str(s).expect("valid json")
}

const EVENT: &str = r#"{"session_id":"s","tool_name":"Bash","tool_input":{"command":"ls é"}}"#;

#[tokio::test]
async fn allow_posts_the_tool_and_prints_empty_object() {
    let (url, mut rx) = serve(ok(r#"{"decision":"allow"}"#)).await;
    assert_eq!(run_check(&[], &env(&url), EVENT).await, "{}\n");
    let got = rx.recv().await.unwrap();
    assert_eq!(got.method, "POST");
    assert_eq!(got.path, "/api/v1/policy/check");
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(got.header("authorization"), Some("Bearer tok-123"));
    assert_eq!(got.header("x-vesper-subagent-job"), None);
    assert_eq!(
        parse_json(&got.body),
        serde_json::json!({"tool": "Bash", "input": {"command": "ls é"}})
    );
}

#[tokio::test]
async fn deny_passes_the_reason_through() {
    let (url, _rx) = serve(ok(
        r#"{"decision":"deny","reason":"Not in this scope — ask."}"#,
    ))
    .await;
    assert_eq!(
        run_check(&[], &env(&url), EVENT).await,
        deny("Not in this scope — ask.")
    );
}

#[tokio::test]
async fn deny_without_reason_uses_the_default() {
    let (url, _rx) = serve(ok(r#"{"decision":"ask"}"#)).await;
    assert_eq!(
        run_check(&[], &env(&url), EVENT).await,
        deny("Vesper denied the tool")
    );
}

#[tokio::test]
async fn missing_tool_input_sends_empty_object_and_subagent_header() {
    let (url, mut rx) = serve(ok(r#"{"decision":"allow"}"#)).await;
    let mut e = env(&url);
    e.subagent_job = "job-9".into();
    assert_eq!(run_check(&[], &e, r#"{"tool_name":"Read"}"#).await, "{}\n");
    let got = rx.recv().await.unwrap();
    assert_eq!(got.header("x-vesper-subagent-job"), Some("job-9"));
    assert_eq!(
        parse_json(&got.body),
        serde_json::json!({"tool": "Read", "input": {}})
    );
}

#[tokio::test]
async fn check_asks_about_whoami_without_reading_stdin() {
    let (url, mut rx) = serve(ok(r#"{"decision":"allow"}"#)).await;
    assert_eq!(
        run_check(&["--check"], &env(&url), "not json").await,
        "{}\n"
    );
    assert_eq!(
        parse_json(&rx.recv().await.unwrap().body),
        serde_json::json!({"tool": "mcp__vesper__whoami", "input": {}})
    );
}

#[tokio::test]
async fn failures_deny_as_unavailable() {
    let unavailable = deny(POLICY_UNAVAILABLE_REASON);
    let (url, _rx) = serve(Reply::Http(
        "503 Service Unavailable".into(),
        r#"{"decision":"allow"}"#.into(),
    ))
    .await;
    assert_eq!(
        run_check(&[], &env(&url), EVENT).await,
        unavailable,
        "non-2xx"
    );
    let (url, _rx) = serve(ok("not json")).await;
    assert_eq!(
        run_check(&[], &env(&url), EVENT).await,
        unavailable,
        "bad decision"
    );
    let (url, _rx) = serve(ok("[]")).await;
    assert_eq!(
        run_check(&[], &env(&url), EVENT).await,
        unavailable,
        "decision not an object"
    );
    assert_eq!(
        run_check(&[], &env(&url), "{").await,
        unavailable,
        "bad event"
    );
    assert_eq!(
        run_check(&[], &env(&url), "{}").await,
        unavailable,
        "no tool_name"
    );
    let mut e = env(&url);
    e.token = None;
    assert_eq!(run_check(&[], &e, EVENT).await, unavailable, "no token");
    let mut e = env(&url);
    e.url = None;
    assert_eq!(run_check(&[], &e, EVENT).await, unavailable, "no url");
    // Nothing listens on a port we just released.
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    assert_eq!(
        run_check(&[], &env(&format!("http://{closed}/")), EVENT).await,
        unavailable,
        "refused"
    );
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let (target, mut target_rx) = serve(ok(r#"{"decision":"allow"}"#)).await;
    // The status line carries the Location header: the fake server writes
    // it verbatim.
    for status in ["302 Found", "307 Temporary Redirect"] {
        let (redirect, mut redirect_rx) = serve(Reply::Http(
            format!("{status}\r\nLocation: {target}"),
            String::new(),
        ))
        .await;
        assert_eq!(
            run_check(&[], &env(&redirect), EVENT).await,
            deny(POLICY_UNAVAILABLE_REASON)
        );
        assert!(redirect_rx.recv().await.is_some());
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(200), target_rx.recv())
            .await
            .is_err(),
        "credentials followed the redirect"
    );
}

#[tokio::test]
async fn a_stalled_server_times_out_and_denies() {
    let (url, _rx) = serve(Reply::Stall).await;
    let mut e = env(&url);
    e.timeout = Duration::from_millis(300);
    let started = std::time::Instant::now();
    assert_eq!(
        run_check(&[], &e, EVENT).await,
        deny(POLICY_UNAVAILABLE_REASON)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn no_tools_denies_everything_but_the_check() {
    let mut out = Vec::new();
    no_tools(&["--check".to_string()], "".as_bytes(), &mut out)
        .await
        .unwrap();
    assert_eq!(out, b"{}\n");
    let mut out = Vec::new();
    no_tools(&[], EVENT.as_bytes(), &mut out).await.unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), deny(NO_TOOLS_REASON));
    // Only exactly ["--check"] is the preflight.
    let mut out = Vec::new();
    no_tools(
        &["--check".to_string(), "x".to_string()],
        "".as_bytes(),
        &mut out,
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), deny(NO_TOOLS_REASON));
}

/// Runs a hook command with the policy env and stdin, returning stdout and
/// whether it exited 0.
async fn run_command(program: &str, args: &[&str], url: &str, stdin: &str) -> (String, bool) {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .env("VESPER_POLICY_URL", url)
        .env("VESPER_POLICY_TOKEN", "tok-123")
        .env_remove("VESPER_SUBAGENT_JOB_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.as_bytes()).await.unwrap();
    drop(input);
    let out = child.wait_with_output().await.unwrap();
    (String::from_utf8(out.stdout).unwrap(), out.status.success())
}

#[tokio::test]
async fn binary_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_vesper-harness");
    let (url, mut rx) = serve(ok(r#"{"decision":"deny","reason":"nope"}"#)).await;
    assert_eq!(
        run_command(bin, &["policy-check"], &url, EVENT).await,
        (deny("nope"), true)
    );
    assert_eq!(
        rx.recv().await.unwrap().header("authorization"),
        Some("Bearer tok-123")
    );
    assert_eq!(
        run_command(bin, &["no-tools", "--check"], &url, "").await,
        ("{}\n".to_string(), true)
    );
    assert_eq!(
        run_command(bin, &["no-tools"], &url, EVENT).await,
        (deny(NO_TOOLS_REASON), true)
    );
    let (out, ok) = run_command(bin, &["bogus"], &url, "").await;
    assert!(out.is_empty() && !ok);
}

/// The native hooks print what the Python scripts print, byte for byte, for
/// the same server replies. Skipped where python3 isn't installed.
#[tokio::test]
async fn matches_the_python_hooks() {
    let Some(python) = ["/usr/bin/python3", "/usr/local/bin/python3"]
        .into_iter()
        .find(|p| Path::new(p).exists())
    else {
        eprintln!("python3 not found; skipping parity test");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let tool_hook = dir.path().join("tool_hook.py");
    let no_tools_hook = dir.path().join("no_tools_hook.py");
    std::fs::write(&tool_hook, vesper_harness::core::TOOL_HOOK_SCRIPT).unwrap();
    std::fs::write(&no_tools_hook, vesper_harness::core::NO_TOOLS_HOOK_SCRIPT).unwrap();
    let (tool_hook, no_tools_hook) = (tool_hook.to_str().unwrap(), no_tools_hook.to_str().unwrap());
    let replies = [
        ok(r#"{"decision":"allow"}"#),
        ok(r#"{"decision":"deny","reason":"Nope — \"quoted\"\n😀"}"#),
        // Single-key: members of a JSON object reason come back sorted.
        ok(r#"{"decision":"deny","reason":{"n":[1.5,1e-7,null,true]}}"#),
        ok(r#"{"decision":"deny"}"#),
        ok("garbage"),
        Reply::Http("500 Internal Server Error".into(), "{}".into()),
    ];
    let bin = env!("CARGO_BIN_EXE_vesper-harness");
    for reply in replies {
        for (args, stdin) in [(vec![], EVENT), (vec!["--check"], ""), (vec![], "{")] {
            let (url, mut rx) = serve(reply.clone()).await;
            let mut py_args = vec!["-I", tool_hook];
            py_args.extend(&args);
            let py = run_command(python, &py_args, &url, stdin).await;
            let py_body = rx.try_recv().ok().map(|r| r.body);
            let mut native_args = vec!["policy-check"];
            native_args.extend(&args);
            let native = run_command(bin, &native_args, &url, stdin).await;
            let native_body = rx.try_recv().ok().map(|r| r.body);
            assert_eq!(native.1, py.1, "exit status, args {args:?} stdin {stdin:?}");
            assert_eq!(
                parse_json(&native.0),
                parse_json(&py.0),
                "args {args:?} stdin {stdin:?}"
            );
            assert_eq!(
                native_body.as_deref().map(parse_json),
                py_body.as_deref().map(parse_json),
                "request body, args {args:?}"
            );
        }
    }
    for (args, stdin) in [(vec![], EVENT), (vec!["--check"], "")] {
        let mut py_args = vec!["-I", no_tools_hook];
        py_args.extend(&args);
        let mut native_args = vec!["no-tools"];
        native_args.extend(&args);
        let native = run_command(bin, &native_args, "", stdin).await;
        let py = run_command(python, &py_args, "", stdin).await;
        assert_eq!(native.1, py.1);
        assert_eq!(parse_json(&native.0), parse_json(&py.0));
    }
}

/// The Python hooks wait as long as the native hook for a policy decision:
/// the turn's approval wait plus the grace, else 15 s. With a fixed 15 s a
/// host approval card failed as "tool policy is unavailable" before the
/// person could answer it. Skipped where python3 isn't installed.
#[test]
fn python_hooks_wait_for_the_approval_like_the_native_hook() {
    let Some(python) = ["/usr/bin/python3", "/usr/local/bin/python3"]
        .into_iter()
        .find(|p| Path::new(p).exists())
    else {
        eprintln!("python3 not found; skipping");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let scripts = [
        ("tool_hook.py", vesper_harness::core::TOOL_HOOK_SCRIPT),
        (
            "agy_policy.py",
            vesper_harness::antigravity::AGY_POLICY_SCRIPT,
        ),
    ];
    for (name, body) in scripts {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        for raw in [
            None,
            Some(""),
            Some("0"),
            Some("x"),
            Some(" 600 "),
            Some("30"),
        ] {
            let mut cmd = std::process::Command::new(python);
            cmd.args([
                "-I",
                "-c",
                "import runpy,sys; print(runpy.run_path(sys.argv[1])['policy_timeout']())",
                path.to_str().unwrap(),
            ])
            .env_remove("VESPER_POLICY_TIMEOUT_SECS");
            if let Some(v) = raw {
                cmd.env("VESPER_POLICY_TIMEOUT_SECS", v);
            }
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let secs: u64 = String::from_utf8(out.stdout)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert_eq!(
                Duration::from_secs(secs),
                timeout_from(raw),
                "{name} with VESPER_POLICY_TIMEOUT_SECS={raw:?}"
            );
        }
    }
}
