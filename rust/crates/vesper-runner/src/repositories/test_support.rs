//! A local stand-in for api.github.com (Go's tests swap the HTTP transport).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use futures_util::future::BoxFuture;
use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::httpclient::{SafeClientOptions, safe_client};

use super::Service;
use crate::chatmodels::SecretReader;

/// Go's `tokenValue`: every secret reads as the same token.
pub struct TokenValue(pub &'static str);

impl SecretReader for TokenValue {
    fn reveal<'a>(&'a self, _ws: Uuid, _name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        let token = self.0.to_owned();
        Box::pin(async move { Ok(token) })
    }
}

type Handler = dyn Fn(&str, &HashMap<String, String>) -> (u16, Value) + Send + Sync;

struct Fake {
    token: String,
    requests: Arc<AtomicUsize>,
    handler: Box<Handler>,
}

/// Serves `handler(path, query)` as GitHub, answering 401 to any request
/// without `Bearer <token>`. Returns the API root and the request counter.
pub async fn serve(
    token: &str,
    handler: impl Fn(&str, &HashMap<String, String>) -> (u16, Value) + Send + Sync + 'static,
) -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let fake = Arc::new(Fake {
        token: token.to_owned(),
        requests: Arc::clone(&requests),
        handler: Box::new(handler),
    });
    async fn handle(
        State(f): State<Arc<Fake>>,
        uri: axum::http::Uri,
        Query(q): Query<HashMap<String, String>>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        f.requests.fetch_add(1, Ordering::SeqCst);
        let want = format!("Bearer {}", f.token);
        if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(want.as_str()) {
            return (StatusCode::UNAUTHORIZED, "{}".to_owned());
        }
        let (status, body) = (f.handler)(uri.path(), &q);
        (
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body.to_string(),
        )
    }
    let app = Router::new().fallback(handle).with_state(fake);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, requests)
}

/// A service whose GitHub is the fake at `base`. Its database is never
/// connected unless a test uses it.
pub fn service(db: sqlx::PgPool, base: String, token: &'static str) -> Service {
    let mut svc = Service::new(db, Some(Arc::new(TokenValue(token))));
    svc.api_base = base;
    svc.client = Some(
        safe_client(SafeClientOptions {
            allow_local: true,
            timeout: Some(Duration::from_secs(20)),
            max_redirects: 0,
            ..SafeClientOptions::default()
        })
        .unwrap(),
    );
    svc
}

/// A pool that fails on first use, for tests that never touch the database.
pub fn unused_pool() -> sqlx::PgPool {
    sqlx::PgPool::connect_lazy("postgres://unused@127.0.0.1:1/unused").unwrap()
}
