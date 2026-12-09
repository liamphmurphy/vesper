//! Host-side git plumbing for microVM runs: the read-only smart-HTTP upload
//! proxy, git `insteadOf` rewriting, bounded guest-to-host bundle copy, host
//! push/checkpoint execution, and host-side bare-repo inspection.
//!
//! Ported from `server/internal/runner/microvm_git.go`.
//!
//! Security boundary:
//! - Git credentials (`git:pat`, SSH deploy keys) stay on the host and never
//!   enter the microVM process environment.
//! - Guest fetches go through [`new_git_upload_proxy`] (`http://git.vesper.internal/github/...`),
//!   which strictly allows only read-only `git-upload-pack` (`GET .../info/refs?service=git-upload-pack`
//!   and `POST .../git-upload-pack`), rejects path traversal / percent-encoded
//!   dots or slashes / `git-receive-pack` / unexpected query parameters, strips
//!   any guest `Authorization` header, and injects Basic `x-access-token` auth
//!   on the host.
//! - Pushes and chat checkpoints bundle commits inside the guest with zero
//!   credentials, stream the bundle out to a private `0700` host temp directory
//!   (`0600` file, bounded by [`MAX_HOST_BUNDLE_BYTES`]), and execute the push
//!   from the host in an isolated bare repository with `GH_TOKEN` passed via
//!   environment only and redacted from all output and errors.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::future::BoxFuture;
use http::header::HeaderValue;
use http::{Method, StatusCode};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::backend::{Backend, shell_quote};
use super::checkpoint::{
    CHAT_CHECKPOINT_REF, CHECKPOINT_PUSHED, CHECKPOINT_REMOTE_HAS, CheckpointMeta,
    chat_checkpoint_commit_script, checkpoint_too_large_reason, largest_unsaved_files_script,
    parse_checkpoint_meta,
};
use super::code_review::{Commit, is_commit, parse_commit_list};
use super::codechanges::{CodeChange, parse_code_changes};
use super::codechanges_run::CODE_DIFF_READ_LIMIT;
use super::execution::{Ctx, cancellable, db};
use super::microvm_backend::{GitProxy, MicroVm, path_clean, path_join, proxy_client};
use super::pr_gates::{PR_GATE_MAX_FILE_BYTES, PushGateBase, split_non_empty_lines};
use super::push_staging::{
    BASE_MARKER, BUNDLE_MARKER, HostGitPusher, PUSH_ROOT, STAGED_MARKER, WORKFLOWS_MARKER,
    bundle_path, bundle_script, https_url, last_line, marker_value, parse_repo, push_bundle_script,
    push_checkpoint_bundle_script, push_error_detail, redact_and_budget_code_changes, stage_dir,
    staging_branch,
};
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::subagent_worktree::last_lines;
use crate::microvm::INTERNAL_GIT_HOST;
use crate::store::code_review::{SetPushRequestStagedParams, set_push_request_staged};
use crate::store::models::PushRequest;

/// Maximum bundle size streamed from a guest workspace to the host (256 MiB).
pub const MAX_HOST_BUNDLE_BYTES: u64 = 256 << 20;

/// Maximum request body buffered for a `POST .../git-upload-pack` negotiation
/// request (64 MiB). Responses (the packfile) are streamed directly.
const MAX_UPLOAD_PACK_REQUEST_BYTES: usize = 64 << 20;

/// Implemented by backends whose isolation boundary keeps `git:pat` on the host
/// rather than inside run VMs (Go `HostGitBackend`).
pub trait HostGitBackend: Send + Sync {
    fn host_git_only(&self) -> bool;
}

impl HostGitBackend for MicroVm {
    fn host_git_only(&self) -> bool {
        true
    }
}

/// Concrete [`GitProxy`] implementation backed by [`new_git_upload_proxy`] and
/// [`rewrite_git_instead_of_env`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GitUploadProxy;

impl GitProxy for GitUploadProxy {
    fn upload_proxy(&self, upstream_base: &str, pat: &str) -> Router {
        new_git_upload_proxy(upstream_base, pat)
    }

    fn rewrite_instead_of_env(&self, env: &mut HashMap<String, String>, from: &str) {
        rewrite_git_instead_of_env(env, from);
    }
}

/// Concrete [`HostGitPusher`] implementation delegating to
/// [`Runner::stage_on_host`] and [`Runner::push_checkpoint_on_host`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HostGit;

impl HostGitPusher for HostGit {
    fn stage_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a PushRequest,
        dir: &'a str,
        repo_url: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<PushRequest, String>> {
        Box::pin(runner.stage_on_host(ctx, c, req, dir, repo_url, token))
    }

    fn push_checkpoint_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip: &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(runner.push_checkpoint_on_host(
            ctx,
            run_id,
            dir,
            branch,
            repo_url,
            token,
            Some(skip),
        ))
    }
}

impl HostGitPusher for MicroVm {
    fn stage_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a PushRequest,
        dir: &'a str,
        repo_url: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<PushRequest, String>> {
        Box::pin(runner.stage_on_host(ctx, c, req, dir, repo_url, token))
    }

    fn push_checkpoint_on_host<'a>(
        &'a self,
        runner: &'a Runner,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip: &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
    ) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(runner.push_checkpoint_on_host(
            ctx,
            run_id,
            dir,
            branch,
            repo_url,
            token,
            Some(skip),
        ))
    }
}

/// Internal state for [`new_git_upload_proxy`]. Intentionally does not derive
/// `Debug` so the injected auth header can never be accidentally logged.
struct UploadProxyState {
    client: reqwest::Client,
    target: Url,
    target_host: HeaderValue,
    auth_header: Option<HeaderValue>,
}

fn proxy_error(status: StatusCode, msg: &'static str) -> Response {
    (status, format!("{msg}\n")).into_response()
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn bad_gateway_router() -> Router {
    Router::new()
        .fallback(|| async { proxy_error(StatusCode::BAD_GATEWAY, "invalid upstream git URL") })
}

/// Returns an HTTP router mapped at `http://git.vesper.internal` allowing
/// read-only smart-HTTP `git-upload-pack` fetches with host-injected PAT while
/// rejecting `git-receive-pack` pushes, path traversal, and unrelated paths.
///
/// Port of Go's `newGitUploadProxy`.
pub fn new_git_upload_proxy(github_base_url: &str, token: &str) -> Router {
    let base = if github_base_url.is_empty() {
        "https://github.com"
    } else {
        github_base_url
    };
    let trimmed = base.trim_end_matches('/');
    let Ok(target) = Url::parse(trimmed) else {
        return bad_gateway_router();
    };
    let Some(host_str) = target.host_str().filter(|h| !h.is_empty()) else {
        return bad_gateway_router();
    };
    if !matches!(target.scheme(), "http" | "https") {
        return bad_gateway_router();
    }
    let target_host_str = match target.port() {
        Some(port) => format!("{host_str}:{port}"),
        None => host_str.to_string(),
    };
    let Ok(target_host) = HeaderValue::from_str(&target_host_str) else {
        return bad_gateway_router();
    };
    let auth_header = if token.is_empty() {
        None
    } else {
        let encoded = STANDARD.encode(format!("x-access-token:{token}"));
        HeaderValue::from_str(&format!("Basic {encoded}")).ok()
    };
    let client = proxy_client(!is_loopback_url(&target));
    let state = Arc::new(UploadProxyState {
        client,
        target,
        target_host,
        auth_header,
    });
    Router::new().fallback(move |req: Request| {
        let state = Arc::clone(&state);
        async move { handle_git_upload_proxy(state, req).await }
    })
}

async fn handle_git_upload_proxy(state: Arc<UploadProxyState>, req: Request) -> Response {
    // `req.uri().path()` is the raw (still percent-encoded) URI path.
    let raw_path = req.uri().path();
    let raw_lower = raw_path.to_ascii_lowercase();
    if raw_lower.contains("%2e") || raw_lower.contains("%2f") {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    }
    let Ok(decoded) = percent_encoding::percent_decode_str(raw_path).decode_utf8() else {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    };
    let p = decoded.as_ref();
    if !raw_path.starts_with("/github/")
        || !p.starts_with("/github/")
        || raw_path.contains("..")
        || p.contains("..")
        || p.contains('\0')
        || path_clean(raw_path) != raw_path
        || path_clean(p) != p
    {
        return proxy_error(StatusCode::FORBIDDEN, "vesper git proxy: forbidden path");
    }

    let raw_query = req.uri().query().unwrap_or("");
    let mut services: Vec<String> = Vec::new();
    let mut has_other_params = false;
    if !raw_query.is_empty() {
        for (k, v) in url::form_urlencoded::parse(raw_query.as_bytes()) {
            if k == "service" {
                services.push(v.into_owned());
            } else {
                has_other_params = true;
            }
        }
    }
    for svc in &services {
        if svc == "git-receive-pack" {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: push disabled from microVM (host-side push only)",
            );
        }
    }
    if p.ends_with("/git-receive-pack") {
        return proxy_error(
            StatusCode::FORBIDDEN,
            "vesper git proxy: push disabled from microVM (host-side push only)",
        );
    }

    let has_semicolon = raw_query.contains(';');
    if p.ends_with("/info/refs") {
        if *req.method() != Method::GET
            || services.len() != 1
            || services.first().map(String::as_str) != Some("git-upload-pack")
            || has_other_params
            || has_semicolon
        {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: only git-upload-pack allowed",
            );
        }
        let decoded_path = p.to_owned();
        return forward_git_upload_request(&state, req, &decoded_path).await;
    }

    if p.ends_with("/git-upload-pack") && *req.method() == Method::POST {
        if !services.is_empty() {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: unexpected service query parameter",
            );
        }
        if has_other_params || has_semicolon || !raw_query.is_empty() {
            return proxy_error(
                StatusCode::FORBIDDEN,
                "vesper git proxy: unexpected query parameter",
            );
        }
        let decoded_path = p.to_owned();
        return forward_git_upload_request(&state, req, &decoded_path).await;
    }

    proxy_error(
        StatusCode::FORBIDDEN,
        "vesper git proxy: unsupported git endpoint",
    )
}

async fn forward_git_upload_request(
    state: &UploadProxyState,
    req: Request,
    decoded_path: &str,
) -> Response {
    let cleaned = path_clean(decoded_path);
    let clean_path = cleaned.strip_prefix("/github").unwrap_or(&cleaned);
    let mut upstream_url = state.target.clone();
    let base = upstream_url.path().trim_end_matches('/').to_string();
    upstream_url.set_path(&format!("{base}{clean_path}"));
    if clean_path.ends_with("/info/refs") {
        upstream_url.set_query(Some("service=git-upload-pack"));
    } else {
        upstream_url.set_query(None);
    }

    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_UPLOAD_PACK_REQUEST_BYTES).await else {
        return proxy_error(
            StatusCode::BAD_GATEWAY,
            "vesper git proxy: invalid request body",
        );
    };

    let mut rb = state.client.request(parts.method, upstream_url).body(bytes);
    for (k, v) in &parts.headers {
        // Strip Host, any guest-supplied Authorization, and hop-by-hop headers.
        if matches!(
            k.as_str(),
            "host"
                | "authorization"
                | "content-length"
                | "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "proxy-connection"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        ) {
            continue;
        }
        rb = rb.header(k, v);
    }
    rb = rb.header(http::header::HOST, state.target_host.clone());
    if let Some(auth) = &state.auth_header {
        rb = rb.header(http::header::AUTHORIZATION, auth.clone());
    }

    match rb.send().await {
        Ok(resp) => {
            let mut out = Response::builder().status(resp.status());
            for (k, v) in resp.headers() {
                if matches!(
                    k.as_str(),
                    "connection" | "keep-alive" | "transfer-encoding"
                ) {
                    continue;
                }
                out = out.header(k, v);
            }
            out.body(Body::from_stream(resp.bytes_stream()))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(_) => proxy_error(StatusCode::BAD_GATEWAY, "vesper git proxy: upstream error"),
    }
}

/// Appends `url.http://git.vesper.internal/github/.insteadOf` entries to
/// `GIT_CONFIG_*` in `env` so HTTPS and SSH github.com remotes fetch through
/// the host upload proxy (Go `rewriteGitInsteadOfEnv`).
pub fn rewrite_git_instead_of_env(env: &mut HashMap<String, String>, rewrite_from: &str) {
    let mut from_https = if rewrite_from.is_empty() {
        "https://github.com/".to_string()
    } else {
        rewrite_from.to_string()
    };
    if !from_https.ends_with('/') {
        from_https.push('/');
    }
    let mut idx: usize = env
        .get("GIT_CONFIG_COUNT")
        .and_then(|raw| raw.parse::<isize>().ok())
        .filter(|&n| n > 0)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    // SSH remotes on github.com go through the proxy too: the VM has no
    // SSH key (pushes happen on the host, over HTTPS with the PAT).
    let key = format!("url.http://{INTERNAL_GIT_HOST}/github/.insteadOf");
    for from in [
        from_https.as_str(),
        "git@github.com:",
        "ssh://git@github.com/",
        "ssh://git@github.com:22/",
    ] {
        env.insert(format!("GIT_CONFIG_KEY_{idx}"), key.clone());
        env.insert(format!("GIT_CONFIG_VALUE_{idx}"), from.to_string());
        idx += 1;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), idx.to_string());
}

/// Streams a regular file from a guest workspace to `dst_path` on the host with
/// `0600` permissions, enforcing `limit` both before and during streaming
/// (Go `copyGuestFileToHost`).
pub async fn copy_guest_file_to_host(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    rel: &str,
    dst_path: &Path,
    limit: u64,
) -> io::Result<()> {
    let (mut reader, size) = b.open_workspace_file(ctx, run_id, rel, limit).await?;
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{rel} is larger than {} MiB", limit >> 20),
        ));
    }
    let mut opts = tokio::fs::OpenOptions::new();
    opts.create(true).read(true).write(true).truncate(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(dst_path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(dst_path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    let copy_res: io::Result<()> = async {
        let mut limited = AsyncReadExt::take(&mut reader, limit.saturating_add(1));
        let copied = tokio::select! {
            biased;
            () = ctx.cancelled() => {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "context canceled"));
            }
            res = tokio::io::copy(&mut limited, &mut file) => res?,
        };
        if copied > limit {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("{rel} exceeds limit of {limit} bytes"),
            ));
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(err) = copy_res {
        let _ = tokio::fs::remove_file(dst_path).await;
        return Err(err);
    }
    Ok(())
}

/// Private host-side temporary directory (`0700`) removed on drop.
struct HostTempDir {
    path: PathBuf,
}

impl HostTempDir {
    fn new(prefix: &str) -> io::Result<Self> {
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let candidate = base.join(format!("{prefix}{}", Uuid::new_v4()));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&candidate) {
                Ok(()) => return Ok(Self { path: candidate }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create unique temp dir",
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for HostTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Runs `push_bundle_script` on the host against `bundle_host_path`, passing
/// `token` only via `GH_TOKEN` and redacting it from combined output and errors
/// (Go `Runner.runHostPushBundle`).
#[allow(clippy::too_many_arguments)]
pub async fn run_host_push_bundle(
    ctx: &Ctx,
    bundle_host_path: &Path,
    bare_host_path: &Path,
    url: &str,
    dest_branch: &str,
    token: &str,
    base: bool,
) -> (String, Option<String>) {
    let bundle_name = bundle_host_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("push.bundle");
    let bare_name = bare_host_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("stage.git");
    let script = push_bundle_script(bundle_name, bare_name, url, dest_branch, base, true);
    run_host_push_script(ctx, &script, bundle_host_path, token).await
}

/// Runs a host push shell script in `bundle_host_path`'s directory with a
/// minimal environment (`PATH`, `HOME`, `TMPDIR`, `GH_TOKEN`), redacting
/// `GH_TOKEN` from both the combined output and any returned error string
/// (Go `Runner.runHostPushScript`).
pub async fn run_host_push_script(
    ctx: &Ctx,
    script: &str,
    bundle_host_path: &Path,
    token: &str,
) -> (String, Option<String>) {
    let host_dir = bundle_host_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(script)
        .current_dir(host_dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", host_dir)
        .env("TMPDIR", host_dir)
        .env("GH_TOKEN", token)
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            return (String::new(), Some("context canceled".to_string()));
        }
        res = cmd.output() => res,
    };
    match output {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.stderr.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            let redacted = redact(&combined, &token_env);
            if out.status.success() {
                (redacted, None)
            } else {
                let code = out.status.code().unwrap_or(-1);
                let tail = last_lines(&redacted, 10);
                let err_msg = if tail.is_empty() {
                    format!("exit {code}")
                } else {
                    format!("exit {code}: {tail}")
                };
                (redacted, Some(redact(&err_msg, &token_env)))
            }
        }
        Err(e) => (String::new(), Some(redact(&e.to_string(), &token_env))),
    }
}

/// Runs git on the host against a bare repository with hooks and global/system
/// config disabled, returning `(stdout, cut, exit_code)` (Go `hostGitCmd`).
pub async fn host_git_cmd(
    ctx: &Ctx,
    bare_dir: &Path,
    limit: usize,
    args: &[&str],
) -> io::Result<(Vec<u8>, bool, i32)> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(bare_dir)
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "context canceled"));
        }
        res = cmd.output() => res?,
    };
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        return Ok((output.stdout, false, code));
    }
    let mut out = output.stdout;
    let mut cut = false;
    if limit > 0 && out.len() > limit {
        out.truncate(limit);
        cut = true;
    }
    Ok((out, cut, 0))
}

/// Runs git on the host bare repo and returns its trimmed stdout, or `""` on
/// failure (Go `hostGitLine`).
pub async fn host_git_line(ctx: &Ctx, bare_dir: &Path, args: &[&str]) -> String {
    match host_git_cmd(ctx, bare_dir, 0, args).await {
        Ok((out, _, 0)) => String::from_utf8_lossy(&out).trim().to_string(),
        _ => String::new(),
    }
}

/// Lists commits in `base..head` from a host bare repo, newest first
/// (Go `hostCommitList`).
pub async fn host_commit_list(ctx: &Ctx, bare_dir: &Path, base: &str, head: &str) -> Vec<Commit> {
    if base == head {
        return Vec::new();
    }
    let range = format!("{base}..{head}");
    match host_git_cmd(
        ctx,
        bare_dir,
        1 << 20,
        &[
            "log",
            "--no-color",
            "--format=%H%x1f%s%x1e",
            "-n",
            "100",
            &range,
        ],
    )
    .await
    {
        Ok((out, _, 0)) => parse_commit_list(&out),
        _ => Vec::new(),
    }
}

/// Computes redacted display-budgeted and complete code changes between `from`
/// and `to` in a host bare repo (Go `hostCommitChanges`).
pub async fn host_commit_changes(
    ctx: &Ctx,
    bare_dir: &Path,
    from: &str,
    to: &str,
    env: &HashMap<String, String>,
) -> Result<(Vec<CodeChange>, Vec<CodeChange>), String> {
    let numstat_args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--numstat",
        "-z",
        from,
        to,
        "--",
    ];
    let (numstat, cut, code, err) = match host_git_cmd(ctx, bare_dir, 1 << 20, &numstat_args).await
    {
        Ok((out, cut, code)) => (out, cut, code, None),
        Err(e) => (Vec::new(), false, -1, Some(e.to_string())),
    };
    if err.is_some() || code != 0 || cut {
        return Err(format!(
            "git diff --numstat: exit {code}: {}",
            err.as_deref().unwrap_or("<nil>")
        ));
    }
    let patch_args = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-p",
        "--unified=3",
        from,
        to,
        "--",
    ];
    let (patch, patch_cut, code, err) =
        match host_git_cmd(ctx, bare_dir, CODE_DIFF_READ_LIMIT, &patch_args).await {
            Ok((out, cut, code)) => (out, cut, code, None),
            Err(e) => (Vec::new(), false, -1, Some(e.to_string())),
        };
    if err.is_some() || code != 0 {
        return Err(format!(
            "git diff -p: exit {code}: {}",
            err.as_deref().unwrap_or("<nil>")
        ));
    }
    let changes = parse_code_changes(&numstat, &String::from_utf8_lossy(&patch), patch_cut)?;
    Ok(redact_and_budget_code_changes(changes, env))
}

/// Joins `dir` and `suffix` with `/` separators, normalizing `""` and `"."`
/// (Go `pathOrDot`).
pub fn path_or_dot(dir: &str, suffix: &str) -> String {
    if dir.is_empty() || dir == "." {
        if suffix.is_empty() {
            return ".".to_string();
        }
        return suffix.to_string();
    }
    if suffix.is_empty() {
        return dir.to_string();
    }
    path_join(dir, suffix)
}

/// A staged change's base tree, read from the host's bare staging repository.
struct HostBaseTree {
    bare_dir: PathBuf,
    base: String,
}

impl PushGateBase for HostBaseTree {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let spec = format!("{}:{rel_path}", self.base);
            match host_git_cmd(
                ctx,
                &self.bare_dir,
                PR_GATE_MAX_FILE_BYTES,
                &["show", &spec],
            )
            .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            match host_git_cmd(
                ctx,
                &self.bare_dir,
                512 << 10,
                &["ls-tree", "-r", "--name-only", &self.base],
            )
            .await
            {
                Ok((b, _, 0)) => split_non_empty_lines(&b),
                _ => Vec::new(),
            }
        })
    }
}

/// A staged change's base tree, read from the workspace (used when promoting an
/// already-pushed draft PR with no new bundle commits).
struct WorkspaceBaseTreeHost<'r> {
    runner: &'r Runner,
    run_id: String,
    git_dir: String,
    base: String,
}

impl PushGateBase for WorkspaceBaseTreeHost<'_> {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let spec = format!("{}:{rel_path}", self.base);
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    PR_GATE_MAX_FILE_BYTES,
                    &["show", &spec],
                )
                .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            match self
                .runner
                .git_cmd(
                    ctx,
                    &self.run_id,
                    &self.git_dir,
                    None,
                    512 << 10,
                    &["ls-tree", "-r", "--name-only", &self.base],
                )
                .await
            {
                Ok((b, _, 0)) => split_non_empty_lines(&b),
                _ => Vec::new(),
            }
        })
    }
}

impl Runner {
    /// Stages a push request from the host (Go `Runner.stageOnHost`): bundles
    /// the branch in the guest with no credentials, copies the bundle to a
    /// private host directory, pushes to the staging ref from the host with
    /// `GH_TOKEN`, inspects commits/diff/PR gates on the host bare repo, and
    /// records the staged push request.
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_on_host(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        repo_url: &str,
        token: &str,
    ) -> Result<PushRequest, String> {
        let id = req.id.to_string();
        let guest_bundle = bundle_path(&id);
        let res = self
            .stage_on_host_inner(ctx, c, req, dir, repo_url, token, &id, &guest_bundle)
            .await;
        let cleanup = format!(
            "rm -rf {} {}",
            shell_quote(&stage_dir(&id)),
            shell_quote(&guest_bundle)
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                c.run.id,
                "vesper-push-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_on_host_inner(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        repo_url: &str,
        token: &str,
        id: &str,
        guest_bundle: &str,
    ) -> Result<PushRequest, String> {
        let staging = staging_branch(req.id);
        let (out, err) = self
            .run_script_output(
                ctx,
                c.run.id,
                "vesper-push-bundle",
                &bundle_script(dir, &format!("refs/heads/{}", req.branch), guest_bundle),
                &HashMap::new(),
            )
            .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                last_line(&out, Some(&err.to_string()))
            ));
        }
        if !out.contains(BUNDLE_MARKER) {
            if let Some(promoted) = self
                .stage_existing_draft_promotion_host(ctx, c, req, dir, token)
                .await?
            {
                return Ok(promoted);
            }
            return Err(format!(
                "{} has no commits GitHub doesn't already have. Commit the work, then ask again.",
                req.branch
            ));
        }

        let host_tmp = HostTempDir::new("vesper-stage-").map_err(|e| e.to_string())?;
        let host_bundle = host_tmp.path().join("push.bundle");
        copy_guest_file_to_host(
            &ctx.cancel,
            self.backend.as_ref(),
            &c.run.id.to_string(),
            guest_bundle,
            &host_bundle,
            MAX_HOST_BUNDLE_BYTES,
        )
        .await
        .map_err(|e| format!("read staged bundle: {e}"))?;

        let host_bare = host_tmp.path().join("stage.git");
        let (out, err) = run_host_push_bundle(
            ctx,
            &host_bundle,
            &host_bare,
            repo_url,
            &staging,
            token,
            true,
        )
        .await;
        if let Some(err) = err {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&out, Some(&err))
            ));
        }
        let base_branch = marker_value(&out, STAGED_MARKER);
        let base = marker_value(&out, BASE_MARKER);
        if base_branch.is_empty() {
            return Err(format!(
                "Couldn't stage {}: {}",
                req.branch,
                push_error_detail(&out, None)
            ));
        }
        if base_branch == req.branch {
            return Err(format!(
                "{} is the default branch; push a work branch instead.",
                req.branch
            ));
        }

        let head = host_git_line(
            ctx,
            &host_bare,
            &["rev-parse", "--verify", "-q", "refs/heads/stage"],
        )
        .await;
        if !is_commit(&head) || !is_commit(&base) {
            return Err(format!(
                "{} shares no history with the repository on GitHub.",
                req.branch
            ));
        }
        let commits = host_commit_list(ctx, &host_bare, &base, &head).await;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (display_files, all_files) =
            match host_commit_changes(ctx, &host_bare, &base, &head, &token_env).await {
                Ok(v) => v,
                Err(err) => {
                    tracing::warn!(id = %id, %err, "staged diff");
                    (Vec::new(), Vec::new())
                }
            };
        let tree = HostBaseTree {
            bare_dir: host_bare,
            base: base.clone(),
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all_files,
                out.contains(WORKFLOWS_MARKER),
                &tree,
            )
            .await;
        self.set_staged_host(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            Some(&staging),
            &commits,
            &display_files,
            gate_report,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn set_staged_host(
        &self,
        ctx: &Ctx,
        req: &PushRequest,
        base_branch: &str,
        base: &str,
        head: &str,
        staging: Option<&str>,
        commits: &[Commit],
        files: &[CodeChange],
        gate_report: Option<Value>,
    ) -> Result<PushRequest, String> {
        let p = SetPushRequestStagedParams {
            id: req.id,
            base_branch: Some(base_branch),
            base_sha: Some(base),
            head_sha: Some(head),
            staging_ref: staging,
            commits: serde_json::to_value(commits).unwrap_or(Value::Null),
            files: serde_json::to_value(files).unwrap_or(Value::Null),
            gate_report,
        };
        match cancellable(ctx, async {
            set_push_request_staged(&self.pool, &p).await.map_err(db)
        })
        .await
        {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(sqlx::Error::RowNotFound.to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Promotes a non-draft push request whose branch tip is already on GitHub
    /// as an open draft PR (mirrors `push_staging::Runner::stage_existing_draft_promotion`).
    async fn stage_existing_draft_promotion_host(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        token: &str,
    ) -> Result<Option<PushRequest>, String> {
        if req.draft {
            return Ok(None);
        }
        let Some((owner, name)) = parse_repo(&req.repo_url) else {
            return Ok(None);
        };
        let Some(gh) = &self.push_github else {
            return Ok(None);
        };
        let run_id = c.run.id.to_string();
        let branch_ref = format!("refs/heads/{}", req.branch);
        let head = self
            .git_line(
                ctx,
                &run_id,
                dir,
                &["rev-parse", "--verify", "-q", &branch_ref],
            )
            .await;
        if !is_commit(&head) {
            return Ok(None);
        }
        let pr = match gh
            .open_pull_request(ctx, token, &owner, &name, &req.branch)
            .await
        {
            Ok(Some(pr)) if pr.draft && pr.head_sha == head => pr,
            _ => return Ok(None),
        };
        let mut base_branch = pr.base_ref.trim().to_string();
        if base_branch.is_empty() {
            let sym = self
                .git_line(
                    ctx,
                    &run_id,
                    dir,
                    &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
                )
                .await;
            if !sym.is_empty() {
                base_branch = sym
                    .strip_prefix("refs/remotes/origin/")
                    .unwrap_or(&sym)
                    .to_string();
            }
        }
        if base_branch.is_empty() || base_branch == req.branch {
            return Ok(None);
        }
        let origin_base = format!("origin/{base_branch}");
        let mut base = self
            .git_line(ctx, &run_id, dir, &["merge-base", &origin_base, &head])
            .await;
        if !is_commit(&base) && is_commit(&pr.base_sha) {
            base = pr.base_sha.clone();
        }
        if !is_commit(&base) {
            return Ok(None);
        }
        let commits = self.commit_list(ctx, &run_id, dir, &base, &head).await;
        let token_env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
        let (display, all) = match self
            .commit_changes(ctx, &run_id, dir, &base, &head, &token_env)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(id = %req.id, %err, "draft promotion diff");
                (Vec::new(), Vec::new())
            }
        };
        let tree = WorkspaceBaseTreeHost {
            runner: self,
            run_id,
            git_dir: dir.to_string(),
            base: base.clone(),
        };
        let gate_report = self
            .evaluate_push_gates(
                ctx,
                c,
                req,
                dir,
                &base_branch,
                &base,
                &head,
                token,
                &all,
                false,
                &tree,
            )
            .await;
        self.set_staged_host(
            ctx,
            req,
            &base_branch,
            &base,
            &head,
            None,
            &commits,
            &display,
            gate_report,
        )
        .await
        .map(Some)
    }

    /// Saves one checkout of a coding chat to `branch` from the host
    /// (Go `Runner.pushCheckpointOnHost`): builds the checkpoint commit and
    /// bundle inside the guest with no credentials, copies the bundle to a
    /// private host temp dir, and pushes from the host (injecting `token` only
    /// for `github.com` URLs).
    #[allow(clippy::too_many_arguments)]
    pub async fn push_checkpoint_on_host<'a>(
        &'a self,
        ctx: &'a Ctx,
        run_id: Uuid,
        dir: &'a str,
        branch: &'a str,
        repo_url: &'a str,
        token: &'a str,
        skip_if_contained: Option<
            &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
        >,
    ) -> Result<String, AppError> {
        let run_id_str = run_id.to_string();
        let commit_script = format!(
            "if [ ! -d {} ]; then echo vesper-checkpoint-absent; exit 0; fi\n(cd {}\n{})\n",
            shell_quote(&path_or_dot(dir, ".git")),
            shell_quote(&path_or_dot(dir, "")),
            chat_checkpoint_commit_script()
        );
        let commit_out = self
            .run_script(
                ctx,
                run_id,
                "vesper-checkpoint",
                &commit_script,
                &HashMap::new(),
            )
            .await?;
        if commit_out.contains("vesper-checkpoint-absent") {
            return Ok(commit_out);
        }

        let guest_bundle = format!("{PUSH_ROOT}/checkpoint-{run_id_str}.bundle");
        let res = self
            .push_checkpoint_on_host_inner(
                ctx,
                run_id,
                &run_id_str,
                dir,
                branch,
                repo_url,
                token,
                &commit_out,
                &guest_bundle,
                skip_if_contained,
            )
            .await;
        let cleanup = format!(
            "rm -f {} {}",
            shell_quote(&guest_bundle),
            shell_quote(&format!("{guest_bundle}.lock"))
        );
        let _ = self
            .run_script(
                &ctx.without_cancel(),
                run_id,
                "vesper-checkpoint-cleanup",
                &cleanup,
                &HashMap::new(),
            )
            .await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn push_checkpoint_on_host_inner<'a>(
        &'a self,
        ctx: &'a Ctx,
        run_id: Uuid,
        run_id_str: &str,
        dir: &str,
        branch: &str,
        repo_url: &str,
        token: &str,
        commit_out: &str,
        guest_bundle: &str,
        skip_if_contained: Option<
            &'a (dyn Fn(CheckpointMeta) -> BoxFuture<'a, bool> + Send + Sync),
        >,
    ) -> Result<String, AppError> {
        let out = self
            .run_script(
                ctx,
                run_id,
                "vesper-checkpoint-bundle",
                &bundle_script(&path_or_dot(dir, ""), CHAT_CHECKPOINT_REF, guest_bundle),
                &HashMap::new(),
            )
            .await?;
        if !out.contains(BUNDLE_MARKER) {
            return Ok(commit_out.to_string());
        }
        let meta = parse_checkpoint_meta(commit_out);
        if let Some(skip) = skip_if_contained
            && skip(meta).await
        {
            return Ok(commit_out.to_string());
        }

        let host_tmp = HostTempDir::new("vesper-ckpt-").map_err(AppError::internal)?;
        let host_bundle = host_tmp.path().join("push.bundle");
        if let Err(e) = copy_guest_file_to_host(
            &ctx.cancel,
            self.backend.as_ref(),
            run_id_str,
            guest_bundle,
            &host_bundle,
            MAX_HOST_BUNDLE_BYTES,
        )
        .await
        {
            if e.kind() != io::ErrorKind::FileTooLarge {
                return Err(AppError::internal(format!("read checkpoint bundle: {e}")));
            }
            // Retrying can't help until the work changes: say what is big so
            // the person can decide (see CHECKPOINT_TOO_LARGE).
            let largest = self
                .run_script(
                    ctx,
                    run_id,
                    "vesper-checkpoint-largest",
                    &largest_unsaved_files_script(&path_or_dot(dir, "")),
                    &HashMap::new(),
                )
                .await
                .unwrap_or_default();
            return Err(AppError::internal(checkpoint_too_large_reason(
                MAX_HOST_BUNDLE_BYTES,
                &largest,
            )));
        }

        let (push_url, push_tok) = match https_url(repo_url) {
            Some(u) => (u, token),
            None => (repo_url.to_string(), ""),
        };
        let host_bare = host_tmp.path().join("ckpt.git");
        let bare_name = host_bare
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("ckpt.git");
        let script =
            push_checkpoint_bundle_script("push.bundle", bare_name, &push_url, branch, true);
        let (push_out, err) = run_host_push_script(ctx, &script, &host_bundle, push_tok).await;
        if let Some(err) = err {
            return Err(AppError::internal(err));
        }
        if push_out.contains(CHECKPOINT_REMOTE_HAS) {
            return Ok(commit_out.to_string());
        }
        Ok(format!("{commit_out}\n{CHECKPOINT_PUSHED}"))
    }
}

#[cfg(test)]
#[path = "microvm_git_tests.rs"]
mod tests;
