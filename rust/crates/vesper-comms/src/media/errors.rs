//! Normalized provider error types for media generation backends.
//! Ported from `server/internal/media/errors.go`.

use std::fmt;
use std::time::Duration;

/// Categorizes provider failures so the API and UI can render actionable
/// guidance across all adapters without vendor-specific branching.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Auth,
    Quota,
    RateLimit,
    Filtered,
    Unavailable,
    #[default]
    #[serde(rename = "error")]
    Unknown,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Quota => "quota",
            Self::RateLimit => "rate_limit",
            Self::Filtered => "filtered",
            Self::Unavailable => "unavailable",
            Self::Unknown => "error",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized error returned by media provider adapters.
#[derive(Debug, Clone)]
pub struct ProviderError {
    pub provider: String,
    pub kind: ErrorKind,
    pub http_status: u16,
    pub retry_after: Duration,
    pub message: String,
    pub detail: Option<String>,
}

impl ProviderError {
    pub fn new(provider: impl Into<String>, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            kind,
            http_status: 0,
            retry_after: Duration::ZERO,
            message: message.into(),
            detail: None,
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new("", ErrorKind::Unavailable, message)
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.message.is_empty() {
            return f.write_str(&self.message);
        }
        if let Some(detail) = &self.detail {
            return write!(f, "{}: {detail}", self.provider);
        }
        write!(f, "{}: {}", self.provider, self.kind)
    }
}

impl std::error::Error for ProviderError {}

/// Extracts a normalized [`ErrorKind`] and safe user-facing message from an
/// error.
pub fn classify_error(err: &(dyn std::error::Error + 'static)) -> (ErrorKind, String) {
    if let Some(pe) = err.downcast_ref::<ProviderError>() {
        let msg = pe.to_string();
        let msg = msg.trim();
        let msg = if msg.is_empty() {
            "Music generation failed.".to_owned()
        } else {
            msg.to_owned()
        };
        return (pe.kind, msg);
    }
    let msg = err.to_string();
    let msg = msg.trim();
    let msg = if msg.is_empty() {
        "Music generation failed.".to_owned()
    } else {
        msg.to_owned()
    };
    (ErrorKind::Unknown, msg)
}
