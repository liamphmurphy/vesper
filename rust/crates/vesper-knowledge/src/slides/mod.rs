//! Slides app (ADR: Slides deck model and export): decks the person builds and presents with a
//! persona. A deck is a canvas of kind "deck" in its own chat in the person's Slides space, like a
//! Docs document; its images are `deck_assets` rows over content-addressed
//! blobs.
//!
//! `service.rs` is the service. Starting a chat goes through the
//! [`ChatStarter`](crate::docs::ports::ChatStarter) stand-in; without one,
//! starting a deck is refused.
//!
//! `ReadAsset` reads the PNG/JPEG header by hand, and [`sweep_blobs`] takes a
//! `stop` flag (cancelling otherwise means dropping the future).

pub mod service;

pub use service::{
    APP_NAME, Asset, BLOB_SWEEP_DELAY, BlobDeleter, MAX_ASSET_BYTES, MAX_ASSET_EDGE, MyCanvas,
    NewAsset, SPACE_INSTRUCTIONS, Service, SweepOutcome, UNTITLED_TITLE, clean_title,
    get_my_canvas, read_asset, sweep_blobs,
};

#[cfg(test)]
mod tests;
