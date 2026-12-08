//! The slice of go-sdk v1.9's streamable-HTTP MCP client the fake uses
//! (connect, call tools, close), speaking the same requests on the wire:
//!
//! - `server/discover` first (2026-07-28, stateless: every request carries
//!   the client's `_meta` and `Mcp-Method`/`Mcp-Name` headers), falling back
//!   to `initialize` + `notifications/initialized` (2025-11-25 with the
//!   server's `Mcp-Session-Id`, ended by a DELETE on close).
//! - Responses may be JSON or an SSE stream; anything else on the stream is
//!   skipped. Like the fake (`DisableStandaloneSSE`), no GET stream is opened.
//! - Every request carries the configured `Authorization` value verbatim
//!   (the fake's `bearer` round-tripper).
//!
//! Tool results keep their number literals (go-sdk decodes them with
//! `UseNumber`).

use std::io::{BufRead as _, BufReader, Read as _};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use base64::Engine as _;

use crate::gojson::{J, marshal, obj, ordered, parse};

const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
const SUPPORTED: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
enum Mode {
    Connecting,
    Modern,
    Legacy { version: String, session_id: String },
}

/// A tool call's result as go-sdk returns it.
pub struct CallResult {
    pub is_error: bool,
    pub content: Vec<J>,
    /// `StructuredContent`: `None` when absent.
    pub structured: Option<J>,
}

pub struct Session {
    http: reqwest::blocking::Client,
    endpoint: String,
    auth: String,
    next_id: AtomicI64,
    mode: Mutex<Mode>,
}

fn client_meta() -> J {
    obj([
        (
            "io.modelcontextprotocol/clientCapabilities",
            obj([("roots", obj([("listChanged", J::Bool(true))]))]),
        ),
        (
            "io.modelcontextprotocol/clientInfo",
            obj([("name", "fake-harness".into()), ("version", "1".into())]),
        ),
        ("io.modelcontextprotocol/protocolVersion", MODERN.into()),
    ])
}

fn calling(method: &str, msg: impl std::fmt::Display) -> String {
    format!("calling \"{method}\": {msg}")
}

/// go-sdk's Mcp-Name value: Base64-wrapped when not header-safe.
fn header_name(s: &str) -> String {
    let unsafe_char = s.chars().any(|c| (c as u32) < 0x20 || (c as u32) > 0x7e);
    let edge = s.starts_with([' ', '\t']) || s.ends_with([' ', '\t']);
    let sentinel = s.starts_with("=?base64?") && s.ends_with("?=");
    if !s.is_empty() && (unsafe_char || edge || sentinel) {
        return format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(s)
        );
    }
    s.to_string()
}

impl Session {
    pub fn connect(endpoint: &str, auth: &str) -> Result<Session, String> {
        let http = reqwest::blocking::Client::builder()
            .timeout(None)
            .build()
            .map_err(|e| e.to_string())?;
        let s = Session {
            http,
            endpoint: endpoint.to_string(),
            auth: auth.to_string(),
            next_id: AtomicI64::new(1),
            mode: Mutex::new(Mode::Connecting),
        };
        let discover = s.request(
            "server/discover",
            ordered([("_meta", client_meta())]),
            Some(MODERN),
        );
        if let Ok((res, _)) = discover {
            let versions: Vec<String> = res
                .get("supportedVersions")
                .and_then(J::as_arr)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if versions.iter().any(|v| v == MODERN) {
                s.set_mode(Mode::Modern);
                return Ok(s);
            }
        }
        let params = ordered([
            (
                "clientInfo",
                obj([("name", "fake-harness".into()), ("version", "1".into())]),
            ),
            ("protocolVersion", LEGACY.into()),
            (
                "capabilities",
                obj([("roots", obj([("listChanged", J::Bool(true))]))]),
            ),
        ]);
        let (init, session_id) = s.request("initialize", params, None)?;
        let version = init.str_at("protocolVersion");
        if !SUPPORTED.contains(&version.as_str()) {
            s.close();
            return Err(format!("unsupported protocol version: \"{version}\""));
        }
        s.set_mode(Mode::Legacy {
            version,
            session_id: session_id.unwrap_or_default(),
        });
        let note = ordered([
            ("jsonrpc", "2.0".into()),
            ("method", "notifications/initialized".into()),
            ("params", J::Obj(Vec::new())),
        ]);
        if let Err(e) = s.send("notifications/initialized", &note, None) {
            s.close();
            return Err(e);
        }
        Ok(s)
    }

    fn set_mode(&self, m: Mode) {
        *self.mode.lock().unwrap_or_else(|e| e.into_inner()) = m;
    }

    fn mode(&self) -> Mode {
        self.mode.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Reserves the id of the next request.
    pub fn alloc_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    /// Calls a tool as request `id` (from [`Session::alloc_id`]).
    pub fn call_tool(&self, id: i64, name: &str, args: &J) -> Result<CallResult, String> {
        let params = if self.mode() == Mode::Modern {
            ordered([
                ("_meta", client_meta()),
                ("name", name.into()),
                ("arguments", args.clone()),
            ])
        } else {
            ordered([("name", name.into()), ("arguments", args.clone())])
        };
        let (res, _) = self.request_id(id, "tools/call", params, None)?;
        let content = res
            .get("content")
            .and_then(J::as_arr)
            .cloned()
            .unwrap_or_default();
        let is_error = res.get("isError").and_then(J::as_bool).unwrap_or(false);
        let structured = res.get("structuredContent").cloned();
        Ok(CallResult {
            is_error,
            content,
            structured,
        })
    }

    /// Tells the server a request was abandoned (go-sdk's cancellation).
    pub fn notify_cancelled(&self, id: i64) {
        let note = ordered([
            ("jsonrpc", "2.0".into()),
            ("method", "notifications/cancelled".into()),
            (
                "params",
                ordered([
                    ("requestId", J::Int(id)),
                    ("reason", "context canceled".into()),
                ]),
            ),
        ]);
        let _ = self.send("notifications/cancelled", &note, None);
    }

    /// Ends a legacy session with DELETE; best effort, as go-sdk's Close is.
    pub fn close(&self) {
        let Mode::Legacy {
            version,
            session_id,
        } = self.mode()
        else {
            return;
        };
        if session_id.is_empty() {
            return;
        }
        let req = self
            .http
            .delete(&self.endpoint)
            .header("Authorization", &self.auth)
            .header("Mcp-Protocol-Version", version)
            .header("Mcp-Session-Id", session_id)
            .timeout(CLOSE_TIMEOUT);
        let _ = req.send();
    }

    fn post(
        &self,
        method: &str,
        body: &J,
        version_override: Option<&str>,
    ) -> reqwest::blocking::RequestBuilder {
        let mut req = self
            .http
            .post(&self.endpoint)
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/json")
            .body(marshal(body));
        let mode = self.mode();
        let version = match (&mode, version_override) {
            (_, Some(v)) => Some(v.to_string()),
            (Mode::Modern, None) => Some(MODERN.to_string()),
            (Mode::Legacy { version, .. }, None) => Some(version.clone()),
            (Mode::Connecting, None) => None,
        };
        if let Some(v) = &version {
            req = req.header("Mcp-Protocol-Version", v);
            if v.as_str() >= MODERN {
                req = req.header("Mcp-Method", method);
                if method == "tools/call"
                    && let Some(name) = body
                        .get("params")
                        .and_then(|p| p.get("name"))
                        .and_then(J::as_str)
                {
                    req = req.header("Mcp-Name", header_name(name));
                }
            }
        }
        if let Mode::Legacy { session_id, .. } = &mode
            && !session_id.is_empty()
        {
            req = req.header("Mcp-Session-Id", session_id);
        }
        req
    }

    /// POSTs one message, with go-sdk's wording for a request that failed in
    /// the transport (`calling "M": …` is added by the caller's `calling`).
    fn send(
        &self,
        method: &str,
        body: &J,
        version_override: Option<&str>,
    ) -> Result<reqwest::blocking::Response, String> {
        let sending = format!("sending \"{method}\"");
        let resp = match self.post(method, body, version_override).send() {
            Ok(r) => r,
            Err(e) => {
                return Err(calling(
                    method,
                    format!(
                        "{sending}: rejected by transport: {}",
                        self.go_net_error(&e)
                    ),
                ));
            }
        };
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let text = status.canonical_reason().unwrap_or("");
        if matches!(status.as_u16(), 500 | 502 | 503 | 504 | 429) {
            return Err(calling(
                method,
                format!("rejected by transport: {sending}: {text}"),
            ));
        }
        let mut resp = resp;
        let mut raw = Vec::new();
        let _ = resp.read_to_end(&mut raw);
        if let Ok(msg) = parse(&raw, true)
            && msg.get("method").is_none()
            && let Some(err) = msg.get("error").filter(|e| e.is_obj())
        {
            return Err(calling(
                method,
                format!(
                    "{sending}: {}: rejected by transport: {text}",
                    err.str_at("message")
                ),
            ));
        }
        Err(calling(method, format!("{sending}: {text}")))
    }

    /// A failed HTTP request as Go's net/http words it.
    fn go_net_error(&self, e: &reqwest::Error) -> String {
        let mut src: Option<&(dyn std::error::Error + 'static)> = Some(e);
        while let Some(s) = src {
            if let Some(io) = s.downcast_ref::<std::io::Error>()
                && io.kind() == std::io::ErrorKind::ConnectionRefused
            {
                let host = reqwest::Url::parse(&self.endpoint)
                    .ok()
                    .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
                    .unwrap_or_default();
                return format!(
                    "Post \"{}\": dial tcp {host}: connect: connection refused",
                    self.endpoint
                );
            }
            src = s.source();
        }
        format!("Post \"{}\": {e}", self.endpoint)
    }

    /// One JSON-RPC request: its result and the response's Mcp-Session-Id.
    fn request(
        &self,
        method: &str,
        params: J,
        version_override: Option<&str>,
    ) -> Result<(J, Option<String>), String> {
        let id = self.alloc_id();
        self.request_id(id, method, params, version_override)
    }

    fn request_id(
        &self,
        id: i64,
        method: &str,
        params: J,
        version_override: Option<&str>,
    ) -> Result<(J, Option<String>), String> {
        let body = ordered([
            ("jsonrpc", "2.0".into()),
            ("id", J::Int(id)),
            ("method", method.into()),
            ("params", params),
        ]);
        let resp = self.send(method, &body, version_override)?;
        let session_id = resp
            .headers()
            .get("Mcp-Session-Id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let is_sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
        let msg = if is_sse {
            read_sse(resp, id).ok_or_else(|| calling(method, "stream ended without a response"))?
        } else {
            let mut bytes = Vec::new();
            let mut resp = resp;
            resp.read_to_end(&mut bytes)
                .map_err(|e| calling(method, e))?;
            parse(&bytes, true).map_err(|e| calling(method, e))?
        };
        if let Some(err) = msg.get("error").filter(|e| !matches!(e, J::Null)) {
            return Err(calling(method, err.str_at("message")));
        }
        Ok((msg.at("result"), session_id))
    }
}

fn id_matches(msg: &J, id: i64) -> bool {
    match msg.get("id") {
        Some(J::Num(n)) => n.parse::<i64>().ok() == Some(id),
        _ => false,
    }
}

/// Reads SSE events until the response to `id`.
fn read_sse(resp: reqwest::blocking::Response, id: i64) -> Option<J> {
    let mut r = BufReader::new(resp);
    let mut data = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = r.read_line(&mut line).ok()?;
        let l = line.trim_end_matches(['\n', '\r']);
        if n == 0 || l.is_empty() {
            if !data.is_empty() {
                if let Ok(msg) = parse(data.as_bytes(), true)
                    && msg.get("method").is_none()
                    && id_matches(&msg, id)
                {
                    return Some(msg);
                }
                data.clear();
            }
            if n == 0 {
                return None;
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
}
