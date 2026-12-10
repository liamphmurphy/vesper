use tokio::io::AsyncReadExt;
use vesper_guest_proto::{ExecExit, OP_EXEC_START, OP_READ_FILE, OP_WALK_DIR, ReadFileReq};

use super::*;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};
use crate::microvm::MemDriver;

fn backend(drv: MemDriver) -> (MicroVm, tempfile::TempDir) {
    let tmp = tempfile::tempdir().expect("tempdir");
    (MicroVm::new(test_cfg(Arc::new(drv), tmp.path())), tmp)
}

#[test]
fn clean_cli_stderr_keeps_last_carriage_segment() {
    assert_eq!(clean_cli_stderr(" a\n\nspin\rdone \n\r\nb"), "a; done; b");
    assert_eq!(clean_cli_stderr(""), "");
}

#[tokio::test]
async fn login_merges_output_and_reads_files() {
    let drv = scripted_driver(|op, payload| {
        let mut r = GuestReply::ok();
        match op {
            OP_EXEC_START => {
                r.stdout = b"open https://claude.ai/x\n".to_vec();
                r.stderr = b"warn\n".to_vec();
                r.exit = Some(ExecExit {
                    code: 3,
                    ..ExecExit::default()
                });
            }
            OP_READ_FILE => {
                let req: ReadFileReq = serde_json::from_str(payload).expect("read req");
                r.stdout = req.path.into_bytes();
            }
            _ => {}
        }
        r
    });
    let (b, _tmp) = backend(drv);
    let ctx = CancellationToken::new();
    let p = b
        .start_login(
            &ctx,
            LoginSpec {
                argv: vec!["claude".into(), "setup-token".into()],
                ..LoginSpec::default()
            },
        )
        .await
        .expect("login");
    assert!(p.take_input().is_none(), "no stdin without a TTY");
    let mut out = String::new();
    p.take_output()
        .expect("output")
        .read_to_string(&mut out)
        .await
        .expect("read");
    assert!(
        out.contains("https://claude.ai/x") && out.contains("warn"),
        "{out:?}"
    );
    assert_eq!(p.wait().await.expect("wait"), 3);
    // A relative path is the home's; an absolute one is cleaned.
    assert_eq!(
        p.read_file(&ctx, ".claude/x.json").await.expect("read"),
        b"/home/node/.claude/x.json"
    );
    assert_eq!(
        p.read_file(&ctx, "/tmp/../etc/y").await.expect("read"),
        b"/etc/y"
    );
    p.close().await;
    p.close().await;
}

#[tokio::test]
async fn login_tty_gets_an_input_and_term() {
    let reqs = Arc::new(StdMutex::new(Vec::<ExecReq>::new()));
    let r2 = reqs.clone();
    let drv = scripted_driver(move |op, payload| {
        if op == OP_EXEC_START {
            r2.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(serde_json::from_str(payload).expect("exec req"));
        }
        GuestReply::ok()
    });
    let (b, _tmp) = backend(drv);
    let ctx = CancellationToken::new();
    let p = b
        .start_login(
            &ctx,
            LoginSpec {
                argv: vec!["x".into()],
                tty: true,
                ..LoginSpec::default()
            },
        )
        .await
        .expect("login");
    assert!(p.take_input().is_some());
    let got = reqs.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(
        got[0].env.get("TERM").map(String::as_str),
        Some("xterm-256color")
    );
    assert!((got[0].tty, got[0].rows, got[0].cols, got[0].uid) == (true, 24, 120, 1000));
    p.close().await;
}

#[tokio::test]
async fn home_files_are_filtered() {
    let drv = scripted_driver(|op, payload| {
        let mut r = GuestReply::ok();
        match op {
            OP_WALK_DIR => {
                let e = |rel: &str, size: i64, is_dir: bool| vesper_guest_proto::DirEntry {
                    rel: rel.into(),
                    is_dir,
                    size,
                    ..Default::default()
                };
                r.v = Some(
                    serde_json::to_value(vesper_guest_proto::WalkDirResp {
                        entries: vec![
                            e(".gemini", 0, true),
                            e(".gemini/oauth.json", 5, false),
                            e("big.bin", 99, false),
                        ],
                    })
                    .expect("resp"),
                );
            }
            OP_READ_FILE => {
                let req: ReadFileReq = serde_json::from_str(payload).expect("read req");
                r.stdout = req.path.into_bytes();
            }
            _ => {}
        }
        r
    });
    let (b, _tmp) = backend(drv);
    let ctx = CancellationToken::new();
    let p = b
        .start_login(
            &ctx,
            LoginSpec {
                argv: vec!["agy".into()],
                ..LoginSpec::default()
            },
        )
        .await
        .expect("login");
    let proc = p.home_files_reader().expect("agy login reads home files");
    let got = proc
        .read_home_files(&ctx, &|rel, size| {
            rel.starts_with(".gemini/") && size <= 12 << 10
        })
        .await
        .expect("files");
    assert_eq!(got.len(), 1);
    assert_eq!(got[".gemini/oauth.json"], b"/home/node/.gemini/oauth.json");
}

#[tokio::test]
async fn list_models_reads_the_cli_output_in_a_throwaway_vm() {
    let drv = Arc::new(scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stdout = b"gemini-4-carbon Gemini 4 Carbon\n".to_vec();
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv.clone(), tmp.path()));
    let models = b
        .list_models(&CancellationToken::new(), HARNESS_ANTIGRAVITY, "", "scope")
        .await
        .expect("models");
    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(models[0].id, "gemini-4-carbon");
    // A utility VM boots with only the agent image, and is stopped after.
    let cfgs = drv.configs();
    assert_eq!(cfgs.len(), 1);
    assert_eq!(cfgs[0].drives.len(), 1);
    assert!(cfgs[0].drives[0].read_only);
    assert!(drv.vms()[0].stopped());
    assert!(
        b.list_models(&CancellationToken::new(), "nope", "", "")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn list_models_failure_carries_the_cli_stderr() {
    let drv = scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stderr = b"not logged in\r\nplease sign in\n".to_vec();
            r.exit = Some(ExecExit {
                code: 1,
                ..ExecExit::default()
            });
        }
        r
    });
    let (b, _tmp) = backend(drv);
    // Codex speaks JSON over stdin/stdout; an empty stdout is a failed listing.
    let err = b
        .list_models(&CancellationToken::new(), HARNESS_CODEX, "", "scope")
        .await
        .expect_err("fails");
    assert!(
        err.ends_with(": not logged in; please sign in") || err.contains("please sign in"),
        "{err}"
    );
}

#[tokio::test]
async fn microvm_implements_usage_prober_and_model_lister_traits() {
    use super::super::execution::Ctx;
    use super::super::model_listings::ModelLister;
    use super::super::usage_checks::UsageProber;

    let usage_line = concat!(
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"usage","response":"#,
        r#"{"subscription_type":"max","rate_limits_available":true,"rate_limits":{"five_hour":{"utilization":42.5,"resets_at":"2026-12-10T00:00:00Z"}}}}}"#,
        "\n"
    );
    let drv = Arc::new(scripted_driver(move |op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stdout = usage_line.as_bytes().to_vec();
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv.clone(), tmp.path()));
    let prober: &dyn UsageProber = &b;
    let ctx = Ctx::default();
    let snap = prober
        .probe_usage(&ctx, "claim-1", HARNESS_CLAUDE_CODE, "", "scope")
        .await
        .expect("probe_usage via trait");
    assert!(snap.available);
    assert_eq!(snap.plan, "max");
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(snap.windows[0].id, "five_hour");
    assert_eq!(snap.windows[0].used_percent, 42.5);
    assert!(drv.vms()[0].stopped());

    // Also verify ModelLister trait dispatch.
    let drv2 = Arc::new(scripted_driver(|op, _| {
        let mut r = GuestReply::ok();
        if op == OP_EXEC_START {
            r.stdout = b"gemini-4-carbon Gemini 4 Carbon\n".to_vec();
        }
        r
    }));
    let tmp2 = tempfile::tempdir().expect("tempdir");
    let b2 = MicroVm::new(test_cfg(drv2.clone(), tmp2.path()));
    let lister: &dyn ModelLister = &b2;
    let models = lister
        .list_models(&ctx, "claim-2", HARNESS_ANTIGRAVITY, "", "scope")
        .await
        .expect("list_models via trait");
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gemini-4-carbon");
    assert!(drv2.vms()[0].stopped());
}
