//! Error types for `vesper-transport`.

use thiserror::Error;
use vesper_client::api::client::ApiClientError;

pub type Result<T> = std::result::Result<T, TransportError>;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("invalid API path: {0}")]
    InvalidPath(#[from] ApiClientError),

    #[error("invalid URL: {0}")]
    InvalidUrl(#[from] url::ParseError),

    #[error("no-auth mode is only permitted for loopback URLs, refusing {url}")]
    NonLoopbackNoAuth { url: String },

    #[error("unauthorized: {message}")]
    Unauthorized { message: String },

    #[error("HTTP {status}: {message}")]
    HttpStatus { status: i32, message: String },

    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("config TOML error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("config TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("profile not found: {name}")]
    ProfileNotFound { name: String },

    #[error("browser sign-in denied by user")]
    AuthDenied,

    #[error("browser sign-in session expired")]
    AuthExpired,

    #[error("browser sign-in timed out")]
    AuthTimedOut,

    #[error("websocket error: {0}")]
    WebSocket(String),
}
