//! A message the person sends while a reply is running interrupts it: the
//! reply is stopped, and the next turn answers the new message together with
//! the one before it and what the stopped reply had already said and done.
//! Stopping a turn, the
//! interruption notes, and the runner's callbacks that restart a segment or
//! answer the interrupting message once the stopped turn has exited.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::{ChatTurnOptions, one};
use super::chat_personas::{relay_limit_in, route_human_message};
use crate::execution::{is_host_class, run_isolation};
use crate::runs::{Service, event};
use crate::store::chat::{AppendChatMessageParams, SetChatMessageTurnParams, SetChatSpeakerParams};
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::{chat as qc, runner, runs as q};

/// The note a restarted segment leaves in the chat.
const CHAT_SEGMENT_RESTARTED: &str = "This chat continued in a new session with its recent messages, because its earlier session isn't available on this runner.";

/// Bounds on what the interruption note quotes from the stopped turn.
const INTERRUPT_QUOTE_RUNES: usize = 4000;
const INTERRUPT_MAX_TOOLS: usize = 20;
/// Bounds how many unanswered messages a turn carries forward.
const UNANSWERED_MAX_MESSAGES: i64 = 5;

/// Stands for "after every message" when looking up the previous one.
pub(super) const LAST_USER_SEQ: i64 = i64::MAX;

/// Stops the chat's running turn. `idle` (the second value) reports that it
/// stopped at once; the third is then the turn that hadn't been claimed
/// yet, if any. Otherwise the run is paused and the runner returns the chat
/// to idle when the process exits. The caller holds the chat lock.
pub(super) async fn stop_chat_turn(
    conn: &mut PgConnection,
    mut chat: ChatSession,
) -> Result<(ChatSession, bool, Option<RunTurn>), AppError> {
    let run_id = chat
        .current_run_id
        .ok_or_else(|| AppError::internal("stopping a chat turn needs a current run"))?;
    let run = one(q::lock_run(&mut *conn, run_id).await)?;
    if run.state == "paused" {
        // Cancellation is already draining setup or the turn.
        return Ok((chat, false, None));
    }
    // Read before the drop; it is only used when nothing turns out active,
    // so a claimant that wins in between can't make it stale.
    let pending = qc::pending_chat_turn(&mut *conn, run.id)
        .await
        .map_err(AppError::internal)?;
    // Resolve the claim boundary first. At READ COMMITTED, this UPDATE waits
    // for a winning claimant and rechecks its pending predicate; the
    // following SELECT gets a fresh snapshot and sees that running turn.
    runner::drop_pending_turns(&mut *conn, run.id)
        .await
        .map_err(AppError::internal)?;
    let active = one(qc::has_running_chat_turn(&mut *conn, run.id).await)?;
    let (state, reason) = if active || run.state == "starting" {
        ("paused", "pause")
    } else {
        ("waiting", "human_reply")
    };
    one(q::set_run_state(&mut *conn, run.id, state, Some(reason), None).await)?;
    let idle = state == "waiting";
    let dropped = if idle {
        chat = one(qc::set_chat_run_state(&mut *conn, chat.id, Some(run.id), "idle").await)?;
        if let Some(parent_id) = chat.parent_chat_id {
            qc::bump_chat_revision(&mut *conn, parent_id)
                .await
                .map_err(AppError::internal)?;
        }
        pending
    } else {
        None
    };
    event(
        conn,
        run.id,
        "lifecycle",
        json!({"state": "chat_turn_cancelled"}),
    )
    .await
    .map_err(AppError::internal)?;
    Ok((chat, idle, dropped))
}

/// Joins a turn that never started to the message replacing it: its whole
/// input comes first, since the session never saw it. "" when there was no
/// such turn from the person, and [`interrupt_note`] is used instead.
pub(super) fn replaced_turn_note(dropped: Option<&RunTurn>) -> String {
    match dropped {
        Some(t) if t.trigger == "comment" => format!(
            "{}\n\n(Vesper: before you started on that, the person sent another message. Answer both together; if the new one changes or cancels the earlier request, follow the new one.)\n\n",
            t.input_message
        ),
        _ => String::new(),
    }
}

impl Service {
    /// Ends a segment that can't continue on this runner and answers
    /// `turn`'s message from a fresh one, which gets the conversation so
    /// far. Runs in the runner's transaction with
    /// the chat and run locked. `false`, changing nothing, when the turn
    /// isn't answering a person's message.
    pub async fn restart_chat_segment(
        &self,
        conn: &mut PgConnection,
        chat: ChatSession,
        run: &Run,
        turn: &RunTurn,
    ) -> Result<bool, AppError> {
        if chat.archived || chat.interrupt_message_id.is_some() {
            return Ok(false);
        }
        let Some(msg) = qc::chat_message_for_turn(&mut *conn, Some(turn.id))
            .await
            .map_err(AppError::internal)?
        else {
            return Ok(false);
        };
        let outcome = "The chat's session wasn't available on this runner.";
        one(q::set_run_state(&mut *conn, run.id, "completed", None, Some(outcome)).await)?;
        runner::drop_pending_turns(&mut *conn, run.id)
            .await
            .map_err(AppError::internal)?;
        q::expire_run_approvals(&mut *conn, run.id)
            .await
            .map_err(AppError::internal)?;
        event(
            conn,
            run.id,
            "lifecycle",
            json!({"state": "chat_segment_ended", "reason": "session_unavailable"}),
        )
        .await
        .map_err(AppError::internal)?;
        one(qc::append_chat_message(
            &mut *conn,
            &AppendChatMessageParams {
                session_id: chat.id,
                role: "system".to_owned(),
                body_md: CHAT_SEGMENT_RESTARTED.to_owned(),
                harness: None,
                model: None,
                run_id: Some(run.id),
                run_turn_id: None,
                context_refs: json!([]),
                citations: json!([]),
                usage: None,
                persona_id: None,
            },
        )
        .await)?;
        let chat = one(qc::set_chat_run_state(&mut *conn, chat.id, None, "idle").await)?;
        // Preserve host/contained execution when the restarted segment was
        // already authorized for host, without escalating an automated microVM
        // segment.
        let person_initiated = is_host_class(run_isolation(&run.resolved_spec));
        let (_, next, next_turn) = self
            .start_classified_chat_turn(
                conn,
                chat,
                &msg.body_md,
                &msg.body_md,
                false,
                false,
                false,
                0,
                0,
                ChatTurnOptions {
                    person_initiated,
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        qc::set_chat_message_turn(
            conn,
            &SetChatMessageTurnParams {
                id: msg.id,
                run_id: Some(next.id),
                run_turn_id: Some(next_turn.id),
                harness: Some(next.harness),
                model: Some(next.model),
            },
        )
        .await
        .map_err(AppError::internal)?;
        Ok(true)
    }

    /// Starts the turn that answers the message which interrupted a stopped
    /// turn, if any. Runs in the runner's
    /// transaction once the stopped turn's process has exited and the chat
    /// is idle, with the chat lock held. `since` is when the stopped turn
    /// began; `None` when it never got to run.
    pub async fn resume_interrupted_chat(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
        run_id: Uuid,
        since: Option<DateTime<Utc>>,
        handoff_chars: usize,
    ) -> Result<(), AppError> {
        // A missing chat is an error; `one` keeps it so.
        let chat = one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
        let Some(msg_id) = chat.interrupt_message_id else {
            return Ok(());
        };
        let chat = one(qc::set_chat_interrupt(&mut *conn, None, chat.id).await)?;
        if chat.archived || chat.state == "running" {
            return Ok(());
        }
        let Some(msg) = qc::get_chat_message(&mut *conn, msg_id)
            .await
            .map_err(AppError::internal)?
        else {
            return Ok(());
        };
        let note = interrupt_note(conn, &chat, msg.seq, Some(run_id), since).await?;
        let (speaker, queue) = route_human_message(conn, &chat, &msg.body_md).await?;
        let chat = one(qc::set_chat_speaker(
            &mut *conn,
            &SetChatSpeakerParams {
                speaker_persona_id: speaker,
                queued_persona_ids: queue,
                relay_turns: 0,
                relay_limit: relay_limit_in(&msg.body_md),
                id: chat.id,
            },
        )
        .await)?;
        let person_initiated = chat.parent_coordinator_chat_id.is_none();
        let (_, run, turn) = self
            .start_classified_chat_turn(
                conn,
                chat,
                &format!("{note}{}", msg.body_md),
                &msg.body_md,
                true,
                false,
                false,
                handoff_chars,
                0,
                ChatTurnOptions {
                    person_initiated,
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        qc::set_chat_message_turn(
            conn,
            &SetChatMessageTurnParams {
                id: msg.id,
                run_id: Some(run.id),
                run_turn_id: Some(turn.id),
                harness: Some(run.harness),
                model: Some(run.model),
            },
        )
        .await
        .map_err(AppError::internal)
    }
}

/// A string field of an event payload as a typed struct reads it: missing or
/// null is "", any other type fails the row.
fn payload_str(p: &Value, key: &str) -> Option<String> {
    match p.get(key) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

/// The preamble of the turn that answers an interruption: the person's
/// previous message and what the stopped reply had written and which tools
/// it called. `before` is the interrupting message's seq; `run_id` and
/// `since` locate the stopped turn's events (no `since`: it never ran).
pub(super) async fn interrupt_note(
    conn: &mut PgConnection,
    chat: &ChatSession,
    before: i64,
    run_id: Option<Uuid>,
    since: Option<DateTime<Utc>>,
) -> Result<String, AppError> {
    let Some(prev) = qc::previous_chat_user_message(&mut *conn, chat.id, before)
        .await
        .map_err(AppError::internal)?
    else {
        return Ok(String::new());
    };
    let mut said = Vec::new();
    let mut tools = Vec::new();
    if let (Some(run_id), Some(since)) = (run_id, since) {
        let rows = qc::interrupted_turn_events(conn, run_id, since)
            .await
            .map_err(AppError::internal)?;
        for r in rows {
            if !(r.payload.is_object() || r.payload.is_null()) {
                continue;
            }
            let (Some(text), Some(tool)) = (
                payload_str(&r.payload, "text"),
                payload_str(&r.payload, "tool"),
            ) else {
                continue;
            };
            if r.r#type == "message" && !text.trim().is_empty() {
                said.push(text.trim().to_owned());
            } else if r.r#type == "tool_call" && !tool.is_empty() {
                tools.push(tool);
            }
        }
    }
    let mut b = String::from(
        "(Vesper: the person interrupted your reply to their previous message to send the one below.\n\n",
    );
    b.push_str(&format!(
        "Their previous message:\n{}\n\n",
        quote(&clip(&prev.body_md, INTERRUPT_QUOTE_RUNES))
    ));
    if said.is_empty() && tools.is_empty() {
        b.push_str("You hadn't written anything or used any tools yet.\n\n");
    }
    if !tools.is_empty() {
        b.push_str(&format!(
            "Tools you had already called, in order: {}.\n\n",
            summarize_tools(&tools)
        ));
    }
    if !said.is_empty() {
        b.push_str(&format!(
            "What you had written so far:\n{}\n\n",
            quote(&clip(&said.join("\n\n"), INTERRUPT_QUOTE_RUNES))
        ));
    }
    b.push_str("Answer the new message together with the previous one: carry on from where you were, using what you already found, without redoing finished work or repeating what you wrote. If the new message changes or cancels the earlier request, follow the new message.)\n\n");
    Ok(b)
}

/// The preamble of a turn whose chat holds messages from the person that no
/// reply answered: their turn failed, was stopped, or never reached a runner,
/// so a reused harness session never saw them. "" when the last reply came
/// after the person's last message. Read before the new message is stored.
pub(super) async fn unanswered_note(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<String, AppError> {
    let msgs = qc::unanswered_chat_user_messages(&mut *conn, chat.id, UNANSWERED_MAX_MESSAGES)
        .await
        .map_err(AppError::internal)?;
    if msgs.is_empty() {
        return Ok(String::new());
    }
    let quoted: Vec<String> = msgs
        .iter()
        .map(|m| quote(&clip(&m.body_md, INTERRUPT_QUOTE_RUNES)))
        .collect();
    let lead = if msgs.len() == 1 {
        "Their earlier message:"
    } else {
        "Their earlier messages, oldest first:"
    };
    Ok(format!(
        "(Vesper: what the person sent before this got no reply; its turn ended without one. {lead}\n{}\n\nAnswer it together with the new message below. If the new message changes or cancels it, follow the new message.)\n\n",
        quoted.join("\n\n")
    ))
}

/// Tool names in call order, collapsing repeats ("read_page ×3") and capping
/// the list.
pub(super) fn summarize_tools(tools: &[String]) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tools.len() {
        let mut j = i;
        while j < tools.len() && tools[j] == tools[i] {
            j += 1;
        }
        let n = j - i;
        out.push(if n > 1 {
            format!("{} ×{n}", tools[i])
        } else {
            tools[i].clone()
        });
        i = j;
    }
    if out.len() > INTERRUPT_MAX_TOOLS {
        let more = out.len() - INTERRUPT_MAX_TOOLS;
        out.truncate(INTERRUPT_MAX_TOOLS);
        out.push(format!("and {more} more"));
    }
    out.join(", ")
}

/// Keeps the end of `s`, where an interrupted reply was heading, within
/// `max` characters.
pub(super) fn clip(s: &str, max: usize) -> String {
    let r: Vec<char> = s.trim().chars().collect();
    if r.len() <= max {
        return r.into_iter().collect();
    }
    let mut out = String::from("…");
    out.extend(&r[r.len() - max + 1..]);
    out
}

pub(super) fn quote(s: &str) -> String {
    format!("> {}", s.replace('\n', "\n> "))
}

#[cfg(test)]
#[path = "chat_interrupt_tests.rs"]
mod tests;
