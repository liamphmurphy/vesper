//! Doc, design, slide and canvas-comment actions plus slide themes/starters (Go `docs.go`, `designs.go`, `slides.go`, `slide_themes.go`, `canvases.go`).
//!
//! Go file -> handler: `canvases.go` `SendChatCanvasComments`; `designs.go`
//! `DuplicateDesign`, `SaveDesign`, `ResolveDesignProposal`, `RenderDesign`;
//! `designs_export.go` `SaveDesignExportToLibrary`; `docs.go` `MarkDocReviewed`,
//! `SaveDocToLibrary`, `PromoteDocToWiki`; `slides.go` `ListSlideStarters`,
//! `DuplicateDeck`; `slides_export.go` `SaveDeckExportToLibrary`;
//! `slide_themes.go` the four theme handlers; `library_files.go` `keepExport`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::artifacts::{Service as ArtifactService, valid_note_path};
use vesper_knowledge::canvas::{Actor as CanvasActor, Service as CanvasService};
use vesper_knowledge::deck;
use vesper_knowledge::design;
use vesper_knowledge::designs::Decision as DesignDecision;
use vesper_knowledge::designs::worker::WorkerError;
use vesper_knowledge::docs;
use vesper_knowledge::slides::{MyCanvas, get_my_canvas};
use vesper_knowledge::wiki::{MODE_CREATE, MODE_REPLACE, Save as WikiSave, Service as WikiService};
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::Service as RunsService;
use vesper_runner::runs::attachments::{MAX_GENERATED_IMAGE_STORAGE_BYTES, chat_attachment_name};
use vesper_runner::runs::chat::{ChatContextRef, ChatMessageInput};
use vesper_runner::runs::files::{count_of, count_words, export_key};
use vesper_runner::runs::library::{MAX_LIBRARY_TITLE_RUNES, is_svg_document};
use vesper_runner::store::chat as q_chat;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

type Handled = Result<Response, ApiError>;

const ARTIFACT_BUCKET: &str = "artifacts";
const MAX_JSON_BODY: usize = 4 << 20;
/// Go `artifacts.MaxFileBytes`: an uploaded export is at most 25 MB.
const MAX_FILE_BYTES: usize = 25 << 20;
/// Go `maxSlideThemes`.
const MAX_SLIDE_THEMES: i64 = 100;
/// Go `libraryDiagramType`.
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
        .route("/api/v1/slide-starters", get(list_slide_starters))
        .route(
            "/api/v1/slide-themes",
            get(list_slide_themes).post(create_slide_theme),
        )
        .route(
            "/api/v1/slide-themes/{themeId}",
            patch(update_slide_theme).delete(delete_slide_theme),
        )
        .route("/api/v1/slides/{canvasId}/duplicate", post(duplicate_deck))
        .route(
            "/api/v1/slides/{canvasId}/library",
            post(save_deck_export_to_library),
        )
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

use crate::chat_ports::{designs_renderer, designs_service, slides_service};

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

/// Go `myDesign`/`myDeck`/`GetMyCanvas`: one of the person's canvases, and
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

/// Go `ownChat`: the chat in the person's workspace, and only if they made it.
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

/// Go `myCanvasOut`: the `MyCanvas` of a new canvas and its chat (no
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

/// Go `designVersionOut`.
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
// canvases.go: SendChatCanvasComments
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
// designs.go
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

/// Go `designProposalOut`.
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
// Library exports (`library_files.go` keepExport, `designs_export.go`,
// `slides_export.go`, `docs.go`)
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

/// Go `exportApp`: the app that owns a canvas kind.
fn export_app(canvas_kind: &str) -> &'static str {
    match canvas_kind {
        "deck" => "slides",
        "design" => "designs",
        _ => "docs",
    }
}

/// Go `toLibraryItem(exportRow(l, cv))`: an export as a listing shows it,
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

/// Go `keepExport`: stores a frozen copy of what an app exported, linked to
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
    let stored = q_chat::chat_generated_image_bytes(&state.pool, ws, user.id)
        .await
        .map_err(|e| db_err("library stored bytes", e))?
        .unwrap_or(0);
    let size = i64::try_from(f.data.len()).map_err(|_| invalid("file", "file too large"))?;
    if stored + size > MAX_GENERATED_IMAGE_STORAGE_BYTES {
        return Err(invalid(
            "file",
            "your Library is full (1 GB): remove items you no longer need",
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

/// Go `path.Ext`: from the last dot of the final element.
fn go_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if !name[i..].contains('/') => &name[i..],
        _ => "",
    }
}

/// The uploaded `file` part of a multipart form: its name and bytes (Go
/// `readForm`, which takes the part named `file` that has a file name).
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

/// Reads the single export file of a request, applying Go's checks in order:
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

/// Go `isPPTX`: whether `data` is a zip holding `ppt/presentation.xml`. Reads
/// the zip's central directory, which is all the entry names need.
fn is_pptx(data: &[u8]) -> bool {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CENTRAL: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    let u16_at = |b: &[u8], i: usize| {
        b.get(i..i + 2)
            .map(|s| usize::from(u16::from_le_bytes([s[0], s[1]])))
    };
    let u32_at = |b: &[u8], i: usize| {
        b.get(i..i + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
    };
    let lo = data.len().saturating_sub(22 + 65535);
    let Some(eocd) = data
        .windows(4)
        .rposition(|w| w == EOCD)
        .filter(|&i| i >= lo && i + 22 <= data.len())
    else {
        return false;
    };
    let (Some(count), Some(offset)) = (u16_at(data, eocd + 10), u32_at(data, eocd + 16)) else {
        return false;
    };
    let mut at = offset;
    for _ in 0..count {
        if data.get(at..at + 4) != Some(&CENTRAL) {
            return false;
        }
        let (Some(n), Some(m), Some(k)) = (
            u16_at(data, at + 28),
            u16_at(data, at + 30),
            u16_at(data, at + 32),
        ) else {
            return false;
        };
        let Some(name) = data.get(at + 46..at + 46 + n) else {
            return false;
        };
        if name == b"ppt/presentation.xml" {
            return true;
        }
        at += 46 + n + m + k;
    }
    false
}

/// Keeps a finished PDF or PowerPoint export of one of the caller's decks.
async fn save_deck_export_to_library(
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
        Some("deck"),
    )
    .await?;
    let (raw_name, data) = read_export_upload(&headers, body).await?;
    let (content_type, ext_out) = if data.starts_with(b"%PDF-") {
        ("application/pdf", ".pdf")
    } else if is_pptx(&data) {
        (
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ".pptx",
        )
    } else {
        return Err(invalid(
            "file",
            "only a PDF or PowerPoint export can be saved",
        ));
    };
    let (_, mut title) = export_title(&raw_name);
    if title.is_empty() {
        title = cv.title.clone();
    }
    let cur: Option<String> = sqlx::query_scalar(
        "SELECT v.body FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id \
         JOIN LATERAL (SELECT body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true \
         WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(cv.id)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| db_err("get user canvas", e))?;
    let detail = cur
        .and_then(|b| deck::parse(&b).ok())
        .map(|d| count_of(d.slides.len(), "slide"))
        .unwrap_or_default();
    let item = keep_export(
        &state,
        user,
        &cv,
        ExportFile {
            data,
            content_type,
            filename: format!("{title}{ext_out}"),
            title,
            detail,
        },
    )
    .await?;
    Ok(json_response(StatusCode::CREATED, &item))
}

// ---------------------------------------------------------------------------
// docs.go
// ---------------------------------------------------------------------------

/// Go `GetUserCanvas`: the canvas's current text, for the person's own canvas.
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
    // Go `MarkMyCanvasReviewed`: never moves back.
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

// ---------------------------------------------------------------------------
// slides.go: starters and duplicate; slide_themes.go
// ---------------------------------------------------------------------------

/// Go `deckCover`: the deck cut down to its first shown slide and the images
/// that slide uses, with the deck's slide count.
fn deck_cover(body: &str) -> (String, usize) {
    let Ok(mut d) = deck::parse(body) else {
        return (String::new(), 0);
    };
    if d.slides.is_empty() {
        return (String::new(), 0);
    }
    let n = d.slides.len();
    let first = d.slides.iter().position(|s| !s.hidden).unwrap_or(0);
    let first = d.slides.swap_remove(first);
    let mut assets = BTreeMap::new();
    for e in &first.elements {
        for x in std::iter::once(e).chain(e.elements.iter()) {
            if let Some(a) = d.assets.get(&x.asset) {
                assets.insert(x.asset.clone(), a.clone());
            }
        }
    }
    d.slides = vec![first];
    d.assets = assets;
    match d.encode() {
        Ok(out) => (out, n),
        Err(_) => (String::new(), n),
    }
}

/// The New deck chooser's catalogue. The decks are embedded fixtures.
async fn list_slide_starters() -> Handled {
    let mut out = Vec::with_capacity(deck::STARTERS.len());
    for st in deck::STARTERS {
        let d = deck::starter_deck(st.key).map_err(ApiError::from)?;
        let body = d.encode().map_err(ApiError::from)?;
        let (cover, n) = deck_cover(&body);
        out.push(json!({
            "key": st.key,
            "name": st.name,
            "description": st.description,
            "slide_count": n,
            "cover": cover,
        }));
    }
    Ok(json_response(StatusCode::OK, &json!({ "starters": out })))
}

async fn duplicate_deck(
    State(state): State<AppState>,
    ext: Extensions,
    Path(canvas_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let src = my_canvas(
        &state,
        user,
        parse_uuid(&canvas_id, "canvasId")?,
        Some("deck"),
    )
    .await?;
    let (cv, chat) = slides_service(&state)
        .duplicate(user.workspace_id, user.id, &src)
        .await
        .map_err(ApiError::from)?;
    Ok(json_response(
        StatusCode::CREATED,
        &my_canvas_out(&cv, &chat),
    ))
}

#[derive(Deserialize, Clone)]
struct ThemeFonts {
    heading: String,
    body: String,
}

#[derive(Deserialize, Clone)]
struct ThemeColors {
    background: String,
    text: String,
    heading: String,
    accent: String,
    accent2: String,
    muted: String,
    surface: String,
}

#[derive(Deserialize)]
struct CreateThemeReq {
    name: String,
    fonts: ThemeFonts,
    colors: ThemeColors,
}

#[derive(Deserialize)]
struct UpdateThemeReq {
    name: Option<String>,
    fonts: Option<ThemeFonts>,
    colors: Option<ThemeColors>,
}

/// Go `slideThemeErr`.
fn slide_theme_err(e: sqlx::Error) -> ApiError {
    if e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|c| c == "23505")
    {
        return ApiError::from(AppError::conflict_field(
            "name",
            "You already have a theme with that name",
        ));
    }
    if matches!(e, sqlx::Error::RowNotFound) {
        return not_found("not found");
    }
    db_err("slide theme", e)
}

/// Go `slideThemeOut`.
fn slide_theme_out(r: &sqlx::postgres::PgRow) -> Result<Value, ApiError> {
    let name: String = r.get("name");
    let fonts: Value = r.get("fonts");
    let colors: Value = r.get("colors");
    let th = deck::templates::saved_theme(
        &name,
        fonts.to_string().as_bytes(),
        colors.to_string().as_bytes(),
    )
    .map_err(ApiError::from)?;
    let font = |k: &str| th.fonts.get(k).cloned().unwrap_or_default();
    let color = |k: &str| th.colors.get(k).cloned().unwrap_or_default();
    Ok(json!({
        "id": r.get::<Uuid, _>("id"),
        "name": name,
        "updated_at": r.get::<DateTime<Utc>, _>("updated_at"),
        "fonts": { "heading": font("heading"), "body": font("body") },
        "colors": {
            "background": color("background"),
            "text": color("text"),
            "heading": color("heading"),
            "accent": color("accent"),
            "accent2": color("accent2"),
            "muted": color("muted"),
            "surface": color("surface"),
        },
    }))
}

/// Go `slideThemeIn`: validates a theme and encodes its fonts and colours for
/// storage.
fn slide_theme_in(
    name: &str,
    f: &ThemeFonts,
    c: &ThemeColors,
) -> Result<(String, Value, Value), ApiError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("name", "give the theme a name"));
    }
    if deck::templates::theme_preset(&name.to_lowercase()).is_some() {
        return Err(ApiError::from(AppError::conflict_field(
            "name",
            format!("{name} is a built-in theme; pick another name"),
        )));
    }
    let mut t = deck::Theme {
        name: name.to_owned(),
        fonts: BTreeMap::from([
            ("heading".to_owned(), f.heading.clone()),
            ("body".to_owned(), f.body.clone()),
        ]),
        colors: BTreeMap::from([
            ("background".to_owned(), c.background.clone()),
            ("text".to_owned(), c.text.clone()),
            ("heading".to_owned(), c.heading.clone()),
            ("accent".to_owned(), c.accent.clone()),
            ("accent2".to_owned(), c.accent2.clone()),
            ("muted".to_owned(), c.muted.clone()),
            ("surface".to_owned(), c.surface.clone()),
        ]),
    };
    if let Err(e) = t.validate() {
        return Err(match e {
            AppError::Invalid { message, .. } => invalid("theme", message),
            other => ApiError::from(other),
        });
    }
    let fonts = serde_json::to_value(&t.fonts).map_err(|e| ApiError::internal("theme fonts", e))?;
    let colors =
        serde_json::to_value(&t.colors).map_err(|e| ApiError::internal("theme colors", e))?;
    Ok((t.name, fonts, colors))
}

async fn list_slide_themes(State(state): State<AppState>, ext: Extensions) -> Handled {
    let user = acting_user(&ext)?;
    let rows = sqlx::query(
        "SELECT id, name, fonts, colors, updated_at FROM deck_themes \
         WHERE workspace_id = $1 AND user_id = $2 ORDER BY lower(name), id",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| db_err("list deck themes", e))?;
    let themes = rows
        .iter()
        .map(slide_theme_out)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json_response(StatusCode::OK, &json!({ "themes": themes })))
}

async fn create_slide_theme(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let user = acting_user(&ext)?;
    let req: CreateThemeReq = decode_json(body).await?;
    let (name, fonts, colors) = slide_theme_in(&req.name, &req.fonts, &req.colors)?;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM deck_themes WHERE workspace_id = $1 AND user_id = $2",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(|e| db_err("count deck themes", e))?;
    if n >= MAX_SLIDE_THEMES {
        return Err(invalid(
            "name",
            format!("you can keep at most {MAX_SLIDE_THEMES} themes; delete one first"),
        ));
    }
    let row = sqlx::query(
        "INSERT INTO deck_themes (workspace_id, user_id, name, fonts, colors) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id, name, fonts, colors, updated_at",
    )
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&name)
    .bind(&fonts)
    .bind(&colors)
    .fetch_one(&state.pool)
    .await
    .map_err(slide_theme_err)?;
    Ok(json_response(StatusCode::CREATED, &slide_theme_out(&row)?))
}

async fn update_slide_theme(
    State(state): State<AppState>,
    ext: Extensions,
    Path(theme_id): Path<String>,
    body: Body,
) -> Handled {
    let user = acting_user(&ext)?;
    let tid = parse_uuid(&theme_id, "themeId")?;
    let req: UpdateThemeReq = decode_json(body).await?;
    let cur = sqlx::query(
        "SELECT id, name, fonts, colors, updated_at FROM deck_themes \
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(tid)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_one(&state.pool)
    .await
    .map_err(slide_theme_err)?;
    let was = slide_theme_out(&cur)?;
    let from_was = |k: &str, f: &str| was[k][f].as_str().unwrap_or_default().to_owned();
    let fonts = req.fonts.unwrap_or_else(|| ThemeFonts {
        heading: from_was("fonts", "heading"),
        body: from_was("fonts", "body"),
    });
    let colors = req.colors.unwrap_or_else(|| ThemeColors {
        background: from_was("colors", "background"),
        text: from_was("colors", "text"),
        heading: from_was("colors", "heading"),
        accent: from_was("colors", "accent"),
        accent2: from_was("colors", "accent2"),
        muted: from_was("colors", "muted"),
        surface: from_was("colors", "surface"),
    });
    let name = req
        .name
        .unwrap_or_else(|| was["name"].as_str().unwrap_or_default().to_owned());
    let (name, fonts, colors) = slide_theme_in(&name, &fonts, &colors)?;
    let row = sqlx::query(
        "UPDATE deck_themes SET name = $4, fonts = $5, colors = $6, updated_at = now() \
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3 \
         RETURNING id, name, fonts, colors, updated_at",
    )
    .bind(tid)
    .bind(user.workspace_id)
    .bind(user.id)
    .bind(&name)
    .bind(&fonts)
    .bind(&colors)
    .fetch_one(&state.pool)
    .await
    .map_err(slide_theme_err)?;
    Ok(json_response(StatusCode::OK, &slide_theme_out(&row)?))
}

async fn delete_slide_theme(
    State(state): State<AppState>,
    ext: Extensions,
    Path(theme_id): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let tid = parse_uuid(&theme_id, "themeId")?;
    let n =
        sqlx::query("DELETE FROM deck_themes WHERE id = $1 AND workspace_id = $2 AND user_id = $3")
            .bind(tid)
            .bind(user.workspace_id)
            .bind(user.id)
            .execute(&state.pool)
            .await
            .map_err(|e| db_err("delete deck theme", e))?
            .rows_affected();
    if n == 0 {
        return Err(not_found("not found"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
