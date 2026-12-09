//! Images a chat turn generates. Partial port of
//! `server/internal/runner/chat_images.go`: the types `finish_chat_turn`
//! takes (`ChatImages`, `DirectChatImage`), the failure kinds and message,
//! and the follow-up prompt are ported. Left for a later Phase 1c commit:
//! running the image jobs (`run_chat_image_jobs` reports that none ran) and
//! the follow-up turn's context (`image_followup`, Err).

use vesper_core::error::AppError;

use super::execution::Ctx;
use super::prepare::ContextFile;
use super::runner::not_ported;
use super::runner_lifecycle::{RunCtx, Runner};
use crate::store::models::RunTurn;

/// An image produced in-process by a direct media provider (such as the
/// Gemini API) rather than written into a harness workspace outbox.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DirectChatImage {
    pub name: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// What a turn's image jobs did, for `finish_chat_turn`: whether any ran (so
/// the outbox is harvested) and any images produced directly in-process.
/// What each job made or why it failed is on its chat_image_jobs row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatImages {
    pub ran: bool,
    pub direct: Vec<DirectChatImage>,
}

/// An image job refused by moderation (`chat_image_jobs.failure_kind`).
pub const IMAGE_FAIL_MODERATION: &str = "moderation";
/// An image job that failed for any other reason.
pub const IMAGE_FAIL_ERROR: &str = "error";

/// An image_followup turn's input message: Vesper's, never shown as the
/// person's. `image_followup` appends each job's result.
pub const IMAGE_FOLLOWUP_PROMPT: &str = "(Vesper: this is an automatic follow-up, not a message from the person.) The images you asked for with generate_image in your last reply have been processed. Here is what came of each request:\n";

/// The system message the person sees for a failed job.
pub fn image_failure_message(kind: &str, reason: &str) -> String {
    let mut body = if kind == IMAGE_FAIL_MODERATION {
        format!("The image request was {reason}")
    } else {
        format!("Couldn't create the image: {reason}")
    };
    if !body.ends_with(['.', '!', '?', '…']) {
        body.push('.');
    }
    body
}

impl Runner {
    /// Ported with chat_images.go in a later Phase 1c commit.
    pub async fn image_followup(
        &self,
        _ctx: &Ctx,
        _turn: &RunTurn,
    ) -> Result<(Vec<ContextFile>, String), AppError> {
        Err(not_ported("imageFollowup"))
    }

    /// Ported with chat_images.go in a later Phase 1c commit; until then no
    /// image job runs, so none is reported.
    pub async fn run_chat_image_jobs(
        &self,
        _ctx: &Ctx,
        _c: &RunCtx,
        _turn: &RunTurn,
        _token: &str,
    ) -> ChatImages {
        ChatImages::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_failure_message_ends_a_sentence_once() {
        assert_eq!(
            image_failure_message(IMAGE_FAIL_ERROR, "timed out"),
            "Couldn't create the image: timed out."
        );
        assert_eq!(
            image_failure_message(IMAGE_FAIL_MODERATION, "refused by moderation!"),
            "The image request was refused by moderation!"
        );
        assert_eq!(
            image_failure_message(IMAGE_FAIL_ERROR, "stopped…"),
            "Couldn't create the image: stopped…"
        );
    }
}
