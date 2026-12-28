//! The Phase 0 routes end to end against a migrated clone
//! (TEST_DATABASE_URL): sign-in, owner sign-in and the middleware's edge cases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, Pinger, router, session};
use vesper_realtime::companion::mint_device_token;
use vesper_realtime::hub::Hub;

const SIGN_IN_MESSAGE: &str = "Sign in with the link from `make signin`.";
/// A person-facing path no route serves: it passes the auth layers and then
/// gets the mux 404, so tests can tell "let through" from "refused".
const UNROUTED: &str = "/api/v1/no-such-route";
const OWNER_CREDS: &str = r#"{"login":"Liam","password":"correct horse"}"#;

struct Fixture {
    db: TestDb,
    state: AppState,
    _blobs: tempfile::TempDir,
}

impl Fixture {
    fn app(&self) -> Router {
        router(self.state.clone())
    }
    fn pool(&self) -> &PgPool {
        &self.db.pool
    }
}

async fn fixture(seed: bool) -> Option<Fixture> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            return None;
        }
        Err(e) => panic!("{e}"),
    };
    if seed {
        let opts = vesper_db::seed::Options {
            user_name: "Liam".into(),
            ..Default::default()
        };
        vesper_db::seed::run(&db.pool, &opts, vesper_core::auth::hash_password)
            .await
            .unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(blob::Store::with_dir(dir.path(), vec!["artifacts".into()]));
    blobs.ensure_buckets().await.unwrap();
    let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
    Some(Fixture {
        db,
        state,
        _blobs: dir,
    })
}

fn request(
    method: Method,
    path: &str,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(body.map_or_else(Body::empty, |s| Body::from(s.to_owned())))
        .unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn get(app: &Router, path: &str, cookie: Option<&str>) -> Response {
    let h: Vec<(&str, &str)> = cookie.map(|c| ("Cookie", c)).into_iter().collect();
    send(app, request(Method::GET, path, None, &h)).await
}

async fn post(
    app: &Router,
    path: &str,
    body: &str,
    cookie: Option<&str>,
    extra: &[(&str, &str)],
) -> Response {
    let mut h: Vec<(&str, &str)> = cookie.map(|c| ("Cookie", c)).into_iter().collect();
    h.extend_from_slice(extra);
    send(app, request(Method::POST, path, Some(body), &h)).await
}

async fn body_text(resp: Response) -> String {
    String::from_utf8(to_bytes(resp.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap()
}

async fn body_json(resp: Response) -> Value {
    serde_json::from_str(&body_text(resp).await).unwrap()
}

/// `name=value` of the response's session cookie, ready for a Cookie header.
fn session_cookie(resp: &Response) -> Option<String> {
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("vesper_session="))
        .map(|v| v.split(';').next().unwrap().to_owned())
}

/// Whether the sign-in check refused the request.
async fn wants_browser_session(resp: Response) -> bool {
    let status = resp.status();
    let text = body_text(resp).await;
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    status == StatusCode::UNAUTHORIZED
        && v["code"] == "unauthenticated"
        && v["message"] == SIGN_IN_MESSAGE
}

async fn sign_in(f: &Fixture) -> String {
    let code = session::new_sign_in_code(f.pool()).await.unwrap();
    let resp = get(&f.app(), &format!("/api/v1/sign-in?code={code}"), None).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(resp.headers()[header::LOCATION], "/");
    session_cookie(&resp).expect("sign-in link set no session cookie")
}

async fn status(app: &Router, cookie: Option<&str>) -> Value {
    let resp = get(app, "/api/v1/auth/status", cookie).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    body_json(resp).await
}

#[tokio::test]
async fn person_facing_api_requires_browser_session() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    for path in ["/api/v1/bootstrap", "/api/v1/secrets", "/events"] {
        assert!(
            wants_browser_session(get(&app, path, None).await).await,
            "{path}"
        );
    }
    let resp = get(
        &app,
        "/api/v1/bootstrap",
        Some("vesper_session=not-a-session"),
    )
    .await;
    assert!(wants_browser_session(resp).await);

    // Probes, agents and the OAuth callback stay open (unported routes 404).
    for path in [
        "/api/v1/health",
        "/api/v1/agent/tools/whoami",
        "/api/v1/connector-oauth/callback",
    ] {
        assert!(
            !wants_browser_session(get(&app, path, None).await).await,
            "{path}"
        );
    }
    // An exempt prefix mustn't open the rest of the API by path tricks.
    for path in [
        "/api/v1/agent/../bootstrap",
        "/api/v1/agent/%2e%2e/bootstrap",
        "/api/v1/health/../bootstrap",
    ] {
        assert_ne!(
            get(&app, path, None).await.status(),
            StatusCode::OK,
            "{path}"
        );
    }

    let cookie = sign_in(&f).await;
    // Signed in, a person-facing request reaches the router (an unrouted path
    // gets the mux 404).
    let resp = get(&app, UNROUTED, Some(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(body_text(resp).await, "404 page not found\n");
    f.db.close().await;
}

#[tokio::test]
async fn sign_in_link_sets_go_cookie_and_works_once() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let code = session::new_sign_in_code(f.pool()).await.unwrap();
    let link = format!("/api/v1/sign-in?code={code}");
    let resp = get(&app, &link, None).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(resp.headers()[header::LOCATION], "/");
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    let set_cookie = resp.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let session = set_cookie.split(';').next().unwrap().to_owned();
    assert!(set_cookie.contains("; Path=/; Expires="), "{set_cookie}");
    assert!(
        set_cookie.ends_with("; HttpOnly; SameSite=Strict"),
        "{set_cookie}"
    );
    assert_eq!(body_text(resp).await, "<a href=\"/\">See Other</a>.\n\n");

    // Following the post-sign-in redirect lands on the control-plane page.
    let root = get(&app, "/", Some(&session)).await;
    assert_eq!(root.status(), StatusCode::OK);
    assert_eq!(
        root.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert_eq!(root.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(root.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        body_text(root).await,
        include_str!("../../vesper-http-base/assets/control_plane.html")
    );

    for path in [
        link.as_str(),
        "/api/v1/sign-in?code=made-up",
        "/api/v1/sign-in",
    ] {
        let resp = get(&app, path, None).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(resp.headers()[header::LOCATION], "/sign-in?error=invalid");
        assert!(session_cookie(&resp).is_none(), "{path} set a cookie");
    }

    // Behind an HTTPS proxy the cookie is Secure.
    let code = session::new_sign_in_code(f.pool()).await.unwrap();
    let req = request(
        Method::GET,
        &format!("/api/v1/sign-in?code={code}"),
        None,
        &[("X-Forwarded-Proto", "https")],
    );
    let resp = send(&app, req).await;
    let set_cookie = resp.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set_cookie.ends_with("; HttpOnly; Secure; SameSite=Strict"));

    let resp = get(&app, "/sign-in", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    let page = body_text(resp).await;
    let go_page = include_str!("../../vesper-http-base/assets/signin_page.html");
    assert_eq!(page, go_page);
    assert!(page.contains("Sign in to Vesper") && page.contains(r#"name="login""#));
    let resp = get(&app, "/sign-in?error=invalid", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    f.db.close().await;
}

#[tokio::test]
async fn control_plane_root_redirects_unauthenticated_and_preserves_404() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();

    for cookie in [None, Some("vesper_session=invalid-token")] {
        let resp = get(&app, "/", cookie).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        assert_eq!(resp.headers()[header::LOCATION], "/sign-in");
        assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    }

    let cookie = sign_in(&f).await;
    let resp = get(&app, "/", Some(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        body_text(resp).await,
        include_str!("../../vesper-http-base/assets/control_plane.html")
    );

    let nope = get(&app, "/nope", Some(&cookie)).await;
    assert_eq!(nope.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(nope).await, "404 page not found\n");
    f.db.close().await;
}

#[tokio::test]
async fn person_facing_api_refuses_cross_origin_writes() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let put = |method: Method, site: &'static str| {
        let mut h = vec![("Cookie", cookie.as_str())];
        if !site.is_empty() {
            h.push(("Sec-Fetch-Site", site));
        }
        request(method, "/api/v1/runner/test-environments", Some("{}"), &h)
    };
    for site in ["same-site", "cross-site"] {
        let resp = send(&app, put(Method::PUT, site)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{site}");
        assert_eq!(
            body_text(resp).await,
            "{\"code\":\"forbidden\",\"message\":\"cross-origin writes are refused\"}\n"
        );
    }
    for site in ["same-origin", "none", ""] {
        let resp = send(&app, put(Method::PUT, site)).await;
        assert_ne!(resp.status(), StatusCode::FORBIDDEN, "{site:?}");
    }
    let resp = send(&app, put(Method::GET, "same-site")).await;
    assert_ne!(resp.status(), StatusCode::FORBIDDEN);
    f.db.close().await;
}

#[tokio::test]
async fn first_run_setup_claims_the_instance_once() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    assert_eq!(
        status(&app, None).await,
        json!({"claimed": false, "password_set": false, "signed_in": false})
    );
    let resp = post(&app, "/api/v1/auth/setup", OWNER_CREDS, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = session_cookie(&resp).expect("setup started no session");
    assert_eq!(
        body_text(resp).await,
        "{\"claimed\":true,\"password_set\":true,\"signed_in\":true,\"login\":\"liam\"}\n"
    );
    assert_eq!(
        get(&app, UNROUTED, Some(&cookie)).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        status(&app, Some(&cookie)).await,
        json!({"claimed": true, "password_set": true, "signed_in": true, "login": "liam"})
    );

    let mallory = r#"{"login":"mallory","password":"hunter2hunter2"}"#;
    let resp = post(&app, "/api/v1/auth/setup", mallory, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(resp).await["message"],
        "Vesper is already set up: sign in with your username and password"
    );
    let resp = post(&app, "/api/v1/auth/setup", mallory, Some(&cookie), &[]).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let resp = post(&app, "/api/v1/auth/login", OWNER_CREDS, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    f.db.close().await;
}

#[tokio::test]
async fn password_sign_in() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    assert_eq!(
        post(&app, "/api/v1/auth/setup", OWNER_CREDS, None, &[])
            .await
            .status(),
        StatusCode::OK
    );
    for body in [
        r#"{"login":"liam","password":"wrong password"}"#,
        r#"{"login":"someone","password":"correct horse"}"#,
        r#"{"login":"","password":""}"#,
    ] {
        let resp = post(&app, "/api/v1/auth/login", body, None, &[]).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{body}");
        assert!(session_cookie(&resp).is_none());
        assert_eq!(
            body_text(resp).await,
            "{\"code\":\"unauthenticated\",\"message\":\"That username and password don't match.\"}\n"
        );
    }
    // Malformed bodies are a 400.
    for body in ["not json", "[1]", r#"{"login":1}"#] {
        let resp = post(&app, "/api/v1/auth/login", body, None, &[]).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body_text(resp).await,
            "{\"code\":\"invalid\",\"message\":\"send a JSON body with login and password\"}\n"
        );
    }
    let resp = post(
        &app,
        "/api/v1/auth/login",
        r#"{"login":"  LIAM ","password":"correct horse"}"#,
        None,
        &[],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = session_cookie(&resp).unwrap();
    assert_eq!(status(&app, Some(&cookie)).await["signed_in"], true);
    f.db.close().await;
}

#[tokio::test]
async fn login_refused_before_setup() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let resp = post(&app, "/api/v1/auth/login", OWNER_CREDS, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(status(&app, None).await["claimed"], false);
    f.db.close().await;
}

#[tokio::test]
async fn claimed_install_sets_password_only_when_signed_in() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let cookie = sign_in(&f).await;
    sqlx::query("UPDATE users SET claimed_at = now()")
        .execute(f.pool())
        .await
        .unwrap();

    let resp = post(&app, "/api/v1/auth/setup", OWNER_CREDS, None, &[]).await;
    assert!(wants_browser_session(resp).await);
    let resp = post(&app, "/api/v1/auth/setup", OWNER_CREDS, Some(&cookie), &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        session_cookie(&resp).is_none(),
        "a signed-in browser got a second session"
    );
    let resp = post(&app, "/api/v1/auth/login", OWNER_CREDS, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    f.db.close().await;
}

#[tokio::test]
async fn setup_validates_and_refuses_cross_origin() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    for (body, field, message) in [
        (
            r#"{"login":"liam","password":"short"}"#,
            "password",
            "use 8 to 256 characters",
        ),
        (
            r#"{"login":"has space","password":"long enough"}"#,
            "login",
            "use 1 to 64 letters, digits, or . _ @ -",
        ),
        (
            r#"{"login":"","password":"long enough"}"#,
            "login",
            "use 1 to 64 letters, digits, or . _ @ -",
        ),
    ] {
        let resp = post(&app, "/api/v1/auth/setup", body, None, &[]).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body_text(resp).await,
            format!("{{\"code\":\"invalid\",\"field\":\"{field}\",\"message\":\"{message}\"}}\n")
        );
    }
    let resp = post(
        &app,
        "/api/v1/auth/setup",
        OWNER_CREDS,
        None,
        &[("Sec-Fetch-Site", "same-site")],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = post(
        &app,
        "/api/v1/auth/login",
        OWNER_CREDS,
        None,
        &[("Sec-Fetch-Site", "cross-site")],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(status(&app, None).await["claimed"], false);
    f.db.close().await;
}

#[tokio::test]
async fn login_throttles_guesses() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    assert_eq!(
        post(&app, "/api/v1/auth/setup", OWNER_CREDS, None, &[])
            .await
            .status(),
        StatusCode::OK
    );
    for _ in 0..10 {
        let resp = post(
            &app,
            "/api/v1/auth/login",
            r#"{"login":"liam","password":"guess"}"#,
            None,
            &[],
        )
        .await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let resp = post(&app, "/api/v1/auth/login", OWNER_CREDS, None, &[]).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = resp.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=901).contains(&retry), "{retry}");
    assert!(session_cookie(&resp).is_none());
    assert_eq!(body_json(resp).await["code"], "unauthenticated");
    f.db.close().await;
}

#[tokio::test]
async fn status_shows_login_only_when_signed_in() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let resp = post(&app, "/api/v1/auth/setup", OWNER_CREDS, None, &[]).await;
    let cookie = session_cookie(&resp).unwrap();
    let text = body_text(get(&app, "/api/v1/auth/status", None).await).await;
    assert_eq!(
        text,
        "{\"claimed\":true,\"password_set\":true,\"signed_in\":false}\n"
    );
    assert_eq!(status(&app, Some(&cookie)).await["login"], "liam");
    f.db.close().await;
}

#[tokio::test]
async fn change_password() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let next = r#"{"login":"Ada","password":"new battery staple"}"#;
    let resp = post(&app, "/api/v1/auth/password", next, None, &[]).await;
    assert!(wants_browser_session(resp).await);

    let cookie = sign_in(&f).await;
    let resp = post(&app, "/api/v1/auth/password", next, Some(&cookie), &[]).await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        body_json(resp).await["message"],
        "No owner password is set yet: set one first."
    );

    assert_eq!(
        post(&app, "/api/v1/auth/setup", OWNER_CREDS, Some(&cookie), &[])
            .await
            .status(),
        StatusCode::OK
    );
    let other = sign_in(&f).await;

    let resp = post(
        &app,
        "/api/v1/auth/password",
        r#"{"login":"ada","password":"short"}"#,
        Some(&cookie),
        &[],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(resp).await["field"], "password");

    let resp = post(&app, "/api/v1/auth/password", next, Some(&cookie), &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        body_json(resp).await,
        json!({"claimed": true, "password_set": true, "signed_in": true, "login": "ada"})
    );
    assert_eq!(
        post(&app, "/api/v1/auth/login", OWNER_CREDS, None, &[])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&app, "/api/v1/auth/login", next, None, &[])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(status(&app, Some(&cookie)).await["signed_in"], true);
    assert_eq!(status(&app, Some(&other)).await["signed_in"], false);
    f.db.close().await;
}

#[tokio::test]
async fn no_user_yet_is_503() {
    let Some(f) = fixture(false).await else {
        return;
    };
    let app = f.app();
    let resp = get(&app, "/api/v1/auth/status", None).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        body_text(resp).await,
        "{\"code\":\"no_user\",\"message\":\"no workspace user yet: restart the API to seed one\"}\n"
    );
    // Health and non-API paths don't need a user.
    assert_eq!(
        get(&app, "/api/v1/health", None).await.status(),
        StatusCode::OK
    );
    assert_eq!(get(&app, "/sign-in", None).await.status(), StatusCode::OK);
    let root = get(&app, "/", None).await;
    assert_eq!(root.status(), StatusCode::SEE_OTHER);
    assert_eq!(root.headers()[header::LOCATION], "/sign-in");
    f.db.close().await;
}

#[tokio::test]
async fn anonymous_api_skips_the_session_check() {
    let Some(mut f) = fixture(true).await else {
        return;
    };
    f.state.anonymous_api = true;
    let app = f.app();
    assert_eq!(
        get(&app, UNROUTED, None).await.status(),
        StatusCode::NOT_FOUND
    );
    let root = get(&app, "/", None).await;
    assert_eq!(root.status(), StatusCode::OK);
    assert_eq!(root.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(status(&app, None).await["signed_in"], true);
    // Cross-origin writes are refused even so.
    let resp = send(
        &app,
        request(
            Method::PUT,
            "/api/v1/x",
            Some("{}"),
            &[("Sec-Fetch-Site", "cross-site")],
        ),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    f.db.close().await;
}

#[tokio::test]
async fn companion_bearer_tokens() {
    let Some(mut f) = fixture(true).await else {
        return;
    };
    let user = vesper_db::identity::get_local_user(f.pool())
        .await
        .unwrap()
        .unwrap();
    let (_, phone) = mint_device_token(f.pool(), user.id, "Phone", "ios")
        .await
        .unwrap();
    let (_, cli) = mint_device_token(f.pool(), user.id, "Laptop", "cli")
        .await
        .unwrap();
    let bearer = |t: &str| format!("Bearer {t}");
    let call = |app: Router, path: &'static str, token: String| async move {
        let req = request(
            Method::GET,
            path,
            None,
            &[("Authorization", token.as_str())],
        );
        app.oneshot(req).await.unwrap()
    };

    // `vesper serve` runs no companion listener: phones are refused, CLIs work.
    let resp = call(f.app(), UNROUTED, bearer(&phone)).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(resp).await["message"],
        "companion access is disabled"
    );
    let resp = call(f.app(), UNROUTED, bearer(&cli)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = call(f.app(), UNROUTED, bearer("vcd_unknown")).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    f.state.companion_enabled = true;
    let resp = call(f.app(), UNROUTED, bearer(&phone)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = call(f.app(), UNROUTED, bearer("vcd_unknown")).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(resp).await["message"],
        "paired device token is invalid or revoked"
    );
    let resp = call(f.app(), "/api/v1/auth/password", bearer(&phone)).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(resp).await["message"],
        "companion devices are not permitted to access this endpoint"
    );
    sqlx::query("UPDATE companion_devices SET revoked_at = now()")
        .execute(f.pool())
        .await
        .unwrap();
    let resp = call(f.app(), UNROUTED, bearer(&phone)).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    // Not a device token: falls through to the session check.
    let resp = call(f.app(), UNROUTED, bearer("agent-token")).await;
    assert!(wants_browser_session(resp).await);
    f.db.close().await;
}

#[tokio::test]
async fn owner_device_token_exchange_scope_and_revocation() {
    let Some(mut f) = fixture(true).await else {
        return;
    };
    assert!(!f.state.companion_enabled);

    assert_eq!(
        post(&f.app(), "/api/v1/auth/setup", OWNER_CREDS, None, &[])
            .await
            .status(),
        StatusCode::OK
    );

    // Wrong password -> 401 Unauthorized.
    let bad = post(
        &f.app(),
        "/api/v1/auth/device-token",
        r#"{"login":"liam","password":"wrong password","device_name":"Studio Mac"}"#,
        None,
        &[],
    )
    .await;
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);

    // Cross-origin write -> 403 Forbidden.
    let xorigin = post(
        &f.app(),
        "/api/v1/auth/device-token",
        OWNER_CREDS,
        None,
        &[("Sec-Fetch-Site", "cross-site")],
    )
    .await;
    assert_eq!(xorigin.status(), StatusCode::FORBIDDEN);

    // Valid credentials -> 201 Created with vcd_... token and default "macos-owner" platform.
    let minted_resp = post(
        &f.app(),
        "/api/v1/auth/device-token",
        r#"{"login":"  LIAM ","password":"correct horse","device_name":"Studio Mac"}"#,
        None,
        &[],
    )
    .await;
    assert_eq!(minted_resp.status(), StatusCode::CREATED);
    assert_eq!(minted_resp.headers()[header::CACHE_CONTROL], "no-store");
    let minted = body_json(minted_resp).await;
    let device_id = minted["device_id"].as_str().unwrap().to_owned();
    let device_token = minted["device_token"].as_str().unwrap().to_owned();
    assert!(device_token.starts_with("vcd_"));
    assert_eq!(minted["device_name"], "Studio Mac");
    assert_eq!(minted["platform"], "macos-owner");
    assert_eq!(minted["login"], "liam");

    let auth_header = format!("Bearer {device_token}");

    // Works even when companion_enabled == false:
    // 1. GET /api/v1/auth/status reports signed_in: true with owner login.
    let st_resp = send(
        &f.app(),
        request(
            Method::GET,
            "/api/v1/auth/status",
            None,
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(st_resp.status(), StatusCode::OK);
    let st = body_json(st_resp).await;
    assert_eq!(st["signed_in"], true);
    assert_eq!(st["login"], "liam");

    // 2. Reaches owner-only routes (/api/v1/secrets and /api/v1/companion/devices) without 403.
    let secrets_resp = send(
        &f.app(),
        request(
            Method::GET,
            "/api/v1/secrets",
            None,
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(secrets_resp.status(), StatusCode::OK);

    let devices_resp = send(
        &f.app(),
        request(
            Method::GET,
            "/api/v1/companion/devices",
            None,
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(devices_resp.status(), StatusCode::OK);
    let devices_json = body_json(devices_resp).await;
    assert_eq!(devices_json["devices"].as_array().unwrap().len(), 1);
    assert_eq!(devices_json["devices"][0]["id"], device_id);
    assert_eq!(devices_json["devices"][0]["platform"], "macos-owner");

    // 3. Still refused with 403 on browser-session-only POST /api/v1/auth/password.
    let pw_resp = send(
        &f.app(),
        request(
            Method::POST,
            "/api/v1/auth/password",
            Some(r#"{"login":"liam","password":"new horse battery"}"#),
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(pw_resp.status(), StatusCode::FORBIDDEN);

    // 4. Enable companion listener so revoked tokens return 401 (rather than companion-disabled 403),
    //    verify owner token can revoke devices, and immediately returns 401 afterwards.
    f.state.companion_enabled = true;
    let revoke_resp = send(
        &f.app(),
        request(
            Method::DELETE,
            &format!("/api/v1/companion/devices/{device_id}"),
            None,
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(revoke_resp.status(), StatusCode::NO_CONTENT);

    let after_revoke = send(
        &f.app(),
        request(
            Method::GET,
            "/api/v1/companion/devices",
            None,
            &[("Authorization", &auth_header)],
        ),
    )
    .await;
    assert_eq!(after_revoke.status(), StatusCode::UNAUTHORIZED);

    let st_after = body_json(
        send(
            &f.app(),
            request(
                Method::GET,
                "/api/v1/auth/status",
                None,
                &[("Authorization", &auth_header)],
            ),
        )
        .await,
    )
    .await;
    assert_eq!(st_after["signed_in"], false);

    f.db.close().await;
}

struct Down;

impl Pinger for Down {
    fn ping(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async { Err("dial tcp: refused".to_owned()) })
    }
}

#[tokio::test]
async fn health_reports_checks() {
    let Some(mut f) = fixture(false).await else {
        return;
    };
    let resp = get(&f.app(), "/api/v1/health", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/json");
    let v = body_json(resp).await;
    assert_eq!(v["status"], "ok");
    assert_eq!(v["version"], "test-version");
    assert_eq!(v["checks"]["postgres"]["ok"], true);
    assert_eq!(v["checks"]["s3"]["ok"], true);
    assert!(v["checks"]["s3"]["latency_ms"].is_i64());

    let mut checks: Vec<(String, Arc<dyn Pinger>)> = f.state.checks.to_vec();
    checks.push(("db".into(), Arc::new(Down)));
    f.state.checks = checks.into();
    let resp = get(&f.app(), "/api/v1/health", None).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let v = body_json(resp).await;
    assert_eq!(v["status"], "degraded");
    assert_eq!(
        v["checks"]["db"],
        json!({"error": "dial tcp: refused", "latency_ms": 0, "ok": false})
    );
    f.db.close().await;
}

#[tokio::test]
async fn unrouted_paths_and_methods_answer_like_go_mux() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let resp = get(&app, "/nope", None).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let resp = get(&app, "/api/v1/auth/login", None).await;
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(resp.headers().contains_key(header::ALLOW));
    assert_eq!(body_text(resp).await, "Method Not Allowed\n");
    assert_eq!(
        get(&app, "/a%zz", None).await.status(),
        StatusCode::BAD_REQUEST
    );
    f.db.close().await;
}

#[tokio::test]
async fn events_stream_starts_with_reset() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let cookie = sign_in(&f).await;
    let resp = get(&app, "/events", Some(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()[header::CONTENT_TYPE], "text/event-stream");
    assert_eq!(
        resp.headers()[header::CACHE_CONTROL],
        "no-cache, no-transform"
    );
    assert_eq!(resp.headers()["x-accel-buffering"], "no");
    let mut body = resp.into_body().into_data_stream();
    let first = body.next().await.unwrap().unwrap();
    assert_eq!(&first[..], b"data: {\"type\":\"reset\",\"ids\":[]}\n\n");
    f.state
        .hub
        .publish_raw(r#"{"type":"chat.updated","ids":["x"]}"#.to_owned());
    let next = body.next().await.unwrap().unwrap();
    assert_eq!(
        &next[..],
        b"data: {\"type\":\"chat.updated\",\"ids\":[\"x\"]}\n\n"
    );

    // Closing the hub ends open streams and refuses new ones.
    f.state.hub.close();
    assert!(body.next().await.is_none());
    let resp = get(&app, "/events", Some(&cookie)).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(body_text(resp).await, "shutting down\n");
    f.db.close().await;
}

#[tokio::test]
async fn space_resource_overrides_api_validates_caps_and_approves_proposals() {
    let Some(f) = fixture(true).await else { return };
    let app = f.app();
    let cookie = sign_in(&f).await;

    // 1. Create Space with valid resource_overrides.
    let create_req = request(
        Method::POST,
        "/api/v1/chat-spaces",
        Some(
            r#"{"name":"Game Space","resource_overrides":{"desktop_overlay_gb":24,"outbox_max_files":32}}"#,
        ),
        &[("cookie", &cookie)],
    );
    let resp = app.clone().oneshot(create_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    let space_id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["resource_overrides"]["desktop_overlay_gb"], 24);
    assert_eq!(created["resource_overrides"]["outbox_max_files"], 32);

    // 2. PATCH above server hard cap fails validation cleanly.
    let bad_patch = request(
        Method::PATCH,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(r#"{"resource_overrides":{"desktop_overlay_gb":128}}"#),
        &[("cookie", &cookie)],
    );
    let resp = app.clone().oneshot(bad_patch).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Approving a pending space_resources proposal saves overrides to chat_spaces atomically.
    let (ws_id, user_id): (uuid::Uuid, uuid::Uuid) =
        sqlx::query_as("SELECT workspace_id, id FROM users LIMIT 1")
            .fetch_one(f.pool())
            .await
            .unwrap();
    let agent_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
    )
    .bind(ws_id)
    .fetch_one(f.pool())
    .await
    .unwrap();
    let space_uuid: uuid::Uuid = space_id.parse().unwrap();
    let chat_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, space_id) \
         VALUES ($1, 'Sprites', $2, $3, 'codex', 'm', $4) RETURNING id",
    )
    .bind(ws_id)
    .bind(user_id)
    .bind(agent_id)
    .bind(space_uuid)
    .fetch_one(f.pool())
    .await
    .unwrap();
    let req_id: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO vm_dependency_requests \
         (workspace_id, user_id, chat_id, space_id, kind, reason, state, resource_overrides) \
         VALUES ($1, $2, $3, $4, 'space_resources', 'Need larger audio & media caps', 'pending', $5::jsonb) \
         RETURNING id",
    )
    .bind(ws_id)
    .bind(user_id)
    .bind(chat_id)
    .bind(space_uuid)
    .bind(json!({"desktop_overlay_gb": 32, "audio_max_output_mb": 120, "generated_media_quota_gb": 10}))
    .fetch_one(f.pool())
    .await
    .unwrap();

    let decide_req = request(
        Method::POST,
        &format!("/api/v1/vm-dependency-requests/{req_id}/decide"),
        Some(r#"{"decision":"approve","scope":"space"}"#),
        &[("cookie", &cookie)],
    );
    let resp = app.clone().oneshot(decide_req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let decided: Value =
        serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(decided["state"], "installed");
    assert_eq!(decided["decision_scope"], "space");
    assert_eq!(decided["resource_overrides"]["desktop_overlay_gb"], 32);

    let get_resp = get(
        &app,
        &format!("/api/v1/chat-spaces/{space_id}"),
        Some(&cookie),
    )
    .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let fetched: Value =
        serde_json::from_slice(&to_bytes(get_resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(fetched["resource_overrides"]["desktop_overlay_gb"], 32);
    assert_eq!(fetched["resource_overrides"]["audio_max_output_mb"], 120);
    assert_eq!(
        fetched["resource_overrides"]["generated_media_quota_gb"],
        10
    );

    f.db.close().await;
}
