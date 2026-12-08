//! Code Mode: runs a short JavaScript program inside the isolated out-of-process
//! `vesper-sandbox` binary (Boa bytecode interpreter, zero JIT, empty env,
//! memory + recursion caps) while dispatching read-only Vesper tool calls in
//! parallel over stdio JSON-line IPC.
//!
//! Ported from `server/internal/codemode/{codemode,sandbox}.go`.

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

/// How a script ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    RuntimeError,
    SyntaxError,
    Timeout,
    LimitExceeded,
}

/// Limits bounding one script. Zero fields take defaults; larger ones are
/// clamped to maximums.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub timeout: Duration,
    pub max_tool_calls: usize,
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_MAX_TOOL_CALLS: usize = 25;
pub const MAX_MAX_TOOL_CALLS: usize = 50;
pub const MAX_CONCURRENT_CALLS: usize = 8;

const MAX_CODE_BYTES: usize = 64 << 10;
const MAX_RESULT_BYTES: usize = 16 << 10;
const MAX_LOG_BYTES: usize = 4 << 10;
const MAX_TOOL_RESULT_BYTES: usize = 4 << 20;
const JS_HEAP_BYTES: usize = 32 << 20;
/// Matches `rust/vesper-sandbox/src/allocator.rs::OOM_EXIT_CODE`.
const OOM_EXIT_CODE: i32 = 42;
const CRASH_MESSAGE: &str =
    "the sandbox stopped after recursion deeper than about 250 calls; use a loop instead";

impl Limits {
    pub fn normalized(mut self) -> Self {
        if self.timeout.is_zero() {
            self.timeout = DEFAULT_TIMEOUT;
        }
        self.timeout = self.timeout.min(MAX_TIMEOUT);
        if self.max_tool_calls == 0 {
            self.max_tool_calls = DEFAULT_MAX_TOOL_CALLS;
        }
        self.max_tool_calls = self.max_tool_calls.min(MAX_MAX_TOOL_CALLS);
        self
    }
}

pub type InvokeFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;
pub type Invoker = Arc<dyn Fn(String, String) -> InvokeFuture + Send + Sync>;
pub type UntrustedPredicate = Arc<dyn Fn(&str) -> bool + Send + Sync>;
pub type Observer = Arc<dyn Fn(CallEvent) + Send + Sync>;

/// One script and what it may call.
pub struct Request {
    pub code: String,
    pub tools: Vec<String>,
    pub untrusted: Option<UntrustedPredicate>,
    pub invoke: Invoker,
    pub observe: Option<Observer>,
    pub limits: Limits,
    /// Optional explicit binary path override (defaults to `resolve_bin`).
    pub sandbox_bin: Option<PathBuf>,
}

/// A tool call starting (`done == false`, with `args`) or finishing.
#[derive(Clone, Debug)]
pub struct CallEvent {
    pub id: usize,
    pub done: bool,
    pub args: String,
    pub call: Call,
}

/// One tool call a script made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    pub tool: String,
    pub started_ms: i64,
    pub duration_ms: i64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Output of `run_script`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptResult {
    pub status: Status,
    pub result: Value,
    pub logs: Vec<String>,
    pub tool_calls: Vec<Call>,
    pub tainted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taint_sources: Vec<String>,
    pub truncated: bool,
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CodeModeError {
    #[error("script cancelled")]
    Cancelled,
    #[error("start sandbox: {0}")]
    Start(String),
}

/// Locates the `vesper-sandbox` sidecar binary:
/// 1. `VESPER_SANDBOX_BIN` environment override
/// 2. Beside the running executable
/// 3. Checkout staged/build directories walking up from cwd
/// 4. `PATH`
pub fn resolve_bin() -> Result<PathBuf, CodeModeError> {
    if let Ok(env) = std::env::var("VESPER_SANDBOX_BIN") {
        let trimmed = env.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if is_executable(&p) {
                return Ok(p);
            }
            return Err(CodeModeError::Start(format!(
                "VESPER_SANDBOX_BIN={trimmed:?} is not executable"
            )));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let adj = dir.join("vesper-sandbox");
        if is_executable(&adj) {
            return Ok(adj);
        }
        // When running as a test binary under `target/debug/deps/`, check parent `target/debug/`.
        if let Some(parent) = dir.parent() {
            let up = parent.join("vesper-sandbox");
            if is_executable(&up) {
                return Ok(up);
            }
        }
    }
    if let Some(found) = find_checkout_bin("vesper-sandbox") {
        return Ok(found);
    }
    if let Some(found) = find_in_path("vesper-sandbox") {
        return Ok(found);
    }
    Err(CodeModeError::Start(
        "vesper-sandbox binary not found (build with `make build-rust` or set VESPER_SANDBOX_BIN)"
            .into(),
    ))
}

fn find_checkout_bin(name: &str) -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    for _ in 0..8 {
        for rel in [
            Path::new("macos").join("staged").join("bin").join(name),
            Path::new("rust").join("target").join("release").join(name),
            Path::new("rust").join("target").join("debug").join(name),
            Path::new("target").join("release").join(name),
            Path::new("target").join("debug").join(name),
        ] {
            let cand = dir.join(rel);
            if is_executable(&cand) {
                return Some(cand);
            }
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[derive(Serialize)]
struct HostInitMsg<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    code: &'a str,
    tools: &'a [String],
    memory_limit_bytes: usize,
    recursion_limit: usize,
}

#[derive(Serialize)]
struct HostCallAckMsg {
    #[serde(rename = "type")]
    kind: &'static str,
    id: usize,
}

#[derive(Serialize)]
struct HostCallErrMsg<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    error: &'a str,
}

#[derive(Serialize)]
struct HostWaitResMsg<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    results_json: &'a str,
}

#[derive(Deserialize)]
struct SandboxMsg {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    args: String,
    #[serde(default)]
    line: String,
    #[serde(default)]
    value: String,
    #[serde(default, rename = "kind")]
    err_kind: String,
    #[serde(default)]
    message: String,
}

#[derive(Serialize)]
struct CallResultWire {
    id: usize,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Box<serde_json::value::RawValue>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

struct SessionState {
    calls: Vec<Call>,
    finished: Vec<bool>,
    logs: Vec<String>,
    log_bytes: usize,
    truncated: bool,
    limit_hit: bool,
    taint: Vec<String>,
}

struct Outcome {
    value: String,
    err: Option<String>,
    syntax: bool,
    crashed: bool,
    oom: bool,
}

/// Runs `req.code` inside `vesper-sandbox`. Script-level failures (syntax,
/// exception, limit, timeout) are returned in `Ok(ScriptResult)`; `Err` is
/// returned only when `cancel` fires or the sandbox fails to start.
pub async fn run(req: Request, cancel: CancellationToken) -> Result<ScriptResult, CodeModeError> {
    let limits = req.limits.normalized();
    let start = Instant::now();

    if req.code.len() > MAX_CODE_BYTES {
        return Ok(ScriptResult {
            status: Status::SyntaxError,
            result: Value::Null,
            logs: Vec::new(),
            tool_calls: Vec::new(),
            tainted: false,
            taint_sources: Vec::new(),
            truncated: false,
            duration_ms: 0,
            error: format!(
                "the script is {} KB, over the {} KB limit",
                req.code.len() >> 10,
                MAX_CODE_BYTES >> 10
            ),
        });
    }

    let bin = match &req.sandbox_bin {
        Some(p) => p.clone(),
        None => resolve_bin()?,
    };

    let mut cmd = Command::new(&bin);
    // Strip host environment variables so no credentials or paths leak into the child.
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| CodeModeError::Start(e.to_string()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| CodeModeError::Start("missing sandbox stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CodeModeError::Start("missing sandbox stdout".into()))?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| CodeModeError::Start("missing sandbox stderr".into()))?;

    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut stderr_pipe, &mut buf).await;
        String::from_utf8_lossy(&buf).trim().to_string()
    });

    let init_line = serde_json::to_string(&HostInitMsg {
        kind: "init",
        code: &req.code,
        tools: &req.tools,
        memory_limit_bytes: JS_HEAP_BYTES,
        recursion_limit: 250,
    })
    .map_err(|e| CodeModeError::Start(e.to_string()))?;
    if let Err(e) = write_line(&mut stdin, &init_line).await {
        let _ = child.kill().await;
        return Err(CodeModeError::Start(format!("send sandbox init: {e}")));
    }

    let allowed: HashSet<String> = req.tools.iter().cloned().collect();
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_CALLS));
    let (res_tx, mut res_rx) = mpsc::channel::<CallResultWire>(limits.max_tool_calls.max(1));
    let state = Arc::new(Mutex::new(SessionState {
        calls: Vec::new(),
        finished: Vec::new(),
        logs: Vec::new(),
        log_bytes: 0,
        truncated: false,
        limit_hit: false,
        taint: Vec::new(),
    }));
    let run_cancel = cancel.child_token();

    let mut reader = BufReader::with_capacity(64 * 1024, stdout);
    let mut line_buf = Vec::new();
    let mut final_outcome: Option<Outcome> = None;
    let deadline = tokio::time::Instant::now() + limits.timeout;
    let mut timed_out = false;
    let mut caller_cancelled = false;

    loop {
        line_buf.clear();
        let read_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                caller_cancelled = true;
                break;
            }
            () = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
            r = reader.read_until(b'\n', &mut line_buf) => r,
        };
        match read_res {
            Ok(0) => break,
            Ok(_) => {
                let msg: SandboxMsg = match serde_json::from_slice(&line_buf) {
                    Ok(m) => m,
                    Err(e) => {
                        final_outcome = Some(Outcome {
                            value: String::new(),
                            err: Some(format!("invalid sandbox protocol message: {e}")),
                            syntax: false,
                            crashed: false,
                            oom: false,
                        });
                        break;
                    }
                };
                match msg.kind.as_str() {
                    "log" => record_log(&state, &msg.line),
                    "call" => {
                        let start_res = start_tool_call(
                            &allowed,
                            &state,
                            &sem,
                            &res_tx,
                            &req,
                            limits.max_tool_calls,
                            start,
                            run_cancel.clone(),
                            msg.name,
                            msg.args,
                        );
                        let wire = match start_res {
                            Ok(id) => serde_json::to_string(&HostCallAckMsg {
                                kind: "call_ack",
                                id,
                            }),
                            Err(err_msg) => serde_json::to_string(&HostCallErrMsg {
                                kind: "call_err",
                                error: &err_msg,
                            }),
                        };
                        match wire {
                            Ok(s) => {
                                if let Err(e) = write_line(&mut stdin, &s).await {
                                    final_outcome = Some(Outcome {
                                        value: String::new(),
                                        err: Some(e.to_string()),
                                        syntax: false,
                                        crashed: false,
                                        oom: false,
                                    });
                                    break;
                                }
                            }
                            Err(e) => {
                                final_outcome = Some(Outcome {
                                    value: String::new(),
                                    err: Some(e.to_string()),
                                    syntax: false,
                                    crashed: false,
                                    oom: false,
                                });
                                break;
                            }
                        }
                    }
                    "wait" => {
                        let batch_res = tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                caller_cancelled = true;
                                break;
                            }
                            () = tokio::time::sleep_until(deadline) => {
                                timed_out = true;
                                break;
                            }
                            first = res_rx.recv() => first,
                        };
                        let Some(first) = batch_res else {
                            final_outcome = Some(Outcome {
                                value: String::new(),
                                err: Some("tool result channel closed".into()),
                                syntax: false,
                                crashed: false,
                                oom: false,
                            });
                            break;
                        };
                        let mut batch = vec![first];
                        while let Ok(more) = res_rx.try_recv() {
                            batch.push(more);
                        }
                        let raw = match serde_json::to_string(&batch) {
                            Ok(s) => s,
                            Err(e) => {
                                final_outcome = Some(Outcome {
                                    value: String::new(),
                                    err: Some(e.to_string()),
                                    syntax: false,
                                    crashed: false,
                                    oom: false,
                                });
                                break;
                            }
                        };
                        let wire = match serde_json::to_string(&HostWaitResMsg {
                            kind: "wait_res",
                            results_json: &raw,
                        }) {
                            Ok(s) => s,
                            Err(e) => {
                                final_outcome = Some(Outcome {
                                    value: String::new(),
                                    err: Some(e.to_string()),
                                    syntax: false,
                                    crashed: false,
                                    oom: false,
                                });
                                break;
                            }
                        };
                        if let Err(e) = write_line(&mut stdin, &wire).await {
                            final_outcome = Some(Outcome {
                                value: String::new(),
                                err: Some(e.to_string()),
                                syntax: false,
                                crashed: false,
                                oom: false,
                            });
                            break;
                        }
                    }
                    "done" => {
                        final_outcome = Some(Outcome {
                            value: msg.value,
                            err: None,
                            syntax: false,
                            crashed: false,
                            oom: false,
                        });
                        break;
                    }
                    "error" => {
                        let (syntax, crashed) = match msg.err_kind.as_str() {
                            "syntax" => (true, false),
                            "recursion" => (false, true),
                            _ => (false, false),
                        };
                        final_outcome = Some(Outcome {
                            value: String::new(),
                            err: Some(msg.message),
                            syntax,
                            crashed,
                            oom: false,
                        });
                        break;
                    }
                    other => {
                        final_outcome = Some(Outcome {
                            value: String::new(),
                            err: Some(format!("unknown sandbox message type {other:?}")),
                            syntax: false,
                            crashed: false,
                            oom: false,
                        });
                        break;
                    }
                }
            }
            Err(e) => {
                final_outcome = Some(Outcome {
                    value: String::new(),
                    err: Some(e.to_string()),
                    syntax: false,
                    crashed: false,
                    oom: false,
                });
                break;
            }
        }
    }

    run_cancel.cancel();
    drop(stdin);
    if timed_out || caller_cancelled {
        let _ = child.kill().await;
    }
    let exit_status = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    let exit_code = match exit_status {
        Ok(Ok(st)) => st.code(),
        _ => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
    };
    let stderr_text = stderr_task.await.unwrap_or_default();

    if caller_cancelled {
        return Err(CodeModeError::Cancelled);
    }

    let out = if let Some(o) = final_outcome {
        o
    } else if exit_code == Some(OOM_EXIT_CODE) {
        Outcome {
            value: String::new(),
            err: None,
            syntax: false,
            crashed: false,
            oom: true,
        }
    } else if timed_out {
        Outcome {
            value: String::new(),
            err: Some("script timed out".into()),
            syntax: false,
            crashed: false,
            oom: false,
        }
    } else if exit_code != Some(0) {
        let detail = if stderr_text.is_empty() {
            format!("sandbox exited with {exit_code:?}")
        } else {
            format!("sandbox exited with {exit_code:?}: {stderr_text}")
        };
        Outcome {
            value: String::new(),
            err: Some(detail),
            syntax: false,
            crashed: true,
            oom: false,
        }
    } else {
        Outcome {
            value: String::new(),
            err: Some("sandbox exited without a result".into()),
            syntax: false,
            crashed: true,
            oom: false,
        }
    };

    Ok(build_result(&state, out, timed_out, limits, start))
}

async fn write_line(stdin: &mut tokio::process::ChildStdin, line: &str) -> std::io::Result<()> {
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await
}

#[allow(clippy::too_many_arguments)]
fn start_tool_call(
    allowed: &HashSet<String>,
    state: &Arc<Mutex<SessionState>>,
    sem: &Arc<Semaphore>,
    res_tx: &mpsc::Sender<CallResultWire>,
    req: &Request,
    max_tool_calls: usize,
    start: Instant,
    cancel: CancellationToken,
    name: String,
    args: String,
) -> Result<usize, String> {
    if !allowed.contains(&name) {
        return Err(format!(
            "tools.{name} isn't available in run_script, which can call only the read-only tools search_tools lists; call any other tool directly"
        ));
    }
    let id = {
        let Ok(mut st) = state.lock() else {
            return Err("internal session lock poisoned".into());
        };
        if st.calls.len() >= max_tool_calls {
            st.limit_hit = true;
            return Err(format!(
                "a script may make at most {max_tool_calls} tool calls"
            ));
        }
        let id = st.calls.len();
        st.calls.push(Call {
            tool: name.clone(),
            started_ms: start.elapsed().as_millis() as i64,
            duration_ms: 0,
            ok: false,
            error: String::new(),
        });
        st.finished.push(false);
        id
    };

    let invoke = Arc::clone(&req.invoke);
    let untrusted = req.untrusted.clone();
    let observe = req.observe.clone();
    let state = Arc::clone(state);
    let sem = Arc::clone(sem);
    let res_tx = res_tx.clone();

    tokio::spawn(async move {
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                finish_call(
                    &state,
                    &observe,
                    &untrusted,
                    &res_tx,
                    id,
                    &name,
                    CallResultWire {
                        id,
                        ok: false,
                        value: None,
                        error: "the script ended before this call started".into(),
                    },
                    Instant::now(),
                ).await;
                return;
            }
            p = sem.acquire_owned() => p,
        };
        let Ok(_permit) = permit else {
            return;
        };

        let began = Instant::now();
        let started_call = {
            if let Ok(mut st) = state.lock() {
                st.calls[id].started_ms = start.elapsed().as_millis() as i64;
                Some(st.calls[id].clone())
            } else {
                None
            }
        };
        if let (Some(obs), Some(call)) = (&observe, started_call) {
            obs(CallEvent {
                id,
                done: false,
                args: args.clone(),
                call,
            });
        }

        let fut = std::panic::AssertUnwindSafe(invoke(name.clone(), args));
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => Err("the script ended before this call finished".to_string()),
            r = fut.catch_unwind() => match r {
                Ok(res) => res,
                Err(_) => Err(format!("tools.{name} failed unexpectedly")),
            }
        };

        let wire = match outcome {
            Err(e) => CallResultWire {
                id,
                ok: false,
                value: None,
                error: e,
            },
            Ok(out) if out.len() > MAX_TOOL_RESULT_BYTES => CallResultWire {
                id,
                ok: false,
                value: None,
                error: format!(
                    "tools.{name} returned {} KB, over the {} MB a script can take; narrow the call",
                    out.len() >> 10,
                    MAX_TOOL_RESULT_BYTES >> 20
                ),
            },
            Ok(out) if out.is_empty() => CallResultWire {
                id,
                ok: true,
                value: serde_json::value::RawValue::from_string("null".into()).ok(),
                error: String::new(),
            },
            Ok(out) => match serde_json::value::RawValue::from_string(out) {
                Ok(raw) => CallResultWire {
                    id,
                    ok: true,
                    value: Some(raw),
                    error: String::new(),
                },
                Err(_) => CallResultWire {
                    id,
                    ok: false,
                    value: None,
                    error: format!("tools.{name} returned invalid JSON"),
                },
            },
        };
        finish_call(
            &state, &observe, &untrusted, &res_tx, id, &name, wire, began,
        )
        .await;
    });

    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn finish_call(
    state: &Arc<Mutex<SessionState>>,
    observe: &Option<Observer>,
    untrusted: &Option<UntrustedPredicate>,
    res_tx: &mpsc::Sender<CallResultWire>,
    id: usize,
    name: &str,
    wire: CallResultWire,
    began: Instant,
) {
    let done_call = {
        if let Ok(mut st) = state.lock() {
            let dur = began.elapsed().as_millis() as i64;
            st.calls[id].duration_ms = dur;
            st.calls[id].ok = wire.ok;
            st.calls[id].error = wire.error.clone();
            st.finished[id] = true;
            if wire.ok
                && untrusted.as_ref().is_some_and(|u| u(name))
                && !st.taint.iter().any(|t| t == name)
            {
                st.taint.push(name.to_string());
            }
            Some(st.calls[id].clone())
        } else {
            None
        }
    };
    if let (Some(obs), Some(call)) = (observe, done_call) {
        obs(CallEvent {
            id,
            done: true,
            args: String::new(),
            call,
        });
    }
    let _ = res_tx.send(wire).await;
}

fn record_log(state: &Arc<Mutex<SessionState>>, line: &str) {
    let Ok(mut st) = state.lock() else {
        return;
    };
    let room = MAX_LOG_BYTES.saturating_sub(st.log_bytes);
    let kept = if line.len() > room {
        st.truncated = true;
        truncate_utf8(line, room)
    } else {
        line
    };
    if !kept.is_empty() {
        st.logs.push(kept.to_string());
        st.log_bytes += kept.len();
    }
}

fn build_result(
    state: &Arc<Mutex<SessionState>>,
    out: Outcome,
    timed_out: bool,
    limits: Limits,
    start: Instant,
) -> ScriptResult {
    let duration_ms = start.elapsed().as_millis() as i64;
    let (mut calls, finished, logs, mut truncated, limit_hit, taint) = match state.lock() {
        Ok(st) => (
            st.calls.clone(),
            st.finished.clone(),
            st.logs.clone(),
            st.truncated,
            st.limit_hit,
            st.taint.clone(),
        ),
        Err(_) => (Vec::new(), Vec::new(), Vec::new(), false, false, Vec::new()),
    };

    for (i, done) in finished.into_iter().enumerate() {
        if !done && let Some(c) = calls.get_mut(i) {
            c.duration_ms = duration_ms - c.started_ms;
            c.error = "still running when the script ended".into();
        }
    }

    let mut result_val = Value::Null;
    let mut err_msg = String::new();
    if !out.value.is_empty() {
        if out.value.len() > MAX_RESULT_BYTES {
            let cut = truncate_utf8(&out.value, MAX_RESULT_BYTES);
            result_val = Value::String(cut.to_string());
            truncated = true;
            err_msg = format!(
                "the result was {} KB, over the {} KB limit, so this is its start as a string; return only the fields you need",
                out.value.len() >> 10,
                MAX_RESULT_BYTES >> 10
            );
        } else {
            result_val = serde_json::from_str(&out.value).unwrap_or(Value::Null);
        }
    }

    let status = if timed_out && (out.err.is_some() || out.oom) {
        err_msg = format!("the script ran longer than {:?}", limits.timeout);
        Status::Timeout
    } else if out.syntax {
        err_msg = out.err.unwrap_or_default();
        Status::SyntaxError
    } else if limit_hit {
        err_msg = format!(
            "the script tried to make more than {} tool calls",
            limits.max_tool_calls
        );
        Status::LimitExceeded
    } else if out.oom
        || out
            .err
            .as_deref()
            .is_some_and(|e| e.contains("out of memory"))
    {
        err_msg = format!(
            "the script used more than its {} MB of memory",
            JS_HEAP_BYTES >> 20
        );
        Status::LimitExceeded
    } else if out.crashed {
        err_msg = CRASH_MESSAGE.to_string();
        Status::RuntimeError
    } else if let Some(e) = out.err {
        err_msg = e;
        Status::RuntimeError
    } else {
        Status::Ok
    };

    ScriptResult {
        status,
        result: result_val,
        logs,
        tool_calls: calls,
        tainted: !taint.is_empty(),
        taint_sources: taint,
        truncated,
        duration_ms,
        error: err_msg,
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if max_bytes == 0 {
        return "";
    }
    if s.len() <= max_bytes {
        return s;
    }
    let mut n = max_bytes;
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limits_normalization() {
        let d = Limits::default().normalized();
        assert_eq!(d.timeout, DEFAULT_TIMEOUT);
        assert_eq!(d.max_tool_calls, DEFAULT_MAX_TOOL_CALLS);

        let big = Limits {
            timeout: Duration::from_secs(999),
            max_tool_calls: 999,
        }
        .normalized();
        assert_eq!(big.timeout, MAX_TIMEOUT);
        assert_eq!(big.max_tool_calls, MAX_MAX_TOOL_CALLS);
    }

    #[test]
    fn truncate_utf8_respects_boundaries() {
        assert_eq!(truncate_utf8("éé", 3), "é");
        assert_eq!(truncate_utf8("abc", 10), "abc");
        assert_eq!(truncate_utf8("abc", 0), "");
    }

    #[tokio::test]
    async fn oversize_script_returns_syntax_error_without_spawning() {
        let code = "a".repeat(MAX_CODE_BYTES + 10);
        let invoke: Invoker = Arc::new(|_, _| Box::pin(async { Ok("null".into()) }));
        let res = run(
            Request {
                code,
                tools: vec![],
                untrusted: None,
                invoke,
                observe: None,
                limits: Limits::default(),
                sandbox_bin: Some(PathBuf::from("/nonexistent-sandbox")),
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(res.status, Status::SyntaxError);
        assert!(res.error.contains("over the 64 KB limit"));
        assert_eq!(res.result, json!(null));
    }
}
