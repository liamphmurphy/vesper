//! Error types and HTTP/MCP error envelope conversion for `vesper-mcp`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use vesper_core::error::AppError;
use vesper_proto::error::{ErrorBody, ErrorCode};

/// Errors produced by MCP transport middleware and tool handlers.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("{0}")]
    App(#[from] AppError),
    #[error("unauthenticated: {0}")]
    Unauthenticated(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("internal error: {0}")]
    Internal(String),
}

impl McpError {
    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::InvalidArgument(msg.into())
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::NotFound(msg.into())
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::Conflict(msg.into())
    }

    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self::Forbidden(msg.into())
    }

    pub fn unauthenticated(msg: impl Into<String>) -> Self {
        Self::Unauthenticated(msg.into())
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    /// HTTP status + Go-compatible error body for `/api/v1/agent/*` REST responses.
    pub fn http_parts(&self) -> (StatusCode, ErrorBody) {
        match self {
            Self::App(err) => {
                if err.is_internal() {
                    tracing::error!(err = %err, "agentapi tool");
                }
                let r = err.response();
                let code = match r.code {
                    "invalid" => ErrorCode::Invalid,
                    "conflict" => ErrorCode::Conflict,
                    "not_found" => ErrorCode::NotFound,
                    _ => ErrorCode::Internal,
                };
                let status =
                    StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                (
                    status,
                    ErrorBody {
                        code,
                        field: r.field,
                        message: r.message,
                    },
                )
            }
            Self::Unauthenticated(m) => (
                StatusCode::UNAUTHORIZED,
                ErrorBody::new(ErrorCode::Unauthenticated, m.clone()),
            ),
            Self::Forbidden(m) => (
                StatusCode::FORBIDDEN,
                ErrorBody::new(ErrorCode::Forbidden, m.clone()),
            ),
            Self::InvalidArgument(m) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorBody::new(ErrorCode::Invalid, m.clone()),
            ),
            Self::NotFound(m) => (
                StatusCode::NOT_FOUND,
                ErrorBody::new(ErrorCode::NotFound, m.clone()),
            ),
            Self::Conflict(m) => (
                StatusCode::CONFLICT,
                ErrorBody::new(ErrorCode::Conflict, m.clone()),
            ),
            Self::Internal(m) => {
                tracing::error!(err = %m, "agentapi internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorBody::new(ErrorCode::Internal, "internal error"),
                )
            }
        }
    }

    /// User/agent-facing error string placed into MCP `tools/call` `isError: true` text.
    pub fn mcp_message(&self) -> String {
        match self {
            Self::App(err) => {
                let r = err.response();
                if let Some(f) = r.field {
                    format!("{f}: {}", r.message)
                } else {
                    r.message
                }
            }
            Self::Internal(_) => "internal error".to_owned(),
            other => other.to_string(),
        }
    }

    /// JSON-RPC 2.0 error object for protocol-level failures.
    pub fn jsonrpc_error_code(&self) -> i64 {
        match self {
            Self::InvalidArgument(_) => -32602,
            Self::NotFound(_) => -32601,
            Self::Unauthenticated(_) | Self::Forbidden(_) => -32001,
            Self::Conflict(_) => -32002,
            Self::App(e) => match e.response().code {
                "invalid" => -32602,
                "not_found" => -32601,
                "conflict" => -32002,
                _ => -32603,
            },
            Self::Internal(_) => -32603,
        }
    }
}

impl From<sqlx::Error> for McpError {
    fn from(err: sqlx::Error) -> Self {
        match err {
            sqlx::Error::RowNotFound => Self::NotFound("not found".into()),
            other => Self::Internal(other.to_string()),
        }
    }
}

impl From<serde_json::Error> for McpError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidArgument(err.to_string())
    }
}

impl IntoResponse for McpError {
    fn into_response(self) -> Response {
        let (status, body) = self.http_parts();
        let payload = serde_json::to_string(&body)
            .unwrap_or_else(|_| json!({"code":"internal","message":"internal error"}).to_string());
        (
            status,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            format!("{payload}\n"),
        )
            .into_response()
    }
}
