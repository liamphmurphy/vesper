//! `GET /api/v1/health` (Go's `Server.GetHealth`).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use futures_util::future::join_all;
use sqlx::PgPool;
use tokio::time::Instant;
use vesper_core::blob;
use vesper_proto::health::{Health, HealthCheck, HealthStatus};

use crate::AppState;
use crate::error::json_response;

/// The whole probe's budget, shared by every check (Go's 2s context).
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Anything the health endpoint can check. The error is shown to callers.
pub trait Pinger: Send + Sync {
    fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>>;
}

impl Pinger for PgPool {
    fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move {
            use sqlx::Connection as _;
            let mut conn = self.acquire().await.map_err(|e| e.to_string())?;
            conn.ping().await.map_err(|e| e.to_string())
        })
    }
}

impl Pinger for blob::Store {
    fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
        Box::pin(async move { blob::Store::ping(self).await.map_err(|e| e.to_string()) })
    }
}

/// Runs every check concurrently: 200 `ok` when all pass, else 503
/// `degraded` with the same body.
pub(crate) async fn health(State(s): State<AppState>) -> Response {
    let deadline = Instant::now() + HEALTH_TIMEOUT;
    let results = join_all(s.checks.iter().map(|(name, p)| async move {
        let start = Instant::now();
        let result = match tokio::time::timeout_at(deadline, p.ping()).await {
            Ok(r) => r,
            // What Go's ping reports when the shared context runs out.
            Err(_) => Err("context deadline exceeded".to_owned()),
        };
        let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
        let check = HealthCheck {
            ok: result.is_ok(),
            error: result.err(),
            latency_ms: Some(ms),
        };
        (name.clone(), check)
    }))
    .await;
    let checks: BTreeMap<String, HealthCheck> = results.into_iter().collect();
    let healthy = checks.values().all(|c| c.ok);
    let body = Health {
        checks,
        status: if healthy {
            HealthStatus::Ok
        } else {
            HealthStatus::Degraded
        },
        version: s.version.to_string(),
    };
    let status = if healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(status, &body)
}
