//! Ports of Go's `process_hangs_test.go`, plus a check of the test
//! harness's own process environment.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::claude::ClaudeCode;
use vesper_harness::core::{Turn, Workspace};

use crate::engine::backend::{ExecSpec, Process, ProcessReader, ProcessWriter};
use crate::engine::execution::Ctx;
use crate::engine::runner_lifecycle::RunCtx;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};

/// A chat's run, loaded as a turn would see it.
async fn chat_run(e: &Env) -> RunCtx {
    let input = ChatInput {
        title: "Hangs".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    e.runner
        .load(chat.current_run_id.expect("chat run"))
        .await
        .unwrap()
}

async fn start(e: &Env, run_id: Uuid, argv: &[&str]) -> Arc<dyn Process> {
    let b = &e.runner.backend;
    let ctx = CancellationToken::new();
    b.ensure_workspace(&ctx, &run_id.to_string()).await.unwrap();
    let spec = ExecSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    Arc::from(b.start(&ctx, &run_id.to_string(), spec).await.unwrap())
}

// The fake backend's processes see only this test's PATH, whose harness CLIs
// are the fake, and its own variables.
#[tokio::test]
async fn harness_processes_see_the_tests_environment() {
    let Some(e) = setup().await else { return };
    e.setenv("FAKE_HARNESS_MODE", "chat");
    let p = start(
        &e,
        Uuid::new_v4(),
        &[
            "sh",
            "-c",
            r#"printf '%s\n' "$FAKE_HARNESS_MODE"; command -v claude"#,
        ],
    )
    .await;
    let mut out = String::new();
    p.take_stdout()
        .unwrap()
        .read_to_string(&mut out)
        .await
        .unwrap();
    assert_eq!(p.wait().await.unwrap(), 0);
    let claude = e.dir.path().join("claude");
    assert_eq!(out, format!("chat\n{}\n", claude.display()));
    e.finish().await;
}

#[tokio::test]
async fn oversized_harness_line_fails_without_blocking_writer() {
    let Some(e) = setup().await else { return };
    let c = chat_run(&e).await;
    let (sh, ws, turn, env) = (
        ClaudeCode::default(),
        Workspace::default(),
        Turn::default(),
        HashMap::new(),
    );
    for (stream, command) in [
        ("stderr", "head -c 6291456 /dev/zero >&2"),
        ("stdout", "head -c 34603008 /dev/zero"),
    ] {
        let p = start(&e, Uuid::new_v4(), &["sh", "-c", command]).await;
        let ctx = Ctx::new(CancellationToken::new());
        let session = e.runner.run_session(
            &ctx,
            &c,
            &sh,
            Arc::clone(&p),
            &ws,
            &turn,
            &env,
            Duration::ZERO,
            None,
            None,
            None,
            false,
        );
        let out = match tokio::time::timeout(Duration::from_secs(2), session).await {
            Ok(out) => out,
            Err(_) => {
                let _ = p.kill();
                panic!("oversized {stream} line stopped draining without stopping the process");
            }
        };
        let _ = p.kill();
        assert!(
            out.err.as_deref().is_some_and(|err| err.contains(stream)),
            "oversized {stream} returned {:?}, want a stream error",
            out.err
        );
    }
    e.finish().await;
}

/// A process that runs until it's killed (Go's `heldProcess`).
struct HeldProcess {
    killed: CancellationToken,
}

impl Process for HeldProcess {
    fn take_stdin(&self) -> Option<ProcessWriter> {
        Some(Box::new(tokio::io::sink()))
    }
    fn take_stdout(&self) -> Option<ProcessReader> {
        Some(Box::new(tokio::io::empty()))
    }
    fn take_stderr(&self) -> Option<ProcessReader> {
        Some(Box::new(tokio::io::empty()))
    }
    fn interrupt(&self) -> io::Result<()> {
        Ok(())
    }
    fn kill(&self) -> io::Result<()> {
        self.killed.cancel();
        Ok(())
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async move {
            self.killed.cancelled().await;
            Ok(137)
        })
    }
}

#[tokio::test]
async fn watchdog_stops_process_while_database_is_blocked() {
    for runtime in [false, true] {
        let Some(e) = setup().await else { return };
        let c = chat_run(&e).await;
        let mut tx = e.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE runs IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let ctx = Ctx::new(CancellationToken::new());
        let p = Arc::new(HeldProcess {
            killed: CancellationToken::new(),
        });
        let remaining = if runtime {
            Duration::from_millis(1500)
        } else {
            Duration::ZERO
        };
        let session = {
            let r = Arc::clone(&e.runner);
            let ctx = ctx.clone();
            let c = c.clone();
            let p: Arc<dyn Process> = p.clone();
            tokio::spawn(async move {
                r.run_session(
                    &ctx,
                    &c,
                    &ClaudeCode::default(),
                    p,
                    &Workspace::default(),
                    &Turn::default(),
                    &HashMap::new(),
                    remaining,
                    None,
                    None,
                    None,
                    false,
                )
                .await;
            })
        };
        // The supervisor's run poll (GetRun) waits on the lock.
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                 WHERE datname=current_database()
                 AND query LIKE '%chat_tool_names FROM runs WHERE id = $1 AND workspace_id = $2%'
                 AND cardinality(pg_blocking_pids(pid))>0)",
            )
            .fetch_one(&e.pool)
            .await
            .unwrap();
            if blocked {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "watchdog did not query the database"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if !runtime {
            ctx.cancel.cancel();
        }
        let wait = remaining + Duration::from_secs(1);
        let finished = tokio::time::timeout(wait, session).await;
        tx.rollback().await.unwrap();
        p.kill().unwrap();
        ctx.cancel.cancel();
        assert!(
            finished.is_ok(),
            "database wait blocked process cancellation ({})",
            if runtime { "runtime" } else { "shutdown" }
        );
        e.finish().await;
    }
}
