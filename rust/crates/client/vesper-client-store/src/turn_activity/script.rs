//! Code Mode `run_script` activity folding and formatting, ported from `ChatScriptActivity.swift`.

use std::collections::{HashMap, VecDeque};

use serde_json::{Map, Value};

use super::events::{bare_tool, json_int};
use super::timing::format_span;

/// How a `run_script` call ended, or `running` until its finished event arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaScriptStatus {
    Running,
    Ok,
    RuntimeError,
    SyntaxError,
    Timeout,
    LimitExceeded,
    Cancelled,
}

impl TaScriptStatus {
    pub fn from_raw(raw: &str) -> Option<Self> {
        match raw {
            "running" => Some(Self::Running),
            "ok" => Some(Self::Ok),
            "runtime_error" => Some(Self::RuntimeError),
            "syntax_error" => Some(Self::SyntaxError),
            "timeout" => Some(Self::Timeout),
            "limit_exceeded" => Some(Self::LimitExceeded),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

#[uniffi::export]
impl TaScriptStatus {
    /// The wire value (`ok`, `runtime_error`, …) the UI shows for a failed script.
    pub fn raw_value(&self) -> String {
        match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::RuntimeError => "runtime_error",
            Self::SyntaxError => "syntax_error",
            Self::Timeout => "timeout",
            Self::LimitExceeded => "limit_exceeded",
            Self::Cancelled => "cancelled",
        }
        .to_string()
    }

    pub fn failed(&self) -> bool {
        *self != Self::Running && *self != Self::Ok
    }
}

/// One tool call a script made, from its `script` run events with `phase: "call"`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaScriptCall {
    pub id: i64,
    pub tool: String,
    pub args: Option<String>,
    pub started_ms: i64,
    pub duration_ms: Option<i64>,
    pub done: bool,
    pub ok: bool,
    pub error: Option<String>,
}

/// A `run_script` call as the server reported it.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaScriptRun {
    pub id: String,
    pub code: String,
    pub status: TaScriptStatus,
    pub calls: Vec<TaScriptCall>,
    pub started_at: Option<f64>,
    pub duration_ms: Option<i64>,
    pub timeout_ms: Option<i64>,
    pub max_tool_calls: Option<i64>,
    pub max_parallel: Option<i64>,
    pub error: Option<String>,
    pub tainted: bool,
    pub taint_sources: Vec<String>,
    pub truncated: bool,
    pub logs: Vec<String>,
    /// JSON-encoded `result` value, when present.
    pub result_json: Option<String>,
    pub result_preview: Option<String>,
    pub result_bytes: Option<i64>,
}

/// Parsed error message and optional `(line N)` suffix from a sandbox script error.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaScriptErrorLine {
    pub message: String,
    pub line: Option<i64>,
}

/// One `run_script` tool-call key paired with its script id.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaScriptCallPairing {
    pub call_key: i64,
    pub script_id: String,
}

/// Output of folding a sequence of script events and `run_script` tool calls.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaScriptFoldResult {
    pub scripts: Vec<TaScriptRun>,
    pub pairings: Vec<TaScriptCallPairing>,
}

#[uniffi::export]
impl TaScriptRun {
    /// One line for a step row: "4 calls · 412 ms · 2.1 KB", or "runtime_error · line 3".
    pub fn summary(&self) -> String {
        let running_count = self.calls.iter().filter(|c| !c.done).count();
        let done_count = self.calls.iter().filter(|c| c.done).count();
        script_summary(
            self.status,
            self.calls.len() as i64,
            running_count as i64,
            done_count as i64,
            self.duration_ms,
            self.result_bytes,
            self.error.as_deref(),
        )
    }

    pub fn is_running(&self) -> bool {
        self.status == TaScriptStatus::Running
    }

    pub fn running_call_count(&self) -> i64 {
        self.calls.iter().filter(|c| !c.done).count() as i64
    }

    pub fn done_call_count(&self) -> i64 {
        self.calls.iter().filter(|c| c.done).count() as i64
    }

    pub fn code_lines(&self) -> Vec<String> {
        self.code.split('\n').map(str::to_string).collect()
    }

    /// The line the sandbox blamed, from the "(line N)" it appends to script errors.
    pub fn error_line(&self) -> Option<i64> {
        split_error_line(self.error.as_deref()?).line
    }

    /// The error without its "(line N)" suffix, which the UI shows separately.
    pub fn error_message(&self) -> Option<String> {
        let error = self.error.as_deref().filter(|e| !e.is_empty())?;
        Some(split_error_line(error).message)
    }

    /// Whether a call to `tool` returned outside content, which the agent must treat as data.
    pub fn is_untrusted(&self, tool: String) -> bool {
        self.taint_sources.contains(&bare_tool(&tool))
    }

    /// Milliseconds the script has run: its reported duration once finished, else since it started.
    pub fn elapsed_ms(&self, now_epoch: f64) -> Option<i64> {
        elapsed_ms(self.duration_ms, self.started_at, now_epoch)
    }

    /// The working card's "0.4s / 15s": how long the script has run against its timeout.
    pub fn clock_label(&self, now_epoch: f64) -> Option<String> {
        clock_label(
            self.duration_ms,
            self.started_at,
            self.timeout_ms,
            now_epoch,
        )
    }
}

pub fn split_error_line(error: &str) -> TaScriptErrorLine {
    let trimmed = error.trim();
    if let Some(without_paren) = trimmed.strip_suffix(')')
        && let Some(open) = without_paren.rfind(" (line ")
    {
        let num_str = &without_paren[open + " (line ".len()..];
        if let Ok(line) = num_str.parse::<i64>() {
            return TaScriptErrorLine {
                message: trimmed[..open].to_string(),
                line: Some(line),
            };
        }
    }
    TaScriptErrorLine {
        message: trimmed.to_string(),
        line: None,
    }
}

pub fn format_ms(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format_span(ms)
    }
}

pub fn format_clock(ms: i64) -> String {
    if ms < 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format_span(ms)
    }
}

pub fn format_bytes(bytes: i64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        if kb < 10.0 {
            format!("{kb:.1} KB")
        } else {
            format!("{} KB", kb.round() as i64)
        }
    } else {
        format!("{:.1} MB", kb / 1024.0)
    }
}

pub fn elapsed_ms(
    duration_ms: Option<i64>,
    started_at: Option<f64>,
    now_epoch: f64,
) -> Option<i64> {
    if let Some(d) = duration_ms {
        return Some(d);
    }
    let started = started_at?;
    Some((((now_epoch - started) * 1000.0).round() as i64).max(0))
}

pub fn clock_label(
    duration_ms: Option<i64>,
    started_at: Option<f64>,
    timeout_ms: Option<i64>,
    now_epoch: f64,
) -> Option<String> {
    let elapsed = elapsed_ms(duration_ms, started_at, now_epoch)?;
    let shown = format_clock(elapsed);
    match timeout_ms {
        Some(t) => Some(format!("{shown} / {}", format_span(t))),
        None => Some(shown),
    }
}

pub fn script_summary(
    status: TaScriptStatus,
    total_calls: i64,
    running_calls: i64,
    done_calls: i64,
    duration_ms: Option<i64>,
    result_bytes: Option<i64>,
    error: Option<&str>,
) -> String {
    match status {
        TaScriptStatus::Running => {
            if total_calls == 0 {
                "starting".to_string()
            } else {
                format!("{running_calls} running · {done_calls} done")
            }
        }
        TaScriptStatus::Ok => {
            let mut parts = vec![format!(
                "{total_calls} {}",
                if total_calls == 1 { "call" } else { "calls" }
            )];
            if let Some(ms) = duration_ms {
                parts.push(format_ms(ms));
            }
            if let Some(bytes) = result_bytes {
                parts.push(format_bytes(bytes));
            }
            parts.join(" · ")
        }
        _ => {
            if let Some(err) = error
                && let Some(line) = split_error_line(err).line
            {
                return format!("{} · line {line}", status.raw_value());
            }
            status.raw_value().to_string()
        }
    }
}

/// Folds a turn's `script` run events into `TaScriptRun`s and pairs each with the harness's
/// `run_script` tool call, in order.
#[derive(Default)]
pub struct ScriptFold {
    pub order: Vec<String>,
    pub by_id: HashMap<String, TaScriptRun>,
    pub script_for_call: HashMap<i64, String>,
    unpaired_calls: VecDeque<i64>,
    unpaired_scripts: VecDeque<String>,
}

impl ScriptFold {
    pub fn scripts(&self) -> Vec<TaScriptRun> {
        self.order
            .iter()
            .filter_map(|id| self.by_id.get(id).cloned())
            .collect()
    }

    pub fn pairings(&self) -> Vec<TaScriptCallPairing> {
        let mut out: Vec<TaScriptCallPairing> = self
            .script_for_call
            .iter()
            .map(|(&call_key, script_id)| TaScriptCallPairing {
                call_key,
                script_id: script_id.clone(),
            })
            .collect();
        out.sort_by_key(|p| p.call_key);
        out
    }

    pub fn note_tool_call(&mut self, key: i64, tool: &str) {
        if bare_tool(tool) != "run_script" {
            return;
        }
        if let Some(script_id) = self.unpaired_scripts.pop_front() {
            self.script_for_call.insert(key, script_id);
        } else {
            self.unpaired_calls.push_back(key);
        }
    }

    pub fn ingest(&mut self, payload: &Map<String, Value>, at: f64) {
        let Some(id) = payload.get("script_id").and_then(Value::as_str) else {
            return;
        };
        if id.is_empty() {
            return;
        }
        let id_owned = id.to_string();
        if !self.by_id.contains_key(&id_owned) {
            self.order.push(id_owned.clone());
            if let Some(call_key) = self.unpaired_calls.pop_front() {
                self.script_for_call.insert(call_key, id_owned.clone());
            } else {
                self.unpaired_scripts.push_back(id_owned.clone());
            }
            self.by_id.insert(
                id_owned.clone(),
                TaScriptRun {
                    id: id_owned.clone(),
                    code: String::new(),
                    status: TaScriptStatus::Running,
                    calls: Vec::new(),
                    started_at: Some(at),
                    duration_ms: None,
                    timeout_ms: None,
                    max_tool_calls: None,
                    max_parallel: None,
                    error: None,
                    tainted: false,
                    taint_sources: Vec::new(),
                    truncated: false,
                    logs: Vec::new(),
                    result_json: None,
                    result_preview: None,
                    result_bytes: None,
                },
            );
        }

        let Some(run) = self.by_id.get_mut(&id_owned) else {
            return;
        };

        match payload.get("phase").and_then(Value::as_str) {
            Some("started") => {
                if let Some(code) = payload.get("code").and_then(Value::as_str) {
                    run.code = code.to_string();
                }
                run.started_at = Some(at);
                run.timeout_ms = json_int(payload.get("timeout_ms"));
                run.max_tool_calls = json_int(payload.get("max_tool_calls"));
                run.max_parallel = json_int(payload.get("max_parallel"));
            }
            Some("call") => {
                let Some(call_id) = json_int(payload.get("call_id")) else {
                    return;
                };
                let mut call = run
                    .calls
                    .iter()
                    .find(|c| c.id == call_id)
                    .cloned()
                    .unwrap_or_else(|| TaScriptCall {
                        id: call_id,
                        tool: payload
                            .get("tool")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        args: None,
                        started_ms: 0,
                        duration_ms: None,
                        done: false,
                        ok: false,
                        error: None,
                    });
                if let Some(s) = json_int(payload.get("started_ms")) {
                    call.started_ms = s;
                }
                if payload.get("done").and_then(Value::as_bool) == Some(true) {
                    call.done = true;
                    if let Some(ok) = payload.get("ok").and_then(Value::as_bool) {
                        call.ok = ok;
                    }
                    call.duration_ms = json_int(payload.get("duration_ms"));
                    call.error = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                } else {
                    call.args = payload
                        .get("args")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                if let Some(existing) = run.calls.iter_mut().find(|c| c.id == call_id) {
                    *existing = call;
                } else {
                    run.calls.push(call);
                    run.calls.sort_by_key(|c| c.id);
                }
            }
            Some("finished") => {
                run.status = payload
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(TaScriptStatus::from_raw)
                    .unwrap_or(TaScriptStatus::RuntimeError);
                run.duration_ms = json_int(payload.get("duration_ms"));
                run.error = payload
                    .get("error")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if let Some(tainted) = payload.get("tainted").and_then(Value::as_bool) {
                    run.tainted = tainted;
                }
                if let Some(sources) = payload.get("taint_sources").and_then(Value::as_array) {
                    run.taint_sources = sources
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                }
                if let Some(truncated) = payload.get("truncated").and_then(Value::as_bool) {
                    run.truncated = truncated;
                }
                if let Some(logs) = payload.get("logs").and_then(Value::as_array) {
                    run.logs = logs
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect();
                }
                run.result_json = payload
                    .get("result")
                    .and_then(|v| serde_json::to_string(v).ok());
                run.result_preview = payload
                    .get("result_preview")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                run.result_bytes = json_int(payload.get("result_bytes"));
                for call in &mut run.calls {
                    if !call.done {
                        call.done = true;
                    }
                }
            }
            _ => {}
        }
    }
}
