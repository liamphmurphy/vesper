//! Redoing or editing the
//! person's newest message.

use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{ChatTurnOptions, lock_chat, one};
use super::chat_personas::{relay_limit_in, route_human_message};
use crate::chatmodels::Selection;
use crate::store::chat::{
    self as qc, SetChatMessageTurnParams, SetChatSelectionParams, SetChatSpeakerParams,
};
use crate::store::models::ChatMessage;

/// Optional model/harness/effort overrides when redoing or regenerating the
/// last turn.
#[derive(Clone, Debug, Default)]
pub struct ChatEditOptions {
    pub expected_tail: Option<Vec<(Uuid, String)>>,
    pub harness: String,
    pub model: String,
    pub effort: String,
}

/// Bounds how much of the replaced message the new turn quotes.
const EDIT_QUOTE_RUNES: usize = 2000;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Tells the persona the turn is being redone. The harness session still
/// holds the old turn, and whatever it did to files or through tools has
/// happened, so it can't simply vanish; the stored message is only what the
/// person wrote.
pub(super) fn edit_note(previous: &str, body: &str) -> String {
    if previous == body {
        return "(Vesper: the person asked you to try your last reply again. It has been removed from the chat, so answer their message afresh; anything it changed in files or through tools is still in place.)\n\n".to_owned();
    }
    let mut previous = previous.to_owned();
    if previous.chars().count() > EDIT_QUOTE_RUNES {
        previous = previous.chars().take(EDIT_QUOTE_RUNES).collect::<String>() + "…";
    }
    format!(
        "(Vesper: the person edited their last message and is redoing that turn. Your reply to the earlier version has been removed from the chat, so answer this version instead; anything it changed in files or through tools is still in place. The earlier version was:\n> {})\n\n",
        previous.replace('\n', "\n> ")
    )
}

impl Service {
    /// Replaces the person's newest message and everything after it with a
    /// new turn on the edited text. Sending the same text retries the turn.
    /// Its attachments and context stay with the message.
    pub async fn edit_last_chat_message(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        body: &str,
        opt: ChatEditOptions,
    ) -> Result<ChatMessage, AppError> {
        let body = body.trim();
        if body.is_empty() || body.chars().count() > 100_000 {
            return Err(AppError::invalid("body", "provide 1–100000 characters"));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut chat = lock_chat(&mut tx, ws, user, id).await?;
        if chat.archived {
            return Err(AppError::conflict("the chat is archived"));
        }
        if chat.state == "running" || chat.interrupt_message_id.is_some() {
            return Err(AppError::conflict(
                "wait for the reply to finish, or stop it first",
            ));
        }
        if !opt.harness.is_empty() || !opt.model.is_empty() || !opt.effort.is_empty() {
            let cur = Selection {
                harness: chat.harness.clone(),
                model: chat.model.clone(),
                effort: chat.effort.clone(),
                auto_model: chat.auto_model,
            };
            let req = Selection {
                harness: opt.harness,
                model: opt.model,
                effort: opt.effort,
                auto_model: false,
            };
            let sel = self
                .chat_catalog()
                .resolve(Some(&mut tx), chat.workspace_id, &cur, &req)
                .await?;
            if sel != cur {
                chat = one(qc::set_chat_selection(
                    &mut *tx,
                    &SetChatSelectionParams {
                        id: chat.id,
                        harness: sel.harness,
                        model: sel.model,
                        effort: sel.effort,
                        auto_model: sel.auto_model,
                    },
                )
                .await)?;
            }
        }
        let last = qc::last_chat_user_message(&mut *tx, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("there's no message to edit yet"))?;
        if let Some(expected) = opt.expected_tail {
            let actual = qc::list_chat_messages(
                &mut *tx,
                id,
                last.seq - 1,
                expected
                    .len()
                    .saturating_add(1)
                    .try_into()
                    .unwrap_or(i32::MAX),
            )
            .await
            .map_err(db)?;
            if !actual.into_iter().map(|m| (m.id, m.body_md)).eq(expected) {
                return Err(AppError::conflict(
                    "The conversation changed. Review the latest replies before retrying.",
                ));
            }
        }
        qc::delete_chat_messages_after(&mut *tx, chat.id, last.seq)
            .await
            .map_err(db)?;
        qc::set_chat_message_body(&mut *tx, last.id, body)
            .await
            .map_err(db)?;
        let (speaker, queue) = route_human_message(&mut tx, &chat, body).await?;
        let chat = one(qc::set_chat_speaker(
            &mut *tx,
            &SetChatSpeakerParams {
                id: chat.id,
                speaker_persona_id: speaker,
                queued_persona_ids: queue,
                relay_turns: 0,
                relay_limit: relay_limit_in(body),
            },
        )
        .await)?;
        let (_, run, turn) = self
            .start_classified_chat_turn(
                &mut tx,
                chat,
                &format!("{}{body}", edit_note(&last.body_md, body)),
                body,
                false,
                true,
                false,
                self.handoff_budget(),
                0,
                ChatTurnOptions {
                    person_initiated: true,
                    ..ChatTurnOptions::default()
                },
            )
            .await?;
        qc::set_chat_message_turn(
            &mut *tx,
            &SetChatMessageTurnParams {
                id: last.id,
                run_id: Some(run.id),
                run_turn_id: Some(turn.id),
                harness: Some(run.harness),
                model: Some(run.model),
            },
        )
        .await
        .map_err(db)?;
        let out = one(qc::get_chat_message(&mut *tx, last.id).await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }
}

#[cfg(test)]
#[path = "chat_edit_tests.rs"]
mod tests;
