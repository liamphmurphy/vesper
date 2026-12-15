//! Pre-turn snapshots of a chat's workspace for /rollback.
//!
//! The capture itself belongs to the unported `checkpoints` package; it
//! joins through [`PreTurnCheckpoints`]. A runner
//! without one captures nothing.

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::runner_lifecycle::Runner;

/// One pre-turn capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureRequest {
    pub workspace_id: Uuid,
    pub chat_id: Uuid,
    pub turn_index: i32,
    /// The workspace on the host; "" records a knowledge-only checkpoint.
    pub workspace_path: String,
}

/// Captures pre-turn checkpoints.
pub trait PreTurnCheckpoints: Send + Sync {
    fn capture_pre_turn<'a>(&'a self, req: CaptureRequest) -> BoxFuture<'a, Result<(), AppError>>;
}

impl Runner {}
