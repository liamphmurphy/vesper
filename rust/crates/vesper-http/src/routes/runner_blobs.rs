//! Internal Plane 1 <-> Plane 2 streaming content-addressed blob HTTP transport
//! (`/api/v1/runner-nodes/blobs/*`).
//!
//! Authenticates runner-node and active run bearer tokens directly without
//! browser session cookies or `BLOB_DIR` shared filesystem access.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, head};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _, ReadBuf};
use vesper_core::blob::{BlobError, CasInfo, Store};
use vesper_proto::error::ErrorCode;
use vesper_runner::agents::tokens::{TokenError, resolve_token};

use crate::AppState;
use crate::error::{ApiError, json_response};

const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_PUT_BLOB_BYTES: u64 = 512 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/runner-nodes/blobs/{target}",
            head(handle_head_cas)
                .get(handle_get_cas)
                .put(handle_put_blob)
                .delete(handle_delete_blob),
        )
        .route(
            "/api/v1/runner-nodes/blobs/{target}/resolve",
            get(handle_resolve_blob),
        )
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct KeyQuery {
    key: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct PutBlobQuery {
    key: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct CasBlobDto {
    sha256: String,
    content_type: String,
    size: u64,
}

impl From<CasInfo> for CasBlobDto {
    fn from(info: CasInfo) -> Self {
        Self {
            sha256: info.sha256,
            content_type: info.content_type,
            size: info.size,
        }
    }
}

fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let prefix = raw.get(..7)?;
    if !prefix.eq_ignore_ascii_case("Bearer ") {
        return None;
    }
    let token = raw.get(7..)?.trim();
    (!token.is_empty()).then_some(token)
}

async fn authorize_runner_blob_request(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let Some(token) = extract_bearer_token(headers) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "missing or invalid bearer token",
        ));
    };

    if token.starts_with(vesper_db::runner_nodes::RUNNER_TOKEN_PREFIX) {
        let node = vesper_db::runner_nodes::authenticate_node_token(&state.pool, token)
            .await
            .map_err(|e| ApiError::internal("authenticate runner node token", e))?;
        if node.is_none() {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                "invalid or revoked runner node token",
            ));
        }
        return Ok(());
    }

    let caller = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire db conn", e))?;
        resolve_token(&mut conn, token)
            .await
            .map_err(|err| match err {
                TokenError::BadToken => ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthenticated,
                    "invalid or revoked bearer token",
                ),
                TokenError::Db(db_err) => ApiError::internal("resolve runner token", db_err),
            })?
    };

    if let Some(run_id) = caller.run_id {
        let run =
            vesper_runner::store::runs::get_run(&state.pool, run_id, caller.agent.workspace_id)
                .await
                .map_err(|e| ApiError::internal("lookup token run", e))?;
        match run {
            Some(r) if !matches!(r.state.as_str(), "completed" | "failed" | "cancelled") => {}
            _ => {
                return Err(ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    ErrorCode::Unauthenticated,
                    "run token is no longer active",
                ));
            }
        }
    }

    Ok(())
}

fn map_blob_error(what: &str, err: BlobError) -> ApiError {
    match err {
        BlobError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "blob not found")
        }
        BlobError::InvalidBucket(_) | BlobError::Invalid(_) => {
            ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, err.to_string())
        }
        other => ApiError::internal(what, other),
    }
}

fn cas_headers(content_type: &str, content_length: u64, sha256: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let ct_val = if content_type.trim().is_empty() {
        HeaderValue::from_static("application/octet-stream")
    } else {
        HeaderValue::from_str(content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
    };
    headers.insert(header::CONTENT_TYPE, ct_val);
    if let Ok(len_val) = HeaderValue::from_str(&content_length.to_string()) {
        headers.insert(header::CONTENT_LENGTH, len_val);
    }
    if let Ok(etag_val) = HeaderValue::from_str(&format!("\"{sha256}\"")) {
        headers.insert(header::ETAG, etag_val);
    }
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers
}

fn range_not_satisfiable(total_size: u64) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(cr) = HeaderValue::from_str(&format!("bytes */{total_size}")) {
        headers.insert(header::CONTENT_RANGE, cr);
    }
    (StatusCode::RANGE_NOT_SATISFIABLE, headers, Body::empty()).into_response()
}

/// Strictly parses `bytes=<start>-[<end>]`.
fn parse_byte_range(raw: &HeaderValue) -> Option<(u64, Option<u64>)> {
    let s = raw.to_str().ok()?.trim();
    let spec = s.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    if start_str.is_empty() || !start_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let start = start_str.parse::<u64>().ok()?;
    let opt_end = if end_str.is_empty() {
        None
    } else {
        if !end_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(end_str.parse::<u64>().ok()?)
    };
    Some((start, opt_end))
}

fn reader_body<R>(reader: R) -> Body
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let stream = futures_util::stream::unfold(reader, |mut r| async move {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Bytes, io::Error>(Bytes::from(buf)), r))
            }
            Err(e) => Some((Err(e), r)),
        }
    });
    Body::from_stream(stream)
}

struct BodyStreamReader {
    stream: Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>,
    chunk: Bytes,
}

impl BodyStreamReader {
    fn new(body: Body) -> Self {
        Self {
            stream: Box::pin(body.into_data_stream()),
            chunk: Bytes::new(),
        }
    }
}

impl AsyncRead for BodyStreamReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        while self.chunk.is_empty() {
            match self.stream.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Ok(bytes))) => {
                    self.chunk = bytes;
                }
                Poll::Ready(Some(Err(err))) => {
                    return Poll::Ready(Err(io::Error::other(err)));
                }
            }
        }
        let to_copy = self.chunk.len().min(buf.remaining());
        buf.put_slice(&self.chunk[..to_copy]);
        let _ = self.chunk.split_to(to_copy);
        Poll::Ready(Ok(()))
    }
}

async fn handle_head_cas(
    State(state): State<AppState>,
    Path(target): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_runner_blob_request(&state, &headers).await?;
    let sha =
        Store::normalize_sha256_hex(&target).map_err(|e| map_blob_error("normalize sha256", e))?;
    let info = state
        .blobs
        .head_cas(&sha)
        .await
        .map_err(|e| map_blob_error("head cas", e))?;
    let resp_headers = cas_headers(&info.content_type, info.size, &info.sha256);
    Ok((StatusCode::OK, resp_headers, Body::empty()).into_response())
}

async fn handle_get_cas(
    State(state): State<AppState>,
    Path(target): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_runner_blob_request(&state, &headers).await?;
    let sha =
        Store::normalize_sha256_hex(&target).map_err(|e| map_blob_error("normalize sha256", e))?;

    if let Some(raw_range) = headers.get(header::RANGE) {
        let info = state
            .blobs
            .head_cas(&sha)
            .await
            .map_err(|e| map_blob_error("head cas", e))?;
        let Some((start, opt_end)) = parse_byte_range(raw_range) else {
            return Ok(range_not_satisfiable(info.size));
        };
        if info.size == 0 || start >= info.size || opt_end.is_some_and(|e| e < start) {
            return Ok(range_not_satisfiable(info.size));
        }
        let end = opt_end.unwrap_or(info.size - 1).min(info.size - 1);
        let obj = state
            .blobs
            .get_cas_range(&sha, start, end)
            .await
            .map_err(|e| map_blob_error("get cas range", e))?;
        let mut resp_headers = cas_headers(&obj.content_type, obj.content_length, &sha);
        if let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{}", info.size)) {
            resp_headers.insert(header::CONTENT_RANGE, cr);
        }
        return Ok((
            StatusCode::PARTIAL_CONTENT,
            resp_headers,
            reader_body(obj.body),
        )
            .into_response());
    }

    let obj = state
        .blobs
        .get_cas(&sha)
        .await
        .map_err(|e| map_blob_error("get cas", e))?;
    let resp_headers = cas_headers(&obj.content_type, obj.content_length, &sha);
    Ok((StatusCode::OK, resp_headers, reader_body(obj.body)).into_response())
}

async fn handle_resolve_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<KeyQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    let info = state
        .blobs
        .ensure_cas_for_object(&target, &q.key)
        .await
        .map_err(|e| map_blob_error("resolve cas blob", e))?;
    Ok(json_response(StatusCode::OK, &CasBlobDto::from(info)))
}

async fn handle_put_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<PutBlobQuery>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    let sha = Store::normalize_sha256_hex(&q.sha256)
        .map_err(|e| map_blob_error("normalize sha256", e))?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream")
        .to_owned();

    let reader = BodyStreamReader::new(body);
    let info = state
        .blobs
        .put_verified(
            &target,
            &q.key,
            &sha,
            reader,
            MAX_PUT_BLOB_BYTES,
            &content_type,
        )
        .await
        .map_err(|e| map_blob_error("put verified blob", e))?;
    Ok(json_response(StatusCode::CREATED, &CasBlobDto::from(info)))
}

async fn handle_delete_blob(
    State(state): State<AppState>,
    Path(target): Path<String>,
    Query(q): Query<KeyQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authorize_runner_blob_request(&state, &headers).await?;
    if q.key.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "key query parameter is required",
        ));
    }
    state
        .blobs
        .delete(&target, &q.key)
        .await
        .map_err(|e| map_blob_error("delete blob", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::to_bytes;
    use axum::http::{Method, Request};
    use serde_json::json;
    use sha2::{Digest as _, Sha256};
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::testdb::{self, TestDb};
    use vesper_realtime::hub::Hub;
    use vesper_runner::agents::store::{CreateAgentParams, create_agent};
    use vesper_runner::agents::tokens::{
        TOKEN_KIND_POLICY, TOKEN_KIND_RUN, TOKEN_KIND_UNMANAGED, issue_token,
    };
    use vesper_runner::store::runs::{CreateRunParams, create_run, set_run_state};

    use super::*;

    struct TestEnv {
        db: TestDb,
        state: AppState,
        app: Router,
        workspace_id: uuid::Uuid,
        user_id: uuid::Uuid,
        agent_id: uuid::Uuid,
        bearer: String,
        _blob_dir: tempfile::TempDir,
    }

    async fn setup() -> Option<TestEnv> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => {
                eprintln!("skipping: {e}");
                return None;
            }
            Err(e) => panic!("{e}"),
        };
        let opts = vesper_db::seed::Options {
            user_name: "Liam".into(),
            ..Default::default()
        };
        vesper_db::seed::run(&db.pool, &opts, vesper_core::auth::hash_password)
            .await
            .expect("seed");
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("query local user")
            .expect("seeded local user");
        let agent = create_agent(
            &db.pool,
            &CreateAgentParams {
                workspace_id: user.workspace_id,
                name: "RunnerBlobTester".into(),
                handle: "runner-blob-tester".into(),
                color_index: 1,
                role: "Runner".into(),
                specialty: "CAS".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .expect("create agent");

        let mut conn = db.pool.acquire().await.expect("acquire conn");
        let (bearer, _) = issue_token(
            &mut conn,
            agent.id,
            TOKEN_KIND_UNMANAGED,
            "runner-node",
            None,
            Some(user.id),
            None,
        )
        .await
        .expect("issue token");
        drop(conn);

        let blob_dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(
            blob_dir.path(),
            vec!["artifacts".into(), "run-logs".into()],
        ));
        blobs.ensure_buckets().await.expect("ensure buckets");

        let state = AppState::new(db.pool.clone(), Hub::new(), blobs, "test-version");
        let app = crate::router(state.clone());
        Some(TestEnv {
            db,
            state,
            app,
            workspace_id: user.workspace_id,
            user_id: user.id,
            agent_id: agent.id,
            bearer,
            _blob_dir: blob_dir,
        })
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    #[tokio::test]
    async fn auth_rejects_unauthenticated_invalid_and_completed_run_tokens() {
        let Some(env) = setup().await else {
            return;
        };
        let dummy_sha = "a".repeat(64);
        let uri = format!("/api/v1/runner-nodes/blobs/{dummy_sha}");

        // 1. Missing Authorization header -> 401.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. Invalid bearer token -> 401.
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, "Bearer vsp_not_a_valid_token")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 3. Policy-only token -> 401.
        let run = create_run(
            &env.db.pool,
            &CreateRunParams {
                workspace_id: env.workspace_id,
                agent_id: env.agent_id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "sonnet".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .expect("create run")
        .expect("run row");

        let mut conn = env.db.pool.acquire().await.expect("acquire");
        let (policy_tok, _) = issue_token(
            &mut conn,
            env.agent_id,
            TOKEN_KIND_POLICY,
            "policy-only",
            Some(run.id),
            Some(env.user_id),
            None,
        )
        .await
        .expect("issue policy token");
        let (run_tok, _) = issue_token(
            &mut conn,
            env.agent_id,
            TOKEN_KIND_RUN,
            "active-run",
            Some(run.id),
            Some(env.user_id),
            None,
        )
        .await
        .expect("issue run token");
        drop(conn);

        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {policy_tok}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 4. Active run token is accepted (returns 404 for missing CAS digest).
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("bEaReR  {run_tok} "))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // 5. Once run completes, run token is rejected with 401.
        set_run_state(&env.db.pool, run.id, "completed", None, Some("done"))
            .await
            .expect("complete run");
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {run_tok}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn streaming_put_head_get_range_resolve_and_delete_round_trip() {
        let Some(env) = setup().await else {
            return;
        };
        let auth = format!("Bearer {}", env.bearer);

        let chunks: Vec<Bytes> = vec![
            Bytes::from_static(b"0123456789"),
            Bytes::from_static(b"abcdefghij"),
            Bytes::from_static(b"KLMNOPQRST"),
        ];
        let full_payload = b"0123456789abcdefghijKLMNOPQRST";
        let sha = sha256_hex(full_payload);

        let stream = futures_util::stream::iter(chunks.into_iter().map(Ok::<Bytes, io::Error>));
        let put_uri =
            format!("/api/v1/runner-nodes/blobs/artifacts?key=chat%2Fturn-1.txt&sha256={sha}");
        let put_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .body(Body::from_stream(stream))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(put_resp.status(), StatusCode::CREATED);
        let put_dto: CasBlobDto = serde_json::from_slice(
            &to_bytes(put_resp.into_body(), 16 * 1024)
                .await
                .expect("put body"),
        )
        .expect("put json");
        assert_eq!(
            put_dto,
            CasBlobDto {
                sha256: sha.clone(),
                content_type: "text/plain; charset=utf-8".into(),
                size: 30,
            }
        );

        // HEAD by SHA-256.
        let cas_uri = format!("/api/v1/runner-nodes/blobs/{sha}");
        let head_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::HEAD)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("head req"),
            )
            .await
            .expect("head resp");
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert_eq!(
            head_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("30")
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::ETAG)
                .and_then(|v| v.to_str().ok()),
            Some(format!("\"{sha}\"").as_str())
        );
        assert_eq!(
            head_resp
                .headers()
                .get(header::ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok()),
            Some("bytes")
        );
        assert!(
            to_bytes(head_resp.into_body(), 1024)
                .await
                .expect("head body")
                .is_empty()
        );

        // Full GET by SHA-256.
        let get_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("get req"),
            )
            .await
            .expect("get resp");
        assert_eq!(get_resp.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(get_resp.into_body(), 16 * 1024)
                .await
                .expect("get body")
                .as_ref(),
            full_payload
        );

        // Partial GET Range (206).
        let range_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=10-19")
                    .body(Body::empty())
                    .expect("range req"),
            )
            .await
            .expect("range resp");
        assert_eq!(range_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            range_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 10-19/30")
        );
        assert_eq!(
            range_resp
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("10")
        );
        assert_eq!(
            to_bytes(range_resp.into_body(), 16 * 1024)
                .await
                .expect("range body")
                .as_ref(),
            b"abcdefghij"
        );

        // Open-ended Range (bytes=25-).
        let tail_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=25-")
                    .body(Body::empty())
                    .expect("tail range req"),
            )
            .await
            .expect("tail range resp");
        assert_eq!(tail_resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            tail_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 25-29/30")
        );
        assert_eq!(
            to_bytes(tail_resp.into_body(), 16 * 1024)
                .await
                .expect("tail body")
                .as_ref(),
            b"PQRST"
        );

        // Out-of-bounds Range -> 416.
        let bad_range_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&cas_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::RANGE, "bytes=30-40")
                    .body(Body::empty())
                    .expect("416 req"),
            )
            .await
            .expect("416 resp");
        assert_eq!(bad_range_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            bad_range_resp
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes */30")
        );

        // Resolve bucket+key -> CasBlobDto.
        let resolve_uri = "/api/v1/runner-nodes/blobs/artifacts/resolve?key=chat%2Fturn-1.txt";
        let resolve_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(resolve_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("resolve req"),
            )
            .await
            .expect("resolve resp");
        assert_eq!(resolve_resp.status(), StatusCode::OK);
        let resolved: CasBlobDto = serde_json::from_slice(
            &to_bytes(resolve_resp.into_body(), 16 * 1024)
                .await
                .expect("resolve body"),
        )
        .expect("resolve json");
        assert_eq!(resolved, put_dto);

        // DELETE bucket+key -> 204 No Content, subsequent resolve -> 404.
        let del_uri = "/api/v1/runner-nodes/blobs/artifacts?key=chat%2Fturn-1.txt";
        let del_resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(del_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("del req"),
            )
            .await
            .expect("del resp");
        assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);

        let after_del = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(resolve_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("resolve after del"),
            )
            .await
            .expect("resolve after del resp");
        assert_eq!(after_del.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn corrupted_put_stream_rejected_with_400_and_nothing_persisted() {
        let Some(env) = setup().await else {
            return;
        };
        let auth = format!("Bearer {}", env.bearer);

        let expected_sha = sha256_hex(b"expected-clean-stream");
        let corrupted_bytes = b"corrupted-wire-stream";
        let corrupted_sha = sha256_hex(corrupted_bytes);

        let stream = futures_util::stream::iter(vec![
            Ok::<Bytes, io::Error>(Bytes::from_static(b"corrupted-")),
            Ok::<Bytes, io::Error>(Bytes::from_static(b"wire-stream")),
        ]);
        let put_uri = format!(
            "/api/v1/runner-nodes/blobs/artifacts?key=chat%2Fcorrupt.bin&sha256={expected_sha}"
        );
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::from_stream(stream))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        assert!(matches!(
            env.state.blobs.get("artifacts", "chat/corrupt.bin").await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            env.state.blobs.head_cas(&expected_sha).await,
            Err(BlobError::NotFound)
        ));
        assert!(matches!(
            env.state.blobs.head_cas(&corrupted_sha).await,
            Err(BlobError::NotFound)
        ));
    }

    #[tokio::test]
    async fn enrolled_vrn_node_token_streams_cas_blobs_until_revoked() {
        let Some(env) = setup().await else {
            return;
        };
        let minted = vesper_db::runner_nodes::mint_enrollment_token(
            &env.db.pool,
            &vesper_db::runner_nodes::MintEnrollmentTokenParams {
                workspace_id: env.workspace_id,
                created_by_user_id: Some(env.user_id),
                label: "CAS compute node".into(),
                ttl: None,
            },
        )
        .await
        .expect("mint enrollment token");
        let enrolled = vesper_db::runner_nodes::redeem_enrollment_token(
            &env.db.pool,
            &minted.plaintext_token,
            &vesper_db::runner_nodes::RedeemEnrollmentParams {
                node_id: "node-cas-1".into(),
                name: "CAS Node 1".into(),
                hostname: "cas-node-1.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["firecracker".into()],
                capabilities: vec!["docker".into()],
                slot_limit: 4,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: json!({}),
                version: "0.1.0".into(),
            },
        )
        .await
        .expect("redeem enrollment token");
        let auth = format!("Bearer {}", enrolled.node_token);

        let payload = b"vrn-authenticated-cas-blob";
        let sha = sha256_hex(payload);
        let put_uri =
            format!("/api/v1/runner-nodes/blobs/artifacts?key=node%2Fcas.bin&sha256={sha}");
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(&put_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .body(Body::from(&payload[..]))
                    .expect("put req"),
            )
            .await
            .expect("put resp");
        assert_eq!(resp.status(), StatusCode::CREATED);

        let get_uri = format!("/api/v1/runner-nodes/blobs/{sha}");
        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&get_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("get req"),
            )
            .await
            .expect("get resp");
        assert_eq!(resp.status(), StatusCode::OK);

        vesper_db::runner_nodes::revoke_runner_node(&env.db.pool, env.workspace_id, "node-cas-1")
            .await
            .expect("revoke runner node");

        let resp = env
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(&get_uri)
                    .header(header::AUTHORIZATION, &auth)
                    .body(Body::empty())
                    .expect("revoked get req"),
            )
            .await
            .expect("revoked get resp");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
}
