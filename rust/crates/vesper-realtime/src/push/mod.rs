//! Direct Apple Push Notification service (APNs) delivery to paired companion
//! devices using a workspace's .p8 Auth Key, no relay server (port of
//! `server/internal/push/{notifier.go,apns.go,service.go,dispatcher.go,live_activity.go}`).

mod apns;
mod dispatcher;
mod live_activity;
mod service;

use std::future::Future;
use std::pin::Pin;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use apns::{ApnsClient, PRODUCTION_BASE_URL, SANDBOX_BASE_URL, parse_p8_private_key};
pub use dispatcher::{
    DISPATCHER_DEBOUNCE, Dispatcher, InboxAlertRow, PendingPushRequestRow, collect_alerts,
    is_needs_you_kind, should_trigger_push_sync,
};
pub use live_activity::{CompanionLiveActivityToken, format_run_status_label, run_needs_attention};
pub use service::{ConfigInput, ConfigView, DeliveryResult, DynNotifier, Service};

/// The iOS companion app's bundle identifier (the APNs `apns-topic`).
pub const DEFAULT_BUNDLE_ID: &str = "com.liamphmurphy.vesper.companion";

pub const ENV_PRODUCTION: &str = "production";
pub const ENV_SANDBOX: &str = "sandbox";

// iOS UNNotificationCategory identifiers mirrored in VesperCore's CompanionPushLogic.
pub const CATEGORY_APPROVAL: &str = "VESPER_APPROVAL";
pub const CATEGORY_PUSH_REQUEST: &str = "VESPER_PUSH_REQUEST";
pub const CATEGORY_QUESTION: &str = "VESPER_QUESTION";
pub const CATEGORY_INFO: &str = "VESPER_INFO";

// ActivityKit Live Activity APNs event names and the Swift ActivityAttributes type.
pub const LIVE_ACTIVITY_EVENT_START: &str = "start";
pub const LIVE_ACTIVITY_EVENT_UPDATE: &str = "update";
pub const LIVE_ACTIVITY_EVENT_END: &str = "end";
pub const LIVE_ACTIVITY_ATTRIBUTES_TYPE: &str = "AgentRunActivityAttributes";

#[derive(Debug, thiserror::Error)]
pub enum PushError {
    /// The provider reports the device token is no longer valid (APNs 410 Gone,
    /// or 400 BadDeviceToken/Unregistered). Carries APNs' reason.
    #[error("push: device token unregistered ({0})")]
    Unregistered(String),
    /// The workspace has no APNs .p8 configuration saved.
    #[error("push: APNs is not configured")]
    NotConfigured,
    /// APNs delivery is explicitly disabled for the workspace.
    #[error("push: APNs is disabled")]
    Disabled,
    #[error("push: device token must be 32-1024 hex characters")]
    TokenLength,
    #[error("push: device token must be valid hex")]
    TokenHex,
    #[error("push: environment must be \"production\" or \"sandbox\"")]
    Environment,
    #[error("push: {0}")]
    Key(String),
    #[error("push: invalid live activity event {0:?}")]
    LiveActivityEvent(String),
    #[error("push: live activity start push requires attributes")]
    LiveActivityAttributes,
    #[error("push: marshal APNs payload: {0}")]
    Marshal(#[from] serde_json::Error),
    #[error("push: build APNs client: {0}")]
    Client(reqwest::Error),
    #[error("push: APNs request failed: {0}")]
    Request(reqwest::Error),
    #[error("push: APNs HTTP {status}: {reason}")]
    Http { status: u16, reason: String },
    #[error("push: not found")]
    NotFound,
    #[error("push: invalid {field}: {message}")]
    Invalid { field: String, message: String },
    #[error("push: {0}")]
    Conflict(String),
    #[error("push: {0}")]
    Secret(String),
    #[error("push: database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("{0}")]
    DeliveryFailed(String),
}

impl PushError {
    /// Go: `errors.Is(err, ErrUnregistered)`.
    pub fn is_unregistered(&self) -> bool {
        matches!(self, Self::Unregistered(_))
    }

    /// Go: `errors.Is(err, ErrNotConfigured)`.
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::NotConfigured)
    }

    /// Go: `errors.Is(err, ErrDisabled)`.
    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled)
    }

    pub(crate) fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.into(),
            message: message.into(),
        }
    }
}

/// Boxed future alias for dyn-compatible notifier implementations.
pub type BoxPushFuture<'a> = Pin<Box<dyn Future<Output = Result<(), PushError>> + Send + 'a>>;

/// Structured metadata iOS needs to run inline Approve / Decline / Reply
/// actions or deep-link straight to the relevant screen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionTarget {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub item_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ticket_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_handle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub push_request_id: String,
}

/// One user-facing push notification ready for delivery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Alert {
    pub id: String,
    pub title: String,
    pub body: String,
    /// Sent as `aps.badge` when >= 0 (so 0 clears the badge); negative omits it.
    pub badge: i64,
    pub category: String,
    pub thread_id: String,
    pub collapse_id: String,
    pub target: ActionTarget,
    pub created_at: Option<DateTime<Utc>>,
}

/// One paired device's push registration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceTarget {
    pub device_id: Uuid,
    pub device_name: String,
    pub token: String,
    pub environment: String,
}

/// The pluggable push transport (APNs in production, fakes in tests).
pub trait Notifier: Send + Sync {
    fn send(
        &self,
        target: &DeviceTarget,
        alert: &Alert,
    ) -> impl Future<Output = Result<(), PushError>> + Send;
}

/// Immutable per-run payload ActivityKit decodes into
/// `AgentRunActivityAttributes` when a Live Activity starts via APNs.
/// Timestamps are Unix epoch seconds so Swift's default JSONDecoder never
/// mismatches Apple's 2001 reference date.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveActivityAttributes {
    pub run_id: String,
    pub title: String,
    pub harness: String,
    pub agent_name: String,
    pub purpose: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ticket_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub chat_id: String,
    #[serde(rename = "started_at")]
    pub started_at_epoch: i64,
}

/// Mutable Live Activity state, decoded into
/// `AgentRunActivityAttributes.ContentState` for start, update and end pushes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveActivityContentState {
    pub state: String,
    pub status_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_step: String,
    pub tool_calls: i64,
    pub steps_done: i64,
    pub steps_total: i64,
    pub needs_attention: bool,
    #[serde(rename = "updated_at")]
    pub updated_at_epoch: i64,
}

/// One ActivityKit start, update or end APNs delivery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveActivityPush {
    pub event: String,
    /// Defaults to the client's clock.
    pub timestamp: Option<DateTime<Utc>>,
    pub dismissal_date: Option<DateTime<Utc>>,
    pub attributes: Option<LiveActivityAttributes>,
    pub content_state: LiveActivityContentState,
    pub alert_title: String,
    pub alert_body: String,
    /// 10 (immediate) or 5 (power-saving); anything but 5 sends 10.
    pub priority: i64,
}

/// Implemented by notifiers that support APNs `liveactivity` pushes.
pub trait LiveActivityNotifier: Send + Sync {
    fn send_live_activity(
        &self,
        target: &DeviceTarget,
        push: &LiveActivityPush,
    ) -> impl Future<Output = Result<(), PushError>> + Send;
}

/// Normalizes and validates a hex APNs device or ActivityKit push token.
/// Device tokens are 64 hex chars; ActivityKit tokens can be 320-512 or more.
pub fn validate_device_token(raw: &str) -> Result<String, PushError> {
    let cleaned: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '<' | '>' | '-'))
        .collect();
    if cleaned.len() < 32 || cleaned.len() > 1024 || !cleaned.len().is_multiple_of(2) {
        return Err(PushError::TokenLength);
    }
    if !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(PushError::TokenHex);
    }
    Ok(cleaned)
}

/// Normalizes an APNs environment; empty means production.
pub fn validate_environment(raw: &str) -> Result<&'static str, PushError> {
    match raw.trim().to_lowercase().as_str() {
        "" | ENV_PRODUCTION => Ok(ENV_PRODUCTION),
        ENV_SANDBOX => Ok(ENV_SANDBOX),
        _ => Err(PushError::Environment),
    }
}

/// Trims whitespace and clips to `max_chars` Unicode scalar values, appending
/// `…` when truncated (Go: `clipText`).
pub(crate) fn clip_text(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let mut out = String::new();
    for _ in 0..max_chars.saturating_sub(1) {
        let Some(c) = chars.next() else {
            return out;
        };
        out.push(c);
    }
    match (chars.next(), chars.next()) {
        (None, _) => out,
        (Some(last), None) => {
            out.push(last);
            out
        }
        (Some(_), Some(_)) => {
            out.push('…');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_device_token_normalizes() {
        let raw = "<AABBCCDD 11223344 aabbccdd 11223344 aabbccdd 11223344 aabbccdd 11223344>";
        assert_eq!(
            validate_device_token(raw).unwrap(),
            "aabbccdd11223344aabbccdd11223344aabbccdd11223344aabbccdd11223344"
        );
        assert!(matches!(
            validate_device_token("not-hex"),
            Err(PushError::TokenLength)
        ));
        assert!(matches!(
            validate_device_token("abcd"),
            Err(PushError::TokenLength)
        ));
        assert!(matches!(
            validate_device_token(&"zz".repeat(20)),
            Err(PushError::TokenHex)
        ));
        assert!(validate_device_token(&"ab".repeat(512)).is_ok());
        assert!(validate_device_token(&"ab".repeat(513)).is_err());
        assert_eq!(
            PushError::TokenLength.to_string(),
            "push: device token must be 32-1024 hex characters"
        );
    }

    #[test]
    fn validate_environment_defaults_to_production() {
        assert_eq!(validate_environment("").unwrap(), "production");
        assert_eq!(validate_environment(" Sandbox ").unwrap(), "sandbox");
        assert_eq!(
            validate_environment("dev").unwrap_err().to_string(),
            r#"push: environment must be "production" or "sandbox""#
        );
    }

    #[test]
    fn error_messages_match_go() {
        assert_eq!(
            PushError::Unregistered("BadDeviceToken".into()).to_string(),
            "push: device token unregistered (BadDeviceToken)"
        );
        assert_eq!(
            PushError::LiveActivityEvent("x".into()).to_string(),
            r#"push: invalid live activity event "x""#
        );
        assert_eq!(
            PushError::Http {
                status: 403,
                reason: "InvalidProviderToken".into()
            }
            .to_string(),
            "push: APNs HTTP 403: InvalidProviderToken"
        );
    }
}
