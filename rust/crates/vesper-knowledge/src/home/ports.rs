//! Provider traits for the packages Home calls into that
//! `vesper-knowledge` can't depend on. Each has exactly the operations the
//! Home service uses. No production code installs any of them yet (only the
//! tests do), so the Home feed's calendar, mail and Custom Apps parts are
//! empty at runtime.

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

/// A calendar event (only the fields Home reads).
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEvent {
    pub id: Uuid,
    pub title: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub all_day: bool,
    pub location: String,
    pub calendar_name: String,
    pub calendar_color: String,
}

/// A reminder (only the fields Home reads).
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarReminder {
    pub id: Uuid,
    pub title: String,
    pub due_at: Option<DateTime<Utc>>,
    pub list_name: String,
    pub priority: i32,
}

/// A pending calendar proposal; `payload` is the raw
/// JSON the persona submitted (possibly empty).
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarProposal {
    pub id: Uuid,
    pub payload: Vec<u8>,
    pub reason: String,
}

/// The Focus state: `mode` is the Focus name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarFocusState {
    pub active: bool,
    pub mode: String,
}

/// Provider for the calendar service (events, reminders, proposals and
/// the Focus state).
pub trait CalendarProvider: Send + Sync {
    /// Lists events between `start` and `end`, up to `limit`.
    fn list_events<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarEvent>, AppError>>;

    /// The open (not completed) reminders.
    fn list_open_reminders<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarReminder>, AppError>>;

    /// Lists proposals with the given status, up to `limit`.
    fn list_proposals<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        status: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarProposal>, AppError>>;

    /// The user's current Focus state.
    fn get_focus_state<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<CalendarFocusState, AppError>>;
}

/// A due Mail Butler follow-up (only the fields Home reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFollowup {
    pub id: Uuid,
    pub subject: String,
}

/// Provider for the mail service's follow-up radar.
pub trait MailProvider: Send + Sync {
    /// Lists due follow-ups, up to `limit`.
    fn list_due_followups<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MailFollowup>, AppError>>;
}

/// One row inside a Custom App's native Home card.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HomeFeedItem {
    pub label: String,
    pub detail: String,
    pub done: Option<bool>,
    pub tone: String,
    pub href: String,
}

/// A native button on a Custom App's Home card.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HomeFeedAction {
    pub label: String,
    pub href: String,
    pub kind: String,
}

/// A live-evaluated Custom App Home card.
#[derive(Debug, Clone, PartialEq)]
pub struct HomeFeedCard {
    pub id: String,
    pub app_id: Uuid,
    pub slug: String,
    pub app_name: String,
    pub category: String,
    pub kind: String,
    pub title: String,
    pub subtitle: String,
    pub metric_value: String,
    pub metric_delta: String,
    pub items: Vec<HomeFeedItem>,
    pub sparkline: Vec<f64>,
    pub accent: String,
    pub href: String,
    pub actions: Vec<HomeFeedAction>,
    pub priority: i32,
    pub updated_at: DateTime<Utc>,
}

/// The part of a Custom App's `manifest.home_feed` Home reads.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HomeFeedSpec {
    pub category: String,
    pub accent: String,
}

/// An enabled Custom App; `home_feed` is
/// `Manifest.HomeFeed`, `None` when the manifest has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeFeedApp {
    pub slug: String,
    pub name: String,
    pub home_feed: Option<HomeFeedSpec>,
}

/// What `EvaluateHomeFeed` returns: the native cards and the enabled apps.
pub type HomeFeed = (Vec<HomeFeedCard>, Vec<HomeFeedApp>);

/// Provider for the Custom Apps service's home feed.
pub trait CustomAppsProvider: Send + Sync {
    /// Evaluates the home feed: every enabled app's native cards
    /// and the enabled apps themselves.
    fn evaluate_home_feed<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<HomeFeed, AppError>>;
}
