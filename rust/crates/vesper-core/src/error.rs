//! Domain errors the HTTP layer maps to responses, ported from
//! `server/internal/apperr` together with the mapping in
//! `server/internal/httpapi/server.go` (`responseError`).
//!
//! This module stays free of HTTP crates: [`AppError::response`] returns the
//! status, code, message and field, and `vesper-http` turns that into a
//! response body.

use std::error::Error as StdError;

use crate::secrets::SecretsError;

/// Message sent when a request needs secrets but `SECRETS_KEY` isn't set.
const NO_SECRETS_KEY_MESSAGE: &str =
    "Set SECRETS_KEY (openssl rand -base64 32) and restart the API to store secrets";

/// An error a handler returns. Anything that isn't a client mistake, a
/// conflict or a missing record is [`AppError::Internal`] and reaches the
/// client only as "internal error".
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// A client mistake in one input field (Go `*apperr.ValidationError`).
    #[error("{field}: {message}")]
    Invalid { field: String, message: String },
    /// The request is valid but the current state forbids it
    /// (Go `*apperr.ConflictError`); `field` names the stale input, if any.
    #[error("{message}")]
    Conflict {
        field: Option<String>,
        message: String,
    },
    /// The record doesn't exist (Go `apperr.ErrNotFound`).
    #[error("not found")]
    NotFound,
    /// Secrets are needed but `SECRETS_KEY` isn't configured
    /// (Go `secrets.ErrNoKey`).
    #[error(transparent)]
    NoSecretsKey(SecretsError),
    /// Anything else; logged, never shown to the client.
    #[error(transparent)]
    Internal(Box<dyn StdError + Send + Sync>),
}

/// The parts of an error response, independent of any HTTP crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorResponse {
    pub status: u16,
    /// The API's `ErrorCode` (`invalid`, `conflict`, `not_found`, `internal`).
    pub code: &'static str,
    pub message: String,
    pub field: Option<String>,
}

impl AppError {
    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.into(),
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict {
            field: None,
            message: message.into(),
        }
    }

    /// A conflict that names the input field whose state is stale.
    pub fn conflict_field(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Conflict {
            field: Some(field.into()),
            message: message.into(),
        }
    }

    pub fn not_found() -> Self {
        Self::NotFound
    }

    pub fn internal(err: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        Self::Internal(err.into())
    }

    /// Whether the caller should log this error: only internal errors are
    /// hidden from the client, so only they need the server log.
    pub fn is_internal(&self) -> bool {
        matches!(self, Self::Internal(_))
    }

    /// The response Go's `responseError` writes for this error.
    pub fn response(&self) -> ErrorResponse {
        match self {
            Self::Invalid { field, .. } => ErrorResponse {
                status: 422,
                code: "invalid",
                message: self.to_string(),
                field: Some(field.clone()),
            },
            Self::Conflict { field, message } => ErrorResponse {
                status: 409,
                code: "conflict",
                message: message.clone(),
                field: field.clone().filter(|f| !f.is_empty()),
            },
            Self::NoSecretsKey(_) => ErrorResponse {
                status: 409,
                code: "conflict",
                message: NO_SECRETS_KEY_MESSAGE.to_owned(),
                field: None,
            },
            Self::NotFound => ErrorResponse {
                status: 404,
                code: "not_found",
                message: "not found".to_owned(),
                field: None,
            },
            Self::Internal(_) => ErrorResponse {
                status: 500,
                code: "internal",
                message: "internal error".to_owned(),
                field: None,
            },
        }
    }
}

impl From<SecretsError> for AppError {
    fn from(err: SecretsError) -> Self {
        match err {
            SecretsError::NoKey => Self::NoSecretsKey(err),
            other => Self::internal(other),
        }
    }
}

/// Quotes `s` the way Go's `%q` verb does for ASCII, control and Unicode
/// space characters, so error messages that embed user input read the same
/// from Go and Rust binaries. (Go also escapes other non-graphic runes, such
/// as format characters; those pass through here unescaped.)
pub(crate) fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{07}' => out.push_str("\\a"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_control() || c.is_whitespace() && c != ' ' => {
                if (c as u32) <= 0xffff {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                } else {
                    out.push_str(&format!("\\U{:08x}", c as u32));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_maps_to_422_with_field() {
        let err = AppError::invalid("title", format!("must be at most {} characters", 200));
        assert_eq!(err.to_string(), "title: must be at most 200 characters");
        assert_eq!(
            err.response(),
            ErrorResponse {
                status: 422,
                code: "invalid",
                message: "title: must be at most 200 characters".into(),
                field: Some("title".into()),
            }
        );
    }

    #[test]
    fn conflict_maps_to_409_with_optional_field() {
        let err = AppError::conflict(format!("run {} is not active", "r_123"));
        assert_eq!(err.to_string(), "run r_123 is not active");
        let resp = err.response();
        assert_eq!(
            (resp.status, resp.code, resp.field),
            (409, "conflict", None)
        );
        assert_eq!(resp.message, "run r_123 is not active");

        let err = AppError::conflict_field("base_version", "page changed from 1 to 2");
        assert_eq!(err.to_string(), "page changed from 1 to 2");
        let resp = err.response();
        assert_eq!(resp.status, 409);
        assert_eq!(resp.field.as_deref(), Some("base_version"));
    }

    #[test]
    fn not_found_maps_to_404() {
        let err = AppError::not_found();
        assert_eq!(err.to_string(), "not found");
        let resp = err.response();
        assert_eq!(
            (resp.status, resp.code, resp.message.as_str()),
            (404, "not_found", "not found")
        );
    }

    #[test]
    fn missing_secrets_key_maps_to_409_with_setup_hint() {
        let err = AppError::from(SecretsError::NoKey);
        let resp = err.response();
        assert_eq!((resp.status, resp.code), (409, "conflict"));
        assert_eq!(resp.message, NO_SECRETS_KEY_MESSAGE);
        assert!(!err.is_internal());
    }

    #[test]
    fn everything_else_is_an_opaque_500() {
        let err = AppError::internal("db exploded: password=hunter2");
        assert!(err.is_internal());
        let resp = err.response();
        assert_eq!(
            (resp.status, resp.code, resp.message.as_str(), resp.field),
            (500, "internal", "internal error", None)
        );
        assert!(
            AppError::from(SecretsError::Decrypt {
                name: "git:pat".into()
            })
            .is_internal()
        );
    }

    #[test]
    fn go_quote_matches_go_percent_q() {
        assert_eq!(go_quote("plain"), r#""plain""#);
        assert_eq!(go_quote("a\"b\\c"), r#""a\"b\\c""#);
        assert_eq!(go_quote("tab\tnl\n\x01"), r#""tab\tnl\n\x01""#);
        assert_eq!(go_quote("ü ok"), "\"ü ok\"");
        assert_eq!(go_quote("\u{2028}\u{a0}"), r#""\u2028\u00a0""#);
    }
}
