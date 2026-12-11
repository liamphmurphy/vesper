//! Live bidirectional worktree sync HTTP endpoints (`/sync/*`) served
//! alongside Step Into Run's `/ws` and `/display` routes on an attached chat
//! dev session port.

use std::io;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::sandbox_shared::{RunPtyBackend, WorktreeFileEntry, WorktreeFileWrite};
use super::terminal_shared::{TerminalAuth, extract_session_cookie};

/// Hard per-file size cap for `/sync/file` and `/sync/write` (16 MiB).
pub const MAX_SYNC_FILE_BYTES: usize = 16 << 20;
/// Hard per-request batch count cap for `/sync/write` and `/sync/delete`.
pub const MAX_SYNC_BATCH_ITEMS: usize = 256;
/// Hard aggregate payload cap per `/sync/write` batch (32 MiB).
pub const MAX_SYNC_BATCH_BYTES: usize = 32 << 20;

const RESERVED_TOP_DIRS: &[&str] = &[".git", ".vesper-run", ".lazyagents"];

/// Validates and normalizes a relative worktree path.
///
/// Rejects absolute paths, Windows drive prefixes, backslashes, NUL bytes,
/// `.` / `..` traversal components, empty segments, and reserved metadata
/// directories (`.git`, `.vesper-run`, `.lazyagents`).
pub fn validate_sync_rel_path(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() {
        return Err("path must not be empty");
    }
    if raw.bytes().any(|b| b == 0) {
        return Err("path must not contain NUL bytes");
    }
    if raw.contains('\\') {
        return Err("path must use forward slashes");
    }
    if raw.starts_with('/') {
        return Err("path must be relative");
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("path must not have a Windows drive prefix");
    }
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("path contains invalid or traversal segment");
        }
        parts.push(seg);
    }
    if let Some(first) = parts.first()
        && RESERVED_TOP_DIRS.contains(first)
    {
        return Err("path targets a reserved metadata directory");
    }
    Ok(parts.join("/"))
}

/// Returns true if a relative path falls inside a reserved metadata directory.
pub fn is_reserved_sync_path(rel: &str) -> bool {
    let first = rel.split('/').next().unwrap_or("");
    RESERVED_TOP_DIRS.contains(&first)
}

#[derive(Clone)]
struct SyncState {
    backend: Arc<dyn RunPtyBackend>,
    run_id: String,
    repo_dir: String,
    origins: Arc<Vec<String>>,
    auth: Option<Arc<dyn TerminalAuth>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ManifestResponse {
    pub files: Vec<WorktreeFileEntry>,
}

#[derive(Debug, Deserialize)]
struct FileQuery {
    path: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WriteFileItem {
    pub path: String,
    pub data_base64: String,
    #[serde(default)]
    pub mode: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WriteFilesRequest {
    pub files: Vec<WriteFileItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WriteFilesResponse {
    pub written: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteFilesRequest {
    pub paths: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DeleteFilesResponse {
    pub deleted: usize,
}

/// Builds the `/sync/*` router for an attached chat dev session.
pub fn worktree_sync_router(
    backend: Arc<dyn RunPtyBackend>,
    run_id: String,
    repo_dir: String,
    origins: Vec<String>,
    auth: Option<Arc<dyn TerminalAuth>>,
) -> Router {
    let state = SyncState {
        backend,
        run_id,
        repo_dir,
        origins: Arc::new(origins),
        auth,
    };
    Router::new()
        .route("/sync/manifest", get(handle_manifest))
        .route("/sync/file", get(handle_read_file))
        .route("/sync/write", post(handle_write_files))
        .route("/sync/delete", post(handle_delete_files))
        .with_state(state)
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() { None } else { Some(token) }
}

async fn authorize(state: &SyncState, headers: &HeaderMap) -> Result<(), Response> {
    // Enforce Origin CSRF protection whenever a browser Origin header is sent.
    // Non-browser CLI clients (`vesper sync`) omit Origin and authenticate with
    // `Authorization: Bearer <token>`.
    if let Some(origin_hv) = headers.get(header::ORIGIN) {
        let origin = origin_hv.to_str().unwrap_or("");
        if !state.origins.iter().any(|allowed| allowed == origin) {
            return Err((StatusCode::FORBIDDEN, "Forbidden").into_response());
        }
    }
    let token = extract_bearer_token(headers)
        .or_else(|| extract_session_cookie(headers))
        .ok_or_else(|| (StatusCode::UNAUTHORIZED, "Unauthorized").into_response())?;
    let auth = state
        .auth
        .as_deref()
        .ok_or_else(|| (StatusCode::UNAUTHORIZED, "Unauthorized").into_response())?;
    if !auth.valid_session(token).await {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized").into_response());
    }
    Ok(())
}

fn map_io_error(err: io::Error) -> Response {
    let status = match err.kind() {
        io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
        io::ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
        io::ErrorKind::PermissionDenied => StatusCode::FORBIDDEN,
        io::ErrorKind::Unsupported => StatusCode::NOT_IMPLEMENTED,
        _ => StatusCode::BAD_GATEWAY,
    };
    (status, err.to_string()).into_response()
}

async fn handle_manifest(State(state): State<SyncState>, headers: HeaderMap) -> Response {
    if let Err(resp) = authorize(&state, &headers).await {
        return resp;
    }
    let cancel = CancellationToken::new();
    match state
        .backend
        .walk_run_worktree(&cancel, &state.run_id, &state.repo_dir)
        .await
    {
        Ok(mut files) => {
            files.retain(|e| validate_sync_rel_path(&e.path).is_ok());
            files.sort_by(|a, b| a.path.cmp(&b.path));
            axum::Json(ManifestResponse { files }).into_response()
        }
        Err(err) => map_io_error(err),
    }
}

async fn handle_read_file(
    State(state): State<SyncState>,
    headers: HeaderMap,
    Query(q): Query<FileQuery>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers).await {
        return resp;
    }
    let rel = match validate_sync_rel_path(&q.path) {
        Ok(p) => p,
        Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
    };
    let cancel = CancellationToken::new();
    match state
        .backend
        .read_run_worktree_file(
            &cancel,
            &state.run_id,
            &state.repo_dir,
            &rel,
            MAX_SYNC_FILE_BYTES + 1,
        )
        .await
    {
        Ok(bytes) => {
            if bytes.len() > MAX_SYNC_FILE_BYTES {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("file exceeds {MAX_SYNC_FILE_BYTES} byte sync limit"),
                )
                    .into_response();
            }
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/octet-stream")],
                bytes,
            )
                .into_response()
        }
        Err(err) => map_io_error(err),
    }
}

async fn handle_write_files(
    State(state): State<SyncState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<WriteFilesRequest>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers).await {
        return resp;
    }
    if req.files.len() > MAX_SYNC_BATCH_ITEMS {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("batch exceeds {MAX_SYNC_BATCH_ITEMS} files"),
        )
            .into_response();
    }
    let mut writes = Vec::with_capacity(req.files.len());
    let mut total_bytes = 0usize;
    for item in req.files {
        let rel = match validate_sync_rel_path(&item.path) {
            Ok(p) => p,
            Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
        };
        let data = match BASE64.decode(item.data_base64.as_bytes()) {
            Ok(d) => d,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, "invalid base64 payload").into_response();
            }
        };
        if data.len() > MAX_SYNC_FILE_BYTES {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("file exceeds {MAX_SYNC_FILE_BYTES} byte sync limit"),
            )
                .into_response();
        }
        total_bytes = total_bytes.saturating_add(data.len());
        if total_bytes > MAX_SYNC_BATCH_BYTES {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("batch exceeds {MAX_SYNC_BATCH_BYTES} byte sync limit"),
            )
                .into_response();
        }
        writes.push(WorktreeFileWrite {
            path: rel,
            data,
            mode: item.mode,
        });
    }
    let written = writes.len();
    let cancel = CancellationToken::new();
    match state
        .backend
        .write_run_worktree_files(&cancel, &state.run_id, &state.repo_dir, writes)
        .await
    {
        Ok(()) => axum::Json(WriteFilesResponse { written }).into_response(),
        Err(err) => map_io_error(err),
    }
}

async fn handle_delete_files(
    State(state): State<SyncState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<DeleteFilesRequest>,
) -> Response {
    if let Err(resp) = authorize(&state, &headers).await {
        return resp;
    }
    if req.paths.len() > MAX_SYNC_BATCH_ITEMS {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("batch exceeds {MAX_SYNC_BATCH_ITEMS} paths"),
        )
            .into_response();
    }
    let mut rel_paths = Vec::with_capacity(req.paths.len());
    for p in req.paths {
        match validate_sync_rel_path(&p) {
            Ok(clean) => rel_paths.push(clean),
            Err(msg) => return (StatusCode::BAD_REQUEST, msg).into_response(),
        }
    }
    let deleted = rel_paths.len();
    let cancel = CancellationToken::new();
    match state
        .backend
        .delete_run_worktree_files(&cancel, &state.run_id, &state.repo_dir, rel_paths)
        .await
    {
        Ok(()) => axum::Json(DeleteFilesResponse { deleted }).into_response(),
        Err(err) => map_io_error(err),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    use super::*;
    use crate::engine::sandbox_shared::{DevPty, ScriptOutcome};
    use crate::microvm::driver::BoxFuture;

    #[derive(Default)]
    struct MemBackend {
        files: Mutex<BTreeMap<String, (Vec<u8>, u32)>>,
    }

    impl RunPtyBackend for MemBackend {
        fn open_run_pty<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _cols: i32,
            _rows: i32,
        ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
            Box::pin(async { Err(io::Error::new(io::ErrorKind::Unsupported, "mock")) })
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
        ) -> BoxFuture<'a, io::Result<Vec<WorktreeFileEntry>>> {
            let entries = self
                .files
                .lock()
                .unwrap()
                .iter()
                .map(|(p, (data, mode))| WorktreeFileEntry {
                    path: p.clone(),
                    size: data.len() as u64,
                    mode: *mode,
                    mod_time_unix_ns: 1_700_000_000_000_000_000,
                })
                .collect();
            Box::pin(async move { Ok(entries) })
        }

        fn read_run_worktree_file<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_path: &'a str,
            limit: usize,
        ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
            let res = self
                .files
                .lock()
                .unwrap()
                .get(rel_path)
                .map(|(d, _)| d.iter().copied().take(limit).collect())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not found"));
            Box::pin(async move { res })
        }

        fn write_run_worktree_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            files: Vec<WorktreeFileWrite>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut guard = self.files.lock().unwrap();
            for f in files {
                guard.insert(f.path, (f.data, f.mode));
            }
            Box::pin(async { Ok(()) })
        }

        fn delete_run_worktree_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_paths: Vec<String>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut guard = self.files.lock().unwrap();
            for p in rel_paths {
                guard.remove(&p);
            }
            Box::pin(async { Ok(()) })
        }
    }

    struct StaticAuth(&'static str);

    impl TerminalAuth for StaticAuth {
        fn valid_session<'a>(
            &'a self,
            token: &'a str,
        ) -> futures_util::future::BoxFuture<'a, bool> {
            let ok = token == self.0;
            Box::pin(async move { ok })
        }
    }

    #[test]
    fn validates_paths_strictly() {
        assert_eq!(
            validate_sync_rel_path("src/main.rs").unwrap(),
            "src/main.rs"
        );
        assert!(validate_sync_rel_path("").is_err());
        assert!(validate_sync_rel_path("/etc/passwd").is_err());
        assert!(validate_sync_rel_path("../secret").is_err());
        assert!(validate_sync_rel_path("a/../b").is_err());
        assert!(validate_sync_rel_path("a\\b").is_err());
        assert!(validate_sync_rel_path("C:foo").is_err());
        assert!(validate_sync_rel_path("foo\0bar").is_err());
        assert!(validate_sync_rel_path(".git/config").is_err());
        assert!(validate_sync_rel_path(".vesper-run/token").is_err());
        assert!(validate_sync_rel_path(".lazyagents/state").is_err());
    }

    #[tokio::test]
    async fn enforces_auth_and_origin() {
        let app = worktree_sync_router(
            Arc::new(MemBackend::default()),
            "run-1".into(),
            ".".into(),
            vec!["http://localhost:8080".into()],
            Some(Arc::new(StaticAuth("good-tok"))),
        );

        // Missing auth -> 401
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

        // Bad Origin -> 403 even with valid token
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::AUTHORIZATION, "Bearer good-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Session cookie + allowed Origin -> 200
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .header(header::ORIGIN, "http://localhost:8080")
                    .header(header::COOKIE, "vesper_session=good-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn round_trips_write_manifest_read_delete() {
        let backend = Arc::new(MemBackend::default());
        let app = worktree_sync_router(
            backend,
            "run-1".into(),
            ".".into(),
            vec!["http://localhost:8080".into()],
            Some(Arc::new(StaticAuth("tok"))),
        );

        // Write
        let payload = serde_json::to_vec(&WriteFilesRequest {
            files: vec![WriteFileItem {
                path: "src/hello.txt".into(),
                data_base64: BASE64.encode(b"hello sync"),
                mode: 0o644,
            }],
        })
        .unwrap();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sync/write")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Manifest
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/manifest")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let manifest: ManifestResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].path, "src/hello.txt");

        // Read
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=src/hello.txt")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"hello sync");

        // Traversal rejected
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=../etc/passwd")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Delete
        let del = serde_json::to_vec(&DeleteFilesRequest {
            paths: vec!["src/hello.txt".into()],
        })
        .unwrap();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/sync/delete")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(del))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Read after delete -> 404
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/sync/file?path=src/hello.txt")
                    .header(header::AUTHORIZATION, "Bearer tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
