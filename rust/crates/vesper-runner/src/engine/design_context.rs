//! Port of `server/internal/runner/design_context.go`: what the runner needs
//! of the designs domain to draw and inspect design frames.
//!
//! Go keeps a [`DesignRenderer`] on `Runner.Designs`, but no Go runner file
//! calls it (its users are in the API's tool handlers), so the Rust
//! `Runner` doesn't carry one yet: the trait is here for whoever ports
//! those callers, with Go's `designs.Rendered` as [`DesignRendered`] until
//! the designs domain is ported.

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use uuid::Uuid;
use vesper_core::error::AppError;

/// A drawn frame (Go `designs.Rendered`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignRendered {
    pub png: Vec<u8>,
    pub w: i64,
    pub h: i64,
}

/// Draws and inspects design frames (Go `DesignRenderer`, implemented by
/// `designs.Service`).
pub trait DesignRenderer: Send + Sync {
    fn render<'a>(
        &'a self,
        canvas_id: Uuid,
        body: &'a str,
        node: &'a str,
        page: &'a str,
        scale: f64,
    ) -> BoxFuture<'a, Result<DesignRendered, AppError>>;
    fn inspect<'a>(
        &'a self,
        body: &'a str,
        node: &'a str,
        target: &'a str,
    ) -> BoxFuture<'a, Result<Map<String, Value>, AppError>>;
}
