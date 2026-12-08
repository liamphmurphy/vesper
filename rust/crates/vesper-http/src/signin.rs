//! Sign-in links and the sign-in page (Go's `httpapi/signin.go`).

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use crate::AppState;
use crate::error::{ApiError, see_other};
use crate::session::{SessionError, redeem_sign_in_code, session_cookie};

/// Where a sign-in link points: GET with `?code=`.
pub const SIGN_IN_PATH: &str = "/api/v1/sign-in";
/// The web page that explains how to sign in, and why a link failed.
pub const SIGN_IN_PAGE: &str = "/sign-in";

pub(crate) const SIGN_IN_MESSAGE: &str = "Sign in with the link from `make signin`.";

/// The same page the Go server embeds, so both serve identical bytes.
static SIGN_IN_PAGE_HTML: &[u8] =
    include_bytes!("../../../../server/internal/httpapi/signin_page.html");

/// Spends a sign-in link's code on a session cookie and sends the browser
/// into the app. A bad link lands on the sign-in page instead.
pub(crate) async fn sign_in(State(s): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    // Go's r.URL.Query().Get("code"): the first value, decoded.
    let code = uri
        .query()
        .and_then(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .find(|(k, _)| k == "code")
                .map(|(_, v)| v.into_owned())
        })
        .unwrap_or_default();
    let token = match redeem_sign_in_code(&s.pool, &code).await {
        Ok(token) => token,
        Err(SessionError::BadSignInCode) => return see_other("/sign-in?error=invalid"),
        Err(e) => return ApiError::internal("sign in", e).into_response(),
    };
    let Some(cookie) = session_cookie(&token, &headers) else {
        return ApiError::internal("sign in", "session cookie").into_response();
    };
    let mut resp = see_other("/");
    resp.headers_mut().insert(header::SET_COOKIE, cookie);
    resp
}

/// Serves the embedded sign-in page so headless and browser sign-in work
/// without a separate web bundle.
pub(crate) async fn sign_in_page() -> Response {
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        SIGN_IN_PAGE_HTML,
    )
        .into_response()
}
