//! Chats, attachments, followups, participants, search, runs, costs, and usage routes.
use crate::AppState;
use axum::Router;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
