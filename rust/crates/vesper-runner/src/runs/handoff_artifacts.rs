//! Port of `server/internal/runs/handoff_artifacts.go`: what a fresh harness
//! segment gets about the chat besides its messages: the work its messages
//! only point at (canvases and the prompts behind generated images).
//!
//! The pure half (`fencedBlocks`, `compactArtifacts`, `renderArtifacts`, and
//! the `HandoffArtifact`, `HandoffContext` and `HandoffCanvas` types) was
//! ported with `handoff.go` in [`handoff`](super::handoff). What is here is
//! `loadHandoffContext` and `handoffCanvases`, which read the database, and
//! [`HandoffArtifactLoader`], the implementation of the
//! [`HandoffArtifacts`] stand-in that `chat` takes.

use futures_util::future::BoxFuture;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::HandoffArtifacts;
use super::handoff::{HandoffCanvas, HandoffContext};
use crate::store::chat_canvases::{latest_chat_canvas_version, list_chat_canvases};
use crate::store::chat_image_jobs::recent_chat_image_prompts;

/// Bounds how many canvases the handoff names.
const HANDOFF_CANVAS_LIST: usize = 10;
/// Bounds how many generated images the handoff describes.
const HANDOFF_IMAGE_PROMPTS: i32 = 5;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Loads a handoff's canvases and image prompts from the database.
#[derive(Clone, Copy, Debug, Default)]
pub struct HandoffArtifactLoader;

impl HandoffArtifacts for HandoffArtifactLoader {
    fn load_handoff_context<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        chat_id: Uuid,
    ) -> BoxFuture<'a, Result<HandoffContext, AppError>> {
        Box::pin(load_handoff_context(conn, chat_id))
    }
}

/// Gathers what a fresh segment needs beyond the messages.
pub async fn load_handoff_context(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<HandoffContext, AppError> {
    let canvases = handoff_canvases(conn, chat_id).await?;
    let images = recent_chat_image_prompts(&mut *conn, chat_id, HANDOFF_IMAGE_PROMPTS)
        .await
        .map_err(db)?;
    Ok(HandoffContext {
        canvases,
        image_prompts: images.into_iter().map(|im| im.prompt).collect(),
    })
}

/// Lists the chat's most recently changed canvases, oldest first, with the
/// latest version of the newest one inline. A message only carries a canvas's
/// id, so without this a fresh segment knows a canvas exists but not what is
/// on it.
async fn handoff_canvases(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<Vec<HandoffCanvas>, AppError> {
    let mut rows = list_chat_canvases(&mut *conn, chat_id).await.map_err(db)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    rows.sort_by_key(|r| r.updated_at); // stable, as `slices.SortStableFunc`
    let keep = rows.len().saturating_sub(HANDOFF_CANVAS_LIST);
    let rows = rows.split_off(keep);
    let mut out: Vec<HandoffCanvas> = rows
        .iter()
        .map(|r| HandoffCanvas {
            id: r.id.to_string(),
            kind: r.kind.clone(),
            title: r.title.clone(),
            version: r.seq,
            body: String::new(),
        })
        .collect();
    let Some(newest) = rows.last() else {
        return Ok(out);
    };
    if let Some(v) = latest_chat_canvas_version(&mut *conn, newest.id)
        .await
        .map_err(db)?
        && let Some(last) = out.last_mut()
    {
        last.version = v.seq;
        last.body = v.body;
    }
    Ok(out)
}

#[cfg(test)]
#[path = "handoff_artifacts_tests.rs"]
mod tests;
