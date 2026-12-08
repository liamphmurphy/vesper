//! The API error envelope: `api.Error` as written by `writeError` in
//! `server/internal/httpapi/server.go`, and the `Error` schema in
//! `api/openapi.yaml`.

use serde::{Deserialize, Serialize};

/// `Error.code`: every value of the OpenAPI enum (`api.ErrorCode` in Go).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotFound,
    Invalid,
    Conflict,
    Internal,
    NoUser,
    Unauthenticated,
    Forbidden,
}

impl ErrorCode {
    /// The wire string, identical to the serialized form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Invalid => "invalid",
            Self::Conflict => "conflict",
            Self::Internal => "internal",
            Self::NoUser => "no_user",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
        }
    }
}

/// The JSON body of every API error response.
///
/// Field order is Go's struct order (`code`, `field`, `message`), so a
/// serialized body matches the Go server's byte for byte. `field` names the
/// offending request field on `invalid` errors and is omitted otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    pub message: String,
}

impl ErrorBody {
    /// An error with no offending field (Go's `writeError(..., "")`).
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            field: None,
            message: message.into(),
        }
    }

    /// An error naming the request field that caused it.
    pub fn with_field(
        code: ErrorCode,
        message: impl Into<String>,
        field: impl Into<String>,
    ) -> Self {
        Self {
            code,
            field: Some(field.into()),
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_round_trips_through_its_wire_string() {
        let all = [
            (ErrorCode::NotFound, "not_found"),
            (ErrorCode::Invalid, "invalid"),
            (ErrorCode::Conflict, "conflict"),
            (ErrorCode::Internal, "internal"),
            (ErrorCode::NoUser, "no_user"),
            (ErrorCode::Unauthenticated, "unauthenticated"),
            (ErrorCode::Forbidden, "forbidden"),
        ];
        for (code, wire) in all {
            assert_eq!(code.as_str(), wire);
            assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{wire}\""));
            assert_eq!(
                serde_json::from_str::<ErrorCode>(&format!("\"{wire}\"")).unwrap(),
                code
            );
        }
    }

    #[test]
    fn error_without_field_matches_go() {
        // writeError(w, 503, api.NoUser, "no workspace user yet", "")
        let golden = r#"{"code":"no_user","message":"no workspace user yet"}"#;
        let body = ErrorBody::new(ErrorCode::NoUser, "no workspace user yet");
        assert_eq!(serde_json::to_string(&body).unwrap(), golden);
        assert_eq!(serde_json::from_str::<ErrorBody>(golden).unwrap(), body);
    }

    #[test]
    fn error_with_field_matches_go_field_order() {
        // readCredentials' login validation error.
        let golden = r#"{"code":"invalid","field":"login","message":"use 1 to 64 letters, digits, or . _ @ -"}"#;
        let body = ErrorBody::with_field(
            ErrorCode::Invalid,
            "use 1 to 64 letters, digits, or . _ @ -",
            "login",
        );
        assert_eq!(serde_json::to_string(&body).unwrap(), golden);
        assert_eq!(serde_json::from_str::<ErrorBody>(golden).unwrap(), body);
    }

    #[test]
    fn unknown_code_is_rejected() {
        assert!(serde_json::from_str::<ErrorBody>(r#"{"code":"teapot","message":"x"}"#).is_err());
    }
}
