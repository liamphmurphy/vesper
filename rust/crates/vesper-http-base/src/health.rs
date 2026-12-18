//! `GET /api/v1/health`.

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

/// The whole probe's budget, shared by every check.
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
    let commit_in_flight = s.is_migration_commit_in_flight();
    let results = join_all(s.checks.iter().map(|(name, p)| async move {
        if commit_in_flight && name == "postgres" {
            // An active instance migration `/commit` holds `ACCESS EXCLUSIVE`
            // locks while streaming `COPY`, which can saturate the shared pool
            // with waiting background workers. Don't fail liveness probes or
            // add another pool waiter while the commit is actively running.
            return (
                name.clone(),
                HealthCheck {
                    ok: true,
                    error: None,
                    latency_ms: Some(0),
                },
            );
        }
        let start = Instant::now();
        let result = match tokio::time::timeout_at(deadline, p.ping()).await {
            Ok(r) => r,
            // What the ping reports when the shared context runs out.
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::to_bytes;
    use sqlx::postgres::PgPoolOptions;
    use vesper_realtime::hub::Hub;

    use super::*;

    struct OkPinger;
    impl Pinger for OkPinger {
        fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FailPinger(&'static str);
    impl Pinger for FailPinger {
        fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            let msg = self.0;
            Box::pin(async move { Err(msg.to_owned()) })
        }
    }

    struct HangPinger;
    impl Pinger for HangPinger {
        fn ping(&self) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
            Box::pin(std::future::pending())
        }
    }

    fn test_state(checks: Vec<(String, Arc<dyn Pinger>)>) -> (AppState, tempfile::TempDir) {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://vesper:vesper@127.0.0.1:1/vesper")
            .expect("lazy pool");
        let tmp = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(blob::Store::with_dir(tmp.path(), Vec::new()));
        let mut state = AppState::new(pool, Hub::new(), blobs, "test-version");
        state.checks = checks.into();
        (state, tmp)
    }

    #[tokio::test]
    async fn health_stays_live_for_postgres_during_migration_commit_and_restores_on_drop() {
        let (state, _tmp) = test_state(vec![
            (
                "postgres".to_owned(),
                Arc::new(FailPinger("pool timed out")),
            ),
            ("s3".to_owned(), Arc::new(OkPinger)),
        ]);

        // Without an active commit, postgres failure returns 503.
        let resp = health(State(state.clone())).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

        // Nested commit guards keep postgres healthy until all guards drop.
        let g1 = state.enter_migration_commit();
        let g2 = state.enter_migration_commit();
        let resp = health(State(state.clone())).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Health =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body.status, HealthStatus::Ok);
        assert!(body.checks["postgres"].ok);
        assert!(body.checks["s3"].ok);

        drop(g1);
        assert!(state.is_migration_commit_in_flight());
        assert_eq!(health(State(state.clone())).await.status(), StatusCode::OK);

        drop(g2);
        assert!(!state.is_migration_commit_in_flight());
        assert_eq!(
            health(State(state.clone())).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn health_does_not_block_on_hanging_postgres_during_migration_commit() {
        let (state, _tmp) = test_state(vec![
            ("postgres".to_owned(), Arc::new(HangPinger)),
            ("s3".to_owned(), Arc::new(OkPinger)),
        ]);

        let _guard = state.enter_migration_commit();
        let resp = tokio::time::timeout(Duration::from_millis(250), health(State(state)))
            .await
            .expect("health must not block on saturated postgres pool during commit");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_still_reports_non_postgres_failures_during_migration_commit() {
        let (state, _tmp) = test_state(vec![
            ("postgres".to_owned(), Arc::new(HangPinger)),
            ("s3".to_owned(), Arc::new(FailPinger("disk missing"))),
        ]);

        let _guard = state.enter_migration_commit();
        let resp = health(State(state)).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body: Health =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(body.status, HealthStatus::Degraded);
        assert!(body.checks["postgres"].ok);
        assert!(!body.checks["s3"].ok);
    }
}
