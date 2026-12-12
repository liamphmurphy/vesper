use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::ws::{Message as AxumWsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::SinkExt as _;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, mpsc};
use tokio_util::sync::CancellationToken;
use vesper_proto::local_runner::{LocalPolicyMode, LocalTurnEvent, LocalTurnUsage};
use vesper_proto::runner_node::{
    AttachmentDigest, ClientFrame, NodeAdminState, PreparedCredentialBundle, PreparedTurnSpec,
    RUNNER_NODE_ENROLL_PATH, RUNNER_NODE_PROTOCOL_VERSION, RUNNER_NODE_WS_PATH, RulesFileSpec,
    ServerFrame, TunnelDataHeader, TunnelOpen, TunnelProtocol,
};

use crate::blobs::{NodeCasBlobClient, NodeCasBlobConfig};
use crate::credentials::{ZeroizingCredentialGuard, open_readonly};
use crate::enroll::{
    EnrollNodeRequest, NODE_KEY_FILENAME, NODE_METADATA_FILENAME, enroll_node,
    load_node_credentials, request_node_drain,
};
use crate::error::NodeError;
use crate::link::{
    BoxTurnFuture, NodeLinkClient, NodeLinkConfig, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement, decode_tunnel_binary_frame,
    encode_tunnel_binary_frame,
};

#[test]
fn cargo_manifest_enforces_zero_sqlx_and_zero_vesper_db() {
    let manifest_raw = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    assert!(!manifest_raw.is_empty(), "Cargo.toml must not be empty");

    // Strip pure comment lines and the human-readable `[package] description = ...`
    // field, then assert `sqlx` and `vesper-db` do not appear anywhere in any
    // dependency, dev-dependency, build-dependency, feature, or target table!
    let mut non_description_lines = Vec::new();
    for line in manifest_raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.starts_with("description") {
            continue;
        }
        non_description_lines.push(trimmed);
    }
    let inspectable = non_description_lines.join("\n").to_ascii_lowercase();
    assert!(
        !inspectable.contains("sqlx"),
        "vesper-node Cargo.toml must NEVER reference sqlx:\n{inspectable}"
    );
    assert!(
        !inspectable.contains("vesper-db") && !inspectable.contains("vesper_db"),
        "vesper-node Cargo.toml must NEVER reference vesper-db:\n{inspectable}"
    );
}

#[test]
fn zeroizing_credential_guard_enforces_permissions_and_zeroes_bytes_on_drop() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws_dir = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("mkdir workspace");

    let mut turn_env = BTreeMap::new();
    turn_env.insert("BASE_VAR".to_string(), "keep-me".to_string());
    turn_env.insert("OVERRIDE_ME".to_string(), "old".to_string());

    let mut cred_env = BTreeMap::new();
    cred_env.insert("OVERRIDE_ME".to_string(), "ephemeral-secret".to_string());
    cred_env.insert(
        "GITHUB_TOKEN".to_string(),
        "ghs_top_secret_12345".to_string(),
    );

    let mut cred_files = BTreeMap::new();
    cred_files.insert(
        ".vesper-run/auth/profile.json".to_string(),
        r#"{"api_key":"sk-super-secret-value"}"#.to_string(),
    );

    let bundle = PreparedCredentialBundle {
        env: cred_env,
        files: cred_files,
        ssh_private_key: Some(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETKEYDATA\n-----END OPENSSH PRIVATE KEY-----"
                .to_string(),
        ),
        known_hosts: Some("github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAITestKey".to_string()),
        git_author_name: Some("Vesper Bot".to_string()),
        git_author_email: Some("bot@vesper.example".to_string()),
    };

    let guard = ZeroizingCredentialGuard::materialize_for_workspace(
        &tmp.path().join("scratch"),
        Some(&ws_dir),
        &turn_env,
        bundle,
    )
    .expect("materialize credentials");

    let scratch_dir = guard.scratch_dir().to_path_buf();
    let scratch_mode = std::fs::metadata(&scratch_dir)
        .expect("scratch metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(scratch_mode, 0o700, "scratch dir must be 0700");

    let ssh_path = guard
        .ssh_private_key_path()
        .expect("ssh key path")
        .to_path_buf();
    let kh_path = guard
        .known_hosts_path()
        .expect("known_hosts path")
        .to_path_buf();
    let ws_secret_file = ws_dir.join(".vesper-run/auth/profile.json");

    for secret_path in [&ssh_path, &kh_path, &ws_secret_file] {
        let meta = std::fs::metadata(secret_path).expect("secret file metadata");
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o600,
            "secret file {} must be 0600",
            secret_path.display()
        );
    }

    assert_eq!(
        guard.env().get("OVERRIDE_ME").map(String::as_str),
        Some("ephemeral-secret")
    );
    assert_eq!(
        guard.env().get("GIT_AUTHOR_NAME").map(String::as_str),
        Some("Vesper Bot")
    );
    assert!(
        guard.env().contains_key("GIT_SSH_COMMAND"),
        "GIT_SSH_COMMAND must be populated when ssh_private_key is present"
    );

    // Keep open file handles to verify underlying inode bytes are overwritten
    // with 0x00 before unlinking on Drop!
    let mut open_ssh_fd = open_readonly(&ssh_path).expect("open ssh key fd");
    let mut open_ws_fd = open_readonly(&ws_secret_file).expect("open ws profile fd");
    let ssh_len = open_ssh_fd.metadata().expect("fd meta").len() as usize;
    let ws_len = open_ws_fd.metadata().expect("fd meta").len() as usize;
    assert!(ssh_len > 20);
    assert!(ws_len > 10);

    let all_paths = guard.materialized_files().to_vec();
    drop(guard);

    for p in &all_paths {
        assert!(
            !p.exists(),
            "materialized secret {} must be unlinked",
            p.display()
        );
    }
    assert!(
        !scratch_dir.exists(),
        "per-turn scratch directory must be removed on Drop"
    );

    open_ssh_fd.seek(SeekFrom::Start(0)).expect("seek ssh fd");
    let mut scrubbed_ssh = Vec::new();
    open_ssh_fd
        .read_to_end(&mut scrubbed_ssh)
        .expect("read scrubbed ssh fd");
    assert_eq!(scrubbed_ssh.len(), ssh_len);
    assert!(
        scrubbed_ssh.iter().all(|&b| b == 0),
        "ssh_private_key bytes must be zeroed before unlink"
    );

    open_ws_fd.seek(SeekFrom::Start(0)).expect("seek ws fd");
    let mut scrubbed_ws = Vec::new();
    open_ws_fd
        .read_to_end(&mut scrubbed_ws)
        .expect("read scrubbed ws fd");
    assert_eq!(scrubbed_ws.len(), ws_len);
    assert!(
        scrubbed_ws.iter().all(|&b| b == 0),
        "workspace credential file bytes must be zeroed before unlink"
    );
}

#[test]
fn zeroizing_credential_guard_rejects_path_traversal() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut files = BTreeMap::new();
    files.insert("../escape.txt".to_string(), "nope".to_string());
    let bundle = PreparedCredentialBundle {
        files,
        ..PreparedCredentialBundle::default()
    };
    let err = ZeroizingCredentialGuard::materialize(tmp.path(), bundle)
        .expect_err("path traversal must fail");
    assert!(matches!(err, NodeError::InvalidInput(_)));
}

#[derive(Default)]
struct MockControlPlaneState {
    expected_enroll_token: String,
    issued_node_token: String,
    workspace_id: String,
    blobs: Mutex<HashMap<String, Vec<u8>>>,
    blob_get_counts: Mutex<HashMap<String, usize>>,
    drain_calls: AtomicUsize,
    ws_connections: AtomicUsize,
    first_batch_notify: Notify,
    second_conn_ready: Notify,
    allow_turn_finish: Notify,
    completed_frames: Mutex<Vec<ClientFrame>>,
    received_batches: Mutex<Vec<(usize, u64, Vec<LocalTurnEvent>)>>,
    tunnel_echo_payload: Mutex<Option<Vec<u8>>>,
    tunnel_done: Notify,
}

#[derive(Default, Deserialize)]
struct PutQuery {
    key: String,
    sha256: String,
}

fn check_bearer(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .is_some_and(|tok| tok.trim() == expected)
}

async fn mock_enroll_handler(
    State(st): State<Arc<MockControlPlaneState>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let body_tok = body
        .get("enrollment_token")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !check_bearer(&headers, &st.expected_enroll_token) || body_tok != st.expected_enroll_token {
        return (StatusCode::UNAUTHORIZED, "bad enroll token").into_response();
    }
    let node_id = body
        .get("node_id")
        .and_then(|v| v.as_str())
        .unwrap_or("node-test");
    axum::Json(serde_json::json!({
        "node_id": node_id,
        "workspace_id": st.workspace_id,
        "node_token": st.issued_node_token,
    }))
    .into_response()
}

async fn mock_blob_get_handler(
    State(st): State<Arc<MockControlPlaneState>>,
    AxumPath(target): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !check_bearer(&headers, &st.issued_node_token) {
        return (StatusCode::UNAUTHORIZED, "bad node token").into_response();
    }
    {
        let mut counts = st.blob_get_counts.lock().await;
        let entry = counts.entry(target.clone()).or_insert(0);
        *entry += 1;
    }
    let blobs = st.blobs.lock().await;
    match blobs.get(&target) {
        Some(bytes) => (StatusCode::OK, bytes.clone()).into_response(),
        None => (StatusCode::NOT_FOUND, "missing").into_response(),
    }
}

async fn mock_blob_put_handler(
    State(st): State<Arc<MockControlPlaneState>>,
    AxumPath(bucket): AxumPath<String>,
    Query(q): Query<PutQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !check_bearer(&headers, &st.issued_node_token) {
        return (StatusCode::UNAUTHORIZED, "bad node token").into_response();
    }
    if bucket.is_empty() || q.key.is_empty() {
        return (StatusCode::BAD_REQUEST, "missing bucket/key").into_response();
    }
    let actual_sha = hex::encode(Sha256::digest(&body));
    if actual_sha != q.sha256 {
        return (StatusCode::BAD_REQUEST, "sha256 mismatch").into_response();
    }
    st.blobs
        .lock()
        .await
        .insert(actual_sha.clone(), body.to_vec());
    (
        StatusCode::CREATED,
        axum::Json(serde_json::json!({
            "sha256": actual_sha,
            "content_type": "application/octet-stream",
            "size": body.len(),
        })),
    )
        .into_response()
}

async fn mock_drain_handler(
    State(st): State<Arc<MockControlPlaneState>>,
    AxumPath(node_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !check_bearer(&headers, &st.issued_node_token) {
        return (StatusCode::UNAUTHORIZED, "bad node token").into_response();
    }
    let call_idx = st.drain_calls.fetch_add(1, Ordering::SeqCst);
    // Simulate 1 active slot on the first poll, then 0 active slots on the second poll.
    let active_slots = usize::from(call_idx == 0);
    axum::Json(serde_json::json!({
        "node_id": node_id,
        "admin_state": "draining",
        "active_slots": active_slots,
    }))
    .into_response()
}

async fn mock_ws_handler(
    State(st): State<Arc<MockControlPlaneState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !check_bearer(&headers, &st.issued_node_token) {
        return (StatusCode::UNAUTHORIZED, "unauthorized ws").into_response();
    }
    let conn_num = st.ws_connections.fetch_add(1, Ordering::SeqCst) + 1;
    ws.on_upgrade(move |socket| handle_mock_ws_conn(st, conn_num, socket))
}

async fn handle_mock_ws_conn(
    st: Arc<MockControlPlaneState>,
    conn_num: usize,
    mut socket: WebSocket,
) {
    // 1. Expect NodeHello
    let Some(Ok(AxumWsMessage::Text(hello_txt))) = socket.recv().await else {
        return;
    };
    let hello: ClientFrame = serde_json::from_str(&hello_txt).expect("parse NodeHello");
    let (node_id, active_slots) = match hello {
        ClientFrame::NodeHello {
            protocol_version,
            node_id,
            active_slots,
            ..
        } => {
            assert_eq!(protocol_version, RUNNER_NODE_PROTOCOL_VERSION);
            (node_id, active_slots)
        }
        other => panic!("expected NodeHello, got {other:?}"),
    };

    // 2. Reply Welcome
    let welcome = ServerFrame::Welcome {
        protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
        node_id,
        workspace_id: st.workspace_id.clone(),
        admin_state: NodeAdminState::Active,
        heartbeat_interval_secs: 30,
        lease_ttl_secs: 45,
        server_time: "2026-12-12T09:30:00Z".to_string(),
    };
    if socket
        .send(AxumWsMessage::Text(
            serde_json::to_string(&welcome).expect("json").into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    if conn_num == 1 {
        assert_eq!(active_slots, 0);
        // Assign Turn 1
        let spec = PreparedTurnSpec {
            turn_id: "turn-e2e-1".to_string(),
            run_id: "run-e2e-1".to_string(),
            workspace_id: st.workspace_id.clone(),
            seq: 1,
            backend: "claude-code".to_string(),
            prompt: "Verify zero-DB reconnect replay".to_string(),
            checkpoint_branch: Some("vesper/checkpoints/run-e2e-1".to_string()),
            policy_mode: LocalPolicyMode::VmAuto,
            ..PreparedTurnSpec::default()
        };
        let assign = ServerFrame::AssignTurn {
            lease_id: "lease-e2e-1".to_string(),
            lease_ttl_secs: 45,
            spec: Box::new(spec),
        };
        socket
            .send(AxumWsMessage::Text(
                serde_json::to_string(&assign).expect("json").into(),
            ))
            .await
            .expect("send AssignTurn");

        // Wait for LeaseAccept and batch_seq == 1 TurnEvents, then INTENTIONALLY
        // drop the WebSocket without sending TurnEventsAck to test reconnect replay!
        while let Some(Ok(msg)) = socket.recv().await {
            if let AxumWsMessage::Text(txt) = msg {
                let frame: ClientFrame = serde_json::from_str(&txt).expect("client frame");
                if let ClientFrame::TurnEvents {
                    batch_seq, items, ..
                } = frame
                {
                    let evs: Vec<LocalTurnEvent> = items.into_iter().map(|i| i.event).collect();
                    st.received_batches
                        .lock()
                        .await
                        .push((conn_num, batch_seq, evs));
                    st.first_batch_notify.notify_waiters();
                    // Close socket abruptly without acknowledging batch_seq 1!
                    let _ = socket.close().await;
                    return;
                }
            }
        }
    } else {
        // Reconnected while turn-e2e-1 is still active!
        assert!(
            active_slots >= 1,
            "reconnected NodeHello must report active_slots >= 1, got {active_slots}"
        );
        st.second_conn_ready.notify_waiters();

        while let Some(Ok(msg)) = socket.recv().await {
            match msg {
                AxumWsMessage::Text(txt) => {
                    let frame: ClientFrame = serde_json::from_str(&txt).expect("client frame");
                    match &frame {
                        ClientFrame::TurnEvents {
                            turn_id,
                            batch_seq,
                            items,
                            ..
                        } => {
                            let evs: Vec<LocalTurnEvent> =
                                items.iter().map(|i| i.event.clone()).collect();
                            st.received_batches
                                .lock()
                                .await
                                .push((conn_num, *batch_seq, evs));
                            let ack = ServerFrame::TurnEventsAck {
                                turn_id: turn_id.clone(),
                                batch_seq: *batch_seq,
                                accepted: true,
                            };
                            let _ = socket
                                .send(AxumWsMessage::Text(
                                    serde_json::to_string(&ack).expect("json").into(),
                                ))
                                .await;
                            if *batch_seq == 1 {
                                // Unblock the executor to emit batch 2 and finish!
                                st.allow_turn_finish.notify_waiters();
                            }
                        }
                        ClientFrame::TurnCheckpoint { .. } => {
                            st.completed_frames.lock().await.push(frame);
                        }
                        ClientFrame::TurnComplete { .. } => {
                            st.completed_frames.lock().await.push(frame);
                        }
                        ClientFrame::TunnelOpenAck {
                            accepted: true,
                            tunnel_id,
                            ..
                        } => {
                            let payload = b"ping-over-reverse-tunnel";
                            let hdr = TunnelDataHeader {
                                tunnel_id: tunnel_id.clone(),
                                seq: 1,
                                byte_len: payload.len() as u32,
                                eof: true,
                            };
                            let bin = encode_tunnel_binary_frame(&hdr, payload).expect("encode");
                            let _ = socket.send(AxumWsMessage::Binary(bin.into())).await;
                        }
                        ClientFrame::TunnelClose(_) => {
                            st.tunnel_done.notify_waiters();
                        }
                        _ => {}
                    }
                }
                AxumWsMessage::Binary(bin) => {
                    let (hdr, bytes) = decode_tunnel_binary_frame(&bin).expect("decode binary");
                    if !bytes.is_empty() {
                        let mut guard = st.tunnel_echo_payload.lock().await;
                        let buf = guard.get_or_insert_with(Vec::new);
                        buf.extend_from_slice(&bytes);
                    }
                    if hdr.eof {
                        st.tunnel_done.notify_waiters();
                    }
                }
                _ => {}
            }
        }
    }
}

struct GatedMockExecutor {
    blobs: Arc<NodeCasBlobClient>,
    attachment: AttachmentDigest,
    data_dir: std::path::PathBuf,
    allow_finish: Arc<Notify>,
}

impl TurnExecutor for GatedMockExecutor {
    fn execute_turn<'a>(&'a self, ctx: TurnExecutionContext) -> BoxTurnFuture<'a> {
        Box::pin(async move {
            let ws_dir = self.data_dir.join("workspaces").join(&ctx.spec.run_id);
            tokio::fs::create_dir_all(&ws_dir).await?;

            // Fetch attachment twice across the turn to verify local SHA-256 disk cache reuse!
            let path1 = self
                .blobs
                .materialize_attachment(&ws_dir, &self.attachment)
                .await?;
            let path2 = self
                .blobs
                .materialize_attachment(&ws_dir, &self.attachment)
                .await?;
            assert_eq!(path1, path2);

            let _ = ctx.event_tx.send(LocalTurnEvent::TextDelta {
                delta: "batch-1-before-disconnect".to_string(),
            });

            // Wait until mock server disconnects conn 1, reconnects conn 2, and acks replayed batch 1!
            self.allow_finish.notified().await;

            let _ = ctx.event_tx.send(LocalTurnEvent::TextDelta {
                delta: "batch-2-after-reconnect".to_string(),
            });

            Ok(TurnSettlement {
                session_id: Some("sess-zero-db-1".to_string()),
                exit_code: Some(0),
                usage: LocalTurnUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: 25,
                    cache_write_tokens: 0,
                    cost_usd: 0.005,
                },
                final_text: "Zero-DB turn settled cleanly.".to_string(),
                checkpoint_branch: ctx.spec.checkpoint_branch,
                commit_sha: Some("abcdef1234567890".to_string()),
                checkpoint_error: None,
                error: None,
            })
        })
    }
}

#[tokio::test]
async fn enroll_cas_cache_and_ws_reconnect_replay_end_to_end() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("runner-data");

    let enroll_token = "vre_test_one_time_code_123456";
    let issued_node_token = "vrn_test_node_credential_abcdef";

    let blob_payload = b"immutable-cas-attachment-bytes-v1".to_vec();
    let blob_sha = hex::encode(Sha256::digest(&blob_payload));

    let cp_state = Arc::new(MockControlPlaneState {
        expected_enroll_token: enroll_token.to_string(),
        issued_node_token: issued_node_token.to_string(),
        workspace_id: "ws-zero-db-01".to_string(),
        ..MockControlPlaneState::default()
    });
    cp_state
        .blobs
        .lock()
        .await
        .insert(blob_sha.clone(), blob_payload.clone());

    let app = Router::new()
        .route(RUNNER_NODE_ENROLL_PATH, post(mock_enroll_handler))
        .route(RUNNER_NODE_WS_PATH, get(mock_ws_handler))
        .route(
            "/api/v1/runner-nodes/blobs/{target}",
            get(mock_blob_get_handler).put(mock_blob_put_handler),
        )
        .route(
            "/api/v1/runner-nodes/{node_id}/drain",
            post(mock_drain_handler),
        )
        .with_state(Arc::clone(&cp_state));

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock cp");
    let addr = listener.local_addr().expect("local addr");
    let server_url = format!("http://{addr}");

    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Test `enroll_node` + atomic `0600` `node.key` and `node.json` persistence
    let mut enroll_req = EnrollNodeRequest::detect(&data_dir);
    enroll_req.node_id = "node-e2e-alpha".to_string();
    enroll_req.name = "Alpha Runner".to_string();
    enroll_req.slot_limit = 2;

    let creds = enroll_node(&server_url, enroll_token, &enroll_req)
        .await
        .expect("enroll_node");
    assert_eq!(creds.node_id, "node-e2e-alpha");
    assert_eq!(creds.workspace_id, "ws-zero-db-01");
    assert_eq!(creds.node_token, issued_node_token);

    let key_meta = std::fs::metadata(data_dir.join(NODE_KEY_FILENAME)).expect("node.key meta");
    assert_eq!(key_meta.permissions().mode() & 0o777, 0o600);
    let json_meta =
        std::fs::metadata(data_dir.join(NODE_METADATA_FILENAME)).expect("node.json meta");
    assert_eq!(json_meta.permissions().mode() & 0o777, 0o600);

    let loaded = load_node_credentials(&data_dir)
        .await
        .expect("load_node_credentials");
    assert_eq!(loaded, creds);

    // 2. Test `NodeCasBlobClient` download, `<data_dir>/cas/<sha[..2]>/<sha>` layout,
    //    digest mismatch rejection, zero-network cache hit, and streaming PUT upload!
    let blob_client = Arc::new(
        NodeCasBlobClient::new(NodeCasBlobConfig::new(
            &data_dir,
            &server_url,
            &creds.node_token,
        ))
        .expect("blob client"),
    );

    let uploaded = blob_client
        .upload_bytes(
            "artifacts",
            "runs/run-e2e-1/output.txt",
            Bytes::from_static(b"uploaded-from-runner-node"),
            "text/plain",
        )
        .await
        .expect("streaming PUT upload");
    assert_eq!(
        uploaded.sha256,
        hex::encode(Sha256::digest(b"uploaded-from-runner-node"))
    );

    // Corrupt blob registered under a mismatched SHA key must fail closed!
    let fake_sha = "f".repeat(64);
    cp_state
        .blobs
        .lock()
        .await
        .insert(fake_sha.clone(), b"corrupted-bytes".to_vec());
    let mismatch_err = blob_client
        .ensure_cached(&fake_sha)
        .await
        .expect_err("corrupted blob must fail digest verification");
    assert!(matches!(mismatch_err, NodeError::DigestMismatch { .. }));
    assert!(
        !blob_client
            .cached_blob_path(&fake_sha)
            .expect("path")
            .exists(),
        "corrupted download must never be committed to CAS cache"
    );

    // 3. Test `NodeLinkClient` connect -> `AssignTurn` -> live `TurnEvents` ->
    //    WS disconnect -> automatic reconnect + unacked `TurnEvents` replay ->
    //    `TurnCheckpoint` + `TurnComplete`!
    let allow_finish = Arc::new(Notify::new());
    let allow_finish_cp = Arc::clone(&allow_finish);
    let cp_notify_task = {
        let st = Arc::clone(&cp_state);
        tokio::spawn(async move {
            st.allow_turn_finish.notified().await;
            allow_finish_cp.notify_waiters();
        })
    };

    let attachment = AttachmentDigest {
        attachment_id: "att-1".to_string(),
        filename: "context.bin".to_string(),
        disk_path: ".vesper-run/attachments/context.bin".to_string(),
        content_type: "application/octet-stream".to_string(),
        size_bytes: blob_payload.len() as u64,
        sha256: blob_sha.clone(),
        download_url: None,
    };

    let executor = Arc::new(GatedMockExecutor {
        blobs: Arc::clone(&blob_client),
        attachment,
        data_dir: data_dir.clone(),
        allow_finish,
    });

    let link_cfg = NodeLinkConfig::new(&server_url, &creds.node_token, &creds.node_id)
        .with_slot_limit(2)
        .with_reconnect_delay(Duration::from_millis(25), Duration::from_millis(100));
    let link_client = Arc::new(NodeLinkClient::new(link_cfg, executor).expect("link client"));

    let shutdown = CancellationToken::new();
    let link_shutdown = shutdown.clone();
    let link_run = {
        let client = Arc::clone(&link_client);
        tokio::spawn(async move { client.run_until_shutdown(link_shutdown).await })
    };

    // Wait until TurnCheckpoint and TurnComplete arrive on the reconnected WS session!
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if cp_state.completed_frames.lock().await.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("turn must settle across WebSocket disconnect/reconnect");

    // Verify CAS cache path `<data_dir>/cas/<sha[..2]>/<sha>` and single network GET!
    let expected_cas_file = data_dir.join("cas").join(&blob_sha[..2]).join(&blob_sha);
    assert!(
        expected_cas_file.is_file(),
        "expected CAS cache file at {}",
        expected_cas_file.display()
    );
    let get_counts = cp_state.blob_get_counts.lock().await;
    assert_eq!(
        get_counts.get(&blob_sha).copied(),
        Some(1),
        "expected exactly 1 network GET for cached SHA-256 across two materializations"
    );
    drop(get_counts);
    assert!(blob_client.cache_hits() >= 1);

    // Verify batch_seq == 1 was sent on connection 1 AND automatically replayed on connection 2!
    let batches = cp_state.received_batches.lock().await.clone();
    let conn1_b1 = batches.iter().any(|(c, seq, _)| *c == 1 && *seq == 1);
    let conn2_b1_replayed = batches.iter().any(|(c, seq, _)| *c == 2 && *seq == 1);
    let conn2_b2 = batches.iter().any(|(c, seq, _)| *c == 2 && *seq == 2);
    assert!(
        conn1_b1,
        "batch 1 should be sent on connection 1: {batches:?}"
    );
    assert!(
        conn2_b1_replayed,
        "unacked batch 1 must be replayed automatically on connection 2: {batches:?}"
    );
    assert!(
        conn2_b2,
        "batch 2 should be delivered monotonically on connection 2: {batches:?}"
    );

    let completed = cp_state.completed_frames.lock().await.clone();
    assert!(matches!(completed[0], ClientFrame::TurnCheckpoint { .. }));
    match &completed[1] {
        ClientFrame::TurnComplete {
            turn_id,
            session_id,
            exit_code,
            final_text,
            error,
            ..
        } => {
            assert_eq!(turn_id, "turn-e2e-1");
            assert_eq!(session_id.as_deref(), Some("sess-zero-db-1"));
            assert_eq!(*exit_code, Some(0));
            assert_eq!(final_text, "Zero-DB turn settled cleanly.");
            assert!(error.is_none());
        }
        other => panic!("expected TurnComplete second, got {other:?}"),
    }

    // 4. Verify `wait_for_node_drained` / `request_node_drain` HTTP contract
    let drain_first = request_node_drain(&server_url, &creds.node_token, &creds.node_id)
        .await
        .expect("drain call 1");
    assert_eq!(drain_first.admin_state, NodeAdminState::Draining);
    assert_eq!(drain_first.active_slots, 1);

    let drain_second = request_node_drain(&server_url, &creds.node_token, &creds.node_id)
        .await
        .expect("drain call 2");
    assert_eq!(drain_second.active_slots, 0);

    shutdown.cancel();
    let _ = cp_notify_task.await;
    link_run
        .await
        .expect("join link task")
        .expect("clean shutdown");
    server_task.abort();
}

#[tokio::test]
async fn process_turn_executor_and_reverse_loopback_tunnel_work() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("proc-data");

    // 1. Test `ProcessTurnExecutor` materializing RulesFileSpec + credentials and streaming output
    let exec_cfg = ProcessTurnExecutorConfig::from_env(&data_dir).with_custom_command(vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "cat AGENTS.md && printf 'SECRET=%s\\n' \"$EPHEMERAL_KEY\"".to_string(),
    ]);
    let executor = ProcessTurnExecutor::new(exec_cfg, None);

    let mut cred_env = BTreeMap::new();
    cred_env.insert("EPHEMERAL_KEY".to_string(), "val-42".to_string());
    let mut cred_files = BTreeMap::new();
    cred_files.insert(".secret-tok".to_string(), "transient-secret".to_string());

    let spec = PreparedTurnSpec {
        turn_id: "turn-proc-1".to_string(),
        run_id: "run-proc-1".to_string(),
        backend: "command".to_string(),
        prompt: "hello".to_string(),
        rules_files: vec![RulesFileSpec {
            path: "AGENTS.md".into(),
            content: "RULE-OK\n".into(),
            executable: false,
        }],
        credentials: PreparedCredentialBundle {
            env: cred_env,
            files: cred_files,
            ..PreparedCredentialBundle::default()
        },
        ..PreparedTurnSpec::default()
    };

    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let settlement = executor
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-proc-1".to_string(),
            spec,
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await
        .expect("execute_turn");

    assert_eq!(settlement.exit_code, Some(0));
    assert!(settlement.error.is_none());
    assert!(settlement.final_text.contains("RULE-OK"));
    assert!(settlement.final_text.contains("SECRET=val-42"));

    let ws_dir = executor
        .workspace_dir_for_run("run-proc-1")
        .expect("ws_dir");
    assert!(ws_dir.join("AGENTS.md").is_file());
    assert!(
        !ws_dir.join(".secret-tok").exists(),
        "ephemeral credential file in workspace must be scrubbed & unlinked after turn"
    );

    let mut saw_ready = false;
    while let Ok(ev) = event_rx.try_recv() {
        if matches!(ev, LocalTurnEvent::Lifecycle { ref state, .. } if state == "workspace_ready") {
            saw_ready = true;
        }
    }
    assert!(saw_ready);

    // 2. Test reverse loopback TCP tunnel over `NodeLinkClient` + SSRF non-loopback rejection!
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
    let echo_port = echo_listener.local_addr().expect("echo addr").port();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = echo_listener.accept().await {
            let mut buf = Vec::new();
            let _ = sock.read_to_end(&mut buf).await;
            let _ = sock.write_all(&buf).await;
            let _ = sock.shutdown().await;
        }
    });

    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<(bool, Vec<u8>)>();
    let ws_app = Router::new().route(
        RUNNER_NODE_WS_PATH,
        get(move |ws: WebSocketUpgrade| {
            let tx = done_tx.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let _ = socket.recv().await; // NodeHello
                    let welcome = ServerFrame::Welcome {
                        protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                        node_id: "node-tun".into(),
                        workspace_id: "ws-1".into(),
                        admin_state: NodeAdminState::Active,
                        heartbeat_interval_secs: 60,
                        lease_ttl_secs: 90,
                        server_time: "2026-12-12T09:30:00Z".into(),
                    };
                    let _ = socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&welcome).expect("json").into(),
                        ))
                        .await;

                    // First verify non-loopback target_host is rejected!
                    let bad_open = ServerFrame::TunnelOpen(TunnelOpen {
                        tunnel_id: "tun-ssrf".into(),
                        workload_id: None,
                        run_id: None,
                        protocol: TunnelProtocol::Tcp,
                        target_host: "169.254.169.254".into(),
                        target_port: 80,
                        path: None,
                    });
                    let _ = socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&bad_open).expect("json").into(),
                        ))
                        .await;

                    let mut ssrf_rejected = false;
                    if let Some(Ok(AxumWsMessage::Text(txt))) = socket.recv().await
                        && let Ok(ClientFrame::TunnelOpenAck { accepted, .. }) =
                            serde_json::from_str(&txt)
                    {
                        ssrf_rejected = !accepted;
                    }

                    // Now open valid loopback tunnel and stream binary TunnelDataHeader!
                    let good_open = ServerFrame::TunnelOpen(TunnelOpen {
                        tunnel_id: "tun-echo".into(),
                        workload_id: None,
                        run_id: None,
                        protocol: TunnelProtocol::Tcp,
                        target_host: "127.0.0.1".into(),
                        target_port: echo_port,
                        path: None,
                    });
                    let _ = socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&good_open).expect("json").into(),
                        ))
                        .await;

                    let mut echoed = Vec::new();
                    while let Some(Ok(msg)) = socket.recv().await {
                        match msg {
                            AxumWsMessage::Text(txt) => {
                                if let Ok(frame) = serde_json::from_str::<ClientFrame>(&txt) {
                                    match frame {
                                        ClientFrame::TunnelOpenAck {
                                            tunnel_id,
                                            accepted: true,
                                            ..
                                        } if tunnel_id == "tun-echo" => {
                                            let body = b"hello-loopback-tunnel";
                                            let hdr = TunnelDataHeader {
                                                tunnel_id,
                                                seq: 1,
                                                byte_len: body.len() as u32,
                                                eof: true,
                                            };
                                            // Exercise newline-delimited JSON binary framing too!
                                            let mut raw = serde_json::to_vec(&hdr).expect("hdr");
                                            raw.push(b'\n');
                                            raw.extend_from_slice(body);
                                            let _ = socket
                                                .send(AxumWsMessage::Binary(raw.into()))
                                                .await;
                                        }
                                        ClientFrame::TunnelClose(c)
                                            if c.tunnel_id == "tun-echo" =>
                                        {
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            AxumWsMessage::Binary(bin) => {
                                let (_hdr, payload) =
                                    decode_tunnel_binary_frame(&bin).expect("decode");
                                echoed.extend_from_slice(&payload);
                            }
                            _ => {}
                        }
                    }
                    let _ = tx.send((ssrf_rejected, echoed));
                })
            }
        }),
    );

    let cp_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind cp");
    let cp_url = format!("http://{}", cp_listener.local_addr().expect("addr"));
    let cp_task = tokio::spawn(async move {
        let _ = axum::serve(cp_listener, ws_app).await;
    });

    let client = NodeLinkClient::new(
        NodeLinkConfig::new(&cp_url, "vrn_tunnel_test_token", "node-tun"),
        Arc::new(executor),
    )
    .expect("node link client");
    let shutdown = CancellationToken::new();
    let run_shutdown = shutdown.clone();
    let client_task = tokio::spawn(async move { client.run_until_shutdown(run_shutdown).await });

    let (ssrf_rejected, echoed) = tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
        .await
        .expect("tunnel timeout")
        .expect("tunnel result");
    assert!(ssrf_rejected, "non-loopback target_host must be rejected");
    assert_eq!(echoed, b"hello-loopback-tunnel");

    shutdown.cancel();
    client_task.await.expect("join").expect("shutdown");
    cp_task.abort();
}
