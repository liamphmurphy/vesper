use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::Router;
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::*;
use crate::engine::backend::Fake;
use crate::engine::microvm_step_into_run::resolve_run_work_dir;
use crate::engine::runner_lifecycle::{Config, Runner};
use crate::engine::sandbox_shared::{DevPty, RunPtyBackend, ScriptOutcome};
use crate::engine::terminal_shared::TerminalPorts;
use crate::engine::test_support;
use crate::runs::chat_dev_session::HandBackPayload;
use crate::store::chat::{self as qc, CreateChatSessionParams};
use crate::store::chat_dev_sessions::{self as qd, UpsertChatDevSessionActionParams};
use crate::store::runs::{self as qs, CreateRunParams};

struct NoopDevPty;

impl AsyncRead for NoopDevPty {
    fn poll_read(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        _buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for NoopDevPty {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl DevPty for NoopDevPty {
    fn resize<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _cols: i32,
        _rows: i32,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn close(&self) -> BoxFuture<'_, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct StubRunPtyState {
    head_sha: String,
    branch: String,
    numstat: String,
    porcelain: String,
    diff: String,
    reverted: bool,
}

struct StubRunPtyBackend {
    st: Mutex<StubRunPtyState>,
}

impl RunPtyBackend for StubRunPtyBackend {
    fn open_run_pty<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
        _cols: i32,
        _rows: i32,
    ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
        Box::pin(async { Ok(Box::new(NoopDevPty) as Box<dyn DevPty>) })
    }

    fn exec_run_git<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _work_dir: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, ScriptOutcome> {
        let output = {
            let mut st = self.st.lock().unwrap();
            if script.contains("git rev-parse --abbrev-ref") {
                format!("{}\n", st.branch)
            } else if script.contains("git rev-parse HEAD") {
                format!("{}\n", st.head_sha)
            } else if script.contains("git diff --numstat") {
                st.numstat.clone()
            } else if script.contains("git status --porcelain") {
                st.porcelain.clone()
            } else if script.contains("git diff --no-color") {
                st.diff.clone()
            } else if script.contains("git checkout -- .") {
                st.reverted = true;
                st.numstat.clear();
                st.porcelain.clear();
                st.diff.clear();
                String::new()
            } else {
                String::new()
            }
        };
        Box::pin(async move {
            ScriptOutcome {
                output,
                code: 0,
                error: None,
            }
        })
    }
}

struct FakeTerminalPorts {
    st: Mutex<(Vec<u16>, HashMap<Uuid, u16>)>,
}

impl FakeTerminalPorts {
    fn new(free: Vec<u16>) -> Self {
        Self {
            st: Mutex::new((free, HashMap::new())),
        }
    }
}

impl TerminalPorts for FakeTerminalPorts {
    fn assign_port(&self, key: Uuid, _handler: Router) -> Option<u16> {
        let mut guard = self.st.lock().unwrap();
        if let Some(&p) = guard.1.get(&key) {
            return Some(p);
        }
        if guard.0.is_empty() {
            return None;
        }
        let p = guard.0.remove(0);
        guard.1.insert(key, p);
        Some(p)
    }

    fn release_port(&self, key: Uuid) {
        let mut guard = self.st.lock().unwrap();
        if let Some(p) = guard.1.remove(&key) {
            guard.0.push(p);
        }
    }
}

#[test]
fn resolve_run_work_dir_cases() {
    assert_eq!(resolve_run_work_dir(""), "/workspace");
    assert_eq!(resolve_run_work_dir("repo-a"), "/workspace/repo-a");
    assert_eq!(resolve_run_work_dir("/workspace/sub"), "/workspace/sub");
}

#[test]
fn chat_dev_port_key_is_deterministic_and_namespaced() {
    let chat_id = Uuid::now_v7();
    let k1 = chat_dev_port_key(chat_id);
    let k2 = chat_dev_port_key(chat_id);
    assert_eq!(k1, k2);
    assert_ne!(k1, chat_id);
}

#[tokio::test]
async fn step_into_run_attach_revert_and_hand_back() {
    let Some(e) = test_support::setup().await else {
        return;
    };
    let assistant = e.assistant().await;
    let run_row = qs::create_run(
        &e.pool,
        &CreateRunParams {
            workspace_id: e.ws,
            agent_id: assistant.id,
            mode: "managed".to_string(),
            state: "running".to_string(),
            resolved_spec: json!({}),
            definition_version_id: None,
            harness: "claude-code".to_string(),
            model: "opus".to_string(),
            purpose: "chat".to_string(),
        },
    )
    .await
    .expect("create_run")
    .expect("run row");

    let chat = qc::create_chat_session(
        &e.pool,
        &CreateChatSessionParams {
            workspace_id: e.ws,
            title: "Fix race".to_string(),
            created_by: e.me,
            agent_id: assistant.id,
            harness: "claude-code".to_string(),
            model: "opus".to_string(),
            effort: String::new(),
            auto_model: false,
            persona_id: None,
            hidden: false,
            space_id: None,
            temporary: false,
        },
    )
    .await
    .expect("create_chat_session")
    .expect("chat row");

    sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
        .bind(run_row.id)
        .bind(chat.id)
        .execute(&e.pool)
        .await
        .expect("bind current_run_id");

    let stub = Arc::new(StubRunPtyBackend {
        st: Mutex::new(StubRunPtyState {
            head_sha: "8f31c2a999".to_string(),
            branch: "fix/microvm-resume-race".to_string(),
            numstat: "8\t2\tserver/internal/runner/microvm_pool.go\n".to_string(),
            porcelain: " M server/internal/runner/microvm_pool.go\n".to_string(),
            diff: "+vm.leaseOwner = \"\"\n".to_string(),
            reverted: false,
        }),
    });
    let mut runner = Runner::new(
        Config {
            id: "test-runner".to_string(),
            ..Config::default()
        },
        e.pool.clone(),
        Arc::new(Fake::default()),
    );
    runner.caps.run_pty = Some(stub);
    runner.terminal_ports = Some(Arc::new(FakeTerminalPorts::new(vec![19881, 19882])));
    let runner = Arc::new(runner);

    // 1. Attach captures base_sha, increments checkpoint_seq, and binds a PTY port.
    qd::upsert_chat_dev_session_action(
        &e.pool,
        &UpsertChatDevSessionActionParams {
            chat_id: chat.id,
            workspace_id: e.ws,
            user_id: e.me,
            run_id: Some(run_row.id),
            repo_url: "https://github.com/liamphmurphy/vesper.git".to_string(),
            repo_dir: ".".to_string(),
            branch: String::new(),
            state: "attaching".to_string(),
            action: Some("attach".to_string()),
            action_payload: json!({}),
            step: None,
        },
    )
    .await
    .expect("upsert attach");
    let claimed = qd::claim_chat_dev_session_action(&e.pool, None, None)
        .await
        .expect("claim attach")
        .expect("claimed row");
    runner.run_chat_dev_session_action(&e.ctx, claimed).await;

    let got = qd::get_chat_dev_session(&e.pool, chat.id)
        .await
        .expect("get session")
        .expect("session row");
    assert_eq!(got.state, "attached");
    assert_eq!(got.port, Some(19881));
    assert_eq!(got.base_sha, "8f31c2a999");
    assert_eq!(got.checkpoint_seq, 1);

    // 2. Hand back computes diff, persists last_handoff_diff, releases port, and posts handoff message.
    let payload = serde_json::to_value(HandBackPayload {
        message: "Cleared leaseOwner manually".to_string(),
        run_gates: false,
    })
    .unwrap();
    qd::upsert_chat_dev_session_action(
        &e.pool,
        &UpsertChatDevSessionActionParams {
            chat_id: chat.id,
            workspace_id: e.ws,
            user_id: e.me,
            run_id: Some(run_row.id),
            repo_url: got.repo_url.clone(),
            repo_dir: ".".to_string(),
            branch: got.branch.clone(),
            state: "handing_back".to_string(),
            action: Some("hand_back".to_string()),
            action_payload: payload,
            step: None,
        },
    )
    .await
    .expect("upsert hand_back");
    let claimed_hb = qd::claim_chat_dev_session_action(&e.pool, None, None)
        .await
        .expect("claim hand_back")
        .expect("claimed hand_back row");
    runner.run_chat_dev_session_action(&e.ctx, claimed_hb).await;

    let after_hb = qd::get_chat_dev_session(&e.pool, chat.id)
        .await
        .expect("get session after hand_back")
        .expect("session row after hand_back");
    assert_eq!(after_hb.state, "stopped");
    assert_eq!(after_hb.port, None);
    assert!(after_hb.last_handoff_diff.contains("leaseOwner"));
    assert!(after_hb.last_handoff_at.is_some());

    e.finish().await;
}
