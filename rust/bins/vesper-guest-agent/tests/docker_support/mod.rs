//! A fake Docker Engine for the guard tests: the Go tests' `fakeEngine`
//! (and the golden generator's sorted variant). It keeps labelled
//! containers, networks and volumes, and records what reached it.

#![allow(dead_code)] // each test binary uses its own part of the support code

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::{Request, Response, StatusCode};
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use vesper_guest_agent::docker::engine::{BoxError, Engine, GuardBody, full_body};
use vesper_guest_agent::docker::gojson::{Object, Value, marshal, unmarshal};
use vesper_guest_agent::docker::gourl::parse_query;
use vesper_guest_agent::docker::guard::DockerGuard;
use vesper_guest_agent::docker::server::serve_connection;

#[derive(Default)]
pub struct State {
    next: u32,
    /// id -> create body (None when the body wasn't a JSON object).
    pub containers: BTreeMap<String, Option<Object>>,
    pub networks: BTreeMap<String, Option<Object>>,
    pub volumes: BTreeMap<String, Option<Object>>,
    pub execs: BTreeMap<String, String>,
    pub images: BTreeMap<String, Value>,
    /// "METHOD path?query" with the path unescaped and unversioned, as the
    /// Go fake records it.
    pub seen: Vec<String>,
    /// "METHOD request-uri[ body]" as sent on the wire.
    pub wire: Vec<String>,
}

#[derive(Default)]
pub struct FakeEngine {
    pub state: Arc<Mutex<State>>,
}

impl FakeEngine {
    pub fn new() -> Arc<FakeEngine> {
        Arc::new(FakeEngine::default())
    }

    pub fn reached(&self, prefix: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .seen
            .iter()
            .any(|s| s.starts_with(prefix))
    }

    pub fn container_body(&self, id: &str) -> Object {
        self.state
            .lock()
            .unwrap()
            .containers
            .get(id)
            .cloned()
            .flatten()
            .unwrap_or_default()
    }
}

fn labels_of(body: &Option<Object>) -> Value {
    Value::Object(
        body.as_ref()
            .and_then(|b| b.get("Labels"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
    )
}

/// `matches`: applies label=key=value filters the way the Engine does.
fn matches(raw_query: &str, labels: &Value) -> bool {
    let (q, _) = parse_query(raw_query.as_bytes());
    let raw = q.get(b"filters");
    if raw.is_empty() {
        return true;
    }
    let wants: Vec<String> = unmarshal(raw)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .and_then(|o| o.get("label").cloned())
        .and_then(|l| l.as_array().map(<[Value]>::to_vec))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let labels = labels.as_object();
    for want in wants {
        let (k, v) = match want.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (want.as_str(), None),
        };
        let got = labels.and_then(|l| l.get(k));
        match (got, v) {
            (None, _) => return false,
            (Some(got), Some(v)) if got.as_str() != Some(v) => return false,
            _ => {}
        }
    }
    true
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    Value::Object(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

fn strip_version(p: &str) -> &str {
    let b = p.as_bytes();
    if !p.starts_with("/v") {
        return p;
    }
    let mut i = 2;
    let d = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    if d == 0 {
        return p;
    }
    i += d;
    if b.get(i) == Some(&b'.') {
        let m = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if m > 0 {
            i += 1 + m;
        }
    }
    &p[i..]
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if b[i] == b'%'
            && let Some(v) = hex
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Reply {
    status: StatusCode,
    body: Vec<u8>,
    builder_version: bool,
}

impl Reply {
    fn json(status: StatusCode, v: &Value) -> Reply {
        let mut body = marshal(v);
        body.push(b'\n');
        Reply {
            status,
            body,
            builder_version: false,
        }
    }

    fn empty(status: StatusCode) -> Reply {
        Reply {
            status,
            body: Vec::new(),
            builder_version: false,
        }
    }

    fn not_found() -> Reply {
        Reply::json(
            StatusCode::NOT_FOUND,
            &obj(&[("message", Value::from("not found"))]),
        )
    }
}

impl State {
    fn serve(&mut self, method: &str, uri: &str, raw: &[u8]) -> Reply {
        let mut rec = format!("{method} {uri}");
        if !raw.is_empty() {
            rec.push(' ');
            rec.push_str(&String::from_utf8_lossy(raw));
        }
        self.wire.push(rec);
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let decoded = percent_decode(path);
        let p = strip_version(&decoded).to_owned();
        let seen = format!("{method} {p}?{query}");
        self.seen
            .push(seen.strip_suffix('?').unwrap_or(&seen).to_owned());
        let parts: Vec<&str> = p.trim_matches('/').split('/').collect();
        let body: Option<Object> = unmarshal(raw).ok().and_then(|v| v.as_object().cloned());
        let get = method == "GET";
        let post = method == "POST";
        let ok = |v: Value| Reply::json(StatusCode::OK, &v);
        if p == "/_ping" {
            let mut r = ok(Value::Object(Object::new()));
            r.builder_version = true;
            return r;
        }
        if post && p == "/containers/create" {
            self.next += 1;
            let id = format!("c{}", self.next);
            self.containers.insert(id.clone(), body);
            return Reply::json(StatusCode::CREATED, &obj(&[("Id", Value::from(id))]));
        }
        if get && p == "/containers/json" {
            let out: Vec<Value> = self
                .containers
                .iter()
                .filter(|(_, c)| matches(query, &labels_of(c)))
                .map(|(id, _)| obj(&[("Id", Value::from(id.as_str()))]))
                .collect();
            return ok(Value::Array(out));
        }
        if parts.len() >= 2 && parts[0] == "containers" {
            let Some(c) = self.containers.get(parts[1]).cloned() else {
                return Reply::not_found();
            };
            if method == "DELETE" {
                self.containers.remove(parts[1]);
                return Reply::empty(StatusCode::NO_CONTENT);
            }
            if parts.len() == 3 && parts[2] == "json" {
                return ok(obj(&[
                    ("Id", Value::from(parts[1])),
                    ("Config", obj(&[("Labels", labels_of(&c))])),
                ]));
            }
            if parts.len() == 3 && parts[2] == "exec" {
                self.next += 1;
                let id = format!("e{}", self.next);
                self.execs.insert(id.clone(), parts[1].to_owned());
                return Reply::json(StatusCode::CREATED, &obj(&[("Id", Value::from(id))]));
            }
            return Reply::empty(StatusCode::NO_CONTENT);
        }
        if get && parts.len() >= 3 && parts[0] == "images" && parts[parts.len() - 1] == "json" {
            return match self.images.get(&parts[1..parts.len() - 1].join("/")) {
                Some(img) => ok(img.clone()),
                None => Reply::not_found(),
            };
        }
        if parts.len() == 3 && parts[0] == "exec" {
            return match self.execs.get(parts[1]) {
                Some(cid) => ok(obj(&[("ContainerID", Value::from(cid.as_str()))])),
                None => Reply::not_found(),
            };
        }
        if post && (p == "/networks/create" || p == "/volumes/create") {
            let name = body
                .as_ref()
                .and_then(|b| b.get("Name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if p == "/networks/create" {
                self.networks.insert(name.clone(), body);
            } else {
                self.volumes.insert(name.clone(), body);
            }
            return Reply::json(
                StatusCode::CREATED,
                &obj(&[
                    ("Id", Value::from(name.as_str())),
                    ("Name", Value::from(name)),
                ]),
            );
        }
        if get && p == "/networks" {
            let out: Vec<Value> = self
                .networks
                .iter()
                .filter(|(_, n)| matches(query, &labels_of(n)))
                .map(|(name, _)| obj(&[("Id", Value::from(name.as_str()))]))
                .collect();
            return ok(Value::Array(out));
        }
        if get && p == "/volumes" {
            let out: Vec<Value> = self
                .volumes
                .iter()
                .filter(|(_, v)| matches(query, &labels_of(v)))
                .map(|(name, _)| obj(&[("Name", Value::from(name.as_str()))]))
                .collect();
            return ok(obj(&[("Volumes", Value::Array(out))]));
        }
        if parts.len() >= 2 && (parts[0] == "networks" || parts[0] == "volumes") {
            let set = if parts[0] == "volumes" {
                &mut self.volumes
            } else {
                &mut self.networks
            };
            let Some(n) = set.get(parts[1]).cloned() else {
                return Reply::not_found();
            };
            if method == "DELETE" {
                set.remove(parts[1]);
                return Reply::empty(StatusCode::NO_CONTENT);
            }
            return ok(obj(&[
                ("Name", Value::from(parts[1])),
                ("Labels", labels_of(&n)),
            ]));
        }
        ok(Value::Object(Object::new()))
    }
}

impl Engine for FakeEngine {
    fn round_trip(
        &self,
        req: Request<GuardBody>,
    ) -> BoxFuture<'static, Result<Response<GuardBody>, BoxError>> {
        let (parts, body) = req.into_parts();
        let uri = parts
            .uri
            .path_and_query()
            .map_or_else(|| "/".to_owned(), |pq| pq.as_str().to_owned());
        let method = parts.method.as_str().to_owned();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let raw: Bytes = body.collect().await?.to_bytes();
            let reply = state.lock().unwrap().serve(&method, &uri, &raw);
            let mut res = Response::new(full_body(reply.body));
            *res.status_mut() = reply.status;
            if reply.builder_version {
                res.headers_mut()
                    .insert("builder-version", http::HeaderValue::from_static("2"));
            }
            Ok(res)
        })
    }
}

/// A raw HTTP exchange with a guard through the real server code: the
/// status, the headers (lower-cased) and the body.
pub struct RawResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Value {
        unmarshal(&self.body).unwrap_or(Value::Null)
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = find(b, b"\r\n") {
        let size_txt = String::from_utf8_lossy(&b[..eol]);
        let size = usize::from_str_radix(size_txt.split(';').next().unwrap_or("0").trim(), 16)
            .unwrap_or(0);
        b = &b[eol + 2..];
        if size == 0 {
            break;
        }
        out.extend_from_slice(&b[..size.min(b.len())]);
        b = &b[(size + 2).min(b.len())..];
    }
    out
}

/// Sends `method target` with `body` over an in-memory connection served by
/// `serve_connection`, the way the Go tests write raw requests.
pub async fn raw_request(
    guard: &Arc<DockerGuard>,
    method: &str,
    target: &str,
    body: &[u8],
) -> RawResponse {
    let (client, server) = tokio::io::duplex(1 << 16);
    let task = tokio::spawn(serve_connection(Arc::clone(guard), server));
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: docker\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut raw = Vec::new();
    // Write and read together: a refused large body is never read in full,
    // so the writer may stall until the server hangs up. The write half
    // stays open until the response is in (hyper drops the connection on
    // an early EOF).
    let (mut rd, mut wr) = tokio::io::split(client);
    let writer = async {
        let _ = wr.write_all(head.as_bytes()).await;
        let _ = wr.write_all(body).await;
        let _ = wr.flush().await;
        wr
    };
    let reader = rd.read_to_end(&mut raw);
    let (wr, r) = tokio::join!(writer, reader);
    drop(wr);
    r.unwrap();
    task.abort();
    parse_response(&raw, method == "HEAD")
}

pub fn parse_response(raw: &[u8], head: bool) -> RawResponse {
    let end = find(raw, b"\r\n\r\n").unwrap_or(raw.len());
    let head_txt = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head_txt.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let rest = raw.get(end + 4..).unwrap_or(&[]);
    let chunked = headers
        .iter()
        .any(|(k, v)| k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked"));
    let body = if head {
        Vec::new()
    } else if chunked {
        dechunk(rest)
    } else if let Some(len) = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
    {
        rest[..len.min(rest.len())].to_vec()
    } else {
        rest.to_vec()
    };
    RawResponse {
        status,
        headers,
        body,
    }
}
