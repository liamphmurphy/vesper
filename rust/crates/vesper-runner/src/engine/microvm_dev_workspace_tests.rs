use std::sync::Mutex;

use vesper_guest_proto::{ExecExit, OP_EXEC_START, OP_PING, OP_START_NIX_DAEMON};

use super::*;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};

#[tokio::test]
async fn ensure_boots_once_and_reuses_a_live_vm() {
    let starts = Arc::new(Mutex::new(Vec::<String>::new()));
    let s2 = starts.clone();
    let drv = Arc::new(scripted_driver(move |op, _| {
        s2.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(op.to_string());
        GuestReply::ok()
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv.clone(), tmp.path()));
    let ctx = CancellationToken::new();
    let id = Uuid::now_v7();

    let c1 = b
        .ensure_dev_workspace_container(&ctx, id)
        .await
        .expect("ensure");
    assert_eq!(c1, format!("microvm-dev-{id}"));
    assert_eq!(drv.vms().len(), 1);
    assert!(
        starts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&OP_START_NIX_DAEMON.to_string())
    );
    let cfgs = drv.configs();
    let paths: Vec<_> = cfgs[0]
        .drives
        .iter()
        .map(|d| {
            d.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    assert_eq!(
        paths,
        [
            "r",
            "workspace.ext4",
            "home.ext4",
            "docker.ext4",
            "nix.ext4"
        ]
    );

    // A live VM answers the ping, so the second call boots nothing.
    assert_eq!(
        b.ensure_dev_workspace_container(&ctx, id)
            .await
            .expect("ensure"),
        c1
    );
    assert_eq!(drv.vms().len(), 1);
    assert!(
        starts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&OP_PING.to_string())
    );

    // A stopped VM fails the ping and is replaced.
    drv.vms()[0].stop().await.expect("stop");
    b.ensure_dev_workspace_container(&ctx, id)
        .await
        .expect("ensure");
    assert_eq!(drv.vms().len(), 2);

    b.stop_dev_workspace_container(&ctx, id)
        .await
        .expect("stop");
    assert!(drv.vms()[1].stopped());
    b.stop_dev_workspace_container(&ctx, id)
        .await
        .expect("stopping again is fine");
    b.close().await.expect("close");
}

#[tokio::test]
async fn scripts_run_in_the_workspace_with_the_dev_env() {
    let reqs = Arc::new(Mutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r2.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(serde_json::from_str(payload).expect("exec req"));
            r.stdout = b"out\n".to_vec();
            r.stderr = b"err\n".to_vec();
            r.exit = Some(ExecExit {
                code: 4,
                ..ExecExit::default()
            });
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let id = Uuid::now_v7();
    let cid = b
        .ensure_dev_workspace_container(&ctx, id)
        .await
        .expect("ensure");

    let out = b
        .exec_dev_workspace_script(
            &ctx,
            &cid,
            "make",
            &["FOO=bar".into(), "=skipped".into(), "novalue".into()],
        )
        .await;
    assert!(out.error.is_none(), "{:?}", out.error);
    assert_eq!(out.code, 4);
    assert!(
        out.output.contains("out\n") && out.output.contains("err\n"),
        "{:?}",
        out.output
    );
    let got = reqs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(got[0].dir, "/workspace");
    assert_eq!(got[0].env.get("FOO").map(String::as_str), Some("bar"));
    assert!(!got[0].env.contains_key("novalue") && !got[0].env.contains_key(""));
    assert!(got[0].env["PATH"].starts_with(DEV_PROFILE_PATH));

    let bad = b
        .exec_dev_workspace_script(&ctx, "microvm-dev-nope", "x", &[])
        .await;
    assert!(bad.error.is_some() && bad.code == -1);
    let missing = b
        .exec_dev_workspace_script(&ctx, &format!("microvm-dev-{}", Uuid::now_v7()), "x", &[])
        .await;
    assert!(
        missing
            .error
            .expect("not running")
            .to_string()
            .contains("is not running")
    );
    b.close().await.expect("close");
}

#[tokio::test]
async fn pty_opens_with_default_size_and_hangs_up() {
    let reqs = Arc::new(Mutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = Arc::new(scripted_driver(move |op, payload| {
        let r = GuestReply::default();
        if op == OP_EXEC_START {
            r2.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(serde_json::from_str(payload).expect("exec req"));
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();
    let pty = b
        .open_dev_workspace_pty(&ctx, Uuid::now_v7(), 0, 0)
        .await
        .expect("pty");
    let got = reqs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!((got[0].rows, got[0].cols, got[0].tty), (24, 80, true));
    assert_eq!(
        got[0].env.get("TERM").map(String::as_str),
        Some("xterm-256color")
    );
    pty.resize(&ctx, 100, 30).await.expect("resize");
    pty.close().await.expect("close");
    b.close().await.expect("close");
}

#[test]
fn term_size_defaults_and_truncates_like_go() {
    assert_eq!(term_size(0, -1, 80, 24), (80, 24));
    assert_eq!(term_size(100, 30, 80, 24), (100, 30));
    assert_eq!(term_size(65537, 2, 80, 24), (1, 2));
}
