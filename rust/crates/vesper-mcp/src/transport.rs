//! MCP Streamable HTTP (`/mcp`) and REST Agent API (`/api/v1/agent/*`) transport.
//! Populated by Phase 3a Track 1 helper.

use axum::Router;

use crate::Deps;

pub fn router(_deps: Deps) -> Router {
    Router::new()
}
