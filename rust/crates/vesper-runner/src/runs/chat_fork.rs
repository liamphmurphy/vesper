//! Port of `server/internal/runs/chat_fork.go`: branching a conversation at
//! a message into an independent chat. Forking an aside (a thread, a live
//! aside or a second opinion) promotes it into a full top-level chat: the
//! parent's conversation up to where the aside was asked, a divider, then the
//! aside's own exchange, with the parent's settings, tools and repositories.

use chrono::{DateTime, Utc};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{lock_chat, one};
use super::chat_personas::read_own_chat;
use crate::personas::repos::valid_work_branch;
use crate::store::chat::{self as qc, CopyChatMessageForForkParams, CreateForkedChatSessionParams};
use crate::store::models::{ChatMessage, ChatSession};

const MAX_FORK_TITLE_RUNES: usize = 120;
/// The title prefixes `chat_asides` names asides with, dropped from a fork's
/// default title.
const ASIDE_TITLE_PREFIXES: [&str; 3] = ["Aside:", "Thread:", "Second opinion:"];

/// Configures branching an existing conversation at a message.
#[derive(Clone, Debug, Default)]
pub struct ForkChatInput {
    pub message_id: Uuid,
    pub title: String,
    pub branch_repo: bool,
    pub branch_name: String,
}

/// A `chat_repositories` row (Go `store.ChatRepository`).
#[derive(sqlx::FromRow)]
struct ChatRepository {
    repo_url: String,
    directory: String,
    checkpoint_branch: Option<String>,
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

pub(super) fn default_fork_title(source: &str) -> String {
    let source = source.trim();
    if source.is_empty() {
        return "Forked chat".to_owned();
    }
    let title = format!("Fork of {source}");
    if title.chars().count() > MAX_FORK_TITLE_RUNES {
        return title
            .chars()
            .take(MAX_FORK_TITLE_RUNES)
            .collect::<String>()
            .trim()
            .to_owned();
    }
    title
}

/// The default title of a chat forked from an aside: its question, without
/// the "Aside: "/"Thread: "/"Second opinion: " prefix.
pub(super) fn default_aside_fork_title(aside_title: &str) -> String {
    let title = aside_title.trim();
    let question = ASIDE_TITLE_PREFIXES
        .iter()
        .find_map(|p| title.strip_prefix(p))
        .unwrap_or(title);
    default_fork_title(question)
}

/// The divider between the parent's messages and an aside's in a fork.
fn aside_fork_divider(aside: &ChatSession, parent_title: &str) -> String {
    let kind = if aside.second_opinion {
        format!("a second opinion ({} · {})", aside.harness, aside.model)
    } else if aside.anchor_message_id.is_some() {
        "a thread about the message above".to_owned()
    } else {
        "an aside asked during the reply above".to_owned()
    };
    let parent_title = parent_title.trim();
    let from = if parent_title.is_empty() {
        String::new()
    } else {
        format!(" in “{parent_title}”")
    };
    format!(
        "Forked from {kind}{from}. The messages below happened beside the main conversation, which didn't see them."
    )
}

/// What a fork copies and where its settings come from.
struct ForkPlan {
    /// The chat whose settings, participants and repositories the fork takes:
    /// the source itself, or an aside's parent.
    base: ChatSession,
    harness: String,
    model: String,
    effort: String,
    auto_model: bool,
    /// The messages to copy, oldest first; `session_id` and `seq` are set
    /// when they are copied.
    rows: Vec<CopyChatMessageForForkParams>,
    forked_from_message_id: Option<Uuid>,
    last_message_at: Option<DateTime<Utc>>,
    default_title: String,
}

fn copy_params(m: &ChatMessage) -> CopyChatMessageForForkParams {
    let or_empty = |v: &serde_json::Value| match v {
        serde_json::Value::Null => serde_json::json!([]),
        v => v.clone(),
    };
    CopyChatMessageForForkParams {
        session_id: Uuid::nil(),
        seq: 0,
        role: m.role.clone(),
        body_md: m.body_md.clone(),
        harness: m.harness.clone(),
        model: m.model.clone(),
        context_refs: or_empty(&m.context_refs),
        citations: or_empty(&m.citations),
        code_changes: or_empty(&m.code_changes),
        persona_id: m.persona_id,
        git_branch: m.git_branch.clone(),
        git_commit_sha: m.git_commit_sha.clone(),
    }
}

fn non_empty(s: &Option<String>) -> Option<&String> {
    s.as_ref().filter(|s| !s.is_empty())
}

impl Service {
    /// Creates an independent conversation seeded with the transcript prefix
    /// through `input.message_id`. On coding chats with `branch_repo`,
    /// attached repositories start on a new fork branch seeded from the fork
    /// point's ref.
    ///
    /// When the source is an aside, `input.message_id` is one of the aside's
    /// messages and the fork is a top-level chat carrying the parent's
    /// conversation up to the aside, then the aside's exchange through that
    /// message (see [`plan_aside_fork`]).
    pub async fn fork_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        source_chat_id: Uuid,
        mut input: ForkChatInput,
    ) -> Result<ChatSession, AppError> {
        input.title = input.title.trim().to_owned();
        if input.title.chars().count() > 200 {
            return Err(AppError::invalid("title", "must be at most 200 characters"));
        }
        input.branch_name = input.branch_name.trim().to_owned();
        if !input.branch_name.is_empty() {
            if !input.branch_repo {
                return Err(AppError::invalid(
                    "branch_name",
                    "branch_name requires branch_repo=true",
                ));
            }
            if !valid_work_branch(&input.branch_name) {
                return Err(AppError::invalid(
                    "branch_name",
                    "use TYPE/short-description (e.g. feat/my-fork)",
                ));
            }
        }

        let mut tx = self.pool.begin().await.map_err(db)?;
        let source = lock_chat(&mut tx, ws, user, source_chat_id).await?;
        let anchor = qc::get_chat_message_by_id(&mut *tx, input.message_id, source.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let plan = match source.parent_chat_id {
            Some(parent_id) => {
                let parent = read_own_chat(&mut tx, ws, user, parent_id).await?;
                plan_aside_fork(&mut tx, parent, &source, &anchor).await?
            }
            None => {
                let msgs = qc::list_chat_messages_up_to_seq(&mut *tx, source.id, anchor.seq)
                    .await
                    .map_err(db)?;
                ForkPlan {
                    harness: source.harness.clone(),
                    model: source.model.clone(),
                    effort: source.effort.clone(),
                    auto_model: source.auto_model,
                    rows: msgs.iter().map(copy_params).collect(),
                    forked_from_message_id: Some(anchor.id),
                    last_message_at: msgs.last().map(|m| m.created_at),
                    default_title: default_fork_title(&source.title),
                    base: source,
                }
            }
        };
        let forked = create_fork(&mut tx, user, plan, &input).await?;
        tx.commit().await.map_err(db)?;
        Ok(forked)
    }
}

/// Plans promoting `aside` into a top-level chat, forked at its message
/// `anchor`. The parent's messages come first: through the thread's anchored
/// message, else those saved by the time the aside was asked (so a live
/// aside forks the same way while the reply runs and after). A system divider
/// follows, then the aside's own messages through `anchor`. The fork takes the
/// parent's settings, participants and repositories, which an aside drops,
/// and a second opinion's harness and model, which it was asked on.
async fn plan_aside_fork(
    conn: &mut sqlx::PgConnection,
    parent: ChatSession,
    aside: &ChatSession,
    anchor: &ChatMessage,
) -> Result<ForkPlan, AppError> {
    let anchored_seq = match aside.anchor_message_id {
        Some(id) => qc::get_chat_message_by_id(&mut *conn, id, parent.id)
            .await
            .map_err(db)?
            .map(|m| m.seq),
        None => None,
    };
    // A thread whose anchor is gone (an edit rewrote that turn) cuts by time
    // like a live aside, rather than losing the parent's conversation.
    let parent_cut = match anchored_seq {
        Some(seq) => seq,
        None => {
            let seq: Option<i64> = sqlx::query_scalar(
                "SELECT max(seq) FROM chat_messages WHERE session_id = $1 AND created_at <= $2",
            )
            .bind(parent.id)
            .bind(aside.created_at)
            .fetch_one(&mut *conn)
            .await
            .map_err(db)?;
            seq.unwrap_or(0)
        }
    };
    let prefix = if parent_cut > 0 {
        qc::list_chat_messages_up_to_seq(&mut *conn, parent.id, parent_cut)
            .await
            .map_err(db)?
    } else {
        Vec::new()
    };
    let exchange: Vec<ChatMessage> =
        qc::list_chat_messages_up_to_seq(&mut *conn, aside.id, anchor.seq)
            .await
            .map_err(db)?
            .into_iter()
            .filter(|m| m.role != "system")
            .collect();

    let mut rows: Vec<CopyChatMessageForForkParams> = prefix.iter().map(copy_params).collect();
    rows.push(CopyChatMessageForForkParams {
        role: "system".to_owned(),
        body_md: aside_fork_divider(aside, &parent.title),
        context_refs: serde_json::json!([]),
        citations: serde_json::json!([]),
        code_changes: serde_json::json!([]),
        ..CopyChatMessageForForkParams::default()
    });
    rows.extend(exchange.iter().map(copy_params));

    let (harness, model, effort, auto_model) = if aside.second_opinion {
        (
            aside.harness.clone(),
            aside.model.clone(),
            aside.effort.clone(),
            false,
        )
    } else {
        (
            parent.harness.clone(),
            parent.model.clone(),
            parent.effort.clone(),
            parent.auto_model,
        )
    };
    Ok(ForkPlan {
        harness,
        model,
        effort,
        auto_model,
        rows,
        forked_from_message_id: prefix.last().map(|m| m.id),
        last_message_at: exchange.last().or(prefix.last()).map(|m| m.created_at),
        default_title: default_aside_fork_title(&aside.title),
        base: parent,
    })
}

/// Creates the forked chat `plan` describes: its session, participants,
/// copied messages and repositories (on a fork branch with `branch_repo`).
async fn create_fork(
    conn: &mut sqlx::PgConnection,
    user: Uuid,
    plan: ForkPlan,
    input: &ForkChatInput,
) -> Result<ChatSession, AppError> {
    let base = &plan.base;
    let title = if input.title.is_empty() {
        plan.default_title.clone()
    } else {
        input.title.clone()
    };
    let mut forked = one(qc::create_forked_chat_session(
        &mut *conn,
        &CreateForkedChatSessionParams {
            workspace_id: base.workspace_id,
            title,
            created_by: user,
            agent_id: base.agent_id,
            harness: plan.harness.clone(),
            model: plan.model.clone(),
            effort: plan.effort.clone(),
            auto_model: plan.auto_model,
            persona_id: base.persona_id,
            speaker_persona_id: base.speaker_persona_id,
            repo_url: base.repo_url.clone(),
            commit_email: base.commit_email.clone(),
            space_id: base.space_id,
            connector_ids: base.connector_ids.clone(),
            secret_ids: base.secret_ids.clone(),
            auto_rollover_tokens: base.auto_rollover_tokens,
            forked_from_chat_id: Some(base.id),
            forked_from_message_id: plan.forked_from_message_id,
            last_message_at: plan.last_message_at,
        },
    )
    .await)?;
    let parts = qc::chat_participants(&mut *conn, &[base.id])
        .await
        .map_err(db)?;
    for p in parts {
        qc::add_chat_participant(&mut *conn, forked.id, p.persona_id)
            .await
            .map_err(db)?;
    }

    let mut latest_branch: Option<String> = None;
    let mut latest_sha: Option<String> = None;
    let n = plan.rows.len() as i64;
    for (i, mut row) in plan.rows.into_iter().enumerate() {
        row.session_id = forked.id;
        row.seq = i as i64 + 1;
        if let Some(b) = non_empty(&row.git_branch) {
            latest_branch = Some(b.clone());
        }
        if let Some(s) = non_empty(&row.git_commit_sha) {
            latest_sha = Some(s.clone());
        }
        one(qc::copy_chat_message_for_fork(&mut *conn, &row).await)?;
    }
    if n > 0 {
        qc::mark_chat_read(&mut *conn, n, forked.id)
            .await
            .map_err(db)?;
        forked.last_read_seq = n;
    }

    // ChatRepositories (repositories.sql).
    let repos: Vec<ChatRepository> = sqlx::query_as(
        "SELECT repo_url, directory, checkpoint_branch FROM chat_repositories WHERE chat_id = $1 ORDER BY directory",
    )
    .bind(base.id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let mut fork_branch = input.branch_name.clone();
    if input.branch_repo && fork_branch.is_empty() {
        fork_branch = format!("feat/fork-{}", &forked.id.to_string()[..8]);
    }
    for r in &repos {
        if input.branch_repo {
            let mut start_ref: Option<String> = None;
            let is_primary =
                base.repo_url.as_deref() == Some(r.repo_url.as_str()) || repos.len() == 1;
            if is_primary {
                start_ref = latest_sha.clone().or_else(|| latest_branch.clone());
            }
            if start_ref.is_none() {
                start_ref = non_empty(&r.checkpoint_branch).cloned();
            }
            // AttachChatRepositoryWithFork.
            sqlx::query(
                "INSERT INTO chat_repositories (chat_id, repo_url, directory, checkpoint_branch, fork_branch)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (chat_id, repo_url) DO UPDATE
                 SET checkpoint_branch = excluded.checkpoint_branch, fork_branch = excluded.fork_branch",
            )
            .bind(forked.id)
            .bind(&r.repo_url)
            .bind(&r.directory)
            .bind(start_ref)
            .bind(&fork_branch)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
        } else {
            // AttachChatRepository.
            sqlx::query(
                "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, $3)
                 ON CONFLICT (chat_id, repo_url) DO UPDATE SET repo_url = excluded.repo_url",
            )
            .bind(forked.id)
            .bind(&r.repo_url)
            .bind(&r.directory)
            .execute(&mut *conn)
            .await
            .map_err(db)?;
        }
    }
    Ok(forked)
}

#[cfg(test)]
#[path = "chat_fork_tests.rs"]
mod tests;
