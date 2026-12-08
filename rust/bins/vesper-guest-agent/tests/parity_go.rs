//! Differential test: the Go agent (server/cmd/vesper-guest-agent) and this
//! port, each run with `--listen-unix`, get the same sequence of raw RPCs and
//! must answer with the same bytes: response JSON (field order, `null` vs
//! `[]`, error text), file chunks, exec output and exit reports. Paths and
//! timestamps are normalized; everything else is compared verbatim.
//!
//! Skipped (with a note) only when `go` is not installed.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use vesper_guest_proto::{
    FRAME_EXEC_EXIT, FRAME_FILE_CHUNK, FRAME_FILE_EOF, FRAME_FILE_ERROR, FRAME_REQ, FRAME_RESP,
    FRAME_SIGNAL, FRAME_STDERR, FRAME_STDIN, FRAME_STDIN_EOF, FRAME_STDOUT, Frame, read_frame,
    write_frame,
};

fn go_bin() -> Option<PathBuf> {
    let candidates = [PathBuf::from("/usr/local/go/bin/go"), PathBuf::from("go")];
    candidates.into_iter().find(|go| {
        Command::new(go)
            .arg("version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn build_go_agent(out: &Path) -> Option<PathBuf> {
    let go = go_bin()?;
    let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../server");
    let bin = out.join("go-guest-agent");
    let status = Command::new(go)
        .current_dir(&server)
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./cmd/vesper-guest-agent")
        .status()
        .expect("run go build");
    assert!(status.success(), "go build of the Go agent failed");
    Some(bin)
}

/// A writable directory outside the agent's confined roots (/workspace,
/// /home/node, /tmp), for the unconfined code paths.
fn unconfined_base() -> PathBuf {
    for base in ["/dev/shm", "/var/tmp"] {
        let probe = tempfile::Builder::new()
            .prefix("vga-probe")
            .tempdir_in(base);
        if probe.is_ok() {
            return PathBuf::from(base);
        }
    }
    panic!("no writable directory outside /tmp, /workspace and /home/node");
}

/// One agent process plus its scratch dirs: `d` under /tmp (confined) and
/// `n` outside the writable roots.
struct Agent {
    name: &'static str,
    child: Child,
    sock: PathBuf,
    d: tempfile::TempDir,
    n: tempfile::TempDir,
    _sock_dir: tempfile::TempDir,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Agent {
    async fn start(name: &'static str, bin: &Path) -> Agent {
        let sock_dir = tempfile::Builder::new()
            .prefix("vga")
            .tempdir_in("/tmp")
            .unwrap();
        let sock = sock_dir.path().join("rpc.sock");
        let child = Command::new(bin)
            .arg("--listen-unix")
            .arg(&sock)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("start {name} agent: {e}"));
        for _ in 0..500 {
            if UnixStream::connect(&sock).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let d = tempfile::Builder::new()
            .prefix("vga-d")
            .tempdir_in("/tmp")
            .unwrap();
        let n = tempfile::Builder::new()
            .prefix("vga-n")
            .tempdir_in(unconfined_base())
            .unwrap();
        Agent {
            name,
            child,
            sock,
            d,
            n,
            _sock_dir: sock_dir,
        }
    }

    fn d(&self) -> String {
        self.d.path().to_str().unwrap().to_owned()
    }

    fn n(&self) -> String {
        self.n.path().to_str().unwrap().to_owned()
    }

    /// Replaces this agent's scratch paths and the volatile numbers so two
    /// agents' transcripts compare equal.
    fn normalize(&self, s: &str) -> String {
        let d_base = self.d.path().file_name().unwrap().to_str().unwrap();
        let n_base = self.n.path().file_name().unwrap().to_str().unwrap();
        let mut out = s
            .replace(&self.d(), "<D>")
            .replace(&self.n(), "<N>")
            .replace(d_base, "<d>")
            .replace(n_base, "<n>");
        for key in ["\"mod_time_unix_ns\":", "\"boot_time_ns\":"] {
            out = zero_number_after(&out, key);
        }
        out
    }

    /// Sends one raw request frame (plus `after` frames once the agent
    /// answered OK) and records everything the agent sends back.
    async fn call(&self, req: &Frame, after: &[Frame]) -> Vec<String> {
        let mut conn = UnixStream::connect(&self.sock).await.unwrap();
        write_frame(&mut conn, req).await.unwrap();
        let mut transcript = Vec::new();
        let resp = match tokio::time::timeout(Duration::from_secs(20), read_frame(&mut conn)).await
        {
            Ok(Ok(f)) => f,
            Ok(Err(e)) => return vec![format!("read error: {e}")],
            Err(_) => return vec!["timeout".to_owned()],
        };
        let text = String::from_utf8_lossy(&resp.data).into_owned();
        transcript.push(format!("type {} id {} {text}", resp.frame_type, resp.id));
        if resp.frame_type != FRAME_RESP || text.contains("\"err\"") {
            return transcript.into_iter().map(|l| self.normalize(&l)).collect();
        }
        for f in after {
            write_frame(&mut conn, f).await.unwrap();
        }
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        loop {
            let f = match tokio::time::timeout(Duration::from_secs(20), read_frame(&mut conn)).await
            {
                Ok(Ok(f)) => f,
                Ok(Err(_)) => break,
                Err(_) => {
                    transcript.push("timeout".to_owned());
                    break;
                }
            };
            let data = String::from_utf8_lossy(&f.data).into_owned();
            match f.frame_type {
                // Chunking depends on timing; compare the streams whole.
                FRAME_STDOUT => stdout.extend_from_slice(&f.data),
                FRAME_STDERR => stderr.extend_from_slice(&f.data),
                FRAME_FILE_CHUNK => transcript.push(format!("chunk {data}")),
                FRAME_FILE_EOF => {
                    transcript.push("eof".to_owned());
                    break;
                }
                FRAME_FILE_ERROR => {
                    transcript.push(format!("file error {data}"));
                    break;
                }
                FRAME_EXEC_EXIT => {
                    transcript.push(format!("stdout {}", String::from_utf8_lossy(&stdout)));
                    transcript.push(format!("stderr {}", String::from_utf8_lossy(&stderr)));
                    transcript.push(format!("exit {data}"));
                    break;
                }
                other => transcript.push(format!("frame {other} {data}")),
            }
        }
        let _ = conn.shutdown().await;
        transcript.into_iter().map(|l| self.normalize(&l)).collect()
    }
}

fn zero_number_after(s: &str, key: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(key) {
        out.push_str(&rest[..i + key.len()]);
        rest = &rest[i + key.len()..];
        let digits = rest
            .char_indices()
            .find(|(_, c)| !(c.is_ascii_digit() || *c == '-'))
            .map_or(rest.len(), |(i, _)| i);
        out.push('0');
        rest = &rest[digits..];
    }
    out.push_str(rest);
    out
}

fn req(op: &str, v: Option<Value>) -> Frame {
    let mut body = json!({ "op": op, "id": 1 });
    if let Some(v) = v {
        body["v"] = v;
    }
    Frame::new(FRAME_REQ, 1, serde_json::to_vec(&body).unwrap())
}

fn b64(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::new();
    for chunk in b.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, x)| acc | (u32::from(*x) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(T[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Builds a case's request and follow-up frames from the agent's two
/// scratch dirs.
type BuildFn = Box<dyn Fn(&str, &str) -> (Frame, Vec<Frame>)>;
/// Prepares an agent's two scratch dirs before the call.
type SetupFn = Box<dyn Fn(&str, &str)>;

/// One RPC case: the request (built from the agent's scratch dirs) and the
/// frames to send once the agent accepted it.
struct Case {
    name: &'static str,
    build: BuildFn,
    /// Runs against each agent's dirs before the call (e.g. plant symlinks).
    setup: Option<SetupFn>,
}

fn case(name: &'static str, build: impl Fn(&str, &str) -> (Frame, Vec<Frame>) + 'static) -> Case {
    Case {
        name,
        build: Box::new(build),
        setup: None,
    }
}

fn unary(
    name: &'static str,
    op: &'static str,
    v: impl Fn(&str, &str) -> Option<Value> + 'static,
) -> Case {
    case(name, move |d, n| (req(op, v(d, n)), vec![]))
}

fn exec(name: &'static str, v: impl Fn(&str, &str) -> Value + 'static, after: Vec<Frame>) -> Case {
    case(name, move |d, n| {
        (req("exec_start", Some(v(d, n))), after.clone())
    })
}

fn write_one(path: String, data: &str, extra: Value) -> Value {
    let mut f = json!({ "path": path, "data": b64(data) });
    if let (Some(obj), Some(more)) = (f.as_object_mut(), extra.as_object()) {
        obj.extend(more.clone());
    }
    json!({ "files": [f] })
}

fn cases() -> Vec<Case> {
    let mut v = vec![
        unary("ping", "ping", |_, _| None),
        unary("unknown op", "bogus", |_, _| Some(json!({}))),
        case("unexpected initial frame", |_, _| {
            (Frame::new(FRAME_STDIN, 3, b"x".to_vec()), vec![])
        }),
        unary("write_files without payload", "write_files", |_, _| None),
        unary("write confined", "write_files", |d, _| {
            Some(write_one(
                format!("{d}/sub/hello.txt"),
                "hello world",
                json!({"mode": 0o640}),
            ))
        }),
        unary("write confined default mode", "write_files", |d, _| {
            Some(write_one(format!("{d}/plain.txt"), "plain", json!({})))
        }),
        unary("write unconfined", "write_files", |_, n| {
            Some(write_one(
                format!("{n}/deep/er/x.txt"),
                "outside",
                json!({"mode": 0o600}),
            ))
        }),
        unary("write relative path", "write_files", |_, _| {
            Some(write_one("rel/x.txt".into(), "x", json!({})))
        }),
        unary("write to the root itself", "write_files", |_, _| {
            Some(write_one("/tmp".into(), "x", json!({})))
        }),
        unary("write chown confined (EPERM)", "write_files", |d, _| {
            Some(write_one(
                format!("{d}/owned.txt"),
                "x",
                json!({"uid": 4321, "gid": 4321}),
            ))
        }),
        unary("write chown unconfined (ignored)", "write_files", |_, n| {
            Some(write_one(
                format!("{n}/owned.txt"),
                "x",
                json!({"uid": 4321, "gid": 4321}),
            ))
        }),
        Case {
            name: "write through leaf symlink",
            build: Box::new(|d, _| {
                (
                    req(
                        "write_files",
                        Some(write_one(format!("{d}/leaf"), "pwned", json!({}))),
                    ),
                    vec![],
                )
            }),
            setup: Some(Box::new(|d, n| {
                std::fs::write(format!("{n}/secret"), "root:x:0:0\n").unwrap();
                std::os::unix::fs::symlink(format!("{n}/secret"), format!("{d}/leaf")).unwrap();
                std::os::unix::fs::symlink(n, format!("{d}/dirlink")).unwrap();
                std::fs::write(format!("{d}/real.txt"), "orig").unwrap();
                std::os::unix::fs::symlink("real.txt", format!("{d}/rel.txt")).unwrap();
                std::fs::create_dir(format!("{d}/inner")).ok();
                std::os::unix::fs::symlink("../real.txt", format!("{d}/inner/up.txt")).unwrap();
            })),
        },
        unary("write through dir symlink", "write_files", |d, _| {
            Some(write_one(format!("{d}/dirlink/secret"), "pwned", json!({})))
        }),
        unary("write through relative symlink", "write_files", |d, _| {
            Some(write_one(format!("{d}/rel.txt"), "overwrite", json!({})))
        }),
        unary("stat file", "stat", |d, _| {
            Some(json!({"path": format!("{d}/sub/hello.txt")}))
        }),
        unary("stat dir", "stat", |d, _| {
            Some(json!({"path": format!("{d}/sub")}))
        }),
        unary("stat missing", "stat", |d, _| {
            Some(json!({"path": format!("{d}/missing")}))
        }),
        unary("read limit", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/sub/hello.txt"), "limit": 5}))
        }),
        unary("read offset", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/sub/hello.txt"), "offset": 6}))
        }),
        unary("read missing", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/nope")}))
        }),
        unary("read leaf symlink escape", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/leaf")}))
        }),
        unary("read dir symlink escape", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/dirlink/secret")}))
        }),
        unary("read inner symlink", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/inner/up.txt")}))
        }),
        unary("read confined dir", "read_file", |d, _| {
            Some(json!({"path": format!("{d}/sub")}))
        }),
        unary("read root", "read_file", |_, _| {
            Some(json!({"path": "/tmp"}))
        }),
        unary("read unconfined", "read_file", |_, n| {
            Some(json!({"path": format!("{n}/deep/er/x.txt")}))
        }),
        unary("read unconfined dir", "read_file", |_, n| {
            Some(json!({"path": format!("{n}/deep")}))
        }),
        unary("walk", "walk_dir", |d, _| Some(json!({"root": d}))),
        unary("walk depth 1", "walk_dir", |d, _| {
            Some(json!({"root": d, "max_depth": 1}))
        }),
        unary("walk missing", "walk_dir", |d, _| {
            Some(json!({"root": format!("{d}/missing")}))
        }),
        unary("walk empty dir", "walk_dir", |_, n| {
            Some(json!({"root": format!("{n}/deep/er/x.txt")}))
        }),
        unary("unlink escape", "unlink_paths", |d, _| {
            Some(json!({"paths": [format!("{d}/dirlink/secret")]}))
        }),
        unary("unlink symlink recursively", "unlink_paths", |d, _| {
            Some(json!({"paths": [format!("{d}/dirlink")], "recursive": true}))
        }),
        unary("unlink file and missing", "unlink_paths", |d, _| {
            Some(json!({"paths": [format!("{d}/sub/hello.txt"), format!("{d}/missing"), "", "/"]}))
        }),
        unary("unlink non-empty dir", "unlink_paths", |d, _| {
            Some(json!({"paths": [format!("{d}/inner")]}))
        }),
        unary("unlink unconfined tree", "unlink_paths", |_, n| {
            Some(json!({"paths": [format!("{n}/deep")], "recursive": true}))
        }),
        unary("unlink unconfined non-empty dir", "unlink_paths", |_, n| {
            std::fs::create_dir_all(format!("{n}/full/x")).ok();
            Some(json!({"paths": [format!("{n}/full")]}))
        }),
        unary("walk after unlinks", "walk_dir", |d, _| {
            Some(json!({"root": d}))
        }),
        unary("bridge aliases", "ensure_bridge_aliases", |_, _| {
            Some(json!({"aliases": {"db.local": "172.17.0.3"}}))
        }),
        unary("check closed tcp port", "check_tcp_port", |_, _| {
            Some(json!({"port": 1}))
        }),
        unary("sync and drop caches", "sync_drop_caches", |_, _| None),
        exec(
            "exec echo",
            |_, _| json!({"argv": ["/bin/echo", "hello", "world"]}),
            vec![],
        ),
        exec(
            "exec stdin, stderr and exit code",
            |_, _| json!({"argv": ["/bin/sh", "-c", "cat; echo err >&2; exit 7"]}),
            vec![
                Frame::new(FRAME_STDIN, 1, b"from-stdin\n".to_vec()),
                Frame::new(FRAME_STDIN_EOF, 1, Vec::new()),
            ],
        ),
        exec(
            "exec env and cwd",
            |d, _| json!({"argv": ["sh", "-c", "echo $FOO; pwd"], "env": {"FOO": "bar"}, "dir": d}),
            vec![Frame::new(FRAME_STDIN_EOF, 1, Vec::new())],
        ),
        exec(
            "exec with files",
            |d, _| {
                json!({"argv": ["cat", format!("{d}/from-exec.txt")],
                       "files": [{"path": format!("{d}/from-exec.txt"), "data": b64("written first\n")}]})
            },
            vec![],
        ),
        exec(
            "exec signal",
            |_, _| json!({"argv": ["/bin/sh", "-c", "sleep 30 & wait"]}),
            vec![Frame::new(FRAME_SIGNAL, 1, 15u32.to_be_bytes().to_vec())],
        ),
        exec(
            "exec killed by signal",
            |_, _| json!({"argv": ["/bin/sh", "-c", "kill -9 $$"]}),
            vec![],
        ),
        exec(
            "exec missing bare command",
            |_, _| json!({"argv": ["vesper-no-such-command"]}),
            vec![],
        ),
        exec(
            "exec missing path",
            |_, _| json!({"argv": ["/nonexistent/bin"]}),
            vec![],
        ),
        exec(
            "exec missing dir",
            |_, _| json!({"argv": ["/bin/true"], "dir": "/nonexistent-dir"}),
            vec![],
        ),
        exec("exec empty argv", |_, _| json!({"argv": []}), vec![]),
        exec("exec empty argv0", |_, _| json!({"argv": [""]}), vec![]),
        exec("exec dot argv0", |_, _| json!({"argv": ["."]}), vec![]),
        exec(
            "exec as another uid (EPERM)",
            |_, _| json!({"argv": ["/bin/true"], "uid": 4321, "gid": 4321}),
            vec![],
        ),
        exec(
            "exec bad file write",
            |_, _| json!({"argv": ["/bin/true"], "files": [{"path": "relative", "data": ""}]}),
            vec![],
        ),
    ];
    // Powering off fails without root, as it must for a test; never send it
    // as root.
    if unsafe { libc::geteuid() } != 0 {
        v.push(unary("shutdown", "shutdown", |_, _| None));
    }
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_and_rust_agents_answer_alike() {
    let build_dir = tempfile::tempdir().unwrap();
    let Some(go_agent) = build_go_agent(build_dir.path()) else {
        // On CI a skip would pass without comparing anything.
        assert!(
            std::env::var_os("CI").is_none(),
            "`go` is required on CI for the Go/Rust agent comparison"
        );
        eprintln!("skipping: `go` is not installed, so there is no Go agent to compare with");
        return;
    };
    let go = Agent::start("go", &go_agent).await;
    let rust = Agent::start("rust", Path::new(env!("CARGO_BIN_EXE_vesper-guest-agent"))).await;

    let mut mismatches = Vec::new();
    for c in cases() {
        let mut transcripts = Vec::new();
        for agent in [&go, &rust] {
            let (d, n) = (agent.d(), agent.n());
            if let Some(setup) = &c.setup {
                setup(&d, &n);
            }
            let (frame, after) = (c.build)(&d, &n);
            transcripts.push((agent.name, agent.call(&frame, &after).await));
        }
        if transcripts[0].1 != transcripts[1].1 {
            mismatches.push(format!(
                "{}:\n  go:   {:?}\n  rust: {:?}",
                c.name, transcripts[0].1, transcripts[1].1
            ));
        }
    }
    // The open-port probe needs a listener both agents can see.
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = ln.local_addr().unwrap().port();
    let open = req("check_tcp_port", Some(json!({ "port": port })));
    let (g, r) = (go.call(&open, &[]).await, rust.call(&open, &[]).await);
    if g != r {
        mismatches.push(format!(
            "check open tcp port:\n  go:   {g:?}\n  rust: {r:?}"
        ));
    }

    // The escapes must not have touched the files outside the roots.
    for agent in [&go, &rust] {
        assert_eq!(
            std::fs::read_to_string(format!("{}/secret", agent.n())).unwrap(),
            "root:x:0:0\n",
            "{} agent wrote through a symlink",
            agent.name
        );
    }
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
