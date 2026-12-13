//! What the runner needs of the designs domain to draw and inspect design frames.
//!
//! No runner file calls a [`DesignRenderer`] (its users are in the API's tool handlers), so
//! `Runner` doesn't carry one yet: the trait is here for whoever ports those callers, with
//! [`DesignRendered`] standing in for the rendered frame until the designs domain is ported.

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use uuid::Uuid;
use vesper_core::error::AppError;

/// A drawn frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignRendered {
    pub png: Vec<u8>,
    pub w: i64,
    pub h: i64,
}

/// Draws and inspects design frames.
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
