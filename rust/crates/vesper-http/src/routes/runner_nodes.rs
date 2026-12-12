//! Compute runner node enrollment, outbound WebSocket link (`/api/v1/runner-nodes/{ws,connect}`),
//! owner mesh management REST routes, and reverse-tunnel proxy endpoints.

use axum::Router;

use crate::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
}
