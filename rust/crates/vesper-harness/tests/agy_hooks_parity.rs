//! `vesper-harness agy-policy` and `vesper-harness agy-launch` against the
//! Python scripts they replace (agy_policy.py, agy_launch.py), run on the
//! same inputs: identical stdout bytes, requests, exit codes and files.
//! Skipped where python3 isn't installed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use vesper_harness::antigravity::{AGY_LAUNCH_SCRIPT, AGY_POLICY_SCRIPT, Antigravity};
use vesper_harness::core::{Harness, Turn, Workspace};

const BIN: &str = env!("CARGO_BIN_EXE_vesper-harness");

fn python() -> Option<&'static str> {
    ["/usr/bin/python3", "/usr/local/bin/python3"]
        .into_iter()
        .find(|p| Path::new(p).exists())
}

/// One request the stub received: method, path, the headers that matter
/// (lower-cased), and the body.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Clone)]
struct Stub {
    url: String,
    /// Status line and body of the next answers.
    reply: Arc<Mutex<(String, String)>>,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Stub {
    fn answer(&self, status: &str, body: &str) {
        *self.reply.lock().unwrap() = (status.into(), body.into());
    }

    fn take(&self) -> Vec<Request> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

/// A minimal HTTP/1.1 server on loopback that shows exactly what a hook put
/// on the wire.
async fn stub() -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub = Stub {
        url: format!("http://{}", listener.local_addr().unwrap()),
        reply: Arc::new(Mutex::new(("200 OK".into(), "{}".into()))),
        seen: Arc::new(Mutex::new(Vec::new())),
    };
    let s = stub.clone();
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            let s = s.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let n = conn.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let mut lines = head.split("\r\n");
                let mut start = lines.next().unwrap().split(' ');
                let method = start.next().unwrap().to_string();
                let path = start.next().unwrap().to_string();
                let mut headers = BTreeMap::new();
                for l in lines.filter(|l| !l.is_empty()) {
                    let (k, v) = l.split_once(':').unwrap();
                    let k = k.trim().to_ascii_lowercase();
                    // Only what the hooks choose; each HTTP client adds its own
                    // user-agent, host, accept and connection headers.
                    if [
                        "content-type",
                        "authorization",
                        "x-vesper-subagent-job",
                        "content-length",
                    ]
                    .contains(&k.as_str())
                    {
                        headers.insert(k, v.trim().to_string());
                    }
                }
                let len: usize = headers
                    .get("content-length")
                    .map_or(0, |v| v.parse().unwrap());
                while buf.len() < head_end + len {
                    let n = conn.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8(buf[head_end..head_end + len].to_vec()).unwrap();
                s.seen.lock().unwrap().push(Request {
                    method,
                    path,
                    headers,
                    body,
                });
                let (status, body) = s.reply.lock().unwrap().clone();
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(resp.as_bytes()).await;
            });
        }
    });
    stub
}

struct Output {
    stdout: String,
    stderr: String,
    code: i32,
    elapsed: Duration,
}

async fn run(argv: &[String], env: &[(String, String)], stdin: &[u8], cwd: &Path) -> Output {
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let start = Instant::now();
    let mut child = cmd.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin).await.unwrap();
    drop(input);
    let out = child.wait_with_output().await.unwrap();
    Output {
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8(out.stderr).unwrap(),
        code: out.status.code().unwrap_or(-1),
        elapsed: start.elapsed(),
    }
}

fn envs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn parse_json(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|e| panic!("invalid json ({e}): {s:?}"))
}

fn norm_requests(reqs: &[Request]) -> Vec<(String, String, BTreeMap<String, String>, Value)> {
    reqs.iter()
        .map(|r| {
            let mut headers = r.headers.clone();
            if let Some(len) = headers.remove("content-length") {
                assert_eq!(len, r.body.len().to_string(), "content-length matches body");
            }
            (
                r.method.clone(),
                r.path.clone(),
                headers,
                parse_json(&r.body),
            )
        })
        .collect()
}

/// Runs the Python hook and the native one on the same event and checks
/// they produce semantically identical JSON answers, exit alike and send
/// identical JSON requests.
async fn same_hook(
    python: &str,
    script: &Path,
    stub: &Stub,
    env: &[(String, String)],
    event: &str,
) -> String {
    stub.take();
    let py = run(
        &[python.into(), "-I".into(), script.display().to_string()],
        env,
        event.as_bytes(),
        Path::new("/"),
    )
    .await;
    let py_requests = stub.take();
    let native = run(
        &[BIN.into(), "agy-policy".into()],
        env,
        event.as_bytes(),
        Path::new("/"),
    )
    .await;
    let native_requests = stub.take();
    assert_eq!(
        parse_json(&native.stdout),
        parse_json(&py.stdout),
        "stdout for {event}"
    );
    assert_eq!((native.code, py.code), (0, 0), "exit codes for {event}");
    assert_eq!(
        norm_requests(&native_requests),
        norm_requests(&py_requests),
        "requests for {event}"
    );
    stub.seen.lock().unwrap().extend(native_requests);
    native.stdout
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_hook_matches_python() {
    let Some(python) = python() else {
        eprintln!("python3 not found; skipping parity test");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agy-policy.py");
    std::fs::write(&script, AGY_POLICY_SCRIPT).unwrap();
    let stub = stub().await;
    let policy_url = format!("{}/api/v1/agent/tool-policy", stub.url);
    let base = [
        ("VESPER_POLICY_URL", policy_url.as_str()),
        ("VESPER_POLICY_TOKEN", "la_tok"),
    ];
    let env = envs(&base);

    // Every tool shape agy reports, with member order and non-ASCII kept.
    stub.answer("200 OK", r#"{"decision":"allow"}"#);
    let calls = [
        json!({"name": "run_command", "args": {"CommandLine": "go test ./...", "toolSummary": "Run tests", "WaitMsBeforeAsync": 500}}),
        json!({"name": "read_file", "args": {"Path": "/workspace/a.go", "StartLine": 1}}),
        json!({"name": "write_file", "args": {"Path": "/workspace/b.go", "Content": "package b"}}),
        json!({"name": "edit_file", "args": {"Path": "/workspace/c.go"}}),
        json!({"name": "call_mcp_tool", "args": {"ServerName": "vesper", "ToolName": "get_ticket", "Arguments": {"ticket": "X-1", "a": [1.5, null]}}}),
        json!({"name": "call_mcp_tool", "args": {"ServerName": "vesper"}}),
        json!({"name": "call_mcp_tool", "args": {"ServerName": "s", "ToolName": "t", "Arguments": "nope"}}),
        json!({"name": "invoke_subagent", "args": {"TypeName": "general", "Role": "helper"}}),
        json!({"name": "swarm", "args": {"action": "add"}}),
        json!({"name": "run_workflow", "args": {"Description": "Fan out"}}),
        json!({"name": "search_web", "args": {"query": "go slog"}}),
        json!({"name": "view_file", "args": {"AbsolutePath": "/workspace/é.go"}}),
        json!({"name": "write_to_file", "args": {"TargetFile": "/workspace/b.go"}}),
        json!({"name": "replace_file_content", "args": {"TargetFile": "/workspace/c.go"}}),
        json!({"name": "list_dir", "args": {"DirectoryPath": "/workspace"}}),
        json!({"name": "grep_search", "args": {"Query": "TODO", "SearchPath": "/workspace"}}),
        json!({"name": "find_by_name", "args": {"Pattern": "*.go", "SearchPath": "/workspace"}}),
        json!({"name": "read_url_content", "args": {"Url": "https://go.dev"}}),
        json!({"name": "browser_subagent", "args": {"Task": "x"}}),
        json!({"name": "browser_subagent"}),
        json!({"name": "list_dir", "args": ["not", "an", "object"]}),
    ];
    for call in &calls {
        let event = json!({"toolCall": call}).to_string();
        let out = same_hook(python, &script, &stub, &env, &event).await;
        assert_eq!(parse_json(&out), json!({"decision": "auto_approve"}));
        assert_eq!(stub.take().len(), 1, "{event} asked the policy once");
    }
    let event = json!({"toolCall": calls[15]}).to_string();
    same_hook(python, &script, &stub, &env, &event).await;
    let req = stub.take().pop().unwrap();
    assert_eq!(
        parse_json(&req.body),
        json!({"tool": "Grep", "input": {"pattern": "TODO", "path": "/workspace"}})
    );
    assert_eq!(req.headers["authorization"], "Bearer la_tok");
    assert_eq!(
        (req.method.as_str(), req.path.as_str()),
        ("POST", "/api/v1/agent/tool-policy")
    );
    // Member order of passthrough arguments as agy sent them.
    let raw = r#"{"toolCall":{"name":"mcp_vesper_get","args":{"z":1,"a":{"y":"ü","b":[]}}}}"#;
    same_hook(python, &script, &stub, &env, raw).await;

    // ACP mode allows with "allow"; a subagent job is named in a header.
    let mut acp = env.clone();
    acp.push(("VESPER_AGY_ACP".into(), "1".into()));
    acp.push(("VESPER_SUBAGENT_JOB_ID".into(), "job-7".into()));
    let event = json!({"toolCall": calls[0]}).to_string();
    assert_eq!(
        parse_json(&same_hook(python, &script, &stub, &acp, &event).await),
        json!({"decision": "allow"})
    );

    // Denials, and everything that leaves no decision.
    for (status, body) in [
        (
            "200 OK",
            r#"{"decision":"deny","reason":"repo:write is denied for this run"}"#,
        ),
        ("200 OK", r#"{"decision":"deny","reason":null}"#),
        ("200 OK", r#"{"decision":"deny","reason":{"b":1,"a":"ä"}}"#),
        ("200 OK", r#"{"decision":"ask"}"#),
        ("200 OK", r#"[1]"#),
        ("200 OK", "not json"),
        ("500 Internal Server Error", r#"{"decision":"allow"}"#),
        ("302 Found", r#"{"decision":"allow"}"#),
    ] {
        stub.answer(status, body);
        let out = same_hook(python, &script, &stub, &env, &event).await;
        assert_eq!(
            parse_json(&out)["decision"],
            "deny",
            "{status} {body}: {out}"
        );
    }
    stub.answer("200 OK", r#"{"decision":"allow"}"#);
    for bad in [
        "",
        "not json",
        "[]",
        r#"{"toolCall":{"args":{}}}"#,
        r#"{"toolCall":{"name":5}}"#,
        r#"{"toolCall":"x"}"#,
        r#"{"hookEventName":"Other"}"#,
    ] {
        let out = same_hook(python, &script, &stub, &env, bad).await;
        assert!(out.contains("unavailable"), "{bad}: {out}");
    }
    for env in [
        envs(&[("VESPER_POLICY_TOKEN", "la_tok")]),
        envs(&[("VESPER_POLICY_URL", &policy_url)]),
        envs(&[
            ("VESPER_POLICY_URL", "http://127.0.0.1:1/"),
            ("VESPER_POLICY_TOKEN", "t"),
        ]),
        envs(&[
            ("VESPER_POLICY_URL", "not a url"),
            ("VESPER_POLICY_TOKEN", "t"),
        ]),
    ] {
        let out = same_hook(python, &script, &stub, &env, &event).await;
        assert!(out.contains("unavailable"), "{env:?}: {out}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn steer_and_stop_hooks_match_python() {
    let Some(python) = python() else {
        eprintln!("python3 not found; skipping parity test");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("agy-policy.py");
    std::fs::write(&script, AGY_POLICY_SCRIPT).unwrap();
    let stub = stub().await;
    let steer_url = format!("{}/api/v1/agent/steers/claim", stub.url);
    let env = envs(&[
        ("VESPER_STEER_URL", &format!(" {steer_url} ")),
        ("VESPER_POLICY_TOKEN", "tok-secret"),
        ("VESPER_AGY_ACP", "1"),
    ]);
    let steer = r#"{"steers":[{"formatted":"x"}],"combined":"  Switch to SQLiteé \n"}"#;
    let none = r#"{"steers":[],"combined":""}"#;
    for (answer, event, want) in [
        (
            steer,
            r#"{"hookEventName":"PreInvocation","invocationNum":2}"#,
            "injectSteps",
        ),
        (
            none,
            r#"{"hookEventName":"PreInvocation","invocationNum":3}"#,
            "{}\n",
        ),
        (
            steer,
            r#"{"hookEventName":"PostInvocation"}"#,
            "force_continue",
        ),
        (
            r#"{"combined":5}"#,
            r#"{"hookEventName":"PostInvocation"}"#,
            "{}\n",
        ),
        ("[]", r#"{"hookEventName":"PostInvocation"}"#, "{}\n"),
        (
            steer,
            r#"{"hookEventName":"Stop","fullyIdle":true,"terminationReason":"NO_TOOL_CALL"}"#,
            "mid-turn steer",
        ),
        (
            none,
            r#"{"hookEventName":"Stop","fullyIdle":true,"terminationReason":"NO_TOOL_CALL"}"#,
            "allow",
        ),
        (
            none,
            r#"{"hookEventName":"Stop","terminationReason":"NO_TOOL_CALL"}"#,
            "allow",
        ),
        (
            steer,
            r#"{"hookEventName":"Stop","fullyIdle":false,"terminationReason":"ERROR"}"#,
            "allow",
        ),
        (
            steer,
            r#"{"hookEventName":"Stop","fullyIdle":false,"terminationReason":"MAX_INVOCATIONS"}"#,
            "allow",
        ),
    ] {
        stub.answer("200 OK", answer);
        let out = same_hook(python, &script, &stub, &env, event).await;
        assert!(out.contains(want), "{event}: {out}");
    }
    // Subagents never claim the parent's steers; an unreachable endpoint
    // fails open.
    let mut sub = env.clone();
    sub.push(("VESPER_SUBAGENT_JOB_ID".into(), "sub-1".into()));
    stub.answer("200 OK", steer);
    let ev = r#"{"hookEventName":"PreInvocation"}"#;
    assert_eq!(same_hook(python, &script, &stub, &sub, ev).await, "{}\n");
    let down = envs(&[
        ("VESPER_STEER_URL", "http://127.0.0.1:1/x"),
        ("VESPER_POLICY_TOKEN", "t"),
    ]);
    assert_eq!(same_hook(python, &script, &stub, &down, ev).await, "{}\n");

    // Background tasks: the wait slices and how they end.
    stub.answer("200 OK", none);
    let busy = |dir: &str, exec: i64| {
        json!({"hookEventName": "Stop", "fullyIdle": false, "terminationReason": "NO_TOOL_CALL", "artifactDirectoryPath": dir, "executionNum": exec}).to_string()
    };
    let with_wait = |w: &str| {
        let mut e = env.clone();
        e.push(("VESPER_AGY_STOP_WAIT_SECONDS".into(), w.into()));
        e
    };
    let empty = tempfile::tempdir().unwrap();
    let empty_dir = empty.path().display().to_string();
    for (wait, want) in [
        ("0.25", "still running"),
        ("-1", "still running"),
        ("nan", "still running"),
        ("abc", "allow"),
        (" 1_0e-1 ", "still running"),
    ] {
        let out = same_hook(
            python,
            &script,
            &stub,
            &with_wait(wait),
            &busy(&empty_dir, 0),
        )
        .await;
        assert!(out.contains(want), "wait {wait}: {out}");
    }
    let odd = json!({"hookEventName": "Stop", "fullyIdle": false, "terminationReason": "NO_TOOL_CALL", "artifactDirectoryPath": 5}).to_string();
    assert!(
        same_hook(python, &script, &stub, &with_wait("0.2"), &odd)
            .await
            .contains("allow")
    );
    let no_dir =
        json!({"hookEventName": "Stop", "fullyIdle": false, "terminationReason": "NO_TOOL_CALL"})
            .to_string();
    assert!(
        same_hook(python, &script, &stub, &with_wait("0.2"), &no_dir)
            .await
            .contains("still running")
    );

    // A notification already pending on the first yield continues at once;
    // on a later yield it only shortens the wait.
    let pending = tempfile::tempdir().unwrap();
    let undelivered = pending
        .path()
        .join(".system_generated/messages/undelivered");
    std::fs::create_dir_all(&undelivered).unwrap();
    std::fs::write(undelivered.join("msg-0"), "").unwrap();
    let p = pending.path().display().to_string();
    assert!(
        same_hook(python, &script, &stub, &with_wait("5"), &busy(&p, 0))
            .await
            .contains("finished")
    );
    assert!(
        same_hook(python, &script, &stub, &with_wait("0.3"), &busy(&p, 2))
            .await
            .contains("still running")
    );

    // A notification landing mid-wait ends it promptly, for both.
    for argv in [
        vec![
            python.to_string(),
            "-I".into(),
            script.display().to_string(),
        ],
        vec![BIN.to_string(), "agy-policy".into()],
    ] {
        let art = tempfile::tempdir().unwrap();
        let undelivered = art.path().join(".system_generated/messages/undelivered");
        let writer = undelivered.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            std::fs::create_dir_all(&writer).unwrap();
            std::fs::write(writer.join("msg-1"), "").unwrap();
        });
        let out = run(
            &argv,
            &with_wait("5"),
            busy(&art.path().display().to_string(), 0).as_bytes(),
            Path::new("/"),
        )
        .await;
        t.join().unwrap();
        assert!(out.stdout.contains("finished"), "{argv:?}: {}", out.stdout);
        assert!(
            out.elapsed >= Duration::from_millis(100) && out.elapsed < Duration::from_secs(3),
            "{argv:?}: {:?}",
            out.elapsed
        );
    }
}

// ---------------------------------------------------------------- launcher

/// A fake agy that reports how it was started.
/// The signal dispositions are read by an exec'd grep from its own
/// /proc/self/status: grepping /proc/$$/status would race dash, which blocks
/// every signal in the shell around each fork, and report that transient mask.
const FAKE_AGY: &str = "#!/bin/sh\necho \"argv0=$0\"\nfor a in \"$@\"; do echo \"arg=$a\"; done\necho \"home=$HOME\"\necho \"cwd=$(pwd)\"\necho \"token=${VESPER_TOKEN-unset}\"\nexec grep -E '^Sig(Ign|Blk)' /proc/self/status\n";

/// One launcher scenario, laid out under a fresh root for each launcher.
struct Scenario {
    /// Files under the workspace (relative paths).
    workspace: Vec<(&'static str, String)>,
    /// Files under $HOME (relative paths).
    home: Vec<(&'static str, String)>,
    args: Vec<String>,
    acp: bool,
    agy_on_path: bool,
    policy_timeout_secs: Option<&'static str>,
}

struct Launched {
    out: Output,
    /// Everything under the root, normalized: path → description.
    tree: BTreeMap<String, String>,
}

fn snapshot(root: &Path, dir: &Path, tree: &mut BTreeMap<String, String>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        let rel = normalize(&p.strip_prefix(root).unwrap().display().to_string(), root);
        let meta = std::fs::symlink_metadata(&p).unwrap();
        let mode = meta.permissions().mode() & 0o777;
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&p).unwrap().display().to_string();
            tree.insert(rel, format!("-> {}", normalize(&target, root)));
        } else if meta.is_dir() {
            tree.insert(rel, format!("dir {mode:o}"));
            snapshot(root, &p, tree);
        } else {
            let body = std::fs::read_to_string(&p).unwrap_or_default();
            let norm = normalize(&body, root);
            let canonical = if rel.ends_with(".json") {
                serde_json::from_str::<Value>(&norm)
                    .map(|v| v.to_string())
                    .unwrap_or(norm)
            } else {
                norm
            };
            tree.insert(rel, format!("file {mode:o}\n{canonical}"));
        }
    }
}

/// Removes what legitimately differs per run: the root and the random
/// suffix of an isolated home.
fn normalize(s: &str, root: &Path) -> String {
    let s = s.replace(&root.display().to_string(), "<ROOT>");
    let re = regex::Regex::new(r"vesper-agy-home-[a-z0-9_]{8}").unwrap();
    re.replace_all(&s, "vesper-agy-home-XXXXXXXX").to_string()
}

async fn launch(native: bool, sc: &Scenario) -> Launched {
    let python = python().unwrap();
    let root_dir = tempfile::tempdir().unwrap();
    let root = root_dir.path().canonicalize().unwrap();
    let ws = root.join("workspace");
    let home = root.join("home");
    let bin = root.join("bin");
    let tmp = root.join("tmp");
    for d in [&ws, &home, &bin, &tmp] {
        std::fs::create_dir_all(d).unwrap();
    }
    for (rel, body) in &sc.workspace {
        let p = ws.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body.replace("<ROOT>", &root.display().to_string())).unwrap();
    }
    for (rel, body) in &sc.home {
        let p = home.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    let agy = bin.join("agy");
    std::fs::write(&agy, FAKE_AGY).unwrap();
    let mode = if sc.agy_on_path { 0o755 } else { 0o644 };
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(mode)).unwrap();
    let script = ws.join(".vesper-run/agy-launch.py");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    if !native {
        std::fs::write(&script, AGY_LAUNCH_SCRIPT).unwrap();
    }
    let mut argv: Vec<String> = if native {
        vec![BIN.into(), "agy-launch".into()]
    } else {
        vec![
            python.into(),
            "-I".into(),
            ".vesper-run/agy-launch.py".into(),
        ]
    };
    argv.extend(
        sc.args
            .iter()
            .map(|a| a.replace("<ROOT>", &root.display().to_string())),
    );
    let mut env = envs(&[("VESPER_TOKEN", "vsp_secret")]);
    env.push(("HOME".into(), home.display().to_string()));
    env.push(("TMPDIR".into(), tmp.display().to_string()));
    env.push(("PATH".into(), format!("{}:/usr/bin:/bin", bin.display())));
    if sc.acp {
        env.push(("VESPER_AGY_ACP".into(), "1".into()));
    }
    if let Some(secs) = sc.policy_timeout_secs {
        env.push(("VESPER_POLICY_TIMEOUT_SECS".into(), secs.into()));
    }
    let mut out = run(&argv, &env, b"", &ws).await;
    out.stdout = normalize(&out.stdout, &root);
    out.stderr = normalize(&out.stderr, &root);
    if !native {
        std::fs::remove_file(&script).unwrap();
    }
    let mut tree = BTreeMap::new();
    snapshot(&root, &root, &mut tree);
    tree.remove("bin/agy");
    Launched { out, tree }
}

fn same_stdout(native: &str, py: &str) {
    if let (Ok(nv), Ok(pv)) = (
        serde_json::from_str::<Value>(native),
        serde_json::from_str::<Value>(py),
    ) {
        assert_eq!(nv, pv, "stdout json");
    } else {
        assert_eq!(native, py, "stdout");
    }
}

async fn same_launch(sc: &Scenario) -> Launched {
    let py = launch(false, sc).await;
    let native = launch(true, sc).await;
    same_stdout(&native.out.stdout, &py.out.stdout);
    assert_eq!(native.out.stderr, py.out.stderr, "stderr");
    assert_eq!(native.out.code, py.out.code, "exit code");
    assert_eq!(native.tree, py.tree, "files");
    native
}

/// The config the adapter writes for a container turn (python mode, so the
/// hook command is the python one).
fn adapter_config(tag: &str) -> (String, String) {
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: "http://api:8000/mcp".into(),
        token: "vsp_secret".into(),
        token_env: "VESPER_TOKEN".into(),
        container_sandbox: true,
        ..Workspace::default()
    };
    let turn = Turn {
        prompt: "x".into(),
        config_tag: tag.into(),
        spec: vesper_harness::agentdef::Resolved {
            harness: "antigravity".into(),
            mcp_servers: vec![vesper_harness::agentdef::McpServer {
                name: "docs".into(),
                url: "https://docs.example/mcp?a=1&b=2".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Turn::default()
    };
    let inv = Antigravity::default().invocation(&ws, &turn).unwrap();
    let (path, body) = inv
        .files
        .iter()
        .find(|(k, _)| k.ends_with("agy-config.json"))
        .unwrap();
    (path.clone(), String::from_utf8(body.clone()).unwrap())
}

fn base_home() -> Vec<(&'static str, String)> {
    vec![
        (
            ".gemini/antigravity-cli/settings.json",
            r#"{"theme": "dark", "modelProvider": "x", "toolPermission": "always", "ratio": 1.5, "big": 1e20, "name": "Zoë"}"#.into(),
        ),
        (
            ".gemini/config/hooks.json",
            r#"{"other": {"enabled": false}, "vesper-policy": {"stale": true}}"#.into(),
        ),
        (".gemini/config/mcp_config.json", r#"{"mcpServers": {"old": {}}}"#.into()),
        (".gemini/config/keep.txt", "k".into()),
        (".gemini/antigravity-cli/brain/x.txt", "b".into()),
        (".gemini/oauth_creds.json", "{}".into()),
        (".profile", "p".into()),
    ]
}

/// Where an installing launcher writes agy's hooks and MCP servers.
const ISO_HOOKS: &str = "tmp/vesper-agy-home-XXXXXXXX/.gemini/config/hooks.json";
const ISO_MCP: &str = "tmp/vesper-agy-home-XXXXXXXX/.gemini/config/mcp_config.json";

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn launcher_matches_python() {
    if python().is_none() {
        eprintln!("python3 not found; skipping parity test");
        return;
    }
    let (cfg_path, cfg) = adapter_config("");
    let (tag_path, tag_cfg) = adapter_config("t1");
    let sc = |workspace: Vec<(&'static str, String)>, home, a: &[&str], acp| Scenario {
        workspace,
        home,
        args: args(a),
        acp,
        agy_on_path: true,
        policy_timeout_secs: None,
    };
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let cfg_rel = leak(cfg_path.clone());
    let tag_rel = leak(tag_path.clone());

    // Installs into an isolated home even without a tag (a host node's HOME
    // is the person's), then execs agy with its arguments.
    for acp in [false, true] {
        let l = same_launch(&sc(
            vec![(cfg_rel, cfg.clone())],
            base_home(),
            &["agy", "-p", "hi there", "--model", "m"],
            acp,
        ))
        .await;
        assert_eq!(l.out.code, 0, "{}", l.out.stderr);
        assert!(l.out.stdout.contains("arg=hi there\n"), "{}", l.out.stdout);
        assert!(
            l.out
                .stdout
                .contains("home=<ROOT>/tmp/vesper-agy-home-XXXXXXXX\n"),
            "{}",
            l.out.stdout
        );
        // agy inherits the signal dispositions a Python parent left.
        assert!(l.out.stdout.contains("SigIgn:"), "{}", l.out.stdout);
        let hooks = &l.tree[ISO_HOOKS];
        assert_eq!(hooks.contains("\"Stop\""), acp);
        assert!(l.tree[ISO_MCP].contains("Bearer vsp_secret"));
        // The real home keeps the person's own hooks and MCP servers, and
        // loses the policy hook an older launcher leaked into it.
        let real_hooks = &l.tree["home/.gemini/config/hooks.json"];
        assert!(!real_hooks.contains("vesper-policy"), "{real_hooks}");
        assert!(real_hooks.contains("\"other\""), "{real_hooks}");
        assert!(!l.tree["home/.gemini/config/mcp_config.json"].contains("vsp_secret"));
    }
    // A real home without a leaked hook is left byte-for-byte alone.
    let clean_home: Vec<(&'static str, String)> = base_home()
        .into_iter()
        .map(|(rel, body)| {
            if rel == ".gemini/config/hooks.json" {
                (rel, r#"{"other": {"enabled": false}}"#.to_string())
            } else {
                (rel, body)
            }
        })
        .collect();
    let l = same_launch(&sc(
        vec![(cfg_rel, cfg.clone())],
        clean_home,
        &["agy"],
        false,
    ))
    .await;
    assert_eq!(
        l.tree["home/.gemini/config/hooks.json"],
        "file 644\n{\"other\":{\"enabled\":false}}"
    );
    // An isolated home for a tagged config; the real home's other files are
    // linked into it, and HOME points there.
    let l = same_launch(&sc(
        vec![(tag_rel, tag_cfg.clone())],
        base_home(),
        &["--config", tag_rel, "agy", "acp"],
        true,
    ))
    .await;
    assert_eq!(l.out.code, 0, "{}", l.out.stderr);
    assert!(
        l.out
            .stdout
            .contains("home=<ROOT>/tmp/vesper-agy-home-XXXXXXXX\n"),
        "{}",
        l.out.stdout
    );
    assert!(l.tree.contains_key(ISO_HOOKS));
    // --config fallbacks: a missing relative path resolves next to the
    // launcher; an absolute one is used as is.
    same_launch(&sc(
        vec![(cfg_rel, cfg.clone())],
        vec![],
        &["--config", "nowhere/agy-config.json", "agy"],
        false,
    ))
    .await;
    same_launch(&sc(
        vec![("elsewhere/c.json", r#"{"install": false}"#.into())],
        vec![],
        &["--config", "<ROOT>/workspace/elsewhere/c.json", "agy"],
        false,
    ))
    .await;
    // Nothing installed outside a container.
    let l = same_launch(&sc(
        vec![(cfg_rel, r#"{"install": false}"#.into())],
        base_home(),
        &["agy"],
        false,
    ))
    .await;
    assert!(!l.tree["home/.gemini/config/hooks.json"].contains("PreToolUse"));

    // Failures: the same result line, message and exit code 1.
    let failures = [
        sc(
            vec![(cfg_rel, cfg.clone())],
            vec![],
            &["--config", "x"],
            false,
        ),
        sc(vec![], vec![], &["agy"], false),
        sc(vec![(cfg_rel, "[]".into())], vec![], &["agy"], false),
        sc(
            vec![(cfg_rel, r#"{"install": true, "settings": {}}"#.into())],
            vec![],
            &["agy"],
            false,
        ),
        sc(
            vec![(
                cfg_rel,
                r#"{"install": true, "token_env": "T", "settings": {}}"#.into(),
            )],
            vec![],
            &["agy"],
            false,
        ),
        sc(
            vec![(
                cfg_rel,
                r#"{"install": true, "token_env": "T", "settings": {}, "mcp_servers": {}}"#.into(),
            )],
            vec![],
            &["agy"],
            false,
        ),
        sc(
            vec![(
                cfg_rel,
                r#"{"install": true, "token_env": 5, "settings": {}}"#.into(),
            )],
            vec![],
            &["agy"],
            false,
        ),
        sc(
            vec![(
                cfg_rel,
                r#"{"install": true, "token_env": "T", "settings": null}"#.into(),
            )],
            vec![],
            &["agy"],
            false,
        ),
        sc(
            vec![(cfg_rel, cfg.clone())],
            vec![],
            &["--config", "", "agy"],
            false,
        ),
    ];
    for f in &failures {
        let l = same_launch(f).await;
        assert_eq!(l.out.code, 1);
        let v = parse_json(&l.out.stdout);
        assert_eq!(v["event"], "result");
        assert_eq!(v["result"]["status"], "ERROR");
        assert!(
            v["result"]["error"]
                .as_str()
                .is_some_and(|e| e.starts_with("Vesper Antigravity setup: ")),
            "{}",
            l.out.stdout
        );
    }
    let missing = Scenario {
        agy_on_path: false,
        ..sc(
            vec![(cfg_rel, r#"{"install": false}"#.into())],
            vec![],
            &["agy", "-p", "hi"],
            false,
        )
    };
    let l = same_launch(&missing).await;
    assert!(
        l.out
            .stdout
            .contains("agy isn't installed in the agent image; rebuild agent-base")
    );
}

/// The documented difference: a config that isn't JSON fails in both, but
/// the parse message comes from serde instead of Python's json module.
#[tokio::test(flavor = "multi_thread")]
async fn invalid_config_json_fails_in_both_with_its_own_message() {
    if python().is_none() {
        return;
    }
    let sc = Scenario {
        workspace: vec![(".vesper-run/agy-config.json", "{nope".into())],
        home: vec![],
        args: args(&["agy"]),
        acp: false,
        agy_on_path: true,
        policy_timeout_secs: None,
    };
    let py = launch(false, &sc).await;
    let native = launch(true, &sc).await;
    assert_eq!((py.out.code, native.out.code), (1, 1));
    let py_v = parse_json(&py.out.stdout);
    let native_v = parse_json(&native.out.stdout);
    assert_eq!(py_v["event"], "result");
    assert_eq!(py_v["result"]["status"], "ERROR");
    assert_eq!(native_v["event"], "result");
    assert_eq!(native_v["result"]["status"], "ERROR");
    assert!(
        py_v["result"]["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Vesper Antigravity setup: "))
    );
    assert!(
        native_v["result"]["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("Vesper Antigravity setup: "))
    );
    assert!(py.out.stdout.contains("Expecting property name"));
    assert!(
        native.out.stdout.contains("key must be a string"),
        "{}",
        native.out.stdout
    );
    assert_eq!(native.tree, py.tree);
}

/// Host turns pass `VESPER_POLICY_TIMEOUT_SECS` (600 s) so the policy hook
/// stays alive while the person answers an approval card. Both launchers
/// must write `wait + 15` (else 20) into `hooks.json` so agy doesn't kill
/// `agy-policy.py` after 20 s and auto-deny the tool call.
#[tokio::test(flavor = "multi_thread")]
async fn launcher_honors_policy_timeout_env() {
    if python().is_none() {
        eprintln!("python3 not found; skipping parity test");
        return;
    }
    let (cfg_path, cfg) = adapter_config("");
    let cfg_rel: &'static str = Box::leak(cfg_path.into_boxed_str());
    for (raw, want) in [
        (None, 20),
        (Some(""), 20),
        (Some("0"), 20),
        (Some("-5"), 20),
        (Some("junk"), 20),
        (Some(" 600 "), 615),
        (Some("30"), 45),
    ] {
        let sc = Scenario {
            workspace: vec![(cfg_rel, cfg.clone())],
            home: base_home(),
            args: args(&["agy", "-p", "hi"]),
            acp: false,
            agy_on_path: true,
            policy_timeout_secs: raw,
        };
        let l = same_launch(&sc).await;
        assert_eq!(l.out.code, 0, "raw={raw:?}: {}", l.out.stderr);
        let hooks_entry = &l.tree[ISO_HOOKS];
        let hooks_json = hooks_entry
            .split_once('\n')
            .map(|(_, body)| body)
            .unwrap_or(hooks_entry);
        let hooks: Value = parse_json(hooks_json);
        let got = hooks["vesper-policy"]["PreToolUse"][0]["hooks"][0]["timeout"].as_u64();
        assert_eq!(got, Some(want), "raw={raw:?}: hooks={hooks}");
    }
}

/// On a fresh microVM whose `~/.gemini/antigravity-cli` only holds the injected
/// OAuth token, both launchers must pre-create the conversation-state
/// directories in the real home and symlink both directories and SQLite
/// summary DB files into the isolated home so conversations survive turns.
#[tokio::test(flavor = "multi_thread")]
async fn launcher_persists_conversation_state_on_fresh_home() {
    if python().is_none() {
        eprintln!("python3 not found; skipping parity test");
        return;
    }
    let (cfg_path, cfg) = adapter_config("");
    let cfg_rel: &'static str = Box::leak(cfg_path.into_boxed_str());
    let sc = Scenario {
        workspace: vec![(cfg_rel, cfg)],
        home: vec![(
            ".gemini/antigravity-cli/antigravity-oauth-token",
            "tok".into(),
        )],
        args: args(&["agy", "-p", "hi"]),
        acp: false,
        agy_on_path: true,
        policy_timeout_secs: None,
    };
    let l = same_launch(&sc).await;
    assert_eq!(l.out.code, 0, "{}", l.out.stderr);
    for entry in [
        "conversations",
        "brain",
        "implicit",
        "annotations",
        "conversation_summaries.db",
        "conversation_summaries.db-wal",
        "conversation_summaries.db-shm",
    ] {
        let iso_key = format!("tmp/vesper-agy-home-XXXXXXXX/.gemini/antigravity-cli/{entry}");
        let want_target = format!("-> <ROOT>/home/.gemini/antigravity-cli/{entry}");
        assert_eq!(
            l.tree.get(&iso_key).map(String::as_str),
            Some(want_target.as_str()),
            "{entry} missing or not linked into real home"
        );
    }
}
