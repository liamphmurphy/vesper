//! The OpenAI-compatible client and streaming tool-calling agent loop for
//! local/offline runtimes (Ollama, MLX, llama.cpp, LM Studio, LAN servers,
//! the Apple FoundationModels bridge).

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::core::HarnessError;
use crate::gocompat::{go_quote, is_false, is_zero_i64, null_default};

const DEFAULT_MAX_ITERATIONS: usize = 12;
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const DISCOVER_HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MODELS_BODY_LIMIT: usize = 4 << 20;
const ERROR_BODY_LIMIT: usize = 64 << 10;
const COMPLETION_BODY_LIMIT: usize = 16 << 20;

/// Carries the Apple FoundationModels bridge's per-launch bearer token.
pub const APPLE_FOUNDATION_TOKEN_ENV: &str = "VESPER_APPLE_FOUNDATION_TOKEN";

/// Provider kinds .
pub const KIND_OLLAMA: &str = "ollama";
pub const KIND_MLX: &str = "mlx";
pub const KIND_OPENAI_COMPAT: &str = "openai_compat";
pub const KIND_APPLE_FOUNDATION: &str = "apple_foundation";

/// A model advertised by a local provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub owned_by: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub context_window: i64,
}

/// An OpenAI-compatible chat message. Field order and `omitempty` rules
/// are kept stable, so request bodies carry the same JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    #[serde(default, deserialize_with = "null_default")]
    pub role: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub content: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_call_id: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_calls: Vec<ToolCall>,
}

/// An OpenAI-compatible function tool specification.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionSchema,
}

/// A callable function tool.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolFunctionSchema {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The JSON Schema of the arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
}

/// A model-requested tool invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_default")]
    pub function: ToolCallFunction,
}

/// The tool name and its JSON arguments string.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallFunction {
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_default")]
    pub arguments: String,
}

/// Prompt and completion token counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default, deserialize_with = "null_default")]
    pub prompt_tokens: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub completion_tokens: i64,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "null_default"
    )]
    pub total_tokens: i64,
}

/// One streaming chat completion request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatCompletionRequest {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
    pub temperature: Option<f64>,
    /// Sent only when positive.
    pub max_tokens: i64,
}

/// What `chat_completion_stream` reports as the stream arrives; one field is
/// set per delta.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamDelta {
    pub content: String,
    pub finish_reason: String,
    pub usage: Option<TokenUsage>,
}

/// One completion, accumulated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatCompletionResult {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: String,
    pub usage: TokenUsage,
}

/// Runs one tool call. An error's message becomes the tool's (error) output,
/// so the model sees it; see `error_message`.
pub trait ToolExecutor: Send + Sync {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>>;
}

/// An event of the agent loop, written as JSON lines by `local-harness` and
/// read back by `LocalParser`. Tags and `omitempty` rules are kept stable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamEvent {
    /// text_delta | tool_call | tool_result | usage | done | error (the
    /// parser also accepts init | lifecycle).
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub kind: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_call_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_name: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_args: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub tool_output: String,
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "null_default"
    )]
    pub iteration: i64,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub error: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub session_id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub model: String,
}

/// Thread-safe FIFO queue of mid-turn steering messages injected between
/// iterations of [`Client::run_agent_loop`].
#[derive(Clone, Debug, Default)]
pub struct SteerQueue {
    inner: Arc<Mutex<VecDeque<String>>>,
}

impl SteerQueue {
    pub fn new() -> SteerQueue {
        SteerQueue::default()
    }

    /// Enqueues a mid-turn steering message; blank messages are ignored.
    pub fn push(&self, message: impl Into<String>) {
        let msg = message.into();
        if msg.trim().is_empty() {
            return;
        }
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(msg);
    }

    /// Drains all queued steering messages in arrival order.
    pub fn drain(&self) -> Vec<String> {
        let mut q = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }
}

/// Configures `run_agent_loop`.
#[derive(Clone, Default)]
pub struct AgentLoopRequest {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub history: Vec<ChatMessage>,
    pub tools: Vec<ToolDefinition>,
    /// None answers every tool call with an error result.
    pub tool_executor: Option<Arc<dyn ToolExecutor>>,
    /// Optional queue of mid-turn steering messages delivered between iterations.
    pub steer: Option<SteerQueue>,
    /// 0 means the default (12).
    pub max_iterations: usize,
    pub temperature: Option<f64>,
    pub max_tokens: i64,
}

/// A completed agent loop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLoopResult {
    pub final_text: String,
    pub messages: Vec<ChatMessage>,
    pub usage: TokenUsage,
    pub iterations: usize,
    pub max_iterations_reached: bool,
}

/// The error message the model and the event stream see: the `harness:` prefix
/// of `HarnessError::Protocol` is dropped and cancellation reads as
/// "context canceled".
pub fn error_message(e: &HarnessError) -> String {
    match e {
        HarnessError::Protocol(m) => m.clone(),
        HarnessError::Cancelled => "context canceled".to_string(),
        other => other.to_string(),
    }
}

fn protocol(msg: impl Into<String>) -> HarnessError {
    HarnessError::Protocol(msg.into())
}

/// The scheme (as written) and lower-cased host of `raw` as a conventional
/// URL parser splits them. The url crate follows WHATWG instead, which accepts
/// `http:///host` as host "host" where this sees no host.
fn go_url_scheme_host(raw: &str) -> Result<(String, String), String> {
    let raw = raw.split('#').next().unwrap_or_default();
    let mut scheme = "";
    let mut rest = raw;
    for (i, c) in raw.char_indices() {
        match c {
            'a'..='z' | 'A'..='Z' => {}
            '0'..='9' | '+' | '-' | '.' if i > 0 => {}
            ':' if i == 0 => return Err("missing protocol scheme".to_string()),
            ':' => {
                scheme = &raw[..i];
                rest = &raw[i + 1..];
                break;
            }
            _ => break,
        }
    }
    let rest = rest.split('?').next().unwrap_or_default();
    let Some(after) = rest.strip_prefix("//") else {
        return Ok((scheme.to_string(), String::new()));
    };
    let authority = after.split('/').next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        match bracketed.find(']') {
            Some(end) => &bracketed[..end],
            None => return Err("missing ']' in host".to_string()),
        }
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    Ok((scheme.to_string(), host.trim().to_lowercase()))
}

/// `addr` with an IPv4-mapped IPv6 address unwrapped.
fn unmap(addr: IpAddr) -> IpAddr {
    match addr {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(addr, IpAddr::V4),
        v4 => v4,
    }
}

fn in_v4(a: Ipv4Addr, net: [u8; 4], bits: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
    u32::from(a) & mask == u32::from(Ipv4Addr::from(net)) & mask
}

fn in_v6(a: Ipv6Addr, first: u16, bits: u32) -> bool {
    let mask = u16::MAX.checked_shl(16 - bits).unwrap_or(0);
    a.segments()[0] & mask == first & mask
}

/// Unspecified, multicast or link-local: never a model server.
fn forbidden_addr(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(a) => a.is_unspecified() || a.is_multicast() || in_v4(a, [169, 254, 0, 0], 16),
        IpAddr::V6(a) => a.is_unspecified() || a.is_multicast() || in_v6(a, 0xfe80, 10),
    }
}

/// Loopback, RFC1918, Tailscale CGNAT or IPv6 ULA.
fn private_addr(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(a) => {
            a.is_loopback()
                || in_v4(a, [10, 0, 0, 0], 8)
                || in_v4(a, [172, 16, 0, 0], 12)
                || in_v4(a, [192, 168, 0, 0], 16)
                || in_v4(a, [100, 64, 0, 0], 10)
        }
        IpAddr::V6(a) => a.is_loopback() || in_v6(a, 0xfc00, 7),
    }
}

/// Permits loopback, private RFC1918 / Tailscale LAN addresses and HTTPS
/// endpoints; rejects link-local metadata addresses, non-HTTP schemes and
/// plain HTTP to public hosts.
pub fn validate_local_base_url(raw: &str) -> Result<(), HarnessError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(protocol("localmodel: base_url is required"));
    }
    let (written_scheme, host) = go_url_scheme_host(raw)
        .map_err(|e| protocol(format!("localmodel: invalid base_url: {e}")))?;
    let scheme = written_scheme.to_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(protocol(format!(
            "localmodel: unsupported URL scheme {} (must be http or https)",
            go_quote(&written_scheme)
        )));
    }
    if host.is_empty() {
        return Err(protocol("localmodel: base_url must include a host"));
    }
    if host == "metadata.google.internal"
        || host == "metadata"
        || host.ends_with(".metadata.google.internal")
    {
        return Err(protocol(format!(
            "localmodel: metadata host {} is not allowed",
            go_quote(&host)
        )));
    }
    if let Ok(addr) = host.parse::<IpAddr>() {
        let addr = unmap(addr);
        if forbidden_addr(addr) {
            return Err(protocol(format!(
                "localmodel: address {} is not allowed",
                go_quote(&host)
            )));
        }
        if scheme == "https" || private_addr(addr) {
            return Ok(());
        }
        return Err(protocol(format!(
            "localmodel: plain http is only allowed for loopback, RFC1918, or Tailscale addresses (got {})",
            go_quote(&host)
        )));
    }
    if scheme == "https"
        || host == "localhost"
        || host.ends_with(".localhost")
        || host == "host.docker.internal"
        || host.ends_with(".local")
        || host.ends_with(".ts.net")
    {
        return Ok(());
    }
    Err(protocol(format!(
        "localmodel: plain http host {} must be localhost, host.docker.internal, a private/Tailscale IP, or use https",
        go_quote(&host)
    )))
}

/// Whether `raw` is an HTTP(S) URL on a strict loopback host (127.0.0.0/8,
/// ::1, or exactly "localhost").
pub fn is_loopback_url(raw: &str) -> bool {
    let Ok((scheme, host)) = go_url_scheme_host(raw.trim()) else {
        return false;
    };
    let scheme = scheme.to_lowercase();
    if (scheme != "http" && scheme != "https") || host.is_empty() {
        return false;
    }
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|a| unmap(a).is_loopback())
}

/// The bearer token for a provider: its configured key, else, only for an
/// `apple_foundation` provider on a loopback URL, the bridge's per-launch
/// token from `VESPER_APPLE_FOUNDATION_TOKEN`.
pub fn effective_api_key(kind: &str, base_url: &str, configured_api_key: &str) -> String {
    let bridge_token = std::env::var(APPLE_FOUNDATION_TOKEN_ENV).unwrap_or_default();
    effective_api_key_with(kind, base_url, configured_api_key, &bridge_token)
}

/// `effective_api_key` with the bridge token passed in rather than read from
/// the environment. The token never reaches another kind or a non-loopback
/// host.
pub fn effective_api_key_with(
    kind: &str,
    base_url: &str,
    configured_api_key: &str,
    bridge_token: &str,
) -> String {
    if !configured_api_key.is_empty() {
        return configured_api_key.to_string();
    }
    if kind.trim() != KIND_APPLE_FOUNDATION || !is_loopback_url(base_url) {
        return String::new();
    }
    bridge_token.trim().to_string()
}

/// The OpenAI /v1 base and the root (for Ollama's /api/tags).
fn normalize_endpoints(base_url: &str) -> (String, String) {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.to_lowercase().ends_with("/v1") {
        let root = trimmed[..trimmed.len() - 3].trim_end_matches('/');
        return (trimmed.to_string(), root.to_string());
    }
    (format!("{trimmed}/v1"), trimmed.to_string())
}

/// Awaits `fut` unless `cancel` fires first.
async fn cancellable<T>(
    cancel: &CancellationToken,
    fut: impl Future<Output = T>,
) -> Result<T, HarnessError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(HarnessError::Cancelled),
        v = fut => Ok(v),
    }
}

/// Up to `limit` bytes of the body, silently truncated.
async fn read_limited(
    resp: reqwest::Response,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, HarnessError> {
    let mut stream = resp.bytes_stream();
    let mut out = Vec::new();
    while out.len() < limit {
        match cancellable(cancel, stream.next()).await? {
            Some(chunk) => {
                let chunk = chunk.map_err(|e| protocol(e.to_string()))?;
                let take = chunk.len().min(limit - out.len());
                out.extend_from_slice(&chunk[..take]);
            }
            None => break,
        }
    }
    Ok(out)
}

/// Talks to local and LAN OpenAI-compatible / Ollama endpoints.
#[derive(Clone, Debug)]
pub struct Client {
    http: reqwest::Client,
}

impl Default for Client {
    fn default() -> Self {
        Client::new(None)
    }
}

impl Client {
    /// A client over `http`, or one with a 5-minute request timeout.
    pub fn new(http: Option<reqwest::Client>) -> Client {
        let http = http.unwrap_or_else(|| {
            reqwest::Client::builder()
                .timeout(DEFAULT_HTTP_TIMEOUT)
                .build()
                .unwrap_or_default()
        });
        Client { http }
    }

    /// Queries /v1/models, falling back to Ollama's /api/tags; sorted by ID.
    pub async fn discover_models(
        &self,
        base_url: &str,
        api_key: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<DiscoveredModel>, HarnessError> {
        validate_local_base_url(base_url)?;
        let (v1_base, root_base) = normalize_endpoints(base_url);
        let first = self
            .fetch_models(
                &format!("{v1_base}/models"),
                api_key,
                cancel,
                parse_openai_models,
            )
            .await;
        if let Ok(models) = &first
            && !models.is_empty()
        {
            return Ok(dedupe_and_sort_models(models.clone()));
        }
        if cancel.is_cancelled() {
            return Err(HarnessError::Cancelled);
        }
        let ollama = self
            .fetch_models(
                &format!("{root_base}/api/tags"),
                api_key,
                cancel,
                parse_ollama_tags,
            )
            .await;
        if let Ok(models) = ollama
            && !models.is_empty()
        {
            return Ok(dedupe_and_sort_models(models));
        }
        // /v1/models answered 200 with an empty list, or its error stands.
        first.map(|_| Vec::new())
    }

    async fn fetch_models(
        &self,
        endpoint: &str,
        api_key: &str,
        cancel: &CancellationToken,
        parse: fn(&str, &[u8]) -> Result<Vec<DiscoveredModel>, HarnessError>,
    ) -> Result<Vec<DiscoveredModel>, HarnessError> {
        let mut req = self
            .http
            .get(endpoint)
            .header("Accept", "application/json")
            .timeout(DISCOVER_HTTP_TIMEOUT);
        if !api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {api_key}"));
        }
        let resp = cancellable(cancel, req.send())
            .await?
            .map_err(|e| protocol(e.to_string()))?;
        let status = resp.status();
        let body = read_limited(resp, MODELS_BODY_LIMIT, cancel).await?;
        if !status.is_success() {
            return Err(protocol(format!(
                "localmodel: GET {endpoint} returned {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&body).trim()
            )));
        }
        parse(endpoint, &body)
    }

    /// Streams POST /v1/chat/completions, parsing OpenAI SSE chunks
    /// (delta.content, delta.tool_calls, usage). A bridge that ignores
    /// stream=true and answers with one JSON body works too.
    pub async fn chat_completion_stream(
        &self,
        req: &ChatCompletionRequest,
        on_delta: &mut (dyn FnMut(StreamDelta) + Send),
        cancel: &CancellationToken,
    ) -> Result<ChatCompletionResult, HarnessError> {
        validate_local_base_url(&req.base_url)?;
        if req.model.trim().is_empty() {
            return Err(protocol("localmodel: model is required"));
        }
        let (v1_base, _) = normalize_endpoints(&req.base_url);
        let endpoint = format!("{v1_base}/chat/completions");

        // A map, so the top-level keys serialize sorted.
        let mut payload = serde_json::Map::new();
        payload.insert("model".into(), Value::from(req.model.clone()));
        payload.insert("messages".into(), serde_json::to_value(&req.messages)?);
        payload.insert("stream".into(), Value::Bool(true));
        payload.insert(
            "stream_options".into(),
            serde_json::json!({"include_usage": true}),
        );
        if !req.tools.is_empty() {
            payload.insert("tools".into(), serde_json::to_value(&req.tools)?);
        }
        if let Some(t) = req.temperature {
            payload.insert("temperature".into(), Value::from(t));
        }
        if req.max_tokens > 0 {
            payload.insert("max_tokens".into(), Value::from(req.max_tokens));
        }
        let body = serde_json::to_vec(&Value::Object(payload))?;

        let mut http_req = self
            .http
            .post(&endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream, application/json")
            .body(body);
        if !req.api_key.is_empty() {
            http_req = http_req.header("Authorization", format!("Bearer {}", req.api_key));
        }
        let resp = cancellable(cancel, http_req.send())
            .await?
            .map_err(|e| protocol(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let err_body = read_limited(resp, ERROR_BODY_LIMIT, cancel).await?;
            return Err(protocol(format!(
                "localmodel: POST {endpoint} returned {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&err_body).trim()
            )));
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_lowercase();
        if content_type.contains("application/json") && !content_type.contains("text/event-stream")
        {
            let body = read_limited(resp, COMPLETION_BODY_LIMIT, cancel).await?;
            return parse_non_streaming_completion(&body, on_delta);
        }
        parse_sse_completion(resp, on_delta, cancel).await
    }

    /// Runs the streaming tool-calling loop: each completion's tool calls go
    /// to the executor and their results back to the model, until a reply
    /// without tool calls or `max_iterations`. Events go to `on_event`.
    pub async fn run_agent_loop(
        &self,
        req: &AgentLoopRequest,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
        cancel: &CancellationToken,
    ) -> Result<AgentLoopResult, HarnessError> {
        validate_local_base_url(&req.base_url)?;
        if req.model.trim().is_empty() {
            return Err(protocol("localmodel: model is required"));
        }
        let max_iter = if req.max_iterations == 0 {
            DEFAULT_MAX_ITERATIONS
        } else {
            req.max_iterations
        };
        let event = |kind: &str, iteration: usize| StreamEvent {
            kind: kind.to_string(),
            iteration: i64::try_from(iteration).unwrap_or(i64::MAX),
            model: req.model.clone(),
            ..StreamEvent::default()
        };

        let mut messages = Vec::with_capacity(req.history.len() + 2);
        if !req.system_prompt.trim().is_empty() {
            messages.push(ChatMessage {
                role: "system".into(),
                content: req.system_prompt.clone(),
                ..ChatMessage::default()
            });
        }
        messages.extend(req.history.iter().cloned());
        if !req.user_prompt.trim().is_empty() {
            messages.push(ChatMessage {
                role: "user".into(),
                content: req.user_prompt.clone(),
                ..ChatMessage::default()
            });
        }

        let mut total = TokenUsage::default();
        let mut last_content = String::new();

        let drain_steers = |messages: &mut Vec<ChatMessage>| -> bool {
            let Some(q) = &req.steer else {
                return false;
            };
            let steers = q.drain();
            if steers.is_empty() {
                return false;
            }
            for s in steers {
                messages.push(ChatMessage {
                    role: "user".into(),
                    content: s,
                    ..ChatMessage::default()
                });
            }
            true
        };

        for iter in 1..=max_iter {
            if cancel.is_cancelled() {
                return Err(HarnessError::Cancelled);
            }
            drain_steers(&mut messages);
            let completion_req = ChatCompletionRequest {
                base_url: req.base_url.clone(),
                api_key: req.api_key.clone(),
                model: req.model.clone(),
                messages: messages.clone(),
                tools: req.tools.clone(),
                temperature: req.temperature,
                max_tokens: req.max_tokens,
            };
            let mut on_delta = |d: StreamDelta| {
                if !d.content.is_empty() {
                    on_event(StreamEvent {
                        text: d.content,
                        ..event("text_delta", iter)
                    });
                }
            };
            let comp = match self
                .chat_completion_stream(&completion_req, &mut on_delta, cancel)
                .await
            {
                Ok(c) => c,
                Err(e) => {
                    on_event(StreamEvent {
                        error: error_message(&e),
                        is_error: true,
                        ..event("error", iter)
                    });
                    return Err(e);
                }
            };

            total.prompt_tokens += comp.usage.prompt_tokens;
            total.completion_tokens += comp.usage.completion_tokens;
            total.total_tokens = total.prompt_tokens + total.completion_tokens;
            if comp.usage.prompt_tokens > 0 || comp.usage.completion_tokens > 0 {
                on_event(StreamEvent {
                    usage: Some(comp.usage),
                    ..event("usage", iter)
                });
            }
            if !comp.content.is_empty() {
                last_content.clone_from(&comp.content);
            }
            messages.push(ChatMessage {
                role: "assistant".into(),
                content: comp.content,
                tool_calls: comp.tool_calls.clone(),
                ..ChatMessage::default()
            });

            if comp.tool_calls.is_empty() {
                if drain_steers(&mut messages) && iter < max_iter {
                    continue;
                }
                on_event(StreamEvent {
                    text: last_content.clone(),
                    usage: Some(total),
                    ..event("done", iter)
                });
                return Ok(AgentLoopResult {
                    final_text: last_content,
                    messages,
                    usage: total,
                    iterations: iter,
                    max_iterations_reached: false,
                });
            }

            for tc in comp.tool_calls {
                if cancel.is_cancelled() {
                    return Err(HarnessError::Cancelled);
                }
                on_event(StreamEvent {
                    tool_call_id: tc.id.clone(),
                    tool_name: tc.function.name.clone(),
                    tool_args: tc.function.arguments.clone(),
                    ..event("tool_call", iter)
                });
                let (output, is_error) = match &req.tool_executor {
                    None => ("tool execution is not configured".to_string(), true),
                    Some(exec) => {
                        let run = exec.execute(&tc.function.name, &tc.function.arguments);
                        match cancellable(cancel, run).await? {
                            Ok(out) => (out, false),
                            Err(_) if cancel.is_cancelled() => {
                                return Err(HarnessError::Cancelled);
                            }
                            Err(e) => (error_message(&e), true),
                        }
                    }
                };
                on_event(StreamEvent {
                    tool_call_id: tc.id.clone(),
                    tool_name: tc.function.name.clone(),
                    tool_output: output.clone(),
                    is_error,
                    ..event("tool_result", iter)
                });
                // Cap what enters the local model's conversation history while
                // keeping both head and tail (where errors/summaries live).
                let model_output = crate::core::clip_head_tail(
                    &output,
                    crate::core::DEFAULT_MODEL_TOOL_OUTPUT_BYTES,
                );
                messages.push(ChatMessage {
                    role: "tool".into(),
                    tool_call_id: tc.id,
                    name: tc.function.name,
                    content: model_output,
                    ..ChatMessage::default()
                });
            }
        }

        on_event(StreamEvent {
            text: last_content.clone(),
            usage: Some(total),
            ..event("done", max_iter)
        });
        Ok(AgentLoopResult {
            final_text: last_content,
            messages,
            usage: total,
            iterations: max_iter,
            max_iterations_reached: true,
        })
    }
}

#[derive(Deserialize)]
struct OpenAiModels {
    #[serde(default, deserialize_with = "null_default")]
    data: Vec<OpenAiModel>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OpenAiModel {
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(deserialize_with = "null_default")]
    owned_by: String,
    #[serde(deserialize_with = "null_default")]
    context_window: i64,
    #[serde(deserialize_with = "null_default")]
    context_length: i64,
    #[serde(deserialize_with = "null_default")]
    max_context_length: i64,
    #[serde(deserialize_with = "null_default")]
    max_model_len: i64,
}

fn parse_openai_models(endpoint: &str, body: &[u8]) -> Result<Vec<DiscoveredModel>, HarnessError> {
    let parsed: OpenAiModels = serde_json::from_slice(body)
        .map_err(|e| protocol(format!("localmodel: decode {endpoint}: {e}")))?;
    Ok(parsed
        .data
        .into_iter()
        .filter(|m| !m.id.trim().is_empty())
        .map(|m| {
            let context_window = [
                m.context_window,
                m.context_length,
                m.max_context_length,
                m.max_model_len,
            ]
            .into_iter()
            .find(|&n| n != 0)
            .unwrap_or(0);
            DiscoveredModel {
                id: m.id.trim().to_string(),
                owned_by: m.owned_by.trim().to_string(),
                context_window,
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct OllamaTags {
    #[serde(default, deserialize_with = "null_default")]
    models: Vec<OllamaTag>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OllamaTag {
    #[serde(deserialize_with = "null_default")]
    name: String,
    #[serde(deserialize_with = "null_default")]
    model: String,
    #[serde(deserialize_with = "null_default")]
    details: OllamaDetails,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct OllamaDetails {
    #[serde(deserialize_with = "null_default")]
    family: String,
}

fn parse_ollama_tags(endpoint: &str, body: &[u8]) -> Result<Vec<DiscoveredModel>, HarnessError> {
    let parsed: OllamaTags = serde_json::from_slice(body)
        .map_err(|e| protocol(format!("localmodel: decode {endpoint}: {e}")))?;
    Ok(parsed
        .models
        .into_iter()
        .filter_map(|m| {
            let id = match m.name.trim() {
                "" => m.model.trim().to_string(),
                name => name.to_string(),
            };
            if id.is_empty() {
                return None;
            }
            let owned_by = if m.details.family.is_empty() {
                "ollama".to_string()
            } else {
                m.details.family
            };
            Some(DiscoveredModel {
                id,
                owned_by,
                context_window: 0,
            })
        })
        .collect())
}

fn dedupe_and_sort_models(models: Vec<DiscoveredModel>) -> Vec<DiscoveredModel> {
    let mut seen: BTreeMap<String, DiscoveredModel> = BTreeMap::new();
    for m in models {
        match seen.get_mut(&m.id) {
            None => {
                seen.insert(m.id.clone(), m);
            }
            Some(existing) => {
                if existing.owned_by.is_empty() {
                    existing.owned_by = m.owned_by;
                }
                if existing.context_window == 0 {
                    existing.context_window = m.context_window;
                }
            }
        }
    }
    seen.into_values().collect()
}

#[derive(Deserialize)]
struct NonStreamingCompletion {
    #[serde(default, deserialize_with = "null_default")]
    choices: Vec<NonStreamingChoice>,
    #[serde(default)]
    usage: Option<TokenUsage>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct NonStreamingChoice {
    #[serde(deserialize_with = "null_default")]
    finish_reason: String,
    #[serde(deserialize_with = "null_default")]
    message: ChatMessage,
}

fn parse_non_streaming_completion(
    body: &[u8],
    on_delta: &mut (dyn FnMut(StreamDelta) + Send),
) -> Result<ChatCompletionResult, HarnessError> {
    let resp: NonStreamingCompletion = serde_json::from_slice(body)
        .map_err(|e| protocol(format!("localmodel: decode completion JSON: {e}")))?;
    let mut out = ChatCompletionResult::default();
    if let Some(first) = resp.choices.into_iter().next() {
        out.content = first.message.content;
        out.tool_calls = first.message.tool_calls;
        out.finish_reason = first.finish_reason;
    }
    if let Some(u) = resp.usage {
        out.usage = u;
    }
    if !out.content.is_empty() {
        on_delta(StreamDelta {
            content: out.content.clone(),
            ..StreamDelta::default()
        });
    }
    if let Some(u) = resp.usage {
        on_delta(StreamDelta {
            usage: Some(u),
            ..StreamDelta::default()
        });
    }
    Ok(out)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SseChunk {
    #[serde(deserialize_with = "null_default")]
    choices: Vec<SseChoice>,
    usage: Option<TokenUsage>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SseChoice {
    finish_reason: Option<String>,
    #[serde(deserialize_with = "null_default")]
    delta: SseDelta,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SseDelta {
    #[serde(deserialize_with = "null_default")]
    content: String,
    #[serde(deserialize_with = "null_default")]
    tool_calls: Vec<SseToolCall>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SseToolCall {
    #[serde(deserialize_with = "null_default")]
    index: i64,
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    function: ToolCallFunction,
}

/// Accumulates SSE `data:` chunks into one completion.
#[derive(Default)]
struct SseAccumulator {
    content: String,
    /// Keyed by the chunk's tool index, so calls come out in index order.
    tools: BTreeMap<i64, ToolCall>,
    finish_reason: String,
    usage: TokenUsage,
}

impl SseAccumulator {
    /// Handles one line; true once `data: [DONE]` arrives.
    fn line(&mut self, line: &[u8], on_delta: &mut (dyn FnMut(StreamDelta) + Send)) -> bool {
        let line = String::from_utf8_lossy(line);
        let Some(data) = line.trim().strip_prefix("data:") else {
            return false;
        };
        let data = data.trim();
        if data == "[DONE]" {
            return true;
        }
        // Unparseable chunks are skipped.
        let Ok(chunk) = serde_json::from_str::<SseChunk>(data) else {
            return false;
        };
        if let Some(u) = chunk.usage {
            self.usage = u;
            on_delta(StreamDelta {
                usage: Some(u),
                ..StreamDelta::default()
            });
        }
        for ch in chunk.choices {
            if !ch.delta.content.is_empty() {
                self.content.push_str(&ch.delta.content);
                on_delta(StreamDelta {
                    content: ch.delta.content,
                    ..StreamDelta::default()
                });
            }
            for tc in ch.delta.tool_calls {
                let acc = self.tools.entry(tc.index).or_insert_with(|| ToolCall {
                    kind: "function".into(),
                    ..ToolCall::default()
                });
                if !tc.id.is_empty() {
                    acc.id = tc.id;
                }
                if !tc.kind.is_empty() {
                    acc.kind = tc.kind;
                }
                acc.function.name.push_str(&tc.function.name);
                acc.function.arguments.push_str(&tc.function.arguments);
            }
            if let Some(reason) = ch.finish_reason.filter(|r| !r.is_empty()) {
                self.finish_reason.clone_from(&reason);
                on_delta(StreamDelta {
                    finish_reason: reason,
                    ..StreamDelta::default()
                });
            }
        }
        false
    }

    fn finish(self) -> ChatCompletionResult {
        let tool_calls = self
            .tools
            .into_values()
            .enumerate()
            .map(|(i, mut tc)| {
                if tc.id.is_empty() {
                    tc.id = format!("call_{}", i + 1);
                }
                if tc.kind.is_empty() {
                    tc.kind = "function".into();
                }
                tc
            })
            .collect();
        ChatCompletionResult {
            content: self.content,
            tool_calls,
            finish_reason: self.finish_reason,
            usage: self.usage,
        }
    }
}

async fn parse_sse_completion(
    resp: reqwest::Response,
    on_delta: &mut (dyn FnMut(StreamDelta) + Send),
    cancel: &CancellationToken,
) -> Result<ChatCompletionResult, HarnessError> {
    let mut stream = resp.bytes_stream();
    let mut acc = SseAccumulator::default();
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let Some(chunk) = cancellable(cancel, stream.next()).await? else {
            // EOF: a last line without a newline still counts.
            if !pending.is_empty() {
                acc.line(&pending, on_delta);
            }
            break;
        };
        pending.extend_from_slice(&chunk.map_err(|e| protocol(e.to_string()))?);
        let mut done = false;
        while let Some(nl) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=nl).collect();
            if acc.line(&line, on_delta) {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    Ok(acc.finish())
}
