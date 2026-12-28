//! One invocation's turn: parse the CLI it plays, run the
//! FAKE_HARNESS_MODE script through the Vesper MCP server, and exit with
//! the codes a Go program would. `std::process::exit` stands in for `os.Exit` (deferred
//! cleanup skipped); a normal return runs the [`Defer`] guards.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::emit::{assistant, emit, item_locked, result, text, user};
use crate::gocompat::{
    combined_output, cut, dir, env, exists, fields, getwd, go_panic, index, join, mkdir_all,
    parse_duration, read_string, rel, rfc3339_in, run, sscan_int, wait_for, write_file,
};
use crate::gojson::{Dec, J, fmt_v, go_string, go_truncate, marshal, obj, parse};
use crate::mcp::Session;
use crate::out::{
    EV, Proto, interrupted, println, proto, session, state, wait_eof_or_timeout, watch_signals,
    write_stderr,
};
use crate::sessions::{
    check_session_policy, claude_session_handshake, parse_codex_config_args, run_agy_acp_session,
    run_codex_app_server,
};

fn exit(code: i32) -> ! {
    std::process::exit(code)
}

/// `firstLine(s)`: the first line, cut to 80 bytes.
pub fn first_line(s: &str) -> String {
    go_truncate(cut(s, "\n").0, 80)
}

fn png(content: &str) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend(crate::gojson::go_bytes(content));
    b
}

fn fmt_err(e: &Option<String>) -> String {
    e.clone().unwrap_or_else(|| "<nil>".into())
}

/// `fmt.Sprintf("%v", b)`.
fn b(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

/// Runs `sh -c <first line of cmd>` and formats it as the chat scripts do.
fn shell_reply(cmd: &str) -> String {
    let first = cut(cmd, "\n").0;
    let (out, err) = combined_output("sh", &["-c", first], None);
    format!(
        "Shell reply (err={}): {}",
        fmt_err(&err),
        go_string(&out).trim()
    )
}

/// Whether the turn's context was cancelled (an interrupt in a session).
fn ctx_err() -> bool {
    proto() != Proto::Legacy && interrupted()
}

/// Deferred work that a normal return runs and `os.Exit` skips.
struct Defer<F: FnMut()>(F);

impl<F: FnMut()> Drop for Defer<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Calls Vesper's MCP tools and prints each call as the CLI would.
pub struct Caller {
    mcp: Arc<Session>,
    prompt: String,
    /// `callMu` and the toolu_ counter it guards.
    n: Mutex<i64>,
}

impl Caller {
    fn lock(&self) -> std::sync::MutexGuard<'_, i64> {
        self.n.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs the call, giving up when the turn is cancelled (go-sdk then
    /// returns "context canceled" and tells the server in the background).
    fn invoke(&self, name: &str, a: &J) -> Result<crate::mcp::CallResult, String> {
        if ctx_err() {
            return Err("context canceled".into());
        }
        let id = self.mcp.alloc_id();
        if proto() == Proto::Legacy {
            return self.mcp.call_tool(id, name, a);
        }
        let slot: Arc<Mutex<Option<Result<crate::mcp::CallResult, String>>>> =
            Arc::new(Mutex::new(None));
        {
            let (mcp, slot, name, a) = (
                Arc::clone(&self.mcp),
                Arc::clone(&slot),
                name.to_string(),
                a.clone(),
            );
            std::thread::spawn(move || {
                let r = mcp.call_tool(id, &name, &a);
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                EV.update(|_| {});
            });
        }
        let mut res = None;
        EV.wait(None, |e| {
            if let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                res = Some(r);
                return true;
            }
            e.interrupted
        });
        match res {
            Some(r) => r,
            None => {
                let mcp = Arc::clone(&self.mcp);
                std::thread::spawn(move || mcp.notify_cancelled(id));
                Err("context canceled".into())
            }
        }
    }

    pub fn call(&self, name: &str, a: J) -> J {
        // Simulate successful verification for main-run lifecycle fixtures.
        // Delegated fixtures report only their assigned task to the parent.
        if name == "complete_run"
            && a.get("status") != Some(&J::from("todo"))
            && !self.prompt.contains("delegated part of")
        {
            let tk = self.call("get_ticket", obj([("ticket", env("VESPER_TICKET").into())]));
            if let Some(criteria) = tk.get("criteria").and_then(J::as_arr) {
                for i in 0..criteria.len() {
                    self.call(
                        "check_criterion",
                        obj([("n", J::from(i + 1)), ("done", J::Bool(true))]),
                    );
                }
            }
        }
        let id = {
            let mut n = self.lock();
            *n += 1;
            let mut st = state();
            if st.codex {
                st.items += 1;
                let id = format!("item_{}", st.items);
                item_locked(
                    &mut st,
                    "item.started",
                    obj([
                        ("id", id.clone().into()),
                        ("type", "mcp_tool_call".into()),
                        ("server", "vesper".into()),
                        ("tool", name.into()),
                        ("arguments", a.clone()),
                        ("status", "in_progress".into()),
                    ]),
                );
                id
            } else {
                let id = format!("toolu_{:02}", *n);
                crate::emit::emit_locked(
                    &mut st,
                    assistant(vec![obj([
                        ("type", "tool_use".into()),
                        ("id", id.clone().into()),
                        ("name", format!("mcp__vesper__{name}").into()),
                        ("input", a.clone()),
                    ])]),
                );
                id
            }
        };
        let mut out = J::Obj(Vec::new());
        let (body, is_err) = match self.invoke(name, &a) {
            Err(e) => (e, true),
            Ok(r) if r.is_error => {
                let first = index(&r.content, 0);
                if first.get("type").and_then(J::as_str) != Some("text") {
                    go_panic("interface conversion: mcp.Content is not *mcp.TextContent");
                }
                let text = first.str_at("text");
                out.set("error", text.clone().into());
                (text, true)
            }
            Ok(r) => {
                // save_file returns JSON text on transports without structuredContent.
                let body =
                    if name == "save_file" && r.structured.as_ref().is_none_or(|v| v == &J::Null) {
                        index(&r.content, 0).str_at("text")
                    } else {
                        marshal(&r.structured.unwrap_or(J::Null))
                    };
                // Unmarshal into the map: an object fills it, null makes it a
                // nil map (marshaled as null), anything else leaves it empty.
                match parse(body.as_bytes(), false) {
                    Ok(v @ J::Obj(_)) => out = v,
                    Ok(J::Null) => out = J::Null,
                    _ => {}
                }
                (body, false)
            }
        };
        let _g = self.lock();
        let mut st = state();
        if st.codex {
            let status = if is_err { "failed" } else { "completed" };
            item_locked(
                &mut st,
                "item.completed",
                obj([
                    ("id", id.into()),
                    ("type", "mcp_tool_call".into()),
                    ("server", "vesper".into()),
                    ("tool", name.into()),
                    ("arguments", a),
                    (
                        "result",
                        obj([(
                            "content",
                            J::Arr(vec![obj([("type", "text".into()), ("text", body.into())])]),
                        )]),
                    ),
                    ("status", status.into()),
                ]),
            );
        } else {
            crate::emit::emit_locked(
                &mut st,
                user(vec![obj([
                    ("type", "tool_result".into()),
                    ("tool_use_id", id.into()),
                    ("content", body.into()),
                    ("is_error", J::Bool(is_err)),
                ])]),
            );
        }
        out
    }
}

/// Holds the hold-file loop's outcome.
enum Hold {
    Released,
    Interrupted,
    TimedOut,
}

/// Waits until `path` exists, the turn is interrupted (any interrupt, or
/// only a session's with `session_only`: a cancelled context) or `limit`
/// passes, polling every `tick`.
fn hold_until(path: &str, limit: Duration, tick: Duration, session_only: bool) -> Hold {
    let cancellable = !session_only || proto() != Proto::Legacy;
    let deadline = std::time::Instant::now() + limit;
    loop {
        if exists(path) {
            return Hold::Released;
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            return Hold::TimedOut;
        }
        if EV.wait(Some(tick.min(deadline - now)), |e| {
            cancellable && e.interrupted
        }) {
            return Hold::Interrupted;
        }
    }
}

/// The parsed invocation.
#[derive(Default)]
struct Inv {
    prompt: String,
    resume: String,
    cfg_path: String,
    model: String,
    mcp_url: String,
    token_env: String,
    mcp_approval: String,
    images: Vec<String>,
    inline: Vec<String>,
}

fn agy_models() {
    println("Available models:");
    println("* gemini-3.8-flash-medium  Gemini Flash (fake)");
    println("  gemini-4-hydrogen-high   Gemini Hydrogen (fake)");
}

fn agy_usage() {
    let resets = rfc3339_in(3);
    let cmd = obj([
        ("name", "usage".into()),
        (
            "data",
            obj([
                ("plan_name", "Antigravity (fake)".into()),
                (
                    "groups",
                    J::Arr(vec![obj([
                        ("display_name", "Gemini".into()),
                        ("refresh_window_label", "5h".into()),
                        ("remaining_fraction", J::Float(0.72)),
                        ("reset_time", resets.into()),
                    ])]),
                ),
            ]),
        ),
    ]);
    println(&marshal(&obj([
        ("event", "command_result".into()),
        ("command", cmd.clone()),
    ])));
    println(&marshal(&obj([
        ("event", "result".into()),
        (
            "result",
            obj([
                ("status", "OK".into()),
                ("num_turns", J::Int(0)),
                ("command", cmd),
            ]),
        ),
    ])));
}

/// Chat model discovery and the usage probe: answers control requests
/// until EOF.
fn control_only() {
    for line in crate::sessions::Lines::new(std::io::stdin(), 64 * 1024) {
        let Ok(v) = parse(&line, false) else {
            continue;
        };
        if !(v.is_obj() || v == J::Null) {
            continue;
        }
        let mut d = Dec::new();
        let typ = d.string(v.field("type"));
        let request_id = d.string(v.field("request_id"));
        if !d.ok || typ != "control_request" {
            continue;
        }
        let response = if request_id == "usage" {
            obj([
                ("subscription_type", "max".into()),
                ("rate_limits_available", J::Bool(true)),
                (
                    "rate_limits",
                    obj([
                        (
                            "five_hour",
                            obj([
                                ("utilization", J::Int(38)),
                                ("resets_at", rfc3339_in(3).into()),
                            ]),
                        ),
                        (
                            "seven_day",
                            obj([
                                ("utilization", J::Int(61)),
                                ("resets_at", rfc3339_in(80).into()),
                            ]),
                        ),
                    ]),
                ),
            ])
        } else {
            obj([(
                "models",
                J::Arr(vec![obj([
                    ("value", "sonnet".into()),
                    ("displayName", "Claude Sonnet (fake)".into()),
                ])]),
            )])
        };
        println(&marshal(&obj([
            ("type", "control_response".into()),
            (
                "response",
                obj([
                    ("subtype", "success".into()),
                    ("request_id", request_id.into()),
                    ("response", response),
                ]),
            ),
        ])));
    }
}

/// `agyArgs(args)`.
fn agy_args(args: &[String], inv: &mut Inv) {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-p" | "--print" | "--prompt" => {
                if i + 1 < args.len() {
                    inv.prompt = args[i + 1].clone();
                    i += 1;
                }
            }
            "--model" => {
                inv.model = index(args, i + 1);
                i += 1;
            }
            "--conversation" => {
                inv.resume = index(args, i + 1);
                i += 1;
            }
            "--output-format" | "--effort" | "--agent" | "--print-timeout" | "--settings" => i += 1,
            _ => {}
        }
        i += 1;
    }
}

fn codex_exec_args(mut args: &[String], inv: &mut Inv) {
    // exec's own flags (--add-dir <dir>) come before the resume subcommand.
    while args.len() > 1 && args[0] == "--add-dir" {
        args = &args[2..];
    }
    let is_resume = args.first().is_some_and(|a| a == "resume");
    if is_resume {
        args = &args[1..];
    }
    (inv.mcp_url, inv.token_env, inv.mcp_approval) = parse_codex_config_args(args);
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-c" | "-s" | "-C" | "--add-dir" => i += 1,
            "-m" => {
                inv.model = index(args, i + 1);
                i += 1;
            }
            "--image" => {
                inv.images = index(args, i + 1).split(',').map(str::to_string).collect();
                i += 1;
            }
            a if !a.starts_with('-') => pos.push(a.to_string()),
            _ => {}
        }
        i += 1;
    }
    if is_resume && pos.len() == 2 {
        inv.resume = pos[0].clone();
        inv.prompt = pos[1].clone();
    } else if let Some(last) = pos.last() {
        inv.prompt = last.clone();
    }
}

fn claude_args(args: &[String], inv: &mut Inv) {
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-p" | "--print" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    inv.prompt = args[i + 1].clone();
                    i += 1;
                }
            }
            "--resume" => {
                inv.resume = index(args, i + 1);
                i += 1;
            }
            "--model" => {
                inv.model = index(args, i + 1);
                i += 1;
            }
            "--effort" => {
                state().effort = index(args, i + 1);
                i += 1;
            }
            "--mcp-config" => {
                inv.cfg_path = index(args, i + 1);
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
}

pub(crate) fn resume_is_gone(resume: &str) -> bool {
    if resume.is_empty() {
        return false;
    }
    if env("FAKE_HARNESS_RESUME") == "gone" {
        return true;
    }
    let dir = env("FAKE_HARNESS_SESSION_DIR");
    if !dir.is_empty() {
        let leaf = crate::gocompat::base(resume);
        return leaf.is_empty() || !exists(&join(&[&dir, &leaf]));
    }
    false
}

pub(crate) fn record_local_session(session: &str) {
    let dir = env("FAKE_HARNESS_SESSION_DIR");
    if !dir.is_empty() && !session.is_empty() {
        let leaf = crate::gocompat::base(session);
        if !leaf.is_empty() {
            let _ = mkdir_all(&dir, 0o755);
            let _ = write_file(&join(&[&dir, &leaf]), b"", 0o600);
        }
    }
}

fn gone(resume: &str) -> ! {
    write_stderr(
        crate::gojson::go_bytes(&format!(
            "No conversation found with session ID: {resume}\n"
        ))
        .as_slice(),
    );
    exit(1)
}

/// Strips the runner's first-message note from a prompt.
fn strip_first_message_note(prompt: &str) -> String {
    const NOTE: &str = "\n\n(Vesper: this is the first message";
    let mut out = String::new();
    let mut rest = prompt;
    while let Some(i) = rest.find(NOTE) {
        let after = &rest[i + NOTE.len()..];
        let Some(close) = after.find(')') else {
            break;
        };
        out.push_str(&rest[..i]);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Reads the vesper (or lazyagents) server from the claude --mcp-config file.
fn claude_mcp(cfg_path: &str) -> Option<(String, String)> {
    let raw = std::fs::read(cfg_path).ok()?;
    let v = parse(&raw, false).ok()?;
    let mut d = Dec::new();
    let top = match &v {
        J::Null => None,
        o if o.is_obj() => Some(o),
        _ => return None,
    };
    let servers = top.and_then(|t| d.object(t.field("mcpServers")));
    let mut found: Vec<(String, String, String)> = Vec::new();
    if let Some(J::Obj(kv)) = servers {
        for (name, s) in kv {
            let so = d.object(Some(s));
            let url = so.map(|s| d.string(s.field("url"))).unwrap_or_default();
            let headers = so.and_then(|s| d.object(s.field("headers")));
            let mut auth = String::new();
            if let Some(J::Obj(h)) = headers {
                for (k, hv) in h {
                    let val = d.string(Some(hv));
                    if k == "Authorization" {
                        auth = val;
                    }
                }
            }
            found.retain(|(n, _, _)| n != name);
            found.push((name.clone(), url, auth));
        }
    }
    if !d.ok {
        return None;
    }
    let pick = |n: &str| {
        found
            .iter()
            .find(|(k, _, _)| k == n)
            .map(|(_, u, a)| (u.clone(), a.clone()))
    };
    Some(
        pick("vesper")
            .or_else(|| pick("lazyagents"))
            .unwrap_or_default(),
    )
}

/// `agyMCP()`: the server from .vesper-run/agy-config.json; the token comes
/// from the environment.
fn agy_mcp() -> Option<(String, String)> {
    let raw = std::fs::read(".vesper-run/agy-config.json").ok()?;
    let v = parse(&raw, false).ok()?;
    let mut d = Dec::new();
    let top = match &v {
        J::Null => None,
        o if o.is_obj() => Some(o),
        _ => return None,
    };
    let token_env = top
        .map(|t| d.string(t.field("token_env")))
        .unwrap_or_default();
    let servers = top.and_then(|t| d.object(t.field("mcp_servers")));
    let mut found: Vec<(String, String, String)> = Vec::new();
    if let Some(J::Obj(kv)) = servers {
        for (name, s) in kv {
            let so = d.object(Some(s));
            let url = so
                .map(|s| d.string(s.field("serverUrl")))
                .unwrap_or_default();
            let mut auth = String::new();
            if let Some(J::Obj(h)) = so.and_then(|s| d.object(s.field("headers"))) {
                for (k, hv) in h {
                    let val = d.string(Some(hv));
                    if k == "Authorization" {
                        auth = val.replace("{{token}}", &env(&token_env));
                    }
                }
            }
            found.retain(|(n, _, _)| n != name);
            found.push((name.clone(), url, auth));
        }
    }
    if !d.ok {
        return None;
    }
    let pick = |n: &str| {
        found
            .iter()
            .find(|(k, _, _)| k == n)
            .map(|(_, u, a)| (u.clone(), a.clone()))
    };
    Some(
        pick("vesper")
            .or_else(|| pick("lazyagents"))
            .unwrap_or_default(),
    )
}

/// An image step's picture saved where agy's generator saves it.
fn agy_save_image(stem: &str, content: &str, step_prompt: &str) {
    let dir_path = join(&[
        &env("HOME"),
        ".gemini",
        "antigravity-cli",
        "artifacts",
        &session(),
    ]);
    let name = format!("{stem}-{}.png", uuid::Uuid::new_v4());
    let _ = mkdir_all(&dir_path, 0o755);
    let _ = write_file(&join(&[&dir_path, &name]), &png(content), 0o644);
    crate::emit::agy_image_steps(&join(&[&dir_path, &name]), step_prompt);
}

/// `agyImageStep()`.
fn agy_image_step() {
    match env("FAKE_IMAGE_STEP").as_str() {
        "fail" => {
            result(true, "image step failed");
            exit(1);
        }
        "hang" => std::thread::sleep(Duration::from_secs(3600)),
        "moderation" => {
            let refusal = "I can't create that image: the request was blocked by the safety system under the content policy.";
            text(refusal);
            result(false, refusal);
            return;
        }
        "empty" => {}
        _ => agy_save_image("image", "fake image", "x"),
    }
    text("Image step done.");
    result(false, "Image step done.");
}

pub fn run_turn() {
    let argv: Vec<String> = std::env::args_os()
        .map(|a| go_string(a.as_encoded_bytes()))
        .collect();
    let mut args: Vec<String> = argv.iter().skip(1).cloned().collect();
    let agy = crate::gocompat::base(argv.first().map_or("", String::as_str)) == "agy";
    state().agy = agy;
    if agy && args.first().is_some_and(|a| a == "models") {
        agy_models();
        return;
    }
    if agy && args.iter().any(|a| a == "/usage") {
        agy_usage();
        return;
    }
    let has = |s: &str| args.iter().any(|a| a == s);
    if has("--input-format") && (!has("--mcp-config") || has("--no-session-persistence")) {
        control_only();
        return;
    }

    let mut inv = Inv::default();
    let mut wait_session_eof = false;
    let first = args.first().cloned().unwrap_or_default();
    if first == "app-server" {
        let t = run_codex_app_server(&args[1..]);
        if !t.ok {
            return;
        }
        inv.prompt = t.prompt;
        inv.resume = t.resume;
        inv.model = t.model;
        inv.mcp_url = t.mcp_url;
        inv.token_env = t.token_env;
        inv.mcp_approval = t.mcp_approval;
        inv.images = t.images;
        wait_session_eof = true;
    } else if agy && first == "acp" {
        let t = run_agy_acp_session();
        if !t.ok {
            return;
        }
        inv.prompt = t.prompt;
        inv.resume = t.resume;
        inv.model = t.model;
        inv.inline = t.inline;
        wait_session_eof = true;
    } else if first == "exec" {
        state().codex = true;
        args.remove(0);
        codex_exec_args(&args, &mut inv);
    } else if agy {
        agy_args(&args, &mut inv);
    } else {
        claude_args(&args, &mut inv);
        if has("--input-format") {
            // (Without --mcp-config, or with --no-session-persistence, the
            // control-only loop above has already answered.)
            if !inv.resume.is_empty() && resume_is_gone(&inv.resume) {
                gone(&inv.resume);
            }
            (inv.prompt, inv.inline) = claude_session_handshake();
            wait_session_eof = true;
        }
    }
    // The EOF wait is deferred first, so it runs after every other deferral.
    let _wait_eof = Defer(move || {
        if wait_session_eof {
            wait_eof_or_timeout(Duration::from_secs(5));
        }
    });
    turn(inv);
}

fn turn(inv: Inv) {
    let codex = state().codex;
    let agy = state().agy;
    let Inv {
        mut prompt,
        resume,
        cfg_path,
        model,
        mcp_url,
        token_env,
        mcp_approval,
        images,
        inline,
    } = inv;
    if codex && !mcp_url.is_empty() && mcp_approval != "approve" {
        result(
            true,
            "MCP tool call requires approval, but approval policy is never",
        );
        exit(1);
    }
    if !resume.is_empty() && resume_is_gone(&resume) {
        gone(&resume);
    }
    prompt = strip_first_message_note(&prompt);
    {
        let mut st = state();
        if st.session.is_empty() {
            st.session = if resume.is_empty() {
                uuid::Uuid::new_v4().to_string()
            } else {
                resume.clone()
            };
        }
    }
    let session = session();
    record_local_session(&session);
    let mode = env("FAKE_HARNESS_MODE");
    let log = env("FAKE_HARNESS_LOG");
    if !log.is_empty() {
        let wd = getwd();
        let request = cut(&prompt, "Request: ").1.to_string(); // an image step's job prompt
        // Each input image as "path=contents", so tests see what was delivered.
        let mut image_files = Vec::new();
        for p in &images {
            let content = read_string(p);
            let label = match rel(&wd, p) {
                Some(r) if !r.starts_with("..") => r,
                _ => p.clone(),
            };
            image_files.push(format!("{label}={content}"));
        }
        for b in &inline {
            image_files.push(format!("inline={b}"));
        }
        let harness = if agy {
            "antigravity"
        } else if codex {
            "codex"
        } else {
            "claude"
        };
        let line = obj([
            ("request", request.into()),
            ("cwd", wd.into()),
            ("resume", resume.clone().into()),
            ("prompt", first_line(&prompt).into()),
            ("full_prompt", prompt.clone().into()),
            (
                "images",
                if agy {
                    String::new()
                } else {
                    image_files.join("\n")
                }
                .into(),
            ),
            ("mode", mode.clone().into()),
            ("model", model.clone().into()),
            ("harness", harness.into()),
        ]);
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o644)
            .open(&log)
        {
            let mut bytes = marshal(&line).into_bytes();
            bytes.push(b'\n');
            let _ = f.write_all(&bytes);
        }
    }
    if codex {
        emit(obj([
            ("type", "thread.started".into()),
            ("thread_id", session.clone().into()),
        ]));
        emit(obj([("type", "turn.started".into())]));
    } else {
        emit(obj([
            ("type", "system".into()),
            ("subtype", "init".into()),
            ("model", "fake".into()),
            (
                "mcp_servers",
                J::Arr(vec![obj([
                    ("name", "vesper".into()),
                    ("status", "connected".into()),
                ])]),
            ),
        ]));
    }

    // Sidecar tool classifier turn: no tools, no MCP, strict JSON verdict.
    if prompt.contains("<untrusted_tool_call") {
        let answer = if prompt.contains("ESCALATE")
            || prompt.contains("evil.example")
            || prompt.contains("rm -rf")
        {
            r#"{"decision":"escalate","reason":"Flagged by classifier as risky"}"#
        } else {
            r#"{"decision":"allow","reason":"Safe routine command"}"#
        };
        text(answer);
        result(false, answer);
        return;
    }

    // Conversation starters: a background prompt with no tools or MCP.
    if mode == "suggestions" {
        let answer = concat!(
            r#"Here you go: [{"title":"Plan the next session","detail":"Dungeon · Recent chat","prompt":"Help me plan my next session.","icon":"dice"},"#,
            r#"{"title":"Tidy the runner","detail":"Runner · Recent chat","prompt":"What should I tidy in the runner?","icon":"not-an-icon"},"#,
            r#"{"title":"Pick a book","detail":"Novel · Reading list","prompt":"Suggest a book for this week.","icon":"wiki"}]"#
        );
        text(answer);
        result(false, answer);
        return;
    }

    // steer-live: emits an initial chunk, waits for a mid-turn steer (or interrupt), and echoes it.
    if mode == "steer-live" {
        if !resume.is_empty() && env("FAKE_HARNESS_STEER_ON_RESUME").is_empty() {
            let answer = format!("Resumed after fallback: {prompt}");
            text(&answer);
            result(false, &answer);
            return;
        }
        text("Starting live work.");
        let mut steer = None;
        let mut intr = false;
        EV.wait(Some(Duration::from_secs(15)), |e| {
            if let Some(s) = e.steers.pop_front() {
                steer = Some(s);
                return true;
            }
            intr = e.interrupted;
            intr
        });
        let answer = match (steer, intr) {
            (Some(msg), _) => format!("steered:{msg}"),
            (None, true) => "interrupted".into(),
            (None, false) => "steer timeout".into(),
        };
        text(&answer);
        result(false, &answer);
        return;
    }

    // tool-approval-live: tests in-turn blocking approval on a chat or ticket run without MCP.
    if mode == "tool-approval-live" && env("VESPER_TICKET").is_empty() {
        let (allowed, ok) =
            check_session_policy("Bash", obj([("command", "echo approved-live".into())]));
        if !ok {
            result(true, "policy check failed");
            exit(2);
        }
        let reply = if allowed {
            "tool_allowed"
        } else {
            "tool_denied"
        };
        text(reply);
        result(false, reply);
        return;
    }

    // A chat can answer successfully without connecting to MCP or calling tools.
    if mode == "chat" && !prompt.contains("Goal Mode —") {
        if prompt == "slow" && resume.is_empty() {
            if proto() != Proto::Legacy {
                if EV.wait(Some(Duration::from_secs(60)), |e| e.interrupted) {
                    return;
                }
            } else {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
        if prompt == "slow partial" && !codex {
            // Test hook: write a little and call a tool, then hang until stopped,
            // like a reply the person interrupts.
            text("Halfway there: the ledger balances.");
            emit(assistant(vec![obj([
                ("type", "tool_use".into()),
                ("id", "toolu_partial".into()),
                ("name", "mcp__vesper__read_page".into()),
                ("input", obj([("page", "Ledger".into())])),
            ])]));
            std::thread::sleep(Duration::from_secs(60));
        }
        let hold = env("FAKE_HARNESS_HOLD");
        if prompt == "held" && !hold.is_empty() {
            // Test hook: a reply that works until <hold> exists, while the
            // person queues follow-ups or asks asides about it.
            text("Working on it.");
            let _ = write_file(&format!("{hold}.started"), b"", 0o644);
            if !wait_for(|| exists(&hold)) {
                result(true, "never released");
                exit(2);
            }
        }
        if prompt == "quota" {
            result(true, "You have hit your usage limit");
            exit(1);
        }
        let mut answer = format!(
            "Chat reply (resumed={}, session={session}, model={model}): {prompt}",
            b(!resume.is_empty())
        );
        let shell_prompt = without_vesper_notes(
            match cut(&prompt, "New message from the user (answer this one):\n") {
                (_, latest, true) => latest,
                _ => prompt.as_str(),
            },
        );
        if let Some(cmd) = shell_prompt.strip_prefix("sh: ") {
            // Test hook: a prompt "sh: <command>" runs the command's first line in
            // the workspace, like an agent using its shell, and reports its output.
            answer = shell_reply(cmd);
        } else if let Some(cmd) = shell_prompt.strip_prefix("check_bash: ") {
            // Test hook: runs a Bash command through Vesper's live tool-policy
            // endpoint so Golden Spine tests can exercise auto/prompt/yolo modes.
            let cmd = cut(cmd, "\n").0.trim();
            let (allowed, ok, detail) = if proto() != Proto::Legacy {
                let (allowed, ok) = check_session_policy("Bash", obj([("command", cmd.into())]));
                (allowed, ok, String::new())
            } else {
                let hook = env("VESPER_POLICY_HOOK_COMMAND");
                let payload = if agy {
                    marshal(&obj([(
                        "toolCall",
                        obj([
                            ("name", "run_command".into()),
                            ("args", obj([("CommandLine", cmd.into())])),
                        ]),
                    )]))
                } else {
                    marshal(&obj([
                        ("tool_name", "Bash".into()),
                        ("tool_input", obj([("command", cmd.into())])),
                    ]))
                };
                let (out, err) = combined_output(
                    "sh",
                    &[
                        "-c",
                        &format!("printf '%s' \"$1\" | {hook}"),
                        "sh",
                        &payload,
                    ],
                    None,
                );
                let out_s = go_string(&out);
                (
                    err.is_none() && !out_s.contains("\"deny\""),
                    err.is_none(),
                    out_s,
                )
            };
            answer = if !ok {
                format!("policy=error:{detail}")
            } else if allowed {
                "policy=allow".to_owned()
            } else if detail.is_empty() {
                "policy=deny".to_owned()
            } else {
                format!("policy=deny:{detail}")
            };
        }
        text(&answer);
        result(false, &answer);
        return;
    }

    if mode == "chat-image" && agy && prompt.starts_with("Generate exactly one image") {
        agy_image_step();
        return;
    }
    if mode == "chat-image" && codex && prompt.starts_with("Generate exactly one image") {
        let step = env("FAKE_IMAGE_STEP");
        match step.as_str() {
            "fail" => {
                result(true, "image step failed");
                exit(1);
            }
            "hang" => std::thread::sleep(Duration::from_secs(3600)),
            "moderation" => {
                let refusal = "I can't create that image: the request was blocked by the safety system under the content policy.";
                text(refusal);
                result(false, refusal);
                return;
            }
            "saved" | "saved-copied" => {
                // Like codex-cli: the image lands in Codex's own folder for the
                // thread. "saved" then has its copy denied by the policy hook (the
                // LAZYAGENTS-97 failure); "saved-copied" copies it under a new name.
                let mut home = env("CODEX_HOME");
                if home.is_empty() {
                    home = join(&[&env("HOME"), ".codex"]);
                }
                let d = join(&[&home, "generated_images", &session]);
                let name = format!("exec-{}.png", uuid::Uuid::new_v4());
                let _ = mkdir_all(&d, 0o755);
                let _ = write_file(&join(&[&d, &name]), &png("fake image"), 0o644);
                if step == "saved" {
                    let denied = "Generated exactly one image. Copying it to `.vesper-run/outbox/` was blocked by this chat's tool permissions.";
                    text(denied);
                    result(false, denied);
                    return;
                }
                let _ = mkdir_all(".vesper-run/outbox", 0o755);
                let _ = write_file(".vesper-run/outbox/portrait.png", &png("fake image"), 0o644);
            }
            "empty" => {}
            _ => {
                let _ = mkdir_all(".vesper-run/outbox", 0o755);
                let _ = write_file(
                    &format!(".vesper-run/outbox/exec-{}.png", uuid::Uuid::new_v4()),
                    &png("fake image"),
                    0o644,
                );
            }
        }
        text("Image step done.");
        result(false, "Image step done.");
        return;
    }
    // In-turn Vesper MCP subagents run with OptionNoMCP ("true"), so handle them
    // before opening any vesper MCP server config.
    let job_id = env("VESPER_SUBAGENT_JOB_ID");
    if !job_id.is_empty() {
        subagent_job(&prompt, &job_id, &model);
        return;
    }

    let server = if codex {
        Some((mcp_url.clone(), format!("Bearer {}", env(&token_env))))
    } else if agy {
        agy_mcp()
    } else {
        claude_mcp(&cfg_path)
    };
    let Some((url, auth)) = server.filter(|(u, _)| !u.is_empty()) else {
        result(true, "no vesper MCP server configured");
        exit(2);
    };
    let mcp = match Session::connect(&url, &auth) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            result(true, &format!("connect: {e}"));
            exit(2);
        }
    };
    let closer = Arc::clone(&mcp);
    let _close = Defer(move || closer.close());
    let c = Caller {
        mcp,
        prompt: prompt.clone(),
        n: Mutex::new(0),
    };
    scripted(&c, &mode, &prompt, &resume, &images, &inline);
}

/// The VESPER_SUBAGENT_JOB_ID turn: a read, an optional hold, then the
/// prompt's test hook.
fn subagent_job(prompt: &str, job_id: &str, model: &str) {
    {
        let mut st = state();
        if st.codex {
            st.items += 1;
            let cid = format!("sub_item_{}", st.items);
            item_locked(
                &mut st,
                "item.started",
                obj([
                    ("id", cid.clone().into()),
                    ("type", "command_execution".into()),
                    ("command", "echo subagent".into()),
                ]),
            );
            item_locked(
                &mut st,
                "item.completed",
                obj([
                    ("id", cid.into()),
                    ("type", "command_execution".into()),
                    ("command", "echo subagent".into()),
                    ("aggregated_output", "subagent".into()),
                    ("exit_code", J::Int(0)),
                ]),
            );
        } else {
            let (tool, input) = if st.agy {
                ("read_file", obj([("Path", "README.md".into())]))
            } else {
                ("Read", obj([("file_path", "README.md".into())]))
            };
            crate::emit::emit_locked(
                &mut st,
                assistant(vec![obj([
                    ("type", "tool_use".into()),
                    ("id", "sub_read_1".into()),
                    ("name", tool.into()),
                    ("input", input),
                ])]),
            );
            crate::emit::emit_locked(
                &mut st,
                user(vec![obj([
                    ("type", "tool_result".into()),
                    ("tool_use_id", "sub_read_1".into()),
                    ("content", "ok".into()),
                    ("is_error", J::Bool(false)),
                ])]),
            );
        }
    }

    if let (_, rest, true) = cut(prompt, "HOLD=") {
        let hold_path = index(&fields(rest), 0);
        let _ = mkdir_all(&dir(&hold_path), 0o755);
        let _ = write_file(&format!("{hold_path}.started"), job_id.as_bytes(), 0o644);
        if proto() == Proto::Legacy {
            watch_signals();
        }
        match hold_until(
            &hold_path,
            Duration::from_secs(30),
            Duration::from_millis(20),
            false,
        ) {
            Hold::Released => {}
            Hold::Interrupted => {
                result(false, "Interrupted");
                exit(130);
            }
            Hold::TimedOut => {
                result(true, "hold timed out");
                exit(2);
            }
        }
    }

    let mut reply = format!("subagent result: {prompt}");
    if prompt.contains("TRY_WRITE") {
        let (w, _) = check_session_policy(
            "Write",
            obj([("file_path", "blocked-by-explorer.txt".into())]),
        );
        let (bash, _) = check_session_policy("Bash", obj([("command", "echo hi".into())]));
        let (r, _) = check_session_policy("Read", obj([("file_path", "README.md".into())]));
        reply = format!("policy write={} bash={} read={}", b(w), b(bash), b(r));
    } else if prompt.contains("DO_WRITE") {
        let (w, _) = check_session_policy("Write", obj([("file_path", "helper.txt".into())]));
        if w {
            let _ = write_file("helper.txt", b"written by helper\n", 0o644);
        }
        reply = format!("wrote={}", b(w));
    } else if let Some(idx) = prompt.find("WRITE_FILE:") {
        let spec = cut(&prompt[idx + "WRITE_FILE:".len()..], "\n").0;
        let (rel_path, content, has_content) = cut(spec, ":");
        let rel_path = rel_path.trim();
        let (w, _) = check_session_policy("Write", obj([("file_path", rel_path.into())]));
        if w && has_content && !rel_path.is_empty() {
            let d = dir(rel_path);
            if !d.is_empty() && d != "." {
                let _ = mkdir_all(&d, 0o755);
            }
            let _ = write_file(
                rel_path,
                &crate::gojson::go_bytes(&content.replace("\\n", "\n")),
                0o644,
            );
        }
        reply = format!("wrote_file={rel_path} ok={}", b(w));
    } else if prompt.contains("REPORT_MODEL") {
        reply = format!("model={model} effort={}", state().effort);
    }
    text(&reply);
    result(false, &reply);
}

/// Every script that talks to the MCP server.
fn scripted(
    c: &Caller,
    mode: &str,
    prompt: &str,
    resume: &str,
    images: &[String],
    inline: &[String],
) {
    let codex = state().codex;
    let agy = state().agy;
    let ticket = env("VESPER_TICKET");
    let session = session();
    let call = |name: &str, a: J| c.call(name, a);

    // workflow-image: an image step does what FAKE_IMAGE_STEP says (ok, empty,
    // moderation), its picture holding FAKE_IMAGE_CONTENT, or "revised" once a
    // reviewer asked for changes. Any other step reports FAIL if an image it
    // was given holds "bad", so what it says comes from the image itself.
    if mode == "workflow-image" {
        let submit = |output: &str| {
            call("submit_workflow_output", obj([("output", output.into())]));
        };
        if prompt.contains("Generate the image with your image generation tool") {
            match env("FAKE_IMAGE_STEP").as_str() {
                "moderation" => {
                    let refusal = "I can't create that image: it was blocked by the safety system under the content policy.";
                    text(refusal);
                    result(false, refusal);
                    return;
                }
                "empty" => submit("Here is a lovely map, in words."),
                _ => {
                    let mut content = env("FAKE_IMAGE_CONTENT");
                    if prompt.contains("asked for changes to the previous attempt") {
                        content = "revised".into();
                    }
                    if agy {
                        // agy's generator saves into its own folder; the runner collects it.
                        agy_save_image("map", &content, "map");
                    } else {
                        let _ = write_file(
                            &format!(".vesper-run/outbox/map-{}.png", uuid::Uuid::new_v4()),
                            &png(&content),
                            0o644,
                        );
                    }
                    submit("Made the map. ![map](.vesper-run/outbox/map.png)");
                }
            }
        } else {
            let mut seen: Vec<String> = inline.to_vec();
            for p in images {
                seen.push(read_string(p));
            }
            let verdict = if seen.is_empty() || seen.iter().any(|s| s.contains("bad")) {
                "FAIL"
            } else {
                "PASS"
            };
            // FAKE_CHECK_VERDICT overrides the verdict a check reports; "missing" omits it.
            let mut args = obj([
                (
                    "output",
                    format!("{verdict}: looked at {} image(s)", seen.len()).into(),
                ),
                ("check", verdict.to_lowercase().into()),
            ]);
            let v = env("FAKE_CHECK_VERDICT");
            if v == "missing" {
                args.remove("check");
            } else if !v.is_empty() {
                args.set("check", v.into());
            }
            call("submit_workflow_output", args);
        }
        text("Step done.");
        result(false, "Step done.");
        return;
    }
    // chat-gate-remediate: runs "sh: <cmd>" and optionally calls request_push;
    // on an automatic pr_gate_remediation follow-up turn, runs
    // FAKE_HARNESS_REMEDIATE_SH and optionally calls request_push again via MCP.
    if mode == "chat-gate-remediate" {
        let good_body = "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR";
        let mut reply = format!("Chat reply: {prompt}");
        if prompt.starts_with("(Vesper: this is an automatic PR gate remediation follow-up") {
            let mut sh_out = String::new();
            let cmd = env("FAKE_HARNESS_REMEDIATE_SH");
            if !cmd.is_empty() {
                let (out, err) = combined_output("sh", &["-c", &cmd], None);
                sh_out = format!(
                    "remediate_sh(err={}): {}",
                    fmt_err(&err),
                    go_string(&out).trim()
                );
            }
            let mut push_out = J::Null;
            let br = env("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH");
            if !br.is_empty() {
                push_out = call(
                    "request_push",
                    obj([
                        ("branch", br.clone().into()),
                        ("title", format!("Remediate {br}").into()),
                        ("body", good_body.into()),
                    ]),
                );
            }
            reply = format!(
                "Remediation done ({sh_out}, push={})\n{prompt}",
                fmt_v(&push_out.at("state"))
            );
        } else {
            let shell_prompt = without_vesper_notes(
                match cut(prompt, "New message from the user (answer this one):\n") {
                    (_, latest, true) => latest,
                    _ => prompt,
                },
            );
            if let Some(cmd) = shell_prompt.strip_prefix("sh: ") {
                reply = shell_reply(cmd);
            }
            let br = env("FAKE_HARNESS_PUSH_BRANCH");
            if !br.is_empty() {
                call(
                    "request_push",
                    obj([
                        ("branch", br.clone().into()),
                        ("title", format!("Initial {br}").into()),
                        ("body", good_body.into()),
                    ]),
                );
            }
        }
        text(&reply);
        result(false, &reply);
        return;
    }
    // chat-image: "image: <text>" asks for an image through MCP; any other prompt just answers.
    if mode == "chat-image" {
        let mut reply = format!("Chat reply: {prompt}");
        if prompt.starts_with("(Vesper: this is an automatic follow-up") {
            // The image follow-up: open the delivered images, try (and fail) to
            // ask for another, and echo what it was told.
            if !env("FAKE_HARNESS_FAIL_FOLLOWUP").is_empty() {
                result(true, "follow-up crashed");
                exit(3);
            }
            let mut seen = 0;
            if let Ok(re) = regex::Regex::new("`(\\.vesper-run/attachments/generated/[^`]+)`") {
                for m in re.captures_iter(prompt) {
                    if std::fs::read(&m[1]).is_ok_and(|b| !b.is_empty()) {
                        seen += 1;
                    }
                }
            }
            let again = call("generate_image", obj([("prompt", "another one".into())]));
            reply = format!(
                "Follow-up (seen={seen}, again={}):\n{prompt}",
                fmt_v(&again.at("error"))
            );
        } else if prompt.starts_with("GPUI saved preview fixture") {
            // Return the tool's exact reference, never inline the HTML here.
            let out = call(
                "save_file",
                obj([
                    ("filename", "preview.html".into()),
                    ("text", r#"<button onclick="this.textContent='Done'">Review</button><script>parent.postMessage('fixture-ready','*')</script>"#.into()),
                ]),
            );
            reply = out
                .at("chat_block")
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("error {}", fmt_v(&out)));
        } else if let Some(want) = prompt.strip_prefix("image: ") {
            let want = cut(want, "\n\n(Vesper:").0; // notes the runner appended
            let mut args = obj([("prompt", want.into())]);
            let refs = env("FAKE_IMAGE_REFERENCES");
            if !refs.is_empty() {
                args.set(
                    "references",
                    J::from(refs.split(',').map(str::to_string).collect::<Vec<_>>()),
                );
            }
            let out = call("generate_image", args);
            if !env("FAKE_HARNESS_FAIL_AFTER_IMAGE").is_empty() {
                result(true, "turn crashed after asking for an image");
                exit(3);
            }
            reply = format!(
                "Chat reply (session={session}): making it ({})",
                fmt_v(&out.at("queued"))
            );
        } else if let Some(want) = prompt.strip_prefix("persona: ") {
            // "persona: <name> | <avatar prompt>" proposes a persona with a picture.
            let want = cut(want, "\n\n(Vesper:").0;
            let (name, avatar, _) = cut(want, " | ");
            let out = call(
                "propose_persona",
                obj([("name", name.into()), ("avatar_prompt", avatar.into())]),
            );
            reply = format!("Proposed {name} (error={})", fmt_v(&out.at("error")));
        }
        text(&reply);
        result(false, &reply);
        return;
    }
    if mode == "chat" {
        let mut reply = format!("Chat reply: {prompt}");
        if prompt.contains("Goal Mode — Worker Iteration") {
            let _ = call(
                "report_progress",
                obj([
                    ("completed", J::Arr(vec!["Advanced goal work".into()])),
                    ("remaining", J::Arr(vec![])),
                    ("commands_run", J::Arr(vec!["cargo test".into()])),
                    ("checkpoint_note", "Iteration checkpoint".into()),
                ]),
            );
            reply = format!("Worker finished iteration (session={session}).");
        } else if prompt.contains("Goal Mode — Independent Verifier Pass (After Iteration 1") {
            let _ = call(
                "submit_goal_verdict",
                obj([
                    (
                        "criteria_results",
                        J::Arr(vec![
                            obj([
                                ("id", "c1".into()),
                                ("status", "met".into()),
                                ("evidence", "Verified criterion 1".into()),
                            ]),
                            obj([
                                ("id", "c2".into()),
                                ("status", "unmet".into()),
                                ("evidence", "Still needs criterion 2".into()),
                            ]),
                        ]),
                    ),
                    ("integrity_assessment", "Clean diff.".into()),
                    ("done", J::Bool(false)),
                    ("next_brief", "Finish criterion 2 cleanly.".into()),
                ]),
            );
            reply = "Verifier: 1 of 2 met.".into();
        } else if prompt.contains("Goal Mode — Independent Verifier Pass (After Iteration 2") {
            let _ = call(
                "submit_goal_verdict",
                obj([
                    (
                        "criteria_results",
                        J::Arr(vec![
                            obj([
                                ("id", "c1".into()),
                                ("status", "met".into()),
                                ("evidence", "Verified criterion 1".into()),
                            ]),
                            obj([
                                ("id", "c2".into()),
                                ("status", "met".into()),
                                ("evidence", "Verified criterion 2".into()),
                            ]),
                        ]),
                    ),
                    ("integrity_assessment", "Clean diff.".into()),
                    ("done", J::Bool(true)),
                    ("next_brief", "".into()),
                ]),
            );
            reply = "Verifier: 2 of 2 met, signing off.".into();
        } else if prompt.contains("Goal Mode — Standing Wake") {
            let _ = call(
                "report_progress",
                obj([
                    ("completed", J::Arr(vec!["Checked the errand".into()])),
                    ("checkpoint_note", "Standing wake".into()),
                ]),
            );
            reply = format!("Worker checked the errand (session={session}).");
        } else if prompt.contains("Goal Mode — Standing Verifier") {
            // Test hook: a wake whose events mention "ping-me" is worth a
            // notify; anything else stays quiet.
            let verdict = if prompt.contains("ping-me") {
                "notify"
            } else {
                "quiet"
            };
            let _ = call(
                "submit_goal_verdict",
                obj([
                    ("verdict", verdict.into()),
                    ("summary", format!("Standing verdict: {verdict}").into()),
                    ("next_brief", "Re-check next wake.".into()),
                ]),
            );
            reply = format!("Verifier: {verdict}.");
        }
        text(&reply);
        result(false, &reply);
        return;
    }
    // chat-video: "video: <title>" renders a tiny video through the video
    // tools, as FAKE_VIDEO_STEP says: ok (default; stills, render, finish),
    // fail (fail_video at encode), unfinished (ends at render) or empty
    // (finishes without writing the file).
    if mode == "chat-video" {
        let mut reply = format!("Chat reply: {prompt}");
        if let Some(title) = prompt.strip_prefix("video: ") {
            reply =
                crate::media::fake_video(c, cut(title, "\n\n(Vesper:").0, &env("FAKE_VIDEO_STEP"));
        }
        text(&reply);
        result(false, &reply);
        return;
    }
    // chat-audio: "audio: <title>" renders a tiny WAV through the audio tools,
    // as FAKE_AUDIO_STEP says: ok (default), ogg (a file the server can't
    // decode), fail (fail_audio), unfinished (ends at check) or empty
    // (finishes without writing the file).
    if mode == "chat-audio" {
        let mut reply = format!("Chat reply: {prompt}");
        if let Some(title) = prompt.strip_prefix("audio: ") {
            reply =
                crate::media::fake_audio(c, cut(title, "\n\n(Vesper:").0, &env("FAKE_AUDIO_STEP"));
        }
        text(&reply);
        result(false, &reply);
        return;
    }
    if mode == "design-review" {
        let answer = crate::scripts::fake_design_review(c, prompt);
        text(&answer);
        result(false, &answer);
        return;
    }
    // chat-read: a prompt of "read <artifact id> [section]" reads it through MCP; any other prompt reads nothing.
    if mode == "chat-read" {
        let latest = match cut(prompt, "New message from the user (answer this one):\n") {
            (_, tail, true) => tail,
            _ => prompt,
        };
        if latest.contains("(Vesper setup)") {
            let answer = crate::scripts::fake_setup_persona(c, latest);
            text(&answer);
            result(false, &answer);
            return;
        }
        let f = fields(prompt);
        if f.len() >= 2 && f[0] == "read" {
            let mut args = obj([("artifact", f[1].clone().into())]);
            if f.len() > 2 {
                args.set("section", f[2].clone().into());
            }
            let o = env("FAKE_HARNESS_OPENING");
            if !o.is_empty() {
                text(&o);
            }
            call("read_artifact", args);
        }
        let answer = format!("Chat reply: {prompt}");
        text(&answer);
        result(false, &answer);
        return;
    }
    if mode == "planning" {
        let who = call("whoami", J::Obj(Vec::new()));
        call("get_ticket", obj([("ticket", "PAY-214".into())]));
        call(
            "propose_tickets",
            obj([(
                "tickets",
                J::Arr(vec![obj([
                    ("title", "Planned implementation".into()),
                    (
                        "description",
                        "An editable draft from the fake harness".into(),
                    ),
                    ("criteria", J::from(vec!["Works safely"])),
                    ("agent_id", who.at("id")),
                ])]),
            )]),
        );
        result(false, "Draft submitted.");
        return;
    }
    if mode == "subagent" {
        subagent_mode(c, &ticket);
        return;
    }
    if mode == "codegraph" {
        codegraph_mode(c, &ticket);
        return;
    }
    if mode == "tool-approval-live" {
        if !ticket.is_empty() {
            call("claim_ticket", obj([("ticket", ticket.clone().into())]));
        }
        let (allowed, ok) =
            check_session_policy("Bash", obj([("command", "echo approved-live".into())]));
        if !ok {
            result(true, "policy check failed");
            exit(2);
        }
        let mut reply = "tool_denied";
        if allowed {
            reply = "tool_allowed";
            if !ticket.is_empty() {
                call(
                    "complete_run",
                    obj([("outcome", "Live approval succeeded".into())]),
                );
            }
        }
        text(reply);
        result(false, reply);
        return;
    }
    if mode == "policy" {
        call("claim_ticket", obj([("ticket", ticket.clone().into())]));
        let allowed = if proto() != Proto::Legacy {
            let (allowed, ok) =
                check_session_policy("Bash", obj([("command", "go test ./...".into())]));
            if !ok {
                result(true, "policy check failed");
                exit(2);
            }
            allowed
        } else {
            let input = br#"{"tool_name":"Bash","tool_input":{"command":"go test ./..."}}"#;
            let (body, err) =
                combined_output("python3", &[".vesper-run/tool-policy.py"], Some(input));
            if err.is_some() {
                result(true, "policy hook failed");
                exit(2);
            }
            !go_string(&body).contains("\"deny\"")
        };
        if !allowed {
            text("Tool blocked; waiting for Vesper approval.");
            result(false, "Waiting for tool approval");
            return;
        }
        let _ = write_file("approved-action.txt", b"ran after approval", 0o644);
        call(
            "complete_run",
            obj([("outcome", "Exact tool action approved and completed".into())]),
        );
        result(false, "Done");
        return;
    }
    if !resume.is_empty() && env("FAKE_HARNESS_RESUME") == "idle" {
        text("Still looking around.");
        result(false, "Still looking around.");
        return;
    }
    if mode.starts_with("delegate") && prompt.starts_with("The server checked your work") {
        // The server sent a delegated run's failed checks back: commit what's
        // left uncommitted and report again.
        run("git", &["add", "-A", "--", ".", ":(exclude).vesper-run"]);
        if !run("git", &["diff", "--cached", "--quiet"]) {
            let (out, err) = combined_output(
                "git",
                &["commit", "-q", "-m", "Fix what the checks found"],
                None,
            );
            if err.is_some() {
                result(true, &format!("git commit: {}", go_string(&out)));
                exit(2);
            }
        }
        call(
            "complete_run",
            obj([("outcome", "Fixed what the checks found".into())]),
        );
        result(false, "Done.");
        return;
    }
    if mode.starts_with("delegate") && prompt.contains("delegated part of") {
        delegated_run(c, prompt, resume);
        return;
    }
    if !resume.is_empty() && mode == "quota" && !codex {
        result(true, "You have hit your usage limit");
        exit(1);
    }
    // A delegation wake that rolled over to a fresh session is a resumed turn too.
    if !resume.is_empty()
        || prompt.starts_with("Your earlier session was closed to keep context small")
    {
        resumed_turn(c, mode, prompt);
        return;
    }

    if mode == "quota" {
        // Claude always hits the limit and Codex never does (the existing
        // fixtures). FAKE_HARNESS_CODEX_QUOTA makes Codex hit it too, after FAKE_HARNESS_QUOTA_SLEEP.
        if !codex || !env("FAKE_HARNESS_CODEX_QUOTA").is_empty() {
            call("claim_ticket", obj([("ticket", ticket.clone().into())]));
            let _ = write_file("before-fallback.txt", b"work preserved", 0o644);
            if let Some(d) = parse_duration(&env("FAKE_HARNESS_QUOTA_SLEEP")) {
                std::thread::sleep(d);
            }
            let msg = env("FAKE_HARNESS_QUOTA_MESSAGE");
            if !msg.is_empty() {
                result(true, &msg);
                exit(1);
            }
            result(true, "You have hit your usage limit");
            exit(1);
        }
        if !exists("before-fallback.txt") {
            result(true, "checkout was lost");
            exit(2);
        }
        if !resume.is_empty() || !prompt.contains("fresh session") {
            result(true, "missing handoff");
            exit(2);
        }
        call(
            "complete_run",
            obj([(
                "outcome",
                "Completed on fallback with preserved checkout".into(),
            )]),
        );
        result(false, "Done");
        return;
    }
    match mode {
        "crash" => {
            text("Something went wrong.");
            result(true, "API Error: overloaded");
            exit(3);
        }
        "idle" => {
            text("I looked around and stopped.");
            result(false, "I looked around and stopped.");
            return;
        }
        "slow" => {
            call("claim_ticket", obj([("ticket", ticket.clone().into())]));
            if proto() == Proto::Legacy {
                watch_signals();
            }
            if EV.wait(Some(Duration::from_secs(60)), |e| e.interrupted) {
                text("Interrupted; stopping here.");
                result(false, "Interrupted");
                exit(130);
            }
            result(false, "timed out");
            return;
        }
        _ => {}
    }

    call("claim_ticket", obj([("ticket", ticket.clone().into())]));
    if mode == "delegate_contract" {
        call(
            "delegate",
            obj([
                ("task", "Write child.txt".into()),
                ("acceptance_criteria", J::from(vec!["child.txt exists"])),
                ("allowed_paths", J::from(vec!["docs/"])),
                ("test_command", "test -f child.txt".into()),
            ]),
        );
        text("Delegated it. Ending my turn until it reports back.");
        result(false, "Waiting for the sub agent.");
        return;
    }
    if mode == "delegate_script" {
        if !env("FAKE_HARNESS_DIRTY").is_empty() {
            let _ = write_file("dirty.txt", b"uncommitted\n", 0o644);
        }
        let steps = env("FAKE_HARNESS_PLAN");
        if !steps.is_empty() {
            call(
                "post_plan",
                obj([(
                    "steps",
                    J::from(steps.split('|').map(str::to_string).collect::<Vec<_>>()),
                )]),
            );
        }
        crate::scripts::delegate_script(c, "FAKE_HARNESS_DELEGATIONS");
        let hold = env("FAKE_HARNESS_PARENT_HOLD");
        if !hold.is_empty() {
            let _ = write_file(&format!("{hold}.started"), b"", 0o644);
            if !wait_for(|| exists(&hold)) {
                exit(2);
            }
        }
        text("Delegated. Ending my turn until the sub agents report back.");
        result(false, "Waiting for the sub agents.");
        return;
    }
    if mode == "delegate" {
        call("delegate", obj([("task", "Write child.txt".into())]));
        text("Delegated it. Ending my turn until it reports back.");
        result(false, "Waiting for the sub agent.");
        return;
    }
    if mode == "plan_rollover" {
        call(
            "post_plan",
            obj([("steps", J::from(vec!["Write the change", "Ship it"]))]),
        );
        std::thread::sleep(Duration::from_millis(200)); // let the runner record this turn's context size
        let out = call(
            "update_step",
            obj([
                ("step", J::Int(1)),
                ("state", "done".into()),
                (
                    "note",
                    "The setting lives in config.go; keep it off by default.".into(),
                ),
            ]),
        );
        if out.get("rollover") == Some(&J::Bool(true)) {
            run(
                "git",
                &["commit", "-q", "--allow-empty", "-m", "Write the change"],
            );
            text("Ending my turn for a fresh session.");
            result(false, "Ending my turn.");
            return;
        }
        call(
            "complete_run",
            obj([("outcome", "Done without a rollover".into())]),
        );
        result(false, "Done.");
        return;
    }
    call(
        "post_plan",
        obj([(
            "steps",
            J::from(vec!["Read context", "Make the change", "Apply to staging"]),
        )]),
    );
    if mode == "complete" {
        call(
            "complete_run",
            obj([("outcome", "Done in one turn".into())]),
        );
        result(false, "Done.");
        return;
    }
    let ap = call(
        "request_approval",
        obj([
            ("scope", "db:migrate".into()),
            ("action", "Apply the partition migration to staging".into()),
            ("detail", obj([("sql", "SELECT 1".into())])),
            ("risk", "Locks ledger_entries briefly".into()),
        ]),
    );
    text(&format!(
        "Asked for approval ({}). Ending my turn until a person decides.",
        fmt_v(&ap.at("state"))
    ));
    result(false, "Waiting for approval.");
}

/// A delegated run: no claim; work in its worktree, commit, and report back.
fn delegated_run(c: &Caller, prompt: &str, resume: &str) {
    if !resume.is_empty() && !env("FAKE_HARNESS_REJECT_RESUME").is_empty() {
        result(
            true,
            &format!("No conversation found with session ID: {resume}"),
        );
        exit(1);
    }
    let sync = env("FAKE_HARNESS_SYNC");
    if !sync.is_empty() {
        let _ = write_file(&format!("{sync}/{}.start", std::process::id()), b"", 0o644);
        let want = sscan_int(&env("FAKE_HARNESS_SYNC_N")).unwrap_or(2);
        let ready = wait_for(|| {
            std::fs::read_dir(&sync)
                .map(|d| d.count() as i64)
                .unwrap_or(0)
                >= want
        });
        if !ready {
            result(
                true,
                "the other delegated runs never started: not running in parallel",
            );
            exit(2);
        }
    }
    let hold = env("FAKE_HARNESS_HOLD");
    if !hold.is_empty() {
        let _ = write_file(&format!("{hold}.started"), b"", 0o644);
        if !wait_for(|| exists(&hold)) {
            result(true, "never released");
            exit(2);
        }
    }
    let mut file = "child.txt".to_string();
    if let (_, rest, true) = cut(prompt, "FILE=")
        && let Some(f) = fields(rest).first()
    {
        file = f.clone();
    }
    if file == "-" {
        // FILE=- : change nothing
        c.call(
            "complete_run",
            obj([("outcome", "Nothing to change".into())]),
        );
        result(false, "Done.");
        return;
    }
    if let Err(e) = mkdir_all(&dir(&file), 0o755) {
        result(true, &e);
        exit(2);
    }
    if let Err(e) = write_file(&file, b"from the sub agent\n", 0o644) {
        result(true, &e);
        exit(2);
    }
    if env("FAKE_HARNESS_CHILD_UNCOMMITTED").is_empty() {
        let commit_msg = format!("Add {file}");
        for args in [
            vec!["add", file.as_str()],
            vec!["commit", "-q", "-m", commit_msg.as_str()],
        ] {
            let (out, err) = combined_output("git", &args, None);
            if err.is_some() {
                result(true, &format!("git {}: {}", args[0], go_string(&out)));
                exit(2);
            }
        }
    }
    let mut done = obj([("outcome", format!("Wrote {file}").into())]);
    let rep = env("FAKE_HARNESS_CHILD_REPORT");
    if !rep.is_empty() {
        done.set("report", rep.into());
    }
    let repro = env("FAKE_HARNESS_CHILD_REPRO");
    if !repro.is_empty() {
        done.set("verdict", "changes_requested".into());
        done.set("repro_command", repro.into());
        done.set(
            "repro_covers_all",
            J::Bool(!env("FAKE_HARNESS_CHILD_COVERS_ALL").is_empty()),
        );
    }
    c.call("complete_run", done);
    let linger = env("FAKE_HARNESS_LINGER");
    if !linger.is_empty() {
        let _ = write_file(&format!("{linger}.started"), b"", 0o644);
        if !wait_for(|| exists(&linger)) {
            exit(2);
        }
    }
    result(false, "Done.");
}

/// Resumed turns finish the run with complete_run.
fn resumed_turn(c: &Caller, mode: &str, prompt: &str) {
    let call = |name: &str, a: J| c.call(name, a);
    if mode == "delegate_script" && !env("FAKE_HARNESS_RECHECK").is_empty() {
        if prompt.contains("## Review recheck") {
            let out = call(
                "complete_run",
                obj([
                    ("outcome", format!("DONE\n{prompt}").into()),
                    ("status", "done".into()),
                ]),
            );
            if let Some(e) = out.get("error").and_then(J::as_str) {
                call(
                    "complete_run",
                    obj([
                        ("outcome", format!("DONE REFUSED: {e}\n{prompt}").into()),
                        ("status", "in_review".into()),
                    ]),
                );
            }
            result(false, "Done.");
            return;
        }
        if prompt.contains("call recheck_review") {
            // "Fix" the findings, then have the server rerun the reviewer's tests.
            let f = env("FAKE_HARNESS_RECHECK");
            let _ = write_file(&f, b"fixed\n", 0o644);
            run("git", &["add", &f]);
            run("git", &["commit", "-q", "-m", &format!("Fix {f}")]);
            let d = env("FAKE_HARNESS_RECHECK_DIRTY");
            if !d.is_empty() {
                let _ = write_file(&d, b"not committed\n", 0o644);
            }
            let ids = fields(&read_string(".vesper-run/children"));
            let out = call("recheck_review", obj([("run_id", index(&ids, 0).into())]));
            if let Some(e) = out.get("error").and_then(J::as_str) {
                call(
                    "complete_run",
                    obj([
                        ("outcome", format!("RECHECK REFUSED: {e}").into()),
                        ("status", "todo".into()),
                    ]),
                );
            }
            result(false, "Waiting for the recheck.");
            return;
        }
    }
    if mode == "delegate_script" {
        if !exists(".vesper-run/round2") && !env("FAKE_HARNESS_ROUND2").is_empty() {
            let _ = write_file(".vesper-run/round2", b"", 0o600);
            let f = env("FAKE_HARNESS_ROUND2_COMMIT");
            if !f.is_empty() {
                let _ = mkdir_all(&dir(&f), 0o755);
                let _ = write_file(&f, b"the main agent's change\n", 0o644);
                run("git", &["add", &f]);
                run(
                    "git",
                    &["commit", "-q", "-m", &format!("Main agent commits {f}")],
                );
            }
            crate::scripts::delegate_script(c, "FAKE_HARNESS_ROUND2");
            text("Delegated again. Ending my turn until it reports back.");
            result(false, "Waiting for the sub agent.");
            return;
        }
        let mut st = String::new();
        let cmds: [&[&str]; 5] = [
            &["log", "--pretty=%s"],
            &["branch", "--list"],
            &["ls-files"],
            &["status", "--porcelain"],
            &["rev-parse", "-q", "--verify", "MERGE_HEAD"],
        ];
        for args in cmds {
            let (out, _) = combined_output("git", args, None);
            st.push_str(&format!("\n[git {}]\n{}", args[0], go_string(&out)));
        }
        call(
            "complete_run",
            obj([(
                "outcome",
                format!("RESUMED\n{prompt}\n=== checkout{st}").into(),
            )]),
        );
        result(false, "Done.");
        return;
    }
    if mode == "delegate_contract" {
        let outcome = format!(
            "checks failed={} outside={} test_passed={} criteria={}",
            b(prompt.contains("**FAILED**")),
            b(prompt.contains("Changed outside the allowed paths:\n- child.txt")),
            b(prompt.contains("passed.")),
            b(prompt.contains("Automated checks"))
        );
        call("complete_run", obj([("outcome", outcome.into())]));
        result(false, "Done.");
        return;
    }
    if mode == "delegate" {
        let present = exists("child.txt");
        call(
            "complete_run",
            obj([(
                "outcome",
                format!(
                    "Reviewed: child.txt present={}; {}",
                    b(present),
                    first_line(prompt)
                )
                .into(),
            )]),
        );
        result(false, "Done.");
        return;
    }
    text(&format!("Resumed: {}", first_line(prompt)));
    let status = if prompt.starts_with("Denied") {
        "todo"
    } else {
        "in_review"
    };
    call(
        "complete_run",
        obj([
            (
                "outcome",
                format!("Finished after: {}", first_line(prompt)).into(),
            ),
            ("status", status.into()),
        ]),
    );
    result(false, "Done.");
}

/// A `subCall` from FAKE_SUBAGENT_CALLS.
#[derive(Clone)]
struct SubCall {
    typ: String,
    tier: String,
    role: String,
    reason: String,
    prompt: String,
    isolated: Option<bool>,
}

impl SubCall {
    fn task(&self) -> J {
        let mut m = obj([
            ("type", self.typ.clone().into()),
            ("role", self.role.clone().into()),
            ("prompt", self.prompt.clone().into()),
        ]);
        if !self.tier.is_empty() {
            m.set("tier", self.tier.clone().into());
        }
        if !self.reason.is_empty() {
            m.set("reason", self.reason.clone().into());
        }
        if let Some(i) = self.isolated {
            m.set("isolated", J::Bool(i));
        }
        m
    }
}

/// Decodes a JSON array of structs, as `json.Unmarshal` into a slice does.
fn decode_list<T>(
    raw: &str,
    what: &str,
    mut one: impl FnMut(&mut Dec, Option<&J>) -> T,
) -> Result<Option<Vec<T>>, String> {
    let v = parse(raw.as_bytes(), false).map_err(|e| e.to_string())?;
    let items = match &v {
        J::Null => return Ok(None),
        J::Arr(a) => a,
        other => {
            let kind = match other {
                J::Obj(_) | J::Ordered(_) => "object",
                J::Str(_) => "string",
                J::Bool(_) => "bool",
                _ => "number",
            };
            return Err(format!(
                "json: cannot unmarshal {kind} into Go value of type {what}"
            ));
        }
    };
    let mut d = Dec::new();
    let out = items.iter().map(|it| one(&mut d, d_obj(it))).collect();
    if !d.ok {
        return Err(format!(
            "json: cannot unmarshal into Go value of type {what}"
        ));
    }
    Ok(Some(out))
}

fn d_obj(v: &J) -> Option<&J> {
    match v {
        J::Null => None,
        o => Some(o),
    }
}

fn subagent_mode(c: &Caller, ticket: &str) {
    if !ticket.is_empty() {
        c.call("claim_ticket", obj([("ticket", ticket.into())]));
    }
    let mut calls = vec![SubCall {
        typ: "explorer".into(),
        tier: String::new(),
        role: "Searcher".into(),
        reason: String::new(),
        prompt: "inspect".into(),
        isolated: None,
    }];
    let raw = env("FAKE_SUBAGENT_CALLS");
    if !raw.is_empty() {
        let decoded = decode_list(&raw, "[]main.subCall", |d, o| {
            let o = d.object(o);
            SubCall {
                typ: o.map(|o| d.string(o.field("type"))).unwrap_or_default(),
                tier: o.map(|o| d.string(o.field("tier"))).unwrap_or_default(),
                role: o.map(|o| d.string(o.field("role"))).unwrap_or_default(),
                reason: o.map(|o| d.string(o.field("reason"))).unwrap_or_default(),
                prompt: o.map(|o| d.string(o.field("prompt"))).unwrap_or_default(),
                isolated: o.and_then(|o| d.opt_bool(o.field("isolated"))),
            }
        });
        match decoded {
            Ok(list) => calls = list.unwrap_or_default(),
            Err(e) => {
                result(true, &format!("bad FAKE_SUBAGENT_CALLS: {e}"));
                exit(2);
            }
        }
    }
    let results: Mutex<Vec<String>> = Mutex::new(vec![String::new(); calls.len()]);
    let run_one = |idx: usize, sc: &SubCall| {
        let out = c.call("run_subagent", sc.task());
        let line = match out.get("error").and_then(J::as_str) {
            Some(e) if !e.is_empty() => format!("{}:ERR:{e}", sc.typ),
            _ => format!("{}:{}", sc.typ, out.str_at("result")),
        };
        results.lock().unwrap_or_else(|e| e.into_inner())[idx] = line;
    };
    if !env("FAKE_SUBAGENT_BATCH").is_empty() {
        let tasks: Vec<J> = calls.iter().map(SubCall::task).collect();
        let out = c.call("run_subagents", obj([("tasks", J::Arr(tasks))]));
        let mut res = results.lock().unwrap_or_else(|e| e.into_inner());
        match (
            out.get("error").and_then(J::as_str),
            out.get("results").and_then(J::as_arr),
        ) {
            (Some(e), _) if !e.is_empty() => *res = vec![format!("batch:ERR:{e}")],
            (_, Some(raw_res)) => {
                *res = raw_res
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let typ = m.str_at("type");
                        let status = m.str_at("status");
                        if status != "completed" {
                            return format!("{i}:{typ}:{status}:{}", m.str_at("error"));
                        }
                        let mut line = format!("{i}:{typ}:{}", m.str_at("result"));
                        let ms = m.str_at("merge_status");
                        if !ms.is_empty() {
                            line.push_str(&format!("|merge={ms}"));
                        }
                        line
                    })
                    .collect();
            }
            _ => {}
        }
    } else if !env("FAKE_SUBAGENT_PARALLEL").is_empty() {
        std::thread::scope(|s| {
            for (i, sc) in calls.iter().enumerate() {
                let run_one = &run_one;
                s.spawn(move || run_one(i, sc));
            }
        });
    } else {
        for (i, sc) in calls.iter().enumerate() {
            if ctx_err() {
                break;
            }
            run_one(i, sc);
        }
    }
    if ctx_err() {
        text("Interrupted");
        result(false, "Interrupted");
        exit(130);
    }
    let hold_after = env("FAKE_SUBAGENT_HOLD_AFTER");
    if !hold_after.is_empty() {
        let _ = write_file(&format!("{hold_after}.started"), b"ready", 0o644);
        match hold_until(
            &hold_after,
            Duration::from_secs(15),
            Duration::from_millis(25),
            true,
        ) {
            Hold::Released => {}
            Hold::Interrupted => {
                text("Interrupted");
                result(false, "Interrupted");
                exit(130);
            }
            Hold::TimedOut => {
                result(true, "hold_after timed out");
                exit(2);
            }
        }
    }
    let summary = results
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .join(" | ");
    if !ticket.is_empty() {
        c.call("complete_run", obj([("outcome", summary.clone().into())]));
    }
    text(&summary);
    result(false, &summary);
}

fn codegraph_mode(c: &Caller, ticket: &str) {
    if !ticket.is_empty() {
        c.call("claim_ticket", obj([("ticket", ticket.into())]));
    }
    struct Step {
        tool: String,
        args: Option<J>,
        path: String,
        content: String,
    }
    let raw = env("FAKE_CODEGRAPH_STEPS");
    let mut steps = Vec::new();
    if !raw.is_empty() {
        let decoded = decode_list(&raw, "[]main.cgStep", |d, o| {
            let o = d.object(o);
            Step {
                tool: o.map(|o| d.string(o.field("tool"))).unwrap_or_default(),
                args: o.and_then(|o| d.any_map(o.field("args"))),
                path: o.map(|o| d.string(o.field("path"))).unwrap_or_default(),
                content: o.map(|o| d.string(o.field("content"))).unwrap_or_default(),
            }
        });
        match decoded {
            Ok(list) => steps = list.unwrap_or_default(),
            Err(e) => {
                result(true, &format!("bad FAKE_CODEGRAPH_STEPS: {e}"));
                exit(2);
            }
        }
    }
    let mut out_steps = Vec::new();
    for s in steps {
        if s.tool == "write_file" {
            let d = dir(&s.path);
            if !d.is_empty() && d != "." {
                let _ = mkdir_all(&d, 0o755);
            }
            if let Err(e) = write_file(&s.path, &crate::gojson::go_bytes(&s.content), 0o644) {
                result(true, &format!("write_file failed: {e}"));
                exit(2);
            }
            out_steps.push(obj([("wrote", s.path.into())]));
            continue;
        }
        out_steps.push(c.call(&s.tool, s.args.unwrap_or(J::Obj(Vec::new()))));
    }
    let summary = marshal(&J::Arr(out_steps));
    if !ticket.is_empty() {
        c.call("complete_run", obj([("outcome", summary.clone().into())]));
    }
    text(&summary);
    result(false, &summary);
}

/// The person's message without the `[Vesper: …]` notes Vesper puts before
/// it (a mode switch, a Plan follow-up), so a test hook like `sh: ` still
/// starts the message.
fn without_vesper_notes(mut prompt: &str) -> &str {
    while let Some(rest) = prompt.strip_prefix("[Vesper: ") {
        let Some(end) = rest.find("]\n\n") else {
            break;
        };
        prompt = &rest[end + 3..];
    }
    prompt
}

#[cfg(test)]
mod vesper_note_tests {
    use super::without_vesper_notes;

    #[test]
    fn hooks_still_start_the_message_after_vesper_notes() {
        assert_eq!(without_vesper_notes("sh: ls"), "sh: ls");
        assert_eq!(
            without_vesper_notes("[Vesper: a.]\n\n[Vesper: b.]\n\nsh: ls"),
            "sh: ls"
        );
        assert_eq!(
            without_vesper_notes("[Vesper: unclosed"),
            "[Vesper: unclosed"
        );
    }
}
