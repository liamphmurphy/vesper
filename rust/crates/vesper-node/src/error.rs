//! Error types for the Zero-DB Plane 2 `vesper-node` execution engine.

use thiserror::Error;

/// Errors returned by `vesper-node` enrollment, CAS blob transfers, credential
/// materialization, turn execution, and outbound WebSocket Node Link sessions.
#[derive(Debug, Error)]
pub enum NodeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("url parse error: {0}")]
    Url(#[from] url::ParseError),

    #[error("websocket error: {0}")]
    WebSocket(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("authentication error: {0}")]
    Auth(String),

    #[error("http status {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("sha256 digest mismatch: expected {expected}, got {actual}")]
    DigestMismatch { expected: String, actual: String },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("turn cancelled")]
    Cancelled,
}

impl From<tokio_tungstenite::tungstenite::Error> for NodeError {
    fn from(err: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(err.to_string())
    }
}
