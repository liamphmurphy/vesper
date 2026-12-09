//! Personas, avatars, dock, workflows, scheduled tasks, capability profiles, and heartbeat routes.
use crate::AppState;
use axum::Router;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
