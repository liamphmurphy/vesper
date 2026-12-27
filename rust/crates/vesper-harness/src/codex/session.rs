//! Codex over `codex app-server --listen stdio://` : a JSON-RPC handshake that verifies Vesper's policy
//! hook is loaded before any thread starts, approvals routed through the
//! turn's policy, streamed items, mid-turn steering and `turn/interrupt`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{
    Codex, apply_session_totals, assistant_event, build_codex_config, codex_hook_env,
    codex_hook_rel_path, error_event, join_path, mcp_call_event, mcp_result_event, option,
    patch_event, rawjson, shell_call_event, shell_result_event, started_event, usage_event,
    web_search_event,
};
use crate::agentdef::OPTION_NO_TOOLS;
use crate::core::{
    ActivityPhase, ActivityTracker, CodexPlanItem, Event, HarnessError, Invocation, PriceTable,
    ReplyScanner, Turn, TurnResult, Usage, Workspace, codex_plan, mcp_tool_name, payload,
    plan_event, scope_allowed, thinking_event, usage_limit,
};
use crate::gocompat::null_default;
use crate::session::{
    BoxedWriter, LineReader, LineWriter, PersistentSession, PersistentSessionHarness,
    PolicyDecision, PolicyFn, SessionCallbacks, SessionControl, SessionHarness, SessionIo,
    check_policy,
};

pub(super) type Writer = LineWriter<BoxedWriter>;

const REQ_INIT: i64 = 1;
const REQ_HOOKS: i64 = 2;
const REQ_THREAD: i64 = 3;
const REQ_TURN: i64 = 4;

/// How long a steer waits for Codex to accept it before the runner falls
/// back to replacing the turn.
const STEER_ACK_TIMEOUT: Duration = Duration::from_secs(2);

const CODEX_READ_BUF_CAPACITY: usize = 256 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub(super) struct RpcError {
    #[serde(default, deserialize_with = "null_default")]
    pub(super) code: i64,
    #[serde(default, deserialize_with = "null_default")]
    pub(super) message: String,
}

#[derive(Deserialize)]
struct RpcMessage {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default, deserialize_with = "null_default")]
    method: String,
    #[serde(default)]
    error: Option<RpcError>,
}

/// One stdout line, classified for the read loop.
enum Incoming<'a> {
    /// A server-initiated request (approvals, dynamic tools, user input).
    Request {
        id: Value,
        method: String,
        params: &'a [u8],
    },
    /// A response to one of our requests (numeric IDs only).
    Response {
        id: i64,
        result: &'a [u8],
        error: Option<RpcError>,
    },
    Notification {
        method: String,
        params: &'a [u8],
    },
    Ignored,
}

fn classify(line: &[u8]) -> Incoming<'_> {
    let Ok(msg) = serde_json::from_slice::<RpcMessage>(line) else {
        return Incoming::Ignored;
    };
    let params = || rawjson::field(line, "params").unwrap_or_default();
    match (msg.id, msg.method.is_empty()) {
        (Some(id), false) => Incoming::Request {
            id,
            method: msg.method,
            params: params(),
        },
        (Some(id), true) => match id.as_i64() {
            Some(id) => Incoming::Response {
                id,
                result: rawjson::field(line, "result").unwrap_or_default(),
                error: msg.error,
            },
            None => Incoming::Ignored,
        },
        (None, false) => Incoming::Notification {
            method: msg.method,
            params: params(),
        },
        (None, true) => Incoming::Ignored,
    }
}

#[derive(Default, Deserialize)]
struct IdOnly {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
}

#[derive(Deserialize)]
struct ThreadResponse {
    #[serde(default, deserialize_with = "null_default")]
    thread: IdOnly,
}

#[derive(Deserialize)]
struct TurnResponse {
    #[serde(default, deserialize_with = "null_default")]
    turn: IdOnly,
}

fn thread_id_of(result: &[u8]) -> Option<String> {
    serde_json::from_slice::<ThreadResponse>(result)
        .ok()
        .map(|r| r.thread.id)
        .filter(|id| !id.is_empty())
}

fn turn_id_of(result: &[u8]) -> Option<String> {
    serde_json::from_slice::<TurnResponse>(result)
        .ok()
        .map(|r| r.turn.id)
        .filter(|id| !id.is_empty())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedHook {
    #[serde(default, deserialize_with = "null_default")]
    enabled: bool,
    #[serde(default, deserialize_with = "null_default")]
    source: String,
    #[serde(default, deserialize_with = "null_default")]
    handler_type: String,
    #[serde(default, deserialize_with = "null_default")]
    command: String,
    #[serde(default, deserialize_with = "null_default")]
    event_name: String,
    #[serde(default, deserialize_with = "null_default")]
    matcher: String,
    #[serde(rename = "async", default, deserialize_with = "null_default")]
    is_async: bool,
    #[serde(default, deserialize_with = "null_default")]
    trust_status: String,
}

#[derive(Default, Deserialize)]
struct HookGroup {
    #[serde(default, deserialize_with = "null_default")]
    errors: Vec<Value>,
    #[serde(default, deserialize_with = "null_default")]
    hooks: Vec<ListedHook>,
}

#[derive(Deserialize)]
struct HooksList {
    #[serde(default, deserialize_with = "null_default")]
    data: Vec<HookGroup>,
}

/// Checks `hooks/list` output: Vesper's exact sessionFlags PreToolUse
/// command hook must be enabled once, and any other enabled hook must
/// already be trusted or managed. Without this the turn could run with no
/// tool gating at all.
pub(super) fn validate_codex_hooks(raw: &[u8], expected_command: &str) -> Result<(), HarnessError> {
    let res: HooksList = serde_json::from_slice(raw)
        .map_err(|e| HarnessError::Protocol(format!("codex hooks/list decode: {e}")))?;
    let mut found = 0;
    for group in &res.data {
        if !group.errors.is_empty() {
            return Err(HarnessError::Protocol(
                "codex hook configuration has errors".into(),
            ));
        }
        for h in group.hooks.iter().filter(|h| h.enabled) {
            let ours = h.source == "sessionFlags"
                && h.handler_type == "command"
                && h.command == expected_command
                && h.event_name == "preToolUse"
                && h.matcher == "*"
                && !h.is_async;
            if ours {
                found += 1;
            } else if h.trust_status != "trusted" && h.trust_status != "managed" {
                return Err(HarnessError::Protocol(
                    "unreviewed Codex hook found; review it in Codex before running Vesper".into(),
                ));
            }
        }
    }
    if found != 1 {
        return Err(HarnessError::Protocol(format!(
            "vesper policy hook was not loaded exactly once (found {found}); refusing to run without tool gating"
        )));
    }
    Ok(())
}

/// `turn/start` params: the prompt, attached images as workspace paths,
/// and, for a test runner without repo:write, the dependency cache as an
/// extra writable root (exec gets it from --add-dir). `ws.read_dirs` never
/// become writable roots; the read-only sandbox reads them already.
pub(super) fn turn_start_params(ws: &Workspace, t: &Turn, thread_id: &str) -> Value {
    let mut inputs = vec![json!({"type": "text", "text": t.prompt})];
    for im in t.image_paths() {
        let path = if !im.starts_with('/') && !ws.dir.is_empty() {
            join_path(&ws.dir, im)
        } else {
            im.to_string()
        };
        inputs.push(json!({"type": "localImage", "path": path}));
    }
    let mut params = payload(json!({"threadId": thread_id, "cwd": ws.dir, "input": inputs}));
    // A warm thread keeps the model it opened with until a turn names
    // another, and a turn's choice carries over to the turns after it.
    if !t.spec.model.is_empty() {
        params.insert("model".into(), Value::from(t.spec.model.clone()));
    }
    let effort = option(&t.spec, "effort");
    if !effort.is_empty() {
        params.insert("effort".into(), Value::from(effort));
    }
    let sandbox = option(&t.spec, "sandbox");
    if !ws.container_sandbox
        && !ws.dependency_cache_dir.is_empty()
        && scope_allowed(&t.spec, "tests:run")
        && !scope_allowed(&t.spec, "repo:write")
        && (sandbox.is_empty() || sandbox == "workspace-write")
    {
        params.insert(
            "sandboxPolicy".into(),
            json!({"type": "workspaceWrite", "writableRoots": [ws.dependency_cache_dir]}),
        );
    }
    Value::Object(params)
}

/// `thread/start`, or `thread/resume` for an existing session. Hook trust is
/// bypassed only here, after `hooks/list` proved the hook set is Vesper's.
fn thread_open_request(ws: &Workspace, t: &Turn) -> (&'static str, Value) {
    let mut params = payload(json!({
        "cwd": ws.dir,
        "approvalPolicy": "never",
        "config": {"bypass_hook_trust": true},
    }));
    if !t.spec.model.is_empty() {
        params.insert("model".into(), Value::from(t.spec.model.clone()));
    }
    // A resumed process turn can have different instructions (e.g. a
    // changed Space). Guests already loading AGENTS.md send no append.
    if !t.system_append.is_empty() {
        params.insert(
            "developerInstructions".into(),
            Value::from(t.system_append.clone()),
        );
    }
    let mut method = "thread/start";
    if !t.session_id.is_empty() {
        method = "thread/resume";
        params.insert("threadId".into(), Value::from(t.session_id.clone()));
    }
    (
        method,
        json!({"jsonrpc": "2.0", "id": REQ_THREAD, "method": method, "params": params}),
    )
}

fn hooks_list_request(ws: &Workspace) -> Value {
    json!({"jsonrpc": "2.0", "id": REQ_HOOKS, "method": "hooks/list", "params": {"cwd": ws.dir}})
}

fn initialized_notification() -> Value {
    json!({"jsonrpc": "2.0", "method": "initialized"})
}

async fn send(w: &Writer, what: &str, v: &Value) -> Result<(), HarnessError> {
    w.write_json(v)
        .await
        .map_err(|e| HarnessError::Protocol(format!("codex write {what}: {e}")))
}

fn rpc_failure(what: &str, e: &RpcError) -> HarnessError {
    HarnessError::Protocol(format!("codex {what}: {}", e.message))
}

/// The policy hook command Codex must report as loaded.
fn expected_hook_command(ws: &Workspace, t: &Turn) -> Result<(bool, String), HarnessError> {
    let no_tools = option(&t.spec, OPTION_NO_TOOLS) == "true";
    let env = codex_hook_env(ws, &codex_hook_rel_path(&t.config_tag), no_tools)?;
    let cmd = env
        .get("VESPER_POLICY_HOOK_COMMAND")
        .cloned()
        .unwrap_or_default();
    Ok((no_tools, cmd))
}

#[derive(Default)]
struct ControlState {
    thread: String,
    turn: String,
    closed: bool,
    pending: HashMap<i64, oneshot::Sender<Option<RpcError>>>,
}

/// The protocol control handed to the runner: `turn/interrupt` and
/// `turn/steer` over the session's writer.
pub(super) struct CodexControl {
    w: Arc<Writer>,
    next_id: AtomicI64,
    state: Mutex<ControlState>,
}

impl CodexControl {
    pub(super) fn new(w: Arc<Writer>, first_id: i64) -> CodexControl {
        CodexControl {
            w,
            next_id: AtomicI64::new(first_id),
            state: Mutex::new(ControlState::default()),
        }
    }

    /// A poisoned lock only means another task panicked mid-update of plain
    /// strings and a map; the data is still usable.
    fn lock(&self) -> MutexGuard<'_, ControlState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The incremented request id.
    fn take_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn set_thread(&self, id: &str) {
        self.lock().thread = id.to_string();
    }

    pub(super) fn set_turn(&self, id: &str) {
        self.lock().turn = id.to_string();
    }

    /// Fails every pending steer (their receivers see the sender dropped)
    /// and refuses new ones.
    pub(super) fn close_all(&self) {
        let mut st = self.lock();
        st.closed = true;
        st.pending.clear();
    }

    pub(super) fn resolve(&self, id: i64, err: Option<RpcError>) {
        let tx = self.lock().pending.remove(&id);
        if let Some(tx) = tx {
            // The steer may have timed out and dropped its receiver.
            let _ = tx.send(err);
        }
    }

    #[cfg(test)]
    pub(super) fn pending_len(&self) -> usize {
        self.lock().pending.len()
    }

    async fn do_interrupt(&self) -> Result<(), HarnessError> {
        let (thread, turn) = {
            let st = self.lock();
            (st.thread.clone(), st.turn.clone())
        };
        if thread.is_empty() || turn.is_empty() {
            return Ok(());
        }
        let id = self.take_id();
        self.w
            .write_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/interrupt",
                "params": {"threadId": thread, "turnId": turn},
            }))
            .await
    }

    async fn do_steer(&self, message: &str) -> Result<(), HarnessError> {
        if message.trim().is_empty() {
            return Err(HarnessError::Protocol("codex steer: empty message".into()));
        }
        let id = self.take_id();
        let (tx, rx) = oneshot::channel();
        let (thread, turn) = {
            let mut st = self.lock();
            if st.closed || st.thread.is_empty() || st.turn.is_empty() {
                return Err(HarnessError::SteerUnsupported);
            }
            st.pending.insert(id, tx);
            (st.thread.clone(), st.turn.clone())
        };
        let sent = self
            .w
            .write_json(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/steer",
                "params": {
                    "threadId": thread,
                    "expectedTurnId": turn,
                    "input": [{"type": "text", "text": message}],
                },
            }))
            .await;
        if let Err(e) = sent {
            self.lock().pending.remove(&id);
            return Err(e);
        }
        // The runner only needs the kind, so Codex's reason (method not found,
        // turn mismatch) is dropped here.
        match tokio::time::timeout(STEER_ACK_TIMEOUT, rx).await {
            Ok(Ok(None)) => Ok(()),
            Ok(Ok(Some(_))) | Ok(Err(_)) => Err(HarnessError::SteerUnsupported),
            Err(_) => {
                self.lock().pending.remove(&id);
                Err(HarnessError::SteerUnsupported)
            }
        }
    }
}

impl SessionControl for CodexControl {
    fn interrupt(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(self.do_interrupt())
    }

    fn steer<'a>(&'a self, message: &'a str) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(self.do_steer(message))
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Answers one server-initiated request. Approvals go through the turn's
/// policy (failing closed); anything else is refused so Codex never waits
/// on a prompt nobody will answer.
async fn handle_server_request(
    w: Arc<Writer>,
    policy: Option<PolicyFn>,
    no_tools: bool,
    id: Value,
    method: String,
    params: Vec<u8>,
) {
    let p: Value = serde_json::from_slice(&params).unwrap_or(Value::Null);
    // (tool, input, accept word, decline word) per approval kind: v2 item
    // approvals answer accept/decline, legacy ones approved/denied.
    let ask = match method.as_str() {
        "item/commandExecution/requestApproval" => Some((
            "Bash",
            json!({"command": str_of(&p, "command"), "cwd": str_of(&p, "cwd")}),
            "accept",
            "decline",
        )),
        "execCommandApproval" => {
            let command: Vec<&str> = p
                .get("command")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            Some((
                "Bash",
                json!({"command": command.join(" "), "cwd": str_of(&p, "cwd")}),
                "approved",
                "denied",
            ))
        }
        "item/fileChange/requestApproval" => Some((
            "Edit",
            json!({"file_path": str_of(&p, "grantRoot"), "reason": str_of(&p, "reason")}),
            "accept",
            "decline",
        )),
        "applyPatchApproval" => {
            let changes = p
                .get("fileChanges")
                .filter(|c| c.is_object())
                .cloned()
                .unwrap_or(Value::Null);
            Some((
                "Edit",
                json!({"file_path": str_of(&p, "grantRoot"), "fileChanges": changes}),
                "approved",
                "denied",
            ))
        }
        _ => None,
    };
    let reply = match ask {
        Some((tool, input, accept, decline)) => {
            let input: Map<String, Value> = payload(input);
            let decision = check_policy(policy.as_ref(), no_tools, tool, Some(input)).await;
            let word = if decision == PolicyDecision::Allow {
                accept
            } else {
                decline
            };
            json!({"jsonrpc": "2.0", "id": id, "result": {"decision": word}})
        }
        None => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": format!("unsupported server request: {method}")},
        }),
    };
    // The session may already be closing; a lost reply changes nothing then.
    let _ = w.write_json(&reply).await;
}

/// Waits for in-flight approval handlers unless the
/// turn is cancelled, which abandons them.
async fn drain(handlers: &mut JoinSet<()>, cancel: &CancellationToken) {
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                handlers.abort_all();
                while handlers.join_next().await.is_some() {}
                return;
            }
            next = handlers.join_next() => if next.is_none() { return },
        }
    }
}

#[derive(Default, Deserialize)]
struct V2Kind {
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    kind: String,
}

#[derive(Default, Deserialize)]
struct V2Change {
    #[serde(default, deserialize_with = "null_default")]
    path: String,
    #[serde(default, deserialize_with = "null_default")]
    kind: V2Kind,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct V2Item {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    text: String,
    #[serde(default, deserialize_with = "null_default")]
    summary: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    content: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    command: String,
    #[serde(default, deserialize_with = "null_default")]
    aggregated_output: String,
    #[serde(default)]
    exit_code: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default, deserialize_with = "null_default")]
    server: String,
    #[serde(default, deserialize_with = "null_default")]
    tool: String,
    #[serde(default)]
    arguments: Option<Value>,
    #[serde(default, deserialize_with = "null_default")]
    changes: Vec<V2Change>,
    #[serde(default, deserialize_with = "null_default")]
    query: String,
}

#[derive(Deserialize)]
struct ItemParams {
    #[serde(default, deserialize_with = "null_default")]
    item: V2Item,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeltaParams {
    #[serde(default, deserialize_with = "null_default")]
    item_id: String,
    #[serde(default, deserialize_with = "null_default")]
    delta: String,
}

#[derive(Deserialize)]
struct PlanParams {
    #[serde(default, deserialize_with = "null_default")]
    plan: Vec<CodexPlanItem>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct V2Usage {
    #[serde(default, deserialize_with = "null_default")]
    input_tokens: i64,
    #[serde(default, deserialize_with = "null_default")]
    cached_input_tokens: i64,
    #[serde(default, deserialize_with = "null_default")]
    output_tokens: i64,
}

#[derive(Default, Deserialize)]
struct TokenUsage {
    #[serde(default, deserialize_with = "null_default")]
    total: V2Usage,
    #[serde(default, deserialize_with = "null_default")]
    last: V2Usage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenUsageParams {
    #[serde(default, deserialize_with = "null_default")]
    token_usage: TokenUsage,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Deserialize)]
struct ErrorParams {
    #[serde(default)]
    error: Option<Message>,
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Default, Deserialize)]
struct TurnStatus {
    #[serde(default, deserialize_with = "null_default")]
    status: String,
    #[serde(default)]
    error: Option<Message>,
}

#[derive(Default, Deserialize)]
struct TurnCompleted {
    #[serde(default, deserialize_with = "null_default")]
    turn: TurnStatus,
}

/// What one app-server turn has produced so far.
pub(super) struct SessionState {
    model: String,
    prices: PriceTable,
    baseline: Usage,
    res: TurnResult,
    started_emitted: bool,
    has_token_usage: bool,
    reply: ReplyScanner,
    reply_item_id: String,
    activity: ActivityTracker,
    cb: SessionCallbacks,
}

impl SessionState {
    pub(super) fn new(
        model: &str,
        prices: &PriceTable,
        baseline: &Usage,
        cb: &SessionCallbacks,
    ) -> SessionState {
        SessionState {
            model: model.to_string(),
            prices: prices.clone(),
            baseline: baseline.clone(),
            res: TurnResult::default(),
            started_emitted: false,
            has_token_usage: false,
            reply: ReplyScanner::new(),
            reply_item_id: String::new(),
            activity: ActivityTracker::new(),
            cb: cb.clone(),
        }
    }

    fn emit(&self, e: Event) {
        self.cb.event(e);
    }

    fn emit_all(&self, evs: Vec<Event>) {
        for e in evs {
            self.emit(e);
        }
    }

    fn mark_started(&mut self, thread_id: &str) {
        self.res.session_id = thread_id.to_string();
        if self.started_emitted {
            return;
        }
        self.started_emitted = true;
        self.emit(started_event(&self.model, thread_id));
    }

    fn fail(&mut self, msg: &str) {
        let msg = if msg.is_empty() { "turn failed" } else { msg };
        self.res.is_error = true;
        self.res.error = msg.to_string();
        self.res.usage_limited = self.res.usage_limited || usage_limit(msg);
        self.emit(error_event(msg));
    }

    /// Handles one notification; true once the turn has completed.
    pub(super) fn handle_notification(&mut self, method: &str, params: &[u8]) -> bool {
        match method {
            "thread/started" => {
                if let Some(id) = thread_id_of(params) {
                    self.mark_started(&id);
                }
            }
            "item/agentMessage/delta" => {
                if let Ok(p) = serde_json::from_slice::<DeltaParams>(params) {
                    self.agent_delta(&p.item_id, &p.delta);
                }
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                if let Ok(p) = serde_json::from_slice::<DeltaParams>(params)
                    && !p.delta.is_empty()
                {
                    let evs = self.activity.thinking_delta(&p.delta);
                    self.emit_all(evs);
                }
            }
            "item/started" | "item/completed" => {
                if let Ok(p) = serde_json::from_slice::<ItemParams>(params)
                    && !p.item.kind.is_empty()
                {
                    let raw = rawjson::field(params, "item").unwrap_or_default();
                    self.handle_item(method == "item/completed", p.item, raw);
                }
            }
            "turn/plan/updated" => {
                // Codex's own plan (its update_plan tool), sent whole on every change.
                if let Ok(p) = serde_json::from_slice::<PlanParams>(params) {
                    self.emit(plan_event("codex", &codex_plan(&p.plan)));
                }
            }
            "thread/tokenUsage/updated" => {
                if let Ok(p) = serde_json::from_slice::<TokenUsageParams>(params) {
                    self.token_usage(&p.token_usage);
                }
            }
            "error" => {
                if let Ok(p) = serde_json::from_slice::<ErrorParams>(params) {
                    let msg = match (p.message.is_empty(), p.error) {
                        (true, Some(e)) => e.message,
                        _ => p.message,
                    };
                    if !msg.is_empty() && !msg.starts_with("Reconnecting") {
                        self.res.usage_limited = self.res.usage_limited || usage_limit(&msg);
                        self.emit(error_event(&msg));
                        self.res.error = msg;
                    }
                }
            }
            "turn/completed" => {
                self.turn_completed(params);
                return true;
            }
            _ => {}
        }
        false
    }

    fn agent_delta(&mut self, item_id: &str, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.cb.text_delta(delta);
        if !item_id.is_empty() && item_id != self.reply_item_id {
            self.reply = ReplyScanner::new();
            self.reply_item_id = item_id.to_string();
            self.activity.reset_text();
        }
        let blocks = self.reply.feed(delta);
        if !blocks.is_empty() {
            self.activity.touch();
            self.emit_all(blocks);
        }
        let evs = if self.reply.in_fence() {
            self.activity.heartbeat_if_due(ActivityPhase::WritingReply)
        } else {
            self.activity.text_delta(delta)
        };
        self.emit_all(evs);
    }

    fn token_usage(&mut self, tu: &TokenUsage) {
        self.has_token_usage = true;
        if tu.last.input_tokens > 0 {
            self.res.usage.context_tokens = tu.last.input_tokens;
            self.cb.context_tokens(tu.last.input_tokens);
        }
        let t = &tu.total;
        apply_session_totals(
            &mut self.res.usage,
            &self.baseline,
            &self.res.session_id,
            t.input_tokens,
            t.output_tokens,
            Some(t.cached_input_tokens),
        );
    }

    fn turn_completed(&mut self, params: &[u8]) {
        let p: TurnCompleted = serde_json::from_slice(params).unwrap_or_default();
        let usage = usage_event(&self.model, &mut self.res.usage, &self.prices);
        if self.has_token_usage {
            self.emit(usage);
        }
        if p.turn.status == "failed" || p.turn.error.is_some() {
            let mut msg = "turn failed".to_string();
            let mut extra = String::new();
            if let Some(e) = p.turn.error {
                if !e.message.is_empty() {
                    msg = e.message;
                }
                // Codex's structured error kind, verbatim, also says whether
                // a quota ran out.
                extra = rawjson::field(params, "turn")
                    .and_then(|t| rawjson::field(t, "error"))
                    .and_then(|e| rawjson::field(e, "codexErrorInfo"))
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
            }
            self.res.is_error = true;
            self.res.usage_limited =
                self.res.usage_limited || usage_limit(&format!("{msg} {extra}"));
            self.emit(error_event(&msg));
            self.res.error = msg;
        }
    }

    fn handle_item(&mut self, done: bool, it: V2Item, raw: &[u8]) {
        let u = &mut self.res.usage;
        let ev = match it.kind.as_str() {
            "agentMessage" if done => {
                self.reply = ReplyScanner::new();
                self.reply_item_id.clear();
                self.activity.reset();
                if it.text.trim().is_empty() {
                    return;
                }
                self.res.final_text = it.text;
                assistant_event(&self.res.final_text)
            }
            "commandExecution" => {
                self.activity.reset();
                if !done {
                    shell_call_event(u, &it.id, &it.command)
                } else {
                    let failed = it.status == "failed" || it.status == "declined";
                    shell_result_event(
                        u,
                        &it.id,
                        &it.aggregated_output,
                        it.exit_code.unwrap_or(0),
                        failed,
                    )
                }
            }
            "mcpToolCall" => {
                self.activity.reset();
                let tool = mcp_tool_name(&it.server, &it.tool);
                if !done {
                    mcp_call_event(u, &it.id, &tool, it.arguments.unwrap_or(Value::Null))
                } else {
                    let result = rawjson::field(raw, "result").unwrap_or_default();
                    let err = rawjson::field(raw, "error").unwrap_or_default();
                    mcp_result_event(u, &it.id, &tool, &it.status, result, err)
                }
            }
            "fileChange" if done => {
                self.activity.reset();
                let files = it
                    .changes
                    .iter()
                    .map(|c| format!("{} {}", c.kind.kind, c.path).trim().to_string())
                    .collect();
                patch_event(u, &it.id, files, &it.status)
            }
            "webSearch" if done => {
                self.activity.reset();
                web_search_event(u, &it.id, &it.query)
            }
            "reasoning" if done => {
                self.activity.reset();
                let parts = if it.content.is_empty() {
                    &it.summary
                } else {
                    &it.content
                };
                match thinking_event(&parts.join("\n")) {
                    Some(e) => e,
                    None => return,
                }
            }
            _ => return,
        };
        self.emit(ev);
    }
}

impl SessionHarness for Codex {
    fn session_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        let b = build_codex_config(ws, t, true)?;
        let mut argv: Vec<String> = [
            "codex",
            "app-server",
            "--listen",
            "stdio://",
            "--strict-config",
        ]
        .map(String::from)
        .into();
        for c in b.cfg {
            argv.extend(["-c".to_string(), c]);
        }
        Ok(Invocation {
            argv,
            env: b.env,
            files: b.files,
        })
    }

    /// Drives one app-server turn: handshakes and validates hooks/list
    /// before granting bypass_hook_trust on thread/start or thread/resume,
    /// starts the turn, enforces `check_tool` on approval requests, streams
    /// events, captures context tokens, and interrupts via turn/interrupt.
    fn run_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            let (no_tools, expected) = expected_hook_command(ws, turn)?;
            let w = Arc::new(LineWriter::new(io.stdin));
            let ctrl = Arc::new(CodexControl::new(w.clone(), 10));
            cb.control(ctrl.clone());
            let mut handlers = JoinSet::new();
            let mut run = OneShotRun {
                codex: self,
                ws,
                turn,
                cb: &cb,
                w: &w,
                ctrl: &ctrl,
                no_tools,
                expected: &expected,
                handlers: &mut handlers,
            };
            let out = run
                .drive(
                    &cancel,
                    LineReader::with_capacity(CODEX_READ_BUF_CAPACITY, io.stdout),
                )
                .await;
            ctrl.close_all();
            let _ = w.close().await;
            drain(&mut handlers, &cancel).await;
            out
        })
    }
}

/// The borrowed pieces of one `run_session` call.
struct OneShotRun<'a> {
    codex: &'a Codex,
    ws: &'a Workspace,
    turn: &'a Turn,
    cb: &'a SessionCallbacks,
    w: &'a Arc<Writer>,
    ctrl: &'a Arc<CodexControl>,
    no_tools: bool,
    expected: &'a str,
    handlers: &'a mut JoinSet<()>,
}

impl OneShotRun<'_> {
    async fn drive(
        &mut self,
        cancel: &CancellationToken,
        mut reader: LineReader,
    ) -> Result<TurnResult, HarnessError> {
        let (w, ws, t) = (self.w, self.ws, self.turn);
        send(
            w,
            "initialize",
            &json!({
                "jsonrpc": "2.0",
                "id": REQ_INIT,
                "method": "initialize",
                "params": {
                    "clientInfo": {"name": "vesper", "version": "1"},
                    "capabilities": {"experimentalApi": true},
                },
            }),
        )
        .await?;
        let mut st = SessionState::new(
            &t.spec.model,
            &self.codex.prices,
            &self.codex.baseline,
            self.cb,
        );
        while let Some(line) = reader.next(cancel).await? {
            self.cb.raw(&line);
            match classify(&line) {
                Incoming::Request { id, method, params } => {
                    self.handlers.spawn(handle_server_request(
                        w.clone(),
                        self.cb.check_tool.clone(),
                        self.no_tools,
                        id,
                        method,
                        params.to_vec(),
                    ));
                }
                Incoming::Response { id, result, error } => match id {
                    REQ_INIT => {
                        if let Some(e) = error {
                            return Err(rpc_failure("initialize", &e));
                        }
                        send(w, "initialized", &initialized_notification()).await?;
                        send(w, "hooks/list", &hooks_list_request(ws)).await?;
                    }
                    REQ_HOOKS => {
                        if let Some(e) = error {
                            return Err(rpc_failure("hooks/list", &e));
                        }
                        validate_codex_hooks(result, self.expected)?;
                        let (method, req) = thread_open_request(ws, t);
                        send(w, method, &req).await?;
                    }
                    REQ_THREAD => {
                        if let Some(e) = error {
                            st.fail(&e.message);
                            return Ok(st.res);
                        }
                        let Some(thread_id) = thread_id_of(result) else {
                            st.fail("codex thread response missing thread id");
                            return Ok(st.res);
                        };
                        self.ctrl.set_thread(&thread_id);
                        st.mark_started(&thread_id);
                        self.cb.session(&thread_id);
                        let req = json!({
                            "jsonrpc": "2.0",
                            "id": REQ_TURN,
                            "method": "turn/start",
                            "params": turn_start_params(ws, t, &thread_id),
                        });
                        send(w, "turn/start", &req).await?;
                    }
                    REQ_TURN => {
                        if let Some(e) = error {
                            st.fail(&e.message);
                            return Ok(st.res);
                        }
                        if let Some(turn_id) = turn_id_of(result) {
                            self.ctrl.set_turn(&turn_id);
                        }
                    }
                    _ => self.ctrl.resolve(id, error),
                },
                Incoming::Notification { method, params } => {
                    if st.handle_notification(&method, params) {
                        let _ = w.close().await;
                        return Ok(st.res);
                    }
                }
                Incoming::Ignored => {}
            }
        }
        Ok(st.res)
    }
}

impl PersistentSessionHarness for Codex {
    /// Initializes a persistent `codex app-server` thread so follow-up chat
    /// turns can issue `turn/start` without restarting the process.
    fn open_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<Box<dyn PersistentSession>, HarnessError>> {
        Box::pin(async move {
            let (no_tools, expected) = expected_hook_command(ws, turn)?;
            let w = Arc::new(LineWriter::new(io.stdin));
            let ctrl = Arc::new(CodexControl::new(w.clone(), 100));
            cb.control(ctrl.clone());
            let mut reader = LineReader::with_capacity(CODEX_READ_BUF_CAPACITY, io.stdout);
            match open_thread(&cancel, &mut reader, &w, ws, turn, &cb, &expected).await {
                Ok(thread_id) => {
                    ctrl.set_thread(&thread_id);
                    cb.session(&thread_id);
                    Ok(Box::new(CodexPersistentSession {
                        prices: self.prices.clone(),
                        baseline: self.baseline.clone(),
                        w,
                        reader,
                        ws: ws.clone(),
                        ctrl,
                        thread_id,
                        no_tools,
                        next_id: 10,
                        alive: true,
                    }) as Box<dyn PersistentSession>)
                }
                Err(e) => {
                    let _ = w.close().await;
                    Err(e)
                }
            }
        })
    }
}

/// The persistent handshake: initialize, hooks/list, then thread start or
/// resume. Server requests before the thread exists go unanswered.
async fn open_thread(
    cancel: &CancellationToken,
    reader: &mut LineReader,
    w: &Writer,
    ws: &Workspace,
    t: &Turn,
    cb: &SessionCallbacks,
    expected: &str,
) -> Result<String, HarnessError> {
    send(
        w,
        "initialize",
        &json!({
            "jsonrpc": "2.0",
            "id": REQ_INIT,
            "method": "initialize",
            "params": {"clientInfo": {"name": "vesper", "version": "1.0.0"}},
        }),
    )
    .await?;
    while let Some(line) = reader.next(cancel).await? {
        cb.raw(&line);
        let Incoming::Response { id, result, error } = classify(&line) else {
            continue;
        };
        match id {
            REQ_INIT => {
                if let Some(e) = error {
                    return Err(rpc_failure("initialize", &e));
                }
                send(w, "initialized", &initialized_notification()).await?;
                send(w, "hooks/list", &hooks_list_request(ws)).await?;
            }
            REQ_HOOKS => {
                if let Some(e) = error {
                    return Err(rpc_failure("hooks/list", &e));
                }
                validate_codex_hooks(result, expected)?;
                let (method, req) = thread_open_request(ws, t);
                send(w, method, &req).await?;
            }
            REQ_THREAD => {
                if let Some(e) = error {
                    return Err(rpc_failure("thread open", &e));
                }
                return thread_id_of(result).ok_or_else(|| {
                    HarnessError::Protocol("codex thread response missing thread id".into())
                });
            }
            _ => {}
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
}

/// A warm app-server thread kept across chat turns.
struct CodexPersistentSession {
    prices: PriceTable,
    /// The thread's cumulative usage after the last turn that reported it.
    baseline: Usage,
    w: Arc<Writer>,
    reader: LineReader,
    ws: Workspace,
    ctrl: Arc<CodexControl>,
    thread_id: String,
    no_tools: bool,
    next_id: i64,
    alive: bool,
}

impl CodexPersistentSession {
    async fn shutdown(&mut self) -> Result<(), HarnessError> {
        self.alive = false;
        self.ctrl.close_all();
        self.w.close().await
    }

    async fn turn(
        &mut self,
        cancel: &CancellationToken,
        t: &Turn,
        cb: &SessionCallbacks,
        handlers: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let mut st = SessionState::new(&t.spec.model, &self.prices, &self.baseline, cb);
        st.mark_started(&self.thread_id);
        let req_turn = self.next_id;
        self.next_id += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": req_turn,
            "method": "turn/start",
            "params": turn_start_params(&self.ws, t, &self.thread_id),
        });
        if let Err(e) = send(&self.w, "turn/start", &req).await {
            let _ = self.shutdown().await;
            return Err(e);
        }
        loop {
            let line = match self.reader.next(cancel).await {
                Ok(Some(line)) => line,
                Ok(None) => {
                    self.alive = false;
                    return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
                }
                Err(e) => {
                    // A half-read turn leaves the stream out of step; the
                    // session can't take another turn.
                    self.alive = false;
                    return Err(e);
                }
            };
            cb.raw(&line);
            match classify(&line) {
                Incoming::Request { id, method, params } => {
                    handlers.spawn(handle_server_request(
                        self.w.clone(),
                        cb.check_tool.clone(),
                        self.no_tools,
                        id,
                        method,
                        params.to_vec(),
                    ));
                }
                Incoming::Response { id, result, error } if id == req_turn => {
                    if let Some(e) = error {
                        st.fail(&e.message);
                        return Ok(st.res);
                    }
                    if let Some(turn_id) = turn_id_of(result) {
                        self.ctrl.set_turn(&turn_id);
                    }
                }
                Incoming::Response { id, error, .. } => self.ctrl.resolve(id, error),
                Incoming::Notification { method, params } => {
                    if st.handle_notification(&method, params) {
                        if st.has_token_usage {
                            self.baseline = st.res.usage.clone();
                        }
                        return Ok(st.res);
                    }
                }
                Incoming::Ignored => {}
            }
        }
    }
}

impl PersistentSession for CodexPersistentSession {
    fn supports_clean_reset(&self) -> bool {
        true
    }

    fn reset_context<'a>(
        &'a mut self,
        cancel: CancellationToken,
        turn: &'a Turn,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if !self.alive {
                return Err(HarnessError::ClosedPipe);
            }
            let req_id = self.next_id;
            self.next_id += 1;
            let mut clean_turn = turn.clone();
            clean_turn.session_id.clear();
            let (_, mut req) = thread_open_request(&self.ws, &clean_turn);
            req["id"] = Value::from(req_id);
            if let Err(e) = send(&self.w, "thread/start", &req).await {
                let _ = self.shutdown().await;
                return Err(e);
            }
            while let Some(line) = self.reader.next(&cancel).await? {
                match classify(&line) {
                    Incoming::Response { id, result, error } if id == req_id => {
                        if let Some(e) = error {
                            return Err(rpc_failure("thread/start", &e));
                        }
                        let tid = thread_id_of(result).ok_or_else(|| {
                            HarnessError::Protocol(
                                "codex thread/start response missing thread id".into(),
                            )
                        })?;
                        self.ctrl.set_thread(&tid);
                        self.thread_id = tid;
                        self.baseline = Usage::default();
                        return Ok(());
                    }
                    Incoming::Response { id, error, .. } => self.ctrl.resolve(id, error),
                    _ => {}
                }
            }
            self.alive = false;
            Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
        })
    }

    fn run_turn<'a>(
        &'a mut self,
        cancel: CancellationToken,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            if !self.alive {
                return Err(HarnessError::ClosedPipe);
            }
            cb.control(self.ctrl.clone());
            let mut handlers = JoinSet::new();
            let out = self.turn(&cancel, turn, &cb, &mut handlers).await;
            drain(&mut handlers, &cancel).await;
            out
        })
    }

    fn alive(&self) -> bool {
        self.alive
    }

    fn close(&mut self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(self.shutdown())
    }
}

#[test]
fn process_rules_are_sent_on_start_and_resume() {
    use crate::core::Harness;
    let adapter = super::Codex::default();
    let section = format!(
        "{}\n# Space\nUse fenced ui for weather.",
        crate::instructions::SECTION_START
    );
    for session_id in ["", "thread"] {
        let t = Turn {
            system_append: adapter.process_rules(&section).to_owned(),
            session_id: session_id.into(),
            ..Default::default()
        };
        assert_eq!(
            thread_open_request(&Workspace::default(), &t).1["params"]["developerInstructions"],
            section
        );
        let ws = Workspace {
            mcp_url: "http://api:8000/mcp".into(),
            ..Workspace::default()
        };
        let exec = adapter.invocation(&ws, &t).unwrap();
        assert!(
            exec.argv
                .iter()
                .any(|a| a.starts_with("developer_instructions=") && a.contains("Space"))
        );
    }
}
