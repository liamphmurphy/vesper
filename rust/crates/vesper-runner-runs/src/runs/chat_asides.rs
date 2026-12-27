//! An aside is a question about a reply while it runs, answered without
//! interrupting it. Each aside is a hidden chat of its own (`parent_chat_id`),
//! answered in a fresh read-only session whose prompt carries the parent's
//! recent conversation and either a snapshot of the running reply, an
//! anchored message (thread), or a second-opinion critique (optionally on
//! another harness/model with branch/turn diff context). The aside reads but
//! changes nothing (`ChatCaps::aside`: no shell, images, connectors or
//! secrets, and only the read tools over MCP), so it can't race the main
//! reply or invalidate the parent chat's warm prompt cache.
//!
//! When the parent's run is live and the aside's harness has file tools of
//! its own, the turn compiler points the aside at that run's workspace
//! (`PreparedTurnSpec::parent_workspace_run_id`): the node runs it in a
//! scratch folder inside the parent's checkout, with the checkout readable
//! and nothing in it writable. Otherwise it gets only the snapshots below.

use std::fmt::Write as _;

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::value::RawValue;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::collapse_fields;

use super::chat::{ChatInput, ChatMessageInput, first_line, lock_chat, one};
use super::chat_compact::{HANDOFF_FETCH_CHARS, HANDOFF_ROWS};
use super::chat_interrupt::{clip, quote};
use super::chat_personas::{chat_speaker_id, read_own_chat};
use super::handoff::{
    HANDOFF_LEAD, HandoffContext, HandoffMessage, HandoffOptions, render_handoff_with,
};
use super::{Service, TERMINAL, event, recompute_agent_status};
use crate::chatmodels::Selection;
use crate::store::chat::{self as qc, PageChatMessagesParams, SetChatSelectionParams};
use crate::store::models::{ChatMessage, ChatSession};
use crate::store::{runner, runs as q};

/// Bounds the asides answering at once for one chat.
pub const MAX_LIVE_ASIDES: usize = 3;
/// Bounds the parent's conversation an aside gets.
const ASIDE_HISTORY_CHARS: usize = 12000;
/// Bounds the running reply's events an aside reads. It is far above what a
/// reply usually has, so the rune budgets below, not a row count, decide what
/// the aside sees: a long reply's opening steps (often where it says what it
/// set out to do) used to fall off after 60 events.
const ASIDE_EVENTS: i32 = 2000;
/// Clip one tool call's input and output.
const ASIDE_INPUT_RUNES: usize = 240;
const ASIDE_OUTPUT_RUNES: usize = 600;
const ASIDE_TEXT_RUNES: usize = 2000;
/// Bounds the latest steps of the running reply, in full.
const ASIDE_SNAPSHOT_RUNES: usize = 16000;
/// Bounds the older steps, kept one short line each so the aside still sees
/// the reply from its start.
const ASIDE_OUTLINE_RUNES: usize = 6000;
/// Clip a step in that outline.
const ASIDE_BRIEF_INPUT_RUNES: usize = 80;
const ASIDE_BRIEF_TEXT_RUNES: usize = 200;
/// Bounds the diff/commit snapshot on a second opinion.
const SECOND_OPINION_DIFF_RUNES: i64 = 24000;

/// Configures [`Service::start_chat_aside_with`].
#[derive(Debug, Clone, Default)]
pub struct AsideInput {
    pub body: String,
    pub anchor_message_id: Option<Uuid>,
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub second_opinion: bool,
    pub repository: String,
}

const ASIDE_FOOTER: &str = "---
(Vesper: this is an aside. While you keep working on the reply above in the main conversation, the person asked the question below. You are a separate instance answering only this question: the main reply carries on without seeing it, and nothing you write here reaches it.
Answer briefly and concretely from the snapshot above and the conversation; use the read tools if you need more, and the main conversation's files when its workspace is attached. Don't create, change or delete anything (memory, canvases, Knowledge pages, chats, code). If the question asks to change what the main reply is doing, say so, and that the person can queue it as a follow-up or send it to interrupt.)

The person's question:
";

const THREAD_FOOTER: &str = "---
(Vesper: this is a thread about the message above, which the person picked in the main conversation. You are a separate instance answering in this side conversation: the main conversation doesn't see it, and nothing you write here reaches it.
Answer about that message, concretely; use the read tools if you need more, and the main conversation's files when its workspace is attached. Don't create, change or delete anything (memory, canvases, Knowledge pages, chats, code). If the person asks for a change, say so, and that they can ask for it in the main conversation.)

The person's question:
";

const SECOND_OPINION_FOOTER: &str = "---
(Vesper: this is a read-only second-opinion aside. The main conversation stays on its active harness session so its prompt cache remains warm, and nothing you write here modifies the main chat or workspace.
Give a direct, high-signal critique: highlight blind spots, subtle bugs, race conditions, edge cases, architectural tradeoffs, or confirm clearly if the approach looks solid. Don't create, change or delete anything (memory, canvases, Knowledge pages, chats, code); use read tools (and the main conversation's files, when its workspace is attached) only if you need more context.)

The person's request:
";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A `chat_code_reviews` row: the branch diff the runner keeps for a chat.
#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub struct ChatCodeReview {
    pub repo_url: String,
    pub branch: Option<String>,
    pub base_sha: Option<String>,
    pub head_sha: Option<String>,
    pub commits: serde_json::Value,
    pub files: serde_json::Value,
    pub dirty: bool,
}

/// A row of a running reply's events (`LiveTurnEvents`, `chat_followups.sql`).
/// `payload` is the event's jsonb text, as Postgres prints it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LiveTurnEventsRow {
    #[sqlx(rename = "type")]
    pub typ: String,
    pub payload: String,
}

#[derive(Deserialize)]
struct DiffCommit {
    #[serde(default)]
    sha: String,
    #[serde(default)]
    subject: String,
}

#[derive(Deserialize)]
struct DiffFileChange {
    #[serde(default)]
    repository: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    old_path: Option<String>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    additions: i64,
    #[serde(default)]
    deletions: i64,
    #[serde(default)]
    binary: bool,
    #[serde(default)]
    patch: Option<String>,
    #[serde(default)]
    truncated: bool,
}

impl Service {
    /// Asks a question beside the chat's main conversation and returns the
    /// aside: a hidden chat whose first turn answers it. Without an anchor it
    /// is about the running reply, so something must be running. With one it
    /// is a thread about that message of the chat, which can start at any
    /// time.
    pub async fn start_chat_aside(
        &self,
        ws: Uuid,
        user: Uuid,
        parent_id: Uuid,
        question: &str,
        anchor: Option<Uuid>,
    ) -> Result<ChatSession, AppError> {
        self.start_chat_aside_with(
            ws,
            user,
            parent_id,
            AsideInput {
                body: question.to_owned(),
                anchor_message_id: anchor,
                ..AsideInput::default()
            },
        )
        .await
    }
}

impl Service {
    /// Starts an aside, thread, or read-only cross-harness second opinion on
    /// `parent_id` without mutating the parent chat's active session.
    pub async fn start_chat_aside_with(
        &self,
        ws: Uuid,
        user: Uuid,
        parent_id: Uuid,
        input: AsideInput,
    ) -> Result<ChatSession, AppError> {
        let mut question = input.body.trim().to_owned();
        let n = question.chars().count();
        if n > 20000 || (n == 0 && !input.second_opinion) {
            return Err(AppError::invalid("body", "provide 1–20000 characters"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let parent = lock_chat(&mut tx, ws, user, parent_id).await?;
        if parent.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if parent.parent_chat_id.is_some() {
            return Err(AppError::conflict("an aside can't have asides of its own"));
        }
        let mut anchor = input.anchor_message_id;
        let mut anchored: Option<ChatMessage> = None;
        if let Some(id) = anchor {
            let m = match qc::get_chat_message(&mut *tx, id).await.map_err(db)? {
                Some(m) if m.session_id == parent.id => m,
                _ => {
                    return Err(AppError::invalid(
                        "anchor_message_id",
                        "not a message of this chat",
                    ));
                }
            };
            if m.role == "system" {
                return Err(AppError::invalid(
                    "anchor_message_id",
                    "a thread needs a message from you or a persona",
                ));
            }
            anchored = Some(m);
        }
        let asides = list_chat_asides(&mut tx, parent.id).await?;
        let running = count_running(&asides);
        if running >= MAX_LIVE_ASIDES {
            return Err(AppError::conflict(format!(
                "{running} asides are still answering; wait for one to finish"
            )));
        }
        let sel = self
            .chat_catalog()
            .resolve(
                Some(&mut tx),
                ws,
                &Selection {
                    harness: parent.harness.clone(),
                    model: parent.model.clone(),
                    effort: parent.effort.clone(),
                    ..Selection::default()
                },
                &Selection {
                    harness: input.harness.clone(),
                    model: input.model.clone(),
                    effort: input.effort.clone(),
                    ..Selection::default()
                },
            )
            .await?;

        let running_reply = parent.state == "running" && parent.current_run_id.is_some();
        let (preamble, title) = if input.second_opinion {
            let reviews = load_second_opinion_reviews(&mut tx, &parent, &input.repository).await?;
            if anchor.is_none() && !running_reply {
                let recent = qc::page_chat_messages(
                    &mut *tx,
                    &PageChatMessagesParams {
                        session_id: parent.id,
                        newest_first: true,
                        row_limit: 20,
                        ..PageChatMessagesParams::default()
                    },
                )
                .await
                .map_err(db)?;
                if let Some(pick) = pick_second_opinion_anchor(&recent) {
                    anchor = Some(pick.id);
                    anchored = Some(pick);
                } else if reviews.is_empty() {
                    return Err(AppError::conflict(
                        "nothing to review yet: send a message first",
                    ));
                }
            }
            if question.is_empty() {
                question = default_second_opinion_prompt(anchored.is_some(), !reviews.is_empty())
                    .to_owned();
            }
            let preamble = self
                .second_opinion_preamble(&mut tx, &parent, anchored.as_ref(), &reviews)
                .await?;
            (
                preamble,
                format!("Second opinion: {}", first_line(&question, 70)),
            )
        } else {
            if anchor.is_none() && !running_reply {
                return Err(AppError::conflict(
                    "nothing is running: send it as a message instead",
                ));
            }
            // An aside has no checkout of its own (no_repo). Where the node
            // can, it reads the parent's checkout directly (see the module
            // doc); the snapshot here is what it has otherwise, and a quick
            // overview either way: the branch diff the runner keeps live
            // while the reply runs, else a thread's anchored message's
            // changes.
            let reviews = load_second_opinion_reviews(&mut tx, &parent, "").await?;
            let diff = format_second_opinion_diff(&reviews, anchored.as_ref());
            let preamble = match &anchored {
                Some(m) => self.thread_preamble(&mut tx, &parent, m, &diff).await?,
                None => self.aside_preamble(&mut tx, &parent, &diff).await?,
            };
            (
                preamble,
                format!(
                    "{}{}",
                    aside_title(anchored.is_some()),
                    first_line(&question, 70)
                ),
            )
        };

        // No repository and no connectors; the persona answering the parent
        // answers the aside. Temporary carries over, so a temporary chat's
        // asides don't reach memory or past chats either.
        let (aside, _) = self
            .start_chat_with_message(
                &mut tx,
                ws,
                user,
                ChatInput {
                    title,
                    persona_id: chat_speaker_id(&parent),
                    hidden: true,
                    temporary: parent.temporary,
                    no_repo: true,
                    connector_ids: Some(Vec::new()),
                    ..ChatInput::default()
                },
            )
            .await?;
        // Apply the resolved harness/model/effort only to the child aside so
        // the parent chat's active session and warm prompt cache stay
        // untouched.
        let aside = one(qc::set_chat_selection(
            &mut *tx,
            &SetChatSelectionParams {
                id: aside.id,
                harness: sel.harness.clone(),
                model: sel.model.clone(),
                effort: sel.effort.clone(),
                auto_model: false,
            },
        )
        .await)?;
        let aside =
            one(set_chat_parent(&mut tx, aside.id, parent.id, anchor, input.second_opinion).await)?;
        let (aside, _) = self
            .post_chat_message_with_rollover(
                &mut tx,
                &self.chat_catalog(),
                aside,
                &ChatMessageInput {
                    body: question,
                    preamble,
                    ..ChatMessageInput::default()
                },
                self.handoff_chars.unwrap_or(0),
                0,
            )
            .await?;
        // The parent's clients learn of the new aside from its chat.updated.
        one(qc::bump_chat_revision(&mut *tx, parent.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(aside)
    }

    /// The chat's asides, oldest first.
    pub async fn list_chat_asides(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Vec<ChatSession>, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = read_own_chat(&mut conn, ws, user, id).await?;
        list_chat_asides(&mut conn, chat.id).await
    }

    /// Fetches bounded parent conversation history and artifacts for
    /// aside/thread/second-opinion preambles. When `skip_seq` > 0, that
    /// message is omitted from the history slice and total so an anchored
    /// target message isn't duplicated before its dedicated block.
    async fn load_aside_history(
        &self,
        conn: &mut PgConnection,
        parent_id: Uuid,
        skip_seq: i64,
    ) -> Result<(Vec<HandoffMessage>, usize, HandoffContext), AppError> {
        let mut total = one(qc::count_chat_history(&mut *conn, parent_id).await)?;
        let rows =
            qc::list_recent_chat_messages(&mut *conn, HANDOFF_FETCH_CHARS, parent_id, HANDOFF_ROWS)
                .await
                .map_err(db)?;
        let mut hist = Vec::with_capacity(rows.len());
        for r in rows {
            if skip_seq > 0 && r.seq == skip_seq {
                if total > 0 {
                    total -= 1;
                }
                continue;
            }
            hist.push(HandoffMessage {
                seq: r.seq,
                role: r.role,
                harness: r.harness.unwrap_or_default(),
                model: r.model.unwrap_or_default(),
                persona: r.persona_name,
                body: r.body_md,
            });
        }
        let hc = self.load_handoff_context(conn, parent_id).await?;
        Ok((hist, usize::try_from(total).unwrap_or(0), hc))
    }

    /// What a thread's first turn is told ahead of the question: the parent's
    /// recent conversation, the message the thread is about, then the code
    /// changes (`diff`, "" when there are none).
    async fn thread_preamble(
        &self,
        conn: &mut PgConnection,
        parent: &ChatSession,
        m: &ChatMessage,
        diff: &str,
    ) -> Result<String, AppError> {
        let (hist, total, hc) = self.load_aside_history(conn, parent.id, 0).await?;
        let who = if m.role == "assistant" {
            "You"
        } else {
            "The person"
        };
        let about = format!(
            "---\nThe message this thread is about ({who} wrote it, message {} of the conversation):\n\n{}\n\n",
            m.seq,
            quote(&clip(&m.body_md, ASIDE_SNAPSHOT_RUNES))
        );
        let rendered = render_aside(&hist, total, &hc, format!("{about}{diff}{THREAD_FOOTER}"));
        Ok(rendered.replacen(
            HANDOFF_LEAD,
            "You are answering a thread about one message of the conversation below.",
            1,
        ))
    }

    async fn second_opinion_preamble(
        &self,
        conn: &mut PgConnection,
        parent: &ChatSession,
        anchored: Option<&ChatMessage>,
        reviews: &[ChatCodeReview],
    ) -> Result<String, AppError> {
        let skip_seq = anchored.map_or(0, |m| m.seq);
        let (hist, total, hc) = self.load_aside_history(conn, parent.id, skip_seq).await?;
        let mut middle = String::new();
        if let Some(m) = anchored {
            let who = if m.role == "assistant" {
                "The previous assistant reply"
            } else {
                "The person"
            };
            let _ = write!(
                middle,
                "---\nReply under review ({who}, message {} of the conversation):\n\n{}\n\n",
                m.seq,
                quote(&clip(&m.body_md, ASIDE_SNAPSHOT_RUNES))
            );
        } else if let (true, Some(run_id)) = (parent.state == "running", parent.current_run_id) {
            middle.push_str(&live_turn_snapshot(conn, run_id, Utc::now()).await?);
        }
        middle.push_str(&format_second_opinion_diff(reviews, anchored));
        middle.push_str(SECOND_OPINION_FOOTER);
        let lead = format!(
            "You are giving an independent read-only second opinion alongside a conversation whose main session stays on {} ({}) so its prompt cache stays warm.",
            parent.harness, parent.model
        );
        let rendered = render_aside(&hist, total, &hc, middle);
        Ok(rendered.replacen(HANDOFF_LEAD, &lead, 1))
    }

    /// What an aside's turn is told ahead of the question: the parent's
    /// recent conversation, the snapshot of its running reply, then its code
    /// changes so far (`diff`, "" when there are none).
    async fn aside_preamble(
        &self,
        conn: &mut PgConnection,
        parent: &ChatSession,
        diff: &str,
    ) -> Result<String, AppError> {
        let (hist, total, hc) = self.load_aside_history(conn, parent.id, 0).await?;
        let run_id = parent
            .current_run_id
            .ok_or_else(|| AppError::internal("an aside needs the parent's running reply"))?;
        let snapshot = live_turn_snapshot(conn, run_id, Utc::now()).await?;
        // The handoff's lead would say other models answered; here it's the same persona, still working.
        let rendered = render_aside(&hist, total, &hc, format!("{snapshot}{diff}{ASIDE_FOOTER}"));
        Ok(rendered.replacen(
            HANDOFF_LEAD,
            "You are answering an aside in the conversation below, the one you are working on right now.",
            1,
        ))
    }
}

/// Renders the aside's handoff from the chat history.
fn render_aside(
    hist: &[HandoffMessage],
    total: usize,
    hc: &HandoffContext,
    footer: String,
) -> String {
    render_handoff_with(
        hist,
        total,
        ASIDE_HISTORY_CHARS,
        hc,
        &HandoffOptions {
            footer,
            ..HandoffOptions::default()
        },
        "",
    )
}

fn aside_title(thread: bool) -> &'static str {
    if thread { "Thread: " } else { "Aside: " }
}

fn default_second_opinion_prompt(has_anchor: bool, has_diff: bool) -> &'static str {
    if has_anchor {
        "Give an independent second opinion on this reply (and any code changes): highlight blind spots, subtle bugs, edge cases, risks, or a cleaner approach."
    } else if has_diff {
        "Give an independent second opinion on the current branch diff and conversation: highlight subtle bugs, edge cases, regressions, or a cleaner approach."
    } else {
        "Give an independent second opinion on the approach so far: highlight blind spots, edge cases, risks, or a better direction."
    }
}

/// The newest assistant message of `recent` (newest first), else the newest
/// message from the person.
fn pick_second_opinion_anchor(recent: &[ChatMessage]) -> Option<ChatMessage> {
    let mut fallback = None;
    for m in recent {
        match m.role.as_str() {
            "assistant" => return Some(m.clone()),
            "user" if fallback.is_none() => fallback = Some(m),
            _ => {}
        }
    }
    fallback.cloned()
}

/// A chat's asides, oldest first (`ListChatAsides`, `chat_followups.sql`).
async fn list_chat_asides(
    conn: &mut PgConnection,
    parent: Uuid,
) -> Result<Vec<ChatSession>, AppError> {
    sqlx::query_as("SELECT * FROM chat_sessions WHERE parent_chat_id = $1 ORDER BY created_at, id")
        .bind(parent)
        .fetch_all(conn)
        .await
        .map_err(db)
}

/// Makes a new hidden chat an aside of its parent (`SetChatParent`,
/// `chat_followups.sql`): a thread when it is anchored to one of the parent's
/// messages, or a second opinion.
async fn set_chat_parent(
    conn: &mut PgConnection,
    id: Uuid,
    parent: Uuid,
    anchor: Option<Uuid>,
    second_opinion: bool,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        "UPDATE chat_sessions SET parent_chat_id = $1, anchor_message_id = $2, second_opinion = $3
         WHERE id = $4 RETURNING *",
    )
    .bind(parent)
    .bind(anchor)
    .bind(second_opinion)
    .bind(id)
    .fetch_optional(conn)
    .await
}

async fn load_second_opinion_reviews(
    conn: &mut PgConnection,
    parent: &ChatSession,
    repository: &str,
) -> Result<Vec<ChatCodeReview>, AppError> {
    // ChatCodeReviews (code_review.sql).
    let mut reviews: Vec<ChatCodeReview> =
        sqlx::query_as("SELECT * FROM chat_code_reviews WHERE chat_id = $1 ORDER BY repo_url")
            .bind(parent.id)
            .fetch_all(conn)
            .await
            .map_err(db)?;
    let repo = repository.trim();
    if !repo.is_empty() {
        reviews.retain(|r| r.repo_url == repo);
        if reviews.is_empty() {
            return Err(AppError::invalid(
                "repository",
                "no code review for that repository",
            ));
        }
        return Ok(reviews);
    }
    if let Some(active) = &parent.repo_url
        && reviews.len() > 1
    {
        reviews.sort_by_key(|r| r.repo_url != *active);
    }
    Ok(reviews)
}

fn format_second_opinion_diff(
    reviews: &[ChatCodeReview],
    anchored: Option<&ChatMessage>,
) -> String {
    let mut b = String::new();
    let mut remaining = SECOND_OPINION_DIFF_RUNES;
    if !reviews.is_empty() {
        b.push_str("---\nBranch diff snapshot (secret-redacted):\n\n");
        for r in reviews {
            if remaining <= 0 {
                break;
            }
            let mut hdr = format!("Repository: {}", r.repo_url);
            if let Some(branch) = r.branch.as_deref().filter(|s| !s.is_empty()) {
                let _ = write!(hdr, " (branch {branch})");
            }
            if let (Some(base), Some(head)) = (r.base_sha.as_deref(), r.head_sha.as_deref())
                && !base.is_empty()
                && !head.is_empty()
            {
                let _ = write!(hdr, " [{}..{}]", short_sha(base), short_sha(head));
            }
            if r.dirty {
                hdr.push_str(" [includes uncommitted changes]");
            }
            hdr.push('\n');
            write_budgeted(&mut b, &hdr, &mut remaining);

            let commits: Vec<DiffCommit> = serde_json::from_value(r.commits.clone())
                .ok()
                .unwrap_or_default();
            if !commits.is_empty() {
                write_budgeted(&mut b, "Commits:\n", &mut remaining);
                let limit = commits.len().min(15);
                for c in &commits[..limit] {
                    write_budgeted(
                        &mut b,
                        &format!("- {} {}\n", short_sha(&c.sha), c.subject),
                        &mut remaining,
                    );
                }
                if commits.len() > limit {
                    write_budgeted(
                        &mut b,
                        &format!("- … ({} more commits)\n", commits.len() - limit),
                        &mut remaining,
                    );
                }
            }

            let files: Vec<DiffFileChange> = serde_json::from_value(r.files.clone())
                .ok()
                .unwrap_or_default();
            if !files.is_empty() {
                append_diff_files(&mut b, &files, &mut remaining);
            } else if commits.is_empty() {
                write_budgeted(&mut b, "No diff files recorded.\n", &mut remaining);
            }
            write_budgeted(&mut b, "\n", &mut remaining);
        }
        return b;
    }
    if let Some(m) = anchored {
        let files: Vec<DiffFileChange> = serde_json::from_value(m.code_changes.clone())
            .ok()
            .unwrap_or_default();
        if !files.is_empty() {
            b.push_str("---\nCode changes in the reply under review (secret-redacted):\n\n");
            append_diff_files(&mut b, &files, &mut remaining);
            b.push('\n');
        }
    }
    b
}

fn append_diff_files(b: &mut String, files: &[DiffFileChange], remaining: &mut i64) {
    let mut omitted = 0;
    for (i, f) in files.iter().enumerate() {
        if *remaining < 200 {
            omitted = files.len() - i;
            break;
        }
        let mut meta = String::new();
        if !f.repository.is_empty() {
            let _ = write!(meta, "[{}] ", f.repository);
        }
        let _ = write!(
            meta,
            "{} {} (+{}/-{})",
            f.status, f.path, f.additions, f.deletions
        );
        if let Some(old) = f.old_path.as_deref().filter(|s| !s.is_empty()) {
            let _ = write!(meta, " (from {old})");
        }
        if f.binary {
            meta.push_str(" [binary]");
        }
        if f.truncated {
            meta.push_str(" [patch truncated]");
        }
        meta.push('\n');
        write_budgeted(b, &meta, remaining);

        if let Some(patch) = f.patch.as_deref().filter(|p| !p.is_empty())
            && !f.binary
            && *remaining > 80
        {
            let max = usize::try_from((*remaining - 32).max(64)).unwrap_or(64);
            let patch = clip(patch, max);
            write_budgeted(b, &format!("```diff\n{patch}\n```\n"), remaining);
        }
    }
    if omitted > 0 {
        let _ = writeln!(
            b,
            "… ({omitted} more changed file(s) omitted to fit diff budget)"
        );
    }
}

fn write_budgeted(b: &mut String, s: &str, remaining: &mut i64) {
    if *remaining <= 0 {
        return;
    }
    let mut n = i64::try_from(s.chars().count()).unwrap_or(i64::MAX);
    if n > *remaining {
        let clipped = clip(s, usize::try_from(*remaining).unwrap_or(0));
        b.push_str(&clipped);
        n = *remaining;
    } else {
        b.push_str(s);
    }
    *remaining -= n;
}

pub(super) fn short_sha(sha: &str) -> &str {
    if sha.len() > 7 {
        sha.get(..7).unwrap_or(sha)
    } else {
        sha
    }
}

fn count_running(asides: &[ChatSession]) -> usize {
    asides.iter().filter(|a| a.state == "running").count()
}

/// Runs in the runner's transaction once an aside's turn has ended (the chat
/// lock is held): it has answered, or was stopped, so its segment completes
/// and the runner sweep removes its workspace. The parent's revision moves
/// too, so its clients refetch its asides and see this one finished.
pub async fn end_aside(conn: &mut PgConnection, chat_id: Uuid) -> Result<(), AppError> {
    let chat = one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
    let Some(run_id) = chat.current_run_id.filter(|_| chat.state != "running") else {
        return Ok(());
    };
    if let Some(parent_id) = chat.parent_chat_id {
        // A parent deleted meanwhile has nobody left to tell.
        qc::bump_chat_revision(&mut *conn, parent_id)
            .await
            .map_err(db)?;
    }
    let run = one(q::lock_run(&mut *conn, run_id).await)?;
    if TERMINAL.contains(&run.state.as_str()) {
        return Ok(());
    }
    one(q::set_run_state(
        &mut *conn,
        run.id,
        "completed",
        None,
        Some("The aside answered."),
    )
    .await)?;
    runner::drop_pending_turns(&mut *conn, run.id)
        .await
        .map_err(db)?;
    q::expire_run_approvals(&mut *conn, run.id)
        .await
        .map_err(db)?;
    event(
        conn,
        run.id,
        "lifecycle",
        serde_json::json!({"state": "chat_segment_ended", "reason": "aside_answered"}),
    )
    .await
    .map_err(db)?;
    recompute_agent_status(conn, run.agent_id).await.map_err(db)
}

/// Describes the running reply on `run_id` so far, oldest first.
async fn live_turn_snapshot(
    conn: &mut PgConnection,
    run_id: Uuid,
    now: DateTime<Utc>,
) -> Result<String, AppError> {
    // OpenChatTurnStart (chat_followups.sql): when the run's newest
    // unfinished turn began; what an aside sees of a reply in progress
    // starts here.
    let since: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT started_at FROM run_turns WHERE run_id = $1 AND status IN ('pending', 'running')
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let Some(since) = since else {
        return Ok("---\nYour reply in the main conversation is about to start; it hasn't written anything or used any tools yet.\n\n".to_owned());
    };
    // LiveTurnEvents (chat_followups.sql): a running reply's latest text,
    // tool calls and tool results, newest first.
    let mut rows: Vec<LiveTurnEventsRow> = sqlx::query_as(
        "SELECT type, payload::text AS payload FROM run_events
         WHERE run_id = $1 AND at >= $2
           AND (type IN ('tool_call', 'tool_result') OR (type = 'message' AND payload->>'role' = 'assistant'))
         ORDER BY seq DESC LIMIT $3",
    )
    .bind(run_id)
    .bind(since)
    .bind(i64::from(ASIDE_EVENTS))
    .fetch_all(conn)
    .await
    .map_err(db)?;
    rows.reverse();
    Ok(render_live_turn(&rows, now - since))
}

/// One step of a running reply: in full, and as a one-line brief ("" when
/// the step is left out of the outline, as a successful result is).
struct LiveStep {
    full: String,
    brief: String,
}

#[derive(Deserialize)]
struct LivePayload {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    input: Option<Box<RawValue>>,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    is_error: Option<bool>,
}

/// A duration rounded to the second, as a string like `1m5s`.
fn go_seconds_string(d: Duration) -> String {
    let ms = d.num_milliseconds();
    let secs = if ms >= 0 {
        (ms + 500) / 1000
    } else {
        -((-ms + 500) / 1000)
    };
    let (sign, abs) = if secs < 0 { ("-", -secs) } else { ("", secs) };
    let (h, m, s) = (abs / 3600, abs % 3600 / 60, abs % 60);
    if h > 0 {
        format!("{sign}{h}h{m}m{s}s")
    } else if m > 0 {
        format!("{sign}{m}m{s}s")
    } else {
        format!("{sign}{s}s")
    }
}

/// [`live_turn_snapshot`]'s text, from the reply's events oldest first. The
/// latest steps are given in full within [`ASIDE_SNAPSHOT_RUNES`]; older ones
/// as an outline of one-line briefs within [`ASIDE_OUTLINE_RUNES`], so the
/// aside sees the whole reply from its start. Only past both do the oldest
/// go.
pub(super) fn render_live_turn(rows: &[LiveTurnEventsRow], elapsed: Duration) -> String {
    let mut steps: Vec<LiveStep> = Vec::new();
    for r in rows {
        let Ok(p) = serde_json::from_str::<LivePayload>(&r.payload) else {
            continue;
        };
        match r.typ.as_str() {
            "message" => {
                let t = p.text.unwrap_or_default();
                let t = t.trim();
                if !t.is_empty() {
                    steps.push(LiveStep {
                        full: format!("You wrote:\n{}", quote(&clip(t, ASIDE_TEXT_RUNES))),
                        brief: format!(
                            "You wrote: {}",
                            head(&collapse_fields(t), ASIDE_BRIEF_TEXT_RUNES)
                        ),
                    });
                }
            }
            "tool_call" => {
                let tool = p.tool.unwrap_or_default();
                if tool.is_empty() {
                    continue;
                }
                let mut s = LiveStep {
                    full: format!("Called {tool}"),
                    brief: format!("Called {tool}"),
                };
                let input = p.input.as_ref().map_or("", |i| i.get().trim());
                if !input.is_empty() && input != "{}" && input != "null" {
                    s.full.push(' ');
                    s.full.push_str(&head(input, ASIDE_INPUT_RUNES));
                    s.brief.push(' ');
                    s.brief
                        .push_str(&head(&collapse_fields(input), ASIDE_BRIEF_INPUT_RUNES));
                }
                steps.push(s);
            }
            "tool_result" => {
                let output = p.output.unwrap_or_default();
                let out = output.trim();
                if out.is_empty() {
                    continue;
                }
                let mut s = LiveStep {
                    full: format!("Result:\n{}", quote(&clip(out, ASIDE_OUTPUT_RUNES))),
                    brief: String::new(),
                };
                if p.is_error.unwrap_or(false) {
                    // A failure can explain what the reply did next, so it stays in the outline.
                    s.full = format!("Error:\n{}", quote(&clip(out, ASIDE_OUTPUT_RUNES)));
                    s.brief = format!(
                        "Error: {}",
                        head(&collapse_fields(out), ASIDE_BRIEF_TEXT_RUNES)
                    );
                }
                steps.push(s);
            }
            _ => {}
        }
    }
    let mut b = format!(
        "---\nYour reply in the main conversation is still running (for {} so far). What it has done, oldest first:\n\n",
        go_seconds_string(elapsed)
    );
    if steps.is_empty() {
        b.push_str("Nothing yet: it hasn't written anything or used any tools.\n\n");
        return b;
    }
    // Walk back from the newest step: in full while it fits, then briefly.
    let mut full = steps.len();
    let mut size = 0;
    while full > 0 {
        let n = steps[full - 1].full.chars().count() + 2;
        if size + n > ASIDE_SNAPSHOT_RUNES {
            break;
        }
        size += n;
        full -= 1;
    }
    let mut outline = full;
    let mut briefs: Vec<String> = Vec::new();
    let mut size = 0;
    while outline > 0 {
        let s = &steps[outline - 1].brief;
        if s.is_empty() {
            outline -= 1;
            continue;
        }
        let n = s.chars().count() + 1;
        if size + n > ASIDE_OUTLINE_RUNES {
            break;
        }
        size += n;
        briefs.push(format!("- {s}"));
        outline -= 1;
    }
    if outline > 0 {
        let _ = write!(b, "({outline} earliest steps left out)\n\n");
    }
    if !briefs.is_empty() {
        briefs.reverse();
        b.push_str("Earlier steps, in brief:\n");
        b.push_str(&briefs.join("\n"));
        b.push_str("\n\nLatest steps, in full:\n\n");
    }
    let latest: Vec<&str> = steps[full..].iter().map(|s| s.full.as_str()).collect();
    b.push_str(&latest.join("\n\n"));
    b.push_str("\n\n");
    b
}

/// Keeps the start of `s` within `max` runes.
fn head(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
#[path = "chat_asides_tests.rs"]
mod tests;
