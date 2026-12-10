//! Tests for `microvm_macos.rs`, ported from `microvm_macos_test.go`.
//!
//! The Go tests drive the broker through the `macclient` package, which isn't
//! ported, so these post to the handler over HTTP themselves (`MacHttp`) and
//! list the files to sync directly instead of asking git.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use vesper_guest_proto::{
    ExecExit, ExecReq, FRAME_EXEC_EXIT, FRAME_FILE_CHUNK, FRAME_FILE_EOF, FRAME_RESP, FRAME_STDERR,
    FRAME_STDIN, FRAME_STDIN_EOF, FRAME_STDOUT, OP_EXEC_START, OP_READ_FILE, OP_STAT, OP_WALK_DIR,
    ReadFileReq, Request, Response, StatReq, StatResp, WalkDirReq, WalkDirResp, read_frame,
    write_mac_manifest,
};

use super::super::microvm_backend::path_clean;
use super::*;
use crate::engine::backend::ExecSpec;
use crate::engine::microvm_backend::tests::{drain, test_cfg};
use crate::engine::microvm_backend::{MicroVm, MicroVmConfig};
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::{ByteStream, MemDriver, VSockHandler, load_macos_image};

type ExecHook =
    Arc<dyn Fn(Box<dyn ByteStream>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

// ---- guests ----

fn raw<T: serde::Serialize>(v: &T) -> Option<Box<serde_json::value::RawValue>> {
    serde_json::value::to_raw_value(v).ok()
}

async fn respond<W: tokio::io::AsyncWrite + Unpin>(
    sw: &SyncWriter<W>,
    id: u32,
    err: &str,
    v: Option<Box<serde_json::value::RawValue>>,
) {
    let _ = write_json_frame(
        sw,
        FRAME_RESP,
        id,
        &Response {
            id,
            err: err.to_string(),
            v,
        },
    )
    .await;
}

/// A guest agent that runs exec requests on this machine, so the broker's real
/// commands (sh, tar, rm) run against a temp "guest workspace".
fn local_guest() -> VSockHandler {
    files_guest(HashMap::new(), None)
}

struct GuestFile {
    data: String,
    mtime_ns: i64,
}

fn file(data: &str) -> GuestFile {
    GuestFile {
        data: data.to_string(),
        mtime_ns: 0,
    }
}

/// Serves files through the agent's file ops and hands exec to `exec`
/// (`None`: runs it locally). Everything else just succeeds.
fn files_guest(files: HashMap<String, GuestFile>, exec: Option<ExecHook>) -> VSockHandler {
    let files = Arc::new(files);
    Arc::new(move |mut conn| {
        let (files, exec) = (files.clone(), exec.clone());
        tokio::spawn(async move {
            let Ok(f) = read_frame(&mut conn).await else {
                return;
            };
            let req: Request = serde_json::from_slice(&f.data).unwrap_or_default();
            let payload = req.v.as_ref().map(|v| v.get()).unwrap_or("null");
            if req.op == OP_EXEC_START {
                match exec {
                    Some(hook) => hook(conn).await,
                    None => serve_local_exec(conn, f.id, req.v).await,
                }
                return;
            }
            let sw = SyncWriter::new(&mut conn);
            match req.op.as_str() {
                OP_STAT => {
                    let st: StatReq = serde_json::from_str(payload).unwrap_or_default();
                    let out = match files.get(&st.path) {
                        Some(gf) => StatResp {
                            exists: true,
                            is_regular: true,
                            size: gf.data.len() as i64,
                            ..StatResp::default()
                        },
                        None => StatResp::default(),
                    };
                    respond(&sw, f.id, "", raw(&out)).await;
                }
                OP_WALK_DIR => {
                    let w: WalkDirReq = serde_json::from_str(payload).unwrap_or_default();
                    let entries = files
                        .iter()
                        .filter(|(p, _)| path_clean(&path_join(p, "..")) == w.root)
                        .map(|(p, gf)| vesper_guest_proto::DirEntry {
                            rel: p.rsplit('/').next().unwrap_or(p).to_string(),
                            size: gf.data.len() as i64,
                            mod_time_unix_ns: gf.mtime_ns,
                            ..Default::default()
                        })
                        .collect();
                    respond(&sw, f.id, "", raw(&WalkDirResp { entries })).await;
                }
                OP_READ_FILE => {
                    let r: ReadFileReq = serde_json::from_str(payload).unwrap_or_default();
                    let Some(gf) = files.get(&r.path) else {
                        respond(&sw, f.id, "no such file", None).await;
                        return;
                    };
                    respond(&sw, f.id, "", None).await;
                    let off = usize::try_from(r.offset).unwrap_or(0).min(gf.data.len());
                    let mut data = &gf.data.as_bytes()[off..];
                    if r.limit > 0 && data.len() as i64 > r.limit {
                        data = &data[..r.limit as usize];
                    }
                    let _ = sw
                        .write_frame(&Frame::new(
                            FRAME_FILE_CHUNK,
                            f.id,
                            Bytes::copy_from_slice(data),
                        ))
                        .await;
                    let _ = sw
                        .write_frame(&Frame::new(FRAME_FILE_EOF, f.id, Bytes::new()))
                        .await;
                }
                _ => respond(&sw, f.id, "", None).await,
            }
        });
    })
}

async fn serve_local_exec(
    conn: Box<dyn ByteStream>,
    id: u32,
    v: Option<Box<serde_json::value::RawValue>>,
) {
    let (mut rd, wr) = tokio::io::split(conn);
    let sw = SyncWriter::new(wr);
    let inp: ExecReq = v
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default();
    let mut argv = inp.argv.clone();
    if !Path::new(&argv[0]).exists() {
        // e.g. /usr/bin/tar lives in /bin here
        argv[0] = argv[0].rsplit('/').next().unwrap_or(&argv[0]).to_string();
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    if !inp.dir.is_empty() {
        cmd.current_dir(&inp.dir);
    }
    for (k, v) in &inp.env {
        if k != "PATH" && k != "HOME" {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            respond(&sw, id, &e.to_string(), None).await;
            return;
        }
    };
    respond(&sw, id, "", None).await;
    let mut stdin = child.stdin.take();
    let sw = Arc::new(sw);
    tokio::spawn(async move {
        while let Ok(fr) = read_frame(&mut rd).await {
            match fr.frame_type {
                FRAME_STDIN => {
                    if let Some(s) = &mut stdin {
                        let _ = s.write_all(&fr.data).await;
                    }
                }
                FRAME_STDIN_EOF => stdin = None,
                _ => {}
            }
        }
        // The host hung up: the real agent kills the process group.
    });
    let pump = |typ: u8, src: Option<tokio::process::ChildStdout>| {
        let sw = sw.clone();
        async move {
            let Some(mut src) = src else { return };
            let mut buf = vec![0u8; 32 << 10];
            while let Ok(n) = src.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = sw
                    .write_frame(&Frame::new(typ, id, Bytes::copy_from_slice(&buf[..n])))
                    .await;
            }
        }
    };
    let stderr = child.stderr.take();
    let stdout = child.stdout.take();
    let err_pump = {
        let sw = sw.clone();
        async move {
            let Some(mut src) = stderr else { return };
            let mut buf = vec![0u8; 32 << 10];
            while let Ok(n) = src.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = sw
                    .write_frame(&Frame::new(
                        FRAME_STDERR,
                        id,
                        Bytes::copy_from_slice(&buf[..n]),
                    ))
                    .await;
            }
        }
    };
    tokio::join!(pump(FRAME_STDOUT, stdout), err_pump);
    let code = match child.wait().await {
        Ok(st) => st.code().unwrap_or(-1),
        Err(_) => 1,
    };
    let _ = write_json_frame(
        &sw,
        FRAME_EXEC_EXIT,
        id,
        &ExecExit {
            code: i64::from(code),
            ..ExecExit::default()
        },
    )
    .await;
}

/// Answers everything but exec like `local_guest`, and hands exec to
/// `on_exec`.
fn exec_guest(on_exec: ExecHook) -> VSockHandler {
    files_guest(HashMap::new(), Some(on_exec))
}

/// Hangs up on exec.
fn drop_exec() -> ExecHook {
    Arc::new(|conn| {
        Box::pin(async move {
            drop(conn);
        })
    })
}

fn log_guest(log_text: &str, exec: Option<ExecHook>) -> VSockHandler {
    files_guest(
        HashMap::from([(MAC_AGENT_LOG_PATH.to_string(), file(log_text))]),
        exec,
    )
}

// ---- fixtures ----

struct Fix {
    g: Arc<MacOsGuests>,
    drv: Arc<MemDriver>,
    state: tempfile::TempDir,
    guest_ws: tempfile::TempDir,
}

fn test_image() -> (tempfile::TempDir, MacOsImage) {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in [MACOS_DISK_FILE, MACOS_AUX_FILE] {
        std::fs::write(dir.path().join(name), name).expect("write");
    }
    std::fs::write(
        dir.path().join(crate::microvm::MACOS_CONFIG_FILE),
        r#"{"os":"darwin","arch":"arm64","hardwareModel":"aHc="}"#,
    )
    .expect("write");
    let img = load_macos_image(dir.path()).expect("load image");
    (dir, img)
}

async fn current_user() -> String {
    let out = Command::new("id").arg("-un").output().await.expect("id");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

async fn fixture_with(handler: VSockHandler, tweak: impl FnOnce(&mut MacOsGuestsConfig)) -> Fix {
    let drv = Arc::new(MemDriver::with_handler(handler));
    fixture_over(drv.clone(), drv, tweak).await
}

async fn fixture_over(
    drv: Arc<MemDriver>,
    driver: Arc<dyn Driver>,
    tweak: impl FnOnce(&mut MacOsGuestsConfig),
) -> Fix {
    let (dir, image) = test_image();
    // The image directory has to outlive the test: clones read it at boot.
    let image_dir = dir.keep();
    let _ = image_dir;
    let state = tempfile::tempdir().expect("tempdir");
    let guest_ws = tempfile::tempdir().expect("tempdir");
    let mut cfg = MacOsGuestsConfig {
        driver: Some(driver),
        image: Some(image),
        state_dir: state.path().to_path_buf(),
        user: current_user().await,
        guest_workspace: guest_ws.path().to_string_lossy().into_owned(),
        ..MacOsGuestsConfig::default()
    };
    tweak(&mut cfg);
    Fix {
        g: MacOsGuests::new(cfg),
        drv,
        state,
        guest_ws,
    }
}

async fn fixture(handler: VSockHandler) -> Fix {
    fixture_with(handler, |_| {}).await
}

impl Fix {
    fn read_guest(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.guest_ws.path().join(rel)).ok()
    }
}

/// What `macclient.Client` does, over the handler's HTTP API.
struct MacHttp {
    url: String,
    http: reqwest::Client,
}

async fn serve(router: Router) -> String {
    let ln = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = ln.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(ln, router).await;
    });
    format!("http://{addr}")
}

impl MacHttp {
    async fn new(g: &Arc<MacOsGuests>, run_id: &str) -> MacHttp {
        MacHttp {
            url: serve(g.handler(run_id)).await,
            http: reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("client"),
        }
    }

    async fn post(&self, path: &str, body: impl Into<reqwest::Body>) -> reqwest::Response {
        self.http
            .post(format!("{}{path}", self.url))
            .body(body)
            .send()
            .await
            .expect("post")
    }

    async fn ok_body(&self, path: &str, body: impl Into<reqwest::Body>) -> Result<Vec<u8>, String> {
        let res = self.post(path, body).await;
        let status = res.status();
        let b = res.bytes().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{status}: {}", String::from_utf8_lossy(&b).trim()));
        }
        Ok(b.to_vec())
    }

    async fn start(&self) -> Result<(), String> {
        let b = self.ok_body(MAC_PATH_START, Vec::new()).await?;
        let mut ready = false;
        for line in String::from_utf8_lossy(&b).lines() {
            let st: MacStatus = serde_json::from_str(line).map_err(|e| e.to_string())?;
            match st.status.as_str() {
                "error" => return Err(st.message),
                "ready" => ready = true,
                _ => {}
            }
        }
        if ready {
            Ok(())
        } else {
            Err("start ended without ready".into())
        }
    }

    /// Syncs `files` (relative to `ws`, all under `root`), returning how many
    /// the guest asked for.
    async fn sync(&self, ws: &Path, root: &str, files: &[String]) -> Result<usize, String> {
        let mut m = MacManifest {
            root: root.into(),
            files: vec![],
        };
        for f in files {
            let md = std::fs::metadata(ws.join(f)).map_err(|e| e.to_string())?;
            let mtime = md.modified().map_err(|e| e.to_string())?;
            m.files.push(MacFile {
                path: f.clone(),
                size: md.len() as i64,
                mode: 0o644,
                mtime_ns: mtime
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos() as i64),
            });
        }
        let plan = self
            .ok_body(
                MAC_PATH_PLAN,
                serde_json::to_vec(&m).map_err(|e| e.to_string())?,
            )
            .await?;
        let need: MacPlanResp = serde_json::from_slice(&plan).map_err(|e| e.to_string())?;

        let mut body = Vec::new();
        write_mac_manifest(&mut body, &m)
            .await
            .map_err(|e| e.to_string())?;
        if need.need.is_empty() {
            // An empty tar archive: two zero blocks.
            body.extend(std::iter::repeat_n(0u8, 1024));
        } else {
            let mut cmd = Command::new("tar");
            cmd.arg("-cf").arg("-").arg("-C").arg(ws).arg("--");
            cmd.args(need.need.iter().map(|p| format!("./{p}")));
            let out = cmd.output().await.map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            body.extend(out.stdout);
        }
        self.ok_body(MAC_PATH_UPLOAD, body).await?;
        Ok(need.need.len())
    }

    async fn exec(&self, req: &MacExecReq) -> Result<(i64, String, String), String> {
        let (code, out, err) = self
            .framed(
                MAC_PATH_EXEC,
                serde_json::to_vec(req).map_err(|e| e.to_string())?,
            )
            .await?;
        Ok((
            code,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        ))
    }

    /// Posts `body` and splits the guest-protocol frames of the reply into
    /// the command's exit code, stdout and stderr.
    async fn framed(&self, path: &str, body: Vec<u8>) -> Result<(i64, Vec<u8>, Vec<u8>), String> {
        let b = self.ok_body(path, body).await?;
        let mut cur = std::io::Cursor::new(b);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        loop {
            let f = read_frame(&mut cur).await.map_err(|e| e.to_string())?;
            match f.frame_type {
                FRAME_STDOUT => out.extend_from_slice(&f.data),
                FRAME_STDERR => err.extend_from_slice(&f.data),
                FRAME_EXEC_EXIT => {
                    let ex: ExecExit =
                        serde_json::from_slice(&f.data).map_err(|e| e.to_string())?;
                    return Ok((ex.code, out, err));
                }
                _ => {}
            }
        }
    }

    async fn pull(&self, ws: &Path, paths: &[&str]) -> Result<(), String> {
        let req = MacPullReq {
            paths: paths.iter().map(ToString::to_string).collect(),
        };
        let (code, tar, err) = self
            .framed(
                MAC_PATH_PULL,
                serde_json::to_vec(&req).map_err(|e| e.to_string())?,
            )
            .await?;
        if code != 0 {
            return Err(format!(
                "pull exit {code}: {}",
                String::from_utf8_lossy(&err)
            ));
        }
        let mut child = Command::new("tar")
            .arg("-xf")
            .arg("-")
            .arg("-C")
            .arg(ws)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;
        stdin.write_all(&tar).await.map_err(|e| e.to_string())?;
        drop(stdin);
        let st = child.wait().await.map_err(|e| e.to_string())?;
        if st.success() {
            Ok(())
        } else {
            Err(format!("tar: {st}"))
        }
    }

    async fn agent_log(&self) -> Result<String, String> {
        let b = self.ok_body(MAC_PATH_AGENT_LOG, Vec::new()).await?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
}

/// Every file under `ws/repo` but `.git` and `.build`, relative to `ws`:
/// what `git ls-files` with this checkout's `.gitignore` lists.
fn list_files(ws: &Path, repo: &str) -> Vec<String> {
    fn walk(base: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(base.join(rel)) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == ".build" {
                continue;
            }
            let p = format!("{rel}/{name}");
            if e.path().is_dir() {
                walk(base, &p, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(ws, repo, &mut out);
    out.sort();
    out
}

fn write_tree(dir: &Path, files: &[(&str, &str)]) {
    for (name, body) in files {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(p, body).expect("write");
    }
}

async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn acquire_within(g: &Arc<MacOsGuests>, run_id: &str, limit: Duration) -> io::Result<()> {
    let ctx = CancellationToken::new();
    tokio::time::timeout(limit, g.acquire(&ctx, run_id, &|_| {}))
        .await
        .unwrap_or_else(|_| panic!("acquire still waiting after {limit:?}"))
        .map(drop)
}

// ---- tests ----

#[tokio::test]
async fn boots_only_on_first_call() {
    let f = fixture(local_guest()).await;
    let c = MacHttp::new(&f.g, "run-1").await;

    // Attaching the handler (what every turn does) boots nothing.
    assert_eq!(
        (f.drv.configs().len(), f.g.running_vms()),
        (0, 0),
        "before any call"
    );
    c.start().await.expect("start");
    c.start().await.expect("start again");
    let cfgs = f.drv.configs();
    assert_eq!(cfgs.len(), 1, "two calls booted {} VMs, want 1", cfgs.len());
    let boot = cfgs[0].macos.as_ref().expect("a macOS boot");
    assert_eq!(boot.hardware_model, b"hw");
    let run_dir = f.state.path().join("runs/run-1/macos");
    assert_eq!(cfgs[0].drives[0].path, run_dir.join("disk.img"));
    assert_eq!(boot.aux_storage_path, run_dir.join("nvram.bin"));
    assert_eq!(
        std::fs::read_to_string(&boot.aux_storage_path).expect("aux"),
        MACOS_AUX_FILE
    );
    f.g.close().await;
}

#[tokio::test]
async fn syncs_runs_and_pulls() {
    let f = fixture(local_guest()).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let ws = tempfile::tempdir().expect("tempdir");
    let repo = ws.path().join("vesper");
    write_tree(
        &repo,
        &[
            (".gitignore", ".build/\n"),
            ("macos/Package.swift", "// swift-tools-version: 6.0\n"),
            ("macos/Sources/App/main.swift", "print(1)\n"),
            ("macos/.build/junk", "ignored"),
        ],
    );
    let sync = || async {
        c.sync(ws.path(), "vesper", &list_files(ws.path(), "vesper"))
            .await
            .expect("sync")
    };
    assert_eq!(sync().await, 3, "first sync file count");
    assert_eq!(
        f.read_guest("vesper/macos/Sources/App/main.swift")
            .as_deref(),
        Some("print(1)\n")
    );
    assert!(
        f.read_guest("vesper/macos/.build/junk").is_none(),
        "an ignored file was synced"
    );
    assert_eq!(sync().await, 0, "an unchanged tree resent files");

    // Build output in the guest survives syncs; a file deleted on Linux goes.
    write_tree(f.guest_ws.path(), &[("vesper/macos/.build/cache", "warm")]);
    std::fs::remove_file(repo.join("macos/Sources/App/main.swift")).expect("rm");
    write_tree(
        &repo,
        &[("macos/Sources/App/App.swift", "@main struct App {}\n")],
    );
    assert_eq!(sync().await, 1, "sync after one add");
    assert!(
        f.read_guest("vesper/macos/Sources/App/main.swift")
            .is_none(),
        "a file deleted on Linux is still in the guest"
    );
    assert_eq!(
        f.read_guest("vesper/macos/.build/cache").as_deref(),
        Some("warm"),
        "sync deleted the guest's build output"
    );

    let (code, out, err) = c
        .exec(&MacExecReq {
            argv: vec![
                "/bin/sh".into(),
                "-c".into(),
                r#"pwd; cat Sources/App/App.swift; echo "$GREETING" >&2; echo built > out.txt; exit 3"#
                    .into(),
            ],
            dir: "vesper/macos".into(),
            env: BTreeMap::from([("GREETING".to_string(), "hi".to_string())]),
        })
        .await
        .expect("exec");
    assert_eq!(code, 3);
    let want_dir = f.guest_ws.path().join("vesper/macos");
    assert!(
        out.starts_with(&format!("{}\n", want_dir.display()))
            && out.contains("@main struct App {}"),
        "stdout = {out:?}"
    );
    assert_eq!(err, "hi\n");

    c.pull(ws.path(), &["vesper/macos/out.txt"])
        .await
        .expect("pull");
    assert_eq!(
        std::fs::read_to_string(repo.join("macos/out.txt")).expect("pulled"),
        "built\n"
    );
    f.g.close().await;
}

#[tokio::test]
async fn sync_keeps_other_checkouts() {
    let f = fixture(local_guest()).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let ws = tempfile::tempdir().expect("tempdir");
    write_tree(ws.path(), &[("a/a.txt", "a"), ("b/b.txt", "b")]);
    for repo in ["a", "b"] {
        c.sync(ws.path(), repo, &list_files(ws.path(), repo))
            .await
            .expect("sync");
    }
    assert!(
        f.read_guest("a/a.txt").is_some(),
        "syncing checkout b deleted checkout a's files"
    );
    f.g.close().await;
}

#[tokio::test]
async fn rejects_paths_outside_the_workspace() {
    let f = fixture(local_guest()).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    for (p, body) in [
        (MAC_PATH_PLAN, r#"{"files":[{"p":"../etc/passwd"}]}"#),
        (MAC_PATH_EXEC, r#"{"argv":["true"],"dir":"../.."}"#),
        (MAC_PATH_PULL, r#"{"paths":["/etc"]}"#),
    ] {
        let res = c.post(p, body).await;
        assert_eq!(res.status(), 400, "{p}");
    }
    assert_eq!(f.g.running_vms(), 0, "a rejected request booted a VM");
    f.g.close().await;
}

#[tokio::test]
async fn slots_wait_then_evict_idle() {
    let f = fixture_with(local_guest(), |c| c.idle_ttl = Duration::from_secs(3600)).await;
    let g = &f.g;
    let ctx = CancellationToken::new();

    // Two runs each hold their VM, filling both of Apple's slots.
    let v1 = g.acquire(&ctx, "run-1", &|_| {}).await.expect("run-1");
    let v2 = g.acquire(&ctx, "run-2", &|_| {}).await.expect("run-2");

    let (tx, mut statuses) = mpsc::unbounded_channel::<MacStatus>();
    let got = {
        let (g, ctx) = (g.clone(), ctx.clone());
        tokio::spawn(async move {
            g.acquire(&ctx, "run-3", &move |s| {
                let _ = tx.send(s);
            })
            .await
            .map(drop)
        })
    };
    let first = tokio::time::timeout(Duration::from_secs(5), statuses.recv())
        .await
        .expect("third run didn't say it's waiting")
        .expect("status");
    assert_eq!(
        first.status, "waiting",
        "third run's first status = {first:?}"
    );
    assert_eq!(g.running_vms(), 2, "running while full");

    // run-1 finishes its call; its idle VM gives run-3 the slot.
    drop(v1);
    tokio::time::timeout(Duration::from_secs(5), got)
        .await
        .expect("third run never got a slot")
        .expect("join")
        .expect("acquire");
    assert_eq!(g.running_vms(), 2, "running (run-1 evicted)");
    {
        let st = g.state();
        assert!(!st.vms.contains_key("run-1"), "run-1 still present");
        assert!(st.vms.contains_key("run-3"), "run-3 missing");
    }
    drop(v2);
    g.close().await;
}

#[tokio::test]
async fn replaces_a_vm_that_stopped_answering() {
    let f = fixture_with(local_guest(), |c| c.idle_ttl = Duration::from_secs(3600)).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    c.start().await.expect("start");
    // The guest goes away between calls without the host hearing of it.
    f.drv.vms()[0].stop().await.expect("stop");

    c.start().await.expect("call after the guest died");
    assert_eq!(f.drv.configs().len(), 2, "boots (the dead VM replaced)");
    assert_eq!(f.g.running_vms(), 1);
    f.g.close().await;
}

#[tokio::test]
async fn keeps_a_dead_vm_another_call_is_using() {
    let f = fixture_with(local_guest(), |c| c.idle_ttl = Duration::from_secs(3600)).await;
    let ctx = CancellationToken::new();
    let held = f.g.acquire(&ctx, "run-1", &|_| {}).await.expect("acquire");
    f.drv.vms()[0].stop().await.expect("stop");

    let err =
        f.g.acquire(&ctx, "run-1", &|_| {})
            .await
            .err()
            .expect("an error");
    assert!(
        err.to_string().contains("stopped answering"),
        "acquire while another call holds the dead VM: {err}"
    );
    {
        let st = f.g.state();
        let e = st.vms.get("run-1").expect("still registered");
        assert_eq!(e.active, 1, "active after the failed acquire");
        assert!(Arc::ptr_eq(&e.vm, &held.v), "registered VM changed");
    }
    drop(held);
    assert_eq!(f.drv.configs().len(), 1, "boots");
    f.g.close().await;
}

#[tokio::test]
async fn stops_when_idle() {
    let f = fixture_with(local_guest(), |c| c.idle_ttl = Duration::from_millis(50)).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    c.start().await.expect("start");
    wait_for("idle macOS VM to stop", || f.g.running_vms() == 0).await;
    // The next call boots it again, on the same disk.
    c.start().await.expect("start again");
    let cfgs = f.drv.configs();
    assert!(
        cfgs.len() == 2 && cfgs[0].drives[0].path == cfgs[1].drives[0].path,
        "reboot configs = {}, want 2 on the same disk",
        cfgs.len()
    );
    f.g.close().await;
}

#[tokio::test]
async fn micro_vm_turns_get_mac_handler_without_booting() {
    let seen: Arc<Mutex<BTreeMap<String, String>>> = Arc::default();
    let drv = Arc::new({
        let seen = seen.clone();
        scripted_driver(move |op, payload| {
            if op == OP_EXEC_START
                && let Ok(req) = serde_json::from_str::<ExecReq>(payload)
            {
                *seen.lock().expect("seen") = req.env;
            }
            GuestReply::ok()
        })
    });
    let mac = fixture(local_guest()).await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(MicroVmConfig {
        macos: Some(Arc::new(crate::engine::mac_backend::MacVmBackend(
            mac.g.clone(),
        ))),
        ..test_cfg(drv, tmp.path())
    });

    let ctx = CancellationToken::new();
    let p = b
        .start_process(
            &ctx,
            "run-1",
            ExecSpec {
                argv: vec!["true".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    drain(&*p);
    assert_eq!(p.wait().await.expect("wait"), 0);
    assert_eq!(
        seen.lock()
            .expect("seen")
            .get(MACOS_ENV)
            .map(String::as_str),
        Some("1"),
        "turn env {MACOS_ENV}"
    );
    assert_eq!(
        mac.drv.configs().len(),
        0,
        "a turn without `mac` booted macOS VMs"
    );
    b.remove_workspace(&ctx, "run-1").await.expect("remove");
    mac.g.close().await;
}

// ---- boot failures ----

/// A driver whose VMs' `stop` blocks until released, like a
/// Virtualization.framework stop that never completes.
struct StuckStopDriver {
    inner: MemDriver,
    release: watch::Sender<bool>,
}

struct StuckStopVm {
    inner: Arc<dyn Vm>,
    release: watch::Receiver<bool>,
}

impl Driver for StuckStopDriver {
    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        Box::pin(async move {
            let inner = self.inner.start(cfg).await?;
            Ok(Arc::new(StuckStopVm {
                inner,
                release: self.release.subscribe(),
            }) as Arc<dyn Vm>)
        })
    }
}

impl Vm for StuckStopVm {
    fn client(&self) -> crate::microvm::driver::GuestClient {
        self.inner.client()
    }

    fn dial_vsock(&self, port: u32) -> BoxFuture<'_, io::Result<Box<dyn ByteStream>>> {
        self.inner.dial_vsock(port)
    }

    fn set_memory_target(&self, bytes: u64) -> BoxFuture<'_, io::Result<()>> {
        self.inner.set_memory_target(bytes)
    }

    fn console_output(&self) -> BoxFuture<'_, String> {
        self.inner.console_output()
    }

    fn stop(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async move {
            let mut rx = self.release.clone();
            let _ = rx.wait_for(|released| *released).await;
            self.inner.stop().await
        })
    }
}

#[tokio::test]
async fn boot_gives_up_when_the_guest_never_answers() {
    let never: ExecHook = Arc::new(|conn| {
        Box::pin(async move {
            let _conn = conn;
            std::future::pending::<()>().await;
        })
    });
    let f = fixture_with(exec_guest(never), |c| {
        c.prepare_timeout = Duration::from_millis(100);
    })
    .await;
    let err = acquire_within(&f.g, "run-1", Duration::from_secs(5))
        .await
        .expect_err("an error");
    assert!(
        err.to_string().contains("prepare workspace"),
        "acquire = {err}, want a prepare workspace error"
    );
    assert_eq!(f.g.running_vms(), 0, "running after the failed boot");
    f.g.close().await;
}

#[tokio::test]
async fn failed_boot_doesnt_wait_on_a_stuck_stop() {
    let (release, _) = watch::channel(false);
    let drv = Arc::new(StuckStopDriver {
        inner: MemDriver::with_handler(exec_guest(drop_exec())),
        release: release.clone(),
    });
    let f = fixture_over(Arc::new(MemDriver::default()), drv, |c| {
        c.stop_timeout = Duration::from_millis(100);
    })
    .await;
    // Both calls fail fast; the second doesn't hang behind the first's stop.
    for i in 1..=2 {
        assert!(
            acquire_within(&f.g, "run-1", Duration::from_secs(5))
                .await
                .is_err(),
            "call {i}: acquire succeeded against a guest that drops exec"
        );
    }
    release.send_replace(true);
}

#[tokio::test]
async fn failed_boot_carries_the_agent_log() {
    let f = fixture(log_guest(
        "boot\npanic: exec went wrong\n",
        Some(drop_exec()),
    ))
    .await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let err = c
        .start()
        .await
        .expect_err("start against a guest that drops exec");
    for want in [
        "prepare workspace".to_string(),
        format!("end of {MAC_AGENT_LOG_PATH}"),
        "panic: exec went wrong".to_string(),
    ] {
        assert!(err.contains(&want), "start error lacks {want:?}:\n{err}");
    }
    f.g.close().await;
}

#[tokio::test]
async fn agent_log_returns_its_tail() {
    let head = "old line\n".repeat(20000); // well past the tail limit
    let f = fixture(log_guest(&format!("{head}newest line\n"), None)).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let out = c.agent_log().await.expect("agent log");
    let i = out
        .rfind("--- no kernel panic reports")
        .unwrap_or_else(|| panic!("output lacks the panic report section"));
    let log = &out[..i];
    assert!(
        log.ends_with("newest line\n"),
        "log doesn't end with the newest line"
    );
    assert_eq!(log.len() as i64, MAC_AGENT_LOG_TAIL, "log bytes");
    f.g.close().await;
}

#[tokio::test]
async fn agent_log_shows_the_newest_panic_report() {
    let base: i64 = 1_795_190_400_000_000_000; // 2026-11-20T16:00:00Z
    let hour = 3_600_000_000_000;
    let reports = "/Library/Logs/DiagnosticReports/";
    let at = |data: &str, mtime_ns| GuestFile {
        data: data.to_string(),
        mtime_ns,
    };
    let handler = files_guest(
        HashMap::from([
            (MAC_AGENT_LOG_PATH.to_string(), file("ready\n")),
            (
                format!("{reports}panic-full-old.panic"),
                at("panic(cpu 1): an older panic", base),
            ),
            (
                format!("{reports}panic-full-new.panic"),
                at("panic(cpu 0): watchdog timeout", base + hour),
            ),
            (
                format!("{reports}Finder-2026-11-20.crash"),
                at("not a panic", base + 2 * hour),
            ),
            (
                "/private/var/db/PanicReporter/x.txt".to_string(),
                at("not a panic either", base + 3 * hour),
            ),
        ]),
        None,
    );
    let f = fixture(handler).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let out = c.agent_log().await.expect("agent log");
    for want in [
        "ready".to_string(),
        format!(
            "newest of 2 kernel panic reports: {reports}panic-full-new.panic (2026-11-20T17:00:00Z)"
        ),
        "panic(cpu 0): watchdog timeout".to_string(),
    ] {
        assert!(
            out.contains(&want),
            "agent log output lacks {want:?}:\n{out}"
        );
    }
    for unwanted in ["an older panic", "not a panic"] {
        assert!(
            !out.contains(unwanted),
            "agent log output has {unwanted:?}:\n{out}"
        );
    }
    f.g.close().await;
}

#[tokio::test]
async fn failed_boot_falls_back_to_the_log_read_at_boot() {
    // The agent serves its log until the first exec, which takes it down for
    // good, so the log can't be read after the failure.
    let dead = Arc::new(AtomicBool::new(false));
    let serve = files_guest(
        HashMap::from([
            (
                MAC_AGENT_LOG_PATH.to_string(),
                file("earlier boot\npanic: crashed on exec\n"),
            ),
            (
                "/Library/Logs/DiagnosticReports/panic-full-boot1.panic".to_string(),
                file("panic(cpu 2): from the earlier boot"),
            ),
        ]),
        Some({
            let dead = dead.clone();
            Arc::new(move |conn| {
                dead.store(true, Ordering::SeqCst);
                Box::pin(async move { drop(conn) })
            })
        }),
    );
    let handler: VSockHandler = {
        let dead = dead.clone();
        Arc::new(move |conn| {
            if dead.load(Ordering::SeqCst) {
                drop(conn);
            } else {
                serve(conn);
            }
        })
    };
    let f = fixture(handler).await;
    let c = MacHttp::new(&f.g, "run-1").await;
    let err = c
        .start()
        .await
        .expect_err("start against a guest that dies on exec");
    for want in [
        "prepare workspace",
        "stopped answering",
        "as of this boot",
        "panic: crashed on exec",
        "panic(cpu 2): from the earlier boot",
    ] {
        assert!(err.contains(want), "start error lacks {want:?}:\n{err}");
    }
    f.g.close().await;
}
