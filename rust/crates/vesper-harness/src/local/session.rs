//! Bidirectional NDJSON stdio sessions for [`LocalHarness`], keeping the
//! `McpSession` and conversation history warm across consecutive turns and
//! supporting push mid-turn steering (`SessionControl::steer`),
//! `SessionControl::interrupt`, and fail-closed in-process tool policy checks.
//!
//! Wire protocol (`vesper local-harness --stdio`):
//! - Process -> Client (stdout):
//!   - `{"type":"init","model":"...","session_id":"..."}` once ready
//!   - Standard [`StreamEvent`] lines (`text_delta`, `tool_call`, `tool_result`,
//!     `usage`, `done`, `error`)
//!   - `{"type":"permission_request","id":"...","tool":"...","input":{...}}`
//! - Client -> Process (stdin):
//!   - `{"type":"turn","prompt":"...","system_append":"...","model":"..."}`
//!   - `{"type":"steer","message":"..."}`
//!   - `{"type":"interrupt"}`
//!   - `{"type":"permission_response","id":"...","allow":true,"reason":"..."}`

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::cli::{DEFAULT_BASE_URL, McpExecutor, connect_tools, local_mcp_timeout};
use super::client::{
    AgentLoopRequest, ChatMessage, Client, SteerQueue, StreamEvent, ToolDefinition, ToolExecutor,
    error_message,
};
use super::{LocalHarness, LocalParser};
use crate::agentdef::{OPTION_NO_TOOLS, Resolved};
use crate::core::{HarnessError, Invocation, Parser, Turn, TurnResult, Workspace};
use crate::gocompat::null_default;
use crate::session::{
    BoxedWriter, LineReader, LineWriter, PersistentSession, PersistentSessionHarness,
    PolicyDecision, PolicyFn, SessionCallbacks, SessionControl, SessionHarness, SessionIo,
    check_policy,
};

type Writer = Arc<LineWriter<BoxedWriter>>;

// ---------------------------------------------------------------- control

/// Protocol control for a bidirectional `local-harness --stdio` session:
/// supports push steering and turn interruption over stdin.
pub struct LocalControl {
    w: Writer,
}

impl LocalControl {
    fn new(w: Writer) -> LocalControl {
        LocalControl { w }
    }
}

impl SessionControl for LocalControl {
    fn interrupt(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move { self.w.write_json(&json!({"type": "interrupt"})).await })
    }

    fn steer<'a>(&'a self, message: &'a str) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            self.w
                .write_json(&json!({"type": "steer", "message": message}))
                .await
        })
    }
}

// ---------------------------------------------------------------- wire frames

#[derive(Default, Deserialize)]
#[serde(default)]
struct OutgoingFrame {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(deserialize_with = "null_default")]
    tool: String,
    #[serde(default)]
    input: Option<Map<String, Value>>,
    #[serde(deserialize_with = "null_default")]
    text: String,
    #[serde(deserialize_with = "null_default")]
    session_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct IncomingCommand {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    prompt: String,
    #[serde(deserialize_with = "null_default")]
    system_append: String,
    #[serde(deserialize_with = "null_default")]
    model: String,
    #[serde(deserialize_with = "null_default")]
    message: String,
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(default)]
    allow: bool,
    #[serde(default)]
    stateless: bool,
    #[serde(deserialize_with = "null_default")]
    reason: String,
}

struct TurnCommand {
    prompt: String,
    system_append: String,
    model: String,
    stateless: bool,
}

// ---------------------------------------------------------------- client side

fn no_tools(spec: &Resolved) -> bool {
    spec.harness_options
        .get(OPTION_NO_TOOLS)
        .is_some_and(|v| v == "true")
}

fn spawn_permission_check(
    tasks: &mut JoinSet<()>,
    cancel: &CancellationToken,
    w: &Writer,
    policy: Option<PolicyFn>,
    no_tools: bool,
    frame: &OutgoingFrame,
) {
    let w = Arc::clone(w);
    let cancel = cancel.clone();
    let id = frame.id.clone();
    let tool = frame.tool.clone();
    let input = frame.input.clone();
    tasks.spawn(async move {
        let decision = tokio::select! {
            () = cancel.cancelled() => return,
            d = check_policy(policy.as_ref(), no_tools, &tool, input) => d,
        };
        let frame = match decision {
            PolicyDecision::Allow => json!({
                "type": "permission_response",
                "id": id,
                "allow": true,
            }),
            PolicyDecision::Deny(reason) => json!({
                "type": "permission_response",
                "id": id,
                "allow": false,
                "reason": reason,
            }),
        };
        let _ = w.write_json(&frame).await;
    });
}

impl SessionHarness for LocalHarness {
    fn session_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        self.build_invocation(ws, t, true)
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
            let mut sess = self
                .open_session(cancel.clone(), io, ws, turn, cb.clone())
                .await?;
            let res = sess.run_turn(cancel, turn, cb).await;
            let _ = sess.close().await;
            res
        })
    }
}

impl PersistentSessionHarness for LocalHarness {
    fn open_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        _ws: &'a Workspace,
        turn: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<Box<dyn PersistentSession>, HarnessError>> {
        Box::pin(async move {
            let w: Writer = Arc::new(LineWriter::new(io.stdin));
            let ctrl = Arc::new(LocalControl::new(Arc::clone(&w)));
            cb.control(ctrl.clone());

            let mut lines = LineReader::new(io.stdout);
            let mut parser = LocalParser::new(turn.spec.model.trim());
            let mut session_id = turn.session_id.clone();

            loop {
                let line = match lines.next(&cancel).await {
                    Ok(Some(l)) => l,
                    Ok(None) => {
                        let _ = w.close().await;
                        return Err(HarnessError::Io(std::io::ErrorKind::UnexpectedEof.into()));
                    }
                    Err(e) => {
                        let _ = w.close().await;
                        return Err(e);
                    }
                };
                cb.raw(&line);
                if let Ok(frame) = serde_json::from_slice::<OutgoingFrame>(&line) {
                    if !frame.session_id.is_empty() && frame.session_id != session_id {
                        session_id = frame.session_id.clone();
                        cb.session(&session_id);
                    }
                    for ev in parser.line(&line) {
                        cb.event(ev);
                    }
                    if frame.kind == "init" {
                        break;
                    }
                    if frame.kind == "error" {
                        let _ = w.close().await;
                        let msg = if frame.text.is_empty() {
                            parser.result().error
                        } else {
                            frame.text
                        };
                        return Err(HarnessError::Protocol(format!("local-harness init: {msg}")));
                    }
                }
            }

            Ok(Box::new(LocalPersistentSession {
                w,
                lines,
                ctrl,
                no_tools: no_tools(&turn.spec),
                default_model: turn.spec.model.trim().to_string(),
                session_id,
                stateless_next: false,
                alive: true,
            }) as Box<dyn PersistentSession>)
        })
    }
}

struct LocalPersistentSession {
    w: Writer,
    lines: LineReader,
    ctrl: Arc<LocalControl>,
    no_tools: bool,
    default_model: String,
    session_id: String,
    stateless_next: bool,
    alive: bool,
}

impl LocalPersistentSession {
    async fn drive_turn(
        &mut self,
        cancel: &CancellationToken,
        turn: &Turn,
        cb: &SessionCallbacks,
        tasks: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let model = match turn.spec.model.trim() {
            "" => self.default_model.as_str(),
            m => m,
        };
        let mut parser = LocalParser::new(model);
        if !self.session_id.is_empty() {
            parser.set_session_id(&self.session_id);
        }
        let mut last_session = self.session_id.clone();
        loop {
            let Some(line) = self.lines.next(cancel).await? else {
                return Err(HarnessError::Io(std::io::ErrorKind::UnexpectedEof.into()));
            };
            cb.raw(&line);
            let frame = serde_json::from_slice::<OutgoingFrame>(&line).ok();
            if let Some(f) = &frame {
                if f.kind == "permission_request" {
                    spawn_permission_check(
                        tasks,
                        cancel,
                        &self.w,
                        cb.check_tool.clone(),
                        self.no_tools,
                        f,
                    );
                    continue;
                }
                if f.kind == "text_delta" && !f.text.is_empty() {
                    cb.text_delta(&f.text);
                }
            }
            for ev in parser.line(&line) {
                cb.event(ev);
            }
            let res = parser.result();
            if !res.session_id.is_empty() && res.session_id != last_session {
                last_session = res.session_id.clone();
                self.session_id = last_session.clone();
                cb.session(&last_session);
            }
            if let Some(f) = &frame
                && matches!(f.kind.as_str(), "done" | "error")
            {
                return Ok(res);
            }
        }
    }
}

impl PersistentSession for LocalPersistentSession {
    fn supports_clean_reset(&self) -> bool {
        true
    }

    fn reset_context<'a>(
        &'a mut self,
        _cancel: CancellationToken,
        _turn: &'a Turn,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if !self.alive {
                return Err(HarnessError::ClosedPipe);
            }
            self.stateless_next = true;
            self.session_id.clear();
            Ok(())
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
            let model = match turn.spec.model.trim() {
                "" => self.default_model.as_str(),
                m => m,
            };
            let stateless = std::mem::take(&mut self.stateless_next);
            if let Err(e) = self
                .w
                .write_json(&json!({
                    "type": "turn",
                    "prompt": turn.prompt,
                    "system_append": turn.system_append,
                    "model": model,
                    "stateless": stateless,
                }))
                .await
            {
                let _ = self.close().await;
                return Err(HarnessError::Protocol(format!(
                    "local-harness write turn: {e}"
                )));
            }
            let mut tasks = JoinSet::new();
            let res = self.drive_turn(&cancel, turn, &cb, &mut tasks).await;
            tasks.abort_all();
            if res.is_err() {
                self.alive = false;
                let _ = self.w.close().await;
            }
            res
        })
    }

    fn alive(&self) -> bool {
        self.alive
    }

    fn close(&mut self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move {
            self.alive = false;
            self.w.close().await
        })
    }
}

// ---------------------------------------------------------------- server side

type PendingPermissions = Arc<Mutex<HashMap<String, oneshot::Sender<PolicyDecision>>>>;

/// Tool executor that gates every call with a bidirectional `permission_request`
/// round-trip to the parent session (fail closed) before running the inner tool.
struct StdioPolicyExecutor {
    inner: Arc<dyn ToolExecutor>,
    out_tx: mpsc::UnboundedSender<Value>,
    pending: PendingPermissions,
    next_id: AtomicU64,
    cancel: CancellationToken,
}

impl ToolExecutor for StdioPolicyExecutor {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>> {
        Box::pin(async move {
            let id = format!("perm-{}", self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
            let input = serde_json::from_str::<Value>(args_json)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let (tx, rx) = oneshot::channel();
            {
                let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(id.clone(), tx);
            }
            let req = json!({
                "type": "permission_request",
                "id": id,
                "tool": name,
                "input": Value::Object(input),
            });
            if self.out_tx.send(req).is_err() {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                return Err(HarnessError::ClosedPipe);
            }
            let decision = tokio::select! {
                () = self.cancel.cancelled() => {
                    self.pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    return Err(HarnessError::Cancelled);
                }
                res = rx => match res {
                    Ok(d) => d,
                    Err(_) => PolicyDecision::Deny("Vesper tool policy channel closed".into()),
                },
            };
            match decision {
                PolicyDecision::Allow => self.inner.execute(name, args_json).await,
                PolicyDecision::Deny(reason) => {
                    let msg = if reason.is_empty() {
                        "Vesper denied the tool".to_string()
                    } else {
                        reason
                    };
                    Err(HarnessError::Protocol(msg))
                }
            }
        })
    }
}

/// Parses `--stdio` mode flags (`--model`, `--workspace`, `--session`, `--stdio`).
fn parse_stdio_flags(args: &[String]) -> Result<(String, String), HarnessError> {
    let mut model = String::new();
    let mut session = String::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
        let body = arg.trim_start_matches('-');
        if body == "stdio" {
            continue;
        }
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        let take_val = || -> Result<String, HarnessError> {
            match inline {
                Some(v) => Ok(v),
                None => it.next().cloned().ok_or_else(|| {
                    HarnessError::Protocol(format!("flag needs an argument: -{name}"))
                }),
            }
        };
        match name {
            "model" => model = take_val()?,
            "session" => session = take_val()?,
            "workspace" | "prompt-file" => {
                let _ = take_val()?;
            }
            _ => {
                return Err(HarnessError::Protocol(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        }
    }
    Ok((model, session))
}

/// Runs `vesper local-harness --stdio` as a persistent bidirectional session
/// over `stdin` and `stdout`, keeping the MCP session and conversation history
/// warm across consecutive turns.
pub async fn run_stdio_cli<R, W>(
    args: &[String],
    env: &(dyn Fn(&str) -> String + Sync),
    stdin: R,
    stdout: W,
    cancel: &CancellationToken,
) -> Result<(), HarnessError>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let (flag_model, flag_session) = parse_stdio_flags(args)?;
    let base_url = match env("VESPER_LOCAL_BASE_URL").trim() {
        "" => DEFAULT_BASE_URL.to_string(),
        url => url.to_string(),
    };
    let default_model = match flag_model.trim() {
        "" => env("VESPER_LOCAL_MODEL").trim().to_string(),
        m => m.to_string(),
    };
    let api_key = env("VESPER_LOCAL_API_KEY").trim().to_string();
    let default_system = env("VESPER_LOCAL_SYSTEM_APPEND").trim().to_string();
    let session_id = if !flag_session.trim().is_empty() {
        flag_session.trim().to_string()
    } else {
        let from_env = env("VESPER_LOCAL_SESSION_ID").trim().to_string();
        if from_env.is_empty() {
            format!("local-{}", uuid::Uuid::new_v4())
        } else {
            from_env
        }
    };
    let no_tools = env("VESPER_LOCAL_NO_TOOLS") == "1";
    let readonly = env("VESPER_LOCAL_READONLY") == "1";
    let mcp_url = env("VESPER_LOCAL_MCP_URL").trim().to_string();

    let mut mcp_session = None;
    let mut tools: Vec<ToolDefinition> = Vec::new();
    let mut allowed = std::collections::BTreeSet::new();
    if !no_tools && !mcp_url.is_empty() {
        let timeout = local_mcp_timeout(&env("VESPER_LOCAL_MCP_TIMEOUT_SEC"));
        let token = env("VESPER_LOCAL_MCP_TOKEN").trim().to_string();
        if let Some((s, t, a)) = connect_tools(&mcp_url, &token, timeout, readonly, cancel).await {
            mcp_session = Some(s);
            tools = t;
            allowed = a;
        }
    }

    let base_executor: Option<Arc<dyn ToolExecutor>> = mcp_session.as_ref().map(|s| {
        Arc::new(McpExecutor {
            session: Arc::clone(s),
            readonly,
            allowed,
            cancel: cancel.clone(),
        }) as Arc<dyn ToolExecutor>
    });

    let res = run_stdio_loop(
        StdioConfig {
            base_url,
            api_key,
            default_model,
            default_system,
            session_id,
            tools,
            base_executor,
        },
        stdin,
        stdout,
        cancel,
    )
    .await;

    if let Some(s) = mcp_session {
        s.close().await;
    }
    res
}

pub(super) struct StdioConfig {
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) default_model: String,
    pub(super) default_system: String,
    pub(super) session_id: String,
    pub(super) tools: Vec<ToolDefinition>,
    pub(super) base_executor: Option<Arc<dyn ToolExecutor>>,
}

pub(super) async fn run_stdio_loop<R, W>(
    cfg: StdioConfig,
    stdin: R,
    stdout: W,
    cancel: &CancellationToken,
) -> Result<(), HarnessError>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer_handle = tokio::spawn(async move {
        let writer = LineWriter::new(stdout);
        while let Some(v) = out_rx.recv().await {
            if writer.write_json(&v).await.is_err() {
                break;
            }
        }
        let _ = writer.close().await;
    });

    let _ = out_tx.send(json!({
        "type": "init",
        "model": cfg.default_model,
        "session_id": cfg.session_id,
    }));

    let (turn_tx, mut turn_rx) = mpsc::unbounded_channel::<TurnCommand>();
    let steer_queue = SteerQueue::new();
    let active_cancel: Arc<Mutex<Option<CancellationToken>>> = Arc::new(Mutex::new(None));
    let pending: PendingPermissions = Arc::new(Mutex::new(HashMap::new()));

    let reader_task = {
        let cancel = cancel.clone();
        let steer_queue = steer_queue.clone();
        let active_cancel = Arc::clone(&active_cancel);
        let pending = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut lines = LineReader::new(stdin);
            while let Ok(Some(line)) = lines.next(&cancel).await {
                let Ok(cmd) = serde_json::from_slice::<IncomingCommand>(&line) else {
                    continue;
                };
                match cmd.kind.as_str() {
                    "turn" => {
                        let _ = turn_tx.send(TurnCommand {
                            prompt: cmd.prompt,
                            system_append: cmd.system_append,
                            model: cmd.model,
                            stateless: cmd.stateless,
                        });
                    }
                    "steer" => {
                        steer_queue.push(cmd.message);
                    }
                    "interrupt" => {
                        let tok = active_cancel
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        if let Some(t) = tok {
                            t.cancel();
                        }
                    }
                    "permission_response" => {
                        let tx = pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&cmd.id);
                        if let Some(tx) = tx {
                            let decision = if cmd.allow {
                                PolicyDecision::Allow
                            } else {
                                PolicyDecision::Deny(cmd.reason)
                            };
                            let _ = tx.send(decision);
                        }
                    }
                    _ => {}
                }
            }
        })
    };

    let client = Client::default();
    let mut history: Vec<ChatMessage> = Vec::new();

    loop {
        let turn_cmd = tokio::select! {
            () = cancel.cancelled() => break,
            cmd = turn_rx.recv() => match cmd {
                Some(c) => c,
                None => break,
            },
        };
        let turn_cancel = cancel.child_token();
        {
            let mut guard = active_cancel.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(turn_cancel.clone());
        }
        // Drop any stale steers from before this turn started.
        let _ = steer_queue.drain();

        let model = if turn_cmd.model.trim().is_empty() {
            cfg.default_model.clone()
        } else {
            turn_cmd.model.trim().to_string()
        };
        let system_prompt = if turn_cmd.system_append.trim().is_empty() {
            cfg.default_system.clone()
        } else {
            turn_cmd.system_append.clone()
        };
        let tool_executor = cfg.base_executor.as_ref().map(|inner| {
            Arc::new(StdioPolicyExecutor {
                inner: Arc::clone(inner),
                out_tx: out_tx.clone(),
                pending: Arc::clone(&pending),
                next_id: AtomicU64::new(0),
                cancel: turn_cancel.clone(),
            }) as Arc<dyn ToolExecutor>
        });

        let turn_history = if turn_cmd.stateless {
            Vec::new()
        } else {
            history.clone()
        };
        let req = AgentLoopRequest {
            base_url: cfg.base_url.clone(),
            api_key: cfg.api_key.clone(),
            model: model.clone(),
            system_prompt,
            user_prompt: turn_cmd.prompt,
            history: turn_history,
            tools: cfg.tools.clone(),
            tool_executor,
            steer: Some(steer_queue.clone()),
            ..AgentLoopRequest::default()
        };

        let tx = out_tx.clone();
        let sid = cfg.session_id.clone();
        let mut on_event = move |mut ev: StreamEvent| {
            if ev.session_id.is_empty() {
                ev.session_id = sid.clone();
            }
            if let Ok(v) = serde_json::to_value(&ev) {
                let _ = tx.send(v);
            }
        };

        let res = client
            .run_agent_loop(&req, &mut on_event, &turn_cancel)
            .await;
        {
            let mut guard = active_cancel.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        match res {
            Ok(loop_res) => {
                if !turn_cmd.stateless {
                    // Keep non-system messages as warm history for subsequent turns.
                    history = loop_res
                        .messages
                        .into_iter()
                        .filter(|m| m.role != "system")
                        .collect();
                }
            }
            Err(HarnessError::Cancelled) if cancel.is_cancelled() => break,
            Err(e) => {
                // `run_agent_loop` emits an error event on completion errors,
                // but cancellation/validation errors before completion need one
                // so the session client sees the turn terminate cleanly.
                let _ = out_tx.send(json!({
                    "type": "error",
                    "error": error_message(&e),
                    "is_error": true,
                    "model": model,
                    "session_id": cfg.session_id,
                }));
            }
        }
    }

    reader_task.abort();
    drop(out_tx);
    let _ = writer_handle.await;
    Ok(())
}
