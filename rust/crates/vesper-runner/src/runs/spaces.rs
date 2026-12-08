//! A chat's space. Partial port of `server/internal/runs/spaces.go`,
//! declared from `chat.rs`: only resolving a new chat's space and reading a
//! chat's. Space management isn't ported yet.

use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::ChatInput;
use crate::store::chat_spaces::{get_chat_space, get_chat_space_by_id};
use crate::store::models::{ChatSession, ChatSpace};

/// The space a new chat goes in, which must be one of the creator's. Its
/// persona and connectors fill in what `input` doesn't give.
pub(super) async fn chat_space(
    conn: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    input: &mut ChatInput,
) -> Result<Option<Uuid>, AppError> {
    let Some(space_id) = input.space_id else {
        return Ok(None);
    };
    let Some(sp) = get_chat_space(conn, space_id, ws, user)
        .await
        .map_err(AppError::internal)?
    else {
        return Err(AppError::invalid("space_id", "unknown space"));
    };
    if input.persona_id.is_none() && sp.persona_id.is_some() {
        input.persona_id = sp.persona_id;
    }
    if input.connector_ids.is_none() {
        input.connector_ids = Some(sp.connector_ids.clone());
    }
    Ok(Some(sp.id))
}

/// The chat's space, if it is in one of its creator's.
pub(super) async fn chat_space_of(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<Option<ChatSpace>, AppError> {
    let Some(space_id) = chat.space_id else {
        return Ok(None);
    };
    let sp = get_chat_space_by_id(conn, space_id)
        .await
        .map_err(AppError::internal)?;
    // A space is its person's own; a chat can only be in one of its creator's.
    Ok(sp.filter(|sp| sp.user_id == chat.created_by && sp.workspace_id == chat.workspace_id))
}
