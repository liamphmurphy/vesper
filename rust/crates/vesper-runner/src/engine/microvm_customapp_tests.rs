use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::io::AsyncReadExt;
use vesper_guest_proto::{ExecExit, OP_EXEC_START, OP_READ_FILE, ReadFileReq};

use super::*;
use crate::engine::microvm_backend::MicroVmConfig;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::MemDriver;

/// Serves the minimal guest RPCs the Custom App lifecycle needs: exec echoes
/// its argv and keeps the files it was sent; reads serve those files.
fn fake_guest_agent() -> Arc<MemDriver> {
    let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
    Arc::new(scripted_driver(move |op, payload| {
        let mut files = files.lock().unwrap_or_else(|e| e.into_inner());
        let mut r = GuestReply::ok();
        match op {
            OP_EXEC_START => {
                let er: ExecReq = serde_json::from_str(payload).expect("exec req");
                for f in &er.files {
                    files.insert(f.path.clone(), f.data.clone());
                }
                r.stdout = format!("ok:{}", er.argv.join(" ")).into_bytes();
                r.exit = Some(ExecExit::default());
            }
            OP_READ_FILE => {
                let req: ReadFileReq = serde_json::from_str(payload).expect("read req");
                match files.get(&req.path) {
                    None => r.err = "not found".into(),
                    Some(data) => {
                        let mut data = data.clone();
                        if req.limit > 0 {
                            data.truncate(usize::try_from(req.limit).unwrap_or(usize::MAX));
                        }
                        r.stdout = data;
                    }
                }
            }
            _ => {}
        }
        r
    }))
}

fn new_test_custom_app_microvm(dir: &std::path::Path) -> (MicroVm, Arc<MemDriver>) {
    let drv = fake_guest_agent();
    let mut cfg: MicroVmConfig = test_cfg(drv.clone(), dir);
    cfg.test_custom_app_work_bytes = 2 << 20;
    cfg.custom_app_cpus = 2;
    cfg.custom_app_memory_mb = 512;
    cfg.custom_app_max_vms = 2;
    cfg.custom_app_idle_pause_delay = Duration::from_millis(40);
    cfg.custom_app_idle_stop_ttl = Duration::from_millis(120);
    cfg.pause_settle_delay = Duration::from_millis(5);
    (MicroVm::new(cfg), drv)
}

async fn read_all(r: Option<ProcessReader>) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(mut r) = r {
        let _ = r.read_to_end(&mut out).await;
    }
    out
}

async fn eventually(what: &str, within: Duration, mut ok: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if ok().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ok().await, "timed out waiting for {what}");
}

#[tokio::test]
async fn custom_app_vm_boot_isolation_mounts_and_policy() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (b, drv) = new_test_custom_app_microvm(tmp.path());
    let ctx = CancellationToken::new();
    let mount_a = tempfile::tempdir().expect("tempdir");
    let mount_b = tempfile::tempdir().expect("tempdir");
    let app_id = Uuid::new_v4();
    let mut spec = VmAppSpec {
        app_id,
        slug: "demo-app".into(),
        mounts: Mounts::from([("docs".into(), mount_a.path().to_string_lossy().into_owned())]),
        ..VmAppSpec::default()
    };

    let st = b.app_vm_status(app_id).await;
    assert!(
        st.available && st.state == VmState::Stopped,
        "initial status = {st:?}"
    );

    let proc = b
        .start_app_vm_process(
            &ctx,
            VmExecRequest {
                app: spec.clone(),
                argv: vec!["echo".into(), "hi".into()],
                files: vec![VmFileWrite {
                    path: "/workspace/hello.txt".into(),
                    data: b"world".to_vec(),
                    mode: 0o600,
                }],
                ..VmExecRequest::default()
            },
        )
        .await
        .expect("start");
    let out = read_all(proc.take_stdout()).await;
    let (code, err) = proc.wait().await;
    assert!(
        err.is_ok() && code == 0 && out == b"ok:echo hi",
        "exec = {code} {err:?} {out:?}"
    );
    let st = b.app_vm_status(app_id).await;
    assert!(
        st.state == VmState::Running
            && st.active_calls == 1
            && st.mount_count == 1
            && !st.allow_public,
        "active status = {st:?}"
    );
    proc.close().await.expect("close");

    // No home.ext4, only rootfs + work.ext4, and a read-only virtiofs mount.
    let cfgs = drv.configs();
    assert_eq!(cfgs.len(), 1, "started {} VMs, want 1", cfgs.len());
    assert!(
        cfgs[0]
            .drives
            .iter()
            .all(|d| !d.path.to_string_lossy().contains("home.ext4")),
        "custom app VM must never attach home.ext4: {:?}",
        cfgs[0].drives
    );
    assert_eq!(cfgs[0].shares.len(), 1);
    assert_eq!(cfgs[0].shares[0].tag, "mount-docs");
    assert!(cfgs[0].shares[0].read_only);

    let data = b
        .read_app_vm_file(&ctx, &spec, "/workspace/hello.txt", 1024)
        .await
        .expect("read");
    assert_eq!(data, b"world");

    // Toggling AllowPublic does not restart the VM.
    spec.allow_public = true;
    b.sync_app_vm_policy(&ctx, &spec).await.expect("sync");
    assert!(b.app_vm_status(app_id).await.allow_public);
    assert_eq!(
        drv.configs().len(),
        1,
        "AllowPublic toggle should not reboot VM"
    );

    // Changing mounts stops the idle VM and reboots with the new shares.
    spec.mounts = Mounts::from([
        ("docs".into(), mount_a.path().to_string_lossy().into_owned()),
        (
            "extra".into(),
            mount_b.path().to_string_lossy().into_owned(),
        ),
    ]);
    let proc2 = b
        .start_app_vm_process(
            &ctx,
            VmExecRequest {
                app: spec.clone(),
                argv: vec!["true".into()],
                ..VmExecRequest::default()
            },
        )
        .await
        .expect("start after mount change");
    let _ = read_all(proc2.take_stdout()).await;
    let _ = proc2.wait().await;
    proc2.close().await.expect("close");
    let cfgs = drv.configs();
    assert_eq!(cfgs.len(), 2, "expected reboot on mount change");
    assert_eq!(cfgs[1].shares.len(), 2);

    // DeleteAppVM stops the VM and deletes its disk directory.
    let dir = b.custom_app_dir(app_id).expect("dir");
    b.delete_app_vm(&ctx, app_id).await.expect("delete");
    assert_eq!(b.app_vm_status(app_id).await.state, VmState::Stopped);
    assert!(!dir.exists(), "expected app VM dir {dir:?} removed");
    b.close().await.expect("close");
}

#[tokio::test]
async fn custom_app_vm_idle_pause_resume_stop_and_lru_eviction() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (b, _drv) = new_test_custom_app_microvm(tmp.path());
    let ctx = CancellationToken::new();
    let spec = |slug: &str| VmAppSpec {
        app_id: Uuid::new_v4(),
        slug: slug.into(),
        ..VmAppSpec::default()
    };
    let (app1, app2, app3) = (spec("app-1"), spec("app-2"), spec("app-3"));

    let run_one = |s: VmAppSpec| {
        let (b, ctx) = (b.clone(), ctx.clone());
        async move {
            let p = b
                .start_app_vm_process(
                    &ctx,
                    VmExecRequest {
                        app: s,
                        argv: vec!["true".into()],
                        ..VmExecRequest::default()
                    },
                )
                .await
                .expect("start");
            let _ = read_all(p.take_stdout()).await;
            let _ = p.wait().await;
            let _ = p.close().await;
        }
    };

    run_one(app1.clone()).await;
    eventually(
        "app1 paused after the idle delay",
        Duration::from_secs(1),
        async || b.app_vm_status(app1.app_id).await.state == VmState::Paused,
    )
    .await;

    // The next call resumes it cleanly.
    run_one(app1.clone()).await;
    assert_eq!(b.app_vm_status(app1.app_id).await.state, VmState::Running);

    // app2 reaches the cap of 2, then app3 evicts the LRU idle app1.
    tokio::time::sleep(Duration::from_millis(5)).await;
    run_one(app2.clone()).await;
    run_one(app3.clone()).await;
    assert_eq!(
        b.app_vm_status(app1.app_id).await.state,
        VmState::Stopped,
        "expected LRU app1 evicted"
    );
    assert_eq!(b.app_vm_status(app3.app_id).await.state, VmState::Running);

    // app3 pauses and then stops after the idle stop TTL.
    eventually(
        "app3 stopped after the idle stop TTL",
        Duration::from_secs(2),
        async || b.app_vm_status(app3.app_id).await.state == VmState::Stopped,
    )
    .await;

    // The workspace disk persists after an idle stop so restarts stay warm.
    let dir3 = b.custom_app_dir(app3.app_id).expect("dir");
    assert!(
        dir3.join("work.ext4").exists(),
        "expected work.ext4 preserved after idle stop"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn a_full_house_of_busy_apps_refuses_another_and_busy_mount_changes_fail() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (b, _drv) = new_test_custom_app_microvm(tmp.path());
    let ctx = CancellationToken::new();
    let mount = tempfile::tempdir().expect("tempdir");
    let mk = |mounts: Mounts| VmAppSpec {
        app_id: Uuid::new_v4(),
        mounts,
        ..VmAppSpec::default()
    };
    let a = mk(Mounts::from([(
        "m".into(),
        mount.path().to_string_lossy().into_owned(),
    )]));
    let c = mk(Mounts::new());
    let d = mk(Mounts::new());
    let (la, _) = b.acquire_custom_app_vm(&ctx, &a).await.expect("a");
    let (lc, _) = b.acquire_custom_app_vm(&ctx, &c).await.expect("c");
    let err = b
        .acquire_custom_app_vm(&ctx, &d)
        .await
        .err()
        .expect("limit");
    assert!(
        err.to_string()
            .contains("custom app VM limit reached (2 active apps)"),
        "{err}"
    );

    let mut changed = a.clone();
    changed.mounts.clear();
    let err = b
        .acquire_custom_app_vm(&ctx, &changed)
        .await
        .err()
        .expect("busy");
    assert!(
        err.to_string()
            .contains("mounts changed while another call is in flight"),
        "{err}"
    );

    // A mount that isn't a directory is refused before any VM boots.
    let file = mount.path().join("f");
    std::fs::write(&file, "x").expect("write");
    let bad = mk(Mounts::from([(
        "m".into(),
        file.to_string_lossy().into_owned(),
    )]));
    let err = b
        .acquire_custom_app_vm(&ctx, &bad)
        .await
        .err()
        .expect("not a dir");
    assert!(err.to_string().contains("not a directory"), "{err}");
    b.release_custom_app_vm(&la).await;
    b.release_custom_app_vm(&lc).await;
    b.close().await.expect("close");
}
