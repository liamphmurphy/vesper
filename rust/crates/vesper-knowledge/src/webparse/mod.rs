//! Fetches public HTTPS URLs (or prompt-supplied URL templates with strictly
//! validated slug parameters) through an SSRF-checked transport and parses
//! JSON, RSS/Atom feeds, CSV, HTML, and plain text into bounded, structured
//! responses. Ported from `server/internal/webparse`.

pub mod parse;
pub mod query;
pub mod template;

#[cfg(test)]
mod tests;

use std::time::Duration;

use vesper_core::error::AppError;
use vesper_core::httpclient::Blocked;

pub use parse::{
    DEFAULT_MAX_CHARS, FetchOptions, Link, MAX_MAX_CHARS, ParseResult, Table, detect_format,
    fetch_and_parse,
};
pub use query::{
    DEFAULT_LIMIT, Filter, ItemsResult, MAX_LIMIT, QueryOptions, eval_path, filter_and_project,
    parse_time, parse_time_str,
};
pub use template::{MAX_PLACEHOLDERS, MAX_URL_LENGTH, SLUG_RE, resolve_template, token_mentioned};

#[derive(Debug, thiserror::Error)]
pub enum WebParseError {
    #[error("{field}: {message}")]
    Validation { field: String, message: String },
    #[error(transparent)]
    Blocked(#[from] Blocked),
    #[error("request timed out after {}s", .0.as_secs())]
    Timeout(Duration),
    #[error("{0}")]
    Http(String),
    #[error("{0}")]
    Parse(String),
}

impl From<WebParseError> for AppError {
    fn from(err: WebParseError) -> Self {
        match err {
            WebParseError::Validation { field, message } => AppError::invalid(field, message),
            other => AppError::internal(other),
        }
    }
}

pub(crate) fn invalid(field: impl Into<String>, message: impl Into<String>) -> WebParseError {
    WebParseError::Validation {
        field: field.into(),
        message: message.into(),
    }
}
