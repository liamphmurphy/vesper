//! Narrow stand-in traits for services `sheets` calls that this crate can't
//! depend on or that aren't ported yet. Without an implementation the feature
//! that needs one is off and says so; nothing is faked.

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_core::error::AppError;

/// The fields of `httpclient.Execution` that data feeds read.
#[derive(Debug, Clone, Default)]
pub struct HttpExecution {
    pub error: String,
    pub status_code: i32,
    pub response_body: String,
}

/// Stand-in for `server/internal/httpclient.Service.RunSavedRequest` with
/// default `RunOptions`: the HTTP Client's saved-request runner (variable and
/// secret resolution, SSRF-safe transport) isn't ported to Rust yet.
/// `Service::run_http_feed` is unavailable without one.
pub trait SavedRequestRunner: Send + Sync {
    fn run_saved_request<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        request_id: Uuid,
    ) -> BoxFuture<'a, Result<HttpExecution, AppError>>;
}

/// Stand-in for the Go `Service.LocalCategorizer` callback
/// (`func(ctx, descriptions, categories) (map[string]string, error)`): classifies
/// transaction descriptions into one of `categories` with a local model. Maps
/// description to category. Without one, local auto-categorization is skipped.
pub trait LocalCategorizer: Send + Sync {
    fn categorize<'a>(
        &'a self,
        descriptions: &'a [String],
        categories: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, String>, AppError>>;
}
