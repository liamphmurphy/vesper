//! Persistent sessions: Claude's stream-json stdin, the
//! codex app-server's JSON-RPC and agy's ACP, plus the in-turn policy checks
//! each one asks its client to approve.

use std::io::{BufRead as _, BufReader, Read};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;

use crate::gocompat::{env, unix_in};
use crate::gojson::{Dec, J, go_string, obj, parse, parse_raw_members};
use crate::out::{
    EV, Proto, await_pending, push_steer, register_pending, resolve_pending, signal_interrupt,
    state, watch_signals, write_json,
};

pub const CODEX_TURN_ID: &str = "turn_1";

static POLICY_SEQ: AtomicI64 = AtomicI64::new(0);

/// Go's `bufio.Scanner` over lines: drops the newline and one trailing CR,
/// and stops at the first line of `max` bytes or more.
pub struct Lines<R: Read> {
    r: BufReader<R>,
    max: usize,
    done: bool,
}

impl<R: Read> Lines<R> {
    pub fn new(r: R, max: usize) -> Lines<R> {
        Lines {
            r: BufReader::new(r),
            max,
            done: false,
        }
    }
}

impl<R: Read> Iterator for Lines<R> {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        if self.done {
            return None;
        }
        let mut line = Vec::new();
        match self.r.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => {
                self.done = true;
                return None;
            }
            Ok(_) => {}
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        if line.len() >= self.max {
            self.done = true;
            return None;
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Some(line)
    }
}

/// The session's scanner limit (`sc.Buffer(…, 16<<20)`).
const SESSION_MAX_LINE: usize = 16 << 20;

/// `base64.StdEncoding.DecodeString`, keeping what decoded before an error.
pub fn b64_decode(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(&s) {
        return b;
    }
    // Go returns the bytes of the whole quanta before the bad one.
    let mut out = Vec::new();
    for chunk in s.as_bytes().chunks(4) {
        match base64::engine::general_purpose::STANDARD.decode(chunk) {
            Ok(b) if chunk.len() == 4 => out.extend(b),
            _ => break,
        }
    }
    out
}

/// A JSON-RPC message's id: its raw text, if present (`null` included).
fn raw_id(members: &[(String, String)]) -> Option<String> {
    members
        .iter()
        .rev()
        .find(|(k, _)| k == "id")
        .or_else(|| {
            members
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case("id"))
        })
        .map(|(_, v)| v.clone())
}

/// `normalizeID(raw)`.
fn normalize_id(raw: &str) -> String {
    match parse(raw.as_bytes(), false) {
        Ok(J::Str(s)) => s,
        _ => raw.trim().to_string(),
    }
}

/// A decoded `rpcMsg`.
struct RpcMsg {
    /// The id unless absent or null (Go's `len(ID) > 0 && ID != "null"`).
    id: Option<String>,
    /// The raw id, `null` included (what session/prompt answers to).
    raw_id: Option<String>,
    method: String,
    params: J,
}

/// Decodes a line into `rpcMsg`, `None` where Go's Unmarshal fails.
fn decode_rpc(raw: &[u8]) -> Option<RpcMsg> {
    let members = parse_raw_members(raw).ok()??;
    let v = parse(raw, false).ok()?;
    let mut d = Dec::new();
    let method = d.string(v.field("method"));
    if !d.ok {
        return None;
    }
    let raw = raw_id(&members);
    Some(RpcMsg {
        id: raw.clone().filter(|r| r != "null"),
        raw_id: raw,
        method,
        params: v.field("params").cloned().unwrap_or(J::Null),
    })
}

fn reply(id: &str, result: J) {
    write_json(&obj([
        ("jsonrpc", "2.0".into()),
        ("id", J::Raw(id.to_string())),
        ("result", result),
    ]));
}

fn reply_opt(id: &Option<String>, result: J) {
    if let Some(id) = id {
        reply(id, result);
    }
}

fn reply_error(id: &Option<String>, code: i64, message: String) {
    write_json(&obj([
        ("jsonrpc", "2.0".into()),
        ("id", id.clone().map_or(J::Null, J::Raw)),
        (
            "error",
            obj([("code", J::Int(code)), ("message", message.into())]),
        ),
    ]));
}

/// `p.Field` from lenient params (`_ = json.Unmarshal(params, &p)`).
fn lenient_str(p: &J, key: &str) -> String {
    match p.field(key) {
        Some(J::Str(s)) => s.clone(),
        _ => String::new(),
    }
}

fn lenient_arr(p: &J, key: &str) -> Vec<J> {
    match p.field(key) {
        Some(J::Arr(a)) => a.clone(),
        _ => Vec::new(),
    }
}

/// Runs a reader thread over stdin, closing `stdin_closed` when it ends.
fn spawn_stdin(mut handle: impl FnMut(Vec<u8>) + Send + 'static) {
    std::thread::spawn(move || {
        for line in Lines::new(std::io::stdin(), SESSION_MAX_LINE) {
            handle(line);
        }
        EV.update(|e| {
            e.stdin_closed = true;
            e.user_ready = true;
        });
    });
}

// ---------------------------------------------------------------------------
// Claude stream-json.

/// Decodes a user message's content: its text and inline images.
fn user_content(content: Option<&J>) -> (String, Vec<String>) {
    match content {
        Some(J::Str(s)) => return (s.clone(), Vec::new()),
        Some(J::Null) => return (String::new(), Vec::new()),
        _ => {}
    }
    let Some(J::Arr(blocks)) = content else {
        return (String::new(), Vec::new());
    };
    // Strict: any mismatch drops the whole decode.
    let mut d = Dec::new();
    let mut parsed = Vec::new();
    for bl in blocks {
        let Some(o) = d.object(Some(bl)) else {
            parsed.push((String::new(), String::new()));
            continue;
        };
        let text = d.string(o.field("text"));
        let data = d
            .object(o.field("source"))
            .map(|s| d.string(s.field("data")))
            .unwrap_or_default();
        parsed.push((text, data));
    }
    if !d.ok {
        return (String::new(), Vec::new());
    }
    let mut txt = String::new();
    let mut inline = Vec::new();
    for (text, data) in parsed {
        if data.is_empty() {
            txt = text;
            continue;
        }
        inline.push(go_string(&b64_decode(&data)));
    }
    (txt, inline)
}

/// `claudeSessionHandshake()`: initializes the session and waits for the
/// first user turn; later user lines steer, control lines are answered.
pub fn claude_session_handshake() -> (String, Vec<String>) {
    state().proto = Proto::ClaudeSession;
    watch_signals();
    let (tx, rx) = mpsc::channel::<(String, Vec<String>)>();
    let mut initial_seen = false;
    spawn_stdin(move |raw| {
        let Ok(v) = parse(&raw, false) else {
            return;
        };
        if !matches!(v, J::Obj(_) | J::Null) {
            return;
        }
        let mut d = Dec::new();
        let typ = d.string(v.field("type"));
        let request_id = d.string(v.field("request_id"));
        let response = d.object(v.field("response"));
        let resp_request_id = response
            .map(|r| d.string(r.field("request_id")))
            .unwrap_or_default();
        if let Some(r) = response {
            d.string(r.field("subtype"));
        }
        let message = d.object(v.field("message"));
        if !d.ok {
            return;
        }
        match typ.as_str() {
            "control_request" => {
                let subtype = v
                    .field("request")
                    .map(|r| lenient_str(r, "subtype"))
                    .unwrap_or_default();
                write_json(&obj([
                    ("type", "control_response".into()),
                    (
                        "response",
                        obj([
                            ("subtype", "success".into()),
                            ("request_id", request_id.into()),
                            ("response", J::Obj(Vec::new())),
                        ]),
                    ),
                ]));
                if subtype == "interrupt" {
                    signal_interrupt();
                }
            }
            "control_response" => {
                resolve_pending(&resp_request_id, raw);
            }
            "user" => {
                let (txt, inline) = user_content(message.and_then(|m| m.field("content")));
                if !initial_seen {
                    initial_seen = true;
                    let _ = tx.send((txt, inline));
                    EV.update(|e| e.user_ready = true);
                } else {
                    push_steer(txt);
                }
            }
            _ => {}
        }
    });
    EV.wait(None, |e| e.user_ready || e.interrupted);
    rx.try_recv().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// codex app-server.

/// What a session handshake hands the turn.
#[derive(Default)]
pub struct Turn {
    pub prompt: String,
    pub resume: String,
    pub model: String,
    pub mcp_url: String,
    pub token_env: String,
    pub mcp_approval: String,
    pub images: Vec<String>,
    pub inline: Vec<String>,
    pub ok: bool,
}

/// `parseCodexConfigArgs(args)`.
pub fn parse_codex_config_args(args: &[String]) -> (String, String, String) {
    let (mut url, mut token, mut approval) = (String::new(), String::new(), String::new());
    let mut i = 0;
    while i < args.len() {
        if args[i] != "-c" || i + 1 >= args.len() {
            i += 1;
            continue;
        }
        let kv = &args[i + 1];
        i += 2;
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let v = v.trim_matches('"').to_string();
        match k {
            "mcp_servers.vesper.url" | "mcp_servers.lazyagents.url" => url = v,
            "mcp_servers.vesper.bearer_token_env_var"
            | "mcp_servers.lazyagents.bearer_token_env_var" => token = v,
            "mcp_servers.vesper.default_tools_approval_mode"
            | "mcp_servers.lazyagents.default_tools_approval_mode" => {
                approval = v;
            }
            _ => {}
        }
    }
    (url, token, approval)
}

/// `runCodexAppServer(args)`.
pub fn run_codex_app_server(args: &[String]) -> Turn {
    {
        let mut st = state();
        st.codex = true;
        st.proto = Proto::CodexServer;
    }
    watch_signals();
    let mut t = Turn::default();
    (t.mcp_url, t.token_env, t.mcp_approval) = parse_codex_config_args(args);
    let (tx, rx) = mpsc::sync_channel::<RpcMsg>(16);
    spawn_stdin(move |raw| {
        let Some(msg) = decode_rpc(&raw) else {
            return;
        };
        if msg.method.is_empty() && msg.id.is_some() {
            resolve_pending(&normalize_id(msg.id.as_deref().unwrap_or_default()), raw);
            return;
        }
        match msg.method.as_str() {
            "turn/interrupt" => {
                reply_opt(&msg.id, J::Obj(Vec::new()));
                signal_interrupt();
            }
            "turn/steer" => {
                if !env("FAKE_HARNESS_REJECT_STEER").is_empty() {
                    if msg.id.is_some() {
                        reply_error(&msg.id, -32601, "turn/steer unsupported".into());
                    }
                    return;
                }
                let parts: Vec<String> = lenient_arr(&msg.params, "input")
                    .iter()
                    .map(|i| lenient_str(i, "text"))
                    .filter(|t| !t.is_empty())
                    .collect();
                push_steer(parts.join("\n"));
                reply_opt(&msg.id, J::Obj(Vec::new()));
            }
            _ => {
                // Like a bounded channel send: blocks once 16 wait unread.
                let _ = tx.send(msg);
            }
        }
    });

    for msg in rx {
        let id = &msg.id;
        match msg.method.as_str() {
            "initialize" => reply(
                id.as_deref().unwrap_or("null"),
                obj([("userAgent", "fake-codex/1".into())]),
            ),
            "initialized" => {}
            "model/list" => reply(
                id.as_deref().unwrap_or("null"),
                obj([(
                    "data",
                    J::Arr(vec![obj([
                        ("model", "gpt-5-codex".into()),
                        ("displayName", "GPT-5 Codex (fake)".into()),
                        ("isDefault", J::Bool(true)),
                    ])]),
                )]),
            ),
            "account/rateLimits/read" => reply(
                id.as_deref().unwrap_or("null"),
                obj([(
                    "rateLimits",
                    obj([
                        ("limitId", "codex".into()),
                        ("planType", "plus".into()),
                        (
                            "primary",
                            obj([
                                ("usedPercent", J::Int(46)),
                                ("windowDurationMins", J::Int(300)),
                                ("resetsAt", J::Int(unix_in(3))),
                            ]),
                        ),
                        (
                            "secondary",
                            obj([
                                ("usedPercent", J::Int(72)),
                                ("windowDurationMins", J::Int(10080)),
                                ("resetsAt", J::Int(unix_in(120))),
                            ]),
                        ),
                    ]),
                )]),
            ),
            "hooks/list" => reply(
                id.as_deref().unwrap_or("null"),
                obj([(
                    "data",
                    J::Arr(vec![obj([
                        ("errors", J::Arr(Vec::new())),
                        (
                            "hooks",
                            J::Arr(vec![obj([
                                ("enabled", J::Bool(true)),
                                ("source", "sessionFlags".into()),
                                ("handlerType", "command".into()),
                                ("command", env("VESPER_POLICY_HOOK_COMMAND").into()),
                                ("eventName", "preToolUse".into()),
                                ("matcher", "*".into()),
                                ("trustStatus", "untrusted".into()),
                            ])]),
                        ),
                    ])]),
                )]),
            ),
            "thread/start" => {
                let model = lenient_str(&msg.params, "model");
                if !model.is_empty() {
                    t.model = model;
                }
                let session = uuid::Uuid::new_v4().to_string();
                crate::turn::record_local_session(&session);
                state().session = session.clone();
                t.resume = String::new();
                reply(
                    id.as_deref().unwrap_or("null"),
                    obj([("thread", obj([("id", session.into())]))]),
                );
            }
            "thread/resume" => {
                let thread = lenient_str(&msg.params, "threadId");
                let model = lenient_str(&msg.params, "model");
                if !model.is_empty() {
                    t.model = model;
                }
                if crate::turn::resume_is_gone(&thread) {
                    reply_error(
                        id,
                        -32600,
                        format!("No conversation found with session ID: {thread}"),
                    );
                    crate::out::wait_eof_or_timeout(Duration::from_secs(5));
                    t.resume = thread;
                    t.prompt.clear();
                    t.images.clear();
                    t.ok = false;
                    return t;
                }
                state().session = thread.clone();
                t.resume = thread.clone();
                reply(
                    id.as_deref().unwrap_or("null"),
                    obj([("thread", obj([("id", thread.into())]))]),
                );
            }
            "turn/start" => {
                let model = lenient_str(&msg.params, "model");
                if !model.is_empty() {
                    t.model = model;
                }
                let effort = lenient_str(&msg.params, "effort");
                if !effort.is_empty() {
                    state().effort = effort;
                }
                for input in lenient_arr(&msg.params, "input") {
                    match lenient_str(&input, "type").as_str() {
                        "text" => t.prompt = lenient_str(&input, "text"),
                        "localImage" => t.images.push(lenient_str(&input, "path")),
                        _ => {}
                    }
                }
                reply(
                    id.as_deref().unwrap_or("null"),
                    obj([("turn", obj([("id", CODEX_TURN_ID.into())]))]),
                );
                t.ok = true;
                return t;
            }
            _ => reply_opt(id, J::Obj(Vec::new())),
        }
    }
    Turn {
        mcp_url: t.mcp_url,
        token_env: t.token_env,
        mcp_approval: t.mcp_approval,
        ..Turn::default()
    }
}

// ---------------------------------------------------------------------------
// agy ACP.

/// `runAgyACPSession()`.
pub fn run_agy_acp_session() -> Turn {
    state().proto = Proto::AgyAcp;
    watch_signals();
    let (tx, rx) = mpsc::sync_channel::<RpcMsg>(16);
    spawn_stdin(move |raw| {
        let Some(msg) = decode_rpc(&raw) else {
            return;
        };
        if msg.method.is_empty() && msg.id.is_some() {
            resolve_pending(&normalize_id(msg.id.as_deref().unwrap_or_default()), raw);
            return;
        }
        if msg.method == "session/cancel" {
            signal_interrupt();
            return;
        }
        let _ = tx.send(msg);
    });

    let mut t = Turn::default();
    for msg in rx {
        let id = &msg.id;
        let rid = id.as_deref().unwrap_or("null");
        match msg.method.as_str() {
            "initialize" => reply(rid, obj([("protocolVersion", J::Int(1))])),
            "authenticate" => reply(rid, J::Obj(Vec::new())),
            "session/new" => {
                let session = uuid::Uuid::new_v4().to_string();
                crate::turn::record_local_session(&session);
                state().session = session.clone();
                t.resume = String::new();
                reply(rid, obj([("sessionId", session.into())]));
            }
            "session/load" => {
                let sid = lenient_str(&msg.params, "sessionId");
                if crate::turn::resume_is_gone(&sid) {
                    reply_error(
                        id,
                        -32000,
                        format!("No conversation found with session ID: {sid}"),
                    );
                    crate::out::wait_eof_or_timeout(Duration::from_secs(5));
                    return Turn {
                        resume: sid,
                        model: t.model,
                        ..Turn::default()
                    };
                }
                state().session = sid.clone();
                t.resume = sid.clone();
                reply(rid, obj([("sessionId", sid.into())]));
            }
            "session/set_config_option" => {
                let cfg = lenient_str(&msg.params, "configId");
                let value = lenient_str(&msg.params, "value");
                if cfg == "model" && !value.is_empty() {
                    t.model = value.clone();
                }
                if cfg == "thought_level" && !value.is_empty() {
                    state().effort = value;
                }
                reply(rid, J::Obj(Vec::new()));
            }
            "session/prompt" => {
                state().acp_prompt_id = msg.raw_id.clone();
                for bl in lenient_arr(&msg.params, "prompt") {
                    match lenient_str(&bl, "type").as_str() {
                        "text" => t.prompt = lenient_str(&bl, "text"),
                        "image" => t
                            .inline
                            .push(go_string(&b64_decode(&lenient_str(&bl, "data")))),
                        _ => {}
                    }
                }
                t.ok = true;
                return t;
            }
            _ => reply_opt(id, J::Obj(Vec::new())),
        }
    }
    Turn::default()
}

// ---------------------------------------------------------------------------
// Policy checks.

/// `checkSessionPolicy(tool, input)`: (allowed, answered).
pub fn check_session_policy(tool: &str, input: J) -> (bool, bool) {
    let id = format!("policy_{}", POLICY_SEQ.fetch_add(1, Ordering::SeqCst) + 1);
    let proto = state().proto;
    match proto {
        Proto::ClaudeSession => {
            register_pending(&id);
            write_json(&obj([
                ("type", "control_request".into()),
                ("request_id", id.clone().into()),
                (
                    "request",
                    obj([
                        ("subtype", "hook_callback".into()),
                        ("callback_id", "vesper_policy".into()),
                        (
                            "input",
                            obj([("tool_name", tool.into()), ("tool_input", input)]),
                        ),
                    ]),
                ),
            ]));
            let raw = await_pending(&id);
            let Ok(v) = parse(&raw, false) else {
                return (false, false);
            };
            let mut d = Dec::new();
            let resp = d.object(v.field("response"));
            let subtype = resp
                .map(|r| d.string(r.field("subtype")))
                .unwrap_or_default();
            let inner = resp.and_then(|r| d.object(r.field("response")));
            let hook = inner.and_then(|r| d.object(r.field("hookSpecificOutput")));
            let decision = hook
                .map(|h| d.string(h.field("permissionDecision")))
                .unwrap_or_default();
            if !d.ok || !v.is_obj() && v != J::Null || subtype != "success" {
                return (false, false);
            }
            (decision == "allow", true)
        }
        Proto::CodexServer => {
            if tool == "Read" {
                return (true, true);
            }
            register_pending(&id);
            let (method, params) = if tool == "Write" || tool == "Edit" {
                (
                    "item/fileChange/requestApproval",
                    obj([
                        ("grantRoot", input.at("file_path")),
                        ("reason", "subagent".into()),
                    ]),
                )
            } else {
                ("item/commandExecution/requestApproval", input)
            };
            write_json(&obj([
                ("jsonrpc", "2.0".into()),
                ("id", id.clone().into()),
                ("method", method.into()),
                ("params", params),
            ]));
            let raw = await_pending(&id);
            let Ok(v) = parse(&raw, false) else {
                return (false, false);
            };
            let mut d = Dec::new();
            let decision = d
                .object(v.field("result"))
                .map(|r| d.string(r.field("decision")))
                .unwrap_or_default();
            if !d.ok {
                return (false, false);
            }
            (decision == "accept", true)
        }
        Proto::AgyAcp => {
            register_pending(&id);
            let tool_call = match tool {
                "Write" => obj([
                    ("name", "write_file".into()),
                    (
                        "args",
                        obj([("Path", input.at("file_path")), ("Content", "".into())]),
                    ),
                ]),
                "Edit" => obj([
                    ("name", "edit_file".into()),
                    ("args", obj([("Path", input.at("file_path"))])),
                ]),
                "Read" => obj([
                    ("name", "read_file".into()),
                    ("args", obj([("Path", input.at("file_path"))])),
                ]),
                _ => obj([
                    ("name", "run_command".into()),
                    ("args", obj([("CommandLine", input.at("command"))])),
                ]),
            };
            let session = state().session.clone();
            write_json(&obj([
                ("jsonrpc", "2.0".into()),
                ("id", id.clone().into()),
                ("method", "session/request_permission".into()),
                (
                    "params",
                    obj([
                        ("sessionId", session.into()),
                        ("toolCall", tool_call),
                        (
                            "options",
                            J::Arr(vec![
                                obj([
                                    ("optionId", "allow".into()),
                                    ("kind", "allow_once".into()),
                                    ("name", "Allow".into()),
                                ]),
                                obj([
                                    ("optionId", "deny".into()),
                                    ("kind", "reject_once".into()),
                                    ("name", "Deny".into()),
                                ]),
                            ]),
                        ),
                    ]),
                ),
            ]));
            let raw = await_pending(&id);
            let Ok(v) = parse(&raw, false) else {
                return (false, false);
            };
            let mut d = Dec::new();
            let outcome = d
                .object(v.field("result"))
                .and_then(|r| d.object(r.field("outcome")));
            let (o, opt) = outcome
                .map(|o| (d.string(o.field("outcome")), d.string(o.field("optionId"))))
                .unwrap_or_default();
            if !d.ok {
                return (false, false);
            }
            (o == "selected" && opt == "allow", true)
        }
        Proto::Legacy => (false, false),
    }
}
