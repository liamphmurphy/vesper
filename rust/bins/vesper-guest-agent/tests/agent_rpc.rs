//! The agent's RPCs driven in process through the
//! host's `vesper_guest_proto::Client` over duplex pipes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, DuplexStream};
use tokio_util::sync::CancellationToken;
use vesper_guest_agent::AGENT_VERSION;
use vesper_guest_agent::agent::{Accept, AgentServer};
use vesper_guest_proto::{Client, Dial, ExecReq, FileWrite};

fn client_for(srv: Arc<AgentServer>) -> Client<impl Dial<Conn = DuplexStream>> {
    Client::new(move || {
        let srv = Arc::clone(&srv);
        async move {
            let (host, guest) = tokio::io::duplex(256 << 10);
            tokio::spawn(async move { srv.handle_conn(guest).await });
            Ok::<_, io::Error>(host)
        }
    })
}

fn new_client() -> Client<impl Dial<Conn = DuplexStream>> {
    client_for(Arc::new(AgentServer::new(CancellationToken::new())))
}

async fn read_all(mut r: DuplexStream) -> String {
    let mut s = String::new();
    r.read_to_string(&mut s).await.unwrap();
    s
}

#[tokio::test]
async fn ping_and_file_ops() {
    let c = new_client();
    let ping = c.ping().await.unwrap();
    assert_eq!(ping.version, AGENT_VERSION);
    assert!(ping.boot_time_ns > 0);

    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("sub/hello.txt");
    let f1s = f1.to_str().unwrap().to_owned();
    c.write_files(vec![FileWrite {
        path: f1s.clone(),
        data: b"hello world".to_vec(),
        mode: 0o640,
        ..Default::default()
    }])
    .await
    .unwrap();
    let st = c.stat(&f1s).await.unwrap();
    assert!(st.exists && st.size == 11, "{st:?}");
    assert_eq!(c.read_file(&f1s, 5).await.unwrap(), b"hello");
    let entries = c.walk_dir(dir.path().to_str().unwrap(), 0).await.unwrap();
    assert_eq!(entries.len(), 2, "{entries:?}");
    c.unlink_paths(vec![f1s], false).await.unwrap();
    assert!(!f1.exists());
}

/// The trim never fails the call: disks that are missing, unsupported or
/// not ours to trim (no CAP_SYS_ADMIN here) are skipped.
#[tokio::test]
async fn trim_filesystems_skips_disks_it_cannot_trim() {
    let c = new_client();
    c.trim_filesystems().await.unwrap();
}

#[tokio::test]
async fn exec_pipes() {
    let c = new_client();
    let mut proc = c
        .start_exec(&ExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "cat; echo err >&2; exit 7".into(),
            ],
            env: BTreeMap::from([("FOO".into(), "bar".into())]),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut stdin = proc.stdin();
    stdin.write_all(b"from-stdin\n").await.unwrap();
    stdin.close().await.unwrap();
    let out = tokio::spawn(read_all(proc.take_stdout().unwrap()));
    let err = tokio::spawn(read_all(proc.take_stderr().unwrap()));
    let exit = proc.wait().await.unwrap();
    assert_eq!(exit.code, 7);
    assert_eq!(out.await.unwrap(), "from-stdin\n");
    assert_eq!(err.await.unwrap(), "err\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn exec_sets_no_new_privs() {
    let c = new_client();
    let mut proc = c
        .start_exec(&ExecReq {
            argv: vec!["/bin/cat".into(), "/proc/self/status".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let out = tokio::spawn(read_all(proc.take_stdout().unwrap()));
    assert_eq!(proc.wait().await.unwrap().code, 0);
    assert!(out.await.unwrap().contains("NoNewPrivs:\t1"));
}

#[tokio::test]
async fn exec_pipes_do_not_hang_on_background_descendants() {
    let c = new_client();
    let (exit, out, err) = tokio::time::timeout(Duration::from_secs(5), async {
        let mut proc = c
            .start_exec(&ExecReq {
                argv: vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "printf 'ready\\n'; sleep 60 &".into(),
                ],
                ..Default::default()
            })
            .await
            .unwrap();
        proc.stdin().close().await.unwrap();
        let out = tokio::spawn(read_all(proc.take_stdout().unwrap()));
        let err = tokio::spawn(read_all(proc.take_stderr().unwrap()));
        let exit = proc.wait().await.unwrap();
        (exit, out.await.unwrap(), err.await.unwrap())
    })
    .await
    .expect("non-PTY exec hung waiting for background child holding stdout/stderr pipes");

    assert_eq!(exit.code, 0);
    assert_eq!(out, "ready\n");
    assert_eq!(err, "");
}

// A bare argv[0] must resolve against the PATH the caller sent, not the
// agent's own: the run's Nix tools are only on the requested PATH.
#[tokio::test]
async fn exec_resolves_argv0_on_requested_path() {
    use std::os::unix::fs::PermissionsExt;
    let c = new_client();
    let bin_dir = tempfile::tempdir().unwrap();
    let tool = bin_dir.path().join("vesper-test-only-tool");
    std::fs::write(&tool, "#!/bin/sh\necho \"ran $1\"\n").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut proc = c
        .start_exec(&ExecReq {
            argv: vec!["vesper-test-only-tool".into(), "ok".into()],
            env: BTreeMap::from([(
                "PATH".into(),
                format!("{}:/usr/bin:/bin", bin_dir.path().display()),
            )]),
            ..Default::default()
        })
        .await
        .unwrap();
    proc.stdin().close().await.unwrap();
    let out = read_all(proc.take_stdout().unwrap()).await;
    let exit = proc.wait().await.unwrap();
    assert_eq!((exit.code, out.as_str()), (0, "ran ok\n"));
}

#[tokio::test]
async fn exec_reports_missing_command() {
    let c = new_client();
    let empty = tempfile::tempdir().unwrap();
    let err = c
        .start_exec(&ExecReq {
            argv: vec!["vesper-no-such-command".into()],
            env: BTreeMap::from([("PATH".into(), empty.path().display().to_string())]),
            ..Default::default()
        })
        .await
        .err()
        .expect("start_exec of a missing command succeeded");
    assert!(
        err.to_string().contains("executable file not found"),
        "{err}"
    );
}

#[tokio::test]
async fn exec_signals_reach_the_process_group() {
    let c = new_client();
    let proc = c
        .start_exec(&ExecReq {
            argv: vec!["/bin/sh".into(), "-c".into(), "sleep 30 & wait".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    proc.signal(15).await.unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(10), proc.wait())
        .await
        .expect("exec ignored SIGTERM")
        .unwrap();
    assert_eq!(exit.code, 128 + 15);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn exec_tty_runs_on_a_sized_terminal() {
    let c = new_client();
    let mut proc = match c
        .start_exec(&ExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                "stty size; [ -t 0 ] && echo tty".into(),
            ],
            tty: true,
            rows: 33,
            cols: 101,
            ..Default::default()
        })
        .await
    {
        Ok(p) => p,
        Err(e) if e.to_string().contains("/dev/ptmx") => {
            eprintln!("skipping: no PTYs here: {e}");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let out = tokio::spawn(read_all(proc.take_stdout().unwrap()));
    let exit = proc.wait().await.unwrap();
    assert_eq!(exit.code, 0);
    let out = out.await.unwrap();
    assert!(out.contains("33 101"), "{out:?}");
    assert!(out.contains("tty"), "{out:?}");
}

/// Fails every accept, like a listening socket that went bad.
struct BrokenListener(Arc<AtomicUsize>);

impl Accept for BrokenListener {
    type Conn = DuplexStream;
    async fn accept(&mut self) -> io::Result<DuplexStream> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(io::Error::other("accept: bad file descriptor"))
    }
}

#[tokio::test]
async fn serve_gives_up_on_a_broken_listener() {
    let mut srv = AgentServer::new(CancellationToken::new());
    srv.max_accept_failures = 3;
    let srv = Arc::new(srv);
    let calls = Arc::new(AtomicUsize::new(0));
    let mut ln = BrokenListener(Arc::clone(&calls));
    let res = tokio::time::timeout(Duration::from_secs(5), srv.serve(&mut ln))
        .await
        .expect("serve kept retrying a broken listener");
    assert!(res.is_err(), "serve must fail so a supervisor restarts it");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn serve_keeps_retrying_without_a_limit() {
    let cancel = CancellationToken::new();
    let srv = Arc::new(AgentServer::new(cancel.clone()));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut ln = BrokenListener(Arc::clone(&calls));
    let watcher = {
        let calls = Arc::clone(&calls);
        tokio::spawn(async move {
            for _ in 0..500 {
                if calls.load(Ordering::SeqCst) >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            cancel.cancel();
        })
    };
    assert_eq!(srv.serve(&mut ln).await, Ok(()));
    watcher.await.unwrap();
    // Backed off rather than spinning: ~10 tries a second, not millions.
    let n = calls.load(Ordering::SeqCst);
    assert!((3..=100).contains(&n), "accept called {n} times");
}

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl io::Write for SharedBuf {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SharedBuf {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Runs `sh -c 'exit 3'` with the agent's trace on or off, on this thread's
/// runtime so the thread-local log subscriber sees the agent's tasks.
async fn run_traced_exec(trace: bool) -> String {
    let logs = SharedBuf::default();
    let sub = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer({
            let logs = logs.clone();
            move || logs.clone()
        })
        .finish();
    let _guard = tracing::subscriber::set_default(sub);

    let mut srv = AgentServer::new(CancellationToken::new());
    srv.trace = trace;
    let c = client_for(Arc::new(srv));
    let mut proc = c
        .start_exec(&ExecReq {
            argv: vec!["/bin/sh".into(), "-c".into(), "exit 3".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    proc.stdin().close().await.unwrap();
    let _ = read_all(proc.take_stdout().unwrap()).await;
    assert_eq!(proc.wait().await.unwrap().code, 3);
    proc.close();
    if !trace {
        // Give a stray log line time to land.
        tokio::time::sleep(Duration::from_millis(100)).await;
        return logs.text();
    }
    // The finish line is written just after the exit frame the client saw.
    for _ in 0..500 {
        if logs.text().contains("exec finished") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    logs.text()
}

#[tokio::test]
async fn trace_logs_exec_lifecycle() {
    let out = run_traced_exec(true).await;
    for want in [
        "request op=exec_start",
        "exec started",
        "argv0=/bin/sh",
        "exec finished",
        "code=3",
    ] {
        assert!(out.contains(want), "trace lacks {want:?}:\n{out}");
    }
}

#[tokio::test]
async fn without_trace_logs_no_exec_lifecycle() {
    let out = run_traced_exec(false).await;
    for unwanted in [
        "request",
        "exec started",
        "exec finished",
        "exec connection read ended",
    ] {
        assert!(
            !out.contains(unwanted),
            "untraced agent logged {unwanted:?}:\n{out}"
        );
    }
}

#[tokio::test]
async fn guest_file_ops_refuse_symlink_escapes() {
    let guest_root = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let outside_file = outside_dir.path().join("passwd");
    std::fs::write(&outside_file, "root:x:0:0\n").unwrap();
    let root_s = guest_root.path().to_str().unwrap().to_owned();
    let srv = AgentServer::new(CancellationToken::new()).with_writable_roots(vec![root_s]);
    let c = client_for(Arc::new(srv));
    let s = |p: &std::path::Path| p.to_str().unwrap().to_owned();
    let write = |path: String, data: &[u8]| FileWrite {
        path,
        data: data.to_vec(),
        mode: 0o600,
        ..Default::default()
    };

    // 1. A leaf symlink out of the root: refused for write and read.
    let leaf = guest_root.path().join("creds.json");
    std::os::unix::fs::symlink(&outside_file, &leaf).unwrap();
    assert!(
        c.write_files(vec![write(s(&leaf), b"pwned")])
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "root:x:0:0\n"
    );
    assert!(c.read_file(&s(&leaf), 1024).await.is_err());

    // 2. An intermediate directory symlink out of the root: refused for
    // write, read and unlink.
    let dir_link = guest_root.path().join(".claude");
    std::os::unix::fs::symlink(outside_dir.path(), &dir_link).unwrap();
    let escaped = s(&dir_link.join("passwd"));
    assert!(
        c.write_files(vec![write(escaped.clone(), b"pwned")])
            .await
            .is_err()
    );
    let err = c.read_file(&escaped, 1024).await.unwrap_err();
    assert!(
        err.to_string()
            .ends_with(".claude/passwd: path escapes from parent"),
        "{err}"
    );
    assert!(c.unlink_paths(vec![escaped], false).await.is_err());
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "root:x:0:0\n"
    );

    // 3. Recursive unlink of the symlink removes the link, not its target.
    c.unlink_paths(vec![s(&dir_link)], true).await.unwrap();
    assert!(std::fs::symlink_metadata(&dir_link).is_err());
    assert!(outside_file.exists());

    // 4. Even a relative symlink inside the root is refused for writes.
    let real = guest_root.path().join("real.txt");
    std::fs::write(&real, "orig").unwrap();
    let rel = guest_root.path().join("rel.txt");
    std::os::unix::fs::symlink("real.txt", &rel).unwrap();
    assert!(
        c.write_files(vec![write(s(&rel), b"overwrite")])
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "orig");
}
