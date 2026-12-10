//! Error types for `vesper-app-core`.

use thiserror::Error;
use vesper_client::store::query_offline::{OqQueueError, QsCacheError};
use vesper_transport::TransportError;

pub type Result<T> = std::result::Result<T, AppCoreError>;

#[derive(Debug, Error)]
pub enum AppCoreError {
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),

    #[error("snapshot cache error: {0}")]
    Cache(#[from] QsCacheError),

    #[error("offline queue error: {0}")]
    OfflineQueue(#[from] OqQueueError),

    #[error("invalid JSON payload: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid action payload: {0}")]
    InvalidPayload(String),
}
