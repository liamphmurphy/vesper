//! Companion pairing/devices/APNs, CLI auth, profile, sign-ins, onboarding, and bootstrap routes.
use crate::AppState;
use axum::Router;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

/// In-memory CLI/TUI browser-link login state (Go's `cliAuthStore`).
#[derive(Default)]
pub struct CliAuthStore {
    // @port:cli_auth_fields
}

pub fn router() -> Router<AppState> {
    Router::new()
}
