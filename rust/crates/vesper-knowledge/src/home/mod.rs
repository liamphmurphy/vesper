//! Port of `server/internal/home`: the native Home Screen backend, which
//! consolidates deterministic daily briefings, Waiting-for-you summaries,
//! Today's calendar and reminders, active coding runs, Custom App declarative
//! native cards, and ephemeral Persona MCP cards filtered by activity-adaptive
//! lenses.
//!
//! - [`service`] is `service.go`; its tests are `service_test.go` plus extras
//!   in `tests.rs`.
//! - `list_inbox.sql` is the sqlc `ListInbox` query, plus new-page suggestions.
//! - [`ports`] holds the stand-in provider traits for the Go packages
//!   `vesper-knowledge` can't depend on (`calendar`, `mail` in `vesper-comms`,
//!   `customapps` in `vesper-customapps`). They're `Option<Arc<dyn _>>` on the
//!   service; with none set, that part of Home is empty (as Go with a nil
//!   service field). Wired in Phase 3.
//!
//! Differences from Go: the service holds a `PgPool` instead of `*store.Queries`
//! (the three store queries it uses are inlined with the columns Home reads),
//! and Go's `s == nil || s.Pool == nil` "not configured" guards are gone since
//! a `Service` always has a pool. `now` is a `DateTime<FixedOffset>` standing in
//! for Go's zoned `time.Time`.

pub mod ports;
pub mod service;

pub use ports::{CalendarProvider, CustomAppsProvider, MailProvider};
pub use service::{
    ActiveRun, Card, CardAction, CardItem, Counts, EventSummary, FocusSummary, Greeting,
    HomeAppSummary, LENS_ALL, LENS_ENGINEERING, LENS_PERSONAL, PendingPush, PostCardInput,
    RecentChat, ReminderSummary, Service, Summary, WaitingItem, build_greeting,
    category_matches_lens, normalize_lens,
};

#[cfg(test)]
mod tests;
