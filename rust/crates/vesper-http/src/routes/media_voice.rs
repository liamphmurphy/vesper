//! Chat Audio/Music, Chat Videos, Message Speech, Library Posters, Persona
//! Voices, and Image Engine routes.
//!
//! Ported from `server/internal/httpapi/{chat_audio,chat_videos,persona_voice,image_engine}.go`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use futures_util::stream;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use uuid::Uuid;
use vesper_comms::media::providers::gemini;
use vesper_comms::media::{
    Descriptor, MusicLength, MusicRunner, ProviderError, Registry as MediaRegistry, ResolveError,
    Service as MediaService, SpeechChunk, SpeechGenerator, SpeechRequest, StartChatMusicInput,
    register_local_mlx_placeholder,
};
use vesper_comms::speech::{
    DEFAULT_PCM_RATE, MAX_WORDS as SPEECH_MAX_WORDS, cache_hash, speakable, split_lead, wav_data,
};
use vesper_core::blob::BlobError;
use vesper_core::secrets::SecretBox;
use vesper_db::identity::User;
use vesper_db::models::{ChatAudioJob, ChatVideoFrame, ChatVideoJob};
use vesper_db::secrets::Service as SecretsService;
use vesper_proto::error::ErrorCode;
use vesper_runner::personas::store::get_persona;
use vesper_runner::runs::image_engine::{
    ENGINE_GEMINI, GeminiImageInfo, IMAGE_ENGINES, ImageEngineOption, image_engine_label,
    pick_image_engine_with,
};
use vesper_runner::store::chat::{get_chat_message_by_id, get_chat_session};
use vesper_runner::store::models::ChatSession;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chats/{id}/audio"),
    ("GET", "/chats/{id}/audio/{audioId}/content"),
    ("POST", "/chats/{id}/audio/{audioId}/stop"),
    ("POST", "/chats/{id}/music"),
    ("GET", "/chats/{id}/videos"),
    ("GET", "/chats/{id}/videos/{videoId}/content"),
    ("GET", "/chats/{id}/videos/{videoId}/frames/{kind}/{idx}"),
    ("GET", "/chats/{id}/messages/{messageId}/speech"),
    ("GET", "/library/{itemId}/poster"),
    ("GET", "/personas/voices"),
    ("POST", "/personas/{id}/voice-preview"),
    ("GET", "/image-engine"),
    ("PUT", "/image-engine"),
];

const ARTIFACT_BUCKET: &str = "artifacts";
const SPEECH_TIMEOUT: Duration = Duration::from_secs(90);
/// Bounds a cached speech clip read back (~120 words of 24 kHz WAV is ~2-3 MB).
const MAX_SPEECH_BYTES: u64 = 16 << 20;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_TRACKED_MUSIC_RUNNERS: usize = 64;

type Handled = Result<Response, ApiError>;

static ACTIVE_MUSIC_RUNNERS: LazyLock<Mutex<HashMap<Uuid, MusicRunner>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/chats/{id}/audio", get(list_chat_audio))
        .route(
            "/api/v1/chats/{id}/audio/{audioId}/content",
            get(get_chat_audio_content),
        )
        .route(
            "/api/v1/chats/{id}/audio/{audioId}/stop",
            post(stop_chat_audio),
        )
        .route("/api/v1/chats/{id}/music", post(start_chat_music))
        .route("/api/v1/chats/{id}/videos", get(list_chat_videos))
        .route(
            "/api/v1/chats/{id}/videos/{videoId}/content",
            get(get_chat_video_content),
        )
        .route(
            "/api/v1/chats/{id}/videos/{videoId}/frames/{kind}/{idx}",
            get(get_chat_video_frame),
        )
        .route(
            "/api/v1/chats/{id}/messages/{messageId}/speech",
            get(get_chat_message_speech),
        )
        .route(
            "/api/v1/chats/{id}/messages/{messageId}/speech/stream",
            get(stream_chat_message_speech),
        )
        .route(
            "/api/v1/library/{itemId}/poster",
            get(get_library_item_poster),
        )
        .route("/api/v1/personas/voices", get(list_persona_voices))
        .route(
            "/api/v1/personas/{id}/voice-preview",
            post(preview_persona_voice),
        )
        .route(
            "/api/v1/image-engine",
            get(get_image_engine).put(update_image_engine),
        )
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "not found")
}

fn parse_uuid_param(raw: &str, field: &str, msg: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| ApiError::with_field(StatusCode::BAD_REQUEST, ErrorCode::Invalid, msg, field))
}

async fn read_json_body<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })
}

async fn read_optional_json_body<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<Option<T>, ApiError> {
    let bytes = to_bytes(body, limit).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    if !bytes.iter().any(|b| !b.is_ascii_whitespace()) {
        return Ok(None);
    }
    let val = serde_json::from_slice(&bytes).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON body",
        )
    })?;
    Ok(Some(val))
}

fn secret_box_from_env() -> Result<Option<SecretBox>, ApiError> {
    let raw = std::env::var("SECRETS_KEY").unwrap_or_default();
    SecretBox::new(&raw).map_err(|e| ApiError::internal("secrets key", e))
}

fn secrets_service(state: &AppState) -> Result<SecretsService, ApiError> {
    if let Some(sb) = &state.secret_box {
        return Ok(SecretsService::new(
            state.pool.clone(),
            Some(Arc::clone(sb)),
        ));
    }
    let box_opt = secret_box_from_env()?;
    Ok(SecretsService::new(
        state.pool.clone(),
        box_opt.map(Arc::new),
    ))
}

fn default_media_registry() -> Arc<MediaRegistry> {
    let reg = MediaRegistry::new();
    gemini::register(&reg, gemini::Options::default());
    register_local_mlx_placeholder(&reg);
    Arc::new(reg)
}

fn media_service(state: &AppState) -> Result<MediaService, ApiError> {
    let secrets = secrets_service(state)?;
    Ok(MediaService::new(
        state.pool.clone(),
        Some(secrets),
        Some(default_media_registry()),
    ))
}

fn music_runner(state: &AppState) -> Result<MusicRunner, ApiError> {
    let svc = media_service(state)?;
    Ok(MusicRunner::new(
        svc,
        state.pool.clone(),
        Some(Arc::clone(&state.blobs)),
        ARTIFACT_BUCKET,
    ))
}

async fn own_chat(pool: &PgPool, user: &User, id: Uuid) -> Result<ChatSession, ApiError> {
    let chat = get_chat_session(pool, id, user.workspace_id)
        .await
        .map_err(|e| ApiError::internal("get chat session", e))?;
    match chat {
        Some(c) if c.created_by == user.id => Ok(c),
        _ => Err(not_found()),
    }
}

async fn own_chat_audio(
    pool: &PgPool,
    user: &User,
    chat_id: Uuid,
    audio_id: Uuid,
) -> Result<ChatAudioJob, ApiError> {
    let c = own_chat(pool, user, chat_id).await?;
    let job: Option<ChatAudioJob> =
        sqlx::query_as("SELECT * FROM chat_audio_jobs WHERE id = $1 AND workspace_id = $2")
            .bind(audio_id)
            .bind(c.workspace_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| ApiError::internal("get chat audio job", e))?;
    match job {
        Some(j) if j.chat_id == Some(c.id) => Ok(j),
        _ => Err(not_found()),
    }
}

async fn own_chat_video(
    pool: &PgPool,
    user: &User,
    chat_id: Uuid,
    video_id: Uuid,
) -> Result<ChatVideoJob, ApiError> {
    let c = own_chat(pool, user, chat_id).await?;
    let job: Option<ChatVideoJob> =
        sqlx::query_as("SELECT * FROM chat_video_jobs WHERE id = $1 AND workspace_id = $2")
            .bind(video_id)
            .bind(c.workspace_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| ApiError::internal("get chat video job", e))?;
    match job {
        Some(j) if j.chat_id == Some(c.id) => Ok(j),
        _ => Err(not_found()),
    }
}

async fn library_item_peaks(
    pool: &PgPool,
    item_id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> Option<Vec<u8>> {
    sqlx::query_scalar::<_, Option<Vec<u8>>>(
        "SELECT peaks FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(item_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
}

// ---------------------------------------------------------------------------
// Blob streaming & HTTP Range support (Go's contentResponse / serveRanged)
// ---------------------------------------------------------------------------

fn is_inline_safe(content_type: &str) -> bool {
    let base = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "application/pdf"
            | "image/png"
            | "image/jpeg"
            | "image/gif"
            | "image/webp"
            | "text/plain"
            | "text/markdown"
            | "video/mp4"
    )
}

fn format_content_disposition(disp: &str, filename: &str) -> String {
    let mut escaped = String::with_capacity(filename.len());
    for ch in filename.chars() {
        match ch {
            '\r' | '\n' | '\0' => {}
            '\\' | '"' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            c => escaped.push(c),
        }
    }
    format!("{disp}; filename=\"{escaped}\"")
}

fn reader_body<R>(reader: R) -> Body
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let s = stream::unfold(reader, |mut r| async move {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Vec<u8>, std::io::Error>(buf), r))
            }
            Err(e) => Some((Err(e), r)),
        }
    });
    Body::from_stream(s)
}

struct ContentResponseSpec {
    content_type: String,
    length: i64,
    filename: String,
    inline: bool,
    ranged: bool,
    partial: bool,
    start: i64,
    total: i64,
    cache: Option<&'static str>,
}

fn build_content_response<R>(reader: R, spec: &ContentResponseSpec) -> Response
where
    R: AsyncRead + Unpin + Send + 'static,
{
    let safe = is_inline_safe(&spec.content_type);
    let disp = if spec.inline && safe {
        "inline"
    } else {
        "attachment"
    };

    let mut headers = HeaderMap::new();
    if !safe {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox"),
        );
    }
    if let Ok(v) = HeaderValue::from_str(&spec.content_type) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let cd = format_content_disposition(disp, &spec.filename);
    if let Ok(v) = HeaderValue::from_str(&cd) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    if spec.length > 0
        && let Ok(v) = HeaderValue::from_str(&spec.length.to_string())
    {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    if let Some(cache) = spec.cache {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    if spec.ranged {
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }

    let status = if spec.partial {
        let end = spec.start + spec.length - 1;
        let cr = format!("bytes {}-{}/{}", spec.start, end, spec.total);
        if let Ok(v) = HeaderValue::from_str(&cr) {
            headers.insert(header::CONTENT_RANGE, v);
        }
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };

    (status, headers, reader_body(reader)).into_response()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteRange {
    Full,
    Partial { start: i64, end: i64 },
    Unsatisfiable,
}

/// Parses a single `Range: bytes=...` header against a file of `size` bytes.
/// Matches Go's `parseByteRange` in `server/internal/httpapi/chat_videos.go`.
fn parse_byte_range(header_val: &str, size: i64) -> ByteRange {
    let Some(spec) = header_val.trim().strip_prefix("bytes=") else {
        return ByteRange::Full;
    };
    if spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return ByteRange::Full;
    };
    if first.is_empty() {
        let Ok(n) = last.parse::<i64>() else {
            return ByteRange::Unsatisfiable;
        };
        if n <= 0 || size <= 0 {
            return ByteRange::Unsatisfiable;
        }
        let n = n.min(size);
        return ByteRange::Partial {
            start: size - n,
            end: size - 1,
        };
    }
    let Ok(a) = first.parse::<i64>() else {
        return ByteRange::Unsatisfiable;
    };
    if a < 0 || a >= size {
        return ByteRange::Unsatisfiable;
    }
    let mut b = size - 1;
    if !last.is_empty() {
        let Ok(parsed_b) = last.parse::<i64>() else {
            return ByteRange::Unsatisfiable;
        };
        if parsed_b < a {
            return ByteRange::Unsatisfiable;
        }
        b = parsed_b.min(size - 1);
    }
    ByteRange::Partial { start: a, end: b }
}

fn range_not_satisfiable_response(total: i64) -> Response {
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&format!("bytes */{total}")) {
        headers.insert(header::CONTENT_RANGE, v);
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (
        StatusCode::RANGE_NOT_SATISFIABLE,
        headers,
        r#"{"error":"range_not_satisfiable","message":"The requested range is outside the file."}"#,
    )
        .into_response()
}

async fn serve_ranged(
    state: &AppState,
    key: &str,
    content_type: String,
    size: i64,
    filename: String,
    inline: bool,
    range_header: Option<&str>,
) -> Handled {
    match parse_byte_range(range_header.unwrap_or(""), size) {
        ByteRange::Unsatisfiable => Ok(range_not_satisfiable_response(size)),
        ByteRange::Partial { start, end } => {
            let obj = match state
                .blobs
                .get_range(ARTIFACT_BUCKET, key, start as u64, end as u64)
                .await
            {
                Ok(o) => o,
                Err(BlobError::NotFound) => return Err(not_found()),
                Err(e) => return Err(ApiError::internal("get ranged blob", e)),
            };
            let spec = ContentResponseSpec {
                content_type,
                length: end - start + 1,
                filename,
                inline,
                ranged: true,
                partial: true,
                start,
                total: size,
                cache: None,
            };
            Ok(build_content_response(obj.body, &spec))
        }
        ByteRange::Full => {
            let obj = match state.blobs.get(ARTIFACT_BUCKET, key).await {
                Ok(o) => o,
                Err(BlobError::NotFound) => return Err(not_found()),
                Err(e) => return Err(ApiError::internal("get blob", e)),
            };
            let spec = ContentResponseSpec {
                content_type,
                length: size,
                filename,
                inline,
                ranged: true,
                partial: false,
                start: 0,
                total: size,
                cache: None,
            };
            Ok(build_content_response(obj.body, &spec))
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Chat Audio & Music
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChatVideoCheckDto {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    passed: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatAudioOutputDto {
    filename: String,
    content_type: String,
    size_bytes: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatAudioDto {
    id: Uuid,
    title: String,
    duration_ms: i32,
    method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lyrics: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instrumental: Option<bool>,
    stage: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_log: Option<String>,
    script_path: String,
    checks: Vec<ChatVideoCheckDto>,
    percent: i32,
    stage_note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_item_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    peaks: Option<Vec<i32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<ChatAudioOutputDto>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatAudiosDto {
    audio: Vec<ChatAudioDto>,
}

fn parse_checks(raw: &serde_json::Value) -> Vec<ChatVideoCheckDto> {
    serde_json::from_value::<Vec<ChatVideoCheckDto>>(raw.clone()).unwrap_or_default()
}

fn to_chat_audio(j: &ChatAudioJob, peaks: Option<&[u8]>) -> ChatAudioDto {
    let (output, out_peaks) = if j.state == "done" && j.output_blob_key.is_some() {
        let out = ChatAudioOutputDto {
            filename: j.output_filename.clone().unwrap_or_default(),
            content_type: j.output_content_type.clone().unwrap_or_default(),
            size_bytes: j.output_size_bytes.unwrap_or(0),
            duration_ms: j.output_duration_ms,
        };
        let p = peaks
            .filter(|b| !b.is_empty())
            .map(|bytes| bytes.iter().map(|&b| i32::from(b)).collect::<Vec<i32>>());
        (Some(out), p)
    } else {
        (None, None)
    };

    ChatAudioDto {
        id: j.id,
        title: j.title.clone(),
        duration_ms: j.duration_ms,
        method: j.method.clone(),
        source_kind: (!j.source_kind.is_empty()).then(|| j.source_kind.clone()),
        provider_id: (!j.provider_id.is_empty()).then(|| j.provider_id.clone()),
        prompt: (!j.prompt.is_empty()).then(|| j.prompt.clone()),
        lyrics: (!j.lyrics.is_empty()).then(|| j.lyrics.clone()),
        instrumental: (j.source_kind == "music" || j.instrumental).then_some(j.instrumental),
        stage: j.stage.clone(),
        state: j.state.clone(),
        failure_kind: j.failure_kind.clone(),
        error_kind: (!j.error_kind.is_empty()).then(|| j.error_kind.clone()),
        error: j.error.clone(),
        error_log: (!j.error_log.is_empty()).then(|| j.error_log.clone()),
        script_path: j.script_path.clone(),
        checks: parse_checks(&j.checks),
        percent: j.percent,
        stage_note: j.stage_note.clone(),
        run_id: j.run_id,
        message_id: j.message_id,
        library_item_id: j.library_item_id,
        peaks: out_peaks,
        output,
        created_at: j.created_at,
        updated_at: j.updated_at,
        finished_at: j.finished_at,
    }
}

async fn list_chat_audio(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let c = own_chat(&state.pool, user, chat_id).await?;
    let jobs: Vec<ChatAudioJob> =
        sqlx::query_as("SELECT * FROM chat_audio_jobs WHERE chat_id = $1 ORDER BY created_at, id")
            .bind(c.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list chat audio jobs", e))?;

    let mut audio = Vec::with_capacity(jobs.len());
    for j in &jobs {
        let peaks = if let Some(lib_id) = j.library_item_id
            && j.state == "done"
        {
            library_item_peaks(&state.pool, lib_id, c.workspace_id, j.user_id).await
        } else {
            None
        };
        audio.push(to_chat_audio(j, peaks.as_deref()));
    }
    Ok(json_response(StatusCode::OK, &ChatAudiosDto { audio }))
}

#[derive(Deserialize, Default)]
struct ContentQuery {
    #[serde(default)]
    download: Option<bool>,
}

async fn get_chat_audio_content(
    State(state): State<AppState>,
    Path((id, audio_id)): Path<(String, String)>,
    Query(q): Query<ContentQuery>,
    headers: HeaderMap,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let audio_id = parse_uuid_param(&audio_id, "audioId", "invalid audio id")?;
    let j = own_chat_audio(&state.pool, user, chat_id, audio_id).await?;
    let (Some(blob_key), Some(size_bytes)) = (j.output_blob_key, j.output_size_bytes) else {
        return Err(not_found());
    };
    if j.state != "done" {
        return Err(not_found());
    }
    let download = q.download.unwrap_or(false);
    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    serve_ranged(
        &state,
        &blob_key,
        j.output_content_type.unwrap_or_default(),
        size_bytes,
        j.output_filename.unwrap_or_default(),
        !download,
        range_header,
    )
    .await
}

#[derive(Deserialize, Default)]
struct StartChatMusicBody {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    lyrics: Option<String>,
    #[serde(default)]
    instrumental: Option<bool>,
    #[serde(default)]
    length: Option<String>,
    #[serde(default)]
    provider_id: Option<String>,
}

async fn start_chat_music(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let c = own_chat(&state.pool, user, chat_id).await?;
    let req: StartChatMusicBody = read_json_body(body, 64 * 1024).await?;

    let length = match req.length.as_deref() {
        None | Some("") => MusicLength::Clip,
        Some(raw) => MusicLength::parse(raw).ok_or_else(|| {
            ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "length must be clip or full",
                "length",
            )
        })?,
    };

    let runner = music_runner(&state)?;
    let input = StartChatMusicInput {
        workspace_id: c.workspace_id,
        user_id: user.id,
        chat_id: c.id,
        run_id: None,
        turn_id: None,
        persona_id: None,
        title: req.title.unwrap_or_default(),
        prompt: req.prompt,
        lyrics: req.lyrics.unwrap_or_default(),
        instrumental: req.instrumental.unwrap_or(false),
        length,
        provider_id: req.provider_id.unwrap_or_default(),
    };
    let job = runner.start_async(input).await.map_err(ApiError::from)?;
    {
        let mut active = ACTIVE_MUSIC_RUNNERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active.len() >= MAX_TRACKED_MUSIC_RUNNERS
            && let Some(evict) = active.keys().next().copied()
        {
            active.remove(&evict);
        }
        active.insert(job.id, runner);
    }
    Ok(json_response(
        StatusCode::CREATED,
        &to_chat_audio(&job, None),
    ))
}

async fn stop_chat_audio(
    State(state): State<AppState>,
    Path((id, audio_id)): Path<(String, String)>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let audio_id = parse_uuid_param(&audio_id, "audioId", "invalid audio id")?;
    let c = own_chat(&state.pool, user, chat_id).await?;

    let tracked = {
        let mut active = ACTIVE_MUSIC_RUNNERS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        active.remove(&audio_id)
    };
    let runner = match tracked {
        Some(r) => r,
        None => music_runner(&state)?,
    };
    let job = runner
        .stop_job(c.workspace_id, c.id, audio_id)
        .await
        .map_err(ApiError::from)?;
    let peaks = if let Some(lib_id) = job.library_item_id
        && job.state == "done"
    {
        library_item_peaks(&state.pool, lib_id, c.workspace_id, job.user_id).await
    } else {
        None
    };
    Ok(json_response(
        StatusCode::OK,
        &to_chat_audio(&job, peaks.as_deref()),
    ))
}

// ---------------------------------------------------------------------------
// 2. Chat Videos
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct ChatVideoOutputDto {
    filename: String,
    content_type: String,
    size_bytes: i64,
    codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatVideoFrameDto {
    kind: String,
    idx: i32,
    version: i64,
}

#[derive(Debug, Clone, Serialize)]
struct ChatVideoDto {
    id: Uuid,
    title: String,
    width: i32,
    height: i32,
    fps: i32,
    duration_ms: i32,
    stage: String,
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_log: Option<String>,
    script_path: String,
    script_lines: i32,
    script_tail: String,
    checks: Vec<ChatVideoCheckDto>,
    frames_done: i32,
    frames_total: i32,
    stage_note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    render_started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    run_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    library_item_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<ChatVideoOutputDto>,
    frames: Vec<ChatVideoFrameDto>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatVideosDto {
    videos: Vec<ChatVideoDto>,
}

fn to_chat_video(j: &ChatVideoJob, frames: &[ChatVideoFrame]) -> ChatVideoDto {
    let output = if j.state == "done" && j.output_blob_key.is_some() {
        Some(ChatVideoOutputDto {
            filename: j.output_filename.clone().unwrap_or_default(),
            content_type: j.output_content_type.clone().unwrap_or_default(),
            size_bytes: j.output_size_bytes.unwrap_or(0),
            codec: j.output_codec.clone(),
            duration_ms: j.output_duration_ms,
        })
    } else {
        None
    };

    let frames_out = frames
        .iter()
        .map(|f| ChatVideoFrameDto {
            kind: f.kind.clone(),
            idx: f.idx,
            version: f.updated_at.timestamp_millis(),
        })
        .collect();

    ChatVideoDto {
        id: j.id,
        title: j.title.clone(),
        width: j.width,
        height: j.height,
        fps: j.fps,
        duration_ms: j.duration_ms,
        stage: j.stage.clone(),
        state: j.state.clone(),
        failure_kind: j.failure_kind.clone(),
        error: j.error.clone(),
        error_log: (!j.error_log.is_empty()).then(|| j.error_log.clone()),
        script_path: j.script_path.clone(),
        script_lines: j.script_lines,
        script_tail: j.script_tail.clone(),
        checks: parse_checks(&j.checks),
        frames_done: j.frames_done,
        frames_total: j.frames_total,
        stage_note: j.stage_note.clone(),
        render_started_at: j.render_started_at,
        run_id: j.run_id,
        message_id: j.message_id,
        library_item_id: j.library_item_id,
        output,
        frames: frames_out,
        created_at: j.created_at,
        updated_at: j.updated_at,
        finished_at: j.finished_at,
    }
}

async fn list_chat_videos(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let c = own_chat(&state.pool, user, chat_id).await?;
    let jobs: Vec<ChatVideoJob> =
        sqlx::query_as("SELECT * FROM chat_video_jobs WHERE chat_id = $1 ORDER BY created_at, id")
            .bind(c.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| ApiError::internal("list chat video jobs", e))?;

    let mut by_job: HashMap<Uuid, Vec<ChatVideoFrame>> = HashMap::new();
    if !jobs.is_empty() {
        let ids: Vec<Uuid> = jobs.iter().map(|j| j.id).collect();
        let frames: Vec<ChatVideoFrame> = sqlx::query_as(
            "SELECT * FROM chat_video_frames WHERE job_id = ANY($1::uuid[]) ORDER BY job_id, kind, idx",
        )
        .bind(&ids)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| ApiError::internal("list chat video frames", e))?;
        for f in frames {
            by_job.entry(f.job_id).or_default().push(f);
        }
    }

    let videos = jobs
        .iter()
        .map(|j| {
            let frames = by_job.get(&j.id).map(Vec::as_slice).unwrap_or(&[]);
            to_chat_video(j, frames)
        })
        .collect();
    Ok(json_response(StatusCode::OK, &ChatVideosDto { videos }))
}

async fn get_chat_video_content(
    State(state): State<AppState>,
    Path((id, video_id)): Path<(String, String)>,
    Query(q): Query<ContentQuery>,
    headers: HeaderMap,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let video_id = parse_uuid_param(&video_id, "videoId", "invalid video id")?;
    let j = own_chat_video(&state.pool, user, chat_id, video_id).await?;
    let (Some(blob_key), Some(size_bytes)) = (j.output_blob_key, j.output_size_bytes) else {
        return Err(not_found());
    };
    if j.state != "done" {
        return Err(not_found());
    }
    let download = q.download.unwrap_or(false);
    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    serve_ranged(
        &state,
        &blob_key,
        j.output_content_type.unwrap_or_default(),
        size_bytes,
        j.output_filename.unwrap_or_default(),
        !download,
        range_header,
    )
    .await
}

#[derive(Deserialize, Default)]
struct FrameQuery {
    #[serde(default)]
    v: Option<i64>,
}

async fn get_chat_video_frame(
    State(state): State<AppState>,
    Path((id, video_id, kind, raw_idx)): Path<(String, String, String, String)>,
    Query(q): Query<FrameQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let video_id = parse_uuid_param(&video_id, "videoId", "invalid video id")?;
    let idx: i32 = raw_idx.trim().parse().map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid frame index",
            "idx",
        )
    })?;
    if idx < 0 {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid frame index",
            "idx",
        ));
    }
    let j = own_chat_video(&state.pool, user, chat_id, video_id).await?;
    let frame: Option<ChatVideoFrame> = sqlx::query_as(
        "SELECT f.* FROM chat_video_frames f \
         JOIN chat_video_jobs j ON j.id = f.job_id \
         WHERE f.job_id = $1 AND f.kind = $2 AND f.idx = $3 AND j.workspace_id = $4",
    )
    .bind(j.id)
    .bind(&kind)
    .bind(idx)
    .bind(j.workspace_id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get chat video frame", e))?;
    let f = frame.ok_or_else(not_found)?;

    let obj = match state.blobs.get(ARTIFACT_BUCKET, &f.blob_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(not_found()),
        Err(e) => return Err(ApiError::internal("get chat video frame blob", e)),
    };

    let cache = if q.v == Some(f.updated_at.timestamp_millis()) {
        "private, max-age=31536000, immutable"
    } else {
        "private, no-cache"
    };
    let spec = ContentResponseSpec {
        content_type: f.content_type,
        length: f.size_bytes,
        filename: format!("{}-{}", f.kind, f.idx),
        inline: true,
        ranged: false,
        partial: false,
        start: 0,
        total: f.size_bytes,
        cache: Some(cache),
    };
    Ok(build_content_response(obj.body, &spec))
}

// ---------------------------------------------------------------------------
// 3. Library Poster
// ---------------------------------------------------------------------------

async fn get_library_item_poster(
    State(state): State<AppState>,
    Path(item_id): Path<String>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let item_id = parse_uuid_param(&item_id, "itemId", "invalid library item id")?;
    let poster_key: Option<Option<String>> = sqlx::query_scalar(
        "SELECT poster_key FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(item_id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::internal("get library item poster", e))?;
    let Some(Some(poster_key)) = poster_key else {
        return Err(not_found());
    };

    let obj = match state.blobs.get(ARTIFACT_BUCKET, &poster_key).await {
        Ok(o) => o,
        Err(BlobError::NotFound) => return Err(not_found()),
        Err(e) => return Err(ApiError::internal("get library poster blob", e)),
    };

    let content_type = if obj.content_type.starts_with("image/") {
        obj.content_type
    } else {
        "image/jpeg".to_owned()
    };
    let length = i64::try_from(obj.content_length).unwrap_or(0);
    let spec = ContentResponseSpec {
        content_type,
        length,
        filename: "poster".to_owned(),
        inline: true,
        ranged: false,
        partial: false,
        start: 0,
        total: length,
        cache: Some("private, max-age=86400"),
    };
    Ok(build_content_response(obj.body, &spec))
}

// ---------------------------------------------------------------------------
// 4. Persona Voices & Message Speech
// ---------------------------------------------------------------------------

async fn resolve_speech(
    state: &AppState,
    ws: Uuid,
) -> Result<(Arc<dyn SpeechGenerator>, Descriptor), ResolveError> {
    let svc = match media_service(state) {
        Ok(s) => s,
        Err(e) => {
            return Err(ResolveError::App(vesper_core::error::AppError::internal(
                e.body.message,
            )));
        }
    };
    svc.resolve_speech(ws).await
}

fn map_resolve_error(err: ResolveError) -> ApiError {
    match err {
        ResolveError::Provider(pe) => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, pe.message)
        }
        ResolveError::App(ae) => ApiError::from(ae),
    }
}

#[derive(Debug, Clone, Serialize)]
struct PersonaVoiceOptionDto {
    name: String,
    tone: String,
}

#[derive(Debug, Clone, Serialize)]
struct PersonaVoiceListDto {
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_voice: Option<String>,
    voices: Vec<PersonaVoiceOptionDto>,
}

async fn list_persona_voices(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    match resolve_speech(&state, user.workspace_id).await {
        Ok((generator, _)) => {
            let voices = generator
                .voices()
                .into_iter()
                .map(|v| PersonaVoiceOptionDto {
                    name: v.name,
                    tone: v.tone,
                })
                .collect();
            let out = PersonaVoiceListDto {
                available: true,
                reason: None,
                default_voice: Some(generator.default_voice().to_owned()),
                voices,
            };
            Ok(json_response(StatusCode::OK, &out))
        }
        Err(ResolveError::Provider(pe)) => {
            let out = PersonaVoiceListDto {
                available: false,
                reason: Some(pe.message),
                default_voice: None,
                voices: Vec::new(),
            };
            Ok(json_response(StatusCode::OK, &out))
        }
        Err(ResolveError::App(ae)) => Err(ApiError::from(ae)),
    }
}

#[derive(Deserialize, Default)]
struct PreviewPersonaVoiceBody {
    #[serde(default)]
    voice_name: Option<String>,
    #[serde(default)]
    voice_style: Option<String>,
}

async fn preview_persona_voice(
    State(state): State<AppState>,
    Path(id): Path<String>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let persona_id = parse_uuid_param(&id, "id", "invalid persona id")?;
    let p = get_persona(&state.pool, persona_id, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("get persona", e))?
        .ok_or_else(not_found)?;

    let input: PreviewPersonaVoiceBody = read_optional_json_body(body, 16 * 1024)
        .await?
        .unwrap_or_default();
    let voice = input.voice_name.unwrap_or(p.voice_name);
    let style = input.voice_style.unwrap_or(p.voice_style);

    let (generator, _) = resolve_speech(&state, user.workspace_id)
        .await
        .map_err(map_resolve_error)?;

    let req = SpeechRequest {
        text: format!(
            "Hi, I'm {}. This is how I'll sound when I talk you through things.",
            p.name
        ),
        voice,
        style,
        model: String::new(),
    };
    let clip = tokio::time::timeout(SPEECH_TIMEOUT, generator.generate_speech(req))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "speech generation timed out",
            )
        })?
        .map_err(|pe| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, pe.message))?;

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
    if let Ok(v) = HeaderValue::from_str(&clip.data.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    Ok((StatusCode::OK, headers, clip.data).into_response())
}

#[derive(Deserialize, Default)]
struct SpeechQuery {
    #[serde(default)]
    part: Option<String>,
}

fn speech_wav_response(data: Vec<u8>, words: usize, cache: &'static str) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/wav"));
    if let Ok(v) = HeaderValue::from_str(&data.len().to_string()) {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    if let Ok(v) = HeaderValue::from_str(&words.to_string()) {
        headers.insert(HeaderName::from_static("x-speech-words"), v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    (StatusCode::OK, headers, data).into_response()
}

fn speech_pcm_stream_response(
    body: Body,
    sample_rate: u32,
    words: usize,
    cache: &'static str,
) -> Response {
    let rate = if sample_rate == 0 {
        DEFAULT_PCM_RATE
    } else {
        sample_rate
    };
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&format!("audio/L16; rate={rate}; channels=1")) {
        headers.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&words.to_string()) {
        headers.insert(HeaderName::from_static("x-speech-words"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&rate.to_string()) {
        headers.insert(HeaderName::from_static("x-speech-sample-rate"), v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    (StatusCode::OK, headers, body).into_response()
}

struct ResolvedChatSpeech {
    generator: Arc<dyn SpeechGenerator>,
    text: String,
    words: usize,
    voice: String,
    style: String,
    hash: String,
    key: String,
}

async fn resolve_chat_speech(
    state: &AppState,
    user: &User,
    chat_id: Uuid,
    message_id: Uuid,
    part: Option<&str>,
) -> Result<ResolvedChatSpeech, ApiError> {
    let c = own_chat(&state.pool, user, chat_id).await?;
    let msg = get_chat_message_by_id(&state.pool, message_id, c.id)
        .await
        .map_err(|e| ApiError::internal("get chat message", e))?
        .ok_or_else(not_found)?;
    if msg.role != "assistant" {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "only replies are spoken",
            "messageId",
        ));
    }

    let Some(persona_id) = msg.persona_id.or(c.persona_id) else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "The built-in Assistant has no voice. Give a persona one in Settings → Personas.",
        ));
    };
    let Some(p) = get_persona(&state.pool, persona_id, user.workspace_id, user.id)
        .await
        .map_err(|e| ApiError::internal("get persona", e))?
    else {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            "This reply's persona was deleted, so it has no voice.",
        ));
    };
    if p.voice_mode == "off" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::Conflict,
            format!(
                "{}'s voice is off. Turn it on in Settings → Personas.",
                p.name
            ),
        ));
    }

    let (mut text, mut words) = speakable(&msg.body_md, SPEECH_MAX_WORDS);
    if let Some(raw_part) = part.map(str::trim).filter(|s| !s.is_empty()) {
        match raw_part {
            "lead" => {
                let (lead, _) = split_lead(&text);
                text = lead;
            }
            "rest" => {
                let (_, rest) = split_lead(&text);
                text = rest;
            }
            _ => {
                return Err(ApiError::with_field(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ErrorCode::Invalid,
                    "part is lead or rest",
                    "part",
                ));
            }
        }
        words = text.split_whitespace().count();
        if words == 0 {
            return Err(ApiError::with_field(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                "this part of the reply has nothing to speak",
                "part",
            ));
        }
    }
    if words == 0 {
        return Err(ApiError::with_field(
            StatusCode::UNPROCESSABLE_ENTITY,
            ErrorCode::Invalid,
            "this reply has no prose to speak",
            "messageId",
        ));
    }

    let (generator, desc) = resolve_speech(state, user.workspace_id)
        .await
        .map_err(map_resolve_error)?;
    let hash = cache_hash(&desc.id, &p.voice_name, &p.voice_style, &text);
    let key = format!("speech/{}/{}/{hash}.wav", c.id, msg.id);
    Ok(ResolvedChatSpeech {
        generator,
        text,
        words,
        voice: p.voice_name,
        style: p.voice_style,
        hash,
        key,
    })
}

async fn get_chat_message_speech(
    State(state): State<AppState>,
    Path((id, message_id)): Path<(String, String)>,
    Query(q): Query<SpeechQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let message_id = parse_uuid_param(&message_id, "messageId", "invalid message id")?;
    let res = resolve_chat_speech(&state, user, chat_id, message_id, q.part.as_deref()).await?;

    const CACHE_HEADER: &str = "private, max-age=604800";
    let bucket = state.artifact_bucket.as_ref();

    match state.blobs.get(bucket, &res.key).await {
        Ok(obj) => {
            let mut buf = Vec::new();
            let mut limited = obj.body.take(MAX_SPEECH_BYTES);
            limited
                .read_to_end(&mut buf)
                .await
                .map_err(|e| ApiError::internal("read cached speech", e))?;
            return Ok(speech_wav_response(buf, res.words, CACHE_HEADER));
        }
        Err(BlobError::NotFound) => {}
        Err(e) => return Err(ApiError::internal("get cached speech", e)),
    }

    let req = SpeechRequest {
        text: res.text,
        voice: res.voice,
        style: res.style,
        model: String::new(),
    };
    let clip = tokio::time::timeout(SPEECH_TIMEOUT, res.generator.generate_speech(req))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "speech generation timed out",
            )
        })?
        .map_err(|pe| ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, pe.message))?;

    let ct = if clip.content_type.is_empty() {
        "audio/wav"
    } else {
        clip.content_type.as_str()
    };
    if let Err(e) = state
        .blobs
        .put(
            bucket,
            &res.key,
            clip.data.as_slice(),
            clip.data.len() as u64,
            ct,
        )
        .await
    {
        tracing::warn!(key = %res.key, err = %e, "cache reply speech");
    }

    Ok(speech_wav_response(clip.data, res.words, CACHE_HEADER))
}

/// Streams raw 16-bit mono PCM chunks (`audio/L16; rate=<hz>; channels=1`)
/// backed by `state.speech_broker` (pre-synthesized or in-flight), falling back
/// to the workspace's streaming or buffered speech provider and caching the
/// final WAV clip to blob storage.
async fn stream_chat_message_speech(
    State(state): State<AppState>,
    Path((id, message_id)): Path<(String, String)>,
    Query(q): Query<SpeechQuery>,
    ext: Extensions,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = parse_uuid_param(&id, "id", "invalid chat id")?;
    let message_id = parse_uuid_param(&message_id, "messageId", "invalid message id")?;
    let res = resolve_chat_speech(&state, user, chat_id, message_id, q.part.as_deref()).await?;

    const CACHE_HEADER: &str = "private, max-age=604800";
    let bucket = state.artifact_bucket.clone();

    match state.blobs.get(bucket.as_ref(), &res.key).await {
        Ok(obj) => {
            let mut buf = Vec::new();
            let mut limited = obj.body.take(MAX_SPEECH_BYTES);
            limited
                .read_to_end(&mut buf)
                .await
                .map_err(|e| ApiError::internal("read cached speech", e))?;
            let (pcm, rate) = match wav_data(&buf) {
                Some((p, r)) => (p.to_vec(), r),
                None => (buf, DEFAULT_PCM_RATE),
            };
            return Ok(speech_pcm_stream_response(
                Body::from(pcm),
                rate,
                res.words,
                CACHE_HEADER,
            ));
        }
        Err(BlobError::NotFound) => {}
        Err(e) => return Err(ApiError::internal("get cached speech", e)),
    }

    let (chunk_tx, chunk_rx) =
        tokio::sync::mpsc::unbounded_channel::<Result<Vec<u8>, std::io::Error>>();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<u32, ApiError>>();

    let broker = Arc::clone(&state.speech_broker);
    let blobs = Arc::clone(&state.blobs);
    let words = res.words;

    tokio::spawn(async move {
        let mut ready_tx = Some(ready_tx);
        let mut sent_any = false;

        // 1. Try in-flight or recently pre-synthesized audio from the broker.
        let mut cached_wav: Option<Vec<u8>> = None;
        let broker_res = {
            let ready_ref = &mut ready_tx;
            let sent_ref = &mut sent_any;
            let tx_ref = &chunk_tx;
            tokio::time::timeout(
                SPEECH_TIMEOUT,
                broker.subscribe(
                    &res.hash,
                    Some(move |pcm: &[u8], rate: u32| -> Result<(), String> {
                        if pcm.is_empty() {
                            return Ok(());
                        }
                        if let Some(tx) = ready_ref.take() {
                            let _ = tx.send(Ok(if rate == 0 { DEFAULT_PCM_RATE } else { rate }));
                        }
                        *sent_ref = true;
                        tx_ref
                            .send(Ok(pcm.to_vec()))
                            .map_err(|_| "client disconnected".to_owned())
                    }),
                ),
            )
            .await
        };

        let mut presynth_hit = false;
        if let Ok(Some(sub_res)) = broker_res {
            match sub_res {
                Ok(clip) => {
                    presynth_hit = true;
                    if !sent_any && !clip.wav.is_empty() {
                        let (pcm, rate) = match wav_data(&clip.wav) {
                            Some((p, r)) => (p.to_vec(), r),
                            None => (clip.wav.clone(), DEFAULT_PCM_RATE),
                        };
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Ok(rate));
                        }
                        let _ = chunk_tx.send(Ok(pcm));
                    }
                    cached_wav = Some(clip.wav);
                }
                Err(err) => {
                    if sent_any {
                        tracing::warn!(hash = %res.hash, err = %err, "stream pre-synthesized speech interrupted");
                        return;
                    }
                }
            }
        }

        // 2. Fall back to live synthesis (streaming if supported, else buffered).
        if !presynth_hit {
            let speech_req = SpeechRequest {
                text: res.text,
                voice: res.voice,
                style: res.style,
                model: String::new(),
            };
            let chunk_tx_stream = chunk_tx.clone();
            let ready_slot = Arc::new(Mutex::new(ready_tx.take()));
            let sent_flag = Arc::new(std::sync::atomic::AtomicBool::new(sent_any));

            let gen_res = if let Some(sg) = Arc::clone(&res.generator).as_streaming() {
                let ready_cb = Arc::clone(&ready_slot);
                let sent_cb = Arc::clone(&sent_flag);
                let tx_cb = chunk_tx_stream.clone();
                let on_chunk = Box::new(move |chunk: SpeechChunk| -> Result<(), ProviderError> {
                    if chunk.pcm.is_empty() {
                        return Ok(());
                    }
                    if let Some(tx) = ready_cb.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let r = if chunk.sample_rate == 0 {
                            DEFAULT_PCM_RATE
                        } else {
                            chunk.sample_rate
                        };
                        let _ = tx.send(Ok(r));
                    }
                    sent_cb.store(true, std::sync::atomic::Ordering::Relaxed);
                    tx_cb.send(Ok(chunk.pcm)).map_err(|_| {
                        ProviderError::new(
                            "speech",
                            vesper_comms::media::ErrorKind::Unknown,
                            "client disconnected",
                        )
                    })
                });
                tokio::time::timeout(SPEECH_TIMEOUT, sg.stream_speech(speech_req, Some(on_chunk)))
                    .await
            } else {
                tokio::time::timeout(SPEECH_TIMEOUT, res.generator.generate_speech(speech_req))
                    .await
            };

            ready_tx = ready_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            sent_any = sent_flag.load(std::sync::atomic::Ordering::Relaxed);

            match gen_res {
                Ok(Ok(clip)) => {
                    if !sent_any {
                        let (pcm, rate) = match wav_data(&clip.data) {
                            Some((p, r)) => (p.to_vec(), r),
                            None => (clip.data.clone(), DEFAULT_PCM_RATE),
                        };
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Ok(rate));
                        }
                        let _ = chunk_tx.send(Ok(pcm));
                    }
                    cached_wav = Some(clip.data);
                }
                Ok(Err(pe)) => {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(Err(ApiError::new(
                            StatusCode::CONFLICT,
                            ErrorCode::Conflict,
                            pe.message,
                        )));
                    }
                    return;
                }
                Err(_) => {
                    if let Some(tx) = ready_tx.take() {
                        let _ = tx.send(Err(ApiError::new(
                            StatusCode::CONFLICT,
                            ErrorCode::Conflict,
                            "speech generation timed out",
                        )));
                    }
                    return;
                }
            }
        }

        if let Some(tx) = ready_tx.take() {
            let _ = tx.send(Ok(DEFAULT_PCM_RATE));
        }

        if let Some(wav) = cached_wav
            && !wav.is_empty()
            && let Err(e) = blobs
                .put(
                    bucket.as_ref(),
                    &res.key,
                    wav.as_slice(),
                    wav.len() as u64,
                    "audio/wav",
                )
                .await
        {
            tracing::warn!(key = %res.key, err = %e, "cache streamed reply speech");
        }
    });

    let sample_rate = match ready_rx.await {
        Ok(Ok(rate)) => rate,
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::Conflict,
                "speech stream failed before audio started",
            ));
        }
    };

    let body = Body::from_stream(stream::unfold(chunk_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }));
    Ok(speech_pcm_stream_response(
        body,
        sample_rate,
        words,
        CACHE_HEADER,
    ))
}

// ---------------------------------------------------------------------------
// 5. Image Engine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
struct ImageEngineOptionDto {
    engine: String,
    label: String,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ImageEngineSettingsDto {
    engine: String,
    options: Vec<ImageEngineOptionDto>,
}

async fn resolve_image_engine_options(
    state: &AppState,
    ws: Uuid,
) -> Result<Vec<ImageEngineOption>, ApiError> {
    if state.runs.gemini_image_status.is_some() {
        return state
            .runs
            .image_engine_options(ws)
            .await
            .map_err(ApiError::from);
    }

    let catalog = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|e| ApiError::internal("acquire conn", e))?;
        state
            .runs
            .chat_catalog()
            .list(Some(&mut *conn), ws)
            .await
            .map_err(ApiError::from)?
    };
    let gemini_status = media_service(state)?
        .image_provider_status(ws, ENGINE_GEMINI)
        .await;
    let gemini = GeminiImageInfo {
        available: gemini_status.available,
        model: gemini_status.model,
        reason: gemini_status.reason,
    };

    let mut out = Vec::with_capacity(IMAGE_ENGINES.len());
    for name in IMAGE_ENGINES {
        let picked = pick_image_engine_with(&catalog, &gemini, name);
        let label = image_engine_label(name);
        let mut opt = ImageEngineOption {
            engine: name.to_owned(),
            label: label.to_owned(),
            available: picked.is_ok(),
            ..ImageEngineOption::default()
        };
        match picked {
            Ok((_, model)) => opt.model = model,
            Err(reason) => {
                let prefix = format!("{label} ");
                opt.reason = reason.strip_prefix(&prefix).unwrap_or(&reason).to_owned();
            }
        }
        if name == ENGINE_GEMINI && opt.model.is_empty() {
            opt.model = gemini.model.clone();
        }
        out.push(opt);
    }
    Ok(out)
}

async fn image_engine_settings(
    state: &AppState,
    ws: Uuid,
) -> Result<ImageEngineSettingsDto, ApiError> {
    let engine = state
        .runs
        .workspace_image_engine(ws)
        .await
        .map_err(ApiError::from)?;
    let opts = resolve_image_engine_options(state, ws).await?;
    let options = opts
        .into_iter()
        .map(|o| ImageEngineOptionDto {
            engine: o.engine,
            label: o.label,
            available: o.available,
            model: (!o.model.is_empty()).then_some(o.model),
            reason: (!o.reason.is_empty()).then_some(o.reason),
        })
        .collect();
    Ok(ImageEngineSettingsDto { engine, options })
}

async fn get_image_engine(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let out = image_engine_settings(&state, user.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct UpdateImageEngineBody {
    engine: String,
}

async fn update_image_engine(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let req: UpdateImageEngineBody = read_json_body(body, 8 * 1024).await?;
    state
        .runs
        .set_workspace_image_engine(user.workspace_id, &req.engine)
        .await
        .map_err(ApiError::from)?;
    let out = image_engine_settings(&state, user.workspace_id).await?;
    Ok(json_response(StatusCode::OK, &out))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openapi_routes_count_and_entries() {
        assert_eq!(OPENAPI_ROUTES.len(), 13);
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/audio")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/audio/{audioId}/content")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/audio/{audioId}/stop")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/chats/{id}/music")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/videos")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/videos/{videoId}/content")));
        assert!(
            OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/videos/{videoId}/frames/{kind}/{idx}"))
        );
        assert!(OPENAPI_ROUTES.contains(&("GET", "/chats/{id}/messages/{messageId}/speech")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/library/{itemId}/poster")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/personas/voices")));
        assert!(OPENAPI_ROUTES.contains(&("POST", "/personas/{id}/voice-preview")));
        assert!(OPENAPI_ROUTES.contains(&("GET", "/image-engine")));
        assert!(OPENAPI_ROUTES.contains(&("PUT", "/image-engine")));
    }

    #[test]
    fn parse_byte_range_matches_go() {
        // Whole-file fallbacks
        assert_eq!(parse_byte_range("", 100), ByteRange::Full);
        assert_eq!(parse_byte_range("items=0-10", 100), ByteRange::Full);
        assert_eq!(parse_byte_range("bytes=0-10, 20-30", 100), ByteRange::Full);
        assert_eq!(parse_byte_range("bytes=invalid", 100), ByteRange::Full);

        // Valid single ranges
        assert_eq!(
            parse_byte_range("bytes=0-9", 100),
            ByteRange::Partial { start: 0, end: 9 }
        );
        assert_eq!(
            parse_byte_range("bytes=50-", 100),
            ByteRange::Partial { start: 50, end: 99 }
        );
        assert_eq!(
            parse_byte_range("bytes=90-500", 100),
            ByteRange::Partial { start: 90, end: 99 }
        );
        assert_eq!(
            parse_byte_range("bytes=-10", 100),
            ByteRange::Partial { start: 90, end: 99 }
        );
        assert_eq!(
            parse_byte_range("bytes=-500", 100),
            ByteRange::Partial { start: 0, end: 99 }
        );

        // Unsatisfiable ranges (416)
        assert_eq!(
            parse_byte_range("bytes=100-110", 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(
            parse_byte_range("bytes=20-10", 100),
            ByteRange::Unsatisfiable
        );
        assert_eq!(parse_byte_range("bytes=-0", 100), ByteRange::Unsatisfiable);
        assert_eq!(parse_byte_range("bytes=-5", 0), ByteRange::Unsatisfiable);
        assert_eq!(parse_byte_range("bytes=0-0", 0), ByteRange::Unsatisfiable);
    }

    #[test]
    fn inline_safe_and_content_disposition() {
        assert!(is_inline_safe("video/mp4"));
        assert!(is_inline_safe("image/jpeg; charset=utf-8"));
        assert!(is_inline_safe("image/png"));
        assert!(!is_inline_safe("audio/wav"));
        assert!(!is_inline_safe("text/html"));
        assert!(!is_inline_safe("image/svg+xml"));

        assert_eq!(
            format_content_disposition("inline", "poster"),
            r#"inline; filename="poster""#
        );
        assert_eq!(
            format_content_disposition("attachment", "my \"track\"\r\n.mp3"),
            r#"attachment; filename="my \"track\".mp3""#
        );
    }

    #[test]
    fn to_chat_audio_and_video_serialization() {
        let now = Utc::now();
        let job = ChatAudioJob {
            id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            chat_id: Some(Uuid::new_v4()),
            run_id: None,
            turn_id: None,
            message_id: None,
            persona_id: None,
            title: "Ambient Pad".into(),
            duration_ms: 30_000,
            script_path: String::new(),
            method: "Gemini".into(),
            stage: "save".into(),
            state: "done".into(),
            checks: serde_json::json!([{"label": "peak", "passed": true}]),
            percent: 100,
            stage_note: String::new(),
            error: None,
            failure_kind: None,
            error_log: String::new(),
            output_blob_key: Some("audio/1.mp3".into()),
            output_filename: Some("ambient.mp3".into()),
            output_content_type: Some("audio/mpeg".into()),
            output_size_bytes: Some(12345),
            output_duration_ms: Some(29_500),
            library_item_id: Some(Uuid::new_v4()),
            created_at: now,
            updated_at: now,
            finished_at: Some(now),
            source_kind: "music".into(),
            provider_id: "gemini".into(),
            prompt: "warm pad".into(),
            lyrics: String::new(),
            instrumental: true,
            error_kind: String::new(),
        };
        let dto = to_chat_audio(&job, Some(&[10, 200, 255]));
        let val = serde_json::to_value(&dto).expect("serialize audio");
        assert_eq!(val["source_kind"], "music");
        assert_eq!(val["instrumental"], true);
        assert!(val.get("lyrics").is_none());
        assert_eq!(val["peaks"], serde_json::json!([10, 200, 255]));
        assert_eq!(val["output"]["filename"], "ambient.mp3");
        assert_eq!(val["output"]["duration_ms"], 29_500);
        assert_eq!(val["checks"][0]["label"], "peak");
        assert_eq!(val["checks"][0]["passed"], true);

        let vjob = ChatVideoJob {
            id: Uuid::new_v4(),
            workspace_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
            chat_id: Some(Uuid::new_v4()),
            run_id: None,
            turn_id: None,
            message_id: None,
            persona_id: None,
            title: "Demo".into(),
            width: 1280,
            height: 720,
            fps: 30,
            duration_ms: 5000,
            script_path: "render.py".into(),
            script_lines: 42,
            script_tail: "done".into(),
            stage: "save".into(),
            state: "done".into(),
            checks: serde_json::json!([]),
            frames_done: 150,
            frames_total: 150,
            stage_note: String::new(),
            render_started_at: Some(now),
            error: None,
            failure_kind: None,
            error_log: String::new(),
            output_blob_key: Some("video/1.mp4".into()),
            output_filename: Some("demo.mp4".into()),
            output_content_type: Some("video/mp4".into()),
            output_size_bytes: Some(99_000),
            output_codec: "H.264".into(),
            output_duration_ms: Some(5000),
            library_item_id: None,
            created_at: now,
            updated_at: now,
            finished_at: Some(now),
        };
        let frame = ChatVideoFrame {
            job_id: vjob.id,
            kind: "poster".into(),
            idx: 0,
            blob_key: "video/poster.jpg".into(),
            content_type: "image/jpeg".into(),
            size_bytes: 4096,
            source_stamp: "1".into(),
            updated_at: now,
        };
        let vdto = to_chat_video(&vjob, &[frame]);
        let vval = serde_json::to_value(&vdto).expect("serialize video");
        assert_eq!(vval["output"]["codec"], "H.264");
        assert_eq!(vval["frames"][0]["kind"], "poster");
        assert_eq!(vval["frames"][0]["version"], now.timestamp_millis());
    }
}
