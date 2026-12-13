//! Port of `server/internal/runs/chat_images.go`: generate_image requests from
//! a chat turn on a harness that can't make images itself.

use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::caps_of;
use vesper_harness::gocompat::go_quote;

use super::Service;
use super::chat::{chat_caps, one};
use super::chat_personas::chat_speaker_id;
use super::image_engine::{
    chat_persona_image_engine, image_engine_preference, pick_image_engine_with,
};
use super::is_chat_purpose;
use crate::store::chat as qc;
use crate::store::chat_image_jobs as qi;
use crate::store::library as ql;
use crate::store::models::{ChatImageJob, ChatSession, LibraryItem};
use crate::store::runs as q;

/// Caps generate_image requests in one chat turn.
pub const MAX_CHAT_IMAGE_JOBS_PER_TURN: i32 = 2;

/// The run_turns trigger of the one automatic turn that follows a chat turn
/// whose generate_image jobs ran: it shows the assistant what they made (or why
/// they failed) so it can react. It has no user message.
pub const TRIGGER_IMAGE_FOLLOWUP: &str = "image_followup";

/// Bounds an image prompt (and `chat_image_jobs.prompt`).
pub const MAX_CHAT_IMAGE_PROMPT_RUNES: usize = 4000;

/// Reference roles a generate_image request may ask for: the likeness of the
/// chat's persona...
pub const REFERENCE_PERSONA: &str = "persona";
/// ...or of the person (their Library 'self' reference).
pub const REFERENCE_PERSON: &str = "person";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The reference images that apply in chat, by role ([`REFERENCE_PERSONA`],
/// [`REFERENCE_PERSON`]): the person's own and the speaking persona's, read
/// fresh so a change in the Library applies at once.
pub async fn chat_references(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<HashMap<String, LibraryItem>, AppError> {
    let items = ql::library_references(
        &mut *conn,
        chat.workspace_id,
        chat.created_by,
        chat_speaker_id(chat),
    )
    .await
    .map_err(db)?;
    let mut out = HashMap::new();
    for it in items {
        match it.reference.as_deref() {
            Some("self") => {
                out.insert(REFERENCE_PERSON.to_owned(), it);
            }
            Some("persona") => {
                out.insert(REFERENCE_PERSONA.to_owned(), it);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// A checked generate_image request, ready for [`insert_chat_image_job`].
struct ChatImageRequest {
    ws: Uuid,
    run_id: Uuid,
    turn_id: Uuid,
    chat_id: Uuid,
    prompt: String,
    harness: String,
    model: String,
    roles: Vec<String>,
}

impl Service {
    /// Records a generate_image request from a chat turn on a harness that
    /// can't make images itself. The runner creates the image with a one-shot
    /// step on the image engine (Codex or Antigravity) once the turn's reply
    /// is done. The capability is read fresh from the chat's persona, so
    /// turning images off applies at once. `references` asks for the persona's
    /// and/or the person's likeness; each must have a reference image in the
    /// person's Library.
    pub async fn queue_chat_image(
        &self,
        ws: Uuid,
        run_id: Uuid,
        prompt: &str,
        references: &[String],
    ) -> Result<ChatImageJob, AppError> {
        let req = self
            .prepare_chat_image(ws, run_id, prompt, references)
            .await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        one(qc::lock_chat_session(&mut *tx, req.chat_id, ws).await)?;
        let job = insert_chat_image_job(&mut tx, &req).await?;
        tx.commit().await.map_err(db)?;
        Ok(job)
    }

    /// Checks a request to make an image in a chat turn: the prompt, the
    /// references, that the run is answering a message on a harness that can't
    /// make images itself, the persona's capability and that an image engine
    /// is available. It reads without locking; [`insert_chat_image_job`]
    /// enforces the per-turn cap under the chat's lock.
    async fn prepare_chat_image(
        &self,
        ws: Uuid,
        run_id: Uuid,
        prompt: &str,
        references: &[String],
    ) -> Result<ChatImageRequest, AppError> {
        let prompt = prompt.trim();
        let n = prompt.chars().count();
        if !(1..=MAX_CHAT_IMAGE_PROMPT_RUNES).contains(&n) {
            return Err(AppError::invalid("prompt", "provide 1–4000 characters"));
        }
        let mut roles: Vec<String> = Vec::new();
        for r in references {
            if r != REFERENCE_PERSONA && r != REFERENCE_PERSON {
                return Err(AppError::invalid(
                    "references",
                    format!(
                        "use {} (your own likeness) or {} (the person's)",
                        go_quote(REFERENCE_PERSONA),
                        go_quote(REFERENCE_PERSON)
                    ),
                ));
            }
            if !roles.contains(r) {
                roles.push(r.clone());
            }
        }
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let run = one(q::get_run(&mut *conn, run_id, ws).await)?;
        if !is_chat_purpose(&run.purpose) {
            return Err(AppError::conflict("generate_image only works in a chat"));
        }
        if run.state != "running" {
            return Err(AppError::conflict(
                "generate_image only works while you are answering a message",
            ));
        }
        if caps_of(&run.harness).chat_inline_image_gen {
            return Err(AppError::conflict(
                "This chat runs on Codex: use your own image generation tool, then copy the image into .vesper-run/outbox/. generate_image is for other models.",
            ));
        }
        let Some(chat) = qc::chat_session_for_run(&mut *conn, Some(run.id))
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "this chat run is no longer attached to a chat",
            ));
        };
        // The Codex step shares the run's token and sees its tools; it must
        // not queue more images for itself. (A job the control plane runs
        // in-process has no such step.)
        if qi::running_chat_image_jobs(&mut *conn, run.id)
            .await
            .map_err(db)?
            .iter()
            .any(|j| j.codex_session_id.as_deref() != Some(qi::CONTROL_PLANE_IMAGE_SESSION))
        {
            return Err(AppError::conflict(
                "An image is being made right now; generate_image isn't available to that step",
            ));
        }
        let caps = chat_caps(&mut conn, &chat).await?;
        if !caps.images {
            return Err(AppError::conflict(
                "This persona can't generate images; tell the person it isn't enabled.",
            ));
        }
        if !roles.is_empty() {
            let refs = chat_references(&mut conn, &chat).await?;
            for r in &roles {
                if refs.contains_key(r) {
                    continue;
                }
                if r == REFERENCE_PERSONA {
                    return Err(AppError::conflict(
                        "There is no reference image of you (this persona). Call generate_image again without \"persona\" in references, describing your look in the prompt; the person can pick one in their Library with \"Use as reference\".",
                    ));
                }
                return Err(AppError::conflict(
                    "The person hasn't set a reference image of themselves. Call generate_image again without \"person\" in references, describing them in the prompt; they can upload a photo in their Library and choose \"Use as my reference\".",
                ));
            }
        }
        let catalog = self.chat_catalog().list(Some(&mut *conn), ws).await?;
        let persona_engine = chat_persona_image_engine(&mut conn, &chat).await?;
        let preference = image_engine_preference(&mut conn, ws, &persona_engine).await?;
        let gemini = self.gemini_image_info(ws).await;
        let (engine, model) = pick_image_engine_with(&catalog, &gemini, &preference).map_err(
            |reason| {
                AppError::conflict(format!(
                    "Image generation isn't available: {reason}. The person can configure one in Settings → Workspace → Media providers."
                ))
            },
        )?;
        let Some(turn) = qi::running_chat_turn(&mut *conn, run.id)
            .await
            .map_err(db)?
        else {
            return Err(AppError::conflict(
                "generate_image only works while you are answering a message",
            ));
        };
        // The follow-up only reports what earlier requests made; a request
        // from it would queue another follow-up, and so on.
        if turn.trigger == TRIGGER_IMAGE_FOLLOWUP {
            return Err(AppError::conflict(
                "generate_image isn't available while you react to the images you already asked for. Tell the person what came of them; make another only when they ask in a new message.",
            ));
        }
        Ok(ChatImageRequest {
            ws,
            run_id: run.id,
            turn_id: turn.id,
            chat_id: chat.id,
            prompt: prompt.to_owned(),
            harness: engine,
            model,
            roles,
        })
    }
}

/// Queues a prepared request. The caller holds the chat's lock, so two
/// requests can't both pass the per-turn cap.
async fn insert_chat_image_job(
    conn: &mut PgConnection,
    req: &ChatImageRequest,
) -> Result<ChatImageJob, AppError> {
    let n = qi::count_chat_image_jobs_for_turn(&mut *conn, req.run_id, req.turn_id)
        .await
        .map_err(db)?;
    if n >= MAX_CHAT_IMAGE_JOBS_PER_TURN {
        return Err(AppError::conflict(format!(
            "You can request at most {MAX_CHAT_IMAGE_JOBS_PER_TURN} images in one reply; tell the person to ask again for more."
        )));
    }
    one(qi::create_chat_image_job(
        &mut *conn,
        &qi::CreateChatImageJobParams {
            workspace_id: req.ws,
            run_id: req.run_id,
            turn_id: req.turn_id,
            chat_id: req.chat_id,
            prompt: req.prompt.clone(),
            model: req.model.clone(),
            harness: req.harness.clone(),
            reference_roles: req.roles.clone(),
        },
    )
    .await)
}

/// Whether the chat's persona may make images right now.
pub async fn chat_images_on(conn: &mut PgConnection, chat: &ChatSession) -> Result<bool, AppError> {
    Ok(chat_caps(conn, chat).await?.images)
}

#[cfg(test)]
#[path = "chat_images_tests.rs"]
mod tests;
