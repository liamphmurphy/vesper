//! Port of `server/internal/designs`: the Designs app (docs/design/ADR-designs.md):
//! designs the person builds with a persona. A design is a canvas of kind
//! "design" in its own chat in the person's Designs space, like a Slides deck.
//! Its images are `design_assets` rows over content-addressed blobs (swept with
//! the decks'), its switches are `design_settings`, and a persona's patches are
//! held as `design_proposals` until the person accepts or rejects each op.
//!
//! Go file → Rust file: `designs.go` → `service.rs`, `drafts.go` →
//! `drafts.rs`, `render.go` → `render.rs`, `worker.go` → `worker.rs`, the sqlc
//! queries they use → `queries.rs`.
//!
//! Stand-ins: `runs.Service.StartChat` is [`crate::docs::ports::ChatStarter`]
//! and `runs.Service.DeleteChat` is [`ports::ChatDeleter`]. Without a starter,
//! creating a design is refused; without a deleter, the cleanup of a failed
//! copy is skipped. Go's `Create` takes an unused theme argument, dropped here.
//! `runs.ChatContextRef` is written as JSON (`{"kind":"canvas","id":…}`)
//! directly in the review feedback message.

pub mod drafts;
pub mod ports;
mod queries;
pub mod render;
pub mod service;
pub mod worker;

pub use drafts::{why_of, working};
pub use ports::ChatDeleter;
pub use service::{
    ACCEPTED, APP_NAME, Decision, MAX_ASSET_EDGE, Patch, Proposed, REJECTED, Resolved,
    SPACE_INSTRUCTIONS, STALE, STATUS_APPLIED, STATUS_DRAFT, STATUS_PENDING, STATUS_RESOLVED,
    Service, Settings, UNTITLED_TITLE, check_decisions, clean_title, feedback_text, read_asset,
};
pub use worker::{
    ImportRequest, Imported, LaidPage, RejectedError, RenderRequest, Rendered, WORKER_TIMEOUT,
    Worker, WorkerError,
};

#[cfg(test)]
mod tests;
