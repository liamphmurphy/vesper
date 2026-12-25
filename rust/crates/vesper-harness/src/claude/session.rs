//! Claude Code over its bidirectional stream-json stdio protocol: an
//! `initialize` control request registers a PreToolUse hook callback, user
//! messages go in on stdin, and every `hook_callback` / `can_use_tool` control
//! request is answered from the turn's in-process policy.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::{ClaudeCode, ClaudeParser, go_unmarshal, raw, user_message};
use crate::agentdef::{OPTION_NO_TOOLS, Resolved};
use crate::core::{HarnessError, Invocation, Parser, Turn, TurnResult, Workspace, anthropic_model};
use crate::gocompat::null_default;
use crate::session::{
    BoxedReader, BoxedWriter, LineReader, LineWriter, POLICY_UNAVAILABLE, PersistentSession,
    PersistentSessionHarness, PolicyDecision, PolicyFn, SessionCallbacks, SessionControl,
    SessionHarness, SessionIo, check_policy,
};

type Writer = Arc<LineWriter<BoxedWriter>>;

const INIT_REQUEST_ID: &str = "init-1";

fn initialize_request() -> Value {
    json!({
        "type": "control_request",
        "request_id": INIT_REQUEST_ID,
        "request": {
            "subtype": "initialize",
            "hooks": {"PreToolUse": [{"matcher": "*", "hookCallbackIds": ["vesper_policy"]}]},
        },
    })
}

/// A stdout line's control envelope.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Envelope {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    request_id: String,
    #[serde(deserialize_with = "raw")]
    request: Option<Value>,
    #[serde(deserialize_with = "null_default")]
    response: EnvelopeResponse,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EnvelopeResponse {
    #[serde(deserialize_with = "null_default")]
    subtype: String,
    #[serde(deserialize_with = "null_default")]
    request_id: String,
    #[serde(deserialize_with = "null_default")]
    error: String,
}

impl Envelope {
    /// The envelope, or `None` when the line doesn't decode as one.
    fn parse(line: &[u8]) -> Option<Envelope> {
        serde_json::from_slice(line).ok()
    }

    /// The line's type even when other fields don't decode (read from a
    /// partially filled envelope).
    fn line_type(env: Option<&Envelope>, line: &[u8]) -> String {
        match env {
            Some(e) => e.kind.clone(),
            None => serde_json::from_slice::<Value>(line)
                .ok()
                .and_then(|v| v.get("type")?.as_str().map(str::to_string))
                .unwrap_or_default(),
        }
    }
}

/// Forwards what one stdout line meant to the callbacks: parsed events, a
/// new session ID, a new context size.
struct Forwarder {
    parser: ClaudeParser,
    last_session: String,
    last_context: i64,
}

impl Forwarder {
    fn new(c: &ClaudeCode, cb: &SessionCallbacks) -> Forwarder {
        Forwarder {
            parser: ClaudeParser::new(c.baseline.clone()).with_text_delta(cb.on_text_delta.clone()),
            last_session: String::new(),
            last_context: 0,
        }
    }

    fn line(&mut self, line: &[u8], cb: &SessionCallbacks) {
        for ev in self.parser.line(line) {
            cb.event(ev);
        }
        let res = self.parser.result_ref();
        if !res.session_id.is_empty() && res.session_id != self.last_session {
            self.last_session = res.session_id.clone();
            cb.session(&self.last_session);
        }
        let ctx = res.usage.context_tokens;
        if ctx > 0 && ctx != self.last_context {
            self.last_context = ctx;
            cb.context_tokens(ctx);
        }
    }
}

/// Answers one control request on its own task, so a slow policy check
/// never stalls the stdout reader. Cancellation fails closed: the pending
/// tool is denied.
fn spawn_control_request(
    tasks: &mut JoinSet<()>,
    cancel: &CancellationToken,
    w: &Writer,
    policy: Option<PolicyFn>,
    no_tools: bool,
    req_id: String,
    req: Option<Value>,
) {
    let (cancel, w) = (cancel.clone(), w.clone());
    tasks.spawn(async move {
        let decide = |tool: String, input| async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => PolicyDecision::Deny(POLICY_UNAVAILABLE.into()),
                d = check_policy(policy.as_ref(), no_tools, &tool, input) => d,
            }
        };
        let reply = control_reply(&req_id, req, decide).await;
        // A closed stdin means the turn already ended; nobody is waiting.
        let _ = w.write_json(&reply).await;
    });
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ControlRequest {
    #[serde(deserialize_with = "null_default")]
    subtype: String,
    #[serde(deserialize_with = "null_default")]
    tool_name: String,
    #[serde(deserialize_with = "raw")]
    input: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HookInput {
    #[serde(deserialize_with = "null_default")]
    tool_name: String,
    tool_input: Option<Map<String, Value>>,
}

/// The control_response for one control request, deciding tools with
/// `decide(tool, input)`.
async fn control_reply<F, Fut>(req_id: &str, raw_req: Option<Value>, decide: F) -> Value
where
    F: FnOnce(String, Option<Map<String, Value>>) -> Fut,
    Fut: std::future::Future<Output = PolicyDecision>,
{
    let Some(req) = go_unmarshal::<ControlRequest>(raw_req.as_ref()) else {
        return control_error(req_id, "invalid control request payload");
    };
    match req.subtype.as_str() {
        "hook_callback" => {
            let Some(input) = go_unmarshal::<HookInput>(req.input.as_ref()) else {
                return control_error(req_id, "invalid hook_callback input");
            };
            let mut out = Map::new();
            out.insert("hookEventName".into(), "PreToolUse".into());
            match decide(input.tool_name, input.tool_input).await {
                PolicyDecision::Allow => {
                    out.insert("permissionDecision".into(), "allow".into());
                }
                PolicyDecision::Deny(reason) => {
                    out.insert("permissionDecision".into(), "deny".into());
                    out.insert("permissionDecisionReason".into(), reason.into());
                }
            }
            control_success(req_id, json!({"hookSpecificOutput": out}))
        }
        "can_use_tool" => {
            let input = match req.input {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m,
                Some(_) => return control_error(req_id, "invalid can_use_tool input"),
            };
            match decide(req.tool_name, Some(input.clone())).await {
                PolicyDecision::Allow => {
                    control_success(req_id, json!({"behavior": "allow", "updatedInput": input}))
                }
                PolicyDecision::Deny(reason) => {
                    control_success(req_id, json!({"behavior": "deny", "message": reason}))
                }
            }
        }
        other => control_error(req_id, &format!("unsupported control request: {other}")),
    }
}

pub(crate) fn control_success(req_id: &str, body: Value) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "success", "request_id": req_id, "response": body,
    }})
}

pub(crate) fn control_error(req_id: &str, msg: &str) -> Value {
    json!({"type": "control_response", "response": {
        "subtype": "error", "request_id": req_id, "error": msg,
    }})
}

/// Interrupts and steers a running Claude Code session over stdin.
struct ClaudeControl {
    w: Writer,
    seq: AtomicI64,
}

impl SessionControl for ClaudeControl {
    fn interrupt(&self) -> BoxFuture<'_, Result<(), HarnessError>> {
        Box::pin(async move {
            let id = format!("interrupt-{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1);
            self.w
                .write_json(&json!({
                    "type": "control_request",
                    "request_id": id,
                    "request": {"subtype": "interrupt"},
                }))
                .await
        })
    }

    fn steer<'a>(&'a self, message: &'a str) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if message.trim().is_empty() {
                return Err(HarnessError::Protocol("claude steer: empty message".into()));
            }
            self.w.write_json(&user_message(message, &[])).await
        })
    }
}

fn no_tools(t: &Turn) -> bool {
    t.spec
        .harness_options
        .get(OPTION_NO_TOOLS)
        .is_some_and(|v| v == "true")
}

fn writer_and_control(stdin: BoxedWriter, cb: &SessionCallbacks) -> (Writer, Arc<ClaudeControl>) {
    let w: Writer = Arc::new(LineWriter::new(stdin));
    let ctrl = Arc::new(ClaudeControl {
        w: w.clone(),
        seq: AtomicI64::new(0),
    });
    cb.control(ctrl.clone());
    (w, ctrl)
}

/// Waits for every control-request task.
async fn drain(tasks: &mut JoinSet<()>) {
    while tasks.join_next().await.is_some() {}
}

impl ClaudeCode {
    async fn run_session_inner(
        &self,
        cancel: &CancellationToken,
        w: &Writer,
        stdout: BoxedReader,
        t: &Turn,
        cb: &SessionCallbacks,
        tasks: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let no_tools = no_tools(t);
        w.write_json(&initialize_request())
            .await
            .map_err(|e| HarnessError::Protocol(format!("claude write initialize: {e}")))?;
        let mut fwd = Forwarder::new(self, cb);
        let mut sent_prompt = false;
        let mut lines = LineReader::new(stdout);
        loop {
            let Some(line) = lines.next(cancel).await? else {
                return Ok(fwd.parser.result());
            };
            cb.raw(&line);
            let env = Envelope::parse(&line);
            if let Some(env) = &env {
                match env.kind.as_str() {
                    "control_response" => {
                        if env.response.request_id == INIT_REQUEST_ID {
                            if env.response.subtype == "error" {
                                return Err(HarnessError::Protocol(format!(
                                    "claude initialize: {}",
                                    env.response.error
                                )));
                            }
                            if !sent_prompt {
                                sent_prompt = true;
                                w.write_json(&user_message(&t.prompt, &t.inline_images()))
                                    .await
                                    .map_err(|e| {
                                        HarnessError::Protocol(format!(
                                            "claude write user message: {e}"
                                        ))
                                    })?;
                            }
                        }
                        continue;
                    }
                    "control_request" => {
                        spawn_control_request(
                            tasks,
                            cancel,
                            w,
                            cb.check_tool.clone(),
                            no_tools,
                            env.request_id.clone(),
                            env.request.clone(),
                        );
                        continue;
                    }
                    _ => {}
                }
            }
            fwd.line(&line, cb);
            // The turn is over: closing stdin lets the CLI exit, and the
            // loop reads what it still prints until stdout ends.
            if Envelope::line_type(env.as_ref(), &line) == "result" {
                let _ = w.close().await;
            }
        }
    }
}

impl SessionHarness for ClaudeCode {
    fn session_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        self.stdio_invocation(ws, t)
    }

    /// Drives one stream-json stdio turn: initializes the PreToolUse hook,
    /// sends the prompt, enforces `check_tool` on hook_callback and
    /// can_use_tool requests, forwards parsed events, and closes stdin on
    /// the result.
    fn run_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        _ws: &'a Workspace,
        t: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            let (w, _ctrl) = writer_and_control(io.stdin, &cb);
            let mut tasks = JoinSet::new();
            let res = self
                .run_session_inner(&cancel, &w, io.stdout, t, &cb, &mut tasks)
                .await;
            let _ = w.close().await;
            if res.is_err() {
                tasks.abort_all();
            }
            drain(&mut tasks).await;
            res
        })
    }
}

impl PersistentSessionHarness for ClaudeCode {
    /// Initializes a persistent stream-json process so later chat turns
    /// reuse the warm CLI and MCP connection.
    fn open_session<'a>(
        &'a self,
        cancel: CancellationToken,
        io: SessionIo,
        _ws: &'a Workspace,
        t: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<Box<dyn PersistentSession>, HarnessError>> {
        Box::pin(async move {
            let (w, ctrl) = writer_and_control(io.stdin, &cb);
            let opened = async {
                w.write_json(&initialize_request())
                    .await
                    .map_err(|e| HarnessError::Protocol(format!("claude write initialize: {e}")))?;
                let mut lines = LineReader::new(io.stdout);
                loop {
                    let line = lines.next(&cancel).await?.ok_or_else(|| {
                        HarnessError::Io(std::io::ErrorKind::UnexpectedEof.into())
                    })?;
                    cb.raw(&line);
                    let Some(env) = Envelope::parse(&line) else {
                        continue;
                    };
                    if env.kind == "control_response" && env.response.request_id == INIT_REQUEST_ID
                    {
                        if env.response.subtype == "error" {
                            return Err(HarnessError::Protocol(format!(
                                "claude initialize: {}",
                                env.response.error
                            )));
                        }
                        return Ok(lines);
                    }
                }
            }
            .await;
            match opened {
                Ok(lines) => Ok(Box::new(ClaudePersistentSession {
                    baseline: self.baseline.clone(),
                    w,
                    lines,
                    ctrl,
                    no_tools: no_tools(t),
                    alive: true,
                    model: anthropic_model(&t.spec.model),
                    effort: t.spec.option("effort").to_string(),
                    selections: 0,
                }) as Box<dyn PersistentSession>),
                Err(e) => {
                    let _ = w.close().await;
                    Err(e)
                }
            }
        })
    }
}

struct ClaudePersistentSession {
    /// The last finished turn's usage, so the next turn's cost is a delta of
    /// the session total.
    baseline: crate::core::Usage,
    w: Writer,
    lines: LineReader,
    ctrl: Arc<ClaudeControl>,
    no_tools: bool,
    alive: bool,
    /// What the next turn runs on: the launch flags, then whatever
    /// `prepare_model` last applied.
    model: String,
    effort: String,
    selections: u64,
}

impl ClaudePersistentSession {
    /// Sends one control request between turns and waits for its answer.
    async fn control(
        &mut self,
        cancel: &CancellationToken,
        request: Value,
    ) -> Result<(), HarnessError> {
        self.selections += 1;
        let id = format!("select-{}", self.selections);
        let subtype = request["subtype"].as_str().unwrap_or_default().to_owned();
        self.w
            .write_json(&json!({"type": "control_request", "request_id": id, "request": request}))
            .await
            .map_err(|e| HarnessError::Protocol(format!("claude write {subtype}: {e}")))?;
        loop {
            let Some(line) = self.lines.next(cancel).await? else {
                return Err(HarnessError::Io(std::io::ErrorKind::UnexpectedEof.into()));
            };
            let Some(env) = Envelope::parse(&line) else {
                continue;
            };
            if env.kind == "control_response" && env.response.request_id == id {
                if env.response.subtype == "error" {
                    return Err(HarnessError::Protocol(format!(
                        "claude {subtype}: {}",
                        env.response.error
                    )));
                }
                return Ok(());
            }
        }
    }

    async fn select(
        &mut self,
        cancel: &CancellationToken,
        spec: &Resolved,
    ) -> Result<(), HarnessError> {
        let model = anthropic_model(&spec.model);
        let effort = spec.option("effort");
        // Empty means the CLI's default, which a running session can't go back to.
        if (model.is_empty() && !self.model.is_empty())
            || (effort.is_empty() && !self.effort.is_empty())
        {
            return Err(HarnessError::Protocol(
                "claude can't clear a running session's model or effort".into(),
            ));
        }
        if model != self.model {
            self.control(cancel, json!({"subtype": "set_model", "model": model}))
                .await?;
            self.model = model;
        }
        if effort != self.effort {
            // The flag-settings layer, as `--effort` sets it at launch.
            self.control(
                cancel,
                json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}}),
            )
            .await?;
            self.effort = effort.to_owned();
        }
        Ok(())
    }

    async fn turn(
        &mut self,
        cancel: &CancellationToken,
        cb: &SessionCallbacks,
        tasks: &mut JoinSet<()>,
    ) -> Result<TurnResult, HarnessError> {
        let c = ClaudeCode {
            baseline: self.baseline.clone(),
        };
        let mut fwd = Forwarder::new(&c, cb);
        loop {
            let Some(line) = self.lines.next(cancel).await? else {
                return Err(HarnessError::Io(std::io::ErrorKind::UnexpectedEof.into()));
            };
            cb.raw(&line);
            let env = Envelope::parse(&line);
            if let Some(env) = &env
                && env.kind == "control_request"
            {
                spawn_control_request(
                    tasks,
                    cancel,
                    &self.w,
                    cb.check_tool.clone(),
                    self.no_tools,
                    env.request_id.clone(),
                    env.request.clone(),
                );
                continue;
            }
            fwd.line(&line, cb);
            if Envelope::line_type(env.as_ref(), &line) == "result" {
                let res = fwd.parser.result();
                if res.usage.cost_source == "harness" {
                    self.baseline = res.usage.clone();
                }
                return Ok(res);
            }
        }
    }
}

impl PersistentSession for ClaudePersistentSession {
    fn prepare_model<'a>(
        &'a mut self,
        cancel: CancellationToken,
        spec: &'a Resolved,
    ) -> BoxFuture<'a, Result<(), HarnessError>> {
        Box::pin(async move {
            if !self.alive {
                return Err(HarnessError::ClosedPipe);
            }
            let res = self.select(&cancel, spec).await;
            if res.is_err() {
                // An unanswered request would be read as the next turn's output.
                self.alive = false;
                let _ = self.w.close().await;
            }
            res
        })
    }

    fn run_turn<'a>(
        &'a mut self,
        cancel: CancellationToken,
        t: &'a Turn,
        cb: SessionCallbacks,
    ) -> BoxFuture<'a, Result<TurnResult, HarnessError>> {
        Box::pin(async move {
            if !self.alive {
                return Err(HarnessError::ClosedPipe);
            }
            cb.control(self.ctrl.clone());
            if let Err(e) = self
                .w
                .write_json(&user_message(&t.prompt, &t.inline_images()))
                .await
            {
                let _ = self.close().await;
                return Err(HarnessError::Protocol(format!(
                    "claude write user message: {e}"
                )));
            }
            let mut tasks = JoinSet::new();
            let res = self.turn(&cancel, &cb, &mut tasks).await;
            if res.is_err() {
                // A turn cut off mid-stream leaves its remaining output
                // unread, which the next turn would take for its own: the
                // session can't be reused.
                self.alive = false;
                let _ = self.w.close().await;
                tasks.abort_all();
            }
            drain(&mut tasks).await;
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
