//! Port of `server/internal/transcript`.
//!
//! Fetches the captions of a YouTube video so a chat can follow along with what
//! the person is watching.

pub mod cache;
pub mod youtube;

pub use cache::{MAX_PREFETCH, shared};
pub use vesper_core::youtube::{video_id, video_ids};
pub use youtube::{DEFAULT_MAX_CHARS, Line, RenderOutput, Transcript, YouTube, render, timestamp};
