//! Integration tests for Companion pairing/devices/APNs, CLI auth, profile,
//! onboarding, bootstrap, and provider sign-in routes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;
use vesper_core::blob;
use vesper_db::testdb::{self, TestDb};
use vesper_http::{AppState, CompanionRuntimeInfo, router, session};
use vesper_realtime::hub::Hub;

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

async fn fixture() -> Option<Fixture> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => {
            eprintln!("skipping: {e}");
            return None;
        }
        Err(e) => panic!("{e}"),
    };
    let opts = vesper_db::seed::Options {
        user_name: "Liam Murphy".into(),
        ..Default::default()
    };
    vesper_db::seed::run(&db.pool, &opts, vesper_core::auth::hash_password)
        .await
        .unwrap();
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

const LISTENER_FINGERPRINT: &str =
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Does what `vesper app` does once its companion TLS listener is up.
fn start_listener(state: &mut AppState) {
    state.companion_enabled = true;
    *state.companion_info.write().unwrap() = Some(CompanionRuntimeInfo {
        enabled: true,
        port: 8443,
        cert_fingerprint: LISTENER_FINGERPRINT.into(),
    });
}

fn build_req(
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
    headers: &[(&str, &str)],
) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(ct) = content_type {
        b = b.header(header::CONTENT_TYPE, ct);
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(body.map_or_else(Body::empty, Body::from)).unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> Response {
    app.clone().oneshot(req).await.unwrap()
}

async fn send_json(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
) -> Response {
    let bytes = body.map(|v| serde_json::to_vec(v).unwrap());
    let ct = body.map(|_| "application/json");
    send(app, build_req(method, path, bytes, ct, headers)).await
}

async fn body_bytes(resp: Response) -> Vec<u8> {
    to_bytes(resp.into_body(), 2 << 20).await.unwrap().to_vec()
}

async fn body_text(resp: Response) -> String {
    String::from_utf8(body_bytes(resp).await).unwrap()
}

async fn body_json(resp: Response) -> Value {
    serde_json::from_str(&body_text(resp).await).unwrap()
}

fn session_cookie(resp: &Response) -> Option<String> {
    resp.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("vesper_session="))
        .map(|v| v.split(';').next().unwrap().to_owned())
}

async fn sign_in(f: &Fixture) -> String {
    let code = session::new_sign_in_code(f.pool()).await.unwrap();
    let resp = send_json(
        &f.app(),
        Method::GET,
        &format!("/api/v1/sign-in?code={code}"),
        None,
        &[],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    session_cookie(&resp).expect("sign-in link set no session cookie")
}

fn extract_csrf(html: &str) -> String {
    let marker = r#"name="csrf" value=""#;
    let start = html.find(marker).expect("csrf hidden input") + marker.len();
    let end = html[start..].find('"').expect("closing quote");
    html[start..start + end].to_owned()
}

/// Minimal valid 1x1 transparent PNG (67 bytes, valid IHDR + IDAT + IEND + CRCs).
fn tiny_png() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    fn push_chunk(dst: &mut Vec<u8>, typ: &[u8; 4], data: &[u8]) {
        dst.extend_from_slice(&(data.len() as u32).to_be_bytes());
        dst.extend_from_slice(typ);
        dst.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(typ);
        crc_input.extend_from_slice(data);
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in &crc_input {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        dst.extend_from_slice(&(!crc).to_be_bytes());
    }
    // 1x1 8-bit grayscale
    push_chunk(&mut out, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    // zlib stream for a single 0x00 filter + 0x00 pixel
    push_chunk(
        &mut out,
        b"IDAT",
        &[0x78, 0x9c, 0x63, 0x60, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01],
    );
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[tokio::test]
async fn cli_auth_start_approve_poll_and_authenticate_me() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;

    // 1. Start CLI auth session (unauthenticated)
    let resp = send_json(
        &app,
        Method::POST,
        "/api/v1/cli-auth/start",
        Some(&json!({ "device_name": "dev-laptop", "platform": "cli" })),
        &[("Host", "vesper.local:8000")],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let started = body_json(resp).await;
    let session_id = started["session_id"].as_str().unwrap();
    let poll_token = started["poll_token"].as_str().unwrap();
    let code = started["code"].as_str().unwrap();
    let verify_url = started["verify_url"].as_str().unwrap();
    assert_eq!(
        verify_url,
        format!("http://vesper.local:8000/auth/cli/{code}")
    );

    // 2. Poll while pending (wrong token rejected, right token returns pending)
    let bad_poll = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/cli-auth/poll/{session_id}"),
        None,
        &[("X-Vesper-Poll-Token", "wrong")],
    )
    .await;
    assert_eq!(bad_poll.status(), StatusCode::UNAUTHORIZED);

    let pending = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/cli-auth/poll/{session_id}"),
        None,
        &[("X-Vesper-Poll-Token", poll_token)],
    )
    .await;
    assert_eq!(pending.status(), StatusCode::OK);
    assert_eq!(body_json(pending).await["status"], "pending");

    // 3. Unauthenticated verify page offers passkey sign-in, keeps the
    //    password sign-in as a fallback, and reveals nothing about the code.
    let anon = send_json(&app, Method::GET, &format!("/auth/cli/{code}"), None, &[]).await;
    assert_eq!(anon.status(), StatusCode::OK);
    let anon_html = body_text(anon).await;
    assert!(anon_html.contains("Sign in with a passkey"));
    assert!(anon_html.contains("href=\"/sign-in?next=%2Fauth%2Fcli%2F"));
    assert!(!anon_html.contains("dev-laptop"));

    // 4. Signed-in browser loads verify page and approves with CSRF token
    let page = send_json(
        &app,
        Method::GET,
        &format!("/auth/cli/{code}"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(page.status(), StatusCode::OK);
    let html = body_text(page).await;
    assert!(html.contains("dev-laptop"));
    let csrf = extract_csrf(&html);

    let approved_page = send(
        &app,
        build_req(
            Method::POST,
            &format!("/auth/cli/{code}/approve"),
            Some(format!("csrf={csrf}").into_bytes()),
            Some("application/x-www-form-urlencoded"),
            &[("Cookie", &cookie)],
        ),
    )
    .await;
    assert_eq!(approved_page.status(), StatusCode::OK);
    assert!(body_text(approved_page).await.contains("Approved"));

    // 5. Poll returns approved + vcd_... device token (one-time delivery)
    let poll_ok = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/cli-auth/poll/{session_id}"),
        None,
        &[("X-Vesper-Poll-Token", poll_token)],
    )
    .await;
    assert_eq!(poll_ok.status(), StatusCode::OK);
    let polled = body_json(poll_ok).await;
    assert_eq!(polled["status"], "approved");
    assert_eq!(polled["device_name"], "dev-laptop");
    let device_token = polled["device_token"].as_str().unwrap();
    assert!(device_token.starts_with("vcd_"));

    // Second poll after consumption reports expired
    let poll_again = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/cli-auth/poll/{session_id}"),
        None,
        &[("X-Vesper-Poll-Token", poll_token)],
    )
    .await;
    assert_eq!(poll_again.status(), StatusCode::OK);
    assert_eq!(body_json(poll_again).await["status"], "expired");

    // 6. Verify the minted vcd_... CLI device token authenticates GET /api/v1/me through signed_in!
    let auth_header = format!("Bearer {device_token}");
    let me_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/me",
        None,
        &[("Authorization", &auth_header)],
    )
    .await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me = body_json(me_resp).await;
    assert_eq!(me["name"], "Liam Murphy");

    // 7. Also verify deny flow
    let denied_start = body_json(
        send_json(
            &app,
            Method::POST,
            "/api/v1/cli-auth/start",
            Some(&json!({ "device_name": "deny-box", "platform": "tui" })),
            &[],
        )
        .await,
    )
    .await;
    let d_code = denied_start["code"].as_str().unwrap();
    let d_sess = denied_start["session_id"].as_str().unwrap();
    let d_poll = denied_start["poll_token"].as_str().unwrap();
    let d_page = body_text(
        send_json(
            &app,
            Method::GET,
            &format!("/auth/cli/{d_code}"),
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    let d_csrf = extract_csrf(&d_page);
    let d_resp = send(
        &app,
        build_req(
            Method::POST,
            &format!("/auth/cli/{d_code}/deny"),
            Some(format!("csrf={d_csrf}").into_bytes()),
            Some("application/x-www-form-urlencoded"),
            &[("Cookie", &cookie)],
        ),
    )
    .await;
    assert_eq!(d_resp.status(), StatusCode::OK);
    let poll_denied = body_json(
        send_json(
            &app,
            Method::GET,
            &format!("/api/v1/cli-auth/poll/{d_sess}"),
            None,
            &[("X-Vesper-Poll-Token", d_poll)],
        )
        .await,
    )
    .await;
    assert_eq!(poll_denied["status"], "denied");
}

#[tokio::test]
async fn companion_pairing_devices_push_and_revocation() {
    let Some(mut f) = fixture().await else {
        return;
    };
    let cookie = sign_in(&f).await;

    // Pairing code refused with 409 when companion is disabled
    let disabled = send_json(
        &f.app(),
        Method::POST,
        "/api/v1/companion/pairing-code",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(disabled.status(), StatusCode::CONFLICT);

    // Enable companion access through the desktop app's TLS listener
    start_listener(&mut f.state);
    let app = f.app();

    // Create pairing code
    let pc_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pairing-code",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(pc_resp.status(), StatusCode::CREATED);
    let pc = body_json(pc_resp).await;
    let code = pc["code"].as_str().unwrap();
    assert!(code.starts_with("vcp_"));
    // The QR names the running listener; without it the phone rejects the code.
    assert_eq!(pc["payload"]["port"], 8443);
    assert_eq!(pc["payload"]["cert_sha256"], LISTENER_FINGERPRINT);
    assert!(pc["payload"].get("server_url").is_none());
    assert!(
        pc["payload_uri"]
            .as_str()
            .unwrap()
            .starts_with("vesper-pair://v1?data=")
    );

    // Redeem pairing code (unauthenticated endpoint)
    let pair_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pair",
        Some(&json!({
            "code": code,
            "device_name": "Liam's iPhone",
            "platform": "ios"
        })),
        &[],
    )
    .await;
    assert_eq!(pair_resp.status(), StatusCode::CREATED);
    let paired = body_json(pair_resp).await;
    let device_id = paired["device_id"].as_str().unwrap();
    let device_token = paired["device_token"].as_str().unwrap();
    assert!(device_token.starts_with("vcd_"));
    assert_eq!(paired["device_name"], "Liam's iPhone");

    // Reusing the code returns 401
    let reuse = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pair",
        Some(&json!({ "code": code, "device_name": "Replay", "platform": "ios" })),
        &[],
    )
    .await;
    assert_eq!(reuse.status(), StatusCode::UNAUTHORIZED);

    // Register push token using companion bearer token
    let bearer = format!("Bearer {device_token}");
    let hex_token = "ab".repeat(32);
    let reg_push = send_json(
        &app,
        Method::PUT,
        "/api/v1/companion/push-token",
        Some(&json!({ "token": hex_token, "environment": "sandbox" })),
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(reg_push.status(), StatusCode::OK);
    let reg_body = body_json(reg_push).await;
    assert_eq!(reg_body["registered"], true);
    assert_eq!(reg_body["environment"], "sandbox");

    // List devices and check APNs status
    let list_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/companion/devices",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let devices = body_json(list_resp).await;
    assert_eq!(devices["devices"].as_array().unwrap().len(), 1);
    assert_eq!(devices["devices"][0]["apns_registered"], true);

    let apns_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/companion/apns",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(apns_resp.status(), StatusCode::OK);
    let apns = body_json(apns_resp).await;
    assert_eq!(apns["configured"], false);
    assert_eq!(apns["registered_devices"], 1);

    // Revoke device
    let rev = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/companion/devices/{device_id}"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(rev.status(), StatusCode::NO_CONTENT);

    // Revoked token is now rejected on /api/v1/me
    let rejected = send_json(
        &app,
        Method::GET,
        "/api/v1/me",
        None,
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);

    // Device list is now empty
    let list_after = body_json(
        send_json(
            &app,
            Method::GET,
            "/api/v1/companion/devices",
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    assert!(list_after["devices"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn profile_avatar_onboarding_bootstrap_and_sign_ins() {
    let Some(f) = fixture().await else {
        return;
    };
    let app = f.app();
    let cookie = sign_in(&f).await;

    // 1. GET /api/v1/me
    let me_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/me",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me = body_json(me_resp).await;
    let user_id = me["id"].as_str().unwrap().to_owned();
    assert_eq!(me["name"], "Liam Murphy");
    assert_eq!(me["harness_connected"], true);
    assert!(me.get("onboarded_at").is_none());

    // 2. PATCH /api/v1/me
    let patch_resp = send_json(
        &app,
        Method::PATCH,
        "/api/v1/me",
        Some(&json!({
            "name": "Ada Lovelace",
            "role_title": "Mathematician",
            "emails": ["ada@example.com", "ada@work.example"]
        })),
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patched = body_json(patch_resp).await;
    assert_eq!(patched["name"], "Ada Lovelace");
    assert_eq!(patched["initials"], "AL");
    assert_eq!(patched["role_title"], "Mathematician");
    assert_eq!(patched["email"], "ada@example.com");
    assert_eq!(
        patched["emails"],
        json!(["ada@example.com", "ada@work.example"])
    );

    // 3. PUT /api/v1/me/avatar with valid 1x1 PNG
    let boundary = "----VesperTestBoundary";
    let png = tiny_png();
    let mut multipart = Vec::new();
    multipart.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    multipart.extend_from_slice(&png);
    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let upload_resp = send(
        &app,
        build_req(
            Method::PUT,
            "/api/v1/me/avatar",
            Some(multipart),
            Some(&format!("multipart/form-data; boundary={boundary}")),
            &[("Cookie", &cookie)],
        ),
    )
    .await;
    assert_eq!(upload_resp.status(), StatusCode::OK);
    let with_avatar = body_json(upload_resp).await;
    let avatar_url = with_avatar["avatar_url"].as_str().unwrap();
    assert!(avatar_url.starts_with(&format!("/api/v1/users/{user_id}/avatar?v=")));

    // Fetch avatar bytes and verify security headers
    let img_resp = send_json(&app, Method::GET, avatar_url, None, &[("Cookie", &cookie)]).await;
    assert_eq!(img_resp.status(), StatusCode::OK);
    assert_eq!(img_resp.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(
        img_resp.headers()[header::X_CONTENT_TYPE_OPTIONS],
        "nosniff"
    );
    assert_eq!(
        img_resp.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; sandbox"
    );
    assert_eq!(body_bytes(img_resp).await, png);

    // Delete avatar -> 200 without avatar_url, then GET returns 404
    let del_av = send_json(
        &app,
        Method::DELETE,
        "/api/v1/me/avatar",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(del_av.status(), StatusCode::OK);
    assert!(body_json(del_av).await.get("avatar_url").is_none());

    let gone_av = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/users/{user_id}/avatar"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(gone_av.status(), StatusCode::NOT_FOUND);

    // 4. POST /api/v1/me/onboarding/complete
    let onb = send_json(
        &app,
        Method::POST,
        "/api/v1/me/onboarding/complete",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(onb.status(), StatusCode::OK);
    assert!(body_json(onb).await["onboarded_at"].is_string());

    // 5. GET /api/v1/bootstrap
    let boot_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/bootstrap",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot = body_json(boot_resp).await;
    assert_eq!(boot["me"]["name"], "Ada Lovelace");
    assert_eq!(boot["users"].as_array().unwrap().len(), 1);
    assert_eq!(boot["counts"]["inbox"], 0);
    assert_eq!(boot["counts"]["needs_you"], 0);
    assert_eq!(boot["counts"]["wiki_suggestions"], 0);
    assert_eq!(
        boot["workspace"]["effective_default_auto_rollover_tokens"],
        160_000
    );

    // 6. /api/v1/sign-ins validation + lifecycle
    let bad_prov = send_json(
        &app,
        Method::POST,
        "/api/v1/sign-ins",
        Some(&json!({ "provider": "unknown" })),
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(bad_prov.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Insert a running claude sign-in directly to verify GET, POST /code, DELETE
    let ws_id: Uuid = sqlx::query_scalar("SELECT workspace_id FROM users LIMIT 1")
        .fetch_one(f.pool())
        .await
        .unwrap();
    let uid = Uuid::parse_str(&user_id).unwrap();
    let sign_in_id: Uuid = sqlx::query_scalar(
        "INSERT INTO sign_ins (workspace_id, provider, status, url, requested_by, expires_at) \
         VALUES ($1, 'claude', 'running', 'https://claude.ai/login', $2, now() + interval '10 minutes') \
         RETURNING id",
    )
    .bind(ws_id)
    .bind(uid)
    .fetch_one(f.pool())
    .await
    .unwrap();

    let get_si = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/sign-ins/{sign_in_id}"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(get_si.status(), StatusCode::OK);
    let si = body_json(get_si).await;
    assert_eq!(si["status"], "running");
    assert_eq!(si["needs_code"], true);

    let submit = send_json(
        &app,
        Method::POST,
        &format!("/api/v1/sign-ins/{sign_in_id}/code"),
        Some(&json!({ "code": "auth-code-12345" })),
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(submit.status(), StatusCode::OK);
    assert_eq!(body_json(submit).await["needs_code"], false);

    let cancel = send_json(
        &app,
        Method::DELETE,
        &format!("/api/v1/sign-ins/{sign_in_id}"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(cancel.status(), StatusCode::NO_CONTENT);

    let after_cancel = body_json(
        send_json(
            &app,
            Method::GET,
            &format!("/api/v1/sign-ins/{sign_in_id}"),
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    assert_eq!(after_cancel["status"], "cancelled");
}

#[tokio::test]
async fn companion_qr_pair_clamps_owner_platform_to_ios() {
    let Some(mut f) = fixture().await else {
        return;
    };
    start_listener(&mut f.state);
    let app = f.app();
    let cookie = sign_in(&f).await;

    let pc = body_json(
        send_json(
            &app,
            Method::POST,
            "/api/v1/companion/pairing-code",
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    let code = pc["code"].as_str().unwrap();

    // Attempt privilege escalation by passing "macos-owner" to unauthenticated QR redeem.
    let pair_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pair",
        Some(&json!({
            "code": code,
            "device_name": "Spoofed Owner Mac",
            "platform": "macos-owner"
        })),
        &[],
    )
    .await;
    assert_eq!(pair_resp.status(), StatusCode::CREATED);
    let paired = body_json(pair_resp).await;
    let device_id = paired["device_id"].as_str().unwrap();
    let token = paired["device_token"].as_str().unwrap();
    let bearer = format!("Bearer {token}");

    // Stored platform must be clamped to "ios".
    let list_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/companion/devices",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let devices = body_json(list_resp).await;
    let entry = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"].as_str() == Some(device_id))
        .expect("paired device row");
    assert_eq!(entry["platform"], "ios");

    // Token must remain blocked (403) on owner-only /api/v1/companion/devices.
    let blocked = send_json(
        &app,
        Method::GET,
        "/api/v1/companion/devices",
        None,
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn cli_auth_browser_approval_mints_macos_owner_token() {
    let Some(f) = fixture().await else {
        return;
    };
    // Keep companion_enabled == false to verify remote headless server behavior.
    assert!(!f.state.companion_enabled);
    let app = f.app();
    let cookie = sign_in(&f).await;

    let start_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/cli-auth/start",
        Some(&json!({
            "device_name": "Studio Mac",
            "platform": "macos-owner"
        })),
        &[("Host", "vesper.local:8000")],
    )
    .await;
    assert_eq!(start_resp.status(), StatusCode::CREATED);
    let started = body_json(start_resp).await;
    let session_id = started["session_id"].as_str().unwrap();
    let poll_token = started["poll_token"].as_str().unwrap();
    let code = started["code"].as_str().unwrap();

    // Verify page must explicitly warn about full desktop owner access.
    let page_resp = send_json(
        &app,
        Method::GET,
        &format!("/auth/cli/{code}"),
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(page_resp.status(), StatusCode::OK);
    let html = body_text(page_resp).await;
    assert!(html.contains("Studio Mac"));
    assert!(html.contains("macos-owner"));
    assert!(
        html.contains("Approve full desktop owner access"),
        "expected owner-access notice in HTML, got: {html}"
    );
    let csrf = extract_csrf(&html);

    let approve_resp = send(
        &app,
        build_req(
            Method::POST,
            &format!("/auth/cli/{code}/approve"),
            Some(format!("csrf={csrf}").into_bytes()),
            Some("application/x-www-form-urlencoded"),
            &[("Cookie", &cookie)],
        ),
    )
    .await;
    assert_eq!(approve_resp.status(), StatusCode::OK);
    let approved_html = body_text(approve_resp).await;
    assert!(approved_html.contains("full desktop owner access"));

    let poll_resp = send_json(
        &app,
        Method::GET,
        &format!("/api/v1/cli-auth/poll/{session_id}"),
        None,
        &[("X-Vesper-Poll-Token", poll_token)],
    )
    .await;
    assert_eq!(poll_resp.status(), StatusCode::OK);
    let polled = body_json(poll_resp).await;
    assert_eq!(polled["status"], "approved");
    let device_id = polled["device_id"].as_str().unwrap();
    let device_token = polled["device_token"].as_str().unwrap();
    assert!(device_token.starts_with("vcd_"));

    // Owner-scoped token works on /api/v1/companion/devices even when companion_enabled == false.
    let bearer = format!("Bearer {device_token}");
    let devices_resp = send_json(
        &app,
        Method::GET,
        "/api/v1/companion/devices",
        None,
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(devices_resp.status(), StatusCode::OK);
    let devices = body_json(devices_resp).await;
    let entry = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"].as_str() == Some(device_id))
        .expect("minted owner device row");
    assert_eq!(entry["name"], "Studio Mac");
    assert_eq!(entry["platform"], "macos-owner");
}

#[tokio::test]
async fn standalone_server_pairing_code_names_its_public_https_url() {
    let Some(mut f) = fixture().await else {
        return;
    };
    f.state.companion_enabled = true;
    let cookie = sign_in(&f).await;

    // No listener and a plain-http PUBLIC_URL: nothing a phone could follow.
    let unreachable = send_json(
        &f.app(),
        Method::POST,
        "/api/v1/companion/pairing-code",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(unreachable.status(), StatusCode::CONFLICT);
    assert!(body_text(unreachable).await.contains("PUBLIC_URL"));

    // A path prefix can't be handed to the phone either.
    f.state.public_url = Arc::from("https://example.com/vesper");
    let prefixed = send_json(
        &f.app(),
        Method::POST,
        "/api/v1/companion/pairing-code",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(prefixed.status(), StatusCode::CONFLICT);

    f.state.public_url = Arc::from("https://vesper.tailnet.ts.net/");
    let app = f.app();
    let pc_resp = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pairing-code",
        None,
        &[("Cookie", &cookie)],
    )
    .await;
    assert_eq!(pc_resp.status(), StatusCode::CREATED);
    let pc = body_json(pc_resp).await;
    let payload = &pc["payload"];
    assert_eq!(payload["server_url"], "https://vesper.tailnet.ts.net");
    assert_eq!(payload["name"], "vesper.tailnet.ts.net");
    assert_eq!(payload["port"], 0);
    assert_eq!(payload["cert_sha256"], "");

    let paired = send_json(
        &app,
        Method::POST,
        "/api/v1/companion/pair",
        Some(&json!({
            "code": pc["code"],
            "device_name": "Liam's iPhone",
            "platform": "ios"
        })),
        &[],
    )
    .await;
    assert_eq!(paired.status(), StatusCode::CREATED);
    assert_eq!(
        body_json(paired).await["host_name"],
        "vesper.tailnet.ts.net"
    );
}

#[tokio::test]
async fn iphone_browser_sign_in_mints_a_companion_scoped_token() {
    let Some(mut f) = fixture().await else {
        return;
    };
    let cookie = sign_in(&f).await;
    let start_body = json!({ "device_name": "Liam's iPhone", "platform": "ios" });

    // Refused up front while phone access is off, before anyone approves it.
    let refused = send_json(
        &f.app(),
        Method::POST,
        "/api/v1/cli-auth/start",
        Some(&start_body),
        &[],
    )
    .await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);

    f.state.companion_enabled = true;
    f.state.public_url = Arc::from("https://vesper.tailnet.ts.net");
    let app = f.app();
    let started = body_json(
        send_json(
            &app,
            Method::POST,
            "/api/v1/cli-auth/start",
            Some(&start_body),
            &[("Host", "vesper.tailnet.ts.net")],
        )
        .await,
    )
    .await;
    let session_id = started["session_id"].as_str().unwrap();
    let poll_token = started["poll_token"].as_str().unwrap();
    let code = started["code"].as_str().unwrap();

    let page = body_text(
        send_json(
            &app,
            Method::GET,
            &format!("/auth/cli/{code}"),
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    assert!(page.contains("Approve Vesper iPhone sign-in"), "{page}");
    assert!(page.contains("Liam&#39;s iPhone") || page.contains("Liam's iPhone"));
    let csrf = extract_csrf(&page);

    let approved = send(
        &app,
        build_req(
            Method::POST,
            &format!("/auth/cli/{code}/approve"),
            Some(format!("csrf={csrf}").into_bytes()),
            Some("application/x-www-form-urlencoded"),
            &[("Cookie", &cookie)],
        ),
    )
    .await;
    assert_eq!(approved.status(), StatusCode::OK);
    // The app's sign-in sheet closes when the page navigates to its scheme.
    assert!(
        body_text(approved)
            .await
            .contains("vesper://companion/signed-in")
    );

    let polled = body_json(
        send_json(
            &app,
            Method::GET,
            &format!("/api/v1/cli-auth/poll/{session_id}"),
            None,
            &[("X-Vesper-Poll-Token", poll_token)],
        )
        .await,
    )
    .await;
    assert_eq!(polled["status"], "approved");
    assert_eq!(polled["host_name"], "vesper.tailnet.ts.net");
    let device_id = polled["device_id"].as_str().unwrap();
    let bearer = format!("Bearer {}", polled["device_token"].as_str().unwrap());

    let me = send_json(
        &app,
        Method::GET,
        "/api/v1/me",
        None,
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(me.status(), StatusCode::OK);

    // Companion scope, exactly like a QR pairing: no owner-only or secret routes.
    for blocked in ["/api/v1/companion/devices", "/api/v1/secrets"] {
        let resp = send_json(
            &app,
            Method::GET,
            blocked,
            None,
            &[("Authorization", &bearer)],
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{blocked}");
    }

    let devices = body_json(
        send_json(
            &app,
            Method::GET,
            "/api/v1/companion/devices",
            None,
            &[("Cookie", &cookie)],
        )
        .await,
    )
    .await;
    let entry = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"].as_str() == Some(device_id))
        .expect("signed-in phone row");
    assert_eq!(entry["platform"], "ios");
}
