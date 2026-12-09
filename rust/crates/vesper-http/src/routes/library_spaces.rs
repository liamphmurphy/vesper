//! Library, library files, learning, spaces/space context, prompt templates, and credentials routes.
use crate::AppState;
use axum::Router;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
