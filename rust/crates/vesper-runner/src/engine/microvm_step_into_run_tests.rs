use std::sync::Mutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vesper_guest_proto::OP_EXEC_START;

use super::*;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};

#[test]
fn run_work_dir_stays_under_the_workspace_unless_absolute() {
    assert_eq!(resolve_run_work_dir(""), "/workspace");
    assert_eq!(resolve_run_work_dir("  . "), "/workspace");
    assert_eq!(resolve_run_work_dir("repo/sub"), "/workspace/repo/sub");
    assert_eq!(resolve_run_work_dir("a/../b"), "/workspace/b");
    assert_eq!(resolve_run_work_dir("/srv/x/../y"), "/srv/y");
}

#[tokio::test]
async fn run_git_returns_output_and_releases_the_lease() {
    let reqs = Arc::new(Mutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r2.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(serde_json::from_str(payload).expect("exec req"));
            r.stdout = b"abc123\n".to_vec();
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let out = b
        .exec_run_git(&ctx, "r1", "repo", "git rev-parse HEAD")
        .await;
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!((out.output.as_str(), out.code), ("abc123\n", 0));
    let got = reqs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(got[0].dir, "/workspace/repo");
    assert_eq!(got[0].argv, ["sh", "-c", "git rev-parse HEAD"]);
    assert_eq!(got[0].env.get("LANG").map(String::as_str), Some("C.UTF-8"));
    let rvm = b.st_run_vm("r1");
    assert_eq!(rvm.st.lock().await.active_turns, 0, "the lease is released");
    b.close().await.expect("close");
}

#[tokio::test]
async fn run_pty_holds_the_vm_until_closed() {
    let drv = Arc::new(scripted_driver(|op, _| {
        let mut r = GuestReply::default();
        if op == OP_EXEC_START {
            r.stdout = b"$ ".to_vec();
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let mut pty = b.open_run_pty(&ctx, "r1", "", 0, 0).await.expect("pty");
    let mut buf = [0u8; 2];
    pty.read_exact(&mut buf).await.expect("read");
    assert_eq!(&buf, b"$ ");
    pty.write_all(b"ls\n").await.expect("write");
    pty.resize(&ctx, 0, 24)
        .await
        .expect("a zero size is ignored");
    let rvm = b.st_run_vm("r1");
    assert_eq!(rvm.st.lock().await.active_turns, 1, "the PTY holds the VM");
    pty.close().await.expect("close");
    pty.close().await.expect("closing twice is fine");
    assert_eq!(rvm.st.lock().await.active_turns, 0);
    b.close().await.expect("close");
}
