//! Deep Reader annotations and reading progress, the offline article/transcript readers, and FSRS-5
//! flashcards.
//!
//! - [`fsrs`] is the scheduler.
//! - [`service`] is the service, with its DB tests in-file.
//!
//! Port: the transcript source (caption fetching lives in
//! `vesper-comms::transcript`, which implements nothing here yet) is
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
