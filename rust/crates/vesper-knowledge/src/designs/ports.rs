//! Narrow port traits for services this crate can't depend on. Starting a
//! chat reuses [`crate::docs::ports::ChatStarter`]; this adds the one other
//! `runs.Service` call Designs makes.

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

/// Port for the runs service's chat deletion (implemented by
/// `vesper_http_base::chat_ports::RunsChats`): removes a chat and
/// its messages, cancelling a running turn first. Designs uses it to undo a
/// copy whose images couldn't be copied. Without one, that cleanup is skipped.
pub trait ChatDeleter: Send + Sync {
    fn delete_chat<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}
