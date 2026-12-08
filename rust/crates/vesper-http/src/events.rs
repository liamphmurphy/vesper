//! `GET /events`: the realtime hub's SSE stream (Go's `Hub.ServeHTTP`).
//!
//! Go sets a 10s deadline before each write so a client that stops reading
//! is cut off. Hyper has no per-write deadline; instead a client that stops
//! reading stops this body being polled, its hub buffer fills, and the hub
//! drops it as a slow subscriber, as it would in Go. Shutdown closes the hub
//! first, so open streams don't hold graceful shutdown.

use std::convert::Infallible;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use vesper_realtime::hub::{SHUTTING_DOWN_BODY, SSE_HEADERS};

use crate::AppState;
use crate::error::text_error;

pub(crate) async fn events(State(s): State<AppState>) -> Response {
    let Ok(stream) = s.hub.subscribe() else {
        return text_error(
            StatusCode::SERVICE_UNAVAILABLE,
            SHUTTING_DOWN_BODY.trim_end_matches('\n'),
        );
    };
    let mut resp = Body::from_stream(stream.map(Ok::<_, Infallible>)).into_response();
    for (name, value) in SSE_HEADERS {
        // The names are constants; from_bytes only lower-cases them.
        if let Ok(name) = HeaderName::from_bytes(name.as_bytes()) {
            resp.headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
    }
    resp
}
