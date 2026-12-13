//! Native Home Screen backend, which consolidates deterministic daily briefings, Waiting-for-you
//! summaries, Today's calendar and reminders, active coding runs, Custom App declarative
//! native cards, and ephemeral Persona MCP cards filtered by activity-adaptive
//! lenses.
//!
//! - [`service`] is the Home service; its tests are in `tests.rs`.
//! - `list_inbox.sql` is the inbox query, plus new-page suggestions.
//! - [`ports`] holds the stand-in provider traits for the packages
//!   `vesper-knowledge` can't depend on (`calendar`, `mail` in `vesper-comms`,
//!   `customapps` in `vesper-customapps`). They're `Option<Arc<dyn _>>` on the
//!   service; with none set, that part of Home is empty.
//!
//! The service holds a `PgPool` (the three store queries it uses are inlined
//! with the columns Home reads), and a `Service` always has a pool, so there
//! is no "not configured" case. `now` is a zoned `DateTime<FixedOffset>`.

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
