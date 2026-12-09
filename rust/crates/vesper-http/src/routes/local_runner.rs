//! WebSocket local-runner handshake (`GET /api/v1/chats/{id}/local-runner`).
use crate::AppState;
use axum::Router;

pub fn router() -> Router<AppState> {
    Router::new()
}
