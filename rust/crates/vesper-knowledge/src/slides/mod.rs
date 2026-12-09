//! Port of `server/internal/slides`: the Slides app (ADR: Slides deck model and
//! export): decks the person builds and presents with a persona. A deck is a
//! canvas of kind "deck" in its own chat in the person's Slides space, like a
//! Docs document; its images are `deck_assets` rows over content-addressed
//! blobs.
//!
//! `slides.go` → `service.rs`. `runs.Service.StartChat` goes through the
//! [`ChatStarter`](crate::docs::ports::ChatStarter) stand-in; without one,
//! starting a deck is refused.
//!
//! Differences from Go: `ReadAsset` reads the PNG/JPEG header by hand
//! (Go's `image.DecodeConfig`), and [`sweep_blobs`] takes a `stop` flag where
//! Go takes a cancellable context (Rust cancels by dropping the future).

pub mod service;

pub use service::{
    APP_NAME, Asset, BLOB_SWEEP_DELAY, BlobDeleter, MAX_ASSET_BYTES, MAX_ASSET_EDGE, MyCanvas,
    NewAsset, SPACE_INSTRUCTIONS, Service, SweepOutcome, UNTITLED_TITLE, clean_title,
    get_my_canvas, read_asset, sweep_blobs,
};

#[cfg(test)]
mod tests;
