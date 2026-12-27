//! Driving agy over `agy acp --stdio` (JSON-RPC), one turn or a warm session
//! kept across turns, and over `agy -p --output-format stream-json` for
//! image-generation turns (see `uses_stream_json`).
//!
//! Steering: agy can't take a pushed mid-turn message. Its hooks claim
//! pending steers from Vesper instead (PreInvocation/PostInvocation inject
//! them as user messages, Stop continues the turn with them), so
//! `AgyControl::steer` answers `SteerDeferred` and reports external delivery,
//! and `interrupt` sends `session/cancel`.
//!
//! Cancellation is explicit (it does not wait for the killed process to close
//! stdout): every read races the `CancellationToken`, and a
//! cancelled turn returns `HarnessError::Cancelled`. A cancelled warm session
//! is marked dead, as its stream may still carry the abandoned turn.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::AsyncWriteExt;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{
    AgyParser, Antigravity, antigravity_tool, model_and_effort, note_images, option_on,
    prompt_text, raw_text, uses_stream_json,
};
use crate::agentdef::{HARNESS_ANTIGRAVITY, OPTION_NO_TOOLS, Resolved};
use crate::core::{
    ActivityPhase, ActivityTracker, Event, EventBody, HarnessError, Invocation, Parser, PriceTable,
    ReplyScanner, ToolCallEvent, ToolResultEvent, Turn, TurnResult, Workspace,
    agy_vesper_tool_name, clip, thinking_event, usage_limit,
};
use crate::gocompat::null_default;
use crate::session::{
    BoxedWriter, LineReader, LineWriter, PersistentSession, PersistentSessionHarness,
    PolicyDecision, PolicyFn, SessionCallbacks, SessionControl, SessionHarness, SessionIo,
    check_policy,
};

type Writer = Arc<LineWriter<BoxedWriter>>;

/// agy's "invalid params" code: an older agy without the config option.
const INVALID_PARAMS: i64 = -32602;
/// agy's "authentication required" code on session/new and session/load.
const AUTH_REQUIRED: i64 = -32000;

// ---------------------------------------------------------------- control

/// agy's protocol control: `session/cancel` to interrupt; steers arrive
/// through Vesper's hooks.
pub struct AgyControl {
    w: Writer,
    sid: Mutex<String>,
}

impl AgyControl {
    pub(super) fn new(w: Writer) -> AgyControl {
        AgyControl {
            w,
            sid: Mutex::new(String::new()),
        }
    }

    pub(super) fn set_session(&self, sid: &str) {
        let mut g = self.sid.lock().unwrap_or_else(|e| e.into_inner());
        *g = sid.to_string();
    }

    fn session(&self) -> String {
        self.sid.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl SessionControl for AgyControl {
    fn interrupt(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move {
            let sid = self.session();
            if sid.is_empty() {
                return Ok(());
            }
            self.w
                .write_json(&json!({
                    "jsonrpc": "2.0",
                    "method": "session/cancel",
                    "params": {"sessionId": sid},
                }))
                .await
        })
    }

    fn steer<'a>(&'a self, _message: &'a str) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async { Err(HarnessError::SteerDeferred) })
    }

    fn external_steer_delivery(&self) -> bool {
        true
    }
}

// ---------------------------------------------------------------- wire

#[derive(Clone, Debug, Default, Deserialize)]
pub(super) struct RpcError {
    #[serde(default, deserialize_with = "null_default")]
    pub code: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub message: String,
    #[serde(default)]
    pub data: Value,
}

#[derive(Debug, Default, Deserialize)]
struct RpcMessage {
    #[serde(default)]
    id: Value,
    #[serde(default, deserialize_with = "null_default")]
    method: String,
    #[serde(default)]
    params: Value,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: Option<RpcError>,
}

struct RpcResponse {
    result: Value,
    error: Option<RpcError>,
}

/// The launcher's failure line (`{"event":"result","result":{"status":"ERROR",…}}`).
#[derive(Deserialize)]
struct LaunchFailure {
    #[serde(default, deserialize_with = "null_default")]
    event: String,
    #[serde(default, deserialize_with = "null_default")]
    result: LaunchFailureResult,
}

#[derive(Default, Deserialize)]
struct LaunchFailureResult {
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default, deserialize_with = "null_default")]
    error: String,
}

/// One side of the JSON-RPC conversation.
struct Conn {
    w: Writer,
    lines: LineReader,
    next_id: i64,
    /// stdout ended or failed; a warm session is then dead.
    eof: bool,
}

impl Conn {
    fn new(io: SessionIo) -> Conn {
        Conn {
            w: Arc::new(LineWriter::new(io.stdin)),
            lines: LineReader::new(io.stdout),
            next_id: 1,
            eof: false,
        }
    }

    fn alloc_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn next_line(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<u8>>, HarnessError> {
        match self.lines.next(cancel).await {
            Ok(Some(l)) => Ok(Some(l)),
            Ok(None) => {
                self.eof = true;
                Ok(None)
            }
            Err(HarnessError::Cancelled) => Err(HarnessError::Cancelled),
            Err(e) => {
                self.eof = true;
                Err(e)
            }
        }
    }

    /// Sends one request and waits for its response, skipping notifications
    /// (a loaded session replays its history as session/update).
    async fn call(
        &mut self,
        cancel: &CancellationToken,
        cb: &SessionCallbacks,
        method: &str,
        params: Value,
    ) -> Result<RpcResponse, HarnessError> {
        let id = self.alloc_id();
        self.w
            .write_json(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await
            .map_err(|e| HarnessError::Protocol(format!("agy write {method}: {e}")))?;
        while let Some(line) = self.next_line(cancel).await? {
            cb.raw(&line);
            // The launcher reports a setup failure on stdout before agy runs.
            if let Ok(f) = serde_json::from_slice::<LaunchFailure>(&line)
                && f.event == "result"
                && f.result.status == "ERROR"
            {
                return Err(HarnessError::Protocol(f.result.error));
            }
            let Ok(msg) = serde_json::from_slice::<RpcMessage>(&line) else {
                continue;
            };
            if !msg.method.is_empty() || msg.id.is_null() {
                continue;
            }
            if rpc_id(&msg.id) == Some(id) {
                return Ok(RpcResponse {
                    result: msg.result,
                    error: msg.error,
                });
            }
        }
        Err(HarnessError::Protocol(format!(
            "agy exited before responding to {method}"
        )))
    }
}

fn rpc_id(id: &Value) -> Option<i64> {
    id.as_i64()
}

// ---------------------------------------------------------------- handshake

enum Opened {
    Session(String, Duration),
    /// session/new or session/load failed with this message.
    Refused(String),
}

/// initialize, then session/new (or session/load to resume), retrying once
/// after API-key authentication when agy asks for it and a key is set.
async fn open(
    conn: &mut Conn,
    cancel: &CancellationToken,
    cb: &SessionCallbacks,
    ws: &Workspace,
    t: &Turn,
) -> Result<Opened, HarnessError> {
    let started = Instant::now();
    let init = conn
        .call(
            cancel,
            cb,
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        )
        .await?;
    if let Some(e) = init.error {
        return Err(HarnessError::Protocol(format!(
            "agy initialize: {}",
            e.message
        )));
    }
    let initialize = started.elapsed();
    let mut resp = open_once(conn, cancel, cb, ws, t).await?;
    let api_key = std::env::var("GEMINI_API_KEY").unwrap_or_default();
    if resp.error.as_ref().is_some_and(|e| e.code == AUTH_REQUIRED) && !api_key.is_empty() {
        let auth = conn
            .call(
                cancel,
                cb,
                "authenticate",
                json!({"methodId": "gemini-api-key"}),
            )
            .await?;
        if let Some(e) = auth.error {
            return Err(HarnessError::Protocol(format!(
                "agy authenticate: {}",
                e.message
            )));
        }
        resp = open_once(conn, cancel, cb, ws, t).await?;
    }
    if let Some(e) = resp.error {
        return Ok(Opened::Refused(e.message));
    }
    let sid = resp
        .result
        .as_object()
        .and_then(|m| m.get("sessionId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&t.session_id)
        .to_string();
    Ok(Opened::Session(sid, initialize))
}

async fn open_once(
    conn: &mut Conn,
    cancel: &CancellationToken,
    cb: &SessionCallbacks,
    ws: &Workspace,
    t: &Turn,
) -> Result<RpcResponse, HarnessError> {
    if t.session_id.is_empty() {
        conn.call(
            cancel,
            cb,
            "session/new",
            json!({"cwd": ws.dir, "mcpServers": []}),
        )
        .await
    } else {
        conn.call(
            cancel,
            cb,
            "session/load",
            json!({"sessionId": t.session_id, "cwd": ws.dir, "mcpServers": []}),
        )
        .await
    }
}

/// Older CLIs may not know an option. Ordinary turns tolerate that, while
/// an explicit preconfiguration must not claim a rejected option was set.
async fn set_option(
    conn: &mut Conn,
    cancel: &CancellationToken,
    cb: &SessionCallbacks,
    sid: &str,
    config_id: &str,
    value: &str,
    strict: bool,
) -> Result<Option<String>, HarnessError> {
    let resp = conn
        .call(
            cancel,
            cb,
            "session/set_config_option",
            json!({"sessionId": sid, "configId": config_id, "value": value}),
        )
        .await?;
    Ok(resp
        .error
        .filter(|e| strict || e.code != INVALID_PARAMS)
        .map(|e| e.message))
}

fn prompt_blocks(t: &Turn, no_tools: bool) -> Value {
    let mut blocks = vec![json!({"type": "text", "text": prompt_text(t, no_tools)})];
    for im in t.inline_images() {
        blocks.push(json!({
            "type": "image",
            "mimeType": im.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&im.data),
        }));
    }
    Value::Array(blocks)
}

fn started_event(model: &str, sid: &str) -> Event {
    EventBody::HarnessStarted {
        harness: HARNESS_ANTIGRAVITY.into(),
        model: model.to_string(),
        session_id: sid.to_string(),
    }
    .into()
}

/// Sends session/prompt and returns its request id.
async fn send_prompt(
    conn: &mut Conn,
    no_tools: bool,
    sid: &str,
    t: &Turn,
) -> Result<i64, HarnessError> {
    let prompt_id = conn.alloc_id();
    conn.w
        .write_json(&json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "method": "session/prompt",
            "params": {"sessionId": sid, "prompt": prompt_blocks(t, no_tools)},
        }))
        .await
        .map_err(|e| HarnessError::Protocol(format!("agy write session/prompt: {e}")))?;
    Ok(prompt_id)
}

/// Reads the turn until the response to `prompt_id`. `Ok(false)` when
/// stdout ended first.
async fn read_turn(
    conn: &mut Conn,
    cancel: &CancellationToken,
    cb: &SessionCallbacks,
    no_tools: bool,
    prompt_id: i64,
    st: &mut SessionState,
    tasks: &mut JoinSet<()>,
) -> Result<bool, HarnessError> {
    while let Some(line) = conn.next_line(cancel).await? {
        cb.raw(&line);
        let Ok(msg) = serde_json::from_slice::<RpcMessage>(&line) else {
            continue;
        };
        if !msg.id.is_null() {
            if !msg.method.is_empty() {
                // A server-initiated request (session/request_permission),
                // answered concurrently so a slow policy never stalls the
                // stream.
                tasks.spawn(answer_request(
                    conn.w.clone(),
                    cb.check_tool.clone(),
                    no_tools,
                    msg.id,
                    msg.method,
                    msg.params,
                    cancel.clone(),
                ));
            } else if rpc_id(&msg.id) == Some(prompt_id) {
                st.finish_prompt(&msg.result, msg.error.as_ref());
                return Ok(true);
            }
            continue;
        }
        if msg.method == "session/update" {
            st.handle_update(update_from_line(&line));
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
struct UpdateLine {
    #[serde(default)]
    params: Option<UpdateParams>,
}

fn update_from_line(line: &[u8]) -> Option<UpdateParams> {
    serde_json::from_slice::<UpdateLine>(line)
        .ok()
        .and_then(|l| l.params)
}

#[derive(Default, Deserialize)]
struct PermissionToolCall {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default)]
    args: Option<serde_json::Map<String, Value>>,
    #[serde(default, rename = "rawInput")]
    raw_input: Option<serde_json::Map<String, Value>>,
}

#[derive(Default, Deserialize)]
struct PermissionOption {
    #[serde(default, deserialize_with = "null_default", rename = "optionId")]
    option_id: String,
    #[serde(default, deserialize_with = "null_default")]
    kind: String,
}

#[derive(Default, Deserialize)]
struct PermissionParams {
    #[serde(default, deserialize_with = "null_default", rename = "toolCall")]
    tool_call: PermissionToolCall,
    #[serde(default, deserialize_with = "null_default")]
    options: Vec<Option<PermissionOption>>,
}

/// Answers one agy request: session/request_permission through the turn's
/// policy (fail closed), anything else as unsupported.
async fn answer_request(
    w: Writer,
    policy: Option<PolicyFn>,
    no_tools: bool,
    id: Value,
    method: String,
    params: Value,
    cancel: CancellationToken,
) {
    // Write failures mean agy is gone; the turn's reader sees that.
    if method != "session/request_permission" {
        let _ = w
            .write_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("unsupported ACP request: {method}")},
            }))
            .await;
        return;
    }
    let cancelled =
        json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": {"outcome": "cancelled"}}});
    let p = if params.is_null() {
        Ok(PermissionParams::default())
    } else {
        serde_json::from_value::<PermissionParams>(params)
    };
    let Ok(p) = p else {
        let _ = w.write_json(&cancelled).await;
        return;
    };
    let name = if p.tool_call.name.is_empty() {
        p.tool_call.title
    } else {
        p.tool_call.name
    };
    let args = p.tool_call.args.or(p.tool_call.raw_input);
    let (tool, canon) = antigravity_tool(&name, args.as_ref());
    let decision = tokio::select! {
        d = check_policy(policy.as_ref(), no_tools, &tool, canon) => d,
        _ = cancel.cancelled() => PolicyDecision::Deny("cancelled".into()),
    };
    let kinds: &[&str] = if decision == PolicyDecision::Allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    let options: Vec<PermissionOption> = p.options.into_iter().flatten().collect();
    let chosen = kinds.iter().find_map(|k| {
        options
            .iter()
            .find(|o| o.kind == *k && !o.option_id.is_empty())
            .map(|o| o.option_id.clone())
    });
    let reply = match chosen {
        Some(option_id) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"outcome": {"outcome": "selected", "optionId": option_id}},
        }),
        None => cancelled,
    };
    let _ = w.write_json(&reply).await;
}

// ---------------------------------------------------------------- updates

#[derive(Default, Deserialize)]
pub(super) struct UpdateParams {
    #[serde(default, deserialize_with = "null_default")]
    update: Update,
}

#[derive(Default, Deserialize)]
struct Update {
    #[serde(default, deserialize_with = "null_default", rename = "sessionUpdate")]
    session_update: String,
    /// An object on message/thought chunks and an array on completed
    /// tool_call_update events, so it is read per event type.
    #[serde(default)]
    content: Value,
    #[serde(default, deserialize_with = "null_default", rename = "toolCallId")]
    tool_call_id: String,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(default)]
    args: Option<Map<String, Value>>,
    #[serde(default, rename = "rawInput")]
    raw_input: Option<Map<String, Value>>,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default, rename = "rawOutput")]
    raw_output: Value,
    #[serde(default, deserialize_with = "null_default")]
    used: i64,
}

/// Typed decode of a string field: missing or null reads as "", any
/// other type fails the decode.
fn go_str<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    match m.get(key) {
        None | Some(Value::Null) => Some(""),
        Some(Value::String(s)) => Some(s),
        Some(_) => None,
    }
}

/// A chunk's text: `{type, text}`; anything else reads as "".
fn text_content(content: &Value) -> String {
    let Value::Object(m) = content else {
        return String::new();
    };
    match (go_str(m, "type"), go_str(m, "text")) {
        (Some(_), Some(text)) => text.to_string(),
        _ => String::new(),
    }
}

/// The text parts of a completed tool_call_update's content array, or None
/// when the content doesn't decode as one.
fn content_parts(content: &Value) -> Option<Vec<String>> {
    let items = match content {
        Value::Null => return Some(Vec::new()),
        Value::Array(a) => a,
        _ => return None,
    };
    let mut parts = Vec::new();
    for item in items {
        let m = match item {
            Value::Null => continue,
            Value::Object(m) => m,
            _ => return None,
        };
        go_str(m, "type")?;
        let inner = match m.get("content") {
            None | Some(Value::Null) => continue,
            Some(Value::Object(inner)) => inner,
            Some(_) => return None,
        };
        go_str(inner, "type")?;
        let text = go_str(inner, "text")?;
        if !text.is_empty() {
            parts.push(text.to_string());
        }
    }
    Some(parts)
}

/// A finished tool call's output and whether it failed: rawOutput as a
/// string or an `{output, error, exit_code}` object, else the content
/// array's text, else rawOutput as JSON.
fn tool_output(raw: &Value, content: &Value) -> (String, bool) {
    match raw {
        Value::String(s) => return (s.clone(), false),
        Value::Object(m) => {
            let exit_code = match m.get("exit_code") {
                None | Some(Value::Null) => Some(None),
                Some(Value::Number(n)) => n.as_i64().map(Some),
                Some(_) => None,
            };
            if let (Some(output), Some(error), Some(exit_code)) =
                (go_str(m, "output"), go_str(m, "error"), exit_code)
            {
                if !error.is_empty() {
                    return (error.to_string(), true);
                }
                if !output.is_empty() {
                    return (output.to_string(), exit_code.is_some_and(|c| c != 0));
                }
            }
        }
        _ => {}
    }
    if let Some(parts) = content_parts(content)
        && !parts.is_empty()
    {
        return (parts.join("\n"), false);
    }
    (raw_text(raw), false)
}

#[derive(Default, Deserialize)]
struct PromptUsage {
    #[serde(default, deserialize_with = "null_default", rename = "inputTokens")]
    input_tokens: i64,
    #[serde(default, deserialize_with = "null_default", rename = "outputTokens")]
    output_tokens: i64,
    #[serde(
        default,
        deserialize_with = "null_default",
        rename = "cachedReadTokens"
    )]
    cached_read_tokens: i64,
}

#[derive(Default, Deserialize)]
struct PromptResult {
    #[serde(default)]
    usage: Option<PromptUsage>,
}

/// One ACP turn's state.
pub(super) struct SessionState {
    model: String,
    prices: PriceTable,
    pub(super) res: TurnResult,
    called: HashSet<String>,
    finished: HashSet<String>,
    tool_names: HashMap<String, String>,
    think_buf: String,
    text_buf: String,
    reply: ReplyScanner,
    activity: ActivityTracker,
    cb: SessionCallbacks,
}

impl SessionState {
    pub(super) fn new(
        model: &str,
        prices: PriceTable,
        sid: &str,
        cb: SessionCallbacks,
    ) -> SessionState {
        SessionState {
            model: model.to_string(),
            prices,
            res: TurnResult {
                session_id: sid.to_string(),
                ..TurnResult::default()
            },
            called: HashSet::new(),
            finished: HashSet::new(),
            tool_names: HashMap::new(),
            think_buf: String::new(),
            text_buf: String::new(),
            reply: ReplyScanner::new(),
            activity: ActivityTracker::new(),
            cb,
        }
    }

    fn emit_all(&self, evs: Vec<Event>) {
        for e in evs {
            self.cb.event(e);
        }
    }

    fn flush_thinking(&mut self) {
        if self.think_buf.is_empty() {
            return;
        }
        let txt = std::mem::take(&mut self.think_buf);
        self.activity.reset();
        if let Some(e) = thinking_event(&txt) {
            self.cb.event(e);
        }
    }

    fn flush_text(&mut self) {
        if self.text_buf.is_empty() {
            return;
        }
        let txt = std::mem::take(&mut self.text_buf);
        self.reply = ReplyScanner::new();
        self.activity.reset();
        if txt.trim().is_empty() {
            return;
        }
        self.res.final_text = txt.clone();
        note_images(&mut self.res.images, &txt);
        self.cb.event(
            EventBody::AssistantMessage {
                text: txt,
                delta: None,
                streaming: false,
            }
            .into(),
        );
    }

    pub(super) fn fail(&mut self, msg: &str) {
        let msg = if msg.is_empty() { "agy failed" } else { msg };
        self.res.is_error = true;
        self.res.error = msg.to_string();
        self.res.usage_limited = self.res.usage_limited || usage_limit(msg);
        self.cb.event(
            EventBody::Error {
                message: msg.to_string(),
            }
            .into(),
        );
    }

    /// One session/update notification; `None` when its params didn't decode.
    pub(super) fn handle_update(&mut self, params: Option<UpdateParams>) {
        let Some(UpdateParams { update: u }) = params else {
            return;
        };
        match u.session_update.as_str() {
            "agent_thought_chunk" => {
                self.flush_text();
                let txt = text_content(&u.content);
                let evs = if txt.is_empty() {
                    self.activity.thinking_start()
                } else {
                    self.think_buf.push_str(&txt);
                    self.activity.thinking_delta(&txt)
                };
                self.emit_all(evs);
            }
            "agent_message_chunk" => {
                self.flush_thinking();
                let txt = text_content(&u.content);
                if txt.is_empty() {
                    return;
                }
                if txt.contains("agent executor error:") {
                    let trimmed = txt.trim();
                    self.res.is_error = true;
                    self.res.error = trimmed.to_string();
                    self.res.usage_limited = self.res.usage_limited || usage_limit(trimmed);
                    return;
                }
                self.text_buf.push_str(&txt);
                self.cb.text_delta(&txt);
                let blocks = self.reply.feed(&txt);
                if !blocks.is_empty() {
                    self.activity.touch();
                    self.emit_all(blocks);
                }
                let evs = if self.reply.in_fence() {
                    self.activity.heartbeat_if_due(ActivityPhase::WritingReply)
                } else {
                    self.activity.text_delta(&txt)
                };
                self.emit_all(evs);
            }
            "tool_call" | "tool_call_update" => {
                self.flush_thinking();
                self.flush_text();
                let id = u.tool_call_id;
                if id.is_empty() {
                    return;
                }
                let args = u.args.or(u.raw_input);
                let name = if u.name.is_empty() { u.title } else { u.name };
                let mut tool = self.tool_names.get(&id).cloned().unwrap_or_default();
                let mut canon = None;
                if !name.is_empty() {
                    let (t, c) = antigravity_tool(&name, args.as_ref());
                    tool = agy_vesper_tool_name(&t).to_string();
                    canon = c;
                    self.tool_names.insert(id.clone(), tool.clone());
                } else if tool.is_empty() {
                    return;
                }
                if self.called.insert(id.clone()) {
                    self.activity.reset();
                    self.res.usage.tool_calls += 1;
                    let input = canon.map_or(Value::Null, Value::Object);
                    self.cb.event(
                        EventBody::ToolCall(ToolCallEvent {
                            id: id.clone(),
                            tool: tool.clone(),
                            input,
                            status: None,
                            subagent: false,
                            context_tokens: None,
                            denied_by_harness: false,
                        })
                        .into(),
                    );
                }
                let ended = matches!(u.status.as_str(), "completed" | "failed" | "cancelled");
                if ended && self.finished.insert(id.clone()) {
                    self.activity.reset();
                    let (output, raw_err) = tool_output(&u.raw_output, &u.content);
                    let is_err = u.status == "failed" || u.status == "cancelled" || raw_err;
                    note_images(&mut self.res.images, &output);
                    self.res
                        .usage
                        .add_tool_output(&tool, i64::try_from(output.len()).unwrap_or(i64::MAX));
                    let links = if tool == "WebSearch" && !is_err {
                        super::extract_search_urls(&output)
                    } else {
                        Vec::new()
                    };
                    self.cb.event(
                        EventBody::ToolResult(ToolResultEvent {
                            id,
                            tool,
                            is_error: is_err,
                            output: clip(&output, 4000),
                            exit_code: None,
                            links,
                            subagent: false,
                        })
                        .into(),
                    );
                }
            }
            "usage_update" if u.used > 0 => {
                self.res.usage.context_tokens = u.used;
                self.cb.context_tokens(u.used);
            }
            _ => {}
        }
    }

    /// The session/prompt response: the turn's usage, or its error.
    pub(super) fn finish_prompt(&mut self, result: &Value, rpc_err: Option<&RpcError>) {
        self.flush_thinking();
        self.flush_text();
        if let Some(e) = rpc_err {
            let msg = if e.data.is_null() {
                e.message.clone()
            } else {
                format!("{}: {}", e.message, e.data)
            };
            self.fail(&msg);
            return;
        }
        let parsed = serde_json::from_value::<PromptResult>(result.clone());
        if let Ok(PromptResult { usage: Some(u) }) = parsed {
            let ev = super::parser::usage_event(
                &mut self.res,
                &self.model,
                &self.prices,
                u.input_tokens,
                u.output_tokens,
                u.cached_read_tokens,
                None,
            );
            self.cb.event(ev);
        }
        if self.res.is_error {
            self.cb.event(
                EventBody::Error {
                    message: self.res.error.clone(),
                }
                .into(),
            );
        }
    }
}

// ---------------------------------------------------------------- one turn

impl Antigravity {
    async fn run_acp(
        &self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &Workspace,
        t: &Turn,
        cb: SessionCallbacks,
    ) -> Result<TurnResult, HarnessError> {
        let mut conn = Conn::new(io);
        let ctrl = Arc::new(AgyControl::new(conn.w.clone()));
        cb.control(ctrl.clone());
        let mut tasks = JoinSet::new();
        let out = self
            .run_acp_turn(&mut conn, &ctrl, &cancel, ws, t, &cb, &mut tasks)
            .await;
        // agy reads EOF on stdin as the end of the session; pending
        // permission answers finish (or see cancellation) before returning.
        let _ = conn.w.close().await;
        while tasks.join_next().await.is_some() {}
        out
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_acp_turn(
        &self,
        conn: &mut Conn,
        ctrl: &AgyControl,
        cancel: &CancellationToken,
        ws: &Workspace,
        t: &Turn,
        cb: &SessionCallbacks,
        tasks: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let no_tools = option_on(&t.spec, OPTION_NO_TOOLS);
        let sid = match open(conn, cancel, cb, ws, t).await? {
            Opened::Refused(msg) => {
                return Ok(TurnResult {
                    is_error: true,
                    usage_limited: usage_limit(&msg),
                    error: msg,
                    ..TurnResult::default()
                });
            }
            Opened::Session(sid, _) if sid.is_empty() => {
                return Err(HarnessError::Protocol(
                    "agy session response missing sessionId".into(),
                ));
            }
            Opened::Session(sid, _) => sid,
        };
        ctrl.set_session(&sid);
        let mut st = SessionState::new(&t.spec.model, self.prices.clone(), &sid, cb.clone());
        cb.event(started_event(&t.spec.model, &sid));
        cb.session(&sid);
        let (model, effort) = model_and_effort(&t.spec);
        for (config_id, value) in [("model", &model), ("thought_level", &effort)] {
            if value.is_empty() {
                continue;
            }
            if let Some(msg) = set_option(conn, cancel, cb, &sid, config_id, value, false).await? {
                st.fail(&msg);
                return Ok(st.res);
            }
        }
        let prompt_id = send_prompt(conn, no_tools, &sid, t).await?;
        read_turn(conn, cancel, cb, no_tools, prompt_id, &mut st, tasks).await?;
        Ok(st.res)
    }
}

/// An image-generation turn over stream-json: stdin is closed and stdout is
/// read with the stream parser.
async fn run_stream(
    h: &Antigravity,
    cancel: CancellationToken,
    io: SessionIo,
    model: &str,
    cb: &SessionCallbacks,
) -> Result<TurnResult, HarnessError> {
    let SessionIo { mut stdin, stdout } = io;
    // agy -p takes no input; a failed close is ignored.
    let _ = stdin.shutdown().await;
    drop(stdin);
    let mut parser = AgyParser::new(model, h.prices.clone());
    let mut lines = LineReader::new(stdout);
    let mut seen_session = String::new();
    let mut last_context = 0;
    while let Some(line) = lines.next(&cancel).await? {
        cb.raw(&line);
        let evs = parser.line(&line);
        let res = parser.peek();
        if !res.session_id.is_empty() && res.session_id != seen_session {
            seen_session = res.session_id.clone();
            cb.session(&seen_session);
        }
        for e in evs {
            cb.event(e);
        }
        let context = parser.peek().usage.context_tokens;
        if context > 0 && context != last_context {
            last_context = context;
            cb.context_tokens(context);
        }
    }
    Ok(parser.result())
}

impl SessionHarness for Antigravity {
    fn session_invocation(&self, ws: &Workspace, turn: &Turn) -> Result<Invocation, HarnessError> {
        self.acp_invocation(ws, turn)
    }

    fn run_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            if uses_stream_json(&turn.spec) {
                return run_stream(self, cancel, io, &turn.spec.model, &cb).await;
            }
            self.run_acp(cancel, io, ws, turn, cb).await
        })
    }
}

// ---------------------------------------------------------------- warm session

/// A warm `agy acp --stdio` process: follow-up chat turns send a new
/// session/prompt without restarting the CLI.
struct AgyPersistent {
    initialize: Duration,
    conn: Conn,
    ctrl: Arc<AgyControl>,
    cwd: String,
    sid: String,
    no_tools: bool,
    prices: PriceTable,
    last_model: String,
    last_effort: String,
    alive: AtomicBool,
}

impl AgyPersistent {
    fn mark_dead(&self) {
        self.alive.store(false, Ordering::SeqCst);
    }

    async fn configure(
        &mut self,
        cancel: &CancellationToken,
        spec: &Resolved,
        cb: &SessionCallbacks,
        strict: bool,
    ) -> Result<Option<String>, HarnessError> {
        let (model, effort) = model_and_effort(spec);
        for (id, value, previous) in [
            ("model", model, &mut self.last_model),
            ("thought_level", effort, &mut self.last_effort),
        ] {
            if value.is_empty() || value == *previous {
                continue;
            }
            if let Some(msg) =
                set_option(&mut self.conn, cancel, cb, &self.sid, id, &value, strict).await?
            {
                return Ok(Some(msg));
            }
            *previous = value;
        }
        Ok(None)
    }

    async fn turn(
        &mut self,
        cancel: &CancellationToken,
        t: &Turn,
        cb: &SessionCallbacks,
        tasks: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let mut st = SessionState::new(&t.spec.model, self.prices.clone(), &self.sid, cb.clone());
        cb.event(started_event(&t.spec.model, &self.sid));
        if let Some(msg) = self.configure(cancel, &t.spec, cb, false).await? {
            st.fail(&msg);
            return Ok(st.res);
        }
        let prompt_id = match send_prompt(&mut self.conn, self.no_tools, &self.sid, t).await {
            Ok(id) => id,
            Err(e) => {
                let _ = self.close_now().await;
                return Err(e);
            }
        };
        if read_turn(
            &mut self.conn,
            cancel,
            cb,
            self.no_tools,
            prompt_id,
            &mut st,
            tasks,
        )
        .await?
        {
            Ok(st.res)
        } else {
            Err(HarnessError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "EOF",
            )))
        }
    }

    async fn close_now(&mut self) -> Result<(), HarnessError> {
        self.mark_dead();
        self.conn.w.close().await
    }
}

impl PersistentSession for AgyPersistent {
    fn initialize_duration(&self) -> Option<Duration> {
        Some(self.initialize)
    }

    fn supports_clean_reset(&self) -> bool {
        true
    }

    fn reset_context<'a>(
        &'a mut self,
        cancel: CancellationToken,
        _turn: &'a Turn,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if !self.alive() {
                return Err(HarnessError::ClosedPipe);
            }
            let resp = self
                .conn
                .call(
                    &cancel,
                    &SessionCallbacks::default(),
                    "session/new",
                    json!({"cwd": self.cwd, "mcpServers": []}),
                )
                .await;
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    self.mark_dead();
                    return Err(e);
                }
            };
            if let Some(e) = resp.error {
                return Err(HarnessError::Protocol(format!(
                    "agy session/new: {}",
                    e.message
                )));
            }
            let sid = resp
                .result
                .as_object()
                .and_then(|m| m.get("sessionId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    HarnessError::Protocol("agy session/new response missing sessionId".into())
                })?
                .to_owned();
            self.ctrl.set_session(&sid);
            self.sid = sid;
            self.last_model.clear();
            self.last_effort.clear();
            Ok(())
        })
    }

    fn prepare_model<'a>(
        &'a mut self,
        cancel: CancellationToken,
        spec: &'a Resolved,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if !self.alive() {
                return Err(HarnessError::ClosedPipe);
            }
            let out = self
                .configure(&cancel, spec, &SessionCallbacks::default(), true)
                .await;
            match out {
                Ok(None) => Ok(()),
                Ok(Some(msg)) => Err(HarnessError::Protocol(format!("agy configuration: {msg}"))),
                Err(e) => {
                    self.mark_dead();
                    Err(e)
                }
            }
        })
    }

    fn run_turn<'a>(
        &'a mut self,
        cancel: CancellationToken,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            if !self.alive() {
                return Err(HarnessError::ClosedPipe);
            }
            cb.control(self.ctrl.clone());
            let mut tasks = JoinSet::new();
            let out = self.turn(&cancel, turn, &cb, &mut tasks).await;
            if self.conn.eof || matches!(out, Err(HarnessError::Cancelled)) {
                self.mark_dead();
            }
            while tasks.join_next().await.is_some() {}
            out
        })
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn close(&mut self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(self.close_now())
    }
}

impl PersistentSessionHarness for Antigravity {
    fn open_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<Box<dyn PersistentSession>, HarnessError>> {
        Box::pin(async move {
            if uses_stream_json(&turn.spec) {
                return Err(HarnessError::Protocol(
                    "agy stream-json mode does not support persistent sessions".into(),
                ));
            }
            let conn = Conn::new(io);
            let ctrl = Arc::new(AgyControl::new(conn.w.clone()));
            cb.control(ctrl.clone());
            let mut s = AgyPersistent {
                initialize: Duration::ZERO,
                conn,
                ctrl,
                cwd: ws.dir.clone(),
                sid: String::new(),
                no_tools: option_on(&turn.spec, OPTION_NO_TOOLS),
                prices: self.prices.clone(),
                last_model: String::new(),
                last_effort: String::new(),
                alive: AtomicBool::new(true),
            };
            let opened = open(&mut s.conn, &cancel, &cb, ws, turn).await;
            let sid = match opened {
                Ok(Opened::Session(sid, initialize)) => {
                    s.initialize = initialize;
                    sid
                }
                Ok(Opened::Refused(msg)) => {
                    let _ = s.close_now().await;
                    return Err(HarnessError::Protocol(format!("agy open session: {msg}")));
                }
                Err(e) => {
                    let _ = s.close_now().await;
                    return Err(e);
                }
            };
            s.ctrl.set_session(&sid);
            if !sid.is_empty() {
                cb.session(&sid);
            }
            s.sid = sid;
            Ok(Box::new(s) as Box<dyn PersistentSession>)
        })
    }
}
