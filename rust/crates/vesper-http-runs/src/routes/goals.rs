//! Goal mode HTTP API routes: contract drafting, starting/pausing/resuming/rewinding
//! persistent verifier-driven Goal runs, Needs You resolution, and proposal dismissal.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::runs::goal_wakes::WispCreateInput;
use vesper_runner::runs::goals::{GoalRunCreateInput, ResolveGoalPauseInput};
use vesper_runner::store::goals as qg;

use crate::error::{ApiError, json_response};
use crate::{AppState, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[
    ("GET", "/chats/{id}/goal"),
    ("GET", "/chats/{id}/tasks"),
    ("POST", "/chats/{id}/goals"),
    ("POST", "/chats/{id}/goals/draft"),
    ("PUT", "/chats/{id}/goal-settings"),
    ("GET", "/goals/active-chats"),
    ("POST", "/goals/{goal_id}/pause"),
    ("POST", "/goals/{goal_id}/continue"),
    ("POST", "/goals/{goal_id}/stop"),
    ("POST", "/goals/{goal_id}/accept-done"),
    ("POST", "/goals/{goal_id}/steer"),
    ("POST", "/goals/{goal_id}/resolve-pause"),
    ("POST", "/goals/{goal_id}/rewind"),
    ("GET", "/persona-tasks"),
    ("POST", "/persona-tasks"),
    ("PUT", "/persona-tasks/{id}"),
    ("PUT", "/persona-tasks/{id}/placement"),
    ("POST", "/persona-tasks/{id}/contract"),
    ("POST", "/persona-tasks/drafts/{id}/release"),
    ("POST", "/persona-tasks/draft"),
    ("GET", "/persona-tasks/drafts/{id}"),
    ("GET", "/persona-tasks/settings"),
    ("PUT", "/persona-tasks/settings"),
    ("POST", "/goals/{goal_id}/sleep"),
    ("POST", "/goals/{goal_id}/wake"),
    ("POST", "/goal-proposals/{proposal_id}/dismiss"),
];

const MAX_JSON_BODY: usize = 256 * 1024;

type Handled = Result<Response, ApiError>;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/chats/{id}/goal", get(get_chat_goal_state))
        .route("/api/v1/chats/{id}/tasks", get(list_stream_tasks))
        .route("/api/v1/chats/{id}/goals", post(create_chat_goal))
        .route("/api/v1/chats/{id}/goals/draft", post(draft_chat_goal))
        .route(
            "/api/v1/chats/{id}/goal-settings",
            put(update_chat_goal_settings),
        )
        .route("/api/v1/goals/active-chats", get(list_active_goal_chats))
        .route("/api/v1/goals/{goal_id}/pause", post(pause_goal))
        .route("/api/v1/goals/{goal_id}/continue", post(continue_goal))
        .route("/api/v1/goals/{goal_id}/stop", post(stop_goal))
        .route(
            "/api/v1/goals/{goal_id}/accept-done",
            post(accept_goal_done),
        )
        .route("/api/v1/goals/{goal_id}/steer", post(steer_goal))
        .route(
            "/api/v1/goals/{goal_id}/resolve-pause",
            post(resolve_goal_pause),
        )
        .route("/api/v1/goals/{goal_id}/rewind", post(rewind_goal))
        .route("/api/v1/persona-tasks/{id}", put(edit_wisp))
        .route(
            "/api/v1/persona-tasks/{id}/placement",
            axum::routing::put(edit_placement),
        )
        .route(
            "/api/v1/persona-tasks/{id}/contract",
            post(approve_contract),
        )
        .route(
            "/api/v1/persona-tasks/drafts/{id}/release",
            post(decide_release),
        )
        .route("/api/v1/persona-tasks/draft", post(draft_wisp))
        .route("/api/v1/persona-tasks/drafts/{id}", get(get_wisp_draft))
        .route(
            "/api/v1/persona-tasks",
            get(list_persona_tasks).post(create_wisp),
        )
        .route(
            "/api/v1/persona-tasks/settings",
            get(get_wisp_settings).put(update_wisp_settings),
        )
        .route("/api/v1/goals/{goal_id}/sleep", post(sleep_goal))
        .route("/api/v1/goals/{goal_id}/wake", post(wake_goal))
        .route(
            "/api/v1/goal-proposals/{proposal_id}/dismiss",
            post(dismiss_goal_proposal),
        )
}

async fn read_json<T: for<'de> Deserialize<'de>>(body: Body) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

async fn read_optional_json<T: Default + for<'de> Deserialize<'de>>(
    body: Body,
) -> Result<T, ApiError> {
    let bytes = to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, ErrorCode::Invalid, "invalid body"))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            format!("invalid JSON: {e}"),
            "body",
        )
    })
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| {
        ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must be a UUID",
            field,
        )
    })
}

// Chat goals retain the workspace's normal sharing rules. A Wisp runs
// under its creator's consent even if a teammate knows its goal ID.
async fn owned_goal_id(
    pool: &sqlx::PgPool,
    workspace: Uuid,
    actor: Uuid,
    raw: &str,
) -> Result<Uuid, ApiError> {
    let id = parse_uuid(raw, "goal_id")?;
    sqlx::query_scalar(
        "SELECT g.id FROM goal_runs g JOIN chat_sessions c ON c.id=g.chat_id
         WHERE g.id=$1 AND g.workspace_id=$2 AND ((g.lifetime <> 'standing' AND g.surface <> 'wisp') OR c.created_by=$3)",
    )
    .bind(id)
    .bind(workspace)
    .bind(actor)
    .fetch_optional(pool)
    .await
    .map_err(|e| ApiError::internal("check goal owner", e))?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "goal not found"))
}

async fn get_chat_goal_state(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let mut bundle = state
        .runs
        .get_goal_state_for_chat(u.workspace_id, chat_id)
        .await?;
    let pinned: Vec<_> = state
        .node_leases
        .connected_nodes(u.workspace_id)
        .into_iter()
        .filter(|n| n.pinned_chat_id.is_some())
        .map(|n| n.node_id)
        .collect();
    for proposal in &mut bundle.proposals {
        if let Some(nodes) = proposal
            .draft_contract
            .get_mut("runner_choices")
            .and_then(serde_json::Value::as_array_mut)
        {
            nodes.retain(|n| !pinned.iter().any(|id| n["id"] == *id));
        }
    }
    Ok(json_response(StatusCode::OK, &bundle))
}

async fn create_chat_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let input: GoalRunCreateInput = read_json(body).await?;
    if input
        .standing
        .lifetime
        .as_deref()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("standing"))
        || matches!(
            input.standing.surface.as_deref(),
            Some("persona_task" | "wisp")
        )
    {
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id=$1 AND workspace_id=$2 AND created_by=$3)",
        )
        .bind(chat_id)
        .bind(u.workspace_id)
        .bind(u.id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| ApiError::internal("check Wisp chat owner", e))?;
        if !owned {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "chat not found",
            ));
        }
    }
    let bundle = state
        .runs
        .create_and_start_goal_run(u.workspace_id, chat_id, input)
        .await?;
    Ok(json_response(StatusCode::CREATED, &bundle))
}

#[derive(Deserialize)]
struct DraftGoalReq {
    message: String,
}

async fn draft_chat_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: DraftGoalReq = read_json(body).await?;
    let draft = state
        .runs
        .draft_goal_criteria(u.workspace_id, chat_id, &req.message)
        .await?;
    Ok(json_response(StatusCode::OK, &draft))
}

#[derive(Deserialize)]
struct GoalSettingsReq {
    suppress_goal_suggestions: bool,
}

async fn update_chat_goal_settings(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let chat_id = parse_uuid(&id, "id")?;
    let req: GoalSettingsReq = read_json(body).await?;
    let suppressed = state
        .runs
        .set_goal_suggestions_suppressed(u.workspace_id, chat_id, req.suppress_goal_suggestions)
        .await?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "suppress_goal_suggestions": suppressed }),
    ))
}

async fn list_active_goal_chats(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let chat_ids = qg::list_active_goal_chat_ids(&state.pool, u.workspace_id)
        .await
        .map_err(|e| ApiError::internal("list active goal chats", e))?;
    Ok(json_response(
        StatusCode::OK,
        &json!({ "chat_ids": chat_ids }),
    ))
}

async fn pause_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let goal = state.runs.pause_goal_run(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct ContinueGoalReq {
    #[serde(default)]
    edited_brief: Option<String>,
}

async fn continue_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let req: ContinueGoalReq = read_optional_json(body).await?;
    let goal = state
        .runs
        .continue_goal_run(u.workspace_id, id, req.edited_brief.as_deref())
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn stop_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let goal = state.runs.stop_goal_run(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn accept_goal_done(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let goal = state.runs.accept_goal_as_done(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Deserialize)]
struct SteerGoalReq {
    note: String,
}

async fn steer_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let req: SteerGoalReq = read_json(body).await?;
    let goal = state
        .runs
        .steer_goal_run(u.workspace_id, id, &req.note)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

async fn resolve_goal_pause(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let req: ResolveGoalPauseInput = read_json(body).await?;
    let goal = state
        .runs
        .resolve_goal_pause(u.workspace_id, id, req)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Deserialize)]
struct RewindGoalReq {
    iteration_num: i32,
}

async fn rewind_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let req: RewindGoalReq = read_json(body).await?;
    let goal = state
        .runs
        .rewind_goal_run(u.workspace_id, id, req.iteration_num)
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct DismissProposalReq {
    #[serde(default)]
    suppress_future: bool,
}

async fn dismiss_goal_proposal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(proposal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = parse_uuid(&proposal_id, "proposal_id")?;
    let req: DismissProposalReq = read_optional_json(body).await?;
    let prop = state
        .runs
        .dismiss_goal_proposal(u.workspace_id, id, req.suppress_future)
        .await?;
    Ok(json_response(StatusCode::OK, &prop))
}

#[derive(Default, Deserialize)]
struct ListWispsQuery {
    #[serde(default)]
    include_finished: bool,
}

async fn list_persona_tasks(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<ListWispsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let tasks = state
        .runs
        .list_standing_goals(u.workspace_id, u.id, q.include_finished)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "tasks": tasks })))
}

async fn list_stream_tasks(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    Query(q): Query<ListWispsQuery>,
) -> Handled {
    let u = acting_user(&ext)?;
    let stream_id = parse_uuid(&id, "id")?;
    let tasks = state
        .runs
        .list_stream_tasks(u.workspace_id, u.id, stream_id, q.include_finished)
        .await?;
    Ok(json_response(StatusCode::OK, &json!({ "tasks": tasks })))
}

async fn create_wisp(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let u = acting_user(&ext)?;
    let input: WispCreateInput = read_json(body).await?;
    let bundle = state.runs.create_wisp(u.workspace_id, u.id, input).await?;
    Ok(json_response(StatusCode::CREATED, &bundle))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContractDecision {
    proposal_id: Uuid,
}

async fn edit_wisp(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let updated = state
        .runs
        .edit_wisp(
            u.workspace_id,
            u.id,
            parse_uuid(&id, "id")?,
            read_json(body).await?,
        )
        .await?;
    Ok(json_response(StatusCode::OK, &updated))
}

async fn edit_placement(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let view = state
        .runs
        .edit_wisp_placement(
            u.workspace_id,
            u.id,
            parse_uuid(&id, "id")?,
            read_json(body).await?,
        )
        .await?;
    Ok(json_response(StatusCode::OK, &view))
}

async fn approve_contract(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: ContractDecision = read_json(body).await?;
    let goal = state
        .runs
        .approve_wisp_contract_update(
            u.workspace_id,
            u.id,
            parse_uuid(&id, "id")?,
            req.proposal_id,
        )
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseDecision {
    undo: bool,
}

async fn decide_release(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let req: ReleaseDecision = read_json(body).await?;
    let draft = state
        .runs
        .decide_auto_release(u.workspace_id, u.id, parse_uuid(&id, "id")?, req.undo)
        .await?;
    Ok(json_response(StatusCode::OK, &draft))
}

async fn draft_wisp(State(state): State<AppState>, ext: Extensions, body: Body) -> Handled {
    let u = acting_user(&ext)?;
    let draft = state
        .runs
        .draft_wisp(u.workspace_id, u.id, read_json(body).await?)
        .await?;
    Ok(json_response(StatusCode::ACCEPTED, &draft))
}

async fn get_wisp_draft(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<Uuid>,
) -> Handled {
    let u = acting_user(&ext)?;
    let draft = state.runs.wisp_draft(u.workspace_id, u.id, id).await?;
    Ok(json_response(StatusCode::OK, &draft))
}

async fn get_wisp_settings(State(state): State<AppState>, ext: Extensions) -> Handled {
    let u = acting_user(&ext)?;
    let settings = state.runs.wisp_settings(u.workspace_id, u.id).await?;
    Ok(json_response(StatusCode::OK, &settings))
}

// An untagged struct variant only accepts an object, so positional arrays are rejected.
#[derive(Deserialize)]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "a Wisp settings object with enabled and revision"
)]
enum UpdateWispSettingsReq {
    Settings {
        enabled: bool,
        revision: i64,
        #[serde(default)]
        auto_release: bool,
    },
}

async fn update_wisp_settings(
    State(state): State<AppState>,
    ext: Extensions,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let UpdateWispSettingsReq::Settings {
        enabled,
        revision,
        auto_release,
    } = read_json(body).await?;
    let settings = state
        .runs
        .set_wisp_permissions(u.workspace_id, u.id, enabled, revision, auto_release)
        .await?;
    Ok(json_response(StatusCode::OK, &settings))
}

async fn sleep_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let goal = state.runs.sleep_goal(u.workspace_id, id).await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[derive(Default, Deserialize)]
struct WakeGoalReq {
    #[serde(default)]
    run_now: bool,
    #[serde(default)]
    note: Option<String>,
}

async fn wake_goal(
    State(state): State<AppState>,
    ext: Extensions,
    Path(goal_id): Path<String>,
    body: Body,
) -> Handled {
    let u = acting_user(&ext)?;
    let id = owned_goal_id(&state.pool, u.workspace_id, u.id, &goal_id).await?;
    let req: WakeGoalReq = read_optional_json(body).await?;
    let goal = state
        .runs
        .wake_goal_now(u.workspace_id, id, req.run_now, req.note.as_deref())
        .await?;
    Ok(json_response(StatusCode::OK, &goal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{Request, header};
    use std::sync::Arc;
    use tower::ServiceExt as _;
    use vesper_core::{auth, blob};
    use vesper_realtime::hub::Hub;

    const SETTINGS_PATH: &str = "/api/v1/persona-tasks/settings";

    fn settings_app(pool: sqlx::PgPool, blob_dir: &std::path::Path) -> Router {
        let blobs = Arc::new(blob::Store::with_dir(blob_dir, Vec::new()));
        let state = AppState::new(pool, Hub::new(), blobs, "test");
        crate::assemble(state, router(), Vec::new())
    }

    #[tokio::test]
    async fn wisp_settings_rejects_unsigned_requests() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = settings_app(pool, dir.path());

        for (method, path) in [
            ("GET", SETTINGS_PATH),
            ("PUT", SETTINGS_PATH),
            ("POST", "/api/v1/persona-tasks/draft"),
            (
                "GET",
                "/api/v1/persona-tasks/drafts/00000000-0000-0000-0000-000000000000",
            ),
        ] {
            let req = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn wisp_settings_update_requires_exact_fields() {
        for payload in [
            r#"{"enabled":true,"revision":0,"auto_release":1}"#,
            r#"{"enabled":true,"revision":0,"user_id":"another-user"}"#,
            r#"{"enabled":true,"revision":0,"workspace_id":"another-workspace"}"#,
            r#"{"enabled":true,"revision":0,"extra":null}"#,
            r#"{"enabled":true,"enabled":false,"revision":0}"#,
            r#"{"enabled":true}"#,
            r#"{"revision":0}"#,
            r#"{"enabled":true,"revision":"0"}"#,
            r#"[true,0]"#,
        ] {
            let result = read_json::<UpdateWispSettingsReq>(Body::from(payload)).await;
            assert!(
                matches!(result, Err(ref e) if e.status == StatusCode::BAD_REQUEST),
                "{payload}"
            );
        }

        let UpdateWispSettingsReq::Settings {
            enabled, revision, ..
        } = read_json(Body::from(r#"{"enabled":false,"revision":2147483648}"#))
            .await
            .unwrap();
        assert!(!enabled);
        assert_eq!(revision, 2_147_483_648);
    }

    #[tokio::test]
    async fn wisp_settings_updates_and_recovers_from_a_stale_revision() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(&db.pool, &Default::default(), auth::hash_password)
            .await
            .unwrap();
        let token = crate::session::new_session(&db.pool).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = settings_app(db.pool.clone(), dir.path());
        let request = async |method: &str, payload: Body| {
            let req = Request::builder()
                .method(method)
                .uri(SETTINGS_PATH)
                .header(header::COOKIE, format!("{}={token}", auth::SESSION_COOKIE))
                .header(header::CONTENT_TYPE, "application/json")
                .body(payload)
                .unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = to_bytes(resp.into_body(), MAX_JSON_BODY).await.unwrap();
            (
                status,
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            )
        };

        let (status, initial) = request("GET", Body::empty()).await;
        assert_eq!(status, StatusCode::OK);
        let revision = initial["revision"].as_i64().unwrap();
        assert_eq!(
            initial,
            json!({"enabled": false, "auto_release": false, "revision": revision})
        );

        let enable = json!({"enabled": true, "revision": revision}).to_string();
        let (status, updated) = request("PUT", Body::from(enable)).await;
        assert_eq!(status, StatusCode::OK);
        let updated_revision = updated["revision"].as_i64().unwrap();
        assert!(updated_revision > revision);
        assert_eq!(
            updated,
            json!({"enabled": true, "auto_release": false, "revision": updated_revision})
        );

        let stale = json!({"enabled": false, "revision": revision}).to_string();
        let (status, _) = request("PUT", Body::from(stale)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, current) = request("GET", Body::empty()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(current, updated);

        let disable = json!({"enabled": false, "revision": updated_revision}).to_string();
        let (status, disabled) = request("PUT", Body::from(disable)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(disabled["enabled"], false);
        assert_eq!(disabled["auto_release"], false);
        assert!(disabled["revision"].as_i64().unwrap() > updated_revision);

        // Another member's opt-in must not allow this session to wake their Wisp.
        let (peer, ws): (Uuid, Uuid) = sqlx::query_as(
            "INSERT INTO users (workspace_id,name,email,initials,role_title,password_hash)
             SELECT workspace_id,'Peer','peer@example.test','P','Reviewer','x' FROM users LIMIT 1
             RETURNING id,workspace_id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let runs = AppState::new(
            db.pool.clone(),
            Hub::new(),
            Arc::new(blob::Store::with_dir(dir.path(), Vec::new())),
            "test",
        )
        .runs;
        runs.update_wisp_settings(ws, peer, true, 0).await.unwrap();
        let input = serde_json::from_value(json!({"goal":{
            "title":"Watch CI","original_prompt":"Watch CI",
            "wake_sources":[{"kind":"interval","interval_sec":3600}]
        }}))
        .unwrap();
        let goal = runs
            .create_wisp(ws, peer, input)
            .await
            .unwrap()
            .goal
            .unwrap();
        runs.sleep_goal(ws, goal.id).await.unwrap();
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/v1/goals/{}/wake", goal.id))
            .header(header::COOKIE, format!("{}={token}", auth::SESSION_COOKIE))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(req).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        db.close().await;
    }
}
