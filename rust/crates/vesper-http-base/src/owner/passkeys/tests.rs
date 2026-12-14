#![allow(clippy::unwrap_used)]

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::{Router, response::Response};
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;
use vesper_realtime::hub::Hub;
use webauthn_authenticator_rs::{prelude::WebauthnAuthenticator, softpasskey::SoftPasskey};

const ORIGIN: &str = "https://vesper.example.com:8443";

async fn post(app: &Router, action: &str, cookies: &str, origin: &str, body: Value) -> Response {
    let req = Request::post(format!("/api/v1/auth/{action}"))
        .header(header::ORIGIN, origin)
        .header(header::COOKIE, cookies)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap()
}

fn cookie(res: &Response) -> String {
    assert_eq!(res.status(), StatusCode::OK);
    res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn options(res: Response) -> Value {
    serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap()
}

#[tokio::test]
async fn passkeys_require_owner_and_spend_each_challenge_once() {
    let db = vesper_db::testdb::new().await.unwrap();
    vesper_db::seed::run(
        &db.pool,
        &Default::default(),
        vesper_core::auth::hash_password,
    )
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let blobs = Arc::new(vesper_core::blob::Store::with_dir(dir.path(), vec![]));
    let mut state = crate::AppState::new(db.pool.clone(), Hub::new(), blobs, "test");
    state.public_url = ORIGIN.into();
    let app = crate::assemble(state, Router::new(), vec![]);
    let creds = json!({"login":"owner","password":"local-test-password"});
    let owner = cookie(&post(&app, "setup", "", ORIGIN, creds.clone()).await);
    let begin = "passkeys/enroll/start";
    let finish = "passkeys/enroll/finish";
    assert_eq!(
        post(&app, begin, "", ORIGIN, Value::Null).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(
            &app,
            begin,
            &owner,
            "https://vesper.example.com",
            Value::Null
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    let res = post(&app, begin, &owner, ORIGIN, Value::Null).await;
    let challenge = cookie(&res);
    let mut key = SoftPasskey::new(true);
    let origin = url::Url::parse(ORIGIN).unwrap();
    let registration = key
        .do_registration(
            origin.clone(),
            serde_json::from_value(options(res).await).unwrap(),
        )
        .unwrap();
    let enrollment = json!(registration);
    let other = cookie(&post(&app, "login", "", ORIGIN, creds.clone()).await);
    assert_eq!(
        post(
            &app,
            finish,
            &format!("{other}; {challenge}"),
            ORIGIN,
            enrollment.clone()
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    let cookies = format!("{owner}; {challenge}");
    assert_eq!(
        post(&app, finish, &cookies, ORIGIN, enrollment.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post(&app, finish, &cookies, ORIGIN, enrollment)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let login = "passkeys/login/start";
    let verify = "passkeys/login/finish";
    let first = post(&app, login, "", ORIGIN, Value::Null).await;
    let first_cookie = cookie(&first);
    let assertion = key
        .do_authentication(
            origin.clone(),
            serde_json::from_value(options(first).await).unwrap(),
        )
        .unwrap();
    let second = post(&app, login, "", ORIGIN, Value::Null).await;
    let second_cookie = cookie(&second);
    assert_eq!(
        post(&app, verify, &second_cookie, ORIGIN, json!(assertion))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let correct = key
        .do_authentication(
            origin.clone(),
            serde_json::from_value(options(second).await).unwrap(),
        )
        .unwrap();
    assert_eq!(
        post(&app, verify, &second_cookie, ORIGIN, json!(correct))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let success = post(&app, verify, &first_cookie, ORIGIN, json!(assertion)).await;
    let session = cookie(&success);
    assert!(
        success.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .contains("; Secure")
    );
    assert!(
        crate::session::valid_session(&db.pool, session.strip_prefix("vesper_session=").unwrap())
            .await
            .unwrap()
    );
    assert_eq!(
        post(&app, verify, &first_cookie, ORIGIN, json!(assertion))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let third = post(&app, login, "", ORIGIN, Value::Null).await;
    let third_cookie = cookie(&third);
    let forged = key
        .do_authentication(
            url::Url::parse("https://vesper.example.com").unwrap(),
            serde_json::from_value(options(third).await).unwrap(),
        )
        .unwrap();
    assert_eq!(
        post(&app, verify, &third_cookie, ORIGIN, json!(forged))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(&app, "login", "", ORIGIN, creds).await.status(),
        StatusCode::OK
    );
    db.close().await;
}
