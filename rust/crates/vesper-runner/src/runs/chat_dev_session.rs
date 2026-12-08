//! Port of `server/internal/runs/chat_dev_session.go`: Step Into Run, the
//! person co-editing a chat run's microVM workspace through `/dev`, and
//! handing control back to the persona.

use std::collections::HashMap;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{lock_chat, one};
use super::chat_interrupt::stop_chat_turn;
use super::chat_personas::read_own_chat;
use crate::store::chat::bump_chat_revision;
use crate::store::chat_dev_sessions::{
    self as qd, UpsertChatDevSessionActionParams, get_chat_dev_session,
};
use crate::store::code_review::chat_code_reviews;
use crate::store::models::{ChatDevSession, ChatSession};
use crate::store::repositories::chat_repositories;

pub const MAX_HANDOFF_DIFF_BYTES: usize = 64 << 10;
const MAX_HAND_BACK_NOTE_RUNES: usize = 8000;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Summarizes one file modified by the person while stepped into a chat
/// run's microVM workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevSessionEditedFile {
    pub path: String,
    pub additions: i64,
    pub deletions: i64,
    /// added, modified, deleted, untracked
    pub status: String,
}

/// Combines the persisted `chat_dev_sessions` row (if any) with whether the
/// chat currently has a run or attached repository that Step Into Run can
/// mount.
#[derive(Clone, Debug)]
pub struct DevSessionView {
    pub session: ChatDevSession,
    pub available: bool,
    pub has_row: bool,
}

/// Configures handing control back from /dev to the persona.
#[derive(Clone, Debug, Default)]
pub struct HandBackInput {
    pub message: String,
    pub revert: bool,
    pub run_gates: bool,
}

/// Persisted in `chat_dev_sessions.action_payload` for the runner worker to
/// consume when executing hand_back or revert.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandBackPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub run_gates: bool,
}

/// Decodes the JSONB `edited_files` array safely.
pub fn parse_dev_session_edited_files(raw: &Value) -> Vec<DevSessionEditedFile> {
    match serde_json::from_value::<Option<Vec<DevSessionEditedFile>>>(raw.clone()) {
        Ok(Some(out)) => out,
        _ => Vec::new(),
    }
}

/// The entry for `p`, created as modified in first-seen order.
fn ensure<'a>(
    by_path: &'a mut HashMap<String, DevSessionEditedFile>,
    order: &mut Vec<String>,
    p: &str,
) -> &'a mut DevSessionEditedFile {
    by_path.entry(p.to_owned()).or_insert_with(|| {
        order.push(p.to_owned());
        DevSessionEditedFile {
            path: p.to_owned(),
            status: "modified".to_owned(),
            ..DevSessionEditedFile::default()
        }
    })
}

/// Builds a deterministic list of human-edited files from
/// `git diff --numstat` and `git status --porcelain` outputs.
pub fn parse_git_numstat_and_status(numstat: &str, porcelain: &str) -> Vec<DevSessionEditedFile> {
    let mut by_path: HashMap<String, DevSessionEditedFile> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for line in numstat.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        // Binary files report "-"; Go's `Atoi` error is ignored, giving 0.
        let add = parts[0].parse::<i64>().unwrap_or(0);
        let del = parts[1].parse::<i64>().unwrap_or(0);
        let p = parts[parts.len() - 1].trim();
        if p.is_empty() {
            continue;
        }
        let f = ensure(&mut by_path, &mut order, p);
        f.additions += add;
        f.deletions += del;
    }
    for raw in porcelain.split('\n') {
        if raw.len() < 4 {
            continue;
        }
        // Byte slices like Go; a split inside a character is replaced.
        let rb = raw.as_bytes();
        let code = String::from_utf8_lossy(&rb[..2]).into_owned();
        let mut p = String::from_utf8_lossy(&rb[3..]).trim().to_owned();
        if let Some(idx) = p.find(" -> ") {
            p = p[idx + 4..].trim().to_owned();
        }
        let p = p.trim_matches('"');
        if p.is_empty() || p.starts_with(".vesper-run/") {
            continue;
        }
        let f = ensure(&mut by_path, &mut order, p);
        f.status = if code == "??" {
            "untracked"
        } else if code.contains('A') {
            "added"
        } else if code.contains('D') {
            "deleted"
        } else {
            "modified"
        }
        .to_owned();
    }
    order
        .into_iter()
        .filter_map(|p| by_path.remove(&p))
        .collect()
}

/// Produces the concise, vendor-agnostic handoff message posted to the chat
/// when the person hands back from Step Into Run.
pub fn format_human_edits_handoff(
    base_sha: &str,
    files: &[DevSessionEditedFile],
    diff: &str,
    user_note: &str,
    run_gates: bool,
) -> String {
    let mut b = String::new();
    let short_sha: String = if base_sha.len() > 7 {
        base_sha.chars().take(7).collect()
    } else {
        base_sha.to_owned()
    };
    if !short_sha.is_empty() {
        b.push_str(&format!(
            "[Handed back from Step Into Run (/dev) · base {short_sha}]\n"
        ));
    } else {
        b.push_str("[Handed back from Step Into Run (/dev)]\n");
    }
    if !files.is_empty() {
        let (mut adds, mut dels) = (0, 0);
        let mut names = Vec::with_capacity(files.len());
        for f in files {
            adds += f.additions;
            dels += f.deletions;
            names.push(format!("`{}` (+{} −{})", f.path, f.additions, f.deletions));
        }
        b.push_str(&format!(
            "Manual edits synced ({} files, +{adds} −{dels}): {}\n",
            files.len(),
            names.join(", ")
        ));
        b.push_str(
            "Call `sync_workspace_edits` if you need the full unified diff before editing further.\n",
        );
    } else {
        b.push_str("No uncommitted file edits were made in `/dev`.\n");
    }
    let note = user_note.trim();
    if !note.is_empty() {
        b.push('\n');
        b.push_str(note);
    }
    if run_gates {
        b.push_str("\n\nPlease commit any remaining changes and run `run_pr_gates` to verify.");
    }
    if !files.is_empty() && !diff.trim().is_empty() && diff.len() <= 4000 {
        b.push_str("\n\n```diff\n");
        b.push_str(diff.trim_end_matches('\n'));
        b.push_str("\n```");
    }
    b.trim().to_owned()
}

/// The repository checkout a chat's dev session mounts: its URL, directory,
/// the code-review branch, and whether Step Into Run is available.
struct DevTarget {
    repo_url: String,
    repo_dir: String,
    branch: String,
    available: bool,
}

async fn resolve_chat_dev_target(
    conn: &mut PgConnection,
    chat: &ChatSession,
    requested_repo: &str,
) -> Result<DevTarget, AppError> {
    let repos = chat_repositories(&mut *conn, chat.id).await.map_err(db)?;
    let requested_repo = requested_repo.trim();
    let mut chosen = None;
    if !requested_repo.is_empty() {
        chosen = repos.iter().find(|r| r.repo_url == requested_repo);
    }
    if chosen.is_none()
        && let Some(url) = chat.repo_url.as_deref().filter(|u| !u.is_empty())
    {
        chosen = repos.iter().find(|r| r.repo_url == url);
    }
    if chosen.is_none() {
        chosen = repos.first();
    }
    let (repo_url, repo_dir) = if let Some(c) = chosen {
        (c.repo_url.clone(), c.directory.clone())
    } else if let Some(u) = &chat.repo_url {
        (u.clone(), String::new())
    } else {
        (String::new(), String::new())
    };
    let mut branch = String::new();
    // Go ignores the review lookup's error.
    if let Ok(reviews) = chat_code_reviews(&mut *conn, chat.id).await {
        for cr in reviews {
            if (repo_url.is_empty() || cr.repo_url == repo_url)
                && let Some(b) = cr.branch.as_deref().filter(|b| !b.is_empty())
            {
                branch = b.to_owned();
                break;
            }
        }
    }
    let available =
        chat.current_run_id.is_some() && !chat.archived && chat.parent_chat_id.is_none();
    Ok(DevTarget {
        repo_url,
        repo_dir,
        branch,
        available,
    })
}

/// The session of a chat that has none yet.
fn stopped_session(chat: &ChatSession, ws: Uuid, user: Uuid, t: &DevTarget) -> ChatDevSession {
    ChatDevSession {
        chat_id: chat.id,
        workspace_id: ws,
        user_id: user,
        run_id: chat.current_run_id,
        runner_id: None,
        stack: None,
        repo_url: t.repo_url.clone(),
        repo_dir: t.repo_dir.clone(),
        branch: t.branch.clone(),
        state: "stopped".to_owned(),
        action: None,
        action_payload: Value::Null,
        port: None,
        base_sha: String::new(),
        checkpoint_seq: 0,
        edited_files: json!([]),
        last_handoff_diff: String::new(),
        last_handoff_at: None,
        step: None,
        error: None,
        updated_at: Utc::now(),
    }
}

impl Service {
    /// The chat's current Step Into Run co-editing state.
    pub async fn get_chat_dev_session(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<DevSessionView, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = read_own_chat(&mut conn, ws, user, chat_id).await?;
        let target = resolve_chat_dev_target(&mut conn, &chat, "").await?;
        let row = get_chat_dev_session(&mut *conn, chat.id)
            .await
            .map_err(db)?;
        let Some(mut row) = row else {
            return Ok(DevSessionView {
                session: stopped_session(&chat, ws, user, &target),
                available: target.available,
                has_row: false,
            });
        };
        if row.repo_url.is_empty() {
            row.repo_url = target.repo_url;
        }
        if row.repo_dir.is_empty() {
            row.repo_dir = target.repo_dir;
        }
        if row.branch.is_empty() {
            row.branch = target.branch;
        }
        Ok(DevSessionView {
            session: row,
            available: target.available,
            has_row: true,
        })
    }

    /// Queues attaching /dev (Nix + LazyVim + tmux) directly to the chat's
    /// live microVM workspace. If a reply turn is running, it pauses the turn
    /// cleanly at a safe boundary so human and agent edits never collide.
    pub async fn attach_chat_dev_session(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        repo_url: &str,
    ) -> Result<DevSessionView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict(
                "archived chats cannot attach a dev session",
            ));
        }
        if chat.parent_chat_id.is_some() {
            return Err(AppError::conflict(
                "aside threads share their parent workspace; step into the parent chat instead",
            ));
        }
        if chat.current_run_id.is_none() {
            return Err(AppError::conflict(
                "send a message first so this chat has a workspace microVM to attach to",
            ));
        }
        if chat.state == "running" {
            stop_chat_turn(&mut tx, chat.clone()).await?;
        }
        let t = resolve_chat_dev_target(&mut tx, &chat, repo_url).await?;
        let row = one(qd::upsert_chat_dev_session_action(
            &mut *tx,
            &UpsertChatDevSessionActionParams {
                chat_id: chat.id,
                workspace_id: ws,
                user_id: user,
                run_id: chat.current_run_id,
                repo_url: t.repo_url,
                repo_dir: t.repo_dir,
                branch: t.branch,
                state: "attaching".to_owned(),
                action: Some("attach".to_owned()),
                action_payload: json!({}),
                step: Some("Pausing turn and attaching microVM PTY".to_owned()),
            },
        )
        .await)?;
        one(bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(DevSessionView {
            session: row,
            available: true,
            has_row: true,
        })
    }

    /// Queues computing the human-authored diff (or reverting manual edits
    /// since `base_sha`), detaching the PTY, and optionally resuming the chat
    /// with the synced edits.
    pub async fn hand_back_chat_dev_session(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        mut input: HandBackInput,
    ) -> Result<DevSessionView, AppError> {
        input.message = input.message.trim().to_owned();
        if input.message.chars().count() > MAX_HAND_BACK_NOTE_RUNES {
            return Err(AppError::invalid(
                "message",
                "must be at most 8000 characters",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let existing = get_chat_dev_session(&mut *tx, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("no active Step Into Run session for this chat"))?;
        if existing.state != "attached" && existing.state != "attaching" {
            return Err(AppError::conflict("Step Into Run session is not attached"));
        }
        let (action, step) = if input.revert {
            ("revert", "Reverting manual edits back to checkpoint")
        } else {
            ("hand_back", "Syncing manual edits and detaching PTY")
        };
        let payload = serde_json::to_value(HandBackPayload {
            message: input.message,
            run_gates: input.run_gates,
        })
        .map_err(AppError::internal)?;
        let row = one(qd::upsert_chat_dev_session_action(
            &mut *tx,
            &UpsertChatDevSessionActionParams {
                chat_id: chat.id,
                workspace_id: ws,
                user_id: user,
                run_id: existing.run_id,
                repo_url: existing.repo_url,
                repo_dir: existing.repo_dir,
                branch: existing.branch,
                state: "handing_back".to_owned(),
                action: Some(action.to_owned()),
                action_payload: payload,
                step: Some(step.to_owned()),
            },
        )
        .await)?;
        one(bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(DevSessionView {
            session: row,
            available: chat.current_run_id.is_some(),
            has_row: true,
        })
    }

    /// Closes the Step Into Run PTY without discarding edits or starting a
    /// follow-up turn.
    pub async fn detach_chat_dev_session(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<DevSessionView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let Some(existing) = get_chat_dev_session(&mut *tx, chat.id).await.map_err(db)? else {
            let t = resolve_chat_dev_target(&mut tx, &chat, "").await?;
            let view = DevSessionView {
                session: stopped_session(&chat, ws, user, &t),
                available: t.available,
                has_row: false,
            };
            // The transaction wrote nothing; Go's commits it, which is the
            // same as dropping it.
            tx.commit().await.map_err(db)?;
            return Ok(view);
        };
        let row = one(qd::upsert_chat_dev_session_action(
            &mut *tx,
            &UpsertChatDevSessionActionParams {
                chat_id: chat.id,
                workspace_id: ws,
                user_id: user,
                run_id: existing.run_id,
                repo_url: existing.repo_url,
                repo_dir: existing.repo_dir,
                branch: existing.branch,
                state: "stopped".to_owned(),
                action: Some("detach".to_owned()),
                action_payload: json!({}),
                step: Some("Detaching PTY".to_owned()),
            },
        )
        .await)?;
        one(bump_chat_revision(&mut *tx, chat.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(DevSessionView {
            session: row,
            available: chat.current_run_id.is_some(),
            has_row: true,
        })
    }
}

#[cfg(test)]
#[path = "chat_dev_session_tests.rs"]
mod tests;
