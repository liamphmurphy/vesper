//! Stand-in provider traits for the Go packages Home calls into that
//! `vesper-knowledge` can't depend on. Each has exactly the operations
//! `server/internal/home/service.go` uses; the real services implement them in
//! Phase 3.

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

/// A calendar event (Go `calendar.Event`, only the fields Home reads).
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

/// A reminder (Go `calendar.Reminder`, only the fields Home reads).
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarReminder {
    pub id: Uuid,
    pub title: String,
    pub due_at: Option<DateTime<Utc>>,
    pub list_name: String,
    pub priority: i32,
}

/// A pending calendar proposal (Go `calendar.Proposal`); `payload` is the raw
/// JSON the persona submitted (possibly empty).
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarProposal {
    pub id: Uuid,
    pub payload: Vec<u8>,
    pub reason: String,
}

/// Go `calendar.FocusState`: `mode` is the Focus name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarFocusState {
    pub active: bool,
    pub mode: String,
}

/// Stand-in for Go's `*calendar.Service` (`server/internal/calendar`:
/// `ListEvents`, `ListReminders`, `ListProposals`, `GetFocusState`).
pub trait CalendarProvider: Send + Sync {
    /// Go `ListEvents(ctx, ws, user, EventFilter{Start, End, Limit})`.
    fn list_events<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarEvent>, AppError>>;

    /// Go `ListReminders(ctx, ws, user, ReminderFilter{Completed, Limit})`
    /// with `Completed = false`: the open reminders.
    fn list_open_reminders<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarReminder>, AppError>>;

    /// Go `ListProposals(ctx, ws, user, status, limit)`.
    fn list_proposals<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        status: &'a str,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<CalendarProposal>, AppError>>;

    /// Go `GetFocusState(ctx, ws, user)`.
    fn get_focus_state<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<CalendarFocusState, AppError>>;
}

/// A due Mail Butler follow-up (Go `mail.Followup`, only the fields Home reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFollowup {
    pub id: Uuid,
    pub subject: String,
}

/// Stand-in for Go's `*mail.Service` (`server/internal/mail/radar.go`).
pub trait MailProvider: Send + Sync {
    /// Go `ListDueFollowups(ctx, ws, user, limit)`.
    fn list_due_followups<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        limit: usize,
    ) -> BoxFuture<'a, Result<Vec<MailFollowup>, AppError>>;
}

/// One row inside a Custom App's native Home card (Go `customapps.HomeFeedItem`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HomeFeedItem {
    pub label: String,
    pub detail: String,
    pub done: Option<bool>,
    pub tone: String,
    pub href: String,
}

/// A native button on a Custom App's Home card (Go `customapps.HomeFeedAction`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HomeFeedAction {
    pub label: String,
    pub href: String,
    pub kind: String,
}

/// A live-evaluated Custom App Home card (Go `customapps.HomeFeedCard`).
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

/// The part of a Custom App's `manifest.home_feed` Home reads
/// (Go `customapps.HomeFeedSpec`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HomeFeedSpec {
    pub category: String,
    pub accent: String,
}

/// An enabled Custom App (Go `customapps.AppSummary`); `home_feed` is
/// `Manifest.HomeFeed`, `None` when the manifest has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeFeedApp {
    pub slug: String,
    pub name: String,
    pub home_feed: Option<HomeFeedSpec>,
}

/// What `EvaluateHomeFeed` returns: the native cards and the enabled apps.
pub type HomeFeed = (Vec<HomeFeedCard>, Vec<HomeFeedApp>);

/// Stand-in for Go's `*customapps.Service`
/// (`server/internal/customapps/home_feed.go`).
pub trait CustomAppsProvider: Send + Sync {
    /// Go `EvaluateHomeFeed(ctx, ws, user)`: every enabled app's native cards
    /// and the enabled apps themselves.
    fn evaluate_home_feed<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<HomeFeed, AppError>>;
}
