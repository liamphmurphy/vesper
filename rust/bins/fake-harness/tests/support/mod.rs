//! Differential harness: runs the Go fake (`server/cmd/fake-harness`) and
//! this crate's binary on the same case and compares everything observable:
//! exit code, stdout, stderr, the files left behind and every request the
//! fake sent to a recording MCP stub. UUIDs, temp paths, ports and clock
//! values are normalized first.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The Go fake, built once per source change; `None` when `go` is missing.
pub fn go_binary() -> Option<PathBuf> {
    static BIN: OnceLock<Option<PathBuf>> = OnceLock::new();
    BIN.get_or_init(|| {
        let go = ["go", "/usr/local/go/bin/go"].into_iter().find(|g| {
            Command::new(g)
                .arg("version")
                .output()
                .is_ok_and(|o| o.status.success())
        })?;
        let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../server");
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("go-fake-harness");
        let newest_src = std::fs::read_dir(server.join("cmd/fake-harness"))
            .ok()?
            .filter_map(|e| e.ok()?.metadata().ok()?.modified().ok())
            .chain(
                std::fs::metadata(server.join("go.sum"))
                    .ok()?
                    .modified()
                    .ok(),
            )
            .max()?;
        let fresh = std::fs::metadata(&out)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t >= newest_src);
        if !fresh {
            // Build beside it and rename, so parallel test processes never
            // see a half-written binary.
            let tmp = out.with_extension(format!("tmp{}", std::process::id()));
            let status = Command::new(go)
                .args(["build", "-o"])
                .arg(&tmp)
                .arg("./cmd/fake-harness")
                .current_dir(&server)
                .status()
                .expect("go build");
            assert!(status.success(), "go build ./cmd/fake-harness failed");
            std::fs::rename(&tmp, &out).expect("rename go binary");
        }
        Some(out)
    })
    .clone()
}

pub fn rust_binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-harness"))
}

// ---------------------------------------------------------------------------
// Recording MCP stub.

/// How the stub answers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Proto {
    /// Answers server/discover (2026-07-28, stateless).
    Modern,
    /// Rejects server/discover; initialize hands out a session, tool calls
    /// answer over SSE.
    Legacy,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

pub struct Stub {
    pub url: String,
    pub requests: Arc<Mutex<Vec<Recorded>>>,
}

/// The canned result of a tool, by name.
fn tool_result(name: &str, args: &serde_like::Value) -> String {
    let structured = match name {
        "get_ticket" => r#"{"criteria":["works","tested"],"ticket":"T-1"}"#,
        "request_approval" => {
            r#"{"state":"pending","n":1.50,"note":"a<b&c>","big":12345678901234567890}"#
        }
        "canvas_list" => {
            r#"{"canvases":[{"kind":"doc","canvas_id":"doc-1"},{"kind":"deck","canvas_id":"deck-1"}]}"#
        }
        "canvas_read" => r#"{"version":3,"body":"{\"slides\":[{\"id\":\"s1\"},{\"id\":\"s2\"}]}"}"#,
        "design_list" => r#"{"designs":[{"canvas_id":"design-1","version":4}]}"#,
        "design_outline" => {
            r#"{"pages":[{"children":[{"id":"f1","type":"frame","children":[{"id":"t1","type":"text","name":"Title"},{"id":"b1","type":"shape","name":"Button"},{"id":"t2","type":"text","name":"Body"}]}]}]}"#
        }
        "start_video" => r#"{"video_id":"vid-1"}"#,
        "finish_video" => r#"{"stage":"done"}"#,
        "fail_video" => r#"{"state":"failed"}"#,
        "start_audio" => r#"{"audio_id":"aud-1"}"#,
        "finish_audio" => r#"{"stage":"ready"}"#,
        "fail_audio" => r#"{"state":"failed"}"#,
        "generate_image" if args.contains("another one") => {
            return error_result("one image per turn");
        }
        "generate_image" => r#"{"queued":true,"count":1000000}"#,
        "propose_persona" => return error_result("personas are off"),
        "delegate" => r#"{"run_id":"run-7"}"#,
        "run_subagent" => r#"{"result":"found it"}"#,
        "run_subagents" => {
            r#"{"results":[{"type":"explorer","status":"completed","result":"r1","merge_status":"clean"},{"type":"helper","status":"failed","error":"boom"}]}"#
        }
        "update_step" => r#"{"rollover":false}"#,
        "whoami" => r#"{"id":"agent-1"}"#,
        "request_push" => r#"{"state":"queued"}"#,
        "complete_run" if args.contains("\"done\"") => return error_result("checks still failing"),
        "no_structured" => return r#"{"content":[{"type":"text","text":"plain"}]}"#.into(),
        _ => r#"{"ok":true,"tool":"x"}"#,
    };
    format!(r#"{{"content":[{{"type":"text","text":"done"}}],"structuredContent":{structured}}}"#)
}

fn error_result(msg: &str) -> String {
    format!(r#"{{"content":[{{"type":"text","text":"{msg}"}}],"isError":true}}"#)
}

/// Just enough JSON peeking for the stub.
mod serde_like {
    pub struct Value(pub String);
    impl Value {
        pub fn contains(&self, s: &str) -> bool {
            self.0.contains(s)
        }
    }
}

fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":");
    let i = body.find(&pat)? + pat.len();
    let rest = &body[i..];
    if let Some(r) = rest.strip_prefix('"') {
        return r.find('"').map(|j| &r[..j]);
    }
    let end = rest.find([',', '}']).unwrap_or(rest.len());
    Some(&rest[..end])
}

impl Stub {
    pub fn start(proto: Proto) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let rec = Arc::clone(&requests);
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { return };
                let rec = Arc::clone(&rec);
                std::thread::spawn(move || serve(conn, proto, &rec));
            }
        });
        Stub { url, requests }
    }
}

fn serve(conn: TcpStream, proto: Proto, rec: &Mutex<Vec<Recorded>>) {
    let mut w = conn.try_clone().expect("clone");
    let mut r = BufReader::new(conn);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let path = parts.next().unwrap_or_default().to_string();
        let mut headers = BTreeMap::new();
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h).unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            let (k, v) = h.split_once(':').unwrap_or((h, ""));
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim().to_string();
            if k == "content-length" {
                len = v.parse().unwrap_or(0);
            }
            // reqwest adds `Accept: */*` to the DELETE Go sends without one;
            // transport defaults (User-Agent, Accept-Encoding) aren't compared.
            let accept = k == "accept" && method != "DELETE";
            if accept
                || ["authorization", "content-type"].contains(&k.as_str())
                || k.starts_with("mcp-")
            {
                headers.insert(k, v);
            }
        }
        let mut body = vec![0u8; len];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        rec.lock().expect("rec").push(Recorded {
            method: method.clone(),
            path,
            headers,
            body: body.clone(),
        });

        let (status, ctype, extra, payload) = respond(&method, &body, proto);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}\r\n{payload}",
            payload.len()
        );
        if w.write_all(resp.as_bytes()).is_err() {
            return;
        }
    }
}

fn respond(method: &str, body: &str, proto: Proto) -> (&'static str, &'static str, String, String) {
    if method == "DELETE" {
        return ("200 OK", "text/plain", String::new(), String::new());
    }
    let id = field(body, "id");
    let Some(id) = id.filter(|_| body.contains("\"id\":")) else {
        return ("202 Accepted", "text/plain", String::new(), String::new());
    };
    let rpc = field(body, "method").unwrap_or_default();
    let ok = |result: String| format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
    match rpc {
        "server/discover" if proto == Proto::Modern => (
            "200 OK",
            "application/json",
            String::new(),
            ok(r#"{"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"stub","version":"1"}}}"#.into()),
        ),
        "server/discover" => (
            "200 OK",
            "application/json",
            String::new(),
            format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"method not found"}}}}"#),
        ),
        "initialize" => (
            "200 OK",
            "application/json",
            "Mcp-Session-Id: sess-1\r\n".into(),
            ok(r#"{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"stub","version":"1"}}"#.into()),
        ),
        "tools/call" => {
            let name = regex::Regex::new(r#""name":"([^"]+)","arguments""#)
                .ok()
                .and_then(|re| re.captures(body).map(|c| c[1].to_string()))
                .unwrap_or_default();
            let name = name.as_str();
            let result = ok(tool_result(name, &serde_like::Value(body.to_string())));
            if proto == Proto::Legacy {
                // An SSE stream with a server notification before the answer.
                let sse = format!(
                    "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{{}}}}\n\nevent: message\ndata: {result}\n\n"
                );
                ("200 OK", "text/event-stream", String::new(), sse)
            } else {
                ("200 OK", "application/json", String::new(), result)
            }
        }
        _ => ("200 OK", "application/json", String::new(), ok("{}".into())),
    }
}

// ---------------------------------------------------------------------------
// Cases.

/// One step of a scripted session.
#[derive(Clone, Debug)]
pub enum Step {
    /// Writes a line to stdin.
    Send(String),
    /// Waits until stdout contains this text.
    WaitOut(String),
    Sleep(u64),
    /// Sends a signal to the process.
    Signal(i32),
    /// Closes stdin.
    Close,
}

#[derive(Clone, Debug)]
pub struct Case {
    /// The CLI name the binary runs as (claude, codex, agy).
    pub argv0: &'static str,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub steps: Vec<Step>,
    /// Files to write in the working directory first ("{MCP}" is the stub's URL).
    pub files: Vec<(String, String)>,
    /// Shell commands run in the working directory first.
    pub setup: Vec<String>,
    pub mcp: Option<Proto>,
}

impl Case {
    pub fn new(argv0: &'static str, args: &[&str]) -> Case {
        Case {
            argv0,
            args: args.iter().map(|s| s.to_string()).collect(),
            env: Vec::new(),
            steps: Vec::new(),
            files: Vec::new(),
            setup: Vec::new(),
            mcp: Some(Proto::Modern),
        }
    }

    pub fn env(mut self, k: &str, v: &str) -> Case {
        self.env.push((k.into(), v.into()));
        self
    }

    pub fn file(mut self, path: &str, content: &str) -> Case {
        self.files.push((path.into(), content.into()));
        self
    }

    pub fn setup(mut self, cmd: &str) -> Case {
        self.setup.push(cmd.into());
        self
    }

    pub fn steps(mut self, steps: Vec<Step>) -> Case {
        self.steps = steps;
        self
    }

    pub fn mcp(mut self, p: Option<Proto>) -> Case {
        self.mcp = p;
        self
    }

    /// A claude one-shot: `claude -p <prompt> --mcp-config cfg.json`.
    pub fn claude(mode: &str, prompt: &str) -> Case {
        Case::new(
            "claude",
            &[
                "-p",
                prompt,
                "--output-format",
                "stream-json",
                "--verbose",
                "--mcp-config",
                "cfg.json",
            ],
        )
        .env("FAKE_HARNESS_MODE", mode)
        .env("VESPER_TICKET", "T-1")
        .file(
            "cfg.json",
            r#"{"mcpServers":{"vesper":{"url":"{MCP}","headers":{"Authorization":"Bearer tok"}}}}"#,
        )
    }

    /// A codex one-shot: `codex exec --json -c … <prompt>`.
    pub fn codex(mode: &str, prompt: &str) -> Case {
        Case::new("codex", &codex_exec(&[], prompt))
            .env("FAKE_HARNESS_MODE", mode)
            .env("VESPER_TICKET", "T-1")
            .env("VESPER_TOKEN", "tok")
    }

    /// An agy one-shot: `agy -p <prompt> …`.
    pub fn agy(mode: &str, prompt: &str) -> Case {
        Case::new("agy", &["-p", prompt, "--output-format", "stream-json", "--model", "gemini-x"])
            .env("FAKE_HARNESS_MODE", mode)
            .env("VESPER_TICKET", "T-1")
            .env("AGY_TOKEN", "tok")
            .file(
                ".vesper-run/agy-config.json",
                r#"{"token_env":"AGY_TOKEN","mcp_servers":{"vesper":{"serverUrl":"{MCP}","headers":{"Authorization":"Bearer {{token}}"}}}}"#,
            )
    }
}

/// `codex exec` arguments for the stub: `pre` goes before the config.
pub fn codex_exec(pre: &[&str], prompt: &str) -> Vec<&'static str> {
    let mut v: Vec<String> = vec!["exec".into()];
    v.extend(pre.iter().map(|s| s.to_string()));
    v.extend(
        [
            "--json",
            "-c",
            "mcp_servers.vesper.url=\"{MCP}\"",
            "-c",
            "mcp_servers.vesper.bearer_token_env_var=VESPER_TOKEN",
            "-c",
            "mcp_servers.vesper.default_tools_approval_mode=\"approve\"",
            "-m",
            "gpt-5-codex",
            "-s",
            "workspace-write",
        ]
        .map(String::from),
    );
    v.push(prompt.to_string());
    v.into_iter()
        .map(|s| &*Box::leak(s.into_boxed_str()))
        .collect()
}

/// Everything one run left observable.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub files: BTreeMap<String, Vec<u8>>,
    pub requests: Vec<Recorded>,
}

struct OutBuf {
    data: Mutex<Vec<u8>>,
    cv: Condvar,
}

fn run_one(bin: &Path, case: &Case) -> Outcome {
    let root = tempfile::tempdir().expect("tempdir");
    let root_path = root.path().canonicalize().expect("canon");
    let bindir = root_path.join("bin");
    let work = root_path.join("work");
    let home = root_path.join("home");
    for d in [&bindir, &work, &home] {
        std::fs::create_dir_all(d).expect("mkdir");
    }
    std::os::unix::fs::symlink(bin, bindir.join(case.argv0)).expect("symlink");
    let stub = case.mcp.map(Stub::start);
    let mcp_url = stub
        .as_ref()
        .map_or("http://127.0.0.1:1/mcp".to_string(), |s| s.url.clone());
    let root_s = root_path.to_string_lossy().into_owned();
    let subst = |s: &str| s.replace("{MCP}", &mcp_url).replace("{ROOT}", &root_s);
    for (p, c) in &case.files {
        let path = work.join(p);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, subst(c)).expect("write");
    }
    for cmd in &case.setup {
        let st = Command::new("sh")
            .arg("-c")
            .arg(cmd)
            .current_dir(&work)
            .env("HOME", &home)
            .status()
            .expect("setup");
        assert!(st.success(), "setup {cmd} failed");
    }
    let path_env = format!(
        "{}:{}",
        bindir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(bindir.join(case.argv0));
    cmd.args(case.args.iter().map(|a| subst(a)))
        .current_dir(&work)
        .env_clear()
        .env("PATH", path_env)
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &case.env {
        cmd.env(k, subst(v));
    }
    let mut child = cmd.spawn().expect("spawn");
    let pid = child.id() as i32;
    let mut stdin = child.stdin.take();
    let out = Arc::new(OutBuf {
        data: Mutex::new(Vec::new()),
        cv: Condvar::new(),
    });
    let reader = {
        let out = Arc::clone(&out);
        let mut so = child.stdout.take().expect("stdout");
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = so.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out.data.lock().expect("out").extend_from_slice(&buf[..n]);
                out.cv.notify_all();
            }
        })
    };
    let err_reader = {
        let mut se = child.stderr.take().expect("stderr");
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = se.read_to_end(&mut v);
            v
        })
    };
    for step in &case.steps {
        match step {
            Step::Send(line) => {
                if let Some(s) = stdin.as_mut() {
                    let _ = s.write_all(subst(line).as_bytes());
                    let _ = s.write_all(b"\n");
                    let _ = s.flush();
                }
            }
            Step::WaitOut(text) => {
                let deadline = Instant::now() + Duration::from_secs(20);
                let mut g = out.data.lock().expect("out");
                while !String::from_utf8_lossy(&g).contains(text.as_str()) {
                    let now = Instant::now();
                    if now >= deadline {
                        drop(g);
                        let _ = child.kill();
                        panic!(
                            "{}: timed out waiting for {text:?}; stdout so far:\n{}",
                            bin.display(),
                            String::from_utf8_lossy(&out.data.lock().expect("out"))
                        );
                    }
                    g = out.cv.wait_timeout(g, deadline - now).expect("wait").0;
                }
            }
            Step::Sleep(ms) => std::thread::sleep(Duration::from_millis(*ms)),
            // SAFETY: signalling our own child.
            Step::Signal(sig) => unsafe {
                libc::kill(pid, *sig);
            },
            Step::Close => stdin = None,
        }
    }
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(st) = child.try_wait().expect("wait") {
            break st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("{}: did not exit", bin.display());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = reader.join();
    let stderr = err_reader.join().unwrap_or_default();
    // Let fire-and-forget requests (cancellation notices) land.
    std::thread::sleep(Duration::from_millis(50));
    let mut files = BTreeMap::new();
    collect(&work, "work", &mut files);
    collect(&home, "home", &mut files);
    use std::os::unix::process::ExitStatusExt;
    let stdout = out.data.lock().expect("out").clone();
    let mut norm = Normalizer::new(&root_s, &mcp_url);
    let stdout = norm.text(&stdout);
    let stderr = norm.text(&stderr);
    let requests = stub
        .map(|s| s.requests.lock().expect("rec").clone())
        .unwrap_or_default()
        .into_iter()
        .map(|mut r| {
            r.body = norm.text(r.body.as_bytes());
            r
        })
        .collect();
    let files = files
        .into_iter()
        .map(|(k, v)| {
            let v = if std::str::from_utf8(&v).is_ok() {
                norm.text(&v).into_bytes()
            } else {
                v
            };
            (norm.text(k.as_bytes()), v)
        })
        .collect();
    Outcome {
        code: status.code(),
        signal: status.signal(),
        stdout,
        stderr,
        files,
        requests,
    }
}

fn collect(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        if e.file_name() == ".git" {
            // Object ids carry commit times; compare what the commits say.
            let git = |args: &[&str]| {
                Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .output()
                    .map(|o| o.stdout)
                    .unwrap_or_default()
            };
            let mut state = git(&["log", "--pretty=%s%n%an <%ae>", "--name-status"]);
            state.extend(git(&["status", "--porcelain", "--untracked-files=all"]));
            state.extend(git(&["branch", "--list"]));
            out.insert(format!("{name} (log, status, branches)"), state);
            continue;
        }
        if p.is_dir() {
            collect(&p, &name, out);
        } else {
            out.insert(name, std::fs::read(&p).unwrap_or_default());
        }
    }
}

/// Replaces run-specific values with stable placeholders, numbering UUIDs
/// in order of appearance.
struct Normalizer {
    root: String,
    mcp: String,
    uuids: Vec<String>,
    uuid_re: regex::Regex,
    time_re: regex::Regex,
    unix_re: regex::Regex,
}

impl Normalizer {
    fn new(root: &str, mcp: &str) -> Normalizer {
        Normalizer {
            root: root.into(),
            mcp: mcp.into(),
            uuids: Vec::new(),
            uuid_re: regex::Regex::new(
                r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
            )
            .expect("re"),
            time_re: regex::Regex::new(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ").expect("re"),
            unix_re: regex::Regex::new(r#""resetsAt":\d+"#).expect("re"),
        }
    }

    fn text(&mut self, b: &[u8]) -> String {
        let s = String::from_utf8_lossy(b)
            .replace(&self.mcp, "<MCP>")
            .replace(&self.root, "<ROOT>");
        let mut out = String::new();
        let mut last = 0;
        for m in self.uuid_re.find_iter(&s) {
            out.push_str(&s[last..m.start()]);
            let n = match self.uuids.iter().position(|u| u == m.as_str()) {
                Some(n) => n,
                None => {
                    self.uuids.push(m.as_str().to_string());
                    self.uuids.len() - 1
                }
            };
            out.push_str(&format!("<UUID{n}>"));
            last = m.end();
        }
        out.push_str(&s[last..]);
        let out = self.time_re.replace_all(&out, "<TIME>");
        self.unix_re
            .replace_all(&out, "\"resetsAt\":<UNIX>")
            .into_owned()
    }
}

/// Runs `case` on both binaries and asserts they behave the same.
pub fn check(case: Case) {
    let Some(go) = go_binary() else {
        // On CI a skip would pass without comparing anything.
        assert!(
            std::env::var_os("CI").is_none(),
            "`go` is required on CI for the differential test"
        );
        eprintln!(
            "SKIP: `go` is not installed, so the Go fake-harness can't be built for the differential test"
        );
        return;
    };
    let want = run_one(&go, &case);
    let got = run_one(&rust_binary(), &case);
    assert_eq!(
        got.code, want.code,
        "exit code\ngo stdout:\n{}\ngo stderr:\n{}\nrust stderr:\n{}",
        want.stdout, want.stderr, got.stderr
    );
    assert_eq!(got.signal, want.signal, "signal");
    assert_eq!(got.stdout, want.stdout, "stdout");
    assert_eq!(got.stderr, want.stderr, "stderr");
    let names = |o: &Outcome| o.files.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&got), names(&want), "files written");
    for (k, v) in &want.files {
        assert!(
            got.files.get(k) == Some(v),
            "file {k} differs:\n go: {:?}\nrust: {:?}",
            String::from_utf8_lossy(v),
            got.files
                .get(k)
                .map(|b| String::from_utf8_lossy(b).into_owned())
        );
    }
    assert_eq!(
        got.requests.len(),
        want.requests.len(),
        "MCP request count\ngo: {:#?}\nrust: {:#?}",
        want.requests,
        got.requests
    );
    for (g, w) in got.requests.iter().zip(&want.requests) {
        assert_eq!(g, w, "MCP request");
    }
}
