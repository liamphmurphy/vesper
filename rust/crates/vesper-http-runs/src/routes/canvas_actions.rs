//! Doc, design and canvas-comment actions.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::artifacts::{Service as ArtifactService, valid_note_path};
use vesper_knowledge::canvas::{Actor as CanvasActor, Service as CanvasService};
use vesper_knowledge::design;
use vesper_knowledge::design_images::{MyCanvas, get_my_canvas};
use vesper_knowledge::designs::Decision as DesignDecision;
use vesper_knowledge::designs::worker::WorkerError;
use vesper_knowledge::docs;
use vesper_knowledge::wiki::{MODE_CREATE, MODE_REPLACE, Save as WikiSave, Service as WikiService};
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::attachments::chat_attachment_name;
use vesper_runner::runs::chat::{ChatContextRef, ChatMessageInput};
use vesper_runner::runs::files::{count_words, export_key};
use vesper_runner::runs::library::{MAX_LIBRARY_TITLE_RUNES, is_svg_document};
use vesper_runner::store::chat as q_chat;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 4 << 20;
/// An uploaded export is at most 25 MB.
const MAX_FILE_BYTES: usize = 25 << 20;
const LIBRARY_DIAGRAM_TYPE: &str = "image/svg+xml";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/chats/{id}/canvases/{canvasId}/comments/send",
            post(send_canvas_comments),
        )
        .route(
            "/api/v1/designs/{canvasId}/duplicate",
            post(duplicate_design),
        )
        .route(
            "/api/v1/designs/{canvasId}/library",
            post(save_design_export_to_library),
        )
        .route(
            "/api/v1/designs/{canvasId}/proposals/{proposalId}/resolve",
            post(resolve_design_proposal),
        )
        .route("/api/v1/designs/{canvasId}/render", get(render_design))
        .route("/api/v1/designs/{canvasId}/versions", post(save_design))
        .route("/api/v1/docs/{canvasId}/library", post(save_doc_to_library))
        .route("/api/v1/docs/{canvasId}/reviewed", post(mark_doc_reviewed))
        .route("/api/v1/docs/{canvasId}/wiki", post(promote_doc_to_wiki))
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// The runs service with canvas context refs resolvable. `AppState::new`
/// already sets them; this keeps a hand-built state working too.
fn canvas_runs(state: &AppState) -> RunsService {
    let mut runs = (*state.runs).clone();
    if runs.chat_refs.canvas.is_none() {
        runs.chat_refs = crate::chat_ports::canvas_chat_refs();
    }
    runs
}

use crate::chat_ports::{designs_renderer, designs_service};

fn canvas_service(state: &AppState) -> CanvasService {
    CanvasService::new(state.pool.clone())
}

fn wiki_service(state: &AppState) -> WikiService {
    WikiService::new(
        state.pool.clone(),
        ArtifactService {
            pool: state.pool.clone(),
            blobs: Some(Arc::clone(&state.blobs)),
            bucket: ARTIFACT_BUCKET.to_owned(),
        },
    )
}

/// Runs a future that isn't `Send` to completion on a blocking thread, with
/// the request's knowledge viewer carried across.
async fn run_local<F, Fut, T>(f: F) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    T: Send + 'static,
{
    let viewer = vesper_core::pageview::from();
    let handle = tokio::runtime::Handle::current();
    match tokio::task::spawn_blocking(move || {
        let local = tokio::task::LocalSet::new();
        handle.block_on(local.run_until(vesper_core::pageview::with(viewer, f())))
    })
    .await
    {
        Ok(v) => v,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw.trim()).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid {field}"),
            field,
        )
    })
}

async fn decode_json<T: serde::de::DeserializeOwned>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON body: {e}"),
        )
    })
}

fn not_found(what: &str) -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, what)
}

fn invalid(field: &str, msg: impl Into<String>) -> ApiError {
    ApiError::from(AppError::invalid(field, msg))
}

fn db_err(what: &str, e: sqlx::Error) -> ApiError {
    ApiError::internal(what, e)
}

/// One of the person's canvases, and
/// only of `kind` when one is given; 404 for anyone else's.
async fn my_canvas(
    state: &AppState,
    user: &vesper_db::identity::User,
    id: Uuid,
    kind: Option<&str>,
) -> Result<MyCanvas, ApiError> {
    match get_my_canvas(&state.pool, id, user.workspace_id, user.id)
        .await
        .map_err(ApiError::from)?
    {
        Some(cv) if kind.is_none_or(|k| cv.kind == k) => Ok(cv),
        _ => Err(not_found("not found")),
    }
}

/// The chat in the person's workspace, and only if they made it.
async fn own_chat_id(
    state: &AppState,
    user: &vesper_db::identity::User,
    id: Uuid,
) -> Result<Uuid, ApiError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM chat_sessions WHERE id = $1 AND workspace_id = $2 AND created_by = $3",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("own chat", e))?
    .ok_or_else(|| not_found("chat not found"))
}

/// The `MyCanvas` of a new canvas and its chat (no
/// `reviewed_seq`).
fn my_canvas_out(
    cv: &vesper_db::models::ChatCanvase,
    chat: &vesper_db::models::ChatSession,
) -> Value {
    json!({
        "id": cv.id,
        "kind": cv.kind,
        "title": cv.title,
        "chat_id": chat.id,
        "chat_title": chat.title,
        "updated_at": cv.updated_at,
    })
}

fn design_version_out(v: &vesper_db::models::ChatCanvasVersion) -> Value {
    json!({
        "seq": v.seq,
        "note": v.note,
        "author_type": v.author_type,
        "created_at": v.created_at,
        "body": v.body,
    })
}

fn actor_of(user: &vesper_db::identity::User) -> CanvasActor {
    CanvasActor {
        kind: "user".to_owned(),
        id: user.id,
    }
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SendCommentsReq {
    comment_ids: Vec<Uuid>,
    #[serde(default)]
    message: Option<String>,
}

/// Opens the drafts and posts one message carrying the canvas as context. If
/// the message can't be posted the drafts stay drafts.
async fn send_canvas_comments(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, canvas_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let chat_id = own_chat_id(&state, user, parse_uuid(&id, "id")?).await?;
    let cid = parse_uuid(&canvas_id, "canvasId")?;
    let req: SendCommentsReq = decode_json(body).await?;
    if req.comment_ids.is_empty() || req.comment_ids.len() > 100 {
        return Err(invalid("comment_ids", "provide 1–100 comments"));
    }
    if req
        .message
        .as_deref()
        .is_some_and(|m| m.chars().count() > 4000)
    {
        return Err(invalid("message", "must be at most 4000 characters"));
    }
    let title: String =
        sqlx::query_scalar("SELECT title FROM chat_canvases WHERE id = $1 AND session_id = $2")
            .bind(cid)
            .bind(chat_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| db_err("get chat canvas", e))?
            .ok_or_else(|| not_found("canvas not found"))?;
    let opened = canvas_service(&state)
        .open(chat_id, cid, &req.comment_ids)
        .await
        .map_err(ApiError::from)?;
    let mut text = req.message.unwrap_or_default().trim().to_owned();
    if text.is_empty() {
        let n = req.comment_ids.len();
        let noun = if n == 1 { "comment" } else { "comments" };
        // The title is the agent's text: it mustn't summon a persona.
        text = format!("I left {n} {noun} on “{}”.", title.replace('@', ""));
    }
    let mut input = ChatMessageInput::default();
    input.body = text;
    input.context_refs = vec![ChatContextRef {
        kind: "canvas".to_owned(),
        id: Some(cid),
        ..ChatContextRef::default()
    }];
    let msg = match canvas_runs(&state)
        .post_chat_message(user.workspace_id, user.id, chat_id, input)
        .await
    {
        Ok(m) => m,
        Err(err) => {
            if let Err(e) = sqlx::query(
                "UPDATE chat_canvas_comments SET status = 'draft', updated_at = now() WHERE id = ANY($1::uuid[])",
            )
            .bind(&opened)
            .execute(&state.pool)
            .await
            {
                tracing::error!(err = %e, "returning canvas comments to draft");
            }
            return Err(err.into());
        }
    };
    sqlx::query(
        "UPDATE chat_canvas_comments SET sent_in_message_id = $1 WHERE id = ANY($2::uuid[])",
    )
    .bind(msg.id)
    .bind(&opened)
    .execute(&state.pool)
    .await
    .map_err(|e| db_err("mark canvas comments sent", e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

async fn duplicate_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let src = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("design"),
    )
    .await?;
    let (cv, chat) = designs_service(&state)
        .duplicate(user.workspace_id, user.id, &src)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &my_canvas_out(&cv, &chat),
    ))
}

#[derive(Deserialize)]
struct SaveDesignReq {
    base_seq: i32,
    body: String,
    #[serde(default)]
    note: Option<String>,
}

async fn save_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("design"),
    )
    .await?;
    let req: SaveDesignReq = decode_json(body).await?;
    let note = req.note.unwrap_or_default();
    if note.chars().count() > 200 {
        return Err(invalid("note", "must be at most 200 characters"));
    }
    let v = canvas_service(&state)
        .save(
            cv.chat_id,
            cv.id,
            req.base_seq,
            &req.body,
            &note,
            &actor_of(user),
        )
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(StatusCode::CREATED, &design_version_out(&v)))
}

#[derive(Deserialize)]
struct ResolveReq {
    decisions: Vec<ResolveDecision>,
}

#[derive(Deserialize)]
struct ResolveDecision {
    i: i64,
    state: String,
    #[serde(default)]
    reason: Option<String>,
}

fn design_proposal_out(p: &vesper_db::models::DesignProposal) -> Result<Value, ApiError> {
    let ops: Vec<design::Op> = serde_json::from_value(p.ops.clone())
        .map_err(|e| ApiError::internal("design proposal ops", e))?;
    let decisions = if p.decisions.is_array() {
        p.decisions.clone()
    } else {
        json!([])
    };
    Ok(json!({
        "id": p.id,
        "chat_id": p.chat_id,
        "run_id": p.run_id,
        "agent_id": p.agent_id,
        "base_seq": p.base_seq,
        "summary": p.summary,
        "ops": p.ops,
        "deps": design::deps(&ops),
        "status": p.status,
        "decisions": decisions,
        "result_seq": p.result_seq,
        "created_at": p.created_at,
        "resolved_at": p.resolved_at,
    }))
}

async fn resolve_design_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path((canvas_id, proposal_id)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("design"),
    )
    .await?;
    let pid = parse_uuid(&proposal_id, "proposalId")?;
    let req: ResolveReq = decode_json(body).await?;
    if req.decisions.len() > 100 {
        return Err(invalid("decisions", "at most 100 decisions"));
    }
    let ds: Vec<DesignDecision> = req
        .decisions
        .into_iter()
        .map(|d| DesignDecision {
            i: d.i,
            state: d.state,
            reason: d.reason.unwrap_or_default(),
        })
        .collect();
    let r = designs_service(&state)
        .resolve(&cv, user.workspace_id, user.id, pid, &ds)
        .await
        .map_err(ApiError::from)?;
    let mut out = json!({ "proposal": design_proposal_out(&r.proposal)? });
    if let Some(v) = &r.version {
        out["version"] = design_version_out(v);
    }
    Ok(json_response(StatusCode::OK, &out))
}

#[derive(Deserialize)]
struct RenderQuery {
    node: Option<String>,
    page: Option<String>,
    scale: Option<f64>,
}

/// Draws a node or page of the design's current version as a PNG through the
/// design worker. Worker trouble is a 503 with a message, never a broken image.
async fn render_design(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    Query(q): Query<RenderQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("design"),
    )
    .await?;
    let node = q.node.unwrap_or_default();
    let page = q.page.unwrap_or_default();
    if !node.is_empty() && !page.is_empty() {
        return Err(invalid("page", "give node or page, not both"));
    }
    let mut scale = 1.0;
    if let Some(s) = q.scale {
        scale = s;
        if !(1.0..=3.0).contains(&scale) {
            return Err(invalid("scale", "use 1 to 3"));
        }
    }
    let cur: String = sqlx::query_scalar(
        "SELECT body FROM chat_canvas_versions WHERE canvas_id = $1 ORDER BY seq DESC LIMIT 1",
    )
    .bind(cv.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| db_err("latest design version", e))?;
    if !node.is_empty() && !design::has_node(&cur, &node) {
        return Err(invalid("node", format!("no node {node} in this design")));
    }
    if !page.is_empty() && !design::has_page(&cur, &page) {
        return Err(invalid("page", format!("no page {page} in this design")));
    }
    let r = match designs_renderer(&state)
        .render(cv.id, &cur, &node, &page, scale)
        .await
    {
        Ok(r) => r,
        Err(WorkerError::Rejected(rej)) => {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Invalid,
                rej.message,
            ));
        }
        Err(WorkerError::Unavailable(_)) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Internal,
                "The design renderer isn't available right now. Try again in a moment.",
            ));
        }
        Err(WorkerError::Other(e)) => return Err(e.into()),
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-design-width", HeaderValue::from(r.w));
    headers.insert("x-design-height", HeaderValue::from(r.h));
    Ok((StatusCode::OK, headers, r.png).into_response())
}

// ---------------------------------------------------------------------------
// Library exports
// ---------------------------------------------------------------------------

struct ExportFile {
    data: Vec<u8>,
    content_type: &'static str,
    filename: String,
    title: String,
    detail: String,
}

#[derive(sqlx::FromRow)]
struct ExportRow {
    id: Uuid,
    kind: String,
    title: String,
    filename: String,
    content_type: String,
    size_bytes: i64,
    chat_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    created_at: DateTime<Utc>,
    reference: Option<String>,
    reference_persona_id: Option<Uuid>,
    source: String,
    detail: String,
    source_id: Option<Uuid>,
    source_stamp: Option<DateTime<Utc>>,
}

const EXPORT_COLUMNS: &str = "id, kind, title, filename, content_type, size_bytes, chat_id, persona_id, created_at, reference, reference_persona_id, source, detail, source_id, source_stamp";

/// The app that owns a canvas kind.
fn export_app(canvas_kind: &str) -> &'static str {
    match canvas_kind {
        "design" => "designs",
        _ => "docs",
    }
}

/// An export as a listing shows it,
/// with its source as it is now. The chat and persona names aren't joined in.
fn export_item_json(l: &ExportRow, cv: &MyCanvas) -> Value {
    let mut out = json!({
        "id": l.id,
        "kind": l.kind,
        "title": l.title,
        "filename": l.filename,
        "content_type": l.content_type,
        "size_bytes": l.size_bytes,
        "created_at": l.created_at,
        "source": l.source,
    });
    if let Some(c) = l.chat_id {
        out["chat_id"] = json!(c);
    }
    if let Some(p) = l.persona_id {
        out["persona_id"] = json!(p);
    }
    if !l.detail.is_empty() {
        out["detail"] = json!(l.detail);
    }
    if let Some(src) = l.source_id {
        let (status, title) = match l.source_stamp {
            Some(stamp) if cv.updated_at > stamp => ("changed", Some(cv.title.clone())),
            _ => ("current", Some(cv.title.clone())),
        };
        out["export_source"] = json!({
            "id": src,
            "kind": export_app(&cv.kind),
            "status": status,
            "title": title,
        });
    }
    if let Some(r) = &l.reference
        && (r == "self" || l.reference_persona_id.is_some())
    {
        out["reference"] = json!(r);
        if let Some(p) = l.reference_persona_id {
            out["reference_persona_id"] = json!(p);
        }
    }
    out
}

/// Stores a frozen copy of what an app exported, linked to
/// its source canvas. The blob is keyed by content and source, so saving the
/// same bytes of the same canvas again returns the item it made.
async fn keep_export(
    state: &AppState,
    user: &vesper_db::identity::User,
    cv: &MyCanvas,
    f: ExportFile,
) -> Result<Value, ApiError> {
    let ws = user.workspace_id;
    let key = export_key(ws, user.id, cv.id, &f.data);
    let old: Option<ExportRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EXPORT_COLUMNS} FROM library_items WHERE workspace_id = $1 AND user_id = $2 AND blob_key = $3 AND kind = 'export'"
    )))
    .bind(ws)
    .bind(user.id)
    .bind(&key)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("get library export", e))?;
    if let Some(old) = old {
        return Ok(export_item_json(&old, cv));
    }
    let budget =
        q_chat::resolve_media_quota_budget(&state.pool, ws, user.id, None, Some(cv.chat_id))
            .await
            .map_err(|e| db_err("library stored bytes", e))?;
    let size = i64::try_from(f.data.len()).map_err(|_| invalid("file", "file too large"))?;
    if !budget.can_add(size) {
        let label = budget.limit_label();
        let scope = if budget.is_space_bucket {
            "this Space's media storage"
        } else {
            "your Library"
        };
        return Err(invalid(
            "file",
            format!("{scope} is full ({label}): remove items you no longer need"),
        ));
    }
    let mut title = f.title.trim().to_owned();
    if title.is_empty() {
        title = cv.title.clone();
    }
    if title.chars().count() > MAX_LIBRARY_TITLE_RUNES {
        title = title.chars().take(MAX_LIBRARY_TITLE_RUNES).collect();
    }
    state
        .blobs
        .put(
            ARTIFACT_BUCKET,
            &key,
            std::io::Cursor::new(f.data),
            size as u64,
            f.content_type,
        )
        .await
        .map_err(|e| ApiError::internal("put library export", e))?;
    let row: Result<ExportRow, sqlx::Error> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, detail, source_id, source_stamp) \
         VALUES ($1, $2, 'export', $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING {EXPORT_COLUMNS}"
    )))
    .bind(ws)
    .bind(user.id)
    .bind(&title)
    .bind(&f.filename)
    .bind(f.content_type)
    .bind(size)
    .bind(&key)
    .bind(cv.chat_id)
    .bind(&f.detail)
    .bind(cv.id)
    .bind(cv.updated_at)
    .fetch_one(&state.pool)
    .await;
    match row {
        Ok(l) => Ok(export_item_json(&l, cv)),
        Err(e) => {
            let _ = state.blobs.delete(ARTIFACT_BUCKET, &key).await;
            Err(db_err("create library export", e))
        }
    }
}

/// From the last dot of the final element.
fn go_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if !name[i..].contains('/') => &name[i..],
        _ => "",
    }
}

/// The uploaded `file` part of a multipart form: its name and bytes (the part
/// named `file` that has a file name).
fn read_form_file(headers: &HeaderMap, body: &[u8]) -> Result<Option<(String, Vec<u8>)>, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let boundary = ct
        .split(';')
        .skip(1)
        .find_map(|part| {
            let (k, v) = part.trim().split_once('=')?;
            k.trim()
                .eq_ignore_ascii_case("boundary")
                .then(|| v.trim().trim_matches('"').to_owned())
        })
        .filter(|b| !b.is_empty())
        .ok_or_else(|| invalid("body", "malformed multipart form"))?;
    let delim = format!("--{boundary}").into_bytes();
    let mut pos = 0;
    while let Some(idx) = find_subslice(&body[pos..], &delim) {
        let start = pos + idx + delim.len();
        if body.get(start..start + 2) == Some(b"--") {
            break;
        }
        let start = if body.get(start..start + 2) == Some(b"\r\n") {
            start + 2
        } else if body.get(start) == Some(&b'\n') {
            start + 1
        } else {
            start
        };
        let Some(next) = find_subslice(&body[start..], &delim) else {
            break;
        };
        let mut part = &body[start..start + next];
        part = part
            .strip_suffix(b"\r\n")
            .or_else(|| part.strip_suffix(b"\n"))
            .unwrap_or(part);
        pos = start + next;
        let (hdr, data) = if let Some(i) = find_subslice(part, b"\r\n\r\n") {
            (&part[..i], &part[i + 4..])
        } else if let Some(i) = find_subslice(part, b"\n\n") {
            (&part[..i], &part[i + 2..])
        } else {
            continue;
        };
        let (mut name, mut filename) = (None, None);
        for line in String::from_utf8_lossy(hdr).lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("content-disposition")
            {
                for param in v.split(';').skip(1) {
                    if let Some((pk, pv)) = param.trim().split_once('=') {
                        let pv = pv.trim().trim_matches('"');
                        if pk.trim().eq_ignore_ascii_case("name") {
                            name = Some(pv.to_owned());
                        } else if pk.trim().eq_ignore_ascii_case("filename") {
                            filename = Some(pv.to_owned());
                        }
                    }
                }
            }
        }
        if name.as_deref() == Some("file")
            && let Some(f) = filename.filter(|f| !f.is_empty())
        {
            return Ok(Some((f, data.to_vec())));
        }
    }
    Ok(None)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Reads the single export file of a request, applying these checks in order:
/// present, within 25 MB, non-empty.
async fn read_export_upload(
    headers: &HeaderMap,
    body: Body,
) -> Result<(String, Vec<u8>), ApiError> {
    // The multipart framing adds a little to the file itself.
    let raw = to_bytes(body, MAX_FILE_BYTES + (1 << 20))
        .await
        .map_err(|_| invalid("file", "files are limited to 25 MB"))?;
    let Some((name, data)) = read_form_file(headers, &raw)? else {
        return Err(invalid("file", "required"));
    };
    if data.len() > MAX_FILE_BYTES {
        return Err(invalid("file", "files are limited to 25 MB"));
    }
    if data.is_empty() {
        return Err(invalid("file", "the file is empty"));
    }
    Ok((name, data))
}

/// The title an export gets: its file name without the extension.
fn export_title(raw_name: &str) -> (String, String) {
    let name = chat_attachment_name(raw_name);
    let title = name
        .strip_suffix(go_ext(&name))
        .unwrap_or(&name)
        .trim()
        .to_owned();
    (name, title)
}

/// Keeps a finished PNG, SVG or PDF export of one of the caller's designs.
async fn save_design_export_to_library(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("design"),
    )
    .await?;
    let (raw_name, data) = read_export_upload(&headers, body).await?;
    let head = &data[..data.len().min(512)];
    let (content_type, ext_out) = if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("image/png", ".png")
    } else if head.starts_with(b"%PDF-") {
        ("application/pdf", ".pdf")
    } else if is_svg_document(&data) {
        (LIBRARY_DIAGRAM_TYPE, ".svg")
    } else {
        return Err(invalid(
            "file",
            "only a PNG, SVG or PDF export can be saved",
        ));
    };
    let (_, mut title) = export_title(&raw_name);
    if title.is_empty() {
        title = cv.title.clone();
    }
    let item = keep_export(
        &state,
        user,
        &cv,
        ExportFile {
            data,
            content_type,
            filename: format!("{title}{ext_out}"),
            title,
            detail: String::new(),
        },
    )
    .await?;
    Ok(json_response(StatusCode::CREATED, &item))
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

/// The canvas's current text, for the person's own canvas.
async fn current_body(
    state: &AppState,
    user: &vesper_db::identity::User,
    id: Uuid,
) -> Result<String, ApiError> {
    sqlx::query_scalar(
        "SELECT v.body FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id \
         JOIN LATERAL (SELECT body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true \
         WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("get user canvas", e))?
    .ok_or_else(|| not_found("not found"))
}

#[derive(Deserialize)]
struct ReviewedReq {
    seq: i32,
}

async fn mark_doc_reviewed(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(&state, user, parse_uuid(&canvas_id, "canvasId")?, None).await?;
    let req: ReviewedReq = decode_json(body).await?;
    if req.seq < 1 {
        return Err(invalid("seq", "must be at least 1"));
    }
    // Never moves back.
    let seq: Option<i32> = sqlx::query_scalar(
        "UPDATE chat_canvases cv SET reviewed_seq = GREATEST(cv.reviewed_seq, $1::int) \
         FROM chat_sessions c \
         WHERE cv.id = $2 AND c.id = cv.session_id AND c.workspace_id = $3 AND c.created_by = $4 AND NOT c.hidden \
           AND $1::int <= (SELECT max(seq) FROM chat_canvas_versions WHERE canvas_id = cv.id) \
         RETURNING cv.reviewed_seq",
    )
    .bind(req.seq)
    .bind(cv.id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("mark canvas reviewed", e))?;
    let seq =
        seq.ok_or_else(|| invalid("seq", format!("this document has no version {}", req.seq)))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "reviewed_seq": seq }),
    ))
}

/// Keeps a copy of a text canvas as it is now. The blob is keyed by its
/// content, so saving unchanged text returns the item it made.
async fn save_doc_to_library(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(&state, user, parse_uuid(&canvas_id, "canvasId")?, None).await?;
    if cv.kind != "text" {
        return Err(invalid(
            "canvasId",
            "only a text document can be saved as Markdown",
        ));
    }
    let body = current_body(&state, user, cv.id).await?;
    let item = keep_export(
        &state,
        user,
        &cv,
        ExportFile {
            detail: count_words(&body),
            data: body.into_bytes(),
            content_type: docs::LIBRARY_CONTENT_TYPE,
            filename: docs::library_filename(&cv.title),
            title: docs::library_title(&cv.title),
        },
    )
    .await?;
    Ok(json_response(StatusCode::CREATED, &item))
}

#[derive(Deserialize, Default)]
struct PromoteReq {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    replace: Option<bool>,
}

/// Publishes a text canvas's current version as a wiki page. It is the
/// person's own action, so the page goes live without an approval, and it is
/// a copy: later edits to the document don't move the page.
async fn promote_doc_to_wiki(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let cv = my_canvas(&state, user, parse_uuid(&canvas_id, "canvasId")?, None).await?;
    if cv.kind != "text" {
        return Err(invalid(
            "canvasId",
            "only a text document can be published to the wiki",
        ));
    }
    let text = current_body(&state, user, cv.id).await?;
    let bytes = to_bytes(body, MAX_JSON_BODY).await.map_err(|_| {
        ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Invalid,
            "request body too large",
        )
    })?;
    let req: PromoteReq = if bytes.iter().all(u8::is_ascii_whitespace) {
        PromoteReq::default()
    } else {
        serde_json::from_slice(&bytes).map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("invalid JSON body: {e}"),
            )
        })?
    };
    let requested = req.path.unwrap_or_default();
    let replace = req.replace.unwrap_or(false);
    let path = valid_note_path(&docs::wiki_path(&requested, &cv.title)).map_err(ApiError::from)?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM artifacts WHERE artifact_visible(audience, owner_user_id, $3::uuid) \
         AND workspace_id = $1 AND type = 'note' AND lower(path) = lower($2))",
    )
    .bind(user.workspace_id)
    .bind(&path)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| db_err("get note by path", e))?;
    if exists && !replace {
        return Err(ApiError::from(AppError::conflict(format!(
            "a wiki page called {path:?} already exists: choose another path, or replace it"
        ))));
    }
    let mode = if exists { MODE_REPLACE } else { MODE_CREATE };
    let page_body = docs::wiki_body(&text, &cv.title, &Utc::now().format("%Y-%m-%d").to_string());
    let (ws, uid, title) = (user.workspace_id, user.id, cv.title.clone());
    let res = run_local(move || async move {
        wiki_service(&state)
            .save_as_user(
                ws,
                uid,
                WikiSave {
                    path,
                    body: page_body,
                    mode: mode.to_owned(),
                    audience: "shared".to_owned(),
                    note: format!("Promoted from the Doc “{title}”"),
                    ..Default::default()
                },
            )
            .await
    })
    .await
    .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &json!({ "path": res.note.path.unwrap_or_default(), "created": res.created }),
    ))
}
