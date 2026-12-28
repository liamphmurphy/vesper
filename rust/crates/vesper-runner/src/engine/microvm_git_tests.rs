//! Tests for host-side microVM git plumbing (`microvm_git.rs`), covering the upload proxy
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
// Git env rewriting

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
    GitUploadProxy::default().rewrite_instead_of_env(&mut env, "");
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
    let router = GitUploadProxy::default().upload_proxy(&upstream, "test-pat-value");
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
        target_tip_sha: String::new(),
        head_contains_target_tip: None,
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
        message: Some(ChatMessageInput::with_body("hello".into())),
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

// ---------------------------------------------------------------------------
// Slice 4: Host bare git mirror behind git.vesper.internal

struct SmartGitUpstream {
    url: String,
    info_refs_hits: Arc<AtomicUsize>,
    upload_pack_hits: Arc<AtomicUsize>,
}

async fn start_smart_git_upstream(
    repos: HashMap<String, PathBuf>,
    required_token: Option<String>,
) -> SmartGitUpstream {
    let info_refs_hits = Arc::new(AtomicUsize::new(0));
    let upload_pack_hits = Arc::new(AtomicUsize::new(0));
    let want_auth =
        required_token.map(|t| format!("Basic {}", STANDARD.encode(format!("x-access-token:{t}"))));
    let repos = Arc::new(repos);
    let ir_hits = Arc::clone(&info_refs_hits);
    let up_hits = Arc::clone(&upload_pack_hits);

    let app = Router::new().fallback(move |req: Request| {
        let repos = Arc::clone(&repos);
        let want_auth = want_auth.clone();
        let ir_hits = Arc::clone(&ir_hits);
        let up_hits = Arc::clone(&up_hits);
        async move {
            if let Some(want) = &want_auth {
                let got = req
                    .headers()
                    .get(http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok());
                if got != Some(want.as_str()) {
                    return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                }
            }
            let path = req.uri().path().to_string();
            let git_proto = req
                .headers()
                .get("git-protocol")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);

            if let Some(repo_key) = path.strip_suffix("/info/refs") {
                let Some(bare_dir) = repos.get(repo_key) else {
                    return (StatusCode::NOT_FOUND, "not found").into_response();
                };
                ir_hits.fetch_add(1, Ordering::SeqCst);
                let mut cmd = tokio::process::Command::new("git");
                if let Some(proto) = &git_proto {
                    cmd.env("GIT_PROTOCOL", proto);
                }
                let out = cmd
                    .args(["upload-pack", "--stateless-rpc", "--advertise-refs"])
                    .arg(bare_dir)
                    .output()
                    .await
                    .expect("upstream advertise-refs");
                assert!(out.status.success());
                let mut body = b"001e# service=git-upload-pack\n0000".to_vec();
                body.extend_from_slice(&out.stdout);
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(
                        http::header::CONTENT_TYPE,
                        "application/x-git-upload-pack-advertisement",
                    )
                    .body(Body::from(body))
                    .unwrap();
            }

            if let Some(repo_key) = path.strip_suffix("/git-upload-pack") {
                let Some(bare_dir) = repos.get(repo_key) else {
                    return (StatusCode::NOT_FOUND, "not found").into_response();
                };
                up_hits.fetch_add(1, Ordering::SeqCst);
                let req_bytes = axum::body::to_bytes(req.into_body(), 16 << 20)
                    .await
                    .expect("upstream req body");
                let mut cmd = tokio::process::Command::new("git");
                if let Some(proto) = &git_proto {
                    cmd.env("GIT_PROTOCOL", proto);
                }
                let mut child = cmd
                    .args(["upload-pack", "--stateless-rpc"])
                    .arg(bare_dir)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("spawn upstream upload-pack");
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(&req_bytes)
                    .await
                    .unwrap();
                let out = child.wait_with_output().await.unwrap();
                assert!(
                    out.status.success(),
                    "upstream upload-pack failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                return Response::builder()
                    .status(StatusCode::OK)
                    .header(
                        http::header::CONTENT_TYPE,
                        "application/x-git-upload-pack-result",
                    )
                    .body(Body::from(out.stdout))
                    .unwrap();
            }

            (StatusCode::NOT_FOUND, "unknown endpoint").into_response()
        }
    });

    let ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = ln.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(ln, app).await;
    });
    SmartGitUpstream {
        url: format!("http://{addr}"),
        info_refs_hits,
        upload_pack_hits,
    }
}

async fn serve_router_tcp(router: Router) -> String {
    let ln = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = ln.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(ln, router).await;
    });
    format!("http://{addr}")
}

fn init_sample_bare_repo(root: &Path, name: &str, content: &str) -> (PathBuf, PathBuf) {
    let bare = root.join(format!("{name}.git"));
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare"]);
    let work = root.join(format!("{name}-work"));
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init"]);
    std::fs::write(work.join("hello.txt"), content).unwrap();
    git(&work, &["add", "hello.txt"]);
    git(&work, &["commit", "-m", "initial commit"]);
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&work, &["push", "origin", "main"]);
    (bare, work)
}

#[tokio::test]
async fn git_mirror_populates_serves_locally_coalesces_parallel_and_keeps_zero_creds_on_disk() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare, work) = init_sample_bare_repo(tmp.path(), "alpha", "v1\n");

    let mut repos = HashMap::new();
    repos.insert("/acme/alpha.git".to_string(), bare.clone());
    repos.insert("/acme/alpha".to_string(), bare.clone());
    let upstream = start_smart_git_upstream(repos, Some("secret-token-a".into())).await;

    let mirror =
        GitMirrorStore::with_freshness(tmp.path().join("cache/git"), Duration::from_secs(30));
    let proxy_router =
        new_git_upload_proxy_with_mirror(&upstream.url, "secret-token-a", Some(mirror.clone()));
    let proxy_url = serve_router_tcp(proxy_router).await;
    let clone_url = format!("{proxy_url}/github/acme/alpha.git");

    // 1. First clone populates the bare mirror from upstream.
    let dst1 = tmp.path().join("clone1");
    let out1 = tokio::process::Command::new("git")
        .args(["clone", "--quiet", &clone_url])
        .arg(&dst1)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .await
        .expect("git clone 1");
    assert!(
        out1.status.success(),
        "clone 1 failed: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dst1.join("hello.txt")).unwrap(),
        "v1\n"
    );
    let up_after_first = upstream.upload_pack_hits.load(Ordering::SeqCst);
    assert!(
        up_after_first >= 1,
        "expected initial mirror population to hit upstream upload-pack"
    );

    // Mirror config on disk must contain ZERO credentials.
    let parsed_upstream = Url::parse(&upstream.url).unwrap();
    let (_, mirror_dir) = mirror
        .resolve_mirror(&parsed_upstream, "acme", "alpha.git")
        .expect("resolve mirror");
    let mirror_cfg = std::fs::read_to_string(mirror_dir.join("config")).expect("mirror config");
    assert!(
        !mirror_cfg.contains("secret-token-a")
            && !mirror_cfg.contains("Authorization")
            && !mirror_cfg.contains("extraheader"),
        "credentials leaked into bare mirror config:\n{mirror_cfg}"
    );

    // 2. Three parallel clones with the same token reuse the local bare mirror
    // with zero additional upstream /info/refs or /git-upload-pack requests.
    let ir_before = upstream.info_refs_hits.load(Ordering::SeqCst);
    let mut handles = Vec::new();
    for i in 2..=4 {
        let dst = tmp.path().join(format!("clone{i}"));
        let url = clone_url.clone();
        handles.push(tokio::spawn(async move {
            let out = tokio::process::Command::new("git")
                .args(["clone", "--quiet", &url])
                .arg(&dst)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .await
                .expect("parallel clone");
            assert!(
                out.status.success(),
                "parallel clone {i} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                std::fs::read_to_string(dst.join("hello.txt")).unwrap(),
                "v1\n"
            );
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(
        upstream.upload_pack_hits.load(Ordering::SeqCst),
        up_after_first,
        "warm mirror clones must incur zero upstream packfile transfers"
    );
    assert_eq!(
        upstream.info_refs_hits.load(Ordering::SeqCst),
        ir_before,
        "clones within freshness window must not re-hit upstream /info/refs"
    );
    let stats = mirror.stats();
    assert_eq!(stats.kind, CACHE_KIND_GIT);
    assert_eq!(stats.objects, 1);
    assert!(stats.bytes > 0);
    assert!(
        stats.hits >= 3,
        "expected mirror hits >= 3, got {}",
        stats.hits
    );

    // 3. Push a new commit upstream, and verify incremental fetch with expired
    // freshness picks up the new commit cleanly.
    std::fs::write(work.join("hello.txt"), "v2\n").unwrap();
    git(&work, &["add", "hello.txt"]);
    git(&work, &["commit", "-m", "second commit"]);
    git(&work, &["push", "origin", "main"]);

    let zero_fresh_mirror =
        GitMirrorStore::with_freshness(tmp.path().join("cache/git"), Duration::ZERO);
    let proxy2 = serve_router_tcp(new_git_upload_proxy_with_mirror(
        &upstream.url,
        "secret-token-a",
        Some(zero_fresh_mirror),
    ))
    .await;
    let dst5 = tmp.path().join("clone5");
    let out5 = tokio::process::Command::new("git")
        .args([
            "clone",
            "--quiet",
            &format!("{proxy2}/github/acme/alpha.git"),
        ])
        .arg(&dst5)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .await
        .expect("git clone 5");
    assert!(
        out5.status.success(),
        "clone 5 failed: {}",
        String::from_utf8_lossy(&out5.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dst5.join("hello.txt")).unwrap(),
        "v2\n"
    );
}

#[tokio::test]
async fn git_mirror_enforces_auth_isolation_across_tokens_and_blocks_pushes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare, _work) = init_sample_bare_repo(tmp.path(), "secret", "top-secret\n");

    let mut repos = HashMap::new();
    repos.insert("/acme/secret.git".to_string(), bare);
    let upstream = start_smart_git_upstream(repos, Some("token-alpha".into())).await;

    let mirror =
        GitMirrorStore::with_freshness(tmp.path().join("cache/git"), Duration::from_secs(60));
    let router_a =
        new_git_upload_proxy_with_mirror(&upstream.url, "token-alpha", Some(mirror.clone()));
    let router_b =
        new_git_upload_proxy_with_mirror(&upstream.url, "token-beta", Some(mirror.clone()));
    let router_anon = new_git_upload_proxy_with_mirror(&upstream.url, "", Some(mirror.clone()));

    // Token A populates the mirror.
    let (status_a, body_a) = send_proxy_req(
        &router_a,
        Method::GET,
        &format!(
            "http://{INTERNAL_GIT_HOST}/github/acme/secret.git/info/refs?service=git-upload-pack"
        ),
        &[],
        "",
    )
    .await;
    assert_eq!(status_a, StatusCode::OK, "{body_a}");
    assert!(body_a.contains("refs/heads/main"), "{body_a}");

    // Token B and anonymous caller MUST NOT ride Token A's freshness window or
    // receive any cached refs or packfile data (both GET and POST rejected 401).
    for (label, router) in [("token-beta", &router_b), ("anon", &router_anon)] {
        let (st_get, _) = send_proxy_req(
            router,
            Method::GET,
            &format!("http://{INTERNAL_GIT_HOST}/github/acme/secret.git/info/refs?service=git-upload-pack"),
            &[],
            "",
        )
        .await;
        assert_eq!(
            st_get,
            StatusCode::UNAUTHORIZED,
            "{label} must be rejected on GET info/refs"
        );

        let (st_post, _) = send_proxy_req(
            router,
            Method::POST,
            &format!("http://{INTERNAL_GIT_HOST}/github/acme/secret.git/git-upload-pack"),
            &[("content-type", "application/x-git-upload-pack-request")],
            "0000",
        )
        .await;
        assert_eq!(
            st_post,
            StatusCode::UNAUTHORIZED,
            "{label} must be rejected on direct POST git-upload-pack"
        );
    }

    // Push and traversal remain blocked even with a valid mirror + token.
    let (st_push, _) = send_proxy_req(
        &router_a,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/acme/secret.git/git-receive-pack"),
        &[],
        "0000",
    )
    .await;
    assert_eq!(st_push, StatusCode::FORBIDDEN);

    let (st_trav, _) = send_proxy_req(
        &router_a,
        Method::GET,
        &format!(
            "http://{INTERNAL_GIT_HOST}/github/acme/../secret.git/info/refs?service=git-upload-pack"
        ),
        &[],
        "",
    )
    .await;
    assert_eq!(st_trav, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn git_mirror_lru_eviction_and_prune_all() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (bare_old, _) = init_sample_bare_repo(tmp.path(), "oldrepo", &"a".repeat(32_768));
    let (bare_new, _) = init_sample_bare_repo(tmp.path(), "newrepo", &"b".repeat(32_768));

    let mut repos = HashMap::new();
    repos.insert("/acme/oldrepo.git".to_string(), bare_old);
    repos.insert("/acme/newrepo.git".to_string(), bare_new);
    let upstream = start_smart_git_upstream(repos, None).await;

    let mirror = GitMirrorStore::new(tmp.path().join("cache/git"));
    let router = new_git_upload_proxy_with_mirror(&upstream.url, "", Some(mirror.clone()));

    for repo in ["oldrepo.git", "newrepo.git"] {
        let (st, _) = send_proxy_req(
            &router,
            Method::GET,
            &format!(
                "http://{INTERNAL_GIT_HOST}/github/acme/{repo}/info/refs?service=git-upload-pack"
            ),
            &[],
            "",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let parsed = Url::parse(&upstream.url).unwrap();
    let (_, old_dir) = mirror
        .resolve_mirror(&parsed, "acme", "oldrepo.git")
        .unwrap();
    let (_, new_dir) = mirror
        .resolve_mirror(&parsed, "acme", "newrepo.git")
        .unwrap();
    assert!(old_dir.exists() && new_dir.exists());

    // Backdate oldrepo's access marker so LRU evicts oldrepo first.
    let old_marker = old_dir.join(GIT_MIRROR_ACCESS_FILE);
    let ten_days_ago = SystemTime::now() - Duration::from_secs(10 * 24 * 3600);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&old_marker)
        .unwrap();
    file.set_modified(ten_days_ago).unwrap();

    let new_bytes = disk_usage(&new_dir).unwrap().allocated_bytes;
    let (freed, removed) = mirror
        .prune_lru(Duration::ZERO, new_bytes.saturating_add(4096))
        .expect("prune_lru");
    assert_eq!(removed, 1, "expected exactly oldest mirror evicted");
    assert!(freed > 0);
    assert!(!old_dir.exists(), "old mirror should be evicted");
    assert!(new_dir.exists(), "newer mirror should remain");

    let (freed_all, removed_all) = mirror.prune_all().expect("prune_all");
    assert_eq!(removed_all, 1);
    assert!(freed_all > 0);
    assert_eq!(mirror.stats().objects, 0);
}

#[tokio::test]
async fn git_lfs_proxy_blocks_uploads_enforces_auth_isolation_and_caches_verified_blobs() {
    use crate::engine::lfs_cache::LfsCacheStore;
    use crate::microvm::CACHE_KIND_LFS;
    use axum::routing::{get, post};
    use sha2::{Digest as _, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let blob_payload = b"fake-godot-sprite-atlas-binary-payload-0123456789".to_vec();
    let blob_oid = hex::encode(Sha256::digest(&blob_payload));
    let blob_size = blob_payload.len() as u64;

    let corrupt_payload = b"tampered-bytes-do-not-match-oid".to_vec();
    let corrupt_oid = hex::encode(Sha256::digest(b"expected-honest-bytes"));
    let corrupt_size = corrupt_payload.len() as u64;

    let download_hits = Arc::new(AtomicUsize::new(0));
    let batch_hits = Arc::new(AtomicUsize::new(0));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = listener.local_addr().unwrap();
    let upstream_url = format!("http://{upstream_addr}");

    let auth_alpha = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("x-access-token:token-alpha")
    );
    let dl_hits_c = Arc::clone(&download_hits);
    let batch_hits_c = Arc::clone(&batch_hits);
    let payload_c = blob_payload.clone();
    let corrupt_c = corrupt_payload.clone();
    let oid_c = blob_oid.clone();
    let oid_cdn_c = blob_oid.clone();
    let corrupt_oid_c = corrupt_oid.clone();
    let upstream_url_c = upstream_url.clone();

    let upstream_router = Router::new()
        .route(
            "/acme/privgame.git/info/lfs/objects/batch",
            post(move |headers: http::HeaderMap, body: axum::body::Bytes| {
                let auth_alpha = auth_alpha.clone();
                let batch_hits = Arc::clone(&batch_hits_c);
                let oid = oid_c.clone();
                let corrupt_oid = corrupt_oid_c.clone();
                let upstream_url = upstream_url_c.clone();
                async move {
                    batch_hits.fetch_add(1, Ordering::SeqCst);
                    let got_auth = headers
                        .get(http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if got_auth != auth_alpha {
                        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                    }
                    let req_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let req_oid = req_json["objects"][0]["oid"].as_str().unwrap_or("");
                    let (href, size) = if req_oid == oid {
                        (format!("{upstream_url}/cdn/{oid}"), blob_size)
                    } else if req_oid == corrupt_oid {
                        (format!("{upstream_url}/cdn/{corrupt_oid}"), corrupt_size)
                    } else {
                        return (StatusCode::NOT_FOUND, "missing").into_response();
                    };
                    let resp = serde_json::json!({
                        "transfer": "basic",
                        "objects": [{
                            "oid": req_oid,
                            "size": size,
                            "authenticated": true,
                            "actions": {
                                "download": {
                                    "href": href,
                                    "header": { "Authorization": "Bearer secret-cdn-token-must-strip" },
                                    "expires_in": 600
                                },
                                "upload": { "href": "https://evil.example/upload" }
                            }
                        }]
                    });
                    (
                        StatusCode::OK,
                        [(http::header::CONTENT_TYPE, "application/vnd.git-lfs+json")],
                        serde_json::to_vec(&resp).unwrap(),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/cdn/{oid}",
            get(move |axum::extract::Path(req_oid): axum::extract::Path<String>, headers: http::HeaderMap| {
                let dl_hits = Arc::clone(&dl_hits_c);
                let payload = payload_c.clone();
                let corrupt = corrupt_c.clone();
                let oid = oid_cdn_c.clone();
                async move {
                    dl_hits.fetch_add(1, Ordering::SeqCst);
                    // Verify host forwarded the upstream CDN header (which the guest never saw).
                    let cdn_auth = headers
                        .get(http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if cdn_auth != "Bearer secret-cdn-token-must-strip" {
                        return (StatusCode::FORBIDDEN, "missing cdn token").into_response();
                    }
                    if req_oid == oid {
                        (StatusCode::OK, payload).into_response()
                    } else {
                        (StatusCode::OK, corrupt).into_response()
                    }
                }
            }),
        );
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, upstream_router).await.unwrap();
    });

    let tmp = tempfile::tempdir().unwrap();
    let lfs_cache = LfsCacheStore::new(tmp.path().join("cache/lfs"));
    let router_alpha = new_git_upload_proxy_with_stores(
        &upstream_url,
        "token-alpha",
        None,
        Some(lfs_cache.clone()),
    );
    let router_beta = new_git_upload_proxy_with_stores(
        &upstream_url,
        "token-beta",
        None,
        Some(lfs_cache.clone()),
    );
    let router_anon =
        new_git_upload_proxy_with_stores(&upstream_url, "", None, Some(lfs_cache.clone()));

    // 1. Security test (b): guest LFS upload operation MUST be rejected with 403.
    let upload_body = serde_json::json!({
        "operation": "upload",
        "transfers": ["basic"],
        "objects": [{"oid": blob_oid, "size": blob_size}]
    })
    .to_string();
    let (st_up, _) = send_proxy_req(
        &router_alpha,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/acme/privgame.git/info/lfs/objects/batch"),
        &[],
        &upload_body,
    )
    .await;
    assert_eq!(
        st_up,
        StatusCode::FORBIDDEN,
        "LFS upload from guest must be rejected with 403"
    );
    assert_eq!(batch_hits.load(Ordering::SeqCst), 0);

    // 2. Authorized download batch rewrites href to /lfs-cache/... and strips upstream CDN tokens.
    let dl_body = serde_json::json!({
        "operation": "download",
        "transfers": ["basic"],
        "objects": [{"oid": blob_oid, "size": blob_size}]
    })
    .to_string();
    let (st_batch, batch_resp) = send_proxy_req(
        &router_alpha,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/acme/privgame.git/info/lfs/objects/batch"),
        &[("authorization", "Bearer guest-spoofed-token")],
        &dl_body,
    )
    .await;
    assert_eq!(st_batch, StatusCode::OK);
    let batch_json: serde_json::Value = serde_json::from_str(&batch_resp).unwrap();
    let rewritten_href = batch_json["objects"][0]["actions"]["download"]["href"]
        .as_str()
        .unwrap();
    assert_eq!(
        rewritten_href,
        format!("http://{INTERNAL_GIT_HOST}/lfs-cache/acme/privgame/{blob_oid}")
    );
    assert!(
        batch_json["objects"][0]["actions"]["download"]
            .get("header")
            .is_none(),
        "upstream CDN auth headers must be stripped from guest batch response"
    );
    assert!(
        batch_json["objects"][0]["actions"].get("upload").is_none(),
        "upload actions must be stripped defensively"
    );

    // 3. First download is a cache miss (fetches & verifies SHA-256); second is a cache HIT.
    let (st_get1, bytes1) =
        send_proxy_req(&router_alpha, Method::GET, rewritten_href, &[], "").await;
    assert_eq!(st_get1, StatusCode::OK);
    assert_eq!(bytes1.as_bytes(), blob_payload.as_slice());
    assert_eq!(download_hits.load(Ordering::SeqCst), 1);

    let (st_get2, bytes2) =
        send_proxy_req(&router_alpha, Method::GET, rewritten_href, &[], "").await;
    assert_eq!(st_get2, StatusCode::OK);
    assert_eq!(bytes2.as_bytes(), blob_payload.as_slice());
    assert_eq!(
        download_hits.load(Ordering::SeqCst),
        1,
        "second fetch with same token must be served from disk cache"
    );

    // 4. Security test (c): private repo LFS blob cached for Token A MUST NOT be served to Token B or anon!
    let (st_beta_batch, _) = send_proxy_req(
        &router_beta,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/acme/privgame.git/info/lfs/objects/batch"),
        &[],
        &dl_body,
    )
    .await;
    assert_eq!(st_beta_batch, StatusCode::UNAUTHORIZED);

    let (st_beta_cache, _) =
        send_proxy_req(&router_beta, Method::GET, rewritten_href, &[], "").await;
    assert_eq!(
        st_beta_cache,
        StatusCode::FORBIDDEN,
        "Token B must not read Token A's cached private LFS blob"
    );

    let (st_anon_cache, _) =
        send_proxy_req(&router_anon, Method::GET, rewritten_href, &[], "").await;
    assert_eq!(
        st_anon_cache,
        StatusCode::UNAUTHORIZED,
        "unauthenticated caller must not read cached private LFS blob"
    );

    // 5. Corrupt upstream bytes (SHA-256 mismatch) are rejected with 502 and never cached.
    let corrupt_body = serde_json::json!({
        "operation": "download",
        "transfers": ["basic"],
        "objects": [{"oid": corrupt_oid, "size": corrupt_size}]
    })
    .to_string();
    let (st_c_batch, c_resp) = send_proxy_req(
        &router_alpha,
        Method::POST,
        &format!("http://{INTERNAL_GIT_HOST}/github/acme/privgame.git/info/lfs/objects/batch"),
        &[],
        &corrupt_body,
    )
    .await;
    assert_eq!(st_c_batch, StatusCode::OK);
    let c_json: serde_json::Value = serde_json::from_str(&c_resp).unwrap();
    let c_href = c_json["objects"][0]["actions"]["download"]["href"]
        .as_str()
        .unwrap();
    let (st_c_get, _) = send_proxy_req(&router_alpha, Method::GET, c_href, &[], "").await;
    assert_eq!(st_c_get, StatusCode::BAD_GATEWAY);
    assert!(
        !lfs_cache.object_path(&corrupt_oid).unwrap().exists(),
        "corrupt LFS object must never be committed to cache"
    );

    // 6. Stats & LRU eviction.
    let stats = lfs_cache.stats();
    assert_eq!(stats.kind, CACHE_KIND_LFS);
    assert_eq!(stats.objects, 1);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 2);

    let (freed, removed) = lfs_cache.prune_lru(Duration::ZERO, 1).unwrap();
    assert_eq!(removed, 1);
    assert!(freed > 0);
    assert_eq!(lfs_cache.stats().objects, 0);

    server_handle.abort();
}

#[test]
fn inject_microvm_lfs_git_config_env_binds_trusted_binary_and_respects_disabled() {
    use crate::engine::microvm_backend::{HOST_LFS_MODE_ENV, host_only_env};

    assert!(host_only_env(HOST_LFS_MODE_ENV));

    let mut env = HashMap::new();
    rewrite_git_instead_of_env(&mut env, "");
    let base_count: usize = env["GIT_CONFIG_COUNT"].parse().unwrap();

    // Disabled injects nothing.
    let mut disabled = env.clone();
    inject_microvm_lfs_git_config_env(
        &mut disabled,
        "disabled",
        Some("https://github.com/acme/game.git"),
    );
    assert_eq!(disabled["GIT_CONFIG_COUNT"], base_count.to_string());

    // Auto/enabled appends trusted /usr/bin/git-lfs entries and lfs.url.
    inject_microvm_lfs_git_config_env(&mut env, "auto", Some("https://github.com/acme/game.git"));
    let new_count: usize = env["GIT_CONFIG_COUNT"].parse().unwrap();
    assert_eq!(new_count, base_count + 5);
    let pairs: HashMap<&str, &str> = (0..new_count)
        .map(|i| {
            (
                env[&format!("GIT_CONFIG_KEY_{i}")].as_str(),
                env[&format!("GIT_CONFIG_VALUE_{i}")].as_str(),
            )
        })
        .collect();
    assert_eq!(
        pairs["filter.lfs.process"],
        "/usr/bin/git-lfs filter-process"
    );
    assert_eq!(pairs["filter.lfs.clean"], "/usr/bin/git-lfs clean -- %f");
    assert_eq!(pairs["filter.lfs.smudge"], "/usr/bin/git-lfs smudge -- %f");
    assert_eq!(pairs["filter.lfs.required"], "true");
    assert_eq!(
        pairs["lfs.url"],
        format!("http://{INTERNAL_GIT_HOST}/github/acme/game.git/info/lfs")
    );
}
