//! Live bidirectional worktree sync HTTP endpoints (`/sync/*`) mounted on an
//! attached chat run's Step Into Run gateway router.
//!
//! Endpoints:
//! - `GET  /sync/manifest`        — walk the microVM worktree (excluding `.git`, `.vesper-run`, `.lazyagents`)
//! - `GET  /sync/file?path=<rel>` — read one file's raw bytes (up to 16 MiB)
//! - `POST /sync/write`           — write a batch of base64-encoded files into the microVM worktree
//! - `POST /sync/delete`          — unlink a batch of relative file paths from the microVM worktree
//!
//! Auth shares [`TerminalAuth`] with `/ws` and `/display`: accepts either the
//! `vesper_session` cookie (browser/Mac app) or `Authorization: Bearer <token>`
//! (CLI `vesper sync` on macOS/Linux/Windows). When an `Origin` header is
//! present, it must match the configured allowed origins.

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use vesper_core::auth::SESSION_COOKIE;
use vesper_guest_proto::{DirEntry, FileWrite};

use super::dev_workspace::TerminalAuth;
use super::sandbox_shared::RunPtyBackend;

/// Per-file read/write cap (16 MiB), matching `vesper_guest_proto::MAX_FRAME_SIZE`.
pub const MAX_SYNC_FILE_BYTES: i64 = 16 << 20;

/// Maximum HTTP request body accepted by `POST /sync/write` (24 MiB to allow
/// base64 overhead over a 16 MiB batch).
const MAX_SYNC_BODY_BYTES: usize = 24 << 20;

/// Validates and normalizes a worktree-relative path to POSIX `/` separators.
/// Rejects absolute paths, `..` traversal, Windows drive prefixes, NUL bytes,
/// empty paths, and reserved metadata directories (`.git`, `.vesper-run`,
/// `.lazyagents`).
pub fn normalize_rel_path(raw: &str) -> Result<String, String> {
    if raw.contains('\0') {
        return Err(format!("invalid path {raw:?}: contains NUL byte"));
    }
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(format!("invalid relative path {raw:?}"));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("invalid relative path {raw:?}: drive prefix"));
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!("invalid relative path {raw:?}: parent traversal"));
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err(format!("invalid relative path {raw:?}"));
    }
    if parts
        .iter()
        .any(|p| matches!(*p, ".git" | ".vesper-run" | ".lazyagents"))
    {
        return Err(format!("reserved metadata path {raw:?}"));
    }
    Ok(parts.join("/"))
}

#[derive(Clone)]
struct SyncRouterState {
    origins: Arc<Vec<String>>,
    auth: Option<Arc<dyn TerminalAuth>>,
    backend: Arc<dyn RunPtyBackend>,
    run_id: String,
    repo_dir: String,
}

#[derive(Debug, Serialize)]
struct ManifestResponse {
    work_dir: String,
    entries: Vec<DirEntry>,
}

#[derive(Debug, Deserialize)]
struct FileQuery {
    path: String,
}

#[derive(Debug, Deserialize)]
struct WriteFilePayload {
    rel: String,
    data_b64: String,
    #[serde(default)]
    mode: u32,
}

#[derive(Debug, Deserialize)]
struct WriteFilesPayload {
    files: Vec<WriteFilePayload>,
}

#[derive(Debug, Deserialize)]
struct DeletePathsPayload {
    paths: Vec<String>,
}

/// Builds the `/sync/*` axum sub-router for an attached chat run microVM.
pub fn worktree_sync_router(
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
    backend: Arc<dyn RunPtyBackend>,
    run_id: String,
    repo_dir: String,
) -> Router {
    let state = SyncRouterState {
        origins: Arc::new(origins),
        auth,
        backend,
        run_id,
        repo_dir,
    };
    Router::new()
        .route("/sync/manifest", get(handle_manifest))
        .route("/sync/file", get(handle_read_file))
        .route("/sync/write", post(handle_write_files))
        .route("/sync/delete", post(handle_delete_paths))
        .layer(DefaultBodyLimit::max(MAX_SYNC_BODY_BYTES))
        .with_state(state)
}

async fn authorize_sync(headers: &HeaderMap, state: &SyncRouterState) -> Result<(), Response> {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && !state.origins.iter().any(|allowed| allowed == origin)
    {
        return Err((StatusCode::FORBIDDEN, "Forbidden").into_response());
    }
    let token = extract_bearer_token(headers).or_else(|| extract_session_cookie(headers));
    let Some(token) = token else {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized").into_response());
    };
    let Some(auth) = &state.auth else {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized").into_response());
    };
    if !auth.valid_session(token).await {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized").into_response());
    }
    Ok(())
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let token = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))?
        .trim();
    if token.is_empty() { None } else { Some(token) }
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == SESSION_COOKIE
                && !v.trim().is_empty()
            {
                return Some(v.trim());
            }
        }
    }
    None
}

async fn handle_manifest(State(state): State<SyncRouterState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize_sync(&headers, &state).await {
        return resp;
    }
    let cancel = CancellationToken::new();
    match state
        .backend
        .walk_run_worktree(&cancel, &state.run_id, &state.repo_dir)
        .await
    {
        Ok(entries) => {
            let filtered = entries
                .into_iter()
                .filter_map(|mut e| {
                    let norm = normalize_rel_path(&e.rel).ok()?;
                    e.rel = norm;
                    Some(e)
                })
                .collect();
            axum::Json(ManifestResponse {
                work_dir: state.repo_dir,
                entries: filtered,
            })
            .into_response()
        }
        Err(err) => (StatusCode::BAD_GATEWAY, format!("walk worktree: {err}")).into_response(),
    }
}

async fn handle_read_file(
    State(state): State<SyncRouterState>,
    headers: HeaderMap,
    Query(query): Query<FileQuery>,
) -> Response {
    if let Err(resp) = authorize_sync(&headers, &state).await {
        return resp;
    }
    let rel = match normalize_rel_path(&query.path) {
        Ok(p) => p,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };
    let cancel = CancellationToken::new();
    match state
        .backend
        .read_run_file(
            &cancel,
            &state.run_id,
            &state.repo_dir,
            &rel,
            MAX_SYNC_FILE_BYTES,
        )
        .await
    {
        Ok(bytes) => {
            let mut resp_headers = HeaderMap::new();
            resp_headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            (StatusCode::OK, resp_headers, Bytes::from(bytes)).into_response()
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            (StatusCode::NOT_FOUND, format!("not found: {rel}")).into_response()
        }
        Err(err) => (StatusCode::BAD_GATEWAY, format!("read file: {err}")).into_response(),
    }
}

async fn handle_write_files(
    State(state): State<SyncRouterState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = authorize_sync(&headers, &state).await {
        return resp;
    }
    let payload: WriteFilesPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => return (StatusCode::BAD_REQUEST, format!("invalid json: {err}")).into_response(),
    };
    let mut guest_files = Vec::with_capacity(payload.files.len());
    let mut total_bytes: usize = 0;
    for item in payload.files {
        let rel = match normalize_rel_path(&item.rel) {
            Ok(p) => p,
            Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
        };
        let data = match BASE64.decode(item.data_b64.as_bytes()) {
            Ok(d) => d,
            Err(err) => {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("invalid base64 for {rel}: {err}"),
                )
                    .into_response();
            }
        };
        total_bytes = total_bytes.saturating_add(data.len());
        if total_bytes > usize::try_from(MAX_SYNC_FILE_BYTES).unwrap_or(16 << 20) {
            return (StatusCode::PAYLOAD_TOO_LARGE, "batch exceeds 16 MiB limit").into_response();
        }
        guest_files.push(FileWrite {
            path: rel,
            data,
            mode: if item.mode == 0 {
                0o644
            } else {
                item.mode & 0o777
            },
            uid: 1000,
            gid: 1000,
        });
    }
    let cancel = CancellationToken::new();
    match state
        .backend
        .write_run_files(&cancel, &state.run_id, &state.repo_dir, guest_files)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => (StatusCode::BAD_GATEWAY, format!("write files: {err}")).into_response(),
    }
}

async fn handle_delete_paths(
    State(state): State<SyncRouterState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = authorize_sync(&headers, &state).await {
        return resp;
    }
    let payload: DeletePathsPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => return (StatusCode::BAD_REQUEST, format!("invalid json: {err}")).into_response(),
    };
    let mut norm_paths = Vec::with_capacity(payload.paths.len());
    for raw in payload.paths {
        match normalize_rel_path(&raw) {
            Ok(p) => norm_paths.push(p),
            Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
        }
    }
    let cancel = CancellationToken::new();
    match state
        .backend
        .unlink_run_paths(&cancel, &state.run_id, &state.repo_dir, norm_paths)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => (StatusCode::BAD_GATEWAY, format!("unlink paths: {err}")).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::sync::Mutex;

    use axum::body::Body;
    use axum::http::Request;
    use futures_util::future::BoxFuture;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;
    use crate::engine::sandbox_shared::{DevPty, ScriptOutcome};

    struct StaticAuth(&'static str);
    impl TerminalAuth for StaticAuth {
        fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, bool> {
            let ok = token == self.0;
            Box::pin(async move { ok })
        }
    }

    struct MemWorktreeBackend {
        files: Mutex<BTreeMap<String, (Vec<u8>, u32, i64)>>,
    }

    impl MemWorktreeBackend {
        fn new() -> Self {
            let mut m = BTreeMap::new();
            m.insert(
                "src/main.rs".into(),
                (b"fn main() {}".to_vec(), 0o644, 1_700_000_000),
            );
            m.insert(".git/HEAD".into(), (b"ref: refs/heads/main\n".to_vec(), 0o644, 1));
            Self {
                files: Mutex::new(m),
            }
        }
    }

    impl RunPtyBackend for MemWorktreeBackend {
        fn open_run_pty<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _cols: i32,
            _rows: i32,
        ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
            Box::pin(async { Err(io::Error::other("unused")) })
        }

        fn exec_run_git<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _script: &'a str,
        ) -> BoxFuture<'a, ScriptOutcome> {
            Box::pin(async {
                ScriptOutcome {
                    output: String::new(),
                    code: 0,
                    error: None,
                }
            })
        }

        fn walk_run_worktree<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
        ) -> BoxFuture<'a, io::Result<Vec<DirEntry>>> {
            let entries = self
                .files
                .lock()
                .unwrap()
                .iter()
                .map(|(rel, (data, mode, mtime))| DirEntry {
                    rel: rel.clone(),
                    is_dir: false,
                    size: data.len() as i64,
                    mode: *mode,
                    mod_time_unix_ns: *mtime,
                })
                .collect();
            Box::pin(async move { Ok(entries) })
        }

        fn read_run_file<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_path: &'a str,
            _max_bytes: i64,
        ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
            let found = self
                .files
                .lock()
                .unwrap()
                .get(rel_path)
                .map(|(d, _, _)| d.clone());
            Box::pin(async move {
                found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not found"))
            })
        }

        fn write_run_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            files: Vec<FileWrite>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut map = self.files.lock().unwrap();
            for f in files {
                map.insert(f.path, (f.data, f.mode, 1_700_000_123));
            }
            Box::pin(async { Ok(()) })
        }

        fn unlink_run_paths<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_paths: Vec<String>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut map = self.files.lock().unwrap();
            for p in rel_paths {
                map.remove(&p);
            }
            Box::pin(async { Ok(()) })
        }
    }

    fn test_router() -> Router {
        worktree_sync_router(
            vec!["https://vesper.local".into()],
            Some(Arc::new(StaticAuth("secret-tok"))),
            Arc::new(MemWorktreeBackend::new()),
            "run-1".into(),
            ".".into(),
        )
    }

    #[tokio::test]
    async fn auth_and_origin_enforcement() {
        let app = test_router();

        // Missing auth -> 401.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Wrong Origin -> 403 even with valid Bearer.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Valid Bearer without Origin (CLI) -> 200 and filters `.git/HEAD`.
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let entries = json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["rel"], "src/main.rs");
    }

    #[tokio::test]
    async fn read_write_delete_and_path_traversal_rejection() {
        let app = test_router();

        // Path traversal rejected with 400.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=..%2Fetc%2Fpasswd")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Write a new file via cookie auth.
        let write_body = serde_json::json!({
            "files": [{
                "rel": "scenes/level1.tscn",
                "data_b64": BASE64.encode(b"[gd_scene]\n"),
                "mode": 420
            }]
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sync/write")
                    .header(header::COOKIE, format!("{SESSION_COOKIE}=secret-tok"))
                    .body(Body::from(write_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);

        // Read it back.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=scenes%2Flevel1.tscn")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"[gd_scene]\n");

        // Delete it and confirm 404 on subsequent read.
        let del_body = serde_json::json!({ "paths": ["scenes/level1.tscn"] });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sync/delete")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::from(del_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);

        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=scenes%2Flevel1.tscn")
                    .header(header::AUTHORIZATION, "Bearer secret-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
