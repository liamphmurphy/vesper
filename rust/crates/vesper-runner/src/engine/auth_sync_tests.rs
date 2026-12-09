use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{
    ExecExit, ExecReq, FRAME_EXEC_EXIT, FRAME_FILE_CHUNK, FRAME_FILE_EOF, FRAME_RESP, FRAME_STDOUT,
    Frame, OP_EXEC_START, OP_READ_FILE, OP_UNLINK_PATHS, OP_WRITE_FILES, ReadFileReq, Request,
    Response, SyncWriter, UnlinkPathsReq, WriteFilesReq, read_frame, write_json_frame,
};
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE};

use super::*;
use crate::chatmodels::encode_antigravity_auth_bundle;
use crate::engine::backend::{
    ANTIGRAVITY_AUTH_ENV, ANTIGRAVITY_AUTH_SCOPE_ENV, CLAUDE_AUTH_ENV, CLAUDE_AUTH_SCOPE_ENV,
    ExecSpec, Process,
};
use crate::engine::microvm_backend::{MicroVm, MicroVmConfig};
use crate::microvm::{Driver, MemDriver, Vm, VmConfig};

/// Per-VM isolated in-memory filesystem + exec recorder for multi-VM tests.
#[derive(Default)]
struct VmBox {
    files: StdMutex<HashMap<String, Vec<u8>>>,
    exec_reqs: StdMutex<Vec<ExecReq>>,
    write_calls: StdMutex<Vec<Vec<String>>>,
    unlinked: StdMutex<Vec<String>>,
    /// Optional gate holding `exec_start` open until notified.
    next_release: StdMutex<Option<Arc<Notify>>>,
    /// Optional stdout bytes sent by `exec_start` (used by utility CLI tests).
    next_stdout: StdMutex<Vec<u8>>,
    /// Optional file mutations applied right before an exec exits (simulates
    /// the CLI rotating its own token on disk during a run/utility call).
    on_exec_write: StdMutex<HashMap<String, Vec<u8>>>,
}

impl VmBox {
    fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
    }

    fn set_file(&self, path: &str, data: Vec<u8>) {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path.to_string(), data);
    }

    fn set_release(&self, n: Option<Arc<Notify>>) {
        *self.next_release.lock().unwrap_or_else(|e| e.into_inner()) = n;
    }

    fn exec_reqs(&self) -> Vec<ExecReq> {
        self.exec_reqs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn unlinked(&self) -> Vec<String> {
        self.unlinked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Multi-VM test driver that gives each booted VM its own [`VmBox`].
#[derive(Default)]
struct MultiVmDriver {
    boxes: StdMutex<Vec<Arc<VmBox>>>,
    /// Pre-configured boxes popped in boot order; falls back to fresh boxes.
    queued: StdMutex<std::collections::VecDeque<Arc<VmBox>>>,
}

impl MultiVmDriver {
    fn queue(&self, vb: Arc<VmBox>) {
        self.queued
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(vb);
    }

    fn boxes(&self) -> Vec<Arc<VmBox>> {
        self.boxes.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Driver for MultiVmDriver {
    fn start(&self, cfg: VmConfig) -> BoxFuture<'_, io::Result<Arc<dyn Vm>>> {
        let vb = self
            .queued
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .unwrap_or_default();
        self.boxes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&vb));
        let drv = MemDriver::with_handler(Arc::new(move |conn| {
            let vb = Arc::clone(&vb);
            tokio::spawn(async move { serve_vm_box(vb, conn).await });
        }));
        let vm = drv.start_mem(cfg);
        Box::pin(async move { Ok(vm as Arc<dyn Vm>) })
    }

    fn is_memory(&self) -> bool {
        true
    }
}

async fn serve_vm_box(vb: Arc<VmBox>, conn: Box<dyn crate::microvm::ByteStream>) {
    let (mut rd, wr) = tokio::io::split(conn);
    let Ok(fr) = read_frame(&mut rd).await else {
        return;
    };
    let Ok(req) = serde_json::from_slice::<Request>(&fr.data) else {
        return;
    };
    let id = fr.id;
    let sw = SyncWriter::new(wr);
    let payload = req
        .v
        .as_ref()
        .map(|v| v.get().to_string())
        .unwrap_or_default();

    let send_resp = |err: String| {
        let sw = &sw;
        async move {
            let _ = write_json_frame(sw, FRAME_RESP, id, &Response { id, err, v: None }).await;
        }
    };

    match req.op.as_str() {
        OP_READ_FILE => {
            let Ok(rf) = serde_json::from_str::<ReadFileReq>(&payload) else {
                return;
            };
            let Some(data) = vb.file(&rf.path) else {
                send_resp(format!("open {}: no such file", rf.path)).await;
                return;
            };
            send_resp(String::new()).await;
            let _ = sw
                .write_frame(&Frame::new(FRAME_FILE_CHUNK, id, bytes::Bytes::from(data)))
                .await;
            let _ = sw
                .write_frame(&Frame::new(FRAME_FILE_EOF, id, bytes::Bytes::new()))
                .await;
        }
        OP_WRITE_FILES => {
            let Ok(w) = serde_json::from_str::<WriteFilesReq>(&payload) else {
                return;
            };
            let mut names = Vec::new();
            {
                let mut files = vb.files.lock().unwrap_or_else(|e| e.into_inner());
                for fw in w.files {
                    names.push(fw.path.clone());
                    files.insert(fw.path, fw.data);
                }
            }
            vb.write_calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(names);
            send_resp(String::new()).await;
        }
        OP_UNLINK_PATHS => {
            let Ok(u) = serde_json::from_str::<UnlinkPathsReq>(&payload) else {
                return;
            };
            {
                let mut files = vb.files.lock().unwrap_or_else(|e| e.into_inner());
                for p in &u.paths {
                    files.remove(p);
                }
            }
            vb.unlinked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(u.paths);
            send_resp(String::new()).await;
        }
        OP_EXEC_START => {
            let Ok(er) = serde_json::from_str::<ExecReq>(&payload) else {
                return;
            };
            {
                let mut files = vb.files.lock().unwrap_or_else(|e| e.into_inner());
                for fw in &er.files {
                    files.insert(fw.path.clone(), fw.data.clone());
                }
            }
            vb.exec_reqs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(er);
            send_resp(String::new()).await;

            // Simulate CLI mutating credential files during execution if armed.
            {
                let mutations = vb
                    .on_exec_write
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if !mutations.is_empty() {
                    let mut files = vb.files.lock().unwrap_or_else(|e| e.into_inner());
                    for (k, v) in mutations {
                        files.insert(k, v);
                    }
                }
            }
            let stdout = vb
                .next_stdout
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if !stdout.is_empty() {
                let _ = sw
                    .write_frame(&Frame::new(FRAME_STDOUT, id, bytes::Bytes::from(stdout)))
                    .await;
            }
            let rel = vb
                .next_release
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(n) = rel {
                n.notified().await;
            }
            let _ = write_json_frame(&sw, FRAME_EXEC_EXIT, id, &ExecExit::default()).await;
            let mut sink = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut rd, &mut sink).await;
        }
        _ => send_resp(String::new()).await,
    }
}

fn drain(p: &dyn Process) {
    for r in [p.take_stdout(), p.take_stderr()].into_iter().flatten() {
        let mut r = r;
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
        });
    }
}

fn claude_json(access: &str, refresh: &str, expires_at_ms: i64) -> String {
    json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": expires_at_ms,
            "scopes": ["user:profile", "user:inference"],
            "subscriptionType": "max",
            "accountUuid": "acct-1",
            "emailAddress": "owner@example.com"
        },
        "customField": "keep-me"
    })
    .to_string()
}

fn agy_bundle(access: &str, refresh: &str, expiry_ms: i64, bin: &[u8]) -> String {
    let files = BTreeMap::from([
        (
            ".gemini/antigravity-cli/installation_id".to_string(),
            b"inst-1".to_vec(),
        ),
        (
            ".gemini/oauth_creds.json".to_string(),
            json!({
                "access_token": access,
                "refresh_token": refresh,
                "email": "owner@example.com",
                "expiry_date": expiry_ms,
            })
            .to_string()
            .into_bytes(),
        ),
        (
            ".gemini/antigravity-cli/oauth_creds.bin".to_string(),
            bin.to_vec(),
        ),
    ]);
    encode_antigravity_auth_bundle(&files).expect("encode agy bundle")
}

fn base_cfg(drv: Arc<MultiVmDriver>, dir: &std::path::Path) -> MicroVmConfig {
    MicroVmConfig {
        driver: Some(drv),
        state_dir: dir.to_path_buf(),
        kernel_path: "/k".into(),
        rootfs_path: "/r".into(),
        memory_mb: 512,
        test_workspace_bytes: 2 << 20,
        test_home_bytes: 2 << 20,
        test_docker_bytes: 2 << 20,
        ..MicroVmConfig::default()
    }
}

async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn subagent_does_not_overwrite_held_credentials_in_same_vm() {
    let drv = Arc::new(MultiVmDriver::default());
    let vb = Arc::new(VmBox::default());
    let parent_rel = Arc::new(Notify::new());
    vb.set_release(Some(Arc::clone(&parent_rel)));
    drv.queue(Arc::clone(&vb));

    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(base_cfg(Arc::clone(&drv), tmp.path()));
    let ctx = CancellationToken::new();

    let exp0 = (Utc::now() + ChronoDuration::hours(1)).timestamp_millis();
    let exp1 = (Utc::now() + ChronoDuration::hours(2)).timestamp_millis();
    let l0 = claude_json("sk-ant-oat01-v0", "sk-ant-ort01-r0", exp0);
    let l1 = claude_json("sk-ant-oat01-v1", "sk-ant-ort01-r1", exp1);
    let agy0 = agy_bundle("ya29.v0", "1//r0", exp0, &[0xff, 0x00, 0xaa, 0xbb]);
    let agy1_bin = vec![0xff, 0x00, 0xcc, 0xdd];

    let mut env = HashMap::new();
    env.insert(CLAUDE_AUTH_ENV.to_string(), l0.clone());
    env.insert(CLAUDE_AUTH_SCOPE_ENV.to_string(), "ws-1".to_string());
    env.insert(ANTIGRAVITY_AUTH_ENV.to_string(), agy0.clone());
    env.insert(ANTIGRAVITY_AUTH_SCOPE_ENV.to_string(), "ws-1".to_string());

    // Start parent turn in run-1.
    let parent = b
        .start_process(
            &ctx,
            "run-1",
            ExecSpec {
                name: "parent".into(),
                argv: vec!["claude".into()],
                env: env.clone(),
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start parent");
    drain(&*parent);

    // Parent wrote Claude + BOTH UTF-8 and binary (`files_b64`) Antigravity files.
    let claude_path = path_join(HOME_PATH, CLAUDE_AUTH_PATH);
    let agy_bin_path = path_join(HOME_PATH, ".gemini/antigravity-cli/oauth_creds.bin");
    assert_eq!(vb.file(&claude_path).as_deref(), Some(l0.as_bytes()));
    assert_eq!(
        vb.file(&agy_bin_path).as_deref(),
        Some(&[0xff, 0x00, 0xaa, 0xbb][..])
    );

    // Simulate parent CLI refreshing credentials on disk mid-turn.
    vb.set_file(&claude_path, l1.as_bytes().to_vec());
    vb.set_file(&agy_bin_path, agy1_bin.clone());

    // Start subagent inside the SAME run-1 with stale turn-start env.
    let sub_rel = Arc::new(Notify::new());
    vb.set_release(Some(Arc::clone(&sub_rel)));
    let sub = b
        .start_process(
            &ctx,
            "run-1",
            ExecSpec {
                name: "subagent".into(),
                argv: vec!["claude".into()],
                env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start subagent");
    drain(&*sub);

    // Subagent's ExecReq must NOT overwrite any already-held credential path.
    let reqs = vb.exec_reqs();
    assert_eq!(reqs.len(), 2);
    let sub_paths: Vec<&str> = reqs[1].files.iter().map(|f| f.path.as_str()).collect();
    assert!(
        !sub_paths.contains(&claude_path.as_str()),
        "subagent overwrote held Claude credentials: {sub_paths:?}"
    );
    assert!(
        !sub_paths.contains(&agy_bin_path.as_str()),
        "subagent overwrote held AGY binary credentials: {sub_paths:?}"
    );
    assert_eq!(
        vb.file(&claude_path).as_deref(),
        Some(l1.as_bytes()),
        "refreshed Claude credentials on disk must survive subagent start"
    );
    assert_eq!(
        vb.file(&agy_bin_path).as_deref(),
        Some(agy1_bin.as_slice()),
        "refreshed AGY credentials on disk must survive subagent start"
    );

    // Parent exits first; subagent's hold must prevent sweeping the credentials.
    parent_rel.notify_waiters();
    assert_eq!(parent.wait().await.expect("parent wait"), 0);
    assert!(
        vb.file(&claude_path).is_some(),
        "credentials swept while subagent still holds them"
    );

    // Subagent exits; now credentials are swept.
    sub_rel.notify_waiters();
    assert_eq!(sub.wait().await.expect("sub wait"), 0);
    assert!(vb.unlinked().contains(&claude_path));

    b.close().await.expect("close");
}

#[tokio::test]
async fn antigravity_b64_injected_and_saved_before_sweep_in_run_and_utility_vm() {
    let saved_run = Arc::new(StdMutex::new(Vec::<(String, String)>::new()));
    let saved_run2 = Arc::clone(&saved_run);

    let drv = Arc::new(MultiVmDriver::default());
    let run_vb = Arc::new(VmBox::default());
    let exp0 = (Utc::now() + ChronoDuration::hours(1)).timestamp_millis();
    let exp1 = (Utc::now() + ChronoDuration::hours(2)).timestamp_millis();
    let agy0 = agy_bundle("ya29.v0", "1//r0", exp0, &[0xfe, 0x00, 0x01]);
    let agy1_bin = vec![0xfe, 0x00, 0x99];
    let agy1_json = json!({
        "access_token": "ya29.v1",
        "refresh_token": "1//r1",
        "email": "owner@example.com",
        "expiry_date": exp1,
    })
    .to_string()
    .into_bytes();

    {
        let mut muts = run_vb
            .on_exec_write
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        muts.insert(
            path_join(HOME_PATH, ".gemini/oauth_creds.json"),
            agy1_json.clone(),
        );
        muts.insert(
            path_join(HOME_PATH, ".gemini/antigravity-cli/oauth_creds.bin"),
            agy1_bin.clone(),
        );
    }
    drv.queue(Arc::clone(&run_vb));

    // Utility VM box (list_models for Antigravity).
    let util_vb = Arc::new(VmBox::default());
    let exp2 = (Utc::now() + ChronoDuration::hours(3)).timestamp_millis();
    let agy2_bin = vec![0xfe, 0x00, 0xaa];
    let agy2_json = json!({
        "access_token": "ya29.v2",
        "refresh_token": "1//r2",
        "email": "owner@example.com",
        "expiry_date": exp2,
    })
    .to_string()
    .into_bytes();
    {
        *util_vb
            .next_stdout
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = b"gemini-4-carbon Gemini 4 Carbon\n".to_vec();
        let mut muts = util_vb
            .on_exec_write
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        muts.insert(path_join(HOME_PATH, ".gemini/oauth_creds.json"), agy2_json);
        muts.insert(
            path_join(HOME_PATH, ".gemini/antigravity-cli/oauth_creds.bin"),
            agy2_bin.clone(),
        );
    }
    drv.queue(Arc::clone(&util_vb));

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = base_cfg(Arc::clone(&drv), tmp.path());
    cfg.save_antigravity_auth = Some(Arc::new(move |scope, auth| {
        let saved_run2 = Arc::clone(&saved_run2);
        Box::pin(async move {
            saved_run2
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((scope, auth));
            Ok(())
        })
    }));
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    let mut env = HashMap::new();
    env.insert(ANTIGRAVITY_AUTH_ENV.to_string(), agy0.clone());
    env.insert(ANTIGRAVITY_AUTH_SCOPE_ENV.to_string(), "ws-agy".to_string());
    let p = b
        .start_process(
            &ctx,
            "run-agy",
            ExecSpec {
                argv: vec!["agy".into()],
                env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start agy");
    drain(&*p);
    assert_eq!(p.wait().await.expect("wait"), 0);

    // Run VM saved refreshed Antigravity bundle BEFORE sweep unlinked it.
    let saved = saved_run.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(saved.len(), 1, "expected 1 AGY save from run VM");
    assert_eq!(saved[0].0, "ws-agy");
    let decoded = parse_antigravity_auth(&saved[0].1)
        .and_then(|a| a.decode_files())
        .expect("decode saved agy1");
    assert_eq!(decoded[".gemini/antigravity-cli/oauth_creds.bin"], agy1_bin);

    // Utility VM starts even if caller still passes stale `agy0`: coordinator
    // supplies `agy1` (including binary `files_b64`) and reads back `agy2`!
    let models = b
        .list_models(&ctx, HARNESS_ANTIGRAVITY, &agy0, "ws-agy")
        .await
        .expect("list_models");
    assert_eq!(models.len(), 1);
    let util_reqs = util_vb.exec_reqs();
    let bin_write = util_reqs[0]
        .files
        .iter()
        .find(|f| f.path.ends_with("oauth_creds.bin"))
        .expect("utility VM must receive files_b64 entry");
    assert_eq!(
        bin_write.data, agy1_bin,
        "utility VM should get coordinator's latest rotated AGY binary token"
    );

    let saved = saved_run.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(saved.len(), 2, "expected AGY save from utility VM too");
    let decoded2 = parse_antigravity_auth(&saved[1].1)
        .and_then(|a| a.decode_files())
        .expect("decode saved agy2");
    assert_eq!(
        decoded2[".gemini/antigravity-cli/oauth_creds.bin"],
        agy2_bin
    );

    b.close().await.expect("close");
}

#[tokio::test]
async fn concurrent_vms_single_flight_host_refresh() {
    let drv = Arc::new(MultiVmDriver::default());
    let tmp = tempfile::tempdir().expect("tempdir");

    let exp_soon = (Utc::now() + ChronoDuration::seconds(30)).timestamp_millis();
    let exp_fresh = (Utc::now() + ChronoDuration::hours(2)).timestamp_millis();
    let l0 = claude_json("sk-ant-oat01-expiring", "sk-ant-ort01-r0", exp_soon);
    let l1 = claude_json("sk-ant-oat01-fresh", "sk-ant-ort01-r1", exp_fresh);

    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls2 = Arc::clone(&refresh_calls);
    let l1_for_refresh = l1.clone();
    let saved = Arc::new(StdMutex::new(Vec::<String>::new()));
    let saved2 = Arc::clone(&saved);

    let mut cfg = base_cfg(Arc::clone(&drv), tmp.path());
    cfg.auth_refresh_early = Duration::from_secs(5 * 60);
    cfg.refresh_claude_auth = Some(Arc::new(move |_cur| {
        let refresh_calls2 = Arc::clone(&refresh_calls2);
        let l1_for_refresh = l1_for_refresh.clone();
        Box::pin(async move {
            refresh_calls2.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            Ok(l1_for_refresh)
        })
    }));
    cfg.save_claude_auth = Some(Arc::new(move |_scope, auth| {
        let saved2 = Arc::clone(&saved2);
        Box::pin(async move {
            saved2.lock().unwrap_or_else(|e| e.into_inner()).push(auth);
            Ok(())
        })
    }));

    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    let make_spec = |name: &str| {
        let mut env = HashMap::new();
        env.insert(CLAUDE_AUTH_ENV.to_string(), l0.clone());
        env.insert(CLAUDE_AUTH_SCOPE_ENV.to_string(), "ws-sf".to_string());
        ExecSpec {
            name: name.into(),
            argv: vec!["claude".into()],
            env,
            ..ExecSpec::default()
        }
    };

    // Launch two VMs concurrently with the same expiring token.
    let (p1, p2) = tokio::join!(
        b.start_process(&ctx, "run-a", make_spec("a")),
        b.start_process(&ctx, "run-b", make_spec("b")),
    );
    let (p1, p2) = (p1.expect("p1"), p2.expect("p2"));
    drain(&*p1);
    drain(&*p2);
    assert_eq!(p1.wait().await.expect("w1"), 0);
    assert_eq!(p2.wait().await.expect("w2"), 0);

    // Single-flight: only ONE refresh call happened across both VMs!
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
    assert_eq!(saved.lock().unwrap_or_else(|e| e.into_inner()).len(), 1);

    // Both VMs received the freshly rotated `l1` on start (never `l0`).
    let boxes = drv.boxes();
    assert_eq!(boxes.len(), 2);
    for vb in boxes {
        let reqs = vb.exec_reqs();
        let fw = reqs[0]
            .files
            .iter()
            .find(|f| f.path == path_join(HOME_PATH, CLAUDE_AUTH_PATH))
            .expect("claude cred write");
        assert_eq!(String::from_utf8_lossy(&fw.data), l1);
    }

    b.close().await.expect("close");
}

#[tokio::test]
async fn long_run_live_mid_turn_sync_persists_and_pushes_to_peer_and_utility_vm() {
    let drv = Arc::new(MultiVmDriver::default());
    let long_vb = Arc::new(VmBox::default());
    let peer_vb = Arc::new(VmBox::default());
    let util_vb = Arc::new(VmBox::default());

    let long_rel = Arc::new(Notify::new());
    let peer_rel = Arc::new(Notify::new());
    long_vb.set_release(Some(Arc::clone(&long_rel)));
    peer_vb.set_release(Some(Arc::clone(&peer_rel)));
    drv.queue(Arc::clone(&long_vb));
    drv.queue(Arc::clone(&peer_vb));
    drv.queue(Arc::clone(&util_vb));

    let exp0 = (Utc::now() + ChronoDuration::hours(1)).timestamp_millis();
    let exp1 = (Utc::now() + ChronoDuration::hours(2)).timestamp_millis();
    let exp2 = (Utc::now() + ChronoDuration::hours(3)).timestamp_millis();
    let l0 = claude_json("sk-ant-oat01-v0", "sk-ant-ort01-r0", exp0);
    let l1 = claude_json("sk-ant-oat01-v1", "sk-ant-ort01-r1", exp1);
    let l2 = claude_json("sk-ant-oat01-v2", "sk-ant-ort01-r2", exp2);

    // Utility VM will rotate l1 -> l2 and print models JSON for Claude? No, let's
    // test utility VM rotation with `list_models` for Claude (which may fail
    // converse on empty stdout, and STILL reads back refreshed credentials!).
    let claude_path = path_join(HOME_PATH, CLAUDE_AUTH_PATH);
    {
        util_vb
            .on_exec_write
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(claude_path.clone(), l2.as_bytes().to_vec());
    }

    let saved = Arc::new(StdMutex::new(Vec::<String>::new()));
    let saved2 = Arc::clone(&saved);

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = base_cfg(Arc::clone(&drv), tmp.path());
    cfg.auth_sync_interval = Duration::from_millis(20);
    cfg.save_claude_auth = Some(Arc::new(move |_scope, auth| {
        let saved2 = Arc::clone(&saved2);
        Box::pin(async move {
            saved2.lock().unwrap_or_else(|e| e.into_inner()).push(auth);
            Ok(())
        })
    }));
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    let mut env = HashMap::new();
    env.insert(CLAUDE_AUTH_ENV.to_string(), l0.clone());
    env.insert(CLAUDE_AUTH_SCOPE_ENV.to_string(), "ws-live".to_string());

    let p_long = b
        .start_process(
            &ctx,
            "run-long",
            ExecSpec {
                argv: vec!["claude".into()],
                env: env.clone(),
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start long");
    drain(&*p_long);

    let p_peer = b
        .start_process(
            &ctx,
            "run-peer",
            ExecSpec {
                argv: vec!["claude".into()],
                env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start peer");
    drain(&*p_peer);

    // While BOTH VMs are still running, `run-long` rotates its token on disk!
    long_vb.set_file(&claude_path, l1.as_bytes().to_vec());

    // Without `run-long` exiting: live sync persists `l1` AND pushes `l1` into `run-peer`!
    wait_for("mid-turn save and push to peer VM", || {
        saved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&l1)
            && peer_vb.file(&claude_path).as_deref() == Some(l1.as_bytes())
    })
    .await;

    // Now a utility VM runs (even if caller passes stale `l0` from DB): it gets
    // `l1` from the coordinator, rotates `l1 -> l2`, persists `l2`, AND pushes
    // `l2` immediately into BOTH `run-long` and `run-peer`!
    let _ = b
        .list_models(&ctx, HARNESS_CLAUDE_CODE, &l0, "ws-live")
        .await;

    let util_reqs = util_vb.exec_reqs();
    let util_fw = util_reqs[0]
        .files
        .iter()
        .find(|f| f.path == claude_path)
        .expect("util cred write");
    assert_eq!(
        String::from_utf8_lossy(&util_fw.data),
        l1,
        "utility VM must receive live rotated l1, not stale l0"
    );
    assert_eq!(
        long_vb.file(&claude_path).as_deref(),
        Some(l2.as_bytes()),
        "utility VM refresh must be pushed to long-running VM"
    );
    assert_eq!(
        peer_vb.file(&claude_path).as_deref(),
        Some(l2.as_bytes()),
        "utility VM refresh must be pushed to peer VM"
    );
    assert!(
        saved
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&l2)
    );

    long_rel.notify_waiters();
    peer_rel.notify_waiters();
    assert_eq!(p_long.wait().await.expect("long wait"), 0);
    assert_eq!(p_peer.wait().await.expect("peer wait"), 0);
    b.close().await.expect("close");
}

#[tokio::test]
async fn proactive_host_refresh_mid_turn_pushes_to_running_vm() {
    let drv = Arc::new(MultiVmDriver::default());
    let vb = Arc::new(VmBox::default());
    let rel = Arc::new(Notify::new());
    vb.set_release(Some(Arc::clone(&rel)));
    drv.queue(Arc::clone(&vb));

    // Expires in 2 minutes; start with refresh_early = 30s? No, start with
    // expires_at 10s in the future and refresh_early = 5 min, OR start with
    // a refresher that flips to ready on the mid-turn tick: simpler — make
    // `auth_refresh_early = 3 min`, start with token expiring in 2 min? Wait:
    // if it expires within `refresh_early` at start, `prepare_auth` refreshes
    // immediately at start! To test MID-TURN proactive refresh, have the
    // initial token expire in 60ms with `auth_refresh_early = 1ms` and
    // `auth_sync_interval = 20ms`!
    let exp_soon = (Utc::now() + ChronoDuration::milliseconds(80)).timestamp_millis();
    let exp_fresh = (Utc::now() + ChronoDuration::hours(2)).timestamp_millis();
    let l0 = claude_json("sk-ant-oat01-v0", "sk-ant-ort01-r0", exp_soon);
    let l1 = claude_json("sk-ant-oat01-v1", "sk-ant-ort01-r1", exp_fresh);
    let l1_ret = l1.clone();

    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = base_cfg(Arc::clone(&drv), tmp.path());
    cfg.auth_sync_interval = Duration::from_millis(20);
    cfg.auth_refresh_early = Duration::from_millis(1);
    cfg.refresh_claude_auth = Some(Arc::new(move |_| {
        let l1_ret = l1_ret.clone();
        Box::pin(async move { Ok(l1_ret) })
    }));
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    let mut env = HashMap::new();
    env.insert(CLAUDE_AUTH_ENV.to_string(), l0.clone());
    env.insert(CLAUDE_AUTH_SCOPE_ENV.to_string(), "ws-pro".to_string());
    let p = b
        .start_process(
            &ctx,
            "run-pro",
            ExecSpec {
                argv: vec!["claude".into()],
                env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    drain(&*p);

    let claude_path = path_join(HOME_PATH, CLAUDE_AUTH_PATH);
    // Started with l0 (not yet within 1ms of expiry).
    assert_eq!(vb.file(&claude_path).as_deref(), Some(l0.as_bytes()));

    // Once 80ms elapses, the live sync loop triggers proactive host refresh
    // and pushes l1 straight into the running VM.
    wait_for("mid-turn proactive refresh push", || {
        vb.file(&claude_path).as_deref() == Some(l1.as_bytes())
    })
    .await;

    rel.notify_waiters();
    assert_eq!(p.wait().await.expect("wait"), 0);
    b.close().await.expect("close");
}

#[tokio::test]
async fn claude_and_codex_oauth_refreshers_http_roundtrip() {
    let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let seen2 = Arc::clone(&seen);

    let app = Router::new().route(
        "/oauth/token",
        post(move |Json(body): Json<Value>| {
            let seen2 = Arc::clone(&seen2);
            async move {
                seen2
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(body.clone());
                let rt = body["refresh_token"].as_str().unwrap_or_default();
                if rt.starts_with("sk-ant-ort") {
                    Json(json!({
                        "access_token": "sk-ant-oat01-rotated",
                        "refresh_token": "sk-ant-ort01-rotated",
                        "expires_in": 3600
                    }))
                } else {
                    let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(br#"{"alg":"RS256"}"#);
                    let exp = (Utc::now() + ChronoDuration::hours(2)).timestamp();
                    let pl = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(json!({ "sub": "u-1", "exp": exp }).to_string());
                    Json(json!({
                        "access_token": format!("{hdr}.{pl}.sig"),
                        "refresh_token": "codex-r-rotated",
                        "id_token": format!("{hdr}.{pl}.sig"),
                        "expires_in": 3600
                    }))
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let url = format!("http://{addr}/oauth/token");

    // Claude refresher round-trip.
    let exp_old = (Utc::now() + ChronoDuration::minutes(1)).timestamp_millis();
    let cur_claude = claude_json("sk-ant-oat01-old", "sk-ant-ort01-old", exp_old);
    let claude_fn = claude_oauth_refresher(&url, "claude-cid");
    let next_claude = claude_fn(cur_claude.clone()).await.expect("claude refresh");
    assert!(claude_auth_refreshed(&cur_claude, &next_claude));
    let v: Value = serde_json::from_str(&next_claude).expect("json");
    assert_eq!(v["customField"], "keep-me", "unknown fields preserved");
    assert_eq!(v["claudeAiOauth"]["accountUuid"], "acct-1");

    // Codex refresher round-trip.
    let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#);
    let old_exp = (Utc::now() - ChronoDuration::minutes(5)).timestamp();
    let old_pl = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(json!({ "sub": "u-1", "exp": old_exp }).to_string());
    let old_jwt = format!("{hdr}.{old_pl}.sig");
    let cur_codex = json!({
        "auth_mode": "chatgpt",
        "last_refresh": (Utc::now() - ChronoDuration::hours(1))
            .to_rfc3339_opts(SecondsFormat::Secs, true),
        "tokens": {
            "access_token": old_jwt,
            "refresh_token": "codex-r-old",
            "id_token": old_jwt,
            "account_id": "acct-codex"
        },
        "extra": 42
    })
    .to_string();
    let codex_fn = codex_oauth_refresher(&url, "codex-cid");
    let next_codex = codex_fn(cur_codex.clone()).await.expect("codex refresh");
    assert!(codex_auth_refreshed(&cur_codex, &next_codex));
    let vc: Value = serde_json::from_str(&next_codex).expect("json");
    assert_eq!(vc["extra"], 42, "unknown fields preserved");
    assert_eq!(vc["tokens"]["account_id"], "acct-codex");

    assert_eq!(seen.lock().unwrap_or_else(|e| e.into_inner()).len(), 2);
    server.abort();
}
