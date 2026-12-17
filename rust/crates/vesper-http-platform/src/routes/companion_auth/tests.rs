#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vesper_realtime::hub::Hub;

use super::router;
use crate::AppState;

async fn app() -> (axum::Router, vesper_db::testdb::TestDb, tempfile::TempDir) {
    let db = vesper_db::testdb::new().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(vesper_core::blob::Store::with_dir(dir.path(), vec![]));
    let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test");
    (router().with_state(state), db, dir)
}

#[tokio::test]
async fn verify_page_offers_passkey_sign_in_without_a_session() {
    let (app, db, _dir) = app().await;
    let res = app
        .oneshot(
            Request::get("/auth/cli/ABCD-1234")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let html =
        String::from_utf8(to_bytes(res.into_body(), 1 << 16).await.unwrap().to_vec()).unwrap();
    assert!(html.contains("Sign in with a passkey"));
    assert!(html.contains("/api/v1/auth/passkeys/\" + kind"));
    // Password sign-in stays available and returns to this page.
    assert!(html.contains("/sign-in?next=%2Fauth%2Fcli%2FABCD-1234"));
    // Anonymous visitors must not learn whether the code exists, nor see Approve.
    assert!(!html.contains("Approve"));
    db.close().await;
}

#[test]
fn github_signin_scope_is_never_inferred() {
    let parse = |value| serde_json::from_value::<super::StartSignInIn>(value);
    let plain = parse(serde_json::json!({"provider":"github"})).unwrap();
    assert!(!plain.github_workflow);
    let explicit = parse(serde_json::json!({"provider":"github","github_workflow":true})).unwrap();
    assert!(explicit.github_workflow);
    assert!(parse(serde_json::json!({"provider":"github","github_workflow":"true"})).is_err());
}
