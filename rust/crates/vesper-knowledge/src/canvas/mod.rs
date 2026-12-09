//! Port of `server/internal/canvas`: the documents and SVG mockups that sit
//! beside a chat.
//!
//! Go file → Rust file: `canvas.go` → `service.rs`, `comments.go` →
//! `comments.rs`, `svg.go` → `svg.rs`, and the sqlc queries they use →
//! `queries.rs`.
//!
//! Go's `Service.locked(ctx, chat, id, fn)` and `Locked` take a callback run
//! inside the transaction; here [`Service::lock`] returns a [`Locked`] (the
//! transaction, the canvas row and its current version) that the caller
//! finishes with [`Locked::commit`], which keeps async borrow rules simple.
//! Designs' proposals write beside a version the same way, with
//! [`write_version`].

pub mod comments;
mod queries;
pub mod service;
pub mod svg;

pub use comments::{
    AgentComment, Anchor, MAX_SELECTED_NODES, NewComment, Point, Selection, Viewport, context_doc,
    err_not_design, selection_doc, write_version,
};
pub use service::{
    Actor, KIND_DECK, KIND_DESIGN, KIND_SVG, KIND_TEXT, Locked, NewCanvas, Op, Service, apply,
    design_ops, max_body_for, normalize,
};
pub use svg::{VID_ATTR, stamp};

#[cfg(test)]
mod tests;
