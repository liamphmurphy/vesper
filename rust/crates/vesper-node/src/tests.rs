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
use vesper_node_proto::{
    AttachmentDigest, ClientFrame, NodeAdminState, NodePowerState, PreparedCredentialBundle,
    PreparedTurnSpec, RUNNER_NODE_ENROLL_PATH, RUNNER_NODE_PROTOCOL_VERSION, RUNNER_NODE_WS_PATH,
    RepoCheckoutSpec, RulesFileSpec, ServerFrame, TunnelDataHeader, TunnelOpen, TunnelProtocol,
    TurnJobKind, TurnJobRequest, TurnJobResult, WorkloadAction, WorkloadKind, WorkloadSpec,
    WorkloadState,
};
use vesper_node_proto::{RunnerPolicyMode, RunnerTurnEvent, RunnerTurnUsage};

use crate::blobs::{NodeCasBlobClient, NodeCasBlobConfig};
use crate::credentials::{ZeroizingCredentialGuard, open_readonly};
use crate::enroll::{
    EnrollNodeRequest, NODE_KEY_FILENAME, NODE_METADATA_FILENAME, enroll_node,
    load_node_credentials, request_node_drain,
};
use crate::error::NodeError;
use crate::executor::NodeSandboxMode;
use crate::link::{
    BoxTurnFuture, NodeLinkClient, NodeLinkConfig, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement, decode_tunnel_binary_frame,
    detect_host_power_state, encode_tunnel_binary_frame, parse_pmset_batt_output,
    probe_sysfs_power_supply,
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
        "test-github-token-12345".to_string(),
    );

    let mut cred_files = BTreeMap::new();
    cred_files.insert(
        ".vesper-run/auth/profile.json".to_string(),
        r#"{"api_key":"test-profile-secret-value"}"#.to_string(),
    );

    let bundle = PreparedCredentialBundle {
        env: cred_env,
        files: cred_files,
        ssh_private_key: Some("mock-openssh-key-fixture-bytes-for-zeroization-test\n".to_string()),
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

/// A warm-session turn's SSH key lives outside the turn's scratch dir, is
/// shared with the chat's next turn while anything holds it, gets new files
/// when it changes, and is zeroed and removed once nothing holds it.
#[test]
fn warm_session_ssh_key_outlives_the_turn_only_while_held() {
    use crate::credentials::SessionSshRegistry;

    let tmp = tempfile::tempdir().expect("tempdir");
    let scratch_root = tmp.path().join("scratch");
    let registry = SessionSshRegistry::default();
    let bundle = |key: &str| PreparedCredentialBundle {
        ssh_private_key: Some(key.to_string()),
        known_hosts: Some("github.com ssh-ed25519 AAAAfixture\n".to_string()),
        ..Default::default()
    };
    let turn = |key: &str| {
        ZeroizingCredentialGuard::materialize_for_warm_session(
            &scratch_root,
            None,
            &BTreeMap::new(),
            bundle(key),
            &registry,
            "run-1",
        )
        .expect("materialize")
    };

    let first = turn("warm-key-one");
    let ssh = Arc::clone(first.session_ssh().expect("session ssh files"));
    let key_path = first.ssh_private_key_path().expect("key").to_path_buf();
    assert!(key_path.starts_with(ssh.dir()));
    assert!(!key_path.starts_with(first.scratch_dir()));
    assert!(first.known_hosts_path().expect("kh").starts_with(ssh.dir()));
    let ssh_cmd = first.env()["GIT_SSH_COMMAND"].clone();
    assert!(ssh_cmd.contains("StrictHostKeyChecking=yes"), "{ssh_cmd}");
    assert!(
        first
            .secret_file_contents()
            .iter()
            .any(|c| c == "warm-key-one"),
        "the key is still redacted"
    );
    drop(first);
    assert_eq!(
        std::fs::read_to_string(&key_path).expect("held key survives the turn"),
        "warm-key-one\n"
    );

    // The next turn with the same key names the same path.
    let second = turn("warm-key-one");
    assert_eq!(second.env()["GIT_SSH_COMMAND"], ssh_cmd);
    drop(second);

    // A changed key gets new files; the old ones stay only while held.
    let rotated = turn("warm-key-two");
    let rotated_key = rotated.ssh_private_key_path().expect("key").to_path_buf();
    assert_ne!(rotated_key, key_path);
    assert_ne!(rotated.env()["GIT_SSH_COMMAND"], ssh_cmd);
    assert!(key_path.exists());
    drop(ssh);
    assert!(!key_path.exists(), "released when the warm session lets go");
    drop(rotated);
    let left: Vec<_> = std::fs::read_dir(&scratch_root)
        .expect("scratch root")
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn credential_guard_git_ssh_command_handles_spaces_in_scratch_path() {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    // Mirrors macOS `~/Library/Application Support/vesper-desktop/host-node/scratch`.
    let scratch_root = tmp
        .path()
        .join("Application Support/vesper-desktop/scratch");
    let bundle = PreparedCredentialBundle {
        ssh_private_key: Some("mock-openssh-key-fixture\n".to_string()),
        known_hosts: Some(
            "127.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n"
                .to_string(),
        ),
        ..Default::default()
    };

    let guard = ZeroizingCredentialGuard::materialize_for_workspace(
        &scratch_root,
        None,
        &BTreeMap::new(),
        bundle,
    )
    .expect("materialize credentials under path with spaces");
    let ssh_cmd = guard
        .env()
        .get("GIT_SSH_COMMAND")
        .expect("GIT_SSH_COMMAND set")
        .clone();
    let kh_path = guard
        .known_hosts_path()
        .expect("known_hosts path")
        .to_path_buf();

    // OpenSSH splits `UserKnownHostsFile` on whitespace unless the path is
    // double-quoted inside the `-o` argument. Prove at the real `ssh` boundary
    // using an offline localhost banner listener (no network).
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback ssh banner");
    let port = listener.local_addr().expect("local addr").port();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"SSH-2.0-OpenSSH_9.0\r\n");
            let _ = stream.flush();
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf);
        }
    });

    let full_cmd = format!(
        "{ssh_cmd} -F /dev/null -v -p {port} -o BatchMode=yes -o GlobalKnownHostsFile=none 127.0.0.1"
    );
    let out = Command::new("sh")
        .args(["-c", &full_cmd])
        .output()
        .expect("invoke sh -c GIT_SSH_COMMAND");
    // Unblock `accept()` if `ssh` exited before connecting.
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    let _ = server.join();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Authenticating to 127.0.0.1"),
        "expected ssh to reach host-key loading for GIT_SSH_COMMAND={ssh_cmd:?}:\n{stderr}"
    );
    assert!(
        !stderr.contains("Warning: Identity file"),
        "OpenSSH split identity file path via GIT_SSH_COMMAND={ssh_cmd:?}:\n{stderr}"
    );
    let failed_user_kh: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("load_hostkeys: fopen"))
        .collect();
    assert!(
        failed_user_kh.is_empty(),
        "OpenSSH failed to open UserKnownHostsFile {} via GIT_SSH_COMMAND={ssh_cmd:?}:\n{}",
        kh_path.display(),
        failed_user_kh.join("\n")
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
    received_batches: Mutex<Vec<(usize, u64, Vec<RunnerTurnEvent>)>>,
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
    if body.get("enrollment_token").is_some() && body.get("token").is_some() {
        return (
            StatusCode::BAD_REQUEST,
            "duplicate field `enrollment_token`",
        )
            .into_response();
    }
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
        features: Vec::new(),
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
            policy_mode: RunnerPolicyMode::VmAuto,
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
                    let evs: Vec<RunnerTurnEvent> = items.into_iter().map(|i| i.event).collect();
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
                            let evs: Vec<RunnerTurnEvent> =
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

            let _ = ctx.event_tx.send(RunnerTurnEvent::TextDelta {
                delta: "batch-1-before-disconnect".to_string(),
            });

            // Wait until mock server disconnects conn 1, reconnects conn 2, and acks replayed batch 1!
            self.allow_finish.notified().await;

            let _ = ctx.event_tx.send(RunnerTurnEvent::TextDelta {
                delta: "batch-2-after-reconnect".to_string(),
            });

            Ok(TurnSettlement {
                session_id: Some("sess-zero-db-1".to_string()),
                exit_code: Some(0),
                usage: RunnerTurnUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: 25,
                    cache_write_tokens: 0,
                    cost_usd: 0.005,
                    context_tokens: 0,
                },
                final_text: "Zero-DB turn settled cleanly.".to_string(),
                checkpoint_branch: ctx.spec.checkpoint_branch,
                commit_sha: Some("abcdef1234567890".to_string()),
                checkpoint_error: None,
                error: None,
                refreshed_logins: vec![vesper_node_proto::RefreshedLogin {
                    harness: "claude-code".to_string(),
                    scope: "ws-1".to_string(),
                    login: "rotated-login".to_string(),
                }],
            })
        })
    }
}

#[tokio::test]
async fn enroll_cas_cache_and_ws_reconnect_replay_end_to_end() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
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
            refreshed_logins,
            ..
        } => {
            assert_eq!(turn_id, "turn-e2e-1");
            // A login the VM rotated rides the settlement back.
            assert_eq!(refreshed_logins.len(), 1);
            assert_eq!(refreshed_logins[0].login, "rotated-login");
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
    let _env_guard = ENV_TEST_RWLOCK.read().await;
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
    // Credential env values are redacted from everything read back from
    // the agent, custom commands included.
    assert!(settlement.final_text.contains("SECRET=[redacted]"));
    assert!(!settlement.final_text.contains("val-42"));

    let ws_dir = executor
        .workspace_dir_for_run("run-proc-1")
        .expect("ws_dir");
    assert!(ws_dir.join("AGENTS.md").is_file());
    assert!(
        !ws_dir.join(".secret-tok").exists(),
        "ephemeral credential file in workspace must be scrubbed & unlinked after turn"
    );

    let mut saw_ready = false;
    let mut timings = Vec::new();
    while let Ok(ev) = event_rx.try_recv() {
        if matches!(ev, RunnerTurnEvent::Lifecycle { ref state, .. } if state == "workspace_ready")
        {
            saw_ready = true;
        }
        if let RunnerTurnEvent::RunEvent {
            event_type,
            payload,
        } = ev
            && event_type == "lifecycle"
            && payload["state"] == vesper_node_proto::TURN_TIMING_STATE
        {
            timings.push(payload);
        }
    }
    assert!(saw_ready);
    assert_eq!(timings.len(), 1, "one turn_timing event per main turn");
    let timing = &timings[0];
    for stage in ["workspace_ms", "setup_ms", "harness_ms", "node_total_ms"] {
        assert!(timing[stage].is_u64(), "{stage} is measured: {timing}");
    }
    assert!(
        timing["node_total_ms"].as_u64() >= timing["setup_ms"].as_u64(),
        "the stages fit inside the total: {timing}"
    );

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
                        features: Vec::new(),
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

static ENV_TEST_RWLOCK: std::sync::LazyLock<tokio::sync::RwLock<()>> =
    std::sync::LazyLock::new(|| tokio::sync::RwLock::new(()));

fn git_sync(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("spawn git in test");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn create_bare_remote_with_seed_commit(base: &std::path::Path) -> (std::path::PathBuf, String) {
    let bare = base.join("origin.git");
    std::fs::create_dir_all(&bare).expect("mkdir bare");
    git_sync(&bare, &["init", "--bare"]);

    let seed = base.join("seed");
    std::fs::create_dir_all(seed.join("src")).expect("mkdir seed/src");
    git_sync(&seed, &["init"]);
    git_sync(&seed, &["config", "user.name", "Seed Author"]);
    git_sync(&seed, &["config", "user.email", "seed@example.com"]);
    git_sync(&seed, &["checkout", "-b", "main"]);
    std::fs::write(seed.join("README.md"), "seed-readme-v1\n").expect("write README");
    std::fs::write(seed.join("src/lib.rs"), "pub fn v1() -> i32 { 1 }\n").expect("write lib.rs");
    std::fs::write(seed.join("shared.txt"), "line-1\nline-2\nline-3\n").expect("write shared.txt");
    git_sync(&seed, &["add", "-A"]);
    git_sync(&seed, &["commit", "-m", "initial seed commit"]);
    let seed_sha = git_sync(&seed, &["rev-parse", "HEAD"]);
    let bare_str = bare.to_string_lossy().into_owned();
    git_sync(&seed, &["remote", "add", "origin", &bare_str]);
    git_sync(&seed, &["push", "-u", "origin", "main"]);
    git_sync(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    (bare, seed_sha)
}

#[tokio::test]
async fn git_checkout_shadow_index_checkpoint_push_and_cold_failover_hydration_work() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_remote, seed_sha) = create_bare_remote_with_seed_commit(tmp.path());
    let bare_url = bare_remote.to_string_lossy().into_owned();

    // Stand up minimal mock CAS blob endpoint to verify best-effort turn transcript upload too!
    let issued_token = "vrn_git_checkpoint_test_token";
    let cp_state = Arc::new(MockControlPlaneState {
        issued_node_token: issued_token.to_string(),
        ..MockControlPlaneState::default()
    });
    let blob_app = Router::new()
        .route(
            "/api/v1/runner-nodes/blobs/{target}",
            get(mock_blob_get_handler).put(mock_blob_put_handler),
        )
        .with_state(Arc::clone(&cp_state));
    let blob_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind blob");
    let blob_server_url = format!("http://{}", blob_listener.local_addr().expect("addr"));
    let blob_server_task = tokio::spawn(async move {
        let _ = axum::serve(blob_listener, blob_app).await;
    });

    // --- Node A: pre-populate target_dir ("." ) with .vesper-run marker to verify
    //     non-empty directory git init + fetch + checkout, modify tracked & untracked
    //     files WITHOUT git commit, and capture/push shadow-index checkpoint!
    let node_a_data = tmp.path().join("node-a");
    let blob_client_a = Arc::new(
        NodeCasBlobClient::new(NodeCasBlobConfig::new(
            &node_a_data,
            &blob_server_url,
            issued_token,
        ))
        .expect("blob client a"),
    );

    let exec_a = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&node_a_data).with_custom_command(vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            concat!(
                "set -eu\n",
                "test \"$(git config --local user.name)\" = 'Custom Bot'\n",
                "test \"$(git config --local user.email)\" = 'custom-bot@vesper.test'\n",
                "printf 'pub fn v2_dirty() -> i32 { 42 }\\n' > src/lib.rs\n",
                "mkdir -p notes\n",
                "printf 'uncommitted cold failover note\\n' > notes/todo.txt\n",
                "echo 'TURN-1-TRANSCRIPT-LINE'\n"
            )
            .to_string(),
        ]),
        Some(blob_client_a),
    );

    // Pre-create `.vesper-run/preexisting` in Node A's workspace before `.git` exists
    // so `target_dir == "."` exercises the non-empty directory checkout path!
    let ws_a = exec_a.workspace_dir_for_run("run-cp-1").expect("ws_a");
    std::fs::create_dir_all(ws_a.join(".vesper-run")).expect("mkdir .vesper-run");
    std::fs::write(ws_a.join(".vesper-run/marker"), "keep").expect("write marker");

    let mut cred_files = BTreeMap::new();
    cred_files.insert(
        ".ephemeral-cred.txt".to_string(),
        "must-never-enter-git-checkpoint".to_string(),
    );

    let turn1_spec = PreparedTurnSpec {
        turn_id: "turn-cp-1".to_string(),
        run_id: "run-cp-1".to_string(),
        seq: 1,
        backend: "command".to_string(),
        prompt: "make dirty edits".to_string(),
        hydrate_from_checkpoint: false,
        checkpoint_branch: Some("run-cp-1-branch".to_string()),
        repo_checkouts: vec![RepoCheckoutSpec {
            repo_id: "repo-1".to_string(),
            name: "primary".to_string(),
            clone_url: bare_url.clone(),
            target_dir: ".".to_string(),
            default_branch: Some("main".to_string()),
            checkout_ref: Some("main".to_string()),
            checkpoint_branch: Some("run-cp-1-branch".to_string()),
            writable: true,
        }],
        rules_files: vec![RulesFileSpec {
            path: "AGENTS.md".to_string(),
            content: "# Workspace Rules\n".to_string(),
            executable: false,
        }],
        credentials: PreparedCredentialBundle {
            files: cred_files,
            git_author_name: Some("Custom Bot".to_string()),
            git_author_email: Some("custom-bot@vesper.test".to_string()),
            ..PreparedCredentialBundle::default()
        },
        ..PreparedTurnSpec::default()
    };

    let (_steer_tx1, steer_rx1) = mpsc::unbounded_channel();
    let (event_tx1, _event_rx1) = mpsc::unbounded_channel();
    let settlement1 = exec_a
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-cp-1".to_string(),
            spec: turn1_spec,
            cancel: CancellationToken::new(),
            steer_rx: steer_rx1,
            event_tx: event_tx1,
        })
        .await
        .expect("turn 1 execute_turn");

    assert_eq!(settlement1.exit_code, Some(0));
    assert!(settlement1.error.is_none());
    assert!(
        settlement1.checkpoint_error.is_none(),
        "unexpected checkpoint_error: {:?}",
        settlement1.checkpoint_error
    );
    let cp_sha = settlement1
        .commit_sha
        .clone()
        .expect("shadow-index commit_sha must be populated");
    assert_ne!(cp_sha, seed_sha);

    // Non-destructive invariant: Node A's HEAD is STILL `seed_sha`, staged index is clean,
    // and temporary shadow index file was cleaned up!
    assert_eq!(
        git_sync(&ws_a, &["rev-parse", "HEAD"]),
        seed_sha,
        "shadow-index checkpoint must NEVER move user HEAD"
    );
    assert_eq!(
        git_sync(&ws_a, &["diff", "--cached", "--name-only"]),
        "",
        "shadow-index checkpoint must NEVER dirty user .git/index"
    );
    assert!(
        !node_a_data.join("scratch/cp-index-turn-cp-1").exists(),
        "temporary shadow index file must be removed after commit-tree"
    );

    // Remote bare repository received `refs/vesper/checkpoints/run-cp-1-branch` -> `cp_sha`
    // and materialized credential file `.ephemeral-cred.txt` was NOT leaked into git!
    let remote_cp_sha = git_sync(
        &bare_remote,
        &["rev-parse", "refs/vesper/checkpoints/run-cp-1-branch"],
    );
    assert_eq!(remote_cp_sha, cp_sha);
    let tree_listing = git_sync(&bare_remote, &["ls-tree", "-r", "--name-only", &cp_sha]);
    assert!(tree_listing.contains("src/lib.rs"));
    assert!(tree_listing.contains("notes/todo.txt"));
    assert!(
        !tree_listing.contains(".ephemeral-cred.txt"),
        "materialized turn secret file must never leak into checkpoint tree: {tree_listing}"
    );
    assert!(
        !tree_listing.contains(".vesper-run"),
        ".vesper-run scratch must never leak into checkpoint tree: {tree_listing}"
    );

    // Verify turn transcript was uploaded to CAS blob store!
    let uploaded_blobs = cp_state.blobs.lock().await;
    assert!(
        uploaded_blobs
            .values()
            .any(|b| String::from_utf8_lossy(b).contains("TURN-1-TRANSCRIPT-LINE")),
        "expected turn transcript to be uploaded via NodeCasBlobClient::upload_verified"
    );
    drop(uploaded_blobs);

    // --- Node B: cold failover to a completely fresh runner data_dir with
    //     `hydrate_from_checkpoint: true`, verifying uncommitted dirty edits are restored!
    let node_b_data = tmp.path().join("node-b");
    let exec_b = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&node_b_data).with_custom_command(vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "cat src/lib.rs && cat notes/todo.txt".to_string(),
        ]),
        None,
    );

    let turn2_spec = PreparedTurnSpec {
        turn_id: "turn-cp-2".to_string(),
        run_id: "run-cp-1".to_string(),
        seq: 2,
        backend: "command".to_string(),
        prompt: "verify cold failover hydration".to_string(),
        hydrate_from_checkpoint: true,
        checkpoint_branch: Some("run-cp-1-branch".to_string()),
        repo_checkouts: vec![RepoCheckoutSpec {
            repo_id: "repo-1".to_string(),
            name: "primary".to_string(),
            clone_url: bare_url,
            target_dir: ".".to_string(),
            default_branch: Some("main".to_string()),
            checkout_ref: Some("main".to_string()),
            checkpoint_branch: Some("run-cp-1-branch".to_string()),
            writable: true,
        }],
        ..PreparedTurnSpec::default()
    };

    let (_steer_tx2, steer_rx2) = mpsc::unbounded_channel();
    let (event_tx2, _event_rx2) = mpsc::unbounded_channel();
    let settlement2 = exec_b
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-cp-2".to_string(),
            spec: turn2_spec,
            cancel: CancellationToken::new(),
            steer_rx: steer_rx2,
            event_tx: event_tx2,
        })
        .await
        .expect("turn 2 cold-failover execute_turn");

    assert_eq!(settlement2.exit_code, Some(0));
    assert!(
        settlement2
            .final_text
            .contains("pub fn v2_dirty() -> i32 { 42 }"),
        "cold failover must restore dirty tracked file: {}",
        settlement2.final_text
    );
    assert!(
        settlement2
            .final_text
            .contains("uncommitted cold failover note"),
        "cold failover must restore untracked dirty file: {}",
        settlement2.final_text
    );

    blob_server_task.abort();
}

#[tokio::test]
async fn bwrap_sandbox_wrapper_and_dynamic_power_probing_work() {
    let _env_guard = ENV_TEST_RWLOCK.write().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("bwrap-data");
    let args_log = tmp.path().join("bwrap-args.txt");

    // 1. Test `probe_sysfs_power_supply`, `parse_pmset_batt_output`, and `RUNNER_POWER_STATE`
    let sysfs_ac = tmp.path().join("sysfs-ac");
    std::fs::create_dir_all(sysfs_ac.join("AC0")).expect("mkdir AC0");
    std::fs::write(sysfs_ac.join("AC0/type"), "Mains\n").expect("write type");
    std::fs::write(sysfs_ac.join("AC0/online"), "1\n").expect("write online");
    assert_eq!(probe_sysfs_power_supply(&sysfs_ac), NodePowerState::Ac);

    let sysfs_batt = tmp.path().join("sysfs-batt");
    std::fs::create_dir_all(sysfs_batt.join("BAT0")).expect("mkdir BAT0");
    std::fs::write(sysfs_batt.join("BAT0/type"), "Battery\n").expect("write type");
    std::fs::write(sysfs_batt.join("BAT0/status"), "Discharging\n").expect("write status");
    assert_eq!(
        probe_sysfs_power_supply(&sysfs_batt),
        NodePowerState::Battery
    );

    assert_eq!(
        parse_pmset_batt_output("Now drawing from 'Battery Power'\n -InternalBattery-0 82%"),
        NodePowerState::Battery
    );
    assert_eq!(
        parse_pmset_batt_output("Now drawing from 'AC Power'\n -InternalBattery-0 100%"),
        NodePowerState::Ac
    );

    // SAFETY: Serialized across all env-mutating tests in this binary via `ENV_TEST_LOCK`.
    unsafe {
        std::env::set_var("RUNNER_POWER_STATE", "battery");
    }
    assert_eq!(detect_host_power_state(), NodePowerState::Battery);
    unsafe {
        std::env::set_var("RUNNER_POWER_STATE", "ac");
    }
    assert_eq!(detect_host_power_state(), NodePowerState::Ac);

    unsafe {
        std::env::set_var("VESPER_RUNNER_PROFILE", "bwrap");
    }
    let env_cfg = ProcessTurnExecutorConfig::from_env(&data_dir);
    assert_eq!(env_cfg.sandbox_mode, NodeSandboxMode::Bwrap);
    unsafe {
        std::env::remove_var("VESPER_RUNNER_PROFILE");
        std::env::remove_var("RUNNER_POWER_STATE");
    }

    // 2. Write deterministic fake `bwrap` wrapper recording all received flags and executing inner command
    let fake_bwrap = tmp.path().join("fake-bwrap.sh");
    let script = format!(
        "#!/bin/sh\nset -eu\nlog_file='{}'\n: > \"$log_file\"\nchdir_target=''\nwhile [ \"$#\" -gt 0 ]; do\n  printf '%s\\n' \"$1\" >> \"$log_file\"\n  if [ \"$1\" = '--chdir' ]; then\n    chdir_target=\"$2\"\n  fi\n  if [ \"$1\" = '--' ]; then\n    shift\n    break\n  fi\n  shift\ndone\nif [ -n \"$chdir_target\" ]; then\n  cd \"$chdir_target\"\nfi\nexec \"$@\"\n",
        args_log.display()
    );
    std::fs::write(&fake_bwrap, script.as_bytes()).expect("write fake-bwrap");
    std::fs::set_permissions(&fake_bwrap, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake-bwrap");

    unsafe {
        std::env::set_var("VESPER_BWRAP_BIN", &fake_bwrap);
    }

    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Bwrap)
            .with_custom_command(vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "echo BWRAP-SANDBOX-OK".to_string(),
            ]),
        None,
    );

    let spec = PreparedTurnSpec {
        turn_id: "turn-bwrap-1".to_string(),
        run_id: "run-bwrap-1".to_string(),
        backend: "command".to_string(),
        prompt: "sandboxed".to_string(),
        ..PreparedTurnSpec::default()
    };
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let settlement = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-bwrap-1".to_string(),
            spec: spec.clone(),
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await
        .expect("bwrap execute_turn");

    assert_eq!(settlement.exit_code, Some(0));
    assert_eq!(settlement.final_text.trim(), "BWRAP-SANDBOX-OK");

    let recorded_flags: Vec<String> = std::fs::read_to_string(&args_log)
        .expect("read bwrap args log")
        .lines()
        .map(ToOwned::to_owned)
        .collect();

    let ws_str = exec
        .workspace_dir_for_run("run-bwrap-1")
        .expect("ws")
        .to_string_lossy()
        .into_owned();
    let data_str = std::fs::canonicalize(&data_dir)
        .expect("canonical data dir")
        .to_string_lossy()
        .into_owned();
    let ws_str = std::fs::canonicalize(&ws_str)
        .expect("canonical ws")
        .to_string_lossy()
        .into_owned();
    let cache_str = format!("{data_str}/cache/runs/run-bwrap-1");
    let creds_idx = recorded_flags
        .iter()
        .position(|f| f.contains("/scratch/turn-creds-"))
        .expect("turn credential scratch dir is bound");
    let creds_str = recorded_flags[creds_idx].clone();
    assert!(creds_str.starts_with(&format!("{data_str}/scratch/turn-creds-")));

    // Host sockets and operator credential dirs present on this machine are
    // masked right after the data dir.
    let mut host_masks: Vec<String> = Vec::new();
    for m in crate::sandbox::host_sandbox_masks() {
        if m.starts_with(&data_str)
            || m.starts_with("/tmp")
            || std::path::Path::new(&data_str).starts_with(&m)
        {
            continue;
        }
        let m = m.to_string_lossy().into_owned();
        if std::path::Path::new(&m).is_dir() {
            host_masks.extend(["--tmpfs".to_owned(), m]);
        } else {
            host_masks.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), m]);
        }
    }
    let mut expected: Vec<String> = [
        "--unshare-pid",
        "--unshare-ipc",
        "--new-session",
        "--die-with-parent",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        // The whole data dir (other runs, scratch, node.key) is masked...
        "--tmpfs",
        &data_str,
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    expected.extend(host_masks);
    assert_eq!(
        recorded_flags,
        expected
            .into_iter()
            .chain(
                [
                    // ...and only this run's workspace, cache and creds come back.
                    "--bind",
                    &ws_str,
                    &ws_str,
                    "--bind",
                    &cache_str,
                    &cache_str,
                    "--ro-bind",
                    &creds_str,
                    &creds_str,
                    "--chdir",
                    &ws_str,
                    "--",
                ]
                .iter()
                .map(|s| (*s).to_owned()),
            )
            .collect::<Vec<String>>()
    );

    // 3. Fail-closed verification when `VESPER_BWRAP_BIN` cannot be spawned
    unsafe {
        std::env::set_var(
            "VESPER_BWRAP_BIN",
            tmp.path().join("missing-bwrap-binary-xyz"),
        );
    }
    let (_steer_tx2, steer_rx2) = mpsc::unbounded_channel();
    let (event_tx2, _event_rx2) = mpsc::unbounded_channel();
    let fail_closed = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-bwrap-2".to_string(),
            spec,
            cancel: CancellationToken::new(),
            steer_rx: steer_rx2,
            event_tx: event_tx2,
        })
        .await;
    assert!(
        matches!(fail_closed, Err(NodeError::Io(_))),
        "missing bwrap binary must fail closed with NodeError::Io, got {fail_closed:?}"
    );

    unsafe {
        std::env::remove_var("VESPER_BWRAP_BIN");
    }

    // 4. Verify `NodeLinkClient` dynamically probes `RUNNER_POWER_STATE` on Heartbeat!
    unsafe {
        std::env::set_var("RUNNER_POWER_STATE", "battery");
    }
    let (hb_tx, mut hb_rx) = mpsc::unbounded_channel::<NodePowerState>();
    let hb_app = Router::new().route(
        RUNNER_NODE_WS_PATH,
        get(move |ws: WebSocketUpgrade| {
            let tx = hb_tx.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let _ = socket.recv().await; // NodeHello
                    let welcome = ServerFrame::Welcome {
                        protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                        node_id: "node-pwr".into(),
                        workspace_id: "ws-pwr".into(),
                        admin_state: NodeAdminState::Active,
                        heartbeat_interval_secs: 1,
                        lease_ttl_secs: 45,
                        server_time: "2026-12-12T12:00:00Z".into(),
                        features: Vec::new(),
                    };
                    let _ = socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&welcome).expect("json").into(),
                        ))
                        .await;
                    while let Some(Ok(AxumWsMessage::Text(txt))) = socket.recv().await {
                        if let Ok(ClientFrame::Heartbeat { power_state, .. }) =
                            serde_json::from_str(&txt)
                        {
                            let _ = tx.send(power_state);
                            break;
                        }
                    }
                })
            }
        }),
    );
    let hb_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind hb");
    let hb_url = format!("http://{}", hb_listener.local_addr().expect("addr"));
    let hb_server = tokio::spawn(async move {
        let _ = axum::serve(hb_listener, hb_app).await;
    });
    let hb_client = NodeLinkClient::new(
        NodeLinkConfig::new(&hb_url, "vrn_power_test_token_123", "node-pwr")
            .with_heartbeat_override(Duration::from_millis(25)),
        Arc::new(ProcessTurnExecutor::new(
            ProcessTurnExecutorConfig::from_env(&data_dir),
            None,
        )),
    )
    .expect("hb client");
    let hb_shutdown = CancellationToken::new();
    let hb_run_tok = hb_shutdown.clone();
    let hb_client_task =
        tokio::spawn(async move { hb_client.run_until_shutdown(hb_run_tok).await });
    let observed_power = tokio::time::timeout(Duration::from_secs(5), hb_rx.recv())
        .await
        .expect("heartbeat timeout")
        .expect("heartbeat power state");
    assert_eq!(observed_power, NodePowerState::Battery);
    hb_shutdown.cancel();
    let _ = hb_client_task.await;
    hb_server.abort();
    unsafe {
        std::env::remove_var("RUNNER_POWER_STATE");
    }
}

#[tokio::test]
async fn turn_job_requests_and_manage_workload_end_to_end_over_ws() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("jobs-node-data");
    let (bare_remote, _seed_sha) = create_bare_remote_with_seed_commit(tmp.path());
    let bare_url = bare_remote.to_string_lossy().into_owned();

    let executor = Arc::new(ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir),
        None,
    ));

    // Seed `<data_dir>/workspaces/run-jobs-1` cloned from `bare_remote` via `execute_turn`.
    let seed_spec = PreparedTurnSpec {
        turn_id: "turn-seed".to_string(),
        run_id: "run-jobs-1".to_string(),
        backend: "command".to_string(),
        prompt: "seed".to_string(),
        repo_checkouts: vec![RepoCheckoutSpec {
            repo_id: "repo-1".to_string(),
            name: "primary".to_string(),
            clone_url: bare_url,
            target_dir: ".".to_string(),
            default_branch: Some("main".to_string()),
            checkout_ref: Some("main".to_string()),
            checkpoint_branch: None,
            writable: true,
        }],
        ..PreparedTurnSpec::default()
    };
    let seed_exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir).with_custom_command(vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "git checkout -B feat/stage-branch".to_string(),
        ]),
        None,
    );
    let (_stx, srx) = mpsc::unbounded_channel();
    let (etx, _erx) = mpsc::unbounded_channel();
    seed_exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-seed".to_string(),
            spec: seed_spec,
            cancel: CancellationToken::new(),
            steer_rx: srx,
            event_tx: etx,
        })
        .await
        .expect("seed workspace checkout");

    let ws_dir = executor
        .workspace_dir_for_run("run-jobs-1")
        .expect("ws_dir");

    // Verify isolated subagent 3-way conflict detection directly first:
    // Subagent edits `shared.txt` line 2 while parent workspace concurrently has a conflicting
    // edit on `shared.txt` line 2 before synthesis!
    std::fs::write(
        ws_dir.join("shared.txt"),
        "line-1\nparent-uncommitted\nline-3\n",
    )
    .expect("write parent shared.txt");
    // Inside isolated subagent, overwrite shared.txt AND have parent mutate shared.txt mid-subagent
    let conflict_marker_path = ws_dir.join("shared.txt");
    let (conflict_ev_tx, _conflict_ev_rx) = mpsc::unbounded_channel();
    let conflict_res = executor
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-sub-conflict".to_string(),
                run_id: "run-jobs-1".to_string(),
                turn_id: None,
                kind: TurnJobKind::Subagent,
                isolation: String::new(),
                payload: serde_json::json!({
                    "prompt": "conflict test",
                    "isolated": true,
                    "custom_command": [
                        "/bin/sh",
                        "-c",
                        format!(
                            "printf 'line-1\\nsubagent-conflicting-edit\\nline-3\\n' > shared.txt && printf 'line-1\\nsibling-conflicting-edit\\nline-3\\n' > '{}' && echo SUBAGENT-CONFLICT-RAN",
                            conflict_marker_path.display()
                        )
                    ]
                }),
            },
            CancellationToken::new(),
            conflict_ev_tx,
        )
        .await;
    assert!(conflict_res.ok);
    assert_eq!(conflict_res.result["merge_status"], "conflict");
    assert_eq!(
        conflict_res.result["conflict_files"],
        serde_json::json!(["shared.txt"])
    );
    // Restore `shared.txt` to clean HEAD so our end-to-end WS pipeline starts clean!
    git_sync(&ws_dir, &["checkout", "-f", "--", "shared.txt"]);

    // Now test ManageWorkload + Subagent (isolated apply) + PrGate + PushStage over a live WS session!
    #[derive(Default)]
    struct WsJobsObserved {
        workload_frames: Vec<ClientFrame>,
        job_results: Vec<TurnJobResult>,
    }

    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<WsJobsObserved>();
    let ws_app = Router::new().route(
        RUNNER_NODE_WS_PATH,
        get(move |ws: WebSocketUpgrade| {
            let tx = done_tx.clone();
            async move {
                ws.on_upgrade(move |mut socket| async move {
                    let _ = socket.recv().await; // NodeHello
                    let welcome = ServerFrame::Welcome {
                        protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                        node_id: "node-jobs".into(),
                        workspace_id: "ws-jobs".into(),
                        admin_state: NodeAdminState::Active,
                        heartbeat_interval_secs: 60,
                        lease_ttl_secs: 90,
                        server_time: "2026-12-12T12:00:00Z".into(),
                        features: Vec::new(),
                    };
                    let _ = socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&welcome).expect("json").into(),
                        ))
                        .await;

                    let mut obs = WsJobsObserved::default();

                    let recv_next_interesting =
                        async |sock: &mut WebSocket| -> ClientFrame {
                            loop {
                                match sock.recv().await {
                                    Some(Ok(AxumWsMessage::Text(txt))) => {
                                        let frame: ClientFrame =
                                            serde_json::from_str(&txt).expect("parse ClientFrame");
                                        if !matches!(frame, ClientFrame::Heartbeat { .. }) {
                                            return frame;
                                        }
                                    }
                                    other => panic!("unexpected ws message: {other:?}"),
                                }
                            }
                        };

                    // 1. ManageWorkload Start -> Stop
                    let wl_spec = WorkloadSpec {
                        workload_id: "wl-pg-1".to_string(),
                        workspace_id: "ws-jobs".to_string(),
                        kind: WorkloadKind::Playground,
                        run_id: Some("run-jobs-1".to_string()),
                        config: serde_json::json!({"port": 8080}),
                        env: BTreeMap::new(),
                        exposed_ports: vec![3000],
                    };
                    let start_wl = ServerFrame::ManageWorkload {
                        action: WorkloadAction::Start,
                        spec: wl_spec.clone(),
                    };
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&start_wl).expect("json").into(),
                        ))
                        .await
                        .expect("send ManageWorkload Start");
                    obs.workload_frames
                        .push(recv_next_interesting(&mut socket).await);

                    let stop_wl = ServerFrame::ManageWorkload {
                        action: WorkloadAction::Stop,
                        spec: wl_spec,
                    };
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&stop_wl).expect("json").into(),
                        ))
                        .await
                        .expect("send ManageWorkload Stop");
                    obs.workload_frames
                        .push(recv_next_interesting(&mut socket).await);

                    // 2. TurnJobRequest: isolated Subagent creating `feature.txt` and committing/editing
                    let usage_line = serde_json::to_string(&RunnerTurnEvent::Usage {
                        usage: RunnerTurnUsage {
                            input_tokens: 42,
                            output_tokens: 17,
                            cache_read_tokens: 0,
                            cache_write_tokens: 0,
                            cost_usd: 0.0125,
                            context_tokens: 0,
                        },
                    })
                    .expect("usage json");
                    let text_line = serde_json::to_string(&RunnerTurnEvent::TextDelta {
                        delta: "subagent-completed-feature".to_string(),
                    })
                    .expect("text json");

                    let sub_req = ServerFrame::TurnJobRequest(TurnJobRequest {
                        job_id: "job-sub-1".to_string(),
                        run_id: "run-jobs-1".to_string(),
                        turn_id: None,
                        kind: TurnJobKind::Subagent,
                        isolation: String::new(),
                        payload: serde_json::json!({
                            "prompt": "add feature.txt",
                            "isolated": true,
                            "custom_command": [
                                "/bin/sh",
                                "-c",
                                format!(
                                    "printf 'feature-from-isolated-subagent\\n' > feature.txt && printf '%s\\n' '{}' && printf '%s\\n' '{}'",
                                    usage_line, text_line
                                )
                            ]
                        }),
                    });
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&sub_req).expect("json").into(),
                        ))
                        .await
                        .expect("send Subagent TurnJobRequest");
                    if let ClientFrame::TurnJobResult(res) =
                        recv_next_interesting(&mut socket).await
                    {
                        obs.job_results.push(res);
                    }

                    // 3. TurnJobRequest: PrGate (first fails `clean_worktree` while `feature.txt` is untracked,
                    //    then commits `feature.txt` in a check and re-runs `PrGate` cleanly!)
                    let gate_dirty_req = ServerFrame::TurnJobRequest(TurnJobRequest {
                        job_id: "job-gate-dirty".to_string(),
                        run_id: "run-jobs-1".to_string(),
                        turn_id: None,
                        kind: TurnJobKind::PrGate,
                        isolation: String::new(),
                        payload: serde_json::json!({
                            "clean_worktree": true,
                            "checks": [
                                {"name": "feature_exists", "command": "test -f feature.txt"}
                            ]
                        }),
                    });
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&gate_dirty_req).expect("json").into(),
                        ))
                        .await
                        .expect("send dirty PrGate");
                    if let ClientFrame::TurnJobResult(res) =
                        recv_next_interesting(&mut socket).await
                    {
                        obs.job_results.push(res);
                    }

                    // Commit `feature.txt` via a check command, then verify clean PrGate passes
                    let gate_commit_and_clean = ServerFrame::TurnJobRequest(TurnJobRequest {
                        job_id: "job-gate-clean".to_string(),
                        run_id: "run-jobs-1".to_string(),
                        turn_id: None,
                        kind: TurnJobKind::PrGate,
                        isolation: String::new(),
                        payload: serde_json::json!({
                            "clean_worktree": false,
                            "checks": [
                                {
                                    "name": "commit_feature",
                                    "command": "git add feature.txt && git commit -m 'add feature.txt'"
                                },
                                {
                                    "name": "verify_clean",
                                    "command": "test -z \"$(git status --porcelain)\" && grep -q 'feature-from-isolated-subagent' feature.txt"
                                }
                            ]
                        }),
                    });
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&gate_commit_and_clean)
                                .expect("json")
                                .into(),
                        ))
                        .await
                        .expect("send clean PrGate");
                    if let ClientFrame::TurnJobResult(res) =
                        recv_next_interesting(&mut socket).await
                    {
                        obs.job_results.push(res);
                    }

                    // 4. TurnJobRequest: PushStage pushing `feat/stage-branch` to `origin`
                    let push_req = ServerFrame::TurnJobRequest(TurnJobRequest {
                        job_id: "job-push-1".to_string(),
                        run_id: "run-jobs-1".to_string(),
                        turn_id: None,
                        kind: TurnJobKind::PushStage,
                        isolation: String::new(),
                        payload: serde_json::json!({
                            "branch": "feat/stage-branch",
                            "remote": "origin",
                            "credentials": {
                                "git_author_name": "Stage Pusher",
                                "git_author_email": "stage@vesper.test"
                            }
                        }),
                    });
                    socket
                        .send(AxumWsMessage::Text(
                            serde_json::to_string(&push_req).expect("json").into(),
                        ))
                        .await
                        .expect("send PushStage");
                    if let ClientFrame::TurnJobResult(res) =
                        recv_next_interesting(&mut socket).await
                    {
                        obs.job_results.push(res);
                    }

                    let _ = tx.send(obs);
                })
            }
        }),
    );

    let cp_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind cp");
    let cp_url = format!("http://{}", cp_listener.local_addr().expect("addr"));
    let cp_task = tokio::spawn(async move {
        let _ = axum::serve(cp_listener, ws_app).await;
    });

    let client = Arc::new(
        NodeLinkClient::new(
            NodeLinkConfig::new(&cp_url, "vrn_jobs_e2e_token_123", "node-jobs"),
            executor,
        )
        .expect("node link client"),
    );
    // Pre-register a named custom endpoint on `wl-pg-1` to verify `register_workload_endpoint`!
    assert!(
        client
            .register_workload_endpoint("wl-pg-1", "custom", "127.0.0.1:19090")
            .is_none()
    );

    let shutdown = CancellationToken::new();
    let run_shutdown = shutdown.clone();
    let client_runner = Arc::clone(&client);
    let client_task =
        tokio::spawn(async move { client_runner.run_until_shutdown(run_shutdown).await });

    let obs = tokio::time::timeout(Duration::from_secs(15), done_rx.recv())
        .await
        .expect("ws jobs e2e timeout")
        .expect("ws jobs observed");

    // Verify WorkloadStatus frames: with no workload handler, Start must report Failed (never
    // Running, with no endpoints) and Stop still reports Stopped.
    assert_eq!(obs.workload_frames.len(), 2);
    match &obs.workload_frames[0] {
        ClientFrame::WorkloadStatus {
            workload_id,
            kind,
            state,
            endpoints,
            message,
        } => {
            assert_eq!(workload_id, "wl-pg-1");
            assert_eq!(*kind, WorkloadKind::Playground);
            assert_eq!(*state, WorkloadState::Failed);
            assert!(endpoints.is_empty(), "{endpoints:?}");
            assert_eq!(message.as_deref(), Some("no workload handler on this node"));
        }
        other => panic!("expected Failed WorkloadStatus, got {other:?}"),
    }
    match &obs.workload_frames[1] {
        ClientFrame::WorkloadStatus {
            workload_id, state, ..
        } => {
            assert_eq!(workload_id, "wl-pg-1");
            assert_eq!(*state, WorkloadState::Stopped);
        }
        other => panic!("expected Stopped WorkloadStatus, got {other:?}"),
    }
    assert!(client.workloads().list_active().is_empty());

    // Verify TurnJobResults: [0] Subagent, [1] PrGate dirty fail, [2] PrGate clean pass, [3] PushStage
    assert_eq!(obs.job_results.len(), 4);

    let sub_res = &obs.job_results[0];
    assert_eq!(sub_res.kind, TurnJobKind::Subagent);
    assert!(sub_res.ok, "subagent failed: {:?}", sub_res.error);
    assert_eq!(sub_res.result["result_text"], "subagent-completed-feature");
    assert_eq!(sub_res.result["input_tokens"], 42);
    assert_eq!(sub_res.result["output_tokens"], 17);
    assert_eq!(sub_res.result["cost_usd"], 0.0125);
    assert_eq!(sub_res.result["merge_status"], "applied");
    assert_eq!(sub_res.result["conflict_files"], serde_json::json!([]));

    let gate_dirty = &obs.job_results[1];
    assert_eq!(gate_dirty.kind, TurnJobKind::PrGate);
    assert!(!gate_dirty.ok);
    assert_eq!(gate_dirty.result["passed"], false);
    assert!(
        gate_dirty
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("clean_worktree")
    );

    let gate_clean = &obs.job_results[2];
    assert_eq!(gate_clean.kind, TurnJobKind::PrGate);
    assert!(gate_clean.ok, "clean gate failed: {:?}", gate_clean.error);
    assert_eq!(gate_clean.result["passed"], true);
    assert_eq!(
        gate_clean.result["checks"].as_array().map(Vec::len),
        Some(2)
    );

    let push_res = &obs.job_results[3];
    assert_eq!(push_res.kind, TurnJobKind::PushStage);
    assert!(push_res.ok, "push_stage failed: {:?}", push_res.error);
    assert_eq!(push_res.result["branch"], "feat/stage-branch");
    let pushed_sha = push_res.result["head_sha"]
        .as_str()
        .expect("head_sha string");
    let remote_branch_sha = git_sync(&bare_remote, &["rev-parse", "refs/heads/feat/stage-branch"]);
    assert_eq!(pushed_sha, remote_branch_sha);

    shutdown.cancel();
    client_task.await.expect("join").expect("shutdown");
    cp_task.abort();
}

#[test]
fn parse_checks_from_gates_yaml_supports_v1_and_v2() {
    let v2 = r#"
version: 2
checks:
  - id: rust-lint
    name: Rust fmt & clippy
    run: make lint-rust
    timeout: 15m
  - id: sub-check
    run: cargo test
    dir: rust
    timeout: 90s
"#;
    let checks_v2 = crate::executor::parse_checks_from_gates_yaml(v2);
    assert_eq!(checks_v2.len(), 2);
    assert_eq!(checks_v2[0].name, "Rust fmt & clippy");
    assert_eq!(checks_v2[0].command, "make lint-rust");
    assert_eq!(checks_v2[0].timeout_secs, Some(900));
    assert_eq!(checks_v2[1].name, "sub-check");
    assert_eq!(checks_v2[1].command, "cd rust && cargo test");
    assert_eq!(checks_v2[1].timeout_secs, Some(90));

    let v1 = r#"
commands:
  lint:
    - name: Clippy
      run: cargo clippy
      timeout_seconds: 120
  tests:
    - run: cargo test
"#;
    let checks_v1 = crate::executor::parse_checks_from_gates_yaml(v1);
    assert_eq!(checks_v1.len(), 2);
    assert_eq!(checks_v1[0].name, "Clippy");
    assert_eq!(checks_v1[0].timeout_secs, Some(120));
    assert_eq!(checks_v1[1].name, "tests-1");
    assert_eq!(checks_v1[1].command, "cargo test");

    let v2_with_gates = r#"
version: 2
checks:
  - id: rust-lint
    name: Rust fmt & clippy
    gate: lint
    run: make lint-rust
  - id: rust-tests
    name: Rust tests
    gate: tests
    run: make test-rust
"#;
    let only_lint = crate::executor::parse_checks_from_gates_yaml_filtered(
        v2_with_gates,
        &["tests".to_string()],
    );
    assert_eq!(only_lint.len(), 1);
    assert_eq!(only_lint[0].name, "Rust fmt & clippy");

    let fast_preset = crate::executor::parse_checks_from_gates_yaml_filtered(
        v2_with_gates,
        &[
            "build".into(),
            "lint".into(),
            "tests".into(),
            "codegen".into(),
        ],
    );
    assert!(fast_preset.is_empty());

    let v1_no_lint =
        crate::executor::parse_checks_from_gates_yaml_filtered(v1, &["lint".to_string()]);
    assert_eq!(v1_no_lint.len(), 1);
    assert_eq!(v1_no_lint[0].name, "tests-1");
}

#[test]
fn gates_yaml_checks_keep_needs_ci_job_and_where() {
    let checks = crate::executor::parse_checks_from_gates_yaml(
        "version: 2\nchecks:\n  - id: mac-build\n    run: mac make build\n    needs: [mac, \"artifact:rust-ffi\"]\n    ci_job: macos\n  - id: e2e\n    run: make e2e\n    where: ci\n",
    );
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].needs, ["mac", "artifact:rust-ffi"]);
    assert_eq!(checks[0].ci_job, "macos");
    assert_eq!(checks[1].run_where, "ci");
}

// A host node has no `mac` bridge and no test database. Checks CI also runs
// are deferred to it instead of failing the gates, `where: ci` checks never
// run locally, and the rest still run.
#[tokio::test]
async fn pr_gate_defers_checks_ci_runs_when_the_node_lacks_a_need() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec_cfg = ProcessTurnExecutorConfig::from_env(tmp.path().join("node-data"));
    let executor = ProcessTurnExecutor::new(exec_cfg, None);
    let ws = executor.workspace_dir_for_run("run-defer-1").expect("ws");
    std::fs::create_dir_all(ws.join(".vesper")).expect("mkdir .vesper");
    std::fs::write(
        ws.join(".vesper/gates.yaml"),
        r#"version: 2
checks:
  - id: lint
    run: touch plain-ran
  - id: mac-build
    run: touch mac-ran && exit 99
    needs: [mac]
    ci_job: macos
  - id: rust-tests
    run: touch db-ran && exit 99
    needs: [linux, toolchain, test-db]
    ci_job: rust
  - id: e2e
    run: touch ci-ran && exit 99
    where: ci
    ci_job: macos-e2e
"#,
    )
    .expect("write gates.yaml");

    let run_job = |payload: serde_json::Value| {
        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        executor.execute_turn_job(
            TurnJobRequest {
                job_id: "job-defer-1".into(),
                run_id: "run-defer-1".into(),
                turn_id: None,
                kind: TurnJobKind::PrGate,
                isolation: String::new(),
                payload,
            },
            CancellationToken::new(),
            ev_tx,
        )
    };
    let res = run_job(serde_json::json!({ "op": "run", "checks": [] })).await;
    assert!(res.ok, "gates failed: {:?} {}", res.error, res.result);
    assert!(
        ws.join("plain-ran").exists(),
        "the plain check must still run"
    );
    for marker in ["mac-ran", "db-ran", "ci-ran"] {
        assert!(!ws.join(marker).exists(), "{marker}: a deferred check ran");
    }
    let receipts = res.result["checks"].as_array().expect("receipts");
    let deferred: Vec<(&str, &str)> = receipts
        .iter()
        .filter(|r| r["deferred"] == true)
        .map(|r| {
            (
                r["name"].as_str().unwrap_or_default(),
                r["output"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(deferred.len(), 3, "{receipts:?}");
    assert!(
        receipts
            .iter()
            .filter(|r| r["deferred"] == true)
            .all(|r| r["passed"] == true && r["outcome"] == "deferred"),
        "{receipts:?}"
    );
    assert!(deferred[0].1.contains("VESPER_MACOS") && deferred[0].1.contains("CI job macos"));
    assert!(deferred[1].1.contains("TEST_DATABASE_URL") && deferred[1].1.contains("CI job rust"));
    assert_eq!(
        deferred[2],
        ("e2e", "deferred to CI: where: ci; CI job macos-e2e runs it")
    );

    // A check nothing else runs still fails closed.
    let res = run_job(serde_json::json!({
        "op": "run",
        "checks": [{ "name": "mac-only", "command": "exit 99", "needs": ["mac"] }],
    }))
    .await;
    assert!(!res.ok, "{}", res.result);
    assert_eq!(res.result["checks"][0]["exit_code"], 99);
}

#[tokio::test]
async fn pr_gate_infer_job_returns_scanned_manifest_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec_cfg = ProcessTurnExecutorConfig::from_env(tmp.path().join("node-data"));
    let executor = ProcessTurnExecutor::new(exec_cfg, None);
    let ws = executor.workspace_dir_for_run("run-infer-1").expect("ws");
    std::fs::create_dir_all(ws.join(".vesper")).expect("mkdir .vesper");
    std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
    std::fs::write(ws.join(".vesper/gates.yaml"), "version: 2\nchecks: []\n").unwrap();

    let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
    let res = executor
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-infer-1".into(),
                run_id: "run-infer-1".into(),
                turn_id: None,
                kind: TurnJobKind::PrGate,
                isolation: String::new(),
                payload: serde_json::json!({ "op": "infer" }),
            },
            CancellationToken::new(),
            ev_tx,
        )
        .await;
    assert!(res.ok, "infer job failed: {:?}", res.error);
    assert_eq!(
        res.result["infer_files"]["Cargo.toml"],
        "[package]\nname = \"demo\"\n"
    );
    assert_eq!(
        res.result["infer_files"][".vesper/gates.yaml"],
        "version: 2\nchecks: []\n"
    );
}

#[tokio::test]
async fn pr_gate_reads_gates_yaml_and_push_stage_honors_staging_ref() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bare_remote = tmp.path().join("remote.git");
    git_sync(
        tmp.path(),
        &["init", "--bare", bare_remote.to_str().unwrap()],
    );

    let exec_cfg = ProcessTurnExecutorConfig::from_env(tmp.path().join("node-data"));
    let executor = ProcessTurnExecutor::new(exec_cfg, None);
    let ws = executor
        .workspace_dir_for_run("run-gates-yaml-1")
        .expect("ws dir");
    std::fs::create_dir_all(ws.join(".vesper")).expect("mkdir .vesper");
    git_sync(&ws, &["init", "-b", "main"]);
    git_sync(&ws, &["config", "user.name", "Test"]);
    git_sync(&ws, &["config", "user.email", "test@vesper.test"]);
    git_sync(
        &ws,
        &["remote", "add", "origin", bare_remote.to_str().unwrap()],
    );
    std::fs::write(
        ws.join(".vesper/gates.yaml"),
        "version: 2\nchecks:\n  - id: echo-ok\n    name: Echo OK\n    run: echo gate-ok\n",
    )
    .expect("write gates.yaml");
    git_sync(&ws, &["add", "."]);
    git_sync(&ws, &["commit", "-m", "init"]);
    git_sync(&ws, &["push", "origin", "main"]);
    git_sync(&bare_remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git_sync(&ws, &["checkout", "-b", "feat/staged"]);
    std::fs::write(ws.join("hello.txt"), "hi\n").expect("write");
    git_sync(&ws, &["add", "."]);
    git_sync(&ws, &["commit", "-m", "feat"]);

    let cancel = CancellationToken::new();
    let (gate_ev_tx, _gate_ev_rx) = mpsc::unbounded_channel();
    let gate_res = executor
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-yaml-1".into(),
                run_id: "run-gates-yaml-1".into(),
                turn_id: None,
                kind: TurnJobKind::PrGate,
                isolation: String::new(),
                payload: serde_json::json!({
                    "op": "run",
                    "clean_worktree": true,
                    "checks": [],
                }),
            },
            cancel.clone(),
            gate_ev_tx,
        )
        .await;
    assert!(gate_res.ok, "gate failed: {:?}", gate_res.error);
    let checks = gate_res.result["checks"].as_array().expect("checks array");
    assert_eq!(
        checks.len(),
        2,
        "expected clean_worktree + Echo OK: {checks:?}"
    );
    assert_eq!(checks[1]["name"], "Echo OK");
    assert_eq!(checks[1]["passed"], true);

    let (push_ev_tx, _push_ev_rx) = mpsc::unbounded_channel();
    let push_res = executor
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-stage-ref-1".into(),
                run_id: "run-gates-yaml-1".into(),
                turn_id: None,
                kind: TurnJobKind::PushStage,
                isolation: String::new(),
                payload: serde_json::json!({
                    "branch": "feat/staged",
                    "remote": "origin",
                    "staging_ref": "refs/vesper/staging/test-123",
                }),
            },
            cancel,
            push_ev_tx,
        )
        .await;
    assert!(push_res.ok, "push_stage failed: {:?}", push_res.error);
    let review = &push_res.result["review"];
    assert_eq!(review["base_branch"], "main");
    assert_eq!(review["base_sha"], git_sync(&ws, &["rev-parse", "main"]));
    assert_eq!(review["files"][0]["path"], "hello.txt");
    assert!(
        review["files"][0]["patch"]
            .as_str()
            .unwrap()
            .contains("+hi")
    );
    assert!(review["config"].as_str().unwrap().contains("echo-ok"));
    let staged_sha = git_sync(&bare_remote, &["rev-parse", "refs/vesper/staging/test-123"]);
    assert_eq!(
        push_res.result["head_sha"].as_str(),
        Some(staged_sha.as_str())
    );
}

#[tokio::test]
async fn subagent_turn_job_forwards_tool_events_and_counts_tool_calls() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = tmp.path().join("workspaces").join("run-sub-events-1");
    std::fs::create_dir_all(&ws).expect("mkdir ws");

    let executor = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig {
            data_dir: tmp.path().to_path_buf(),
            binary_overrides: BTreeMap::new(),
            custom_command: None,
            sandbox_mode: NodeSandboxMode::Process,
            extra_env: BTreeMap::new(),
        },
        None,
    );

    let tool_call_line = serde_json::to_string(&RunnerTurnEvent::ToolCall {
        call_id: "call-sub-read-1".into(),
        tool: "Read".into(),
        input: serde_json::json!({"file_path": "README.md"}),
    })
    .expect("tool_call json");
    let tool_result_line = serde_json::to_string(&RunnerTurnEvent::ToolResult {
        call_id: "call-sub-read-1".into(),
        tool: "Read".into(),
        output: serde_json::json!("# Vesper"),
        is_error: false,
    })
    .expect("tool_result json");
    let text_line = serde_json::to_string(&RunnerTurnEvent::TextDelta {
        delta: "Inspected README.".into(),
    })
    .expect("text json");

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let res = executor
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-sub-ev-1".into(),
                run_id: "run-sub-events-1".into(),
                turn_id: None,
                kind: TurnJobKind::Subagent,
                isolation: String::new(),
                payload: serde_json::json!({
                    "prompt": "inspect readme",
                    "isolated": false,
                    "custom_command": [
                        "/bin/sh",
                        "-c",
                        format!(
                            "printf '%s\\n' '{}' && printf '%s\\n' '{}' && printf '%s\\n' '{}'",
                            tool_call_line, tool_result_line, text_line
                        )
                    ]
                }),
            },
            CancellationToken::new(),
            ev_tx,
        )
        .await;

    assert!(res.ok, "subagent job failed: {:?}", res.error);
    assert_eq!(res.result["tool_calls"].as_i64(), Some(1));

    let mut forwarded = Vec::new();
    while let Ok(ev) = ev_rx.try_recv() {
        forwarded.push(ev);
    }
    assert_eq!(
        forwarded.len(),
        2,
        "expected only ToolCall and ToolResult to be forwarded, got: {forwarded:?}"
    );
    assert!(matches!(
        &forwarded[0],
        RunnerTurnEvent::ToolCall { call_id, tool, .. }
            if call_id == "call-sub-read-1" && tool == "Read"
    ));
    assert!(matches!(
        &forwarded[1],
        RunnerTurnEvent::ToolResult { call_id, tool, is_error, .. }
            if call_id == "call-sub-read-1" && tool == "Read" && !is_error
    ));
}

#[test]
fn stored_run_events_redact_secrets_and_skip_streaming_deltas() {
    use vesper_harness::core::{Event, EventType, payload};

    let secret = "ghp_supersecrettoken".to_string();
    let call = Event::new(
        EventType::ToolCall,
        payload(
            serde_json::json!({"tool": "Bash", "input": {"command": format!("echo {secret}")}}),
        ),
    );
    let Some(RunnerTurnEvent::RunEvent {
        event_type,
        payload: stored,
    }) = crate::stored_run_event(&call, std::slice::from_ref(&secret))
    else {
        panic!("tool calls are stored");
    };
    assert_eq!(event_type, "tool_call");
    assert_eq!(stored["tool"], "Bash");
    assert_eq!(stored["input"]["command"], "echo [redacted]");

    let full = Event::new(
        EventType::Message,
        payload(serde_json::json!({"role": "assistant", "text": "Let me check."})),
    );
    assert!(crate::stored_run_event(&full, &[]).is_some());
    let delta = Event::new(
        EventType::Message,
        payload(serde_json::json!({"role": "assistant", "text": "Let", "streaming": true})),
    );
    assert!(crate::stored_run_event(&delta, &[]).is_none());
}

// A login file in the checkout is kept out of a shadow checkpoint even when
// the turn's own exclusion list is empty, and the checkout's exclude file
// lists the anchored login patterns once.
#[tokio::test]
async fn shadow_checkpoint_and_exclude_file_omit_harness_login_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_remote, _seed_sha) = create_bare_remote_with_seed_commit(tmp.path());
    let checkout = tmp.path().join("checkout");
    git_sync(
        tmp.path(),
        &[
            "clone",
            &bare_remote.to_string_lossy(),
            &checkout.to_string_lossy(),
        ],
    );
    git_sync(&checkout, &["config", "user.name", "T"]);
    git_sync(&checkout, &["config", "user.email", "t@x"]);
    std::fs::write(checkout.join("README.md"), "dirty\n").expect("dirty readme");
    std::fs::create_dir_all(checkout.join(".claude")).expect("mkdir .claude");
    std::fs::write(checkout.join(".claude/.credentials.json"), "{\"t\":1}").expect("write login");

    let env = BTreeMap::new();
    let out = crate::git::capture_and_push_shadow_checkpoint(
        &checkout,
        &tmp.path().join("scratch"),
        "turn-login",
        "login-branch",
        &env,
        &[],
    )
    .await;
    assert!(out.checkpoint_error.is_none(), "{out:?}");
    let sha = out.commit_sha.expect("checkpoint commit");
    let tree = git_sync(&checkout, &["ls-tree", "-r", "--name-only", &sha]);
    assert!(tree.lines().any(|l| l == "README.md"), "{tree}");
    assert!(!tree.contains(".credentials.json"), "{tree}");

    crate::git::ensure_local_exclude_patterns(&checkout, &env).await;
    crate::git::ensure_local_exclude_patterns(&checkout, &env).await;
    let exclude = std::fs::read_to_string(checkout.join(".git/info/exclude")).expect("exclude");
    for path in vesper_harness::login_files::HARNESS_LOGIN_FILES {
        let pattern = format!("/{path}");
        assert_eq!(
            exclude.lines().filter(|l| *l == pattern).count(),
            1,
            "{exclude}"
        );
    }
    assert!(git_sync(&checkout, &["status", "--porcelain"]).contains("README.md"));
    assert!(!git_sync(&checkout, &["status", "--porcelain", "-uall"]).contains(".claude"));
}

fn clone_with_identity(tmp: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let (bare_remote, _seed_sha) = create_bare_remote_with_seed_commit(tmp);
    let checkout = tmp.join("checkout");
    git_sync(
        tmp,
        &[
            "clone",
            &bare_remote.to_string_lossy(),
            &checkout.to_string_lossy(),
        ],
    );
    git_sync(&checkout, &["config", "user.name", "T"]);
    git_sync(&checkout, &["config", "user.email", "t@x"]);
    (bare_remote, checkout)
}

// An unpushed commit that added a login file is never pushed: the checkpoint
// is skipped with an error, and the remote gets no checkpoint ref.
#[tokio::test]
async fn shadow_checkpoint_refuses_login_file_in_unpushed_history() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_remote, checkout) = clone_with_identity(tmp.path());
    std::fs::create_dir_all(checkout.join(".claude")).expect("mkdir .claude");
    std::fs::write(checkout.join(".claude/.credentials.json"), "{\"t\":1}").expect("write login");
    git_sync(&checkout, &["add", "-f", "-A"]);
    git_sync(&checkout, &["commit", "-m", "agent adds login"]);
    std::fs::write(checkout.join("README.md"), "dirty\n").expect("dirty readme");

    let env = BTreeMap::new();
    let out = crate::git::capture_and_push_shadow_checkpoint(
        &checkout,
        &tmp.path().join("scratch"),
        "turn-hist",
        "hist-branch",
        &env,
        &[],
    )
    .await;
    assert!(out.commit_sha.is_some(), "{out:?}");
    let err = out.checkpoint_error.expect("checkpoint error");
    assert!(err.contains("harness login file"), "{err}");
    let refs = git_sync(&bare_remote, &["for-each-ref", "refs/vesper"]);
    assert!(refs.is_empty(), "{refs}");
}

// A login file HEAD already tracks keeps HEAD's content in the checkpoint
// even when the worktree copy was overwritten.
#[tokio::test]
async fn shadow_checkpoint_keeps_head_content_of_tracked_login_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_remote, checkout) = clone_with_identity(tmp.path());
    std::fs::create_dir_all(checkout.join(".codex")).expect("mkdir .codex");
    std::fs::write(checkout.join(".codex/auth.json"), "head-content\n").expect("write auth");
    git_sync(&checkout, &["add", "-f", "-A"]);
    git_sync(&checkout, &["commit", "-m", "track auth"]);
    git_sync(&checkout, &["push", "origin", "HEAD:main"]);
    git_sync(&checkout, &["fetch", "origin"]);
    std::fs::write(checkout.join(".codex/auth.json"), "live-secret\n").expect("overwrite auth");
    std::fs::write(checkout.join("README.md"), "dirty\n").expect("dirty readme");

    let env = BTreeMap::new();
    let out = crate::git::capture_and_push_shadow_checkpoint(
        &checkout,
        &tmp.path().join("scratch"),
        "turn-tracked",
        "tracked-branch",
        &env,
        &[],
    )
    .await;
    assert!(out.checkpoint_error.is_none(), "{out:?}");
    let sha = out.commit_sha.expect("checkpoint commit");
    assert_eq!(
        git_sync(&checkout, &["show", &format!("{sha}:.codex/auth.json")]),
        "head-content"
    );
    assert_eq!(
        git_sync(&checkout, &["show", &format!("{sha}:README.md")]),
        "dirty"
    );
    let refs = git_sync(&bare_remote, &["for-each-ref", "refs/vesper"]);
    assert!(refs.contains("tracked-branch"), "{refs}");
}

fn command_executor(data_dir: &std::path::Path, script: &str) -> ProcessTurnExecutor {
    ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig {
            data_dir: data_dir.to_path_buf(),
            binary_overrides: BTreeMap::new(),
            custom_command: Some(vec!["/bin/sh".into(), "-c".into(), script.into()]),
            sandbox_mode: NodeSandboxMode::Process,
            extra_env: BTreeMap::new(),
        },
        None,
    )
}

async fn run_command_turn(
    exec: &ProcessTurnExecutor,
    spec: PreparedTurnSpec,
) -> (Result<TurnSettlement, NodeError>, Vec<RunnerTurnEvent>) {
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let res = exec
        .execute_turn(TurnExecutionContext {
            lease_id: format!("lease-{}", spec.turn_id),
            spec,
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await;
    let mut events = Vec::new();
    while let Ok(ev) = event_rx.try_recv() {
        events.push(ev);
    }
    (res, events)
}

fn process_alive(pid: u32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // Field 3 is the state; a zombie is already dead.
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state != "Z"),
        Err(_) => false,
    }
}

#[tokio::test]
async fn agent_env_drops_node_secrets_and_large_prompt_goes_to_private_file() {
    let _env_guard = ENV_TEST_RWLOCK.write().await;
    // SAFETY: serialized with every env-reading test via `ENV_TEST_RWLOCK`.
    unsafe {
        std::env::set_var("RUNNER_NODE_TOKEN", "node-token-must-not-leak");
        std::env::set_var("SECRETS_KEY", "secrets-key-must-not-leak");
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(
        tmp.path(),
        "printf 'TOK=%s SK=%s INLINE=%s TDB=%s\\n' \"${RUNNER_NODE_TOKEN:-unset}\" \
         \"${SECRETS_KEY:-unset}\" \"${VESPER_TURN_PROMPT:-unset}\" \"${TEST_DATABASE_URL:-unset}\"; \
         printf 'SIZE=%s MODE=%s\\n' \"$(wc -c < \"$VESPER_TURN_PROMPT_FILE\" | tr -d ' ')\" \
         \"$(stat -c %a \"$VESPER_TURN_PROMPT_FILE\" 2>/dev/null || stat -f %Lp \"$VESPER_TURN_PROMPT_FILE\")\"",
    );
    let mut env = BTreeMap::new();
    env.insert("TEST_DATABASE_URL".to_string(), "pg-turn".to_string());
    let prompt = "p".repeat(200 * 1024);
    let (res, _) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-env-1".into(),
            run_id: "run-env-1".into(),
            backend: "command".into(),
            prompt,
            env,
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    unsafe {
        std::env::remove_var("RUNNER_NODE_TOKEN");
        std::env::remove_var("SECRETS_KEY");
    }
    let settlement = res.expect("turn with a 200 KiB prompt must spawn");
    assert_eq!(settlement.exit_code, Some(0), "{:?}", settlement.error);
    let text = settlement.final_text;
    assert!(
        // The turn's own TEST_DATABASE_URL arrives (and, as a launch env
        // value, is redacted from what the agent prints).
        text.contains("TOK=unset SK=unset INLINE=unset TDB=[redacted]"),
        "{text}"
    );
    assert!(text.contains("SIZE=204800 MODE=600"), "{text}");
}

#[tokio::test]
async fn harness_config_is_private_and_login_files_never_follow_repo_symlinks() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let fake_claude = tmp.path().join("fake-claude.sh");
    std::fs::write(&fake_claude, "#!/bin/sh\nexit 0\n").expect("write fake claude");
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let data_dir = tmp.path().join("data");
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig {
            data_dir: data_dir.clone(),
            binary_overrides: BTreeMap::from([("claude".to_string(), fake_claude)]),
            custom_command: None,
            sandbox_mode: NodeSandboxMode::Process,
            extra_env: BTreeMap::new(),
        },
        None,
    );
    let spec = PreparedTurnSpec {
        turn_id: "turn-cfg-1".into(),
        run_id: "run-cfg-1".into(),
        seq: 1,
        backend: "claude-code".into(),
        prompt: "hi".into(),
        mcp_url: Some("http://127.0.0.1:9/mcp".into()),
        mcp_token: Some("mcp-bearer-token-123".into()),
        ..PreparedTurnSpec::default()
    };
    let _ = run_command_turn(&exec, spec.clone()).await;
    let ws = exec.workspace_dir_for_run("run-cfg-1").expect("ws");
    let mcp = ws.join(".vesper-run/mcp.json");
    assert!(mcp.is_file(), "claude invocation writes {}", mcp.display());
    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(&mcp), 0o600);
    assert_eq!(mode(&ws.join(".vesper-run")), 0o700);

    // A repository linking `.claude` to a tracked dir must not receive a
    // mirrored credential file, and the error must not carry its content.
    let ws2 = exec.workspace_dir_for_run("run-cfg-2").expect("ws2");
    std::fs::create_dir_all(ws2.join("docs")).expect("mkdir docs");
    std::os::unix::fs::symlink("docs", ws2.join(".claude")).expect("symlink");
    let mut files = BTreeMap::new();
    files.insert(
        ".claude/tool-token.json".to_string(),
        "{\"token\":\"login-secret-abcdefghijkl\"}".to_string(),
    );
    let err = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-cfg-2".into(),
            run_id: "run-cfg-2".into(),
            credentials: PreparedCredentialBundle {
                files,
                ..PreparedCredentialBundle::default()
            },
            ..spec
        },
    )
    .await
    .0
    .expect_err("login file behind a symlink must be refused");
    assert!(matches!(err, NodeError::InvalidInput(_)), "{err:?}");
    assert!(!err.to_string().contains("login-secret"));
    assert!(!ws2.join("docs/tool-token.json").exists());
    // The guard cleaned its scratch copy too.
    let leftovers: Vec<_> = std::fs::read_dir(data_dir.join("scratch"))
        .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

/// An aside's turn runs in a scratch folder inside its parent's checkout:
/// it reads the parent's files, writes only inside the scratch, the scratch
/// is gone afterwards, and the aside gets no workspace of its own.
#[tokio::test]
async fn aside_turn_reads_its_parents_workspace_from_a_scratch_inside_it() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(
        tmp.path(),
        "printf 'CWD=%s\n' \"$(pwd -P)\"; printf 'NOTE=%s\n' \"$(cat ../../../notes.txt)\"; \
         echo scratch > own.txt; ls -a .",
    );
    let parent = exec.workspace_dir_for_run("run-parent").expect("parent ws");
    std::fs::create_dir_all(parent.join("src")).expect("mkdir parent");
    std::fs::write(parent.join("notes.txt"), "from the parent").expect("write");
    let before = list_tree(&parent);
    let (res, events) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-aside-1".into(),
            run_id: "run-aside".into(),
            seq: 1,
            backend: "command".into(),
            prompt: "what is in notes?".into(),
            parent_workspace_run_id: Some("run-parent".into()),
            instant_chat: true,
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let settlement = res.expect("aside turn");
    assert_eq!(settlement.exit_code, Some(0), "{:?}", settlement.error);
    let scratch = std::fs::canonicalize(&parent)
        .expect("canonical parent")
        .join(".vesper-run/asides/run-aside");
    let text = settlement.final_text;
    assert!(
        text.contains(&format!("CWD={}", scratch.display())),
        "the aside runs in its scratch: {text}"
    );
    assert!(text.contains("NOTE=from the parent"), "{text}");
    assert!(text.contains("own.txt"), "{text}");
    let ready = events.iter().find_map(|e| match e {
        RunnerTurnEvent::Lifecycle { state, detail } if state == "workspace_ready" => {
            detail.clone()
        }
        _ => None,
    });
    assert!(
        ready.is_some_and(|d| d.ends_with(".vesper-run/asides/run-aside")),
        "workspace_ready names the scratch"
    );
    // The scratch is removed; nothing else in the parent changed.
    assert!(!parent.join(".vesper-run/asides/run-aside").exists());
    let after: Vec<String> = list_tree(&parent)
        .into_iter()
        .filter(|p| !p.starts_with(".vesper-run"))
        .collect();
    assert_eq!(after, before);
    assert!(
        !exec
            .workspace_dir_for_run("run-aside")
            .expect("own ws")
            .exists(),
        "an aside in its parent's checkout makes no workspace of its own"
    );
}

/// Without the parent's workspace on this node an aside runs in its own
/// workspace, as it did before.
#[tokio::test]
async fn aside_turn_falls_back_to_its_own_workspace_when_the_parent_is_missing() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(tmp.path(), "printf 'CWD=%s\n' \"$(pwd -P)\"");
    let (res, _) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-aside-2".into(),
            run_id: "run-aside-2".into(),
            seq: 1,
            backend: "command".into(),
            prompt: "hi".into(),
            parent_workspace_run_id: Some("run-gone".into()),
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let settlement = res.expect("aside turn");
    assert_eq!(settlement.exit_code, Some(0), "{:?}", settlement.error);
    let own = std::fs::canonicalize(exec.workspace_dir_for_run("run-aside-2").expect("ws"))
        .expect("own workspace exists");
    assert!(
        settlement
            .final_text
            .contains(&format!("CWD={}", own.display())),
        "{}",
        settlement.final_text
    );
    assert!(!exec.workspace_dir_for_run("run-gone").expect("ws").exists());
}

/// The harness of an aside in its parent's checkout is pointed at it as a
/// read dir (Claude Code: `--add-dir`) and told so in its appended system
/// prompt; its config lands in the scratch, not in the parent's `.vesper-run`.
#[tokio::test]
async fn aside_harness_gets_the_parent_as_a_read_dir_and_a_note() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let record = tmp.path().join("claude-args.txt");
    let fake_claude = tmp.path().join("fake-claude.sh");
    std::fs::write(
        &fake_claude,
        format!(
            "#!/bin/sh\n{{ pwd -P; ls .vesper-run; for a in \"$@\"; do printf '%s\\n' \"$a\"; done; }} > '{}'\nexit 0\n",
            record.display()
        ),
    )
    .expect("write fake claude");
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let data_dir = tmp.path().join("data");
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig {
            data_dir: data_dir.clone(),
            binary_overrides: BTreeMap::from([("claude".to_string(), fake_claude)]),
            custom_command: None,
            sandbox_mode: NodeSandboxMode::Process,
            extra_env: BTreeMap::new(),
        },
        None,
    );
    let parent = exec.workspace_dir_for_run("run-parent").expect("parent ws");
    std::fs::create_dir_all(parent.join(".vesper-run")).expect("mkdir parent");
    std::fs::write(parent.join(".vesper-run/mcp.json"), "{\"parent\":true}").expect("write");
    let _ = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-aside-3".into(),
            run_id: "run-aside-3".into(),
            seq: 1,
            backend: "claude-code".into(),
            prompt: "hi".into(),
            system_append: Some("Answer briefly.".into()),
            mcp_url: Some("http://127.0.0.1:9/mcp".into()),
            mcp_token: Some("aside-token-123456".into()),
            parent_workspace_run_id: Some("run-parent".into()),
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let recorded = std::fs::read_to_string(&record).expect("fake claude ran");
    let lines: Vec<&str> = recorded.lines().collect();
    let scratch = std::fs::canonicalize(&parent)
        .expect("canonical")
        .join(".vesper-run/asides/run-aside-3");
    assert_eq!(
        lines.first().copied(),
        Some(scratch.to_string_lossy().as_ref())
    );
    assert!(lines.contains(&"mcp.json"), "{recorded}");
    let add_dir = format!("--add-dir={}", parent.display());
    assert!(lines.contains(&add_dir.as_str()), "{recorded}");
    assert!(
        recorded.contains("Answer briefly.")
            && recorded.contains(&format!("attached read-only at `{}`", parent.display())),
        "{recorded}"
    );
    // The parent's own config is untouched and the scratch is gone.
    assert_eq!(
        std::fs::read_to_string(parent.join(".vesper-run/mcp.json")).expect("parent mcp"),
        "{\"parent\":true}"
    );
    assert!(!scratch.exists());
}

/// A host chat with a git SSH key keeps its CLI warm between turns: the key
/// sits in a folder the warm session owns, which outlives each turn but not
/// the session.
#[tokio::test]
async fn host_chat_with_an_ssh_key_reuses_its_warm_session() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    // A bidirectional Claude Code stand-in. Only a reused process can answer
    // "answer 2"; each answer says whether `GIT_SSH_COMMAND`'s key is there.
    let fake_claude = tmp.path().join("fake-claude.sh");
    std::fs::write(
        &fake_claude,
        r#"#!/bin/sh
eval "set -- $GIT_SSH_COMMAND"
key=$3
n=0
while read -r line; do
    case "$line" in
    *'"control_request"'*)
        id=$(printf '%s' "$line" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
        printf '{"type":"control_response","response":{"request_id":"%s","subtype":"success"}}\n' "$id"
        continue ;;
    esac
    n=$((n + 1))
    if [ -r "$key" ]; then k=ok; else k=missing; fi
    text="answer $n pid=$$ key=$k"
    printf '{"type":"assistant","session_id":"test-session","message":{"content":[{"type":"text","text":"%s"}]}}\n' "$text"
    printf '{"type":"result","subtype":"success","session_id":"test-session","result":"%s"}\n' "$text"
done
"#,
    )
    .expect("write fake claude");
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let data_dir = tmp.path().join("data");
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig {
            data_dir: data_dir.clone(),
            binary_overrides: BTreeMap::from([("claude".to_string(), fake_claude)]),
            custom_command: None,
            sandbox_mode: NodeSandboxMode::Process,
            extra_env: BTreeMap::new(),
        },
        None,
    );
    let turn = |seq: i32| PreparedTurnSpec {
        turn_id: format!("turn-warm-{seq}"),
        run_id: "run-warm-ssh".into(),
        workspace_id: "ws-warm".into(),
        chat_id: Some("chat-warm".into()),
        seq,
        backend: "claude-code".into(),
        prompt: format!("question {seq}"),
        resume_session_id: (seq > 1).then(|| "test-session".to_string()),
        mcp_url: Some("http://127.0.0.1:9/mcp".into()),
        mcp_token: Some("warm-token-123456".into()),
        instant_chat: true,
        timeout_secs: Some(20),
        credentials: PreparedCredentialBundle {
            ssh_private_key: Some("warm-session-ssh-key-fixture\n".into()),
            known_hosts: Some("github.com ssh-ed25519 AAAAfixture\n".into()),
            ..PreparedCredentialBundle::default()
        },
        ..PreparedTurnSpec::default()
    };
    let session_mode = |events: &[RunnerTurnEvent]| {
        events.iter().find_map(|e| match e {
            RunnerTurnEvent::RunEvent { payload, .. } if payload["state"] == "turn_timing" => {
                payload["session_mode"].as_str().map(str::to_owned)
            }
            _ => None,
        })
    };
    let scratch_dirs = || -> Vec<std::path::PathBuf> {
        std::fs::read_dir(data_dir.join("scratch"))
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default()
    };

    let (first, events) = run_command_turn(&exec, turn(1)).await;
    let first = first.expect("first turn").final_text;
    assert!(
        first.starts_with("answer 1 ") && first.ends_with(" key=ok"),
        "{first}"
    );
    assert_eq!(session_mode(&events).as_deref(), Some("opened"));
    let pid = first.split_whitespace().nth(2).expect("pid").to_owned();

    let (second, events) = run_command_turn(&exec, turn(2)).await;
    let second = second.expect("second turn").final_text;
    assert_eq!(
        second,
        format!("answer 2 {pid} key=ok"),
        "same process, key still there"
    );
    assert_eq!(session_mode(&events).as_deref(), Some("reused"));

    // Parked, the session keeps only its own key folder; ending the session
    // zeroes and removes it.
    let parked = scratch_dirs();
    assert_eq!(parked.len(), 1, "{parked:?}");
    assert!(parked[0].join("ssh_private_key").exists());
    exec.clear_idle_sessions();
    assert!(scratch_dirs().is_empty(), "{:?}", scratch_dirs());
}

fn list_tree(root: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            out.push(p.strip_prefix(root).unwrap_or(&p).display().to_string());
            if p.is_dir() {
                walk(root, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn shared_workspace_guard_never_deletes_the_turns_credential_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir");
    let scratch = tmp.path().join("scratch");
    // A workspace-mirrored bundle file (harness login files never are).
    let login = ".config/tool/token.json";
    let bundle = |content: &str, extra: bool| {
        let mut files = BTreeMap::new();
        files.insert(login.to_string(), content.to_string());
        if extra {
            files.insert(
                ".vesper-run/extra.json".to_string(),
                "extra-secret".to_string(),
            );
        }
        PreparedCredentialBundle {
            files,
            ..PreparedCredentialBundle::default()
        }
    };
    let turn = ZeroizingCredentialGuard::materialize_for_workspace(
        &scratch,
        Some(&ws),
        &BTreeMap::new(),
        bundle("turn-login-content", false),
    )
    .expect("turn guard");
    let job = ZeroizingCredentialGuard::materialize_for_shared_workspace(
        &scratch,
        Some(&ws),
        &BTreeMap::new(),
        bundle("job-login-content", true),
    )
    .expect("job guard");
    assert!(job.materialized_files().contains(&ws.join(login)));
    assert_eq!(
        std::fs::read_to_string(ws.join(login)).expect("read"),
        "turn-login-content",
        "a mid-turn job must not overwrite the turn's live login"
    );
    assert!(ws.join(".vesper-run/extra.json").is_file());
    drop(job);
    assert_eq!(
        std::fs::read_to_string(ws.join(login)).expect("turn login survives the job"),
        "turn-login-content"
    );
    assert!(!ws.join(".vesper-run/extra.json").exists());
    drop(turn);
    assert!(!ws.join(login).exists());
}

#[tokio::test]
async fn agent_output_errors_and_transcript_are_redacted() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(
        tmp.path(),
        "cat .vesper-run/login.json; echo; echo \"stderr: $TOKEN_X\" >&2; exit 3",
    );
    let mut env = BTreeMap::new();
    env.insert("TOKEN_X".to_string(), "env-secret-xyz".to_string());
    let mut files = BTreeMap::new();
    files.insert(
        ".vesper-run/login.json".to_string(),
        "{\"accessToken\":\"file-secret-content-1234\"}".to_string(),
    );
    let (res, events) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-redact-1".into(),
            run_id: "run-redact-1".into(),
            backend: "command".into(),
            prompt: "x".into(),
            credentials: PreparedCredentialBundle {
                env,
                files,
                ..PreparedCredentialBundle::default()
            },
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let settlement = res.expect("turn");
    assert_eq!(settlement.exit_code, Some(3));
    let error = settlement.error.unwrap_or_default();
    assert!(error.contains("[redacted]"), "{error}");
    assert!(!error.contains("env-secret-xyz"), "{error}");
    assert!(!settlement.final_text.contains("file-secret-content"));
    let all_events = serde_json::to_string(&events).expect("events json");
    assert!(!all_events.contains("file-secret-content"), "{all_events}");
    assert!(all_events.contains("[redacted]"), "{all_events}");
}

#[tokio::test]
async fn timeout_kills_the_process_group_and_orphans_cannot_hang_a_turn() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(tmp.path(), "sleep 600 & echo \"BG=$!\"; sleep 600");
    let started = std::time::Instant::now();
    let (res, _) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-timeout-1".into(),
            run_id: "run-timeout-1".into(),
            backend: "command".into(),
            prompt: "x".into(),
            timeout_secs: Some(1),
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let settlement = res.expect("timed-out turn settles");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(
        settlement.error.as_deref(),
        Some("turn execution timed out")
    );
    let bg_pid: u32 = settlement
        .final_text
        .trim()
        .strip_prefix("BG=")
        .and_then(|p| p.parse().ok())
        .expect("background pid printed");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while process_alive(bg_pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !process_alive(bg_pid),
        "grandchild {bg_pid} survived the kill"
    );

    // The harness exits but a backgrounded child keeps stdout open.
    let exec = command_executor(tmp.path(), "(sleep 600; echo late) & echo done");
    let started = std::time::Instant::now();
    let (res, _) = run_command_turn(
        &exec,
        PreparedTurnSpec {
            turn_id: "turn-orphan-1".into(),
            run_id: "run-orphan-1".into(),
            backend: "command".into(),
            prompt: "x".into(),
            ..PreparedTurnSpec::default()
        },
    )
    .await;
    let settlement = res.expect("orphaned turn settles");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(settlement.exit_code, Some(0));
    assert_eq!(settlement.final_text.trim(), "done");
}

#[tokio::test]
async fn pr_gate_runs_in_repo_dir_with_bounded_redacted_output() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = command_executor(tmp.path(), "true");
    let ws = exec.workspace_dir_for_run("run-gate-cwd-1").expect("ws");
    std::fs::create_dir_all(ws.join("sub")).expect("mkdir sub");
    let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
    let res = exec
        .execute_turn_job(
            TurnJobRequest {
                job_id: "job-gate-cwd-1".into(),
                run_id: "run-gate-cwd-1".into(),
                turn_id: None,
                kind: TurnJobKind::PrGate,
                isolation: String::new(),
                payload: serde_json::json!({
                    "directory": "sub",
                    "env": {"GATE_SECRET": "gate-secret-value"},
                    "checks": [{
                        "name": "cwd",
                        "command": "pwd; echo \"$GATE_SECRET\"; head -c 300000 /dev/zero | tr '\\000' a; echo; echo END",
                    }],
                }),
            },
            CancellationToken::new(),
            ev_tx,
        )
        .await;
    assert!(res.ok, "{:?}", res.error);
    let output = res.result["checks"][0]["output"].as_str().expect("output");
    let first = output.lines().next().unwrap_or_default();
    assert!(first.ends_with("/sub"), "gate cwd was {first}");
    assert!(output.contains("[redacted]") && !output.contains("gate-secret-value"));
    assert!(output.contains("bytes truncated"), "head+tail kept");
    assert!(output.trim_end().ends_with("END"), "tail kept");
    assert!(output.len() <= 64 * 1024);
}

#[test]
fn executor_startup_sweeps_stale_credential_scratch_dirs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let stale = tmp.path().join("scratch/turn-creds-crashed/files/.claude");
    std::fs::create_dir_all(&stale).expect("mkdir");
    std::fs::write(stale.join(".credentials.json"), "stale-secret").expect("seed");
    let keep = tmp.path().join("scratch/subagent-worktrees");
    std::fs::create_dir_all(&keep).expect("mkdir");
    let _exec = command_executor(tmp.path(), "true");
    assert!(!tmp.path().join("scratch/turn-creds-crashed").exists());
    assert!(keep.is_dir());
}

#[test]
fn context_tracker_reports_only_changed_sizes() {
    let mut t = crate::ContextTracker::default();
    assert!(t.observe(0).is_none(), "no request yet");
    let Some(RunnerTurnEvent::Usage { usage }) = t.observe(1_200) else {
        panic!("a first size is reported");
    };
    assert_eq!(usage.context_tokens, 1_200);
    assert_eq!(usage.input_tokens, 0, "a context report carries no usage");
    assert!(
        t.observe(1_200).is_none(),
        "an unchanged size is not resent"
    );
    assert!(t.observe(0).is_none(), "an unknown size keeps the last one");
    assert_eq!(t.last(), 1_200);
    assert!(t.observe(900).is_some(), "a compacted context is reported");
    assert_eq!(t.last(), 900);
}

// A harness login file in the bundle is home-relative: it stays in the
// scratch directory and never lands in the checkout, while other bundle
// files are still mirrored into the workspace.
#[test]
fn materialize_for_workspace_never_writes_login_files_into_workspace() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let ws_dir = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("mkdir workspace");

    let mut files = BTreeMap::new();
    for login in vesper_harness::login_files::HARNESS_LOGIN_FILES {
        files.insert((*login).to_string(), "{\"token\":\"live\"}".to_string());
    }
    files.insert(
        ".vesper-run/auth/profile.json".to_string(),
        "{\"k\":1}".to_string(),
    );
    let bundle = PreparedCredentialBundle {
        files,
        ..PreparedCredentialBundle::default()
    };

    let guard = ZeroizingCredentialGuard::materialize_for_workspace(
        &tmp.path().join("scratch"),
        Some(&ws_dir),
        &BTreeMap::new(),
        bundle,
    )
    .expect("materialize credentials");

    for login in vesper_harness::login_files::HARNESS_LOGIN_FILES {
        assert!(
            !ws_dir.join(login).exists(),
            "{login} must not be written into the workspace"
        );
        assert!(
            guard.scratch_dir().join("files").join(login).exists(),
            "{login} must still be materialized in scratch"
        );
    }
    assert!(ws_dir.join(".vesper-run/auth/profile.json").exists());
    assert!(
        guard
            .materialized_files()
            .iter()
            .all(|p| !p.starts_with(&ws_dir) || p.ends_with(".vesper-run/auth/profile.json")),
        "only non-login files may be tracked in the workspace"
    );
}

#[test]
fn isolation_mismatch_rejects_cross_isolation_turns() {
    use crate::link::isolation_mismatch;
    // Host node: refuses empty and explicit microvm specs, accepts host.
    let host_vs_empty = isolation_mismatch("host", "").expect("host node rejects empty spec");
    assert!(host_vs_empty.contains("runs host"), "{host_vs_empty}");
    assert!(host_vs_empty.contains("needs microvm"), "{host_vs_empty}");
    assert!(isolation_mismatch("host", "microvm").is_some());
    assert!(isolation_mismatch("host", "host").is_none());
    // A host node runs contained turns too (sandboxed per turn).
    assert!(isolation_mismatch("host", "contained").is_none());
    let vm_vs_contained =
        isolation_mismatch("microvm", "contained").expect("microvm node rejects contained");
    assert!(
        vm_vs_contained.contains("needs contained"),
        "{vm_vs_contained}"
    );
    // Microvm node: refuses host specs, accepts empty and microvm.
    let vm_vs_host = isolation_mismatch("microvm", "host").expect("microvm node rejects host");
    assert!(vm_vs_host.contains("runs microvm"), "{vm_vs_host}");
    assert!(isolation_mismatch("microvm", "").is_none());
    assert!(isolation_mismatch("microvm", "microvm").is_none());
    assert!(isolation_mismatch("", "").is_none());
    // Config default is microvm.
    assert_eq!(
        NodeLinkConfig::new("http://x", "tok", "n").isolation,
        "microvm"
    );
}

#[test]
fn process_executor_config_extra_env_defaults_empty_and_builds() {
    let cfg = ProcessTurnExecutorConfig::from_env("/tmp/x");
    assert!(cfg.extra_env.is_empty());
    let cfg = cfg.with_extra_env(BTreeMap::from([("PATH".into(), "/a:/b".into())]));
    assert_eq!(cfg.extra_env.get("PATH").map(String::as_str), Some("/a:/b"));
}

/// Contained mode refuses a turn where the kernel can't enforce the policy
/// (Vesper's own microVM kernel has no Landlock), and never runs the command.
#[tokio::test]
async fn contained_turn_refuses_without_kernel_support() {
    let _env_guard = ENV_TEST_RWLOCK.read().await;
    if crate::contained::preflight().await.is_ok() {
        eprintln!("this machine runs contained turns; refusal path not exercised");
        return;
    }
    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("ran");
    // A host node (plain process mode) asked for a contained turn.
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(tmp.path().join("data"))
            .with_sandbox_mode(NodeSandboxMode::Process)
            .with_custom_command(vec!["touch".into(), marker.to_string_lossy().into_owned()]),
        None,
    );
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let res = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-contained-0".into(),
            spec: PreparedTurnSpec {
                turn_id: "turn-contained-0".into(),
                run_id: "run-contained-0".into(),
                backend: "command".into(),
                prompt: "x".into(),
                isolation: "contained".into(),
                ..PreparedTurnSpec::default()
            },
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await;
    let msg = match res {
        Err(e) => e.to_string(),
        Ok(s) => s.error.unwrap_or_default(),
    };
    assert!(msg.contains("contained sandbox unavailable"), "{msg}");
    assert!(!marker.exists(), "command ran without a sandbox");
}

/// A contained turn whose harness has no login it can use there is refused
/// before the harness starts: agy without one sat in a browser sign-in
/// for a minute and failed with "authentication failed or timed out".
#[tokio::test]
async fn contained_turn_without_a_login_fails_fast() {
    let _env_guard = ENV_TEST_RWLOCK.write().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let person = tmp.path().join("person");
    std::fs::create_dir_all(&person).expect("person home");
    let marker = tmp.path().join("ran");
    let fake_agy = tmp.path().join("agy");
    std::fs::write(
        &fake_agy,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .expect("write fake agy");
    std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake agy");
    let old_home = std::env::var_os("HOME");
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(true, Ordering::SeqCst);
    // SAFETY: serialized across env-mutating tests in this binary via ENV_TEST_RWLOCK.
    unsafe {
        std::env::set_var("HOME", &person);
    }
    let mut cfg = ProcessTurnExecutorConfig::from_env(tmp.path().join("data"))
        .with_sandbox_mode(NodeSandboxMode::Process);
    cfg.binary_overrides.insert("agy".into(), fake_agy);
    let exec = ProcessTurnExecutor::new(cfg, None);
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let res = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-contained-2".into(),
            spec: PreparedTurnSpec {
                turn_id: "turn-contained-2".into(),
                run_id: "run-contained-2".into(),
                backend: "antigravity".into(),
                prompt: "x".into(),
                isolation: "contained".into(),
                mcp_url: Some("http://127.0.0.1:8124/mcp".into()),
                ..PreparedTurnSpec::default()
            },
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await;
    unsafe {
        match old_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
    }
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(false, Ordering::SeqCst);
    match res {
        Err(NodeError::Auth(why)) => assert!(why.contains("Antigravity"), "{why}"),
        other => panic!("expected a login refusal, got {other:?}"),
    }
    assert!(!marker.exists(), "agy ran without a login");
}

/// A contained turn in Plan mode: the helper's policy grants the checkout
/// read-only and only the run's cache (where builds go) read-write, and the
/// policy hook isn't involved: the kernel holds the writes.
#[tokio::test]
async fn contained_plan_turn_grants_its_checkout_read_only() {
    let _env_guard = ENV_TEST_RWLOCK.write().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let policy_log = tmp.path().join("policy.json");
    let env_log = tmp.path().join("env.txt");
    let fake_helper = tmp.path().join("fake-sandbox-exec.sh");
    std::fs::write(
        &fake_helper,
        format!(
            "#!/bin/sh\nset -eu\nprintf '%s' \"$1\" > '{}'\nshift\n[ \"$1\" = '--' ]\nshift\nexec \"$@\"\n",
            policy_log.display()
        ),
    )
    .expect("write fake helper");
    std::fs::set_permissions(&fake_helper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake helper");
    let fake_bwrap = tmp.path().join("fake-bwrap.sh");
    std::fs::write(
        &fake_bwrap,
        "#!/bin/sh\nwhile [ \"$1\" != '--' ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .expect("write fake bwrap");
    std::fs::set_permissions(&fake_bwrap, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake bwrap");
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(true, Ordering::SeqCst);
    // SAFETY: serialized across env-mutating tests in this binary via ENV_TEST_RWLOCK.
    unsafe {
        std::env::set_var(crate::contained::SANDBOX_EXEC_BIN_ENV, &fake_helper);
        std::env::set_var("VESPER_BWRAP_BIN", &fake_bwrap);
    }
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Process)
            .with_custom_command(vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("env > '{}'; echo PLAN-OK", env_log.display()),
            ]),
        None,
    );
    assert!(
        exec.plan_write_guard_isolations().contains(&"contained"),
        "a host node guards contained Plan turns"
    );
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let settlement = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-plan-1".into(),
            spec: PreparedTurnSpec {
                turn_id: "turn-plan-1".into(),
                run_id: "run-plan-1".into(),
                backend: "command".into(),
                prompt: "x".into(),
                isolation: "contained".into(),
                mcp_url: Some("http://127.0.0.1:8123/mcp".into()),
                harness_options: BTreeMap::from([(
                    vesper_harness::agentdef::OPTION_PLAN_MODE.to_owned(),
                    "true".to_owned(),
                )]),
                ..PreparedTurnSpec::default()
            },
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await;
    unsafe {
        std::env::remove_var(crate::contained::SANDBOX_EXEC_BIN_ENV);
        std::env::remove_var("VESPER_BWRAP_BIN");
    }
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(false, Ordering::SeqCst);
    let settlement = settlement.expect("contained plan turn");
    assert_eq!(settlement.final_text.trim(), "PLAN-OK", "{settlement:?}");

    let policy: crate::contained::ContainedPolicy =
        serde_json::from_str(&std::fs::read_to_string(&policy_log).expect("policy log"))
            .expect("policy json");
    let data = std::fs::canonicalize(&data_dir).expect("canonical data");
    let ws = std::fs::canonicalize(exec.workspace_dir_for_run("run-plan-1").unwrap())
        .expect("canonical ws");
    let cache = data.join("cache/runs/run-plan-1");
    assert!(!policy.rw.contains(&ws), "checkout writable: {policy:?}");
    assert!(policy.ro.contains(&ws), "checkout unreadable: {policy:?}");
    assert!(policy.rw.contains(&cache), "{policy:?}");
    let env = std::fs::read_to_string(&env_log).expect("env log");
    let target = cache.join("plan/target/run-plan-1");
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        assert!(
            env.contains(&format!("CARGO_TARGET_DIR={}", target.display())),
            "{env}"
        );
    }
    assert!(
        env.contains(&format!("TMPDIR={}", cache.join("tmp").display())),
        "{env}"
    );
}

/// The policy handed to the helper: this run's workspace and cache are
/// writable, the node data dir as a whole is not granted, the network is
/// the turn's proxy plus Vesper's MCP port, and the child gets the proxy
/// env and a private TMPDIR.
#[tokio::test]
async fn contained_turn_hands_policy_and_proxy_env_to_helper() {
    let _env_guard = ENV_TEST_RWLOCK.write().await;
    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let policy_log = tmp.path().join("policy.json");
    let env_log = tmp.path().join("env.txt");
    let fake_helper = tmp.path().join("fake-sandbox-exec.sh");
    std::fs::write(
        &fake_helper,
        format!(
            "#!/bin/sh\nset -eu\nprintf '%s' \"$1\" > '{}'\nshift\n[ \"$1\" = '--' ]\nshift\nexec \"$@\"\n",
            policy_log.display()
        ),
    )
    .expect("write fake helper");
    std::fs::set_permissions(&fake_helper, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake helper");
    // Linux wraps the helper in bubblewrap: a stand-in that runs what
    // follows its `--`.
    let fake_bwrap = tmp.path().join("fake-bwrap.sh");
    std::fs::write(
        &fake_bwrap,
        "#!/bin/sh\nwhile [ \"$1\" != '--' ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .expect("write fake bwrap");
    std::fs::set_permissions(&fake_bwrap, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake bwrap");
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(true, Ordering::SeqCst);
    // SAFETY: serialized across env-mutating tests in this binary via ENV_TEST_RWLOCK.
    unsafe {
        std::env::set_var(crate::contained::SANDBOX_EXEC_BIN_ENV, &fake_helper);
        std::env::set_var("VESPER_BWRAP_BIN", &fake_bwrap);
    }
    // A host node (plain process mode): the turn's isolation picks the sandbox.
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Process)
            .with_custom_command(vec![
                "/bin/sh".into(),
                "-c".into(),
                format!("env > '{}'; echo CONTAINED-OK", env_log.display()),
            ]),
        None,
    );
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let settlement = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-contained-1".into(),
            spec: PreparedTurnSpec {
                turn_id: "turn-contained-1".into(),
                run_id: "run-contained-1".into(),
                backend: "command".into(),
                prompt: "x".into(),
                isolation: "contained".into(),
                mcp_url: Some("http://127.0.0.1:8123/mcp".into()),
                ..PreparedTurnSpec::default()
            },
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await;
    unsafe {
        std::env::remove_var(crate::contained::SANDBOX_EXEC_BIN_ENV);
        std::env::remove_var("VESPER_BWRAP_BIN");
    }
    crate::contained::TEST_SKIP_SUPPORT_CHECK.store(false, Ordering::SeqCst);
    // The run is contained only while its turn runs.
    assert_eq!(
        exec.mode_for_run("run-contained-1"),
        NodeSandboxMode::Process
    );
    let settlement = settlement.expect("contained execute_turn");
    assert_eq!(
        settlement.final_text.trim(),
        "CONTAINED-OK",
        "{settlement:?}"
    );

    let policy: crate::contained::ContainedPolicy =
        serde_json::from_str(&std::fs::read_to_string(&policy_log).expect("policy log"))
            .expect("policy json");
    let data = std::fs::canonicalize(&data_dir).expect("canonical data");
    let ws = std::fs::canonicalize(exec.workspace_dir_for_run("run-contained-1").unwrap())
        .expect("canonical ws");
    let cache = data.join("cache/runs/run-contained-1");
    assert!(policy.rw.contains(&ws), "{policy:?}");
    assert!(policy.rw.contains(&cache), "{policy:?}");
    // Linux grants /tmp and $HOME too: inside bubblewrap both are the
    // sandbox's own empty tmpfs mounts, not the host's.
    let private: Vec<std::path::PathBuf> = if cfg!(target_os = "linux") {
        let mut v = vec![std::path::PathBuf::from("/tmp")];
        v.extend(std::env::var_os("HOME").map(std::path::PathBuf::from));
        v
    } else {
        Vec::new()
    };
    assert!(
        !policy
            .rw
            .iter()
            .chain(&policy.ro)
            .filter(|p| !private.contains(p))
            .any(|p| p == &data || data.starts_with(p) && p != std::path::Path::new("/")),
        "node data dir granted: {policy:?}"
    );
    let proxy_port = policy.proxy_port.expect("proxy port");
    assert_eq!(policy.localhost_ports, vec![8123]);
    // The person's harness config is never granted; the run has its own home.
    assert!(
        !policy
            .rw
            .iter()
            .chain(&policy.ro)
            .any(|p| p.ends_with(".claude")
                || p.ends_with(".claude.json")
                || p.ends_with(".codex")),
        "{policy:?}"
    );
    assert!(cache.join("home").is_dir());

    let env = std::fs::read_to_string(&env_log).expect("env log");
    assert!(
        env.contains(&format!("@127.0.0.1:{proxy_port}")),
        "no proxy env:\n{env}"
    );
    assert!(
        env.contains(&format!("TMPDIR={}", cache.join("tmp").display())),
        "{env}"
    );
    // Claude Code on macOS ignores TMPDIR; without its own override it
    // tries `/tmp/claude-<uid>`, which the sandbox denies.
    assert!(
        env.contains(&format!(
            "CLAUDE_CODE_TMPDIR={}",
            cache.join("tmp").display()
        )),
        "{env}"
    );
    // The proxy token is a secret like any other: it must not leak into output.
    assert!(!settlement.final_text.contains("nono:"), "{settlement:?}");
}

/// Subagent and gate jobs of a run follow its live contained turn, and the
/// run goes back to the node's own mode when the last turn ends.
#[test]
fn contained_runs_are_tracked_per_live_turn() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(tmp.path()).with_sandbox_mode(NodeSandboxMode::Process),
        None,
    );
    assert_eq!(exec.mode_for_run("r1"), NodeSandboxMode::Process);
    let a = exec.enter_contained_run("r1");
    let b = exec.enter_contained_run("r1");
    assert_eq!(exec.mode_for_run("r1"), NodeSandboxMode::Contained);
    assert_eq!(exec.mode_for_run("r2"), NodeSandboxMode::Process);
    drop(a);
    assert_eq!(exec.mode_for_run("r1"), NodeSandboxMode::Contained);
    drop(b);
    assert_eq!(exec.mode_for_run("r1"), NodeSandboxMode::Process);
    // A job the server stamps contained is contained with no live turn.
    assert_eq!(exec.mode_for("contained", "r1"), NodeSandboxMode::Contained);
    assert_eq!(
        exec.mode_for(" Contained ", "r9"),
        NodeSandboxMode::Contained
    );
    assert_eq!(exec.mode_for("", "r1"), NodeSandboxMode::Process);
    assert_eq!(exec.mode_for("host", "r1"), NodeSandboxMode::Process);
}

#[tokio::test]
async fn prepare_repo_checkouts_isolates_per_repo_checkpoints_and_supports_legacy_refs() {
    let tmp = tempfile::tempdir().expect("tempdir");

    let make_repo = |name: &str, base_content: &str| {
        let bare = tmp.path().join(format!("{name}.git"));
        let seed = tmp.path().join(format!("{name}-seed"));
        git_sync(
            tmp.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        git_sync(
            tmp.path(),
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                seed.to_str().unwrap(),
            ],
        );
        git_sync(&seed, &["checkout", "-q", "-B", "main"]);
        git_sync(&seed, &["config", "user.name", "Tester"]);
        git_sync(&seed, &["config", "user.email", "test@example.com"]);
        std::fs::write(seed.join("file.txt"), base_content).unwrap();
        git_sync(&seed, &["add", "file.txt"]);
        git_sync(&seed, &["commit", "-q", "-m", "base"]);
        git_sync(&seed, &["push", "-q", "origin", "main"]);
        (bare, seed)
    };

    let (bare_a, _seed_a) = make_repo("repo-a", "repo-a-base\n");
    let (bare_b, seed_b) = make_repo("repo-b", "repo-b-base\n");

    // Push a migrated legacy checkpoint ref ONLY to repo B (stored under the
    // hidden `refs/vesper/checkpoints/...` namespace while the DB holds the
    // legacy `vesper-checkpoint/...` name).
    std::fs::write(seed_b.join("file.txt"), "repo-b-checkpoint\n").unwrap();
    git_sync(&seed_b, &["add", "file.txt"]);
    git_sync(&seed_b, &["commit", "-q", "-m", "checkpoint"]);
    git_sync(
        &seed_b,
        &[
            "push",
            "-q",
            "origin",
            "HEAD:refs/vesper/checkpoints/chat/b/run-legacy",
        ],
    );

    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let legacy_name = "vesper-checkpoint/chat/b/run-legacy";
    let repos = vec![
        RepoCheckoutSpec {
            repo_id: "repo-a".into(),
            name: "repo-a".into(),
            clone_url: bare_a.to_str().unwrap().to_owned(),
            target_dir: "repo-a".into(),
            default_branch: Some("main".into()),
            checkout_ref: Some("main".into()),
            checkpoint_branch: None,
            writable: true,
        },
        RepoCheckoutSpec {
            repo_id: "repo-b".into(),
            name: "repo-b".into(),
            clone_url: bare_b.to_str().unwrap().to_owned(),
            target_dir: "repo-b".into(),
            default_branch: Some("main".into()),
            checkout_ref: Some("main".into()),
            checkpoint_branch: Some(legacy_name.into()),
            writable: true,
        },
    ];

    // Even when `turn_checkpoint_branch` mirrors repo B's checkpoint (as
    // `assemble_turn_spec` does), repo A must NOT attempt to fetch repo B's
    // checkpoint from repo A's origin, and repo B must hydrate its legacy ref.
    crate::git::prepare_repo_checkouts(
        &ws,
        &repos,
        true,
        Some(legacy_name),
        &BTreeMap::new(),
        "Tester",
        "test@example.com",
        &CancellationToken::new(),
    )
    .await
    .expect("multi-repo checkpoint hydration should succeed");

    assert_eq!(
        std::fs::read_to_string(ws.join("repo-a/file.txt")).unwrap(),
        "repo-a-base\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("repo-b/file.txt")).unwrap(),
        "repo-b-checkpoint\n"
    );
}

#[tokio::test]
async fn codex_one_shot_turn_closes_stdin_so_exec_does_not_hang() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().expect("tempdir");
    let data_dir = tmp.path().join("node-data");
    let fake_codex = tmp.path().join("fake-codex");
    // Real `codex exec` drains piped stdin to EOF even when given a positional
    // prompt ("Reading additional input from stdin..."). Keeping stdin open
    // deadlocks the turn until timeout.
    std::fs::write(
        &fake_codex,
        "#!/bin/sh\n\
         cat >/dev/null\n\
         printf '{\"type\":\"thread.started\",\"thread_id\":\"th_stdin_eof\"}\\n'\n\
         printf '{\"type\":\"item.completed\",\"item\":{\"id\":\"i1\",\"type\":\"agent_message\",\"text\":\"codex-ok\"}}\\n'\n\
         printf '{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}\\n'\n",
    )
    .expect("write fake-codex");
    let mut perms = std::fs::metadata(&fake_codex).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_codex, perms).expect("chmod fake-codex");

    let exec = ProcessTurnExecutor::new(
        ProcessTurnExecutorConfig::from_env(&data_dir)
            .with_sandbox_mode(NodeSandboxMode::Process)
            .with_binary_override("codex", &fake_codex),
        None,
    );
    let spec = PreparedTurnSpec {
        turn_id: "turn-codex-stdin".to_string(),
        run_id: "run-codex-stdin".to_string(),
        seq: 1,
        backend: "codex".to_string(),
        model: Some("gpt-6.3-astra".to_string()),
        prompt: "say hello".to_string(),
        timeout_secs: Some(3),
        ..PreparedTurnSpec::default()
    };
    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let settled = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-codex-stdin".to_string(),
            spec,
            cancel: CancellationToken::new(),
            steer_rx,
            event_tx,
        })
        .await
        .expect("codex turn should settle without timing out on open stdin");

    assert_eq!(settled.exit_code, Some(0));
    assert_eq!(settled.error, None);
    assert_eq!(settled.session_id.as_deref(), Some("th_stdin_eof"));
    assert_eq!(settled.final_text.trim(), "codex-ok");
}

#[test]
fn process_node_advertises_the_harnesses_whose_cli_it_finds() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let agy = bin.join("agy");
    std::fs::write(&agy, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
    let claude = dir.path().join("claude-override");
    std::fs::write(&claude, "#!/bin/sh\n").unwrap();

    let mut cfg = crate::executor::ProcessTurnExecutorConfig::from_env(dir.path());
    cfg.binary_overrides = [
        ("claude".to_owned(), claude),
        ("codex".to_owned(), dir.path().join("missing-codex")),
    ]
    .into_iter()
    .collect();
    cfg.extra_env
        .insert("PATH".into(), bin.to_string_lossy().into_owned());

    // Claude by its override, agy on PATH; codex's override doesn't exist,
    // and local runs in vesper itself.
    assert_eq!(
        cfg.harness_capabilities(),
        vec![
            "harness:claude-code".to_owned(),
            "harness:antigravity".to_owned(),
            "harness:local".to_owned(),
        ]
    );
}

#[tokio::test]
async fn cancelled_turn_still_pushes_shadow_checkpoint_of_dirty_worktree() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_remote, _seed_sha) = create_bare_remote_with_seed_commit(tmp.path());
    let ready_flag = tmp.path().join("dirty-ready");
    let data_dir = tmp.path().join("node-data");

    let script = format!(
        "printf 'dirty-before-cancel\\n' > README.md\n\
         printf 'untracked-before-cancel\\n' > wip.txt\n\
         touch '{}'\n\
         sleep 30\n",
        ready_flag.display()
    );
    let exec = Arc::new(command_executor(&data_dir, &script));
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        while !ready_flag.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel_trigger.cancel();
    });

    let (_steer_tx, steer_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    let settled = exec
        .execute_turn(TurnExecutionContext {
            lease_id: "lease-cancel-cp".into(),
            spec: PreparedTurnSpec {
                turn_id: "turn-cancel-cp".into(),
                run_id: "run-cancel-cp".into(),
                seq: 1,
                backend: "command".into(),
                prompt: "work then cancel".into(),
                checkpoint_branch: Some("chat/cancel-cp".into()),
                repo_checkouts: vec![RepoCheckoutSpec {
                    repo_id: "r1".into(),
                    name: "r1".into(),
                    clone_url: bare_remote.to_str().unwrap().to_owned(),
                    target_dir: ".".into(),
                    default_branch: Some("main".into()),
                    checkout_ref: Some("main".into()),
                    checkpoint_branch: Some("chat/cancel-cp".into()),
                    writable: true,
                }],
                ..PreparedTurnSpec::default()
            },
            cancel,
            steer_rx,
            event_tx,
        })
        .await
        .expect("cancelled turn should settle with shadow checkpoint");

    assert_eq!(settled.exit_code, Some(130));
    assert_eq!(settled.error.as_deref(), Some("cancelled"));
    assert_eq!(settled.checkpoint_error, None);
    let cp_sha = settled
        .commit_sha
        .expect("cancelled turn must push shadow checkpoint SHA");
    let remote_sha = git_sync(
        &bare_remote,
        &["rev-parse", "refs/vesper/checkpoints/chat/cancel-cp"],
    );
    assert_eq!(remote_sha.trim(), cp_sha);
    assert_eq!(
        git_sync(&bare_remote, &["show", &format!("{cp_sha}:README.md")]).trim(),
        "dirty-before-cancel"
    );
    assert_eq!(
        git_sync(&bare_remote, &["show", &format!("{cp_sha}:wip.txt")]).trim(),
        "untracked-before-cancel"
    );
}
