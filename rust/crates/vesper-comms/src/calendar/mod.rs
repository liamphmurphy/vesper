//! Port of `server/internal/calendar`.
//!
//! Calendar sources (EventKit and CalDAV), events, reminders, approval-gated
//! proposals, Focus state, saved places, free-slot discovery, CalDAV sync,
//! EventKit batch ingestion, and the two-way Apple writeback outbox.
//!
//! Differences from the Go package:
//! - `Service` takes a [`vesper_db::secrets::Service`] (whose `SecretBox` seals
//!   CalDAV passwords) instead of a bare `secrets.Box`.
//! - [`validate_caldav_url`] is async (its DNS check uses tokio).
//! - Rows are returned as `vesper_db::models` structs (`Reminder`,
//!   `CalendarProposal`, `FocusState`, `SavedPlace`); only [`Event`] (typed
//!   attendees) and [`Source`] (`has_password`) are projections. JSON wire
//!   shaping for the HTTP layer belongs to that layer.
//! - `Service` implements the `recordings` stand-in
//!   [`ReminderSyncer`](crate::recordings::ReminderSyncer), which the Go
//!   `recordings` package used directly.

pub mod caldav;
pub mod events;
pub mod places;
pub mod proposals;
pub mod service;
pub mod sync;
pub mod writeback;

pub use caldav::{
    Attendee, CalDavClient, CalDavError, ParsedCalendar, ParsedEvent, ParsedTodo, format_vevent,
    parse_icalendar, validate_caldav_url,
};
pub use events::{end_of_local_day, parse_date_or_time, parse_timezone, start_of_local_day};
pub use places::UpsertSavedPlaceInput;
pub use proposals::{BatchApproveProposalsResult, BatchProposalError};
pub use service::{
    ApproveProposalResult, CreateEventInput, CreateProposalInput, CreateReminderInput,
    DailyBriefingResult, Event, EventFilter, EventKitEventInput, EventKitReminderInput,
    EventKitSyncInput, EventKitSyncResult, FreeSlot, FreeSlotsInput, ReminderFilter, Service,
    SetFocusStateInput, Source, SyncResult, UpdateEventInput, UpdateReminderInput,
    UpsertSourceInput,
};
pub use writeback::{Writeback, WritebackAck, WritebackAckInput, WritebackAckResult};

#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod testenv;
#[cfg(test)]
mod writeback_tests;
