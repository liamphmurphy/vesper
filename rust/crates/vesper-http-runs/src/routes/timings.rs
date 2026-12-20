//! Read-only turn timing metrics endpoint (`GET /api/v1/metrics/turn-timings`).
//!
//! Reads `turn_timing` lifecycle events scoped to the authenticated user's
//! workspace and owned non-temporary chats/runs so any client or direct API
//! caller can inspect cold vs. warm startup and first-token latency without
//! touching Postgres directly.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{Extensions, StatusCode};
use axum::response::Response;
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_proto::error::ErrorCode;
use vesper_runner::store::runs::{
    TURN_TIMINGS_DEFAULT_LIMIT, TURN_TIMINGS_MAX_LIMIT, TurnTimingEntry, TurnTimingFilter,
    TurnTimingSummary, list_turn_timings, summarize_turn_timings,
};

use crate::error::{ApiError, json_response};
use crate::routes::chats_runs::own_chat;
use crate::{AppState, CompanionAuth, acting_user};

/// OpenAPI-relative `(METHOD, path)` entries mounted by this module (paths relative to `/api/v1`).
pub const OPENAPI_ROUTES: &[(&str, &str)] = &[("GET", "/metrics/turn-timings")];

type Handled = Result<Response, ApiError>;

#[derive(Debug, Default, Deserialize)]
struct TurnTimingsQuery {
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    run_id: Option<String>,
    #[serde(default)]
    persona: Option<String>,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    session_mode: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    first_turn_only: bool,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Debug, Serialize)]
struct TurnTimingsResponse {
    summary: TurnTimingSummary,
    turns: Vec<TurnTimingEntry>,
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/metrics/turn-timings", get(get_turn_timings))
}

fn opt_trimmed(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_opt_uuid(raw: Option<&str>, field: &'static str) -> Result<Option<Uuid>, ApiError> {
    match opt_trimmed(raw) {
        Some(s) => Uuid::parse_str(&s).map(Some).map_err(|_| {
            ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                "must be a valid UUID",
                field,
            )
        }),
        None => Ok(None),
    }
}

fn parse_opt_rfc3339(
    raw: Option<&str>,
    field: &'static str,
) -> Result<Option<DateTime<Utc>>, ApiError> {
    match opt_trimmed(raw) {
        Some(s) => DateTime::parse_from_rfc3339(&s)
            .map(|dt| Some(dt.with_timezone(&Utc)))
            .map_err(|_| {
                ApiError::with_field(
                    StatusCode::BAD_REQUEST,
                    ErrorCode::Invalid,
                    "must be an RFC 3339 timestamp",
                    field,
                )
            }),
        None => Ok(None),
    }
}

async fn get_turn_timings(
    State(state): State<AppState>,
    ext: Extensions,
    Query(q): Query<TurnTimingsQuery>,
) -> Handled {
    let user = acting_user(&ext)?;
    if ext.get::<CompanionAuth>().is_some_and(|c| !c.owner_scope) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "companion devices are not permitted to access this endpoint",
        ));
    }

    let chat_id = parse_opt_uuid(q.chat_id.as_deref(), "chat_id")?;
    let run_id = parse_opt_uuid(q.run_id.as_deref(), "run_id")?;
    let since = parse_opt_rfc3339(q.since.as_deref(), "since")?;
    let until = parse_opt_rfc3339(q.until.as_deref(), "until")?;
    if let (Some(from), Some(to)) = (since, until)
        && to < from
    {
        return Err(ApiError::with_field(
            StatusCode::BAD_REQUEST,
            ErrorCode::Invalid,
            "must not be before since",
            "until",
        ));
    }
    let limit = match q.limit {
        None => TURN_TIMINGS_DEFAULT_LIMIT,
        Some(v) if (1..=TURN_TIMINGS_MAX_LIMIT).contains(&v) => v,
        Some(_) => {
            return Err(ApiError::with_field(
                StatusCode::BAD_REQUEST,
                ErrorCode::Invalid,
                format!("must be between 1 and {TURN_TIMINGS_MAX_LIMIT}"),
                "limit",
            ));
        }
    };

    if let Some(cid) = chat_id {
        let chat = own_chat(&state.pool, user, cid).await?;
        if chat.temporary {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                ErrorCode::NotFound,
                "not found",
            ));
        }
    }

    let filter = TurnTimingFilter {
        workspace_id: user.workspace_id,
        viewer_user_id: user.id,
        chat_id,
        run_id,
        persona: opt_trimmed(q.persona.as_deref()),
        harness: opt_trimmed(q.harness.as_deref()),
        model: opt_trimmed(q.model.as_deref()),
        effort: opt_trimmed(q.effort.as_deref()),
        session_mode: opt_trimmed(q.session_mode.as_deref()),
        node_id: opt_trimmed(q.node_id.as_deref()),
        first_turn_only: q.first_turn_only,
        since,
        until,
        limit,
    };

    let turns = list_turn_timings(&state.pool, &filter)
        .await
        .map_err(|e| ApiError::internal("list turn timings", e))?;
    let summary = summarize_turn_timings(&turns);
    Ok(json_response(
        StatusCode::OK,
        &TurnTimingsResponse { summary, turns },
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use sqlx::postgres::PgPoolOptions;
    use std::sync::Arc;
    use tower::ServiceExt as _;
    use vesper_core::blob;
    use vesper_db::identity::User;
    use vesper_realtime::hub::Hub;

    fn test_state() -> AppState {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap();
        let blobs = Arc::new(blob::Store::with_dir(
            std::env::temp_dir().join("vesper-timings-test"),
            Vec::new(),
        ));
        AppState::new(pool, Hub::new(), blobs, "test")
    }

    fn test_user(ws: Uuid) -> User {
        let now = chrono::Utc::now();
        User {
            id: Uuid::now_v7(),
            workspace_id: ws,
            name: "Owner".into(),
            email: "owner@example.com".into(),
            initials: "OW".into(),
            role_title: "Owner".into(),
            avatar_color: None,
            password_hash: String::new(),
            created_at: now,
            updated_at: now,
            avatar_key: None,
            avatar_content_type: None,
            extra_emails: Vec::new(),
            login: None,
            password_set_at: None,
            claimed_at: None,
            onboarded_at: None,
        }
    }

    async fn call_route(
        state: AppState,
        uri: &str,
        user: User,
        companion: Option<CompanionAuth>,
    ) -> (StatusCode, serde_json::Value) {
        let mut req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        req.extensions_mut().insert(user);
        if let Some(c) = companion {
            req.extensions_mut().insert(c);
        }
        let resp = router().with_state(state).oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    #[test]
    fn openapi_routes_are_declared() {
        assert_eq!(OPENAPI_ROUTES, &[("GET", "/metrics/turn-timings")]);
    }

    #[tokio::test]
    async fn rejects_non_owner_companion_and_bad_query_params() {
        let ws = Uuid::now_v7();
        let (status, _) = call_route(
            test_state(),
            "/api/v1/metrics/turn-timings",
            test_user(ws),
            Some(CompanionAuth {
                device_id: Uuid::now_v7(),
                owner_scope: false,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        for uri in [
            "/api/v1/metrics/turn-timings?chat_id=not-a-uuid",
            "/api/v1/metrics/turn-timings?run_id=not-a-uuid",
            "/api/v1/metrics/turn-timings?since=not-a-date",
            "/api/v1/metrics/turn-timings?until=not-a-date",
            "/api/v1/metrics/turn-timings?since=2026-12-19T12:00:00Z&until=2026-12-19T11:00:00Z",
            "/api/v1/metrics/turn-timings?limit=0",
            "/api/v1/metrics/turn-timings?limit=201",
        ] {
            let (status, _) = call_route(test_state(), uri, test_user(ws), None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "expected 400 for {uri}");
        }
    }
}
