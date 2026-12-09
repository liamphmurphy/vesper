//! VM deps, repositories, PR gates, test environments, codegraph explorer, and push requests routes.
use crate::AppState;
use axum::Router;

pub const OPENAPI_ROUTES: &[(&str, &str)] = &[];

pub fn router() -> Router<AppState> {
    Router::new()
}
