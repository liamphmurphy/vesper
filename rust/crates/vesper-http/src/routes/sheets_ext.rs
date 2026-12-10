//! Sheet bindings, range, smart import, feeds, charts and pivots
//! (Go `server/internal/httpapi/sheets_data.go`).
//!
//! Every handler resolves the workbook through the sheets service, which
//! scopes by workspace and owning user (a foreign workbook is a 404), as Go does.
//! `POST .../feeds/{fid}/run` needs the HTTP Client's saved-request runner and
//! local auto-categorization needs a local model; neither is wired into
//! `AppState` yet, so the first answers 409 "HTTP Client service is not
//! configured" and the second is skipped (see `vesper_knowledge::sheets::ports`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use vesper_knowledge::artifacts::Service as ArtifactService;
use vesper_knowledge::sheets::{
    BaseCellEdit, BindBaseInput, CreateChartInput, CreateFeedInput, ImportSmartFileInput,
    PivotQueryInput, Service as SheetsService, UpdateChartInput, UpdateFeedInput,
};
use vesper_knowledge::wiki::Service as WikiService;
use vesper_proto::error::ErrorCode;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

const MAX_JSON_BODY: usize = 1 << 20;
const MAX_PUSH_BODY: usize = 2 << 20;
const MAX_IMPORT_BODY: usize = 16 << 20;
const ARTIFACT_BUCKET: &str = "artifacts";

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/sheets/{id}/bindings",
            get(list_bindings).post(bind_base),
        )
        .route("/api/v1/sheets/{id}/bindings/{bid}", delete(delete_binding))
        .route(
            "/api/v1/sheets/{id}/bindings/{bid}/sync",
            post(sync_binding),
        )
        .route(
            "/api/v1/sheets/{id}/bindings/{bid}/push",
            post(push_binding),
        )
        .route("/api/v1/sheets/{id}/range", get(query_range))
        .route("/api/v1/sheets/{id}/import-smart", post(import_smart))
        .route(
            "/api/v1/sheets/{id}/feeds",
            get(list_feeds).post(create_feed),
        )
        .route(
            "/api/v1/sheets/{id}/feeds/{fid}",
            patch(update_feed).delete(delete_feed),
        )
        .route("/api/v1/sheets/{id}/feeds/{fid}/run", post(run_feed))
        .route(
            "/api/v1/sheets/{id}/charts",
            get(list_charts).post(create_chart),
        )
        .route(
            "/api/v1/sheets/{id}/charts/{cid}",
            patch(update_chart).delete(delete_chart),
        )
        .route("/api/v1/sheets/{id}/charts/{cid}/data", get(chart_data))
        .route("/api/v1/sheets/{id}/pivot", post(pivot))
}

/// Runs a `!Send` service future on a blocking thread, carrying the request's
/// knowledge viewer across (a task-local).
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

/// Mirrors Go `sheetsDataService`: the Knowledge wiki is attached for Base bindings.
fn sheets_service(state: &AppState) -> SheetsService {
    let artifacts = ArtifactService {
        pool: state.pool.clone(),
        blobs: Some(Arc::clone(&state.blobs)),
        bucket: ARTIFACT_BUCKET.to_owned(),
    };
    let mut svc = SheetsService::new(state.pool.clone());
    svc.wiki = Some(WikiService::new(state.pool.clone(), artifacts));
    svc.http_client = Some(Arc::new(super::customapps::httpclient::SheetsFeedRunner(
        super::customapps::httpclient::Service::new(state.pool.clone()),
    )));
    svc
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

/// Go answers any decode failure with `invalid JSON` on field `body`.
async fn decode_json<T: serde::de::DeserializeOwned>(
    body: Body,
    limit: usize,
) -> Result<T, ApiError> {
    let invalid = || {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "invalid JSON",
            "body",
        )
    };
    let bytes = to_bytes(body, limit).await.map_err(|_| invalid())?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

#[derive(Clone, Copy)]
struct Actor {
    workspace_id: Uuid,
    id: Uuid,
}

fn actor(ext: &Extensions) -> Result<Actor, ApiError> {
    let u = acting_user(ext)?;
    Ok(Actor {
        workspace_id: u.workspace_id,
        id: u.id,
    })
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

// --- Live Knowledge Base bindings -------------------------------------------

/// Go `GET /api/v1/sheets/{id}/bindings` -> `{"bindings": [...]}`.
async fn list_bindings(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let svc = sheets_service(&state);
    let items =
        run_local(move || async move { svc.list_base_bindings(u.workspace_id, u.id, id).await })
            .await?;
    Ok(json_response(StatusCode::OK, &json!({ "bindings": items })))
}

/// Go `POST /api/v1/sheets/{id}/bindings` -> 201 `BindBaseResult`.
async fn bind_base(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: BindBaseInput = decode_json(body, MAX_JSON_BODY).await?;
    let svc = sheets_service(&state);
    let res =
        run_local(move || async move { svc.bind_base(u.workspace_id, u.id, id, input).await })
            .await?;
    Ok(json_response(StatusCode::CREATED, &res))
}

/// Go `DELETE /api/v1/sheets/{id}/bindings/{bid}` -> 204.
async fn delete_binding(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let bid = parse_uuid(&bid, "bid")?;
    let svc = sheets_service(&state);
    run_local(move || async move { svc.delete_base_binding(u.workspace_id, u.id, id, bid).await })
        .await?;
    Ok(no_content())
}

/// Go `POST /api/v1/sheets/{id}/bindings/{bid}/sync` -> 200 `BindBaseResult`.
async fn sync_binding(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let bid = parse_uuid(&bid, "bid")?;
    let svc = sheets_service(&state);
    let res =
        run_local(
            move || async move { svc.sync_base_binding(u.workspace_id, u.id, id, bid).await },
        )
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}

#[derive(Deserialize)]
struct PushReq {
    #[serde(default)]
    sheet_name: String,
    #[serde(default)]
    edits: Vec<BaseCellEdit>,
}

/// Go `POST /api/v1/sheets/{id}/bindings/{bid}/push` -> 200 `PushBaseEditsResult`.
/// An empty `sheet_name` defaults to the binding's sheet (404 if absent).
async fn push_binding(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, bid)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let bid = parse_uuid(&bid, "bid")?;
    let req: PushReq = decode_json(body, MAX_PUSH_BODY).await?;
    let svc = sheets_service(&state);
    let res = run_local(move || async move {
        let mut sheet_name = req.sheet_name.trim().to_owned();
        if sheet_name.is_empty() {
            let bindings = svc.list_base_bindings(u.workspace_id, u.id, id).await?;
            if let Some(b) = bindings.iter().find(|b| b.id == bid) {
                sheet_name = b.sheet_name.clone();
            }
            if sheet_name.is_empty() {
                return Err(vesper_core::error::AppError::NotFound);
            }
        }
        svc.push_base_cell_edits(u.workspace_id, u.id, id, &sheet_name, &req.edits)
            .await
    })
    .await?;
    Ok(json_response(StatusCode::OK, &res))
}

// --- Range ---------------------------------------------------------------------

/// Go `GET /api/v1/sheets/{id}/range?sheet=&range=` -> 200 `SheetRangeResult`.
async fn query_range(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let svc = sheets_service(&state);
    let sheet = q.get("sheet").cloned().unwrap_or_default();
    let range = q.get("range").cloned().unwrap_or_default();
    let res = run_local(move || async move {
        svc.query_sheet_range(u.workspace_id, u.id, id, &sheet, &range)
            .await
    })
    .await?;
    Ok(json_response(StatusCode::OK, &res))
}

// --- Smart import ----------------------------------------------------------------

/// Go `POST /api/v1/sheets/{id}/import-smart` -> 200 `SmartImportResult`.
async fn import_smart(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: ImportSmartFileInput = decode_json(body, MAX_IMPORT_BODY).await?;
    let svc = sheets_service(&state);
    let res =
        run_local(
            move || async move { svc.import_smart_file(u.workspace_id, u.id, id, input).await },
        )
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}

// --- Feeds -------------------------------------------------------------------------

/// Go `GET .../feeds` -> `{"feeds": [...]}`.
async fn list_feeds(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let items = sheets_service(&state)
        .list_feeds(u.workspace_id, u.id, id)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "feeds": items })))
}

/// Go `POST .../feeds` -> 201 `DataFeed`.
async fn create_feed(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: CreateFeedInput = decode_json(body, MAX_JSON_BODY).await?;
    let feed = sheets_service(&state)
        .create_feed(u.workspace_id, u.id, id, input)
        .await?;
    Ok(json_response(StatusCode::CREATED, &feed))
}

/// Go `PATCH .../feeds/{fid}` -> 200 `DataFeed`.
async fn update_feed(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let fid = parse_uuid(&fid, "fid")?;
    let input: UpdateFeedInput = decode_json(body, MAX_JSON_BODY).await?;
    let feed = sheets_service(&state)
        .update_feed(u.workspace_id, u.id, id, fid, input)
        .await?;
    Ok(json_response(StatusCode::OK, &feed))
}

/// Go `DELETE .../feeds/{fid}` -> 204.
async fn delete_feed(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let fid = parse_uuid(&fid, "fid")?;
    sheets_service(&state)
        .delete_feed(u.workspace_id, u.id, id, fid)
        .await?;
    Ok(no_content())
}

/// Go `POST .../feeds/{fid}/run` -> 200 `RunFeedResult` (409 until the HTTP
/// Client runner is wired into the Rust server).
async fn run_feed(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, fid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let fid = parse_uuid(&fid, "fid")?;
    let svc = sheets_service(&state);
    let res =
        run_local(move || async move { svc.run_http_feed(u.workspace_id, u.id, id, fid).await })
            .await?;
    Ok(json_response(StatusCode::OK, &res))
}

// --- Charts ---------------------------------------------------------------------------

/// Go `GET .../charts` -> `{"charts": [...]}`.
async fn list_charts(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let items = sheets_service(&state)
        .list_charts(u.workspace_id, u.id, id)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "charts": items })))
}

/// Go `POST .../charts` -> 201 `SheetChart`.
async fn create_chart(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: CreateChartInput = decode_json(body, MAX_JSON_BODY).await?;
    let chart = sheets_service(&state)
        .create_chart(u.workspace_id, u.id, id, input)
        .await?;
    Ok(json_response(StatusCode::CREATED, &chart))
}

/// Go `PATCH .../charts/{cid}` -> 200 `SheetChart`.
async fn update_chart(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&cid, "cid")?;
    let input: UpdateChartInput = decode_json(body, MAX_JSON_BODY).await?;
    let chart = sheets_service(&state)
        .update_chart(u.workspace_id, u.id, id, cid, input)
        .await?;
    Ok(json_response(StatusCode::OK, &chart))
}

/// Go `DELETE .../charts/{cid}` -> 204.
async fn delete_chart(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&cid, "cid")?;
    sheets_service(&state)
        .delete_chart(u.workspace_id, u.id, id, cid)
        .await?;
    Ok(no_content())
}

/// Go `GET .../charts/{cid}/data` -> 200 `EvaluatedChart`.
async fn chart_data(
    State(state): State<AppState>,
    ext: Extensions,
    Path((id, cid)): Path<(String, String)>,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let cid = parse_uuid(&cid, "cid")?;
    let data = sheets_service(&state)
        .evaluate_chart(u.workspace_id, u.id, id, cid)
        .await?;
    Ok(json_response(StatusCode::OK, &data))
}

// --- Pivot ------------------------------------------------------------------------------

/// Go `POST .../pivot` -> 200 `PivotResult`.
async fn pivot(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = actor(&ext)?;
    let id = parse_uuid(&id, "id")?;
    let input: PivotQueryInput = decode_json(body, MAX_JSON_BODY).await?;
    let res = sheets_service(&state)
        .query_pivot(u.workspace_id, u.id, id, input)
        .await?;
    Ok(json_response(StatusCode::OK, &res))
}
