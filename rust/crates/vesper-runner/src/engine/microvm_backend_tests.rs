use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::AsyncReadExt;
use vesper_guest_proto::{
    ExecExit, ExecReq, OP_EXEC_START, OP_SYNC_AND_DROP_CACHES, OP_TRIM_FILESYSTEMS,
    OP_UNLINK_PATHS, OP_WALK_DIR, UnlinkPathsReq, WalkDirReq, WalkDirResp,
};

use super::*;
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::{MemDriver, MemVm};

pub(crate) fn test_cfg(driver: Arc<MemDriver>, dir: &Path) -> MicroVmConfig {
    MicroVmConfig {
        driver: Some(driver),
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

/// Starts `true` in `run_id`'s VM and waits for it to exit cleanly.
pub(crate) async fn run_true(b: &MicroVm, run_id: &str) {
    let ctx = CancellationToken::new();
    let p = b
        .start_process(
            &ctx,
            run_id,
            ExecSpec {
                argv: vec!["true".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    drain(&*p);
    assert_eq!(p.wait().await.expect("wait"), 0);
}

pub(crate) fn drain(p: &dyn Process) {
    for r in [p.take_stdout(), p.take_stderr()].into_iter().flatten() {
        let mut r = r;
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut r, &mut tokio::io::sink()).await;
        });
    }
}

fn ok_driver() -> Arc<MemDriver> {
    Arc::new(scripted_driver(|_, _| GuestReply::ok()))
}

#[tokio::test]
async fn backend_contract() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(Arc::new(MemDriver::new()), tmp.path()));
    assert_eq!(b.name(), "microvm");
    assert!(b.isolates());
    assert_eq!(b.workspace_dir("r1"), "/workspace");
    let ctx = CancellationToken::new();
    assert!(!b.has_workspace("r1").await.expect("has"));
    b.ensure_workspace(&ctx, "r1").await.expect("ensure");
    assert!(b.has_workspace("r1").await.expect("has"));
    b.remove_workspace(&ctx, "r1").await.expect("remove");
    assert!(!b.has_workspace("r1").await.expect("has"));
    assert!(b.ensure_workspace(&ctx, "../bad").await.is_err());
}

#[test]
fn agy_sweep_paths_keep_conversation_state() {
    let e = |rel: &str, is_dir: bool| DirEntry {
        rel: rel.to_string(),
        is_dir,
        ..DirEntry::default()
    };
    // ~/.gemini after an agy 1.5.9 turn, walked two deep.
    let home = vec![
        e("config", true),
        e("config/config.json", false),
        e("config/mcp_config.json", false),
        e("config/hooks.json", false),
        e("config/projects", true),
        e("oauth_creds.json", false),
        e("antigravity-cli", true),
        e("antigravity-cli/oauth_creds.bin", false),
        e("antigravity-cli/settings.json", false),
        e("antigravity-cli/jetski_state.pbtxt", false),
        e("antigravity-cli/builtin", true),
        e("antigravity-cli/conversations", true),
        e("antigravity-cli/brain", true),
        e("antigravity-cli/implicit", true),
        e("antigravity-cli/conversation_summaries.db", false),
        e("antigravity-cli/conversation_summaries.db-wal", false),
    ];
    let want: Vec<String> = [
        "config",
        "oauth_creds.json",
        "antigravity-cli/oauth_creds.bin",
        "antigravity-cli/settings.json",
        "antigravity-cli/jetski_state.pbtxt",
        "antigravity-cli/builtin",
    ]
    .iter()
    .map(|r| format!("{AGY_HOME}/{r}"))
    .collect();
    assert_eq!(agy_sweep_paths(&home), want);

    // Nothing to keep (no conversation yet, no listing, or ~/.gemini isn't a
    // directory, which a walk reports as no entries): all of it goes.
    let all = vec![AGY_HOME.to_string()];
    assert_eq!(agy_sweep_paths(&[]), all);
    assert_eq!(
        agy_sweep_paths(&[e("config", true), e("config/mcp_config.json", false)]),
        all
    );
    // A link where the state would be isn't walked into.
    assert_eq!(agy_sweep_paths(&[e("antigravity-cli", false)]), all);
}

#[test]
fn credential_holds_are_counted_per_path() {
    let claude = "/home/node/.claude/.credentials.json".to_string();
    let agy = "/home/node/.gemini/oauth_creds.json".to_string();
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let sweep = s(&[
        &claude,
        "/home/node/.codex/auth.json",
        "/home/node/.gemini",
        "/home/node/.ssh",
    ]);
    let mut holds = HashMap::new();
    hold_credentials(&mut holds, std::slice::from_ref(&claude));
    hold_credentials(&mut holds, &[claude.clone(), agy.clone()]);
    // A process with no logins exits: nothing held may go.
    assert_eq!(
        release_holds(&mut holds, &[], &sweep).join(","),
        "/home/node/.codex/auth.json,/home/node/.ssh"
    );
    // One of two Claude holders exits: the login and the held file's directory stay.
    let mut with_agy = sweep.clone();
    with_agy.push(agy.clone());
    assert_eq!(
        release_holds(&mut holds, &[claude.clone(), agy.clone()], &with_agy).join(","),
        format!("/home/node/.codex/auth.json,/home/node/.gemini,/home/node/.ssh,{agy}")
    );
    // The last holder exits: everything goes.
    assert_eq!(
        release_holds(&mut holds, std::slice::from_ref(&claude), &sweep).len(),
        sweep.len()
    );
    assert!(holds.is_empty(), "holds left: {holds:?}");
}

async fn sweep_case(list_fails: bool) -> Vec<String> {
    let removed = Arc::new(StdMutex::new(Vec::<String>::new()));
    let r2 = removed.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        let mut reply = GuestReply::ok();
        match op {
            OP_WALK_DIR => {
                let req: WalkDirReq = serde_json::from_str(payload).expect("walk req");
                if list_fails || req.root != AGY_HOME {
                    reply.err = "walk failed".into();
                } else {
                    let e = |rel: &str, is_dir: bool| DirEntry {
                        rel: rel.to_string(),
                        is_dir,
                        ..DirEntry::default()
                    };
                    reply.v = Some(
                        serde_json::to_value(WalkDirResp {
                            entries: vec![
                                e("config", true),
                                e("config/mcp_config.json", false),
                                e("antigravity-cli", true),
                                e("antigravity-cli/oauth_creds.bin", false),
                                e("antigravity-cli/conversations", true),
                                e("antigravity-cli/brain", true),
                            ],
                        })
                        .expect("resp"),
                    );
                }
            }
            OP_UNLINK_PATHS => {
                let req: UnlinkPathsReq = serde_json::from_str(payload).expect("unlink req");
                lock(&r2).extend(req.paths);
            }
            _ => {}
        }
        reply
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    run_true(&b, "agy-turn").await;
    b.close().await.expect("close");

    lock(&removed).clone()
}

#[tokio::test]
async fn sweep_keeps_agy_conversation_when_listed() {
    let removed = sweep_case(false).await;
    for p in [
        format!("{AGY_HOME}/config"),
        format!("{AGY_HOME}/antigravity-cli/oauth_creds.bin"),
        format!("{HOME_PATH}/{CLAUDE_AUTH_PATH}"),
    ] {
        assert!(removed.contains(&p), "{p} not removed; removed {removed:?}");
    }
    for p in [
        AGY_HOME.to_string(),
        format!("{AGY_HOME}/antigravity-cli/conversations"),
        format!("{AGY_HOME}/antigravity-cli/brain"),
    ] {
        assert!(!removed.contains(&p), "{p} removed; removed {removed:?}");
    }
}

#[tokio::test]
async fn sweep_removes_all_of_agy_home_when_listing_fails() {
    let removed = sweep_case(true).await;
    assert!(
        removed.contains(&AGY_HOME.to_string()),
        "removed {removed:?}"
    );
}

#[tokio::test]
async fn start_resolves_relative_dir_and_files() {
    let reqs = Arc::new(StdMutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            lock(&r2).push(serde_json::from_str(payload).expect("exec req"));
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();

    let cases: [(&str, &str, &str, &str, &str); 4] = [
        (
            "empty dir defaults to workspace root",
            "",
            ".vesper-run/cfg.json",
            "/workspace",
            "/workspace/.vesper-run/cfg.json",
        ),
        (
            "dot dir resolves to workspace root",
            ".",
            "a.txt",
            "/workspace",
            "/workspace/a.txt",
        ),
        (
            "subagent worktree relative dir resolves under /workspace and scopes files",
            ".vesper-run/subagent-worktrees/job-123",
            ".vesper-run/agy-launch.py",
            "/workspace/.vesper-run/subagent-worktrees/job-123",
            "/workspace/.vesper-run/subagent-worktrees/job-123/.vesper-run/agy-launch.py",
        ),
        (
            "benign double dots in path segment are allowed",
            "foo..bar/sub",
            "note..v2.txt",
            "/workspace/foo..bar/sub",
            "/workspace/foo..bar/sub/note..v2.txt",
        ),
    ];
    for (name, dir, file, want_dir, want_file) in cases {
        lock(&reqs).clear();
        let p = b
            .start_process(
                &ctx,
                "rel-dir-run",
                ExecSpec {
                    name: format!("test-{name}"),
                    argv: vec!["true".into()],
                    dir: dir.into(),
                    files: HashMap::from([(file.to_string(), b"ok".to_vec())]),
                    ..ExecSpec::default()
                },
            )
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        drain(&*p);
        assert_eq!(p.wait().await.expect("wait"), 0, "{name}");
        let got = lock(&reqs).clone();
        assert_eq!(got.len(), 1, "{name}");
        assert_eq!(got[0].dir, want_dir, "{name}");
        let paths: Vec<&str> = got[0].files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&want_file), "{name}: {paths:?}");
    }

    for bad in ["..", "../outside", "a/../../outside", "/etc", "/workspace"] {
        let spec = ExecSpec {
            argv: vec!["true".into()],
            dir: bad.into(),
            ..ExecSpec::default()
        };
        assert!(
            b.start_process(&ctx, "rel-dir-run", spec).await.is_err(),
            "expected invalid workspace dir error for {bad:?}"
        );
    }
    for bad in ["", ".", "..", "../secret", "a/../../secret", "/etc/passwd"] {
        let spec = ExecSpec {
            argv: vec!["true".into()],
            dir: "sub".into(),
            files: HashMap::from([(bad.to_string(), b"x".to_vec())]),
            ..ExecSpec::default()
        };
        assert!(
            b.start_process(&ctx, "rel-dir-run", spec).await.is_err(),
            "expected invalid workspace file error for {bad:?}"
        );
    }
    b.close().await.expect("close");
}

#[test]
fn clock_sync_uses_the_wall_clock_across_a_sleep() {
    let now = PausedAt::now();
    let five = PausedAt {
        mono: now.mono - Duration::from_secs(5),
        wall: now.wall - Duration::from_secs(5),
    };
    assert_eq!(
        elapsed_since_pause(five, now).as_secs(),
        5,
        "monotonic delta"
    );
    // An 8-hour macOS sleep: the wall clock jumped forward while monotonic
    // time froze.
    let slept = PausedAt {
        mono: now.mono,
        wall: now.wall - Duration::from_secs(8 * 3600),
    };
    assert!(elapsed_since_pause(slept, now) >= Duration::from_secs(7 * 3600 + 59 * 60));
}

#[tokio::test]
async fn clock_syncs_after_a_long_pause() {
    let synced = Arc::new(StdMutex::new(Vec::<Vec<String>>::new()));
    let s2 = synced.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            let req: ExecReq = serde_json::from_str(payload).expect("exec req");
            if req.argv.first().map(String::as_str) == Some("/bin/date") {
                lock(&s2).push(req.argv);
            }
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv, tmp.path());
    cfg.clock_sync_after = Duration::from_secs(3600);
    let b = MicroVm::new(cfg);

    run_true(&b, "r-sleep").await;
    let rvm = lock(&b.st.runs)
        .vms
        .get("r-sleep")
        .cloned()
        .expect("run vm");
    {
        let mut st = rvm.st.lock().await;
        st.vm.clone().expect("vm").pause().await.expect("pause");
        // Simulate macOS lid-close overnight: wall clock is 2h in the past
        // while monotonic time barely moved.
        let now = PausedAt::now();
        st.paused_at = Some(PausedAt {
            mono: now.mono,
            wall: now.wall - Duration::from_secs(2 * 3600),
        });
    }
    run_true(&b, "r-sleep").await;
    let argv = lock(&synced).first().cloned().expect("guest clock sync");
    assert!(
        argv.len() >= 4 && argv[..3] == ["/bin/date", "-u", "-s"],
        "{argv:?}"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn clock_sync_gives_up_on_a_hung_guest() {
    let started = Arc::new(AtomicUsize::new(0));
    let s2 = started.clone();
    let drv = scripted_driver(move |op, _| {
        let mut reply = GuestReply::default();
        if op == OP_EXEC_START {
            s2.fetch_add(1, Ordering::SeqCst);
            // Stall without sending an exit to simulate a hung guestd.
            reply.release = Some(Arc::new(tokio::sync::Notify::new()));
        }
        reply
    });
    let vm = drv.start_mem(VmConfig::default());
    let b = MicroVm::new(MicroVmConfig::default());
    let ctx = CancellationToken::new();
    let c2 = ctx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        c2.cancel();
    });
    let t = std::time::Instant::now();
    b.sync_guest_clock(&ctx, &(vm as Arc<dyn Vm>)).await;
    assert_eq!(started.load(Ordering::SeqCst), 1, "exec reached the guest");
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "hung for {:?}",
        t.elapsed()
    );
}

/// An aside joins its parent's VM only while it is up, and asking never
/// boots one.
#[tokio::test]
async fn has_live_vm_never_boots_a_vm() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv.clone(), tmp.path());
    cfg.warm_ttl = Duration::from_millis(120);
    let b = MicroVm::new(cfg);
    assert!(!b.has_live_vm("r1").await);
    assert!(drv.vms().is_empty(), "asking booted a VM");
    run_true(&b, "r1").await;
    assert!(b.has_live_vm("r1").await);
    assert!(!b.has_live_vm("r2").await);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline && b.has_live_vm("r1").await {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(!b.has_live_vm("r1").await, "a stopped VM isn't live");
    assert_eq!(drv.vms().len(), 1);
}

#[tokio::test]
async fn balloon_and_warm_ttl() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv.clone(), tmp.path());
    cfg.memory_mb = 1024;
    cfg.idle_memory_mb = 160;
    cfg.warm_ttl = Duration::from_millis(120);
    let b = MicroVm::new(cfg);

    run_true(&b, "r1").await;
    assert_eq!(b.active_vm_count().await, 1);
    let mvm = drv.vms()[0].clone();
    assert_eq!(mvm.memory_target(), 160 << 20, "idle balloon target");

    // A second turn while still warm reuses the VM.
    run_true(&b, "r1").await;
    assert_eq!(drv.vms().len(), 1, "warm reuse");
    assert_eq!(mvm.memory_target(), 160 << 20);

    // Past the warm TTL the VM stops cleanly.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline && b.active_vm_count().await != 0 {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(b.active_vm_count().await, 0);
    assert!(mvm.stopped());

    // The next turn cold-boots a new VM.
    run_true(&b, "r1").await;
    assert_eq!(drv.vms().len(), 2);
    assert_eq!(b.active_vm_count().await, 1);
    b.close().await.expect("close");
}

#[tokio::test]
async fn deferred_cache_drop() {
    let drops = Arc::new(AtomicUsize::new(0));
    // How many caches had been dropped when each disk trim arrived.
    let trims = Arc::new(StdMutex::new(Vec::<usize>::new()));
    let (d2, t2) = (drops.clone(), trims.clone());
    let drv = Arc::new(scripted_driver(move |op, _| {
        if op == OP_SYNC_AND_DROP_CACHES {
            d2.fetch_add(1, Ordering::SeqCst);
        }
        if op == OP_TRIM_FILESYSTEMS {
            t2.lock().expect("trims").push(d2.load(Ordering::SeqCst));
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(drv.clone(), tmp.path());
    cfg.memory_mb = 1024;
    cfg.idle_memory_mb = 160;
    cfg.warm_ttl = Duration::from_secs(2);
    cfg.cache_drop_delay = Duration::from_millis(120);
    let b = MicroVm::new(cfg);

    run_true(&b, "r1").await;
    let mvm = drv.vms()[0].clone();
    // Immediately after the turn, cache and full memory stay warm.
    assert_eq!(drops.load(Ordering::SeqCst), 0, "cache dropped immediately");
    assert_ne!(
        mvm.memory_target(),
        160 << 20,
        "memory deflated immediately"
    );

    // A rapid follow-up turn cancels the pending drop timer.
    tokio::time::sleep(Duration::from_millis(40)).await;
    run_true(&b, "r1").await;
    assert_eq!(drops.load(Ordering::SeqCst), 0, "dropped during follow-up");
    assert!(
        trims.lock().expect("trims").is_empty(),
        "trimmed during follow-up"
    );

    // After staying idle past the delay, cache drops and the balloon deflates.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < deadline
        && (drops.load(Ordering::SeqCst) == 0 || mvm.memory_target() != 160 << 20)
    {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(mvm.memory_target(), 160 << 20);
    // The idle VM trimmed its disks once, after the cache drop.
    assert_eq!(*trims.lock().expect("trims"), vec![1]);
    b.close().await.expect("close");
}

#[tokio::test]
async fn exit_reports_out_of_memory_and_guest_errors() {
    let oom = scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.exit = Some(ExecExit {
                code: 0,
                oom_killed: true,
                error: String::new(),
            });
        }
        r
    });
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = test_cfg(Arc::new(oom), tmp.path());
    cfg.memory_mb = 256;
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();
    let p = b
        .start_process(
            &ctx,
            "r",
            ExecSpec {
                argv: vec!["x".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    drain(&*p);
    let err = p.wait().await.expect_err("oom");
    assert_eq!(
        err.to_string(),
        "out of memory: killed at the 256 MiB memory limit (exit 137)"
    );
    b.close().await.expect("close");

    let failing = scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.exit = Some(ExecExit {
                code: 0,
                oom_killed: false,
                error: "exec: not found".into(),
            });
        }
        r
    });
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(Arc::new(failing), tmp.path()));
    let p = b
        .start_process(
            &ctx,
            "r",
            ExecSpec {
                argv: vec!["x".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    drain(&*p);
    assert_eq!(
        p.wait().await.expect_err("error").to_string(),
        "exec: not found"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn stdout_is_streamed_and_stdin_closes() {
    let drv = scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stdout = b"turn-ok\n".to_vec();
        }
        r
    });
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(Arc::new(drv), tmp.path()));
    let ctx = CancellationToken::new();
    let p = b
        .start_process(
            &ctx,
            "r",
            ExecSpec {
                argv: vec!["x".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start");
    let mut out = String::new();
    p.take_stdout()
        .expect("stdout")
        .read_to_string(&mut out)
        .await
        .expect("read");
    assert_eq!(out, "turn-ok\n");
    assert!(p.take_stdout().is_none(), "handed out once");
    assert_eq!(p.wait().await.expect("wait"), 0);
    b.close().await.expect("close");
}

#[test]
fn host_only_env_keeps_logins_and_git_credentials_out_of_the_vm() {
    for k in [
        CLAUDE_AUTH_ENV,
        CLAUDE_AUTH_SCOPE_ENV,
        CODEX_AUTH_ENV,
        CODEX_AUTH_SCOPE_ENV,
        ANTIGRAVITY_AUTH_ENV,
        ANTIGRAVITY_AUTH_SCOPE_ENV,
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GIT_PAT",
        SSH_KEY_ENV,
    ] {
        assert!(host_only_env(k), "{k}");
    }
    assert!(!host_only_env("PATH"));
    assert_eq!(path_clean("a/b/../c//d/."), "a/c/d");
    assert_eq!(path_clean("../a"), "../a");
    assert_eq!(path_join("/workspace", "a/../b"), "/workspace/b");
}

// ---- spare VMs and warm-VM pausing ----

fn spare_cfg(driver: Arc<MemDriver>, dir: &Path) -> MicroVmConfig {
    MicroVmConfig {
        memory_mb: 1024,
        idle_memory_mb: 160,
        warm_ttl: Duration::from_secs(60),
        spare_vms: 1,
        ..test_cfg(driver, dir)
    }
}

async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn same_vm(a: &Arc<dyn Vm>, b: &Arc<MemVm>) -> bool {
    std::ptr::eq(Arc::as_ptr(a).cast::<()>(), Arc::as_ptr(b).cast::<()>())
}

fn first_spare(b: &MicroVm, drv: &MemDriver) -> Arc<MemVm> {
    let vm = lock(&b.st.spare).spares[0].vm.clone();
    drv.vms()
        .into_iter()
        .find(|m| same_vm(&vm, m))
        .expect("spare is one of the driver's VMs")
}

/// Whether the driver booted a VM on `run_dir`'s own disks (or with a share).
fn booted_for(drv: &MemDriver, run_dir: &Path) -> bool {
    drv.configs()
        .iter()
        .any(|cfg| cfg.drives.iter().any(|d| d.path.starts_with(run_dir)) || !cfg.shares.is_empty())
}

fn run_vm_of(b: &MicroVm, run_id: &str) -> Arc<RunVm> {
    lock(&b.st.runs).vms.get(run_id).cloned().expect("run vm")
}

#[tokio::test]
async fn new_run_claims_spare_vm() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(spare_cfg(drv.clone(), tmp.path()));
    b.warm_spares();
    wait_for("a spare", || b.spare_count() == 1).await;
    let spare = first_spare(&b, &drv);
    assert_eq!(spare.memory_target(), 160 << 20, "spare balloon target");
    assert!(
        spare.paused(),
        "idle spare VM should be paused until claimed"
    );

    run_true(&b, "r1").await;

    assert!(spare.resume_count() >= 1);
    let run_dir = b.run_dir("r1").expect("run dir");
    assert!(
        !booted_for(&drv, &run_dir),
        "the new run booted its own VM instead of taking the spare"
    );
    let vm = run_vm_of(&b, "r1").st.lock().await.vm.clone().expect("vm");
    assert!(same_vm(&vm, &spare), "the run isn't using the spare's VM");
    for f in ["workspace.ext4", "home.ext4", "docker.ext4", "meta.json"] {
        assert!(run_dir.join(f).exists(), "run dir lacks {f}");
    }
    wait_for("a replacement spare", || {
        b.spare_count() == 1 && !same_vm(&lock(&b.st.spare).spares[0].vm, &spare)
    })
    .await;
    assert_eq!(b.active_vm_count().await, 2, "the run's VM and the spare");
    let n = std::fs::read_dir(spares_dir(tmp.path()))
        .expect("spares dir")
        .count();
    assert_eq!(n, 1, "only the replacement's disks");
    b.close().await.expect("close");
}

#[tokio::test]
async fn host_folder_run_leaves_spare_vm() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let hosts = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.host_workspaces = hosts.path().to_string_lossy().into_owned();
    let b = MicroVm::new(cfg);
    b.warm_spares();
    wait_for("a spare", || b.spare_count() == 1).await;
    let spare = first_spare(&b, &drv);
    HostFolders::ensure_host_workspace(&b, &CancellationToken::new(), "r2")
        .await
        .expect("host workspace");

    run_true(&b, "r2").await;

    assert!(
        booted_for(&drv, &b.run_dir("r2").expect("run dir")),
        "the host-folder run didn't boot its own VM"
    );
    assert!(
        b.spare_count() == 1
            && same_vm(&lock(&b.st.spare).spares[0].vm, &spare)
            && !spare.stopped(),
        "the host-folder run took or stopped the spare"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn stale_spare_vm_is_discarded() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let cache_dir = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.cache_store = Some(Arc::new(
        CacheStore::new(crate::microvm::CacheStoreConfig {
            dir: cache_dir.path().to_path_buf(),
            ..Default::default()
        })
        .expect("cache store"),
    ));
    let b = MicroVm::new(cfg);
    let erofs = cache_dir.path().join("erofs");
    std::fs::write(erofs.join("cache-npm-1.erofs"), b"").expect("write");
    b.warm_spares();
    wait_for("a spare", || b.spare_count() == 1).await;
    let spare = first_spare(&b, &drv);
    std::fs::write(erofs.join("cache-npm-2.erofs"), b"").expect("write");

    run_true(&b, "r3").await;

    wait_for("the stale spare to stop", || spare.stopped()).await;
    let run_dir = b.run_dir("r3").expect("run dir");
    assert!(booted_for(&drv, &run_dir), "the run didn't boot its own VM");
    let cfgs = drv.configs();
    let cfg = cfgs
        .iter()
        .find(|c| c.drives.iter().any(|d| d.path.starts_with(&run_dir)))
        .expect("the run's VM config");
    let last = cfg.drives.last().expect("drives");
    assert_eq!(
        last.path.file_name().and_then(|n| n.to_str()),
        Some("cache-npm-2.erofs"),
        "run booted with drives {:?}",
        cfg.drives
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn close_stops_spare_vms() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(spare_cfg(drv.clone(), tmp.path()));
    b.warm_spares();
    wait_for("a spare", || b.spare_count() == 1).await;
    let spare = first_spare(&b, &drv);

    b.close().await.expect("close");

    assert!(spare.stopped());
    assert_eq!(b.active_vm_count().await, 0);
    assert!(!spares_dir(tmp.path()).exists(), "spare disks left behind");
    b.warm_spares();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        b.spare_count() == 0 && drv.configs().len() == 1,
        "a closed backend booted another spare"
    );
}

#[tokio::test]
async fn no_spare_vms_by_default() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.spare_vms = 0;
    let b = MicroVm::new(cfg);
    b.warm_spares();
    run_true(&b, "r4").await;
    assert!(drv.configs().len() == 1 && b.spare_count() == 0);
    b.close().await.expect("close");
}

#[tokio::test]
async fn warm_vm_pauses_after_deflate_and_resumes_on_next_turn() {
    let synced = Arc::new(StdMutex::new(Vec::<Vec<String>>::new()));
    let s2 = synced.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            let req: ExecReq = serde_json::from_str(payload).expect("exec req");
            if req.argv.first().map(String::as_str) == Some("/bin/date") {
                lock(&s2).push(req.argv);
            }
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.spare_vms = 0;
    cfg.cache_drop_delay = Duration::from_millis(25);
    cfg.pause_settle_delay = Duration::from_millis(25);
    cfg.clock_sync_after = Duration::from_millis(20);
    let b = MicroVm::new(cfg);

    run_true(&b, "r-pause").await;
    let mvm = drv.vms()[0].clone();
    assert!(!mvm.paused(), "warm VM paused before the delays");
    wait_for("warm VM to pause", || mvm.paused()).await;
    tokio::time::sleep(Duration::from_millis(30)).await;

    // A paused MemVm refuses dials, so succeeding proves acquire_vm resumed it.
    run_true(&b, "r-pause").await;
    assert_eq!(mvm.resume_count(), 1);
    wait_for("guest clock sync", || !lock(&synced).is_empty()).await;
    let argv = lock(&synced)[0].clone();
    assert!(
        argv.len() >= 4 && argv[..3] == ["/bin/date", "-u", "-s"],
        "{argv:?}"
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn cancelled_acquire_keeps_busy_vm() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.spare_vms = 0;
    let b = MicroVm::new(cfg);

    let busy = b
        .acquire_vm(&CancellationToken::new(), "r-busy")
        .await
        .expect("acquire");
    let mvm = drv.vms()[0].clone();

    let ctx = CancellationToken::new();
    ctx.cancel();
    if let Ok(rvm) = b.acquire_vm(&ctx, "r-busy").await {
        b.release_vm(&rvm).await;
    }
    let same = same_vm(&busy.st.lock().await.vm.clone().expect("vm"), &mvm);
    assert!(!mvm.stopped() && same, "busy VM must be left running");
    assert_eq!(drv.configs().len(), 1);
    b.release_vm(&busy).await;
    b.close().await.expect("close");
}

#[tokio::test]
async fn cancelled_acquire_leaves_paused_vm() {
    let drv = ok_driver();
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut cfg = spare_cfg(drv.clone(), tmp.path());
    cfg.spare_vms = 0;
    cfg.cache_drop_delay = Duration::from_millis(10);
    cfg.pause_settle_delay = Duration::from_millis(10);
    let b = MicroVm::new(cfg);

    run_true(&b, "r-paused").await;
    let mvm = drv.vms()[0].clone();
    wait_for("warm VM to pause", || mvm.paused()).await;

    let ctx = CancellationToken::new();
    ctx.cancel();
    let err = b
        .acquire_vm(&ctx, "r-paused")
        .await
        .err()
        .expect("cancelled");
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert!(!mvm.stopped() && mvm.paused(), "the VM must be left paused");
    assert!(
        run_vm_of(&b, "r-paused")
            .st
            .lock()
            .await
            .idle_timer
            .is_some(),
        "idle timer not re-armed after the cancelled acquire"
    );

    run_true(&b, "r-paused").await;
    assert!(mvm.resume_count() == 1 && drv.configs().len() == 1);
    b.close().await.expect("close");
}

#[tokio::test]
async fn start_wires_cargo_pull_through_and_scoped_sccache_env() {
    let reqs = Arc::new(StdMutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            lock(&r2).push(serde_json::from_str(payload).expect("exec req"));
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let cache = Arc::new(
        crate::microvm::CacheStore::new(crate::microvm::CacheStoreConfig {
            dir: tmp.path().join("cache"),
            ..Default::default()
        })
        .expect("cache store"),
    );
    let mut cfg = test_cfg(drv, tmp.path());
    cfg.cache_store = Some(cache);
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    // 1. Scoped run (with HOST_REPO_KEY_ENV) gets cargo config + sccache env,
    // and HOST_REPO_KEY_ENV itself is stripped from the guest env.
    let mut scoped_env = HashMap::new();
    scoped_env.insert(
        HOST_REPO_KEY_ENV.to_string(),
        "https://github.com/acme/alpha.git".to_string(),
    );
    let p1 = b
        .start_process(
            &ctx,
            "r-cargo-scoped",
            ExecSpec {
                argv: vec!["true".into()],
                env: scoped_env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start scoped");
    drain(&*p1);
    assert_eq!(p1.wait().await.expect("wait scoped"), 0);

    // 2. Unscoped run gets cargo pull-through config but no sccache build cache env.
    let p2 = b
        .start_process(
            &ctx,
            "r-cargo-unscoped",
            ExecSpec {
                argv: vec!["true".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start unscoped");
    drain(&*p2);
    assert_eq!(p2.wait().await.expect("wait unscoped"), 0);

    let captured = lock(&reqs).clone();
    assert_eq!(captured.len(), 2);

    let scoped = &captured[0];
    let cargo_cfg = scoped
        .files
        .iter()
        .find(|f| f.path == format!("{HOME_PATH}/.cargo/config.toml"))
        .expect("cargo config written");
    let cargo_toml = String::from_utf8_lossy(&cargo_cfg.data);
    assert!(
        cargo_toml.contains("replace-with = \"vesper\""),
        "cargo config missing crates-io replacement: {cargo_toml}"
    );
    assert!(
        cargo_toml.contains("sparse+http://cache.vesper.internal/crates/index/"),
        "cargo config missing sparse mirror URL: {cargo_toml}"
    );
    assert_eq!(
        scoped
            .env
            .get("CARGO_REGISTRIES_CRATES_IO_PROTOCOL")
            .map(String::as_str),
        Some("sparse")
    );
    assert_eq!(
        scoped.env.get("RUSTC_WRAPPER").map(String::as_str),
        Some("/usr/local/bin/sccache")
    );
    assert_eq!(
        scoped
            .env
            .get("SCCACHE_WEBDAV_ENDPOINT")
            .map(String::as_str),
        Some("http://cache.vesper.internal/build/rust/")
    );
    assert_eq!(
        scoped.env.get("SCCACHE_IDLE_TIMEOUT").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        scoped.env.get("CARGO_INCREMENTAL").map(String::as_str),
        Some("0"),
        "turn cargo must match PR gates' CARGO_INCREMENTAL=0 so sccache and fingerprints are shared"
    );
    assert!(
        !scoped.env.contains_key(HOST_REPO_KEY_ENV),
        "host-only repo key leaked into guest env"
    );

    let unscoped = &captured[1];
    assert!(
        unscoped
            .files
            .iter()
            .any(|f| f.path == format!("{HOME_PATH}/.cargo/config.toml")),
        "unscoped run should still get crates.io pull-through config"
    );
    assert!(
        !unscoped.env.contains_key("RUSTC_WRAPPER"),
        "unscoped run must not enable sccache WebDAV build cache"
    );
    assert!(
        !unscoped.env.contains_key("SCCACHE_WEBDAV_ENDPOINT"),
        "unscoped run must not set SCCACHE_WEBDAV_ENDPOINT"
    );

    // 3. A helper exec without HOST_REPO_KEY_ENV in the SAME scoped VM must not
    // clear the VM's active build_cache_scope (otherwise concurrent sccache calls
    // hit HTTP 403), whereas an explicit empty HOST_REPO_KEY_ENV clears it.
    let helper = b
        .start_process(
            &ctx,
            "r-cargo-scoped",
            ExecSpec {
                argv: vec!["true".into()],
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start unscoped helper in scoped VM");
    drain(&*helper);
    assert_eq!(helper.wait().await.expect("wait helper"), 0);
    let eg = {
        let rvm = run_vm_of(&b, "r-cargo-scoped");
        rvm.st.lock().await.egress.clone().expect("egress present")
    };
    assert_eq!(
        eg.build_cache_scope().map(|s| s.repo_key),
        Some(crate::microvm::build_cache_repo_hash(
            "https://github.com/acme/alpha.git"
        )),
        "helper exec omitting HOST_REPO_KEY_ENV must preserve active build_cache_scope"
    );
    let mut clear_env = HashMap::new();
    clear_env.insert(HOST_REPO_KEY_ENV.to_string(), String::new());
    let cleared = b
        .start_process(
            &ctx,
            "r-cargo-scoped",
            ExecSpec {
                argv: vec!["true".into()],
                env: clear_env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start explicit clear");
    drain(&*cleared);
    assert_eq!(cleared.wait().await.expect("wait cleared"), 0);
    assert!(
        eg.build_cache_scope().is_none(),
        "explicit empty HOST_REPO_KEY_ENV must clear build_cache_scope"
    );

    b.close().await.expect("close");
}

#[derive(Default)]
struct RecordingMacBackend {
    calls: StdMutex<Vec<(String, Option<String>, bool)>>,
}

impl crate::engine::mac_backend::MacBackend for RecordingMacBackend {
    fn handler(&self, run_id: &str, repo_key: Option<&str>, allow_host_sandbox: bool) -> Router {
        lock(&self.calls).push((
            run_id.to_owned(),
            repo_key.map(str::to_owned),
            allow_host_sandbox,
        ));
        Router::new()
    }

    fn stop<'a>(&'a self, _run_id: &'a str) -> crate::microvm::driver::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn remove_run<'a>(&'a self, _run_id: &'a str) -> crate::microvm::driver::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn stop_all<'a>(&'a self) -> crate::microvm::driver::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn close<'a>(&'a self) -> crate::microvm::driver::BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    fn mode_name(&self) -> &'static str {
        "recording"
    }
}

#[tokio::test]
async fn unscoped_helper_exec_preserves_mac_handler_policy() {
    let reqs = Arc::new(StdMutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START
            && let Ok(req) = serde_json::from_str::<ExecReq>(payload)
        {
            lock(&r2).push(req);
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let mac = Arc::new(RecordingMacBackend::default());
    let mut cfg = test_cfg(drv, tmp.path());
    cfg.macos = Some(mac.clone());
    let b = MicroVm::new(cfg);
    let ctx = CancellationToken::new();

    // 1. Scoped turn configures mac handler with repo key + untrusted sandbox policy.
    let mut scoped_env = HashMap::new();
    scoped_env.insert(
        HOST_REPO_KEY_ENV.to_string(),
        "https://github.com/acme/alpha.git".to_string(),
    );
    scoped_env.insert(HOST_ALLOW_MAC_SANDBOX_ENV.to_string(), "0".to_string());
    let p1 = b
        .start_process(
            &ctx,
            "r-mac-scope",
            ExecSpec {
                argv: vec!["true".into()],
                env: scoped_env,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start scoped");
    drain(&*p1);
    assert_eq!(p1.wait().await.expect("wait scoped"), 0);
    assert_eq!(
        *lock(&mac.calls),
        vec![(
            "r-mac-scope".to_string(),
            Some("https://github.com/acme/alpha.git".to_string()),
            false,
        )]
    );

    // 2. Unscoped helper exec (git status, PR gate scan) in the SAME VM must not
    // overwrite the active mac handler with (repo_key=None, allow_host_sandbox=true).
    run_true(&b, "r-mac-scope").await;
    let calls = lock(&mac.calls).clone();
    assert_eq!(
        calls.len(),
        1,
        "unscoped helper exec must preserve active mac handler policy: {calls:?}"
    );

    // 3. Explicit MACOS_ENV=0 disables mac handler, and a subsequent unscoped
    // helper exec must not re-enable it or expose VESPER_MACOS=1.
    let mut opt_out = HashMap::new();
    opt_out.insert(MACOS_ENV.to_string(), "0".to_string());
    let p3 = b
        .start_process(
            &ctx,
            "r-mac-scope",
            ExecSpec {
                argv: vec!["true".into()],
                env: opt_out,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start opt-out");
    drain(&*p3);
    assert_eq!(p3.wait().await.expect("wait opt-out"), 0);

    run_true(&b, "r-mac-scope").await;
    let calls = lock(&mac.calls).clone();
    assert_eq!(
        calls.len(),
        1,
        "unscoped helper exec must not re-enable opted-out mac handler: {calls:?}"
    );
    let captured = lock(&reqs).clone();
    assert_eq!(captured.len(), 4);
    assert!(
        !captured[2].env.contains_key(MACOS_ENV),
        "opt-out exec must not expose {MACOS_ENV}"
    );
    assert!(
        !captured[3].env.contains_key(MACOS_ENV),
        "helper exec after opt-out must not expose {MACOS_ENV}"
    );

    // 4. An explicit new turn with MACOS_ENV=1 and a new repo reconfigures the handler.
    let mut next_turn = HashMap::new();
    next_turn.insert(MACOS_ENV.to_string(), "1".to_string());
    next_turn.insert(
        HOST_REPO_KEY_ENV.to_string(),
        "https://github.com/acme/beta.git".to_string(),
    );
    let p5 = b
        .start_process(
            &ctx,
            "r-mac-scope",
            ExecSpec {
                argv: vec!["true".into()],
                env: next_turn,
                ..ExecSpec::default()
            },
        )
        .await
        .expect("start next turn");
    drain(&*p5);
    assert_eq!(p5.wait().await.expect("wait next turn"), 0);
    assert_eq!(
        *lock(&mac.calls),
        vec![
            (
                "r-mac-scope".to_string(),
                Some("https://github.com/acme/alpha.git".to_string()),
                false,
            ),
            (
                "r-mac-scope".to_string(),
                Some("https://github.com/acme/beta.git".to_string()),
                true,
            ),
        ]
    );

    b.close().await.expect("close");
}

#[tokio::test]
async fn micro_vm_turns_expose_macos_env_with_host_sandbox() {
    use crate::engine::mac_backend::{MacBackendRouter, MacOsMode};
    use crate::engine::mac_sandbox::{HostSandboxMac, HostSandboxMacConfig};

    let seen: Arc<StdMutex<std::collections::BTreeMap<String, String>>> = Arc::default();
    let seen_cb = Arc::clone(&seen);
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START
            && let Ok(req) = serde_json::from_str::<ExecReq>(payload)
        {
            *lock(&seen_cb) = req.env;
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let sb = HostSandboxMac::new(HostSandboxMacConfig {
        state_dir: tmp.path().to_path_buf(),
        use_seatbelt: false,
        ..HostSandboxMacConfig::default()
    });
    let mut cfg = test_cfg(drv, tmp.path());
    cfg.macos = Some(MacBackendRouter::new(MacOsMode::Sandbox, Some(sb)));
    let b = MicroVm::new(cfg);

    run_true(&b, "run-mac-sandbox").await;
    assert_eq!(
        lock(&seen).get(MACOS_ENV).map(String::as_str),
        Some("1"),
        "turn env should expose {MACOS_ENV}=1 when host sandbox is configured"
    );
    b.remove_workspace(&CancellationToken::new(), "run-mac-sandbox")
        .await
        .expect("remove");
    b.close().await.expect("close");
}

#[test]
fn prune_legacy_macos_reclaims_run_disks_and_golden_image() {
    use crate::engine::storage::RunnerStorageBackend;

    let state_tmp = tempfile::tempdir().expect("state tempdir");
    let vm_tmp = tempfile::tempdir().expect("vm tempdir");
    let legacy_run_macos = state_tmp.path().join("runs").join("old-run").join("macos");
    std::fs::create_dir_all(&legacy_run_macos).expect("mkdir run macos");
    std::fs::write(legacy_run_macos.join("disk.img"), vec![1u8; 64 << 10]).expect("run disk");

    let golden_dir = vm_tmp.path().join("macos-golden");
    std::fs::create_dir_all(&golden_dir).expect("mkdir golden");
    std::fs::write(golden_dir.join("disk.img"), vec![2u8; 128 << 10]).expect("golden disk");

    let mut cfg = test_cfg(Arc::new(MemDriver::new()), state_tmp.path());
    cfg.rootfs_path = vm_tmp.path().join("rootfs.ext4");
    let b = MicroVm::new(cfg);

    let res = b.prune_storage("legacy_macos").expect("prune");
    assert_eq!(res.target, "legacy_macos");
    assert_eq!(res.removed_items, 2);
    assert!(res.freed_bytes > 0);
    assert!(
        !legacy_run_macos.exists(),
        "legacy per-run macos dir removed"
    );
    assert!(!golden_dir.exists(), "retired macos-golden dir removed");
}

#[tokio::test]
async fn terminal_mode_keeps_live_workspace_and_never_boots_a_replacement() {
    let reqs = Arc::new(StdMutex::new(Vec::<ExecReq>::new()));
    let recorded = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            lock(&recorded).push(serde_json::from_str(payload).unwrap());
        }
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().unwrap();
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let spec = || ExecSpec {
        argv: vec!["sh".into(), "-il".into()],
        ..Default::default()
    };
    assert!(b.start_terminal(&ctx, "live", spec()).await.is_err());
    assert_eq!(b.active_vm_count().await, 0);
    let held = b.acquire_vm(&ctx, "live").await.unwrap();
    let proc = b.start_terminal(&ctx, "live", spec()).await.unwrap();
    drain(&*proc);
    assert_eq!(proc.wait().await.unwrap(), 0);
    let got = lock(&reqs).clone();
    assert_eq!(got.len(), 1);
    assert!(got[0].tty);
    assert_eq!((got[0].cols, got[0].rows), (80, 24));
    assert_eq!(got[0].dir, "/workspace");
    b.release_vm(&held).await;
}
