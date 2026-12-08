//! The slice of an MCP streamable-HTTP client `local-harness` needs: connect,
//! list tools, call tools, close. Go uses the go-sdk client; this speaks the
//! same requests on the wire (see `testdata/local_golden_*.json`):
//!
//! - It probes `server/discover` (protocol 2026-07-28, stateless: every
//!   request carries the client's `_meta`) and falls back to the legacy
//!   `initialize` handshake (2025-11-25, `Mcp-Session-Id`) on any error.
//! - Responses may be JSON or an SSE stream; server-initiated requests and
//!   notifications on that stream are ignored.
//!
//! Unlike go-sdk it opens no standalone GET stream for server-initiated
//! messages: the local harness advertises no capability a server would call
//! back into (roots are never listed), so there's nothing to receive.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::core::HarnessError;
use crate::gocompat::{go_quote, null_default};

const MODERN_PROTOCOL: &str = "2026-07-28";
const LEGACY_PROTOCOL: &str = "2025-11-25";
/// go-sdk v1.9's supported versions, newest first; an `initialize` answer
/// outside them fails the connection.
const SUPPORTED_PROTOCOLS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
const CLIENT_NAME: &str = "vesper-local-harness";
const CLIENT_VERSION: &str = "1";
const SESSION_ID_HEADER: &str = "Mcp-Session-Id";
const PROTOCOL_VERSION_HEADER: &str = "Mcp-Protocol-Version";
/// Closing is best effort; a hung server mustn't hold the turn open.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// One tool from `tools/list`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct McpTool {
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Option<Value>,
    pub annotations: Option<McpToolAnnotations>,
}

/// The MCP tool hints the read-only filter honors.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct McpToolAnnotations {
    #[serde(rename = "readOnlyHint", deserialize_with = "null_default")]
    pub read_only_hint: bool,
    #[serde(rename = "destructiveHint")]
    pub destructive_hint: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ListToolsResult {
    #[serde(deserialize_with = "null_default")]
    tools: Vec<McpTool>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CallToolResult {
    #[serde(deserialize_with = "null_default")]
    content: Vec<Value>,
    #[serde(rename = "isError", deserialize_with = "null_default")]
    is_error: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DiscoverResult {
    #[serde(rename = "supportedVersions", deserialize_with = "null_default")]
    supported_versions: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct InitializeResult {
    #[serde(rename = "protocolVersion", deserialize_with = "null_default")]
    protocol_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    /// Before a protocol is negotiated (the discover probe sends its own
    /// version header; initialize sends none).
    Connecting,
    /// Stateless 2026-07-28: `_meta` on every request, no session.
    Modern,
    /// initialize-negotiated version and the server's session, if any.
    Legacy {
        version: String,
        session_id: Option<String>,
    },
}

/// A connected MCP client session.
pub struct McpSession {
    http: reqwest::Client,
    endpoint: String,
    token: String,
    next_id: AtomicI64,
    mode: Mode,
}

/// The `_meta` the 2026-07-28 protocol carries on every request.
fn client_meta() -> Value {
    json!({
        "io.modelcontextprotocol/clientCapabilities": {"roots": {"listChanged": true}},
        "io.modelcontextprotocol/clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
        "io.modelcontextprotocol/protocolVersion": MODERN_PROTOCOL,
    })
}

fn rpc_error(method: &str, msg: impl std::fmt::Display) -> HarnessError {
    HarnessError::Protocol(format!("calling {}: {msg}", go_quote(method)))
}

/// The JSON-RPC response to request `id` in an SSE body, skipping the
/// server's own requests and notifications.
fn find_sse_response(body: &str, id: i64) -> Option<Value> {
    let mut data = String::new();
    for line in body.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if !data.is_empty() {
                if let Ok(msg) = serde_json::from_str::<Value>(&data)
                    && msg.get("id").and_then(Value::as_i64) == Some(id)
                {
                    return Some(msg);
                }
                data.clear();
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    None
}

impl McpSession {
    /// Connects to `endpoint`, authorizing with `token` when set. `timeout`
    /// bounds every request, tool calls included (Go's http.Client.Timeout).
    pub async fn connect(
        endpoint: &str,
        token: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<McpSession, HarnessError> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| HarnessError::Protocol(e.to_string()))?;
        let mut session = McpSession {
            http,
            endpoint: endpoint.to_string(),
            token: token.to_string(),
            next_id: AtomicI64::new(1),
            mode: Mode::Connecting,
        };
        let discover = session
            .request(
                "server/discover",
                json!({"_meta": client_meta()}),
                Some(MODERN_PROTOCOL),
                cancel,
            )
            .await;
        if let Ok((res, _)) = discover {
            let res: DiscoverResult = serde_json::from_value(res).unwrap_or_default();
            if res.supported_versions.iter().any(|v| v == MODERN_PROTOCOL) {
                session.mode = Mode::Modern;
                return Ok(session);
            }
        }
        if cancel.is_cancelled() {
            return Err(HarnessError::Cancelled);
        }

        let (init, session_id) = session
            .request(
                "initialize",
                json!({
                    "clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
                    "protocolVersion": LEGACY_PROTOCOL,
                    "capabilities": {"roots": {"listChanged": true}},
                }),
                None,
                cancel,
            )
            .await?;
        let init: InitializeResult = serde_json::from_value(init).unwrap_or_default();
        if !SUPPORTED_PROTOCOLS.contains(&init.protocol_version.as_str()) {
            return Err(HarnessError::Protocol(format!(
                "unsupported protocol version: {}",
                go_quote(&init.protocol_version)
            )));
        }
        session.mode = Mode::Legacy {
            version: init.protocol_version,
            session_id,
        };
        session
            .notify("notifications/initialized", json!({}), cancel)
            .await?;
        Ok(session)
    }

    /// One page of tools, as go-sdk's `ListTools` returns.
    pub async fn list_tools(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<McpTool>, HarnessError> {
        let params = self.params(Map::new());
        let (res, _) = self.request("tools/list", params, None, cancel).await?;
        let res: ListToolsResult = serde_json::from_value(res)?;
        Ok(res.tools)
    }

    /// Calls a tool. Text content joins with newlines; other content is
    /// passed as its JSON. A tool-reported error comes back as `Err` with
    /// that text.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        cancel: &CancellationToken,
    ) -> Result<String, HarnessError> {
        let mut params = Map::new();
        params.insert("name".into(), Value::from(name));
        params.insert("arguments".into(), arguments);
        let (res, _) = self
            .request("tools/call", self.params(params), None, cancel)
            .await?;
        let res: CallToolResult = serde_json::from_value(res)?;
        let parts: Vec<String> = res
            .content
            .iter()
            .map(
                |c| match (c.get("type").and_then(Value::as_str), c.get("text")) {
                    (Some("text"), Some(Value::String(t))) => t.clone(),
                    _ => c.to_string(),
                },
            )
            .collect();
        let out = parts.join("\n");
        if res.is_error {
            return Err(HarnessError::Protocol(out));
        }
        Ok(out)
    }

    /// Ends a legacy session with DELETE; a stateless session has nothing
    /// to end. Best effort, as go-sdk's Close is.
    pub async fn close(&self) {
        let Mode::Legacy {
            version,
            session_id: Some(id),
        } = &self.mode
        else {
            return;
        };
        let mut req = self
            .http
            .delete(&self.endpoint)
            .header(PROTOCOL_VERSION_HEADER, version)
            .header(SESSION_ID_HEADER, id)
            .timeout(CLOSE_TIMEOUT);
        if !self.token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.token));
        }
        // The turn is over either way; a failed DELETE only leaves the
        // server to expire the session.
        let _ = req.send().await;
    }

    fn params(&self, mut params: Map<String, Value>) -> Value {
        if self.mode == Mode::Modern {
            params.insert("_meta".into(), client_meta());
        }
        Value::Object(params)
    }

    fn post(&self, body: &Value, version_override: Option<&str>) -> reqwest::RequestBuilder {
        let mut req = self
            .http
            .post(&self.endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(body.to_string());
        if !self.token.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", self.token));
        }
        let version = match (&self.mode, version_override) {
            (_, Some(v)) => Some(v),
            (Mode::Modern, None) => Some(MODERN_PROTOCOL),
            (Mode::Legacy { version, .. }, None) => Some(version.as_str()),
            (Mode::Connecting, None) => None,
        };
        if let Some(v) = version {
            req = req.header(PROTOCOL_VERSION_HEADER, v);
        }
        if let Mode::Legacy {
            session_id: Some(id),
            ..
        } = &self.mode
        {
            req = req.header(SESSION_ID_HEADER, id);
        }
        req
    }

    async fn send(
        &self,
        method: &str,
        req: reqwest::RequestBuilder,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, HarnessError> {
        let resp = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(HarnessError::Cancelled),
            r = req.send() => r.map_err(|e| rpc_error(method, e))?,
        };
        if !resp.status().is_success() {
            return Err(rpc_error(method, resp.status()));
        }
        Ok(resp)
    }

    /// Sends one JSON-RPC request; the result comes back with the
    /// response's `Mcp-Session-Id`, which only `initialize` adopts.
    async fn request(
        &self,
        method: &str,
        params: Value,
        version_override: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(Value, Option<String>), HarnessError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let resp = self
            .send(method, self.post(&body, version_override), cancel)
            .await?;
        let session_id = resp
            .headers()
            .get(SESSION_ID_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let is_sse = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_lowercase().contains("text/event-stream"));
        let msg = if is_sse {
            self.read_sse(method, resp, id, cancel).await?
        } else {
            let bytes = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(HarnessError::Cancelled),
                b = resp.bytes() => b.map_err(|e| rpc_error(method, e))?,
            };
            serde_json::from_slice(&bytes).map_err(|e| rpc_error(method, e))?
        };
        if let Some(err) = msg.get("error") {
            let text = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(rpc_error(method, text));
        }
        Ok((
            msg.get("result").cloned().unwrap_or(Value::Null),
            session_id,
        ))
    }

    /// Reads an SSE response until the answer to `id` arrives.
    async fn read_sse(
        &self,
        method: &str,
        resp: reqwest::Response,
        id: i64,
        cancel: &CancellationToken,
    ) -> Result<Value, HarnessError> {
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::new();
        loop {
            let next = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(HarnessError::Cancelled),
                n = stream.next() => n,
            };
            match next {
                Some(chunk) => buf.extend_from_slice(&chunk.map_err(|e| rpc_error(method, e))?),
                None => break,
            }
            // Only complete events (ending in a blank line) can be the answer.
            let text = String::from_utf8_lossy(&buf);
            if let Some(end) = text.rfind("\n\n")
                && let Some(msg) = find_sse_response(&text[..end + 2], id)
            {
                return Ok(msg);
            }
        }
        find_sse_response(&String::from_utf8_lossy(&buf), id)
            .ok_or_else(|| rpc_error(method, "stream ended without a response"))
    }

    async fn notify(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<(), HarnessError> {
        let body = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.send(method, self.post(&body, None), cancel).await?;
        Ok(())
    }
}
