//! The canvas: documents and SVG mockups that sit beside a chat.
//!
//! Layout: `service.rs` holds the service, `comments.rs` versions, comments and
//! anchors, `svg.rs` SVG canvases, and `queries.rs` the SQL they use.
//!
//! [`Service::lock`] returns a [`Locked`] (the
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
