//! Step Into Run: attaching an interactive Nix/LazyVim/tmux PTY directly to a
//! chat run's microVM workspace, tracking human edits, reverting, and handing
//! control back to the persona. Port of `server/internal/runner/step_into_run.go`.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Router;
use chrono::Utc;
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::execution::Ctx;
use super::runner_lifecycle::Runner;
use super::sandbox_shared::RunPtyBackend;
use super::terminal_shared::{OpenDisplayFn, OpenPtyFn, terminal_router_with_display};
use super::worktree_sync::worktree_sync_router;
use crate::runs::chat::ChatMessageInput;
use crate::runs::chat_dev_session::{
    DevSessionEditedFile, HandBackPayload, MAX_HANDOFF_DIFF_BYTES, format_human_edits_handoff,
    parse_git_numstat_and_status,
};
use crate::runs::{self};
use crate::store::chat_dev_sessions::{
    self as qd, ClaimChatDevSessionActionRow, UpdateChatDevSessionStateParams,
};

/// Namespaces chat dev session ports away from workspace-level dev workspaces
/// and chat playgrounds inside the shared gateway port map (Go `chatDevPortKey`).
pub fn chat_dev_port_key(chat_id: Uuid) -> Uuid {
    Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!("vesper-chat-dev:{chat_id}").as_bytes(),
    )
}

/// Inspects `HEAD`, current branch, and uncommitted file changes inside a chat
/// run's microVM checkout.
async fn inspect_run_git(
    cancel: &CancellationToken,
    rb: &dyn RunPtyBackend,
    run_id: &str,
    repo_dir: &str,
) -> (String, String, Vec<DevSessionEditedFile>) {
    let head_sha = rb
        .exec_run_git(
            cancel,
            run_id,
            repo_dir,
            "git rev-parse HEAD 2>/dev/null || true",
        )
        .await
        .output
        .trim()
        .to_string();
    let branch = rb
        .exec_run_git(
            cancel,
            run_id,
            repo_dir,
            "git rev-parse --abbrev-ref HEAD 2>/dev/null || true",
        )
        .await
        .output
        .trim()
        .to_string();
    let numstat = rb
        .exec_run_git(
            cancel,
            run_id,
            repo_dir,
            "git diff --numstat 2>/dev/null || true",
        )
        .await
        .output;
    let porcelain = rb
        .exec_run_git(
            cancel,
            run_id,
            repo_dir,
            "git status --porcelain 2>/dev/null || true",
        )
        .await
        .output;
    let files = parse_git_numstat_and_status(&numstat, &porcelain);
    (head_sha, branch, files)
}

impl Runner {
    /// Clears stale Step Into Run PTY ports left over from an earlier runner
    /// process so the UI never tries to dial a dead port.
    pub async fn init_chat_dev_sessions(&self, ctx: &Ctx) {
        let Some(pb) = &self.caps.playground else {
            return;
        };
        let stack = pb.stack_name();
        if let Err(err) = qd::stop_stack_chat_dev_sessions(&self.pool, Some(&stack)).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "step into run: reset stack state");
        }
    }

    /// Claims one queued Step Into Run action or periodically refreshes
    /// attached sessions' live human-edit summaries (~every 3 s).
    pub async fn tick_chat_dev_session(self: &Arc<Self>, ctx: &Ctx) {
        if self.caps.run_pty.is_none() {
            return;
        }
        if self
            .chat_dev_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.wg.add();
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let stack = r.caps.playground.as_ref().map(|pb| pb.stack_name());
            match qd::claim_chat_dev_session_action(&r.pool, Some(&r.cfg.id), stack.as_deref())
                .await
            {
                Ok(Some(row)) => r.run_chat_dev_session_action(&ctx, row).await,
                Ok(None) => {
                    // Refresh live human-edit summaries for attached sessions every ~3s.
                    let now = Utc::now().timestamp();
                    let last = r.chat_dev_poll_at.load(Ordering::SeqCst);
                    if now - last >= 3
                        && r.chat_dev_poll_at
                            .compare_exchange(last, now, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        r.refresh_attached_chat_dev_sessions(&ctx, stack.as_deref())
                            .await;
                    }
                }
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(%err, "step into run: claim action");
                    }
                }
            }
            r.chat_dev_busy.store(false, Ordering::SeqCst);
            r.wg.done();
        });
    }

    async fn fail_chat_dev_session(&self, chat_id: Uuid, port_key: Uuid, msg: String) {
        self.release_chat_dev_port(port_key);
        if let Err(err) = qd::update_chat_dev_session_state(
            &self.pool,
            &UpdateChatDevSessionStateParams {
                chat_id,
                state: "error".to_string(),
                error: Some(msg),
                ..Default::default()
            },
        )
        .await
        {
            tracing::warn!(chat = %chat_id, %err, "step into run: save error state");
        }
    }

    /// Executes one claimed Step Into Run action (`attach`, `revert`,
    /// `hand_back`, or `detach`).
    pub async fn run_chat_dev_session_action(
        self: &Arc<Self>,
        ctx: &Ctx,
        row: ClaimChatDevSessionActionRow,
    ) {
        let Some(rb) = self.caps.run_pty.clone() else {
            return;
        };
        let action = row.claimed_action.as_deref().unwrap_or("");
        let port_key = chat_dev_port_key(row.chat_id);

        if action == "detach" {
            self.release_chat_dev_port(port_key);
            if let Err(err) = qd::update_chat_dev_session_state(
                &self.pool,
                &UpdateChatDevSessionStateParams {
                    chat_id: row.chat_id,
                    state: "stopped".to_string(),
                    ..Default::default()
                },
            )
            .await
            {
                tracing::warn!(chat = %row.chat_id, %err, "step into run: save detach state");
            }
            return;
        }

        let Some(run_uuid) = row.run_id else {
            self.fail_chat_dev_session(
                row.chat_id,
                port_key,
                "This chat has no active run microVM to attach to.".to_string(),
            )
            .await;
            return;
        };
        let run_id = run_uuid.to_string();

        match action {
            "attach" => {
                let (base_sha, branch, files) =
                    inspect_run_git(&ctx.cancel, rb.as_ref(), &run_id, &row.repo_dir).await;
                let files_json = serde_json::to_value(&files).unwrap_or_else(|_| json!([]));
                let Some(port) = self.acquire_chat_dev_port(port_key, &run_id, &row.repo_dir)
                else {
                    self.fail_chat_dev_session(
                        row.chat_id,
                        port_key,
                        "No free terminal port available in RUNNER_PLAYGROUND_PORTS.".to_string(),
                    )
                    .await;
                    return;
                };
                if let Err(err) = qd::update_chat_dev_session_state(
                    &self.pool,
                    &UpdateChatDevSessionStateParams {
                        chat_id: row.chat_id,
                        state: "attached".to_string(),
                        port: Some(i32::from(port)),
                        base_sha,
                        branch,
                        inc_checkpoint: true,
                        edited_files: Some(files_json),
                        ..Default::default()
                    },
                )
                .await
                {
                    tracing::warn!(chat = %row.chat_id, %err, "step into run: save attached state");
                }
            }

            "revert" => {
                let script = "git checkout -- . 2>/dev/null || true; git clean -fd -e .vesper-run 2>/dev/null || true";
                let res = rb
                    .exec_run_git(&ctx.cancel, &run_id, &row.repo_dir, script)
                    .await;
                if res.error.is_some() || res.code != 0 {
                    let err_str = res
                        .error
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "<nil>".to_string());
                    self.fail_chat_dev_session(
                        row.chat_id,
                        port_key,
                        format!("Could not revert edits: {err_str} {}", res.output.trim()),
                    )
                    .await;
                    return;
                }
                let (_, branch, files) =
                    inspect_run_git(&ctx.cancel, rb.as_ref(), &run_id, &row.repo_dir).await;
                let files_json = serde_json::to_value(&files).unwrap_or_else(|_| json!([]));
                let port = row.port.or_else(|| {
                    self.acquire_chat_dev_port(port_key, &run_id, &row.repo_dir)
                        .map(i32::from)
                });
                if let Err(err) = qd::update_chat_dev_session_state(
                    &self.pool,
                    &UpdateChatDevSessionStateParams {
                        chat_id: row.chat_id,
                        state: "attached".to_string(),
                        port,
                        branch,
                        edited_files: Some(files_json),
                        ..Default::default()
                    },
                )
                .await
                {
                    tracing::warn!(chat = %row.chat_id, %err, "step into run: save post-revert state");
                }
            }

            "hand_back" => {
                let payload: HandBackPayload =
                    serde_json::from_value(row.action_payload).unwrap_or_default();
                let (_, branch, files) =
                    inspect_run_git(&ctx.cancel, rb.as_ref(), &run_id, &row.repo_dir).await;
                let mut diff_out = rb
                    .exec_run_git(&ctx.cancel, &run_id, &row.repo_dir, "git diff --no-color")
                    .await
                    .output;
                if diff_out.len() > MAX_HANDOFF_DIFF_BYTES {
                    let mut end = MAX_HANDOFF_DIFF_BYTES;
                    while end > 0 && !diff_out.is_char_boundary(end) {
                        end -= 1;
                    }
                    diff_out.truncate(end);
                    diff_out.push_str("\n... [diff truncated]\n");
                }
                let files_json = serde_json::to_value(&files).unwrap_or_else(|_| json!([]));
                self.release_chat_dev_port(port_key);

                if let Err(err) = qd::update_chat_dev_session_state(
                    &self.pool,
                    &UpdateChatDevSessionStateParams {
                        chat_id: row.chat_id,
                        state: "stopped".to_string(),
                        branch,
                        edited_files: Some(files_json),
                        last_handoff_diff: Some(diff_out.clone()),
                        mark_handoff: true,
                        ..Default::default()
                    },
                )
                .await
                {
                    tracing::warn!(chat = %row.chat_id, %err, "step into run: save hand_back state");
                }

                // Resume the chat turn cleanly with the human handoff summary when requested.
                if !payload.message.is_empty() || payload.run_gates || !files.is_empty() {
                    let body = format_human_edits_handoff(
                        &row.base_sha,
                        &files,
                        &diff_out,
                        &payload.message,
                        payload.run_gates,
                    );
                    let svc = runs::Service::new(self.pool.clone());
                    if let Err(err) = svc
                        .post_chat_message(
                            row.workspace_id,
                            row.user_id,
                            row.chat_id,
                            ChatMessageInput {
                                body,
                                ..ChatMessageInput::default()
                            },
                        )
                        .await
                    {
                        tracing::warn!(
                            chat = %row.chat_id,
                            %err,
                            "step into run: resume chat after hand_back"
                        );
                    }
                }
            }

            _ => {}
        }
    }

    async fn refresh_attached_chat_dev_sessions(&self, ctx: &Ctx, stack: Option<&str>) {
        let Some(rb) = self.caps.run_pty.clone() else {
            return;
        };
        let Ok(rows) = qd::list_attached_chat_dev_sessions(&self.pool, stack).await else {
            return;
        };
        for row in rows {
            let Some(run_uuid) = row.run_id else {
                continue;
            };
            let run_id = run_uuid.to_string();
            let (_, branch, files) =
                inspect_run_git(&ctx.cancel, rb.as_ref(), &run_id, &row.repo_dir).await;
            let files_json = serde_json::to_value(&files).unwrap_or_else(|_| json!([]));
            if files_json == row.edited_files && (branch.is_empty() || branch == row.branch) {
                continue;
            }
            if let Err(err) =
                qd::update_chat_dev_session_edits(&self.pool, row.chat_id, &files_json, &branch)
                    .await
                && !ctx.is_cancelled()
            {
                tracing::warn!(chat = %row.chat_id, %err, "step into run: refresh edits");
            }
        }
    }

    fn acquire_chat_dev_port(
        self: &Arc<Self>,
        port_key: Uuid,
        run_id: &str,
        repo_dir: &str,
    ) -> Option<u16> {
        let handler = self.chat_dev_session_handler(run_id.to_string(), repo_dir.to_string());
        if let Some(ports) = &self.terminal_ports {
            return ports.assign_port(port_key, handler);
        }
        self.playground_host()?.acquire_port(port_key, handler)
    }

    fn release_chat_dev_port(&self, port_key: Uuid) {
        if let Some(ports) = &self.terminal_ports {
            ports.release_port(port_key);
        } else if let Some(host) = self.playground_host() {
            host.release_port(port_key);
        }
    }

    /// HTTP/WebSocket router for a chat run's Step Into Run terminal (`/ws`),
    /// lazy live GUI (`/display` directly against the active run VM), and live
    /// bidirectional worktree sync (`/sync/*`).
    pub fn chat_dev_session_handler(self: &Arc<Self>, run_id: String, repo_dir: String) -> Router {
        let r = Arc::clone(self);
        let pty_run_id = run_id.clone();
        let pty_repo_dir = repo_dir.clone();
        let open_pty: OpenPtyFn = Arc::new(move |cancel, cols, rows| {
            let r = Arc::clone(&r);
            let run_id = pty_run_id.clone();
            let repo_dir = pty_repo_dir.clone();
            Box::pin(async move {
                let rb = r
                    .caps
                    .run_pty
                    .as_ref()
                    .ok_or_else(|| io::Error::other("run PTY backend unavailable"))?;
                rb.open_run_pty(&cancel, &run_id, &repo_dir, cols, rows)
                    .await
            })
        });
        let rd = Arc::clone(self);
        let disp_run_id = run_id.clone();
        let open_display: OpenDisplayFn = Arc::new(move |cancel| {
            let r = Arc::clone(&rd);
            let run_id = disp_run_id.clone();
            Box::pin(async move {
                let rb = r
                    .caps
                    .run_pty
                    .as_ref()
                    .ok_or_else(|| io::Error::other("run display backend unavailable"))?;
                rb.open_run_display_stream(&cancel, &run_id, 1280, 800, 200)
                    .await
            })
        });
        let mut router = terminal_router_with_display(
            self.cfg.playgrounds.origins.clone(),
            self.terminal_auth.clone(),
            "[vesper] failed to attach run microVM terminal: ",
            open_pty,
            Some(open_display),
        );
        if let Some(rb) = self.caps.run_pty.clone() {
            router = router.merge(worktree_sync_router(
                rb,
                run_id,
                repo_dir,
                self.cfg.playgrounds.origins.clone(),
                self.terminal_auth.clone(),
            ));
        }
        router
    }
}

#[cfg(test)]
#[path = "step_into_run_tests.rs"]
mod tests;
