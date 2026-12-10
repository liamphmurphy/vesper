//! Tests for host-side microVM git plumbing (`microvm_git.rs`), porting
//! `server/internal/runner/microvm_git_env_test.go` and covering upload proxy
//! security boundaries, `rewrite_git_instead_of_env`, `copy_guest_file_to_host`,
//! `run_host_push_script`, host git helpers, `stage_on_host`, and
//! `push_checkpoint_on_host`.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::json;
use tokio::net::TcpListener;
use tower::ServiceExt;
use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::engine::backend::{
    ANTIGRAVITY_AUTH_ENV, CLAUDE_AUTH_ENV, CODEX_AUTH_ENV, ExecSpec, Fake, Process, ProcessReader,
};
use crate::engine::microvm_backend::{SSH_KEY_ENV, host_only_env};
use crate::engine::outbox::OutboxFile;
use crate::engine::prepare::env_name;
use crate::engine::test_support::{Env, setup};
use crate::engine::videofiles::{VideoFile, VideoFilesRequest};
use crate::repositories::CHECKPOINT_REF_PREFIX;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::code_review::get_push_request;
use crate::store::repositories as qrepo;

const TEST_REPO_URL: &str = "https://github.com/acme/alpha.git";
const TEST_TOKEN: &str = "test-pat-token-value";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test User",
            "-c",
            "user.email=test@example.com",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[derive(Debug, Default, Clone)]
struct CapturedReq {
    method: String,
    path: String,
    query: Option<String>,
    host: Option<String>,
    authorization: Option<String>,
    git_protocol: Option<String>,
    body: String,
}

async fn start_mock_upstream() -> (String, Arc<AtomicUsize>, Arc<Mutex<Option<CapturedReq>>>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(None));
    let hits_c = Arc::clone(&hits);
    let last_c = Arc::clone(&last);
    let app = Router::new().fallback(move |req: Request| {
        let hits = Arc::clone(&hits_c);
        let last = Arc::clone(&last_c);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let method = req.method().to_string();
            let path = req.uri().path().to_string();
            let query = req.uri().query().map(str::to_string);
            let host = req
                .headers()
                .get(http::header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let authorization = req
                .headers()
                .get(http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let git_protocol = req
                .headers()
                .get("git-protocol")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&bytes).into_owned();
            *last.lock().unwrap() = Some(CapturedReq {
                method,
                path,
                query,
                host,
                authorization,
                git_protocol,
                body,
            });
            (StatusCode::OK, "git-ok")
        }
    });
    let ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = ln.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(ln, app).await;
    });
    (format!("http://{addr}"), hits, last)
}

async fn send_proxy_req(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (StatusCode, String) {
    let mut builder = http::Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Body::from(body.to_string()))
        .expect("build request");
    let resp = router.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("read body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

// ---------------------------------------------------------------------------
// Ports of server/internal/runner/microvm_git_env_test.go

// Git credentials stay on the host: the fetch proxy and host-side pushes use
// them, so no form of one reaches a VM process's environment.
#[test]
fn microvm_keeps_git_credentials_on_the_host() {
    let git_pat = env_name("git:pat");
    for k in [
        SSH_KEY_ENV,
        "GH_TOKEN",
        "GITHUB_TOKEN",
        git_pat.as_str(),
        CLAUDE_AUTH_ENV,
        CODEX_AUTH_ENV,
        ANTIGRAVITY_AUTH_ENV,
    ] {
        assert!(host_only_env(k), "{k} would enter the VM");
    }
    for k in ["DATABASE_URL", "OPENAI_API_KEY", "PATH"] {
        assert!(
            !host_only_env(k),
            "{k} is stripped but isn't a host-only credential"
        );
    }
}

// With no SSH key in the VM, SSH remotes on github.com must fetch through
// the host proxy like HTTPS ones. git itself resolves the URLs here.
#[test]
fn microvm_routes_github_remotes_through_the_proxy() {
    let mut env = HashMap::from([
        ("GIT_CONFIG_COUNT".to_string(), "1".to_string()),
        ("GIT_CONFIG_KEY_0".to_string(), "core.autocrlf".to_string()),
        ("GIT_CONFIG_VALUE_0".to_string(), "false".to_string()),
    ]);
    GitUploadProxy.rewrite_instead_of_env(&mut env, "");
    let proxy = format!("http://{INTERNAL_GIT_HOST}/github/");
    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let fake_home = tempfile::tempdir().expect("home tempdir");

    for (remote, want) in [
        (
            "https://github.com/org/repo.git",
            format!("{proxy}org/repo.git"),
        ),
        (
            "git@github.com:org/repo.git",
            format!("{proxy}org/repo.git"),
        ),
        (
            "ssh://git@github.com/org/repo.git",
            format!("{proxy}org/repo.git"),
        ),
        (
            "ssh://git@github.com:22/org/repo.git",
            format!("{proxy}org/repo.git"),
        ),
        (
            "git@gitlab.com:org/repo.git",
            "git@gitlab.com:org/repo.git".to_string(),
        ),
        (
            "https://example.com/github.com/x.git",
            "https://example.com/github.com/x.git".to_string(),
        ),
    ] {
        let mut cmd = Command::new("git");
        cmd.args(["ls-remote", "--get-url", remote])
            .current_dir(tmp_dir.path())
            .env("HOME", fake_home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        for (k, v) in &env {
            cmd.env(k, v);
        }
        let out = cmd.output().expect("git ls-remote --get-url");
        assert!(
            out.status.success(),
            "git ls-remote --get-url {remote}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(got, want, "{remote} resolved unexpectedly");
    }
    assert_eq!(
        env.get("GIT_CONFIG_KEY_0").map(String::as_str),
        Some("core.autocrlf"),
        "existing GIT_CONFIG entries must be kept"
    );
    assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("5"));
}

#[test]
fn rewrite_git_instead_of_env_handles_custom_base_and_invalid_count() {
    let mut env = HashMap::from([("GIT_CONFIG_COUNT".to_string(), "not-a-number".to_string())]);
    rewrite_git_instead_of_env(&mut env, "http://127.0.0.1:9999");
    assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("4"));
    assert_eq!(
        env.get("GIT_CONFIG_VALUE_0").map(String::as_str),
        Some("http://127.0.0.1:9999/")
    );
    assert_eq!(
        env.get("GIT_CONFIG_VALUE_1").map(String::as_str),
        Some("git@github.com:")
    );
    assert_eq!(
        env.get("GIT_CONFIG_VALUE_2").map(String::as_str),
        Some("ssh://git@github.com/")
    );
    assert_eq!(
        env.get("GIT_CONFIG_VALUE_3").map(String::as_str),
        Some("ssh://git@github.com:22/")
    );
}

// ---------------------------------------------------------------------------
// Upload proxy security boundaries

#[tokio::test]
async fn git_upload_proxy_allows_read_only_fetch_with_injected_auth() {
    let (upstream, hits, last) = start_mock_upstream().await;
    let upstream_host = upstream.trim_start_matches("http://").to_string();
    let router = GitUploadProxy.upload_proxy(&upstream, "test-pat-value");
    let want_auth = format!("Basic {}", STANDARD.encode("x-access-token:test-pat-value"));

    // 1. GET /github/o/r/info/refs?service=git-upload-pack
    let (status, body) = send_proxy_req(
        &router,
        Method::GET,
        &format!("http://{INTERNAL_GIT_HOST}/github/o/r/info/refs?service=git-upload-pack"),
        &[
            ("authorization", "Basic Z3Vlc3Q6ZXZpbA=="),
            ("git-protocol", "version=2"),
        ],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "git-ok");
    let seen = last.lock().unwrap().clone().expect("upstream hit");
    assert_eq!(seen.method, "GET");
    assert_eq!(seen.path, "/o/r/info/refs");
    assert_eq!(seen.query.as_deref(), Some("service=git-upload-pack"));
    assert_eq!(seen.host.as_deref(), Some(upstream_host.as_str()));
    assert_eq!(seen.authorization.as_deref(), Some(want_auth.as_str()));
    assert_eq!(seen.git_protocol.as_deref(), Some("version=2"));

    // 2. POST /github/o/r/git-upload-pack
    let (status, body) = send_proxy_req(
        &router,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/o/r/git-upload-pack"),
        &[("content-type", "application/x-git-upload-pack-request")],
        "0000",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "git-ok");
    let seen = last.lock().unwrap().clone().expect("upstream hit");
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, "/o/r/git-upload-pack");
    assert_eq!(seen.query, None);
    assert_eq!(seen.host.as_deref(), Some(upstream_host.as_str()));
    assert_eq!(seen.authorization.as_deref(), Some(want_auth.as_str()));
    assert_eq!(seen.body, "0000");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn git_upload_proxy_strips_guest_authorization_when_token_empty() {
    let (upstream, _hits, last) = start_mock_upstream().await;
    let router = new_git_upload_proxy(&upstream, "");
    let (status, body) = send_proxy_req(
        &router,
        Method::GET,
        &format!("http://{INTERNAL_GIT_HOST}/github/o/r/info/refs?service=git-upload-pack"),
        &[("authorization", "Bearer guest-forged-token")],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let seen = last.lock().unwrap().clone().expect("upstream hit");
    assert_eq!(
        seen.authorization, None,
        "guest Authorization header must never reach upstream"
    );
}

#[tokio::test]
async fn git_upload_proxy_rejects_pushes_traversal_bad_methods_and_extra_queries() {
    let (upstream, hits, _last) = start_mock_upstream().await;
    let router = new_git_upload_proxy(&upstream, "test-pat-value");
    let base = format!("http://{INTERNAL_GIT_HOST}");

    let forbidden_cases: &[(&str, Method, String)] = &[
        // Push attempts (receive-pack in query or path)
        (
            "receive-pack in info/refs query",
            Method::GET,
            format!("{base}/github/o/r/info/refs?service=git-receive-pack"),
        ),
        (
            "receive-pack smuggled alongside upload-pack",
            Method::GET,
            format!("{base}/github/o/r/info/refs?service=git-upload-pack&service=git-receive-pack"),
        ),
        (
            "duplicate upload-pack service params",
            Method::GET,
            format!("{base}/github/o/r/info/refs?service=git-upload-pack&service=git-upload-pack"),
        ),
        (
            "receive-pack endpoint POST",
            Method::POST,
            format!("{base}/github/o/r/git-receive-pack"),
        ),
        (
            "upload-pack endpoint with receive-pack query",
            Method::POST,
            format!("{base}/github/o/r/git-upload-pack?service=git-receive-pack"),
        ),
        (
            "upload-pack endpoint with upload-pack service query",
            Method::POST,
            format!("{base}/github/o/r/git-upload-pack?service=git-upload-pack"),
        ),
        // Extra or missing query params
        (
            "info/refs missing service query",
            Method::GET,
            format!("{base}/github/o/r/info/refs"),
        ),
        (
            "info/refs extra query param",
            Method::GET,
            format!("{base}/github/o/r/info/refs?service=git-upload-pack&foo=bar"),
        ),
        (
            "info/refs semicolon query smuggling",
            Method::GET,
            format!("{base}/github/o/r/info/refs?service=git-upload-pack;service=git-receive-pack"),
        ),
        (
            "upload-pack extra query param",
            Method::POST,
            format!("{base}/github/o/r/git-upload-pack?foo=bar"),
        ),
        // Wrong HTTP methods
        (
            "POST on info/refs",
            Method::POST,
            format!("{base}/github/o/r/info/refs?service=git-upload-pack"),
        ),
        (
            "GET on git-upload-pack",
            Method::GET,
            format!("{base}/github/o/r/git-upload-pack"),
        ),
        (
            "PUT on git-upload-pack",
            Method::PUT,
            format!("{base}/github/o/r/git-upload-pack"),
        ),
        // Path traversal, percent-encoded dots/slashes, non-canonical & non-/github/ paths
        ("non-/github/ path", Method::GET, format!("{base}/user")),
        (
            "bare /github without slash",
            Method::GET,
            format!("{base}/github"),
        ),
        (
            "literal .. traversal",
            Method::GET,
            format!("{base}/github/o/../r/info/refs?service=git-upload-pack"),
        ),
        (
            "percent-encoded %2e%2e traversal",
            Method::GET,
            format!("{base}/github/o/%2e%2e/r/info/refs?service=git-upload-pack"),
        ),
        (
            "uppercase %2E%2E traversal",
            Method::GET,
            format!("{base}/github/o/%2E%2E/r/info/refs?service=git-upload-pack"),
        ),
        (
            "percent-encoded %2f slash",
            Method::GET,
            format!("{base}/github/o%2fr/info/refs?service=git-upload-pack"),
        ),
        (
            "uppercase %2F slash",
            Method::GET,
            format!("{base}/github/o%2Fr/info/refs?service=git-upload-pack"),
        ),
        (
            "dot segment ./",
            Method::GET,
            format!("{base}/github/./o/r/info/refs?service=git-upload-pack"),
        ),
        (
            "double slash //",
            Method::GET,
            format!("{base}/github//o/r/info/refs?service=git-upload-pack"),
        ),
        (
            "trailing slash on info/refs",
            Method::GET,
            format!("{base}/github/o/r/info/refs/?service=git-upload-pack"),
        ),
        // Other unsupported endpoints
        (
            "unsupported HEAD endpoint",
            Method::GET,
            format!("{base}/github/o/r/HEAD"),
        ),
    ];

    for (label, method, uri) in forbidden_cases {
        let (status, body) = send_proxy_req(&router, method.clone(), uri, &[], "").await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "case '{label}' ({method} {uri}) expected 403, got {status}: {body}"
        );
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "no rejected request may reach upstream"
    );
}

#[tokio::test]
async fn git_upload_proxy_rejects_invalid_upstream_url() {
    for bad in ["://bad", "not-a-url", "http://", "ftp://github.com"] {
        let router = new_git_upload_proxy(bad, "test-pat-value");
        let (status, body) = send_proxy_req(
            &router,
            Method::GET,
            &format!("http://{INTERNAL_GIT_HOST}/github/o/r/info/refs?service=git-upload-pack"),
            &[],
            "",
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_GATEWAY,
            "upstream {bad:?} expected 502, got {status}: {body}"
        );
        assert!(
            body.contains("invalid upstream git URL"),
            "upstream {bad:?}: {body}"
        );
        assert!(!body.contains("test-pat-value"));
    }

    // Unreachable upstream returns 502 without leaking the token.
    let closed_ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let closed_addr = closed_ln.local_addr().expect("addr");
    drop(closed_ln);
    let router = new_git_upload_proxy(&format!("http://{closed_addr}"), "test-pat-value");
    let (status, body) = send_proxy_req(
        &router,
        Method::GET,
        &format!("http://{INTERNAL_GIT_HOST}/github/o/r/info/refs?service=git-upload-pack"),
        &[],
        "",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(!body.contains("test-pat-value"));
}

// ---------------------------------------------------------------------------
// copy_guest_file_to_host

/// A mock backend whose `open_workspace_file` reports a small size but streams
/// more bytes than `limit`, verifying streaming limit enforcement.
struct DeceptiveStreamBackend {
    reported_size: u64,
    payload: Vec<u8>,
}

impl Backend for DeceptiveStreamBackend {
    fn name(&self) -> &'static str {
        "microvm"
    }
    fn isolates(&self) -> bool {
        true
    }
    fn workspace_dir(&self, _run_id: &str) -> String {
        "/workspace".into()
    }
    fn ensure_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn has_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { Ok(true) })
    }
    fn remove_workspace<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn start<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _spec: ExecSpec,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<Box<dyn Process>>> {
        Box::pin(async { Err(io::Error::other("unused")) })
    }
    fn read_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<(Vec<OutboxFile>, Vec<String>)>> {
        Box::pin(async { Ok((Vec::new(), Vec::new())) })
    }
    fn remove_outbox<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _names: &'a [String],
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn read_video_files<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _req: &'a VideoFilesRequest,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<Vec<VideoFile>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn open_workspace_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _rel: &'a str,
        _limit: u64,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<(ProcessReader, u64)>> {
        let data = self.payload.clone();
        let reported = self.reported_size;
        Box::pin(async move {
            let reader: ProcessReader = Box::new(io::Cursor::new(data));
            Ok((reader, reported))
        })
    }
    fn cleanup<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
    ) -> crate::microvm::driver::BoxFuture<'a, io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn copy_guest_file_to_host_enforces_mode_and_limits() {
    assert_eq!(MAX_HOST_BUNDLE_BYTES, 256 << 20);

    let tmp = tempfile::tempdir().expect("tempdir");
    let fake = Fake::new(tmp.path().join("fake"));
    let cancel = CancellationToken::new();
    fake.ensure_workspace(&cancel, "run-1")
        .await
        .expect("ensure workspace");
    let ws = PathBuf::from(fake.workspace_dir("run-1"));
    std::fs::create_dir_all(ws.join(".vesper-run/push")).expect("mkdir");
    std::fs::write(ws.join(".vesper-run/push/ok.bundle"), b"bundle-payload-123").expect("write");

    let dst = tmp.path().join("host-copy.bundle");
    copy_guest_file_to_host(
        &cancel,
        &fake,
        "run-1",
        ".vesper-run/push/ok.bundle",
        &dst,
        MAX_HOST_BUNDLE_BYTES,
    )
    .await
    .expect("copy guest file");
    assert_eq!(std::fs::read(&dst).expect("read"), b"bundle-payload-123");
    let mode = std::fs::metadata(&dst).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "copied bundle must have 0600 permissions");

    // Backend rejects file exceeding limit.
    let dst_over = tmp.path().join("over.bundle");
    let err = copy_guest_file_to_host(
        &cancel,
        &fake,
        "run-1",
        ".vesper-run/push/ok.bundle",
        &dst_over,
        4,
    )
    .await
    .expect_err("oversized file should fail");
    assert!(err.to_string().contains("larger than"), "{err}");
    // The checkpoint treats this kind as permanent (CHECKPOINT_TOO_LARGE).
    assert_eq!(err.kind(), std::io::ErrorKind::FileTooLarge);
    assert!(!dst_over.exists());

    // Missing file returns NotFound.
    let err = copy_guest_file_to_host(
        &cancel,
        &fake,
        "run-1",
        ".vesper-run/push/missing.bundle",
        &dst_over,
        MAX_HOST_BUNDLE_BYTES,
    )
    .await
    .expect_err("missing file should fail");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);

    // Deceptive guest stream emitting more bytes than reported/limit is aborted
    // and its partial host file is removed.
    let deceptive = DeceptiveStreamBackend {
        reported_size: 8,
        payload: vec![b'A'; 64],
    };
    let dst_deceptive = tmp.path().join("deceptive.bundle");
    let err = copy_guest_file_to_host(
        &cancel,
        &deceptive,
        "run-1",
        ".vesper-run/push/deceptive.bundle",
        &dst_deceptive,
        16,
    )
    .await
    .expect_err("deceptive stream exceeding limit must fail");
    assert!(err.to_string().contains("exceeds limit"), "{err}");
    assert!(
        !dst_deceptive.exists(),
        "partial host file must be cleaned up on streaming limit error"
    );
}

// ---------------------------------------------------------------------------
// run_host_push_script redaction & isolated env

#[tokio::test]
async fn run_host_push_script_redacts_token_from_output_and_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bundle = tmp.path().join("push.bundle");
    std::fs::write(&bundle, b"").expect("touch bundle");
    let ctx = Ctx::new(CancellationToken::new());

    // Success path: stdout + stderr redacted, HOME/TMPDIR isolated to hostDir.
    let (out, err) = run_host_push_script(
        &ctx,
        "echo \"stdout=$GH_TOKEN home=$HOME tmp=$TMPDIR\"; echo \"stderr=$GH_TOKEN\" >&2",
        &bundle,
        TEST_TOKEN,
    )
    .await;
    assert!(err.is_none(), "unexpected error: {err:?}");
    assert!(!out.contains(TEST_TOKEN), "token leaked in output: {out}");
    assert!(out.contains("stdout=[redacted]"), "{out}");
    assert!(out.contains("stderr=[redacted]"), "{out}");
    assert!(
        out.contains(&format!("home={}", tmp.path().display())),
        "{out}"
    );
    assert!(
        out.contains(&format!("tmp={}", tmp.path().display())),
        "{out}"
    );

    // Failure path: non-zero exit redacts token from BOTH output and error string.
    let (out, err) = run_host_push_script(
        &ctx,
        "echo \"fatal: auth failed for $GH_TOKEN\" >&2; exit 2",
        &bundle,
        TEST_TOKEN,
    )
    .await;
    let err = err.expect("script should fail");
    assert!(!out.contains(TEST_TOKEN), "token leaked in output: {out}");
    assert!(!err.contains(TEST_TOKEN), "token leaked in error: {err}");
    assert!(out.contains("[redacted]"), "{out}");
    assert!(err.contains("[redacted]"), "{err}");
    assert!(err.contains("exit 2"), "{err}");
}

// ---------------------------------------------------------------------------
// Host git helpers & path_or_dot

#[test]
fn path_or_dot_normalizes_empty_and_dot() {
    assert_eq!(path_or_dot("", ""), ".");
    assert_eq!(path_or_dot(".", ""), ".");
    assert_eq!(path_or_dot("", ".git"), ".git");
    assert_eq!(path_or_dot(".", ".git"), ".git");
    assert_eq!(path_or_dot("alpha", ""), "alpha");
    assert_eq!(path_or_dot("alpha", ".git"), "alpha/.git");
    assert_eq!(path_or_dot("a/b/", ".git"), "a/b/.git");
}

#[tokio::test]
async fn host_git_helpers_read_bare_repo_and_redact_diff() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let bare = tmp.path().join("repo.git");
    git(
        tmp.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    let work = tmp.path().join("work");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    std::fs::write(work.join("README.md"), "hello\n").expect("write");
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "initial"]);
    let base = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);

    std::fs::write(work.join("secret.txt"), format!("token={TEST_TOKEN}\n")).expect("write");
    git(&work, &["add", "secret.txt"]);
    git(&work, &["commit", "-qm", "second commit"]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["push", "-q", "origin", "HEAD:refs/heads/stage"]);

    let ctx = Ctx::new(CancellationToken::new());

    // host_git_line
    assert_eq!(
        host_git_line(
            &ctx,
            &bare,
            &["rev-parse", "--verify", "-q", "refs/heads/stage"]
        )
        .await,
        head
    );
    assert_eq!(
        host_git_line(
            &ctx,
            &bare,
            &["rev-parse", "--verify", "-q", "refs/heads/nope"]
        )
        .await,
        ""
    );

    // host_git_cmd truncation
    let (out, cut, code) = host_git_cmd(&ctx, &bare, 8, &["rev-parse", "refs/heads/stage"])
        .await
        .expect("host_git_cmd");
    assert_eq!(code, 0);
    assert!(cut);
    assert_eq!(out.len(), 8);

    // host_commit_list
    assert!(host_commit_list(&ctx, &bare, &base, &base).await.is_empty());
    let commits = host_commit_list(&ctx, &bare, &base, &head).await;
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].sha, head);
    assert_eq!(commits[0].subject, "second commit");

    // host_commit_changes redacts GH_TOKEN
    let env = HashMap::from([("GH_TOKEN".to_string(), TEST_TOKEN.to_string())]);
    let (display, all) = host_commit_changes(&ctx, &bare, &base, &head, &env)
        .await
        .expect("host_commit_changes");
    assert_eq!(display.len(), 1);
    assert_eq!(all.len(), 1);
    assert_eq!(display[0].path, "secret.txt");
    let patch = display[0].patch.as_deref().unwrap_or_default();
    assert!(patch.contains("[redacted]"), "{patch}");
    assert!(!patch.contains(TEST_TOKEN), "{patch}");

    // HostBaseTree reads files and paths from base commit
    let tree = HostBaseTree {
        bare_dir: bare,
        base,
    };
    assert_eq!(
        tree.list_base_paths(&ctx).await,
        vec!["README.md".to_string()]
    );
    assert_eq!(
        tree.read_base_file(&ctx, "README.md").await.as_deref(),
        Some(b"hello\n".as_slice())
    );
    assert_eq!(tree.read_base_file(&ctx, "secret.txt").await, None);
}

// ---------------------------------------------------------------------------
// stage_on_host and push_checkpoint_on_host with local bare git repos

async fn coding_chat_local_bare(e: &Env) -> (RunCtx, PathBuf, PathBuf) {
    let input = ChatInput {
        title: "Host Git".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let mut c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    c.spec.scopes.push(ResolvedScope {
        scope: "repo:write".into(),
        mode: Mode::Allowed,
        source: Source::Agent,
    });
    let id = c.run.id.to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &id)
        .await
        .unwrap();
    let ws = PathBuf::from(e.runner.backend.workspace_dir(&id));
    let bare = e.dir.path().join(format!("origin-{id}.git"));
    git(
        e.dir.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let checkout = ws.join("alpha");
    git(
        &ws,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    git(&checkout, &["config", "user.name", "Test User"]);
    git(&checkout, &["config", "user.email", "test@example.com"]);
    std::fs::write(checkout.join("README.md"), "hello\n").unwrap();
    git(&checkout, &["add", "-A"]);
    git(&checkout, &["commit", "-qm", "initial"]);
    git(&checkout, &["push", "-q", "origin", "HEAD:main"]);
    git(&checkout, &["fetch", "-q", "origin"]);
    git(&checkout, &["checkout", "-q", "-b", "feat/host"]);
    std::fs::write(checkout.join("feature.txt"), format!("hi {TEST_TOKEN}\n")).unwrap();
    git(&checkout, &["add", "feature.txt"]);
    git(&checkout, &["commit", "-qm", "Add host feature"]);
    qrepo::attach_chat_repository(&e.pool, chat.id, TEST_REPO_URL, "alpha")
        .await
        .unwrap();
    (c, checkout, bare)
}

async fn insert_push_request(e: &Env, c: &RunCtx, branch: &str) -> PushRequest {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, run_id, agent_id, repo_url, branch, title, state)
         SELECT $1, $2, c.id, $3, $4, $5, $6, 'Host Push', 'staging' FROM chat_sessions c WHERE c.current_run_id = $3 RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(c.run.id)
    .bind(c.run.agent_id)
    .bind(TEST_REPO_URL)
    .bind(branch)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    get_push_request(&e.pool, id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn stage_on_host_stages_bundle_redacts_token_and_cleans_up() {
    let Some(e) = setup().await else { return };
    let (c, checkout, bare) = coding_chat_local_bare(&e).await;
    let bare_url = bare.to_str().unwrap();

    // 1. Happy path via HostGitPusher trait (HostGit).
    let req = insert_push_request(&e, &c, "feat/host").await;
    let staged = HostGit
        .stage_on_host(&e.runner, &e.ctx, &c, &req, "alpha", bare_url, TEST_TOKEN)
        .await
        .expect("stage_on_host");
    assert_eq!(staged.state, "pending");
    assert_eq!(staged.base_branch.as_deref(), Some("main"));
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    let base = git(&checkout, &["rev-parse", "main"]);
    assert_eq!(staged.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(staged.base_sha.as_deref(), Some(base.as_str()));
    assert_eq!(
        staged.staging_ref.as_deref(),
        Some(staging_branch(req.id).as_str())
    );
    assert_eq!(staged.commits[0]["subject"], "Add host feature");
    let files_json = staged.files.to_string();
    assert!(
        files_json.contains("feature.txt")
            && files_json.contains("[redacted]")
            && !files_json.contains(TEST_TOKEN),
        "{files_json}"
    );
    assert_eq!(git(&bare, &["rev-parse", &staging_branch(req.id)]), head);
    assert!(
        git(&bare, &["for-each-ref", "refs/heads/feat/host"]).is_empty(),
        "staging must push only to hidden staging ref"
    );
    let ws = checkout.parent().unwrap();
    assert!(!ws.join(bundle_path(&req.id.to_string())).exists());
    assert!(!ws.join(stage_dir(&req.id.to_string())).exists());

    // 2. Workflow changes are flagged in gate_report.
    git(&checkout, &["checkout", "-q", "-b", "feat/wf", "main"]);
    std::fs::create_dir_all(checkout.join(".github/workflows")).unwrap();
    std::fs::write(checkout.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
    git(&checkout, &["add", ".github/workflows/ci.yml"]);
    git(&checkout, &["commit", "-qm", "Add workflow"]);
    let wf_req = insert_push_request(&e, &c, "feat/wf").await;
    let wf_staged = e
        .runner
        .stage_on_host(&e.ctx, &c, &wf_req, "alpha", bare_url, TEST_TOKEN)
        .await
        .expect("stage workflow branch");
    let report = wf_staged.gate_report.expect("workflow gate report");
    assert_eq!(report["workflows_modified"], json!(true), "{report}");

    // 3. Default branch is refused.
    git(&checkout, &["checkout", "-q", "main"]);
    std::fs::write(checkout.join("main.txt"), "m\n").unwrap();
    git(&checkout, &["add", "main.txt"]);
    git(&checkout, &["commit", "-qm", "commit on main"]);
    let main_req = insert_push_request(&e, &c, "main").await;
    let err = e
        .runner
        .stage_on_host(&e.ctx, &c, &main_req, "alpha", bare_url, TEST_TOKEN)
        .await
        .expect_err("default branch should be refused");
    assert_eq!(
        err,
        "main is the default branch; push a work branch instead."
    );

    // 4. Branch with no new commits is refused.
    git(
        &checkout,
        &["checkout", "-q", "-b", "feat/empty", "origin/main"],
    );
    let empty_req = insert_push_request(&e, &c, "feat/empty").await;
    let err = e
        .runner
        .stage_on_host(&e.ctx, &c, &empty_req, "alpha", bare_url, TEST_TOKEN)
        .await
        .expect_err("no new commits should be refused");
    assert!(err.contains("has no commits"), "{err}");

    // 5. Remote rejection preserves reason and redacts token.
    let hook = bare.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        format!("#!/bin/sh\necho 'rejected for policy reason token={TEST_TOKEN}' >&2\nexit 1\n"),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let reject_req = insert_push_request(&e, &c, "feat/host").await;
    let err = e
        .runner
        .stage_on_host(&e.ctx, &c, &reject_req, "alpha", bare_url, TEST_TOKEN)
        .await
        .expect_err("pre-receive rejection should fail");
    assert!(err.contains("rejected for policy reason"), "{err}");
    assert!(!err.contains(TEST_TOKEN), "token leaked in error: {err}");

    e.finish().await;
}

#[tokio::test]
async fn push_checkpoint_on_host_pushes_skips_and_handles_absent_checkout() {
    let Some(e) = setup().await else { return };
    let (c, checkout, bare) = coding_chat_local_bare(&e).await;
    let bare_url = bare.to_str().unwrap();
    let ws = checkout.parent().unwrap();

    // 1. Absent checkout directory reports vesper-checkpoint-absent.
    let out = e
        .runner
        .push_checkpoint_on_host(
            &e.ctx,
            c.run.id,
            "missing-dir",
            &format!("{CHECKPOINT_REF_PREFIX}chat/absent"),
            bare_url,
            TEST_TOKEN,
            None,
        )
        .await
        .expect("absent checkout");
    assert!(out.contains("vesper-checkpoint-absent"), "{out}");

    // 2. Uncommitted work is committed, bundled, pushed to host bare repo, and
    //    cleaned up in the guest.
    std::fs::write(checkout.join("wip.txt"), "uncommitted change\n").unwrap();
    let ckpt_ref = format!("{CHECKPOINT_REF_PREFIX}chat/host-test-1");
    let no_skip = |_meta: CheckpointMeta| -> BoxFuture<'_, bool> { Box::pin(async { false }) };
    let out = HostGit
        .push_checkpoint_on_host(
            &e.runner, &e.ctx, c.run.id, "alpha", &ckpt_ref, bare_url, TEST_TOKEN, &no_skip,
        )
        .await
        .expect("push checkpoint on host");
    assert!(out.contains(CHECKPOINT_PUSHED), "{out}");
    let meta = parse_checkpoint_meta(&out);
    assert!(is_commit(&meta.commit_sha), "{meta:?}");
    assert!(meta.has_uncommitted, "{meta:?}");
    assert_eq!(meta.source_branch, "feat/host");
    assert_eq!(git(&bare, &["rev-parse", &ckpt_ref]), meta.commit_sha);
    assert!(
        !ws.join(format!("{PUSH_ROOT}/checkpoint-{}.bundle", c.run.id))
            .exists(),
        "guest checkpoint bundle must be cleaned up"
    );

    // 3. skip_if_contained returning true skips pushing.
    let skipped = Arc::new(AtomicBool::new(false));
    let skipped_c = Arc::clone(&skipped);
    let do_skip = move |_meta: CheckpointMeta| -> BoxFuture<'_, bool> {
        let skipped = Arc::clone(&skipped_c);
        Box::pin(async move {
            skipped.store(true, Ordering::SeqCst);
            true
        })
    };
    let skip_ref = format!("{CHECKPOINT_REF_PREFIX}chat/host-test-skip");
    let out = e
        .runner
        .push_checkpoint_on_host(
            &e.ctx,
            c.run.id,
            "alpha",
            &skip_ref,
            bare_url,
            TEST_TOKEN,
            Some(&do_skip),
        )
        .await
        .expect("skipped checkpoint");
    assert!(skipped.load(Ordering::SeqCst));
    assert!(!out.contains(CHECKPOINT_PUSHED), "{out}");
    assert!(git(&bare, &["for-each-ref", &skip_ref]).is_empty());

    // 4. Commit already on a remote branch (CHECKPOINT_REMOTE_HAS) does not push.
    std::fs::remove_file(checkout.join("wip.txt")).unwrap();
    git(&checkout, &["push", "-q", "origin", "feat/host"]);
    // Delete local remote-tracking ref so bundle_script still bundles it,
    // exercising push_checkpoint_bundle_script's remote-has check.
    git(
        &checkout,
        &["update-ref", "-d", "refs/remotes/origin/feat/host"],
    );
    let remote_has_ref = format!("{CHECKPOINT_REF_PREFIX}chat/host-test-remote-has");
    let out = e
        .runner
        .push_checkpoint_on_host(
            &e.ctx,
            c.run.id,
            "alpha",
            &remote_has_ref,
            bare_url,
            TEST_TOKEN,
            None,
        )
        .await
        .expect("remote-has checkpoint");
    assert!(!out.contains(CHECKPOINT_PUSHED), "{out}");
    assert!(git(&bare, &["for-each-ref", &remote_has_ref]).is_empty());

    e.finish().await;
}
