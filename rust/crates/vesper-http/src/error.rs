//! Responses written the way Go writes them: the JSON error envelope
//! (`writeError`), `json.NewEncoder(w).Encode` bodies, `http.Error` text and
//! `http.Redirect`.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use vesper_core::error::AppError;
use vesper_proto::error::{ErrorBody, ErrorCode};

/// An API error response: a status and the `{code, field, message}` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: ErrorBody,
}

impl ApiError {
    pub fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            body: ErrorBody::new(code, message),
        }
    }

    pub fn with_field(
        status: StatusCode,
        code: ErrorCode,
        message: impl Into<String>,
        field: impl Into<String>,
    ) -> Self {
        Self {
            status,
            body: ErrorBody::with_field(code, message, field),
        }
    }

    /// Logs `err` under `what` and answers an opaque 500, as Go's
    /// `authFailed` and the middleware's lookups do.
    pub fn internal(what: &str, err: impl std::fmt::Display) -> Self {
        tracing::error!(err = %err, "{what}");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "internal error",
        )
    }
}

impl From<AppError> for ApiError {
    /// Go's `responseError`: internal errors are logged and hidden.
    fn from(err: AppError) -> Self {
        if err.is_internal() {
            tracing::error!(err = %err, "handler");
        }
        let r = err.response();
        let code = match r.code {
            "invalid" => ErrorCode::Invalid,
            "conflict" => ErrorCode::Conflict,
            "not_found" => ErrorCode::NotFound,
            _ => ErrorCode::Internal,
        };
        Self {
            status: StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body: ErrorBody {
                code,
                field: r.field,
                message: r.message,
            },
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        json_response(self.status, &self.body)
    }
}

/// `w.Header().Set("Content-Type", "application/json")` then
/// `json.NewEncoder(w).Encode(v)`: Go's escaping and a trailing newline.
pub(crate) fn json_response<T: Serialize + ?Sized>(status: StatusCode, value: &T) -> Response {
    match go_encode(value) {
        Ok(body) => (
            status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            body,
        )
            .into_response(),
        Err(err) => ApiError::internal("encode response", err).into_response(),
    }
}

/// Serializes like Go's `json.Encoder.Encode`: serde's compact output with
/// `<`, `>`, `&`, U+2028 and U+2029 escaped (they only occur inside strings,
/// so replacing them textually is exact), then a newline.
pub(crate) fn go_encode<T: Serialize + ?Sized>(value: &T) -> Result<String, serde_json::Error> {
    let raw = serde_json::to_string(value)?;
    let mut out = String::with_capacity(raw.len() + 1);
    for c in raw.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out.push('\n');
    Ok(out)
}

/// Go's `http.Error`: plain text with a trailing newline, sniffing off.
pub(crate) fn text_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        format!("{message}\n"),
    )
        .into_response()
}

/// Go's `http.ServeMux` answer for a path no pattern matches.
pub(crate) async fn not_found() -> Response {
    text_error(StatusCode::NOT_FOUND, "404 page not found")
}

/// Go's `http.ServeMux` answer for a known path with another method (axum
/// adds the `Allow` header).
pub(crate) async fn method_not_allowed() -> Response {
    text_error(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")
}

/// Go's `http.Redirect(w, r, location, 303)` for a GET: the HTML link body
/// and content type it writes. Every location here is a fixed path with
/// nothing to HTML-escape.
pub(crate) fn see_other(location: &'static str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, HeaderValue::from_static(location)),
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
        ],
        format!("<a href=\"{location}\">See Other</a>.\n\n"),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_encode_escapes_html_and_appends_newline() {
        let body = ErrorBody::new(ErrorCode::Invalid, "a <b> & \u{2028}");
        assert_eq!(
            go_encode(&body).unwrap(),
            "{\"code\":\"invalid\",\"message\":\"a \\u003cb\\u003e \\u0026 \\u2028\"}\n"
        );
    }

    #[test]
    fn app_errors_map_like_response_error() {
        let e = ApiError::from(AppError::invalid("login", "bad"));
        assert_eq!(e.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(e.body.code, ErrorCode::Invalid);
        assert_eq!(e.body.field.as_deref(), Some("login"));
        let e = ApiError::from(AppError::internal("boom"));
        assert_eq!(e.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(e.body.message, "internal error");
    }
}
