//! Serves a guard over HTTP/1.1 (Go's `http.Server` with the guard as its
//! handler). Shared by the per-turn Unix socket and the tests, so both see
//! the same request parsing.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use http::{Request, Uri};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixListener;

use super::engine::BoxError;
use super::guard::{DockerGuard, GuardRequest};

/// Go's `ReadHeaderTimeout` for the guard's server.
const READ_HEADER_TIMEOUT: Duration = Duration::from_secs(30);

/// The request target as the client sent it, as far as hyper keeps it: the
/// path and query in origin form, the whole URI in absolute form. (hyper
/// drops a `#fragment` and refuses some bytes Go accepts; see the module
/// docs in `docker`.)
fn target_of(uri: &Uri) -> String {
    if let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) {
        // Not uri.to_string(): Display invents a "/" path Go wouldn't see.
        let pq = uri.path_and_query().map_or("", |pq| pq.as_str());
        return format!("{scheme}://{authority}{pq}");
    }
    uri.path_and_query()
        .map_or_else(|| "/".to_owned(), |pq| pq.as_str().to_owned())
}

/// Serves one connection until it ends or the guard closes.
pub async fn serve_connection<IO>(guard: Arc<DockerGuard>, io: IO)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shutdown = guard.shutdown_token().clone();
    let svc = service_fn(move |mut req: Request<Incoming>| {
        let guard = Arc::clone(&guard);
        async move {
            let upgrade = req
                .headers()
                .contains_key(http::header::UPGRADE)
                .then(|| hyper::upgrade::on(&mut req));
            let target = target_of(req.uri());
            let (parts, body) = req.into_parts();
            let res = guard
                .handle(GuardRequest {
                    method: parts.method,
                    target,
                    headers: parts.headers,
                    body: body.map_err(BoxError::from).boxed_unsync(),
                    upgrade,
                })
                .await;
            Ok::<_, Infallible>(res)
        }
    });
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(READ_HEADER_TIMEOUT);
    let conn = builder
        .serve_connection(TokioIo::new(io), svc)
        .with_upgrades();
    tokio::select! {
        r = conn => {
            if let Err(e) = r {
                tracing::debug!(error = %e, "docker guard connection ended");
            }
        }
        () = shutdown.cancelled() => {}
    }
}

/// Accepts connections on the turn's socket until the guard closes.
pub async fn serve(guard: Arc<DockerGuard>, listener: UnixListener) {
    let shutdown = guard.shutdown_token().clone();
    let mut backoff = Duration::from_millis(5);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    backoff = Duration::from_millis(5);
                    tokio::spawn(serve_connection(Arc::clone(&guard), stream));
                }
                Err(e) => {
                    // Like http.Server, ride out transient accept errors
                    // (EMFILE and friends) rather than dropping the socket.
                    tracing::warn!(error = %e, key = guard.key(), "docker guard accept failed");
                    tokio::select! {
                        () = shutdown.cancelled() => return,
                        () = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(Duration::from_secs(1));
                }
            }
        }
    }
}
