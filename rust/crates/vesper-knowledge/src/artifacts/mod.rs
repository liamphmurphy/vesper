//! Port of `server/internal/artifacts`.
//!
//! The domain service for PRDs, specs, ADRs, reports, designs and mockups:
//! versioned markdown in Postgres, binary files in object storage, outlines
//! extracted from headings, agent read tracking, page-property indexing, and
//! the mockup SVG normalizer and profile validator.
//!
//! Notes on the port:
//! - Go's `*store.Queries` (pool or transaction) becomes `&mut PgConnection`
//!   for the functions that run inside the caller's transaction.
//! - The Go package imports `agents` only from its tests
//!   (`agents.EnsureAssistant`); no production code needs it, so no stand-in
//!   trait is required. The tests insert an agent row directly.
//! - `encoding/xml` is replaced by the small in-crate [`xmltok`] decoder.
//! - The seed (`seed.Run` with `Artifacts: svc`) is not ported, so tests that
//!   relied on the demo seed start from an empty workspace.

pub mod mockup;
pub mod mockup_normalize;
pub mod mockup_profile;
pub mod outline;
pub mod page_changes;
pub mod properties;
pub mod review_pins;
pub mod review_snapshot;
pub mod service;
pub mod wordcount;
pub(crate) mod xmltok;

#[cfg(test)]
pub(crate) mod test_support;

/// Bounds text bodies kept in Postgres (Go `MaxMarkdownBytes`).
pub const MAX_MARKDOWN_BYTES: usize = 2 << 20;

/// Go's `%q` for the strings error messages embed.
pub(crate) fn go_quote(s: &str) -> String {
    format!("{s:?}")
}

pub use mockup::{
    MOCKUP_CONTENT_TYPE, REVIEW_APPROVED, REVIEW_CHANGES_REQUESTED, REVIEW_PENDING, is_svg,
    svg_text, valid_svg,
};
pub use mockup_normalize::normalize_mockup_svg;
pub use mockup_profile::validate_mockup_profile;
pub use outline::{Section, outline, plain_text, section_text, slug, summary};
pub use page_changes::{PageChange, apply_page_change, page_changes};
pub use properties::{
    Properties, decode_properties, derived_note_path, derived_note_path_in_folder,
    index_properties, normalize_properties, note_segment, rename_note_title_tx, reserved_property,
    string_list, tags, valid_page_title,
};
pub use review_pins::{
    MAX_REVIEW_PIN_TEXT, MAX_REVIEW_PINS, ReviewPin, clean_review_pins, gather_review_note,
};
pub use review_snapshot::{
    MAX_REVIEW_SNAPSHOT_BYTES, PutSnapshot, ReviewSnapshot, decode_review_snapshot, source_sha256,
};
pub use service::{
    Actor, BlobCleanup, Content, File, MAX_FILE_BYTES, MetaPatch, NewArtifact, NewVersion,
    NoteMetadata, PUBLISHED, REJECTED, Resolved, SUGGESTED, Service, TYPES, ThenFn, add_version_tx,
    display_id, is_markdown, markdown, mockup, note_audience, publish, record_read,
    valid_note_path,
};
pub use wordcount::count_words;
