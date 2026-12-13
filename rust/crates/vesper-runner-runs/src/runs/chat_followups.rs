//! A follow-up is a message the person queued while a reply ran, instead of
//! interrupting it. When a turn ends with a reply, the runner sends the
//! oldest one as an ordinary message ([`Service::send_next_followup`]), so
//! each gets a turn of its own, in order. A turn the person stopped, or one
//! that failed, leaves the queue held: the person sends what's left, or it
//! goes after their next reply.

use chrono::{DateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::{ChatMessageInput, lock_chat};
use crate::chatmodels::Catalog;
use crate::store::chat as qc;
use crate::store::models::ChatSession;

use super::Service;

/// Bounds a chat's queue.
pub const MAX_CHAT_FOLLOWUPS: i64 = 20;

/// A `chat_followups` row.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatFollowup {
    pub id: Uuid,
    pub session_id: Uuid,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

impl Service {
    /// Adds a follow-up to the chat's queue. If nothing is running and the
    /// queue was empty, it is sent at once: the reply it was waiting for
    /// ended between the person typing it and it arriving here.
    pub async fn queue_chat_followup(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        body: &str,
    ) -> Result<ChatFollowup, AppError> {
        let body = body.trim();
        if body.is_empty() || body.chars().count() > 100_000 {
            return Err(AppError::invalid("body", "provide 1–100000 characters"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.parent_chat_id.is_some() {
            return Err(AppError::conflict(
                "an aside answers one question; ask another aside instead",
            ));
        }
        // CountChatFollowups (chat_followups.sql).
        let queued: i64 =
            sqlx::query_scalar("SELECT count(*) FROM chat_followups WHERE session_id = $1")
                .bind(chat.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if queued >= MAX_CHAT_FOLLOWUPS {
            return Err(AppError::conflict(format!(
                "you can queue at most {MAX_CHAT_FOLLOWUPS} follow-ups"
            )));
        }
        // AddChatFollowup.
        let out: ChatFollowup = sqlx::query_as(
            "INSERT INTO chat_followups (session_id, body) VALUES ($1, $2) RETURNING id, session_id, body, created_at",
        )
        .bind(chat.id)
        .bind(body)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        qc::bump_chat_revision(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        if queued == 0 && chat.state == "idle" {
            self.send_next_followup_locked(&mut tx, chat).await?;
        }
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// The chat's queue, oldest (next to send) first.
    pub async fn list_chat_followups(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Vec<ChatFollowup>, AppError> {
        let chat = read_own_chat(&self.pool, ws, user, id).await?;
        sqlx::query_as(
            "SELECT id, session_id, body, created_at FROM chat_followups WHERE session_id = $1 ORDER BY created_at, id",
        )
        .bind(chat.id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    /// Removes a queued follow-up before it is sent.
    pub async fn delete_chat_followup(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        followup_id: Uuid,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, id).await?;
        let n = sqlx::query("DELETE FROM chat_followups WHERE id = $1 AND session_id = $2")
            .bind(followup_id)
            .bind(chat.id)
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected();
        if n == 0 {
            // Already sent, or removed in another tab.
            return Err(AppError::not_found());
        }
        qc::bump_chat_revision(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(())
    }

    /// Runs in the runner's transaction once a turn has ended with a reply
    /// and any hand-on or interruption it led to has been started. A chat
    /// that is busy again keeps its queue for the turn that is running.
    pub async fn send_next_followup(
        &self,
        conn: &mut PgConnection,
        chat_id: Uuid,
        handoff_chars: usize,
    ) -> Result<(), AppError> {
        let chat = super::chat::one(qc::lock_chat_session_by_id(&mut *conn, chat_id).await)?;
        self.send_next_followup_in(conn, chat, handoff_chars).await
    }

    async fn send_next_followup_locked(
        &self,
        conn: &mut PgConnection,
        chat: ChatSession,
    ) -> Result<(), AppError> {
        self.send_next_followup_in(conn, chat, self.handoff_budget())
            .await
    }

    async fn send_next_followup_in(
        &self,
        conn: &mut PgConnection,
        chat: ChatSession,
        handoff_chars: usize,
    ) -> Result<(), AppError> {
        if chat.archived || chat.state != "idle" || chat.interrupt_message_id.is_some() {
            return Ok(());
        }
        // TakeNextChatFollowup: the oldest, removed as it is taken. The
        // caller holds the chat lock, so two turns ending can't take the
        // same one.
        let next: Option<ChatFollowup> = sqlx::query_as(
            "DELETE FROM chat_followups WHERE id = (
               SELECT f.id FROM chat_followups f WHERE f.session_id = $1 ORDER BY f.created_at, f.id LIMIT 1
             ) RETURNING id, session_id, body, created_at",
        )
        .bind(chat.id)
        .fetch_optional(&mut *conn)
        .await
        .map_err(db)?;
        let Some(next) = next else { return Ok(()) };
        // Sent as if typed now: it keeps the chat's model and effort, so the
        // catalog is never consulted. Only the person queues follow-ups
        // (add_chat_followup), so it is theirs and may run on host.
        self.post_chat_message_with_rollover(
            conn,
            &Catalog::default(),
            chat,
            &ChatMessageInput {
                body: next.body,
                ..ChatMessageInput::default()
            }
            .from_person(),
            handoff_chars,
            0,
        )
        .await?;
        Ok(())
    }
}

/// Reads the caller's chat without locking it: a list needn't wait for a
/// turn that holds the lock.
pub(super) async fn read_own_chat<'e>(
    db_: impl sqlx::PgExecutor<'e>,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<ChatSession, AppError> {
    match qc::get_chat_session(db_, id, ws).await.map_err(db)? {
        Some(chat) if chat.created_by == user => Ok(chat),
        _ => Err(AppError::not_found()),
    }
}

#[cfg(test)]
#[path = "chat_followups_tests.rs"]
mod tests;
