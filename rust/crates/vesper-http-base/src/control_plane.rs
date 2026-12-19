//! Minimal embedded control-plane page on `/`.

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::AppState;
use crate::error::{ApiError, see_other};
use crate::session::{session_token, valid_session};
use crate::signin::SIGN_IN_PAGE;

/// The root control-plane page served by `vesper serve`.
pub const CONTROL_PLANE_PAGE: &str = "/";

/// Embedded control-plane HTML (no external assets or JS build step).
static CONTROL_PLANE_HTML: &[u8] = include_bytes!("../assets/control_plane.html");

const CONTROL_PLANE_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/// Serves the minimal control-plane page for signed-in browsers (and
/// `VESPER_NO_SIGNIN=1`), or redirects unauthenticated visitors to `/sign-in`.
///
/// Keeping `/` outside `middleware::person_facing` ensures browsers get a
/// `303` redirect to `/sign-in` rather than a raw JSON `401` body.
pub(crate) async fn page(State(s): State<AppState>, headers: HeaderMap) -> Response {
    if !s.anonymous_api {
        match valid_session(&s.pool, &session_token(&headers)).await {
            Ok(true) => {}
            Ok(false) => {
                let mut resp = see_other(SIGN_IN_PAGE);
                resp.headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                resp.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
                return resp;
            }
            Err(e) => return ApiError::internal("browser session lookup", e).into_response(),
        }
    }

    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(CONTROL_PLANE_CSP),
            ),
        ],
        CONTROL_PLANE_HTML,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Method, Request};
    use sqlx::postgres::PgPoolOptions;
    use tower::ServiceExt as _;
    use vesper_realtime::hub::Hub;

    use super::*;

    fn test_app(anonymous_api: bool) -> (Router, tempfile::TempDir) {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .expect("lazy pool");
        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(vesper_core::blob::Store::with_dir(dir.path(), Vec::new()));
        let mut state = AppState::new(pool, Hub::new(), blobs, "0.1.0-test");
        state.anonymous_api = anonymous_api;
        (crate::assemble(state, Router::new(), Vec::new()), dir)
    }

    #[tokio::test]
    async fn unauthenticated_root_redirects_to_sign_in() {
        let (app, _dir) = test_app(false);
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp.headers()[header::LOCATION], SIGN_IN_PAGE);
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }

    #[tokio::test]
    async fn anonymous_root_serves_control_plane_with_no_store() {
        let (app, _dir) = test_app(true);
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(resp.headers()[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(resp.headers()[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(
            resp.headers()[header::CONTENT_SECURITY_POLICY],
            CONTROL_PLANE_CSP
        );
        let body = to_bytes(resp.into_body(), 128 * 1024).await.expect("body");
        assert_eq!(body.as_ref(), CONTROL_PLANE_HTML);
    }

    #[tokio::test]
    async fn unknown_path_still_returns_404_and_post_root_is_405() {
        let (app, _dir) = test_app(true);
        let nope = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/nope")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(nope.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            to_bytes(nope.into_body(), 4096).await.expect("body"),
            "404 page not found\n"
        );

        let post_root = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(post_root.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn html_has_no_external_urls() {
        let html = std::str::from_utf8(CONTROL_PLANE_HTML).expect("utf-8 html");
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("innerHTML"));
        assert!(!html.contains("localStorage"));
        assert!(!html.contains("sessionStorage"));
    }
}
