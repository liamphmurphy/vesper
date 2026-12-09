//! Port of `server/internal/retention`: Deep Reader annotations and reading
//! progress, the offline article/transcript readers, and FSRS-5 flashcards.
//!
//! - [`fsrs`] is `fsrs.go` (the scheduler; its tests are `fsrs_test.go`).
//! - [`service`] is `service.go`, with its DB tests in-file.
//!
//! Stand-in: Go's `*transcript.YouTube` (caption fetching, `vesper-comms`) is
//! the [`service::TranscriptSource`] trait, held as an `Option<Arc<dyn _>>`. With
//! none set, `read_transcript` returns a clear conflict error. The pure
//! video-id and timestamp helpers are `vesper_core::youtube::video_id` and
//! [`service::timestamp`]. Page text comes from `crate::linkpreview`.

pub mod fsrs;
pub mod service;

pub use fsrs::{
    CardState, IntervalPreviews, Rating, ScheduleResult, format_interval, preview_intervals,
    retrievability, schedule,
};
pub use service::Service;

#[cfg(test)]
mod tests;
