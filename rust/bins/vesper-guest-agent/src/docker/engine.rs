//! The Engine behind the guard and the reverse proxy in front of it
//! (`httputil.ReverseProxy` with the guard's `Rewrite` and
//! `ModifyResponse`). The engine is a trait so tests drive the guard
//! against an in-memory fake, as the Go tests do with a `RoundTripper`.

use std::path::PathBuf;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::header::{HeaderMap, HeaderName, HeaderValue};
use http::{Method, Request, Response, StatusCode};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio_util::sync::CancellationToken;

use super::errno::errno_text;
use super::gourl::clean_query_params;

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// A request or response body: streamed, so build contexts, logs and pulls
/// pass through without being buffered.
pub type GuardBody = UnsyncBoxBody<Bytes, BoxError>;

pub fn full_body(b: impl Into<Bytes>) -> GuardBody {
    Full::new(b.into())
        .map_err(|never| match never {})
        .boxed_unsync()
}

pub fn empty_body() -> GuardBody {
    Empty::new().map_err(|never| match never {}).boxed_unsync()
}

/// One HTTP exchange with dockerd: Go's `http.RoundTripper`. A response that
/// switches protocols must carry hyper's `OnUpgrade` in its extensions (as
/// hyper's client does) for attach and exec streams to work.
pub trait Engine: Send + Sync {
    fn round_trip(
        &self,
        req: Request<GuardBody>,
    ) -> BoxFuture<'static, Result<Response<GuardBody>, BoxError>>;
}

/// dockerd's raw socket: one HTTP/1.1 connection per request, which keeps
/// upgrades (attach, exec start) simple and costs a Unix connect.
#[derive(Debug, Clone)]
pub struct UnixEngine {
    sock: PathBuf,
}

impl UnixEngine {
    pub fn new(sock: impl Into<PathBuf>) -> UnixEngine {
        UnixEngine { sock: sock.into() }
    }
}

impl Engine for UnixEngine {
    fn round_trip(
        &self,
        req: Request<GuardBody>,
    ) -> BoxFuture<'static, Result<Response<GuardBody>, BoxError>> {
        let sock = self.sock.clone();
        Box::pin(async move {
            let stream = tokio::net::UnixStream::connect(&sock).await.map_err(|e| {
                // Go's net.OpError text, which reaches the host in cleanup errors.
                format!(
                    "dial unix {}: connect: {}",
                    sock.display(),
                    e.raw_os_error().map_or_else(|| e.to_string(), errno_text)
                )
            })?;
            let (mut sender, conn) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(async move {
                if let Err(e) = conn.with_upgrades().await {
                    tracing::debug!(error = %e, "docker engine connection ended");
                }
            });
            let res = sender.send_request(req).await?;
            Ok(res.map(|b| b.map_err(BoxError::from).boxed_unsync()))
        })
    }
}

/// A request as the guard hands it to the proxy: the path it validated and
/// the query it (re)built, never the client's own spelling.
pub struct OutRequest {
    pub method: Method,
    /// `URL.Path` (unescaped); the proxy escapes it as Go's `EscapedPath`.
    pub path: Vec<u8>,
    pub raw_query: String,
    pub force_query: bool,
    pub headers: HeaderMap,
    pub body: GuardBody,
    /// The client side of a protocol switch, when the client asked for one.
    pub upgrade: Option<OnUpgrade>,
}

const HOP_HEADERS: &[&str] = &[
    "connection",
    "proxy-connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn header_values_contain_token(h: &HeaderMap, name: &str, token: &str) -> bool {
    h.get_all(name).iter().any(|v| {
        v.to_str()
            .is_ok_and(|s| s.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    })
}

/// `upgradeType`: the Upgrade header when Connection names it.
fn upgrade_type(h: &HeaderMap) -> Option<String> {
    if !header_values_contain_token(h, "connection", "upgrade") {
        return None;
    }
    Some(
        h.get("upgrade")
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .unwrap_or_default(),
    )
}

fn remove_hop_by_hop(h: &mut HeaderMap) {
    let named: Vec<String> = h
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    for n in named {
        if let Ok(name) = HeaderName::from_bytes(n.as_bytes()) {
            h.remove(name);
        }
    }
    for n in HOP_HEADERS {
        h.remove(*n);
    }
}

fn is_print_ascii(s: &str) -> bool {
    s.bytes().all(|b| (b' '..=b'~').contains(&b))
}

/// The proxy's error answer: a bare 502, as `ReverseProxy`'s default
/// error handler writes.
fn bad_gateway() -> Response<GuardBody> {
    let mut res = Response::new(empty_body());
    *res.status_mut() = StatusCode::BAD_GATEWAY;
    res
}

/// `g.fwd.ServeHTTP`: sends `out` to dockerd as `httputil.ReverseProxy`
/// would (hop-by-hop headers dropped, unparsable query params cleaned,
/// Host "docker"), streams the answer back, and splices a protocol switch.
/// BuildKit is hidden by answering Builder-Version 1.
pub async fn forward(
    engine: &dyn Engine,
    out: OutRequest,
    shutdown: &CancellationToken,
) -> Response<GuardBody> {
    let OutRequest {
        method,
        path,
        raw_query,
        force_query,
        mut headers,
        body,
        upgrade,
    } = out;
    let req_up = upgrade_type(&headers);
    let keep_te = header_values_contain_token(&headers, "te", "trailers");
    remove_hop_by_hop(&mut headers);
    for h in [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
    ] {
        headers.remove(h);
    }
    if keep_te {
        headers.insert("te", HeaderValue::from_static("trailers"));
    }
    if let Some(up) = &req_up {
        if !is_print_ascii(up) {
            tracing::debug!(upgrade = %up, "client tried to switch to an invalid protocol");
            return bad_gateway();
        }
        headers.insert("connection", HeaderValue::from_static("Upgrade"));
        if let Ok(v) = HeaderValue::from_str(up) {
            headers.insert("upgrade", v);
        }
    }
    headers.insert("host", HeaderValue::from_static("docker"));

    let raw_query = clean_query_params(&raw_query);
    let mut target = super::gourl::escape_path(&path);
    if target.is_empty() {
        target.push('/');
    }
    if force_query || !raw_query.is_empty() {
        target.push('?');
        target.push_str(&raw_query);
    }
    let mut req = Request::new(body);
    *req.method_mut() = method;
    *req.headers_mut() = headers;
    match target.parse() {
        Ok(uri) => *req.uri_mut() = uri,
        Err(e) => {
            tracing::debug!(error = %e, "forwarded target doesn't parse");
            return bad_gateway();
        }
    }

    let mut res = match engine.round_trip(req).await {
        Ok(res) => res,
        Err(e) => {
            tracing::debug!(error = %e, "docker engine request failed");
            return bad_gateway();
        }
    };

    if res.status() == StatusCode::SWITCHING_PROTOCOLS {
        let res_up = upgrade_type(res.headers()).unwrap_or_default();
        if !is_print_ascii(&res_up) || !res_up.eq_ignore_ascii_case(req_up.as_deref().unwrap_or(""))
        {
            tracing::debug!(requested = ?req_up, got = %res_up, "backend switched to an unexpected protocol");
            return bad_gateway();
        }
        let (Some(client_side), Some(engine_side)) =
            (upgrade, res.extensions_mut().remove::<OnUpgrade>())
        else {
            return bad_gateway();
        };
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            let (client, engine) = tokio::join!(client_side, engine_side);
            let (Ok(client), Ok(engine)) = (client, engine) else {
                return;
            };
            let mut client = TokioIo::new(client);
            let mut engine = TokioIo::new(engine);
            tokio::select! {
                r = tokio::io::copy_bidirectional(&mut client, &mut engine) => {
                    if let Err(e) = r {
                        tracing::debug!(error = %e, "docker upgraded stream ended");
                    }
                }
                () = shutdown.cancelled() => {}
            }
        });
        let (parts, _) = res.into_parts();
        return Response::from_parts(parts, empty_body());
    }

    remove_hop_by_hop(res.headers_mut());
    let rewrite = res
        .headers()
        .get("builder-version")
        .is_some_and(|v| !v.as_bytes().is_empty());
    if rewrite {
        res.headers_mut()
            .insert("builder-version", HeaderValue::from_static("1"));
    }
    res
}

/// Reads at most `limit` bytes of `body` (`io.LimitReader`), returning what
/// arrived before an error the way `io.ReadAll` does, plus the error.
pub async fn read_limited(mut body: GuardBody, limit: usize) -> (Vec<u8>, Option<BoxError>) {
    let mut out = Vec::new();
    while out.len() < limit {
        match body.frame().await {
            None => break,
            Some(Err(e)) => return (out, Some(e)),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    let room = limit - out.len();
                    out.extend_from_slice(&data[..data.len().min(room)]);
                }
            }
        }
    }
    (out, None)
}
