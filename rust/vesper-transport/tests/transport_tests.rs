use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use vesper_client_api::generated::operations::ApiOperationId;
use vesper_transport::{
    AuthConfig, Profile, SseConfig, SseEvent, TransportConfig, TransportError, VesperHttpClient,
    browser_link_login, companion_pair, spawn_sse_stream,
};

#[test]
fn config_roundtrip_and_loopback_guard() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.toml");

    let mut cfg = TransportConfig::default();
    cfg.upsert_profile(
        "local",
        Profile {
            url: "http://127.0.0.1:8000".to_string(),
            auth: AuthConfig::NoAuth,
            tls_pin: None,
            device_id: None,
            device_name: None,
            ..Profile::default()
        },
        true,
    );
    cfg.upsert_profile(
        "tailscale",
        Profile {
            url: "https://liam-mbp.tailnet.ts.net:8443".to_string(),
            auth: AuthConfig::Bearer {
                token: "vcd_example_token".to_string(),
            },
            tls_pin: Some("a".repeat(64)),
            device_id: Some("dev-1".to_string()),
            device_name: Some("liam-nixos".to_string()),
            ..Profile::default()
        },
        false,
    );
    cfg.save_to(&path).unwrap();

    let loaded = TransportConfig::load_from(&path).unwrap();
    assert_eq!(loaded, cfg);

    let (name, prof) = loaded.resolve_profile(None).unwrap();
    assert_eq!(name, "local");
    assert_eq!(prof.url, "http://127.0.0.1:8000");

    let remote_no_auth = Profile {
        url: "https://liam-mbp.tailnet.ts.net:8443".to_string(),
        auth: AuthConfig::NoAuth,
        tls_pin: None,
        device_id: None,
        device_name: None,
        ..Profile::default()
    };
    assert!(matches!(
        remote_no_auth.validate(),
        Err(TransportError::NonLoopbackNoAuth { .. })
    ));
}

#[tokio::test]
async fn connect_with_failover_falls_back_to_reachable_endpoint() {
    // Bind and immediately drop a dead port to simulate an unreachable LAN host.
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead.local_addr().unwrap();
    drop(dead);

    let live = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live_addr = live.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = live.accept().await.unwrap();
        let mut buf = vec![0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let body = r#"{"ok":true}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
    });

    let profile = Profile {
        url: format!("http://{dead_addr}"),
        auth: AuthConfig::Bearer {
            token: "tok".to_string(),
        },
        tailscale_hosts: vec![format!("http://{live_addr}")],
        ..Profile::default()
    };
    let (client, candidate) =
        VesperHttpClient::connect_with_failover(&profile, &[], Duration::from_secs(2))
            .await
            .expect("failover should reach live endpoint");
    assert_eq!(client.base_url(), format!("http://{live_addr}"));
    assert_eq!(
        candidate.transport,
        vesper_client_store::profiles::CrTransportKind::Tailscale
    );
    server.await.unwrap();
}

#[tokio::test]
async fn browser_link_login_polls_until_approved() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_count_srv = poll_count.clone();

    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body) = if req.starts_with("POST /api/v1/cli-auth/start") {
                (
                    "201 Created",
                    format!(
                        r#"{{"session_id":"sess-1","poll_token":"pt-secret","code":"abc123","verify_url":"http://{addr}/auth/cli/abc123","expires_at":"2030-01-01T00:00:00Z"}}"#
                    ),
                )
            } else if req.starts_with("GET /api/v1/cli-auth/poll/sess-1") {
                assert!(
                    req.contains("x-vesper-poll-token: pt-secret")
                        || req.contains("X-Vesper-Poll-Token: pt-secret"),
                    "missing poll token header: {req}"
                );
                let c = poll_count_srv.fetch_add(1, Ordering::SeqCst);
                if c == 0 {
                    ("200 OK", r#"{"status":"pending"}"#.to_string())
                } else {
                    (
                        "200 OK",
                        r#"{"status":"approved","device_id":"dev-42","device_name":"liam-nixos","device_token":"vcd_minted_123","host_name":"vesper-box"}"#.to_string(),
                    )
                }
            } else {
                ("404 Not Found", r#"{"error":"not found"}"#.to_string())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    let mut seen_url = String::new();
    let profile = browser_link_login(
        &format!("http://{addr}"),
        "liam-nixos",
        "tui",
        Duration::from_millis(10),
        Duration::from_secs(5),
        |started| {
            seen_url = started.verify_url.clone();
        },
    )
    .await
    .unwrap();

    server.await.unwrap();
    assert!(seen_url.contains("/auth/cli/abc123"));
    assert_eq!(poll_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        profile.auth,
        AuthConfig::Bearer {
            token: "vcd_minted_123".to_string()
        }
    );
    assert_eq!(profile.device_id.as_deref(), Some("dev-42"));
}

#[tokio::test]
async fn companion_pair_and_openapi_operation_call() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let (status, body) = if req.starts_with("POST /api/v1/companion/pair") {
                (
                    "201 Created",
                    r#"{"device_id":"dev-9","device_name":"macbook","device_token":"vcd_pair_999","host_name":"vesper"}"#,
                )
            } else if req.starts_with("GET /api/v1/inbox") {
                assert!(
                    req.contains("authorization: Bearer vcd_pair_999")
                        || req.contains("Authorization: Bearer vcd_pair_999"),
                    "missing bearer header: {req}"
                );
                ("200 OK", r#"{"items":[]}"#)
            } else {
                ("404 Not Found", r#"{"error":"not found"}"#)
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        }
    });

    let profile = companion_pair(
        &format!("http://{addr}"),
        "vcp_code123",
        "macbook",
        "tui",
        None,
    )
    .await
    .unwrap();
    let client = VesperHttpClient::from_profile(&profile).unwrap();
    let val: serde_json::Value = client
        .call_operation(ApiOperationId::ListInbox, &[], &[], Option::<&()>::None)
        .await
        .unwrap();
    assert_eq!(val["items"], serde_json::json!([]));
    server.await.unwrap();
}

#[tokio::test]
async fn sse_stream_receives_events_and_reconnects_with_last_event_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // First connection: send event with id: 42 and close.
        let (mut sock1, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let _ = sock1.read(&mut buf).await.unwrap();
        let body1 = "id: 42\ndata: {\"type\":\"run.updated\",\"ids\":[\"run-1\"]}\n\n";
        let resp1 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body1}"
        );
        sock1.write_all(resp1.as_bytes()).await.unwrap();
        drop(sock1);

        // Second connection: assert Last-Event-ID: 42 header and send second event.
        let (mut sock2, _) = listener.accept().await.unwrap();
        let n = sock2.read(&mut buf).await.unwrap();
        let req2 = String::from_utf8_lossy(&buf[..n]);
        assert!(
            req2.contains("last-event-id: 42") || req2.contains("Last-Event-ID: 42"),
            "missing Last-Event-ID on reconnect: {req2}"
        );
        let body2 = "id: 43\ndata: {\"type\":\"chat.updated\",\"ids\":[\"chat-1\"]}\n\n";
        let resp2 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body2}"
        );
        sock2.write_all(resp2.as_bytes()).await.unwrap();
    });

    let client = VesperHttpClient::new(format!("http://{addr}"), None).unwrap();
    let mut handle = spawn_sse_stream(
        client,
        SseConfig {
            base_delay_ms: 20,
            max_delay_ms: 50,
            jitter_pct: 0,
            ..SseConfig::default()
        },
    );

    assert!(matches!(
        handle.recv().await,
        Some(SseEvent::Connected { reconnected: false })
    ));
    match handle.recv().await {
        Some(SseEvent::Server(ev)) => {
            assert_eq!(ev.event_type, "run.updated");
            assert_eq!(ev.ids, vec!["run-1"]);
        }
        other => panic!("expected first server event, got {other:?}"),
    }
    assert!(matches!(
        handle.recv().await,
        Some(SseEvent::Disconnected { .. })
    ));
    assert!(matches!(
        handle.recv().await,
        Some(SseEvent::Connected { reconnected: true })
    ));
    match handle.recv().await {
        Some(SseEvent::Server(ev)) => {
            assert_eq!(ev.event_type, "chat.updated");
            assert_eq!(ev.ids, vec!["chat-1"]);
        }
        other => panic!("expected second server event, got {other:?}"),
    }
    handle.stop();
    server.await.unwrap();
}
