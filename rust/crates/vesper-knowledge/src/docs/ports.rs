//! Narrow port traits for services this crate can't depend on
//! (`vesper-runner` is a Layer-2 sibling that depends on knowledge, not the
//! other way round). Without an implementation the feature that needs one is
//! off and says so; nothing is faked.
//!
//! Public so `slides` and `designs`, which start chats the same way, reuse it.

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::ChatSession;

/// The chat-creation inputs that Docs uses. Every other field keeps the chat's defaults. Add fields
/// here only as a caller needs them.
#[derive(Debug, Clone, Default)]
pub struct StartChatInput {
    pub title: String,
    /// Puts the chat in one of the creator's spaces.
    pub space_id: Option<Uuid>,
}

/// Port for the runs service's chat start (implemented by
/// `vesper_http_base::chat_ports::RunsChats`): creates an idle chat
/// for `user` in workspace `ws` and returns its session row.
pub trait ChatStarter: Send + Sync {
    fn start_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: StartChatInput,
    ) -> BoxFuture<'a, Result<ChatSession, AppError>>;
}
