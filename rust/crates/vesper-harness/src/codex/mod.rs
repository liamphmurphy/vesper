//! Codex: `codex exec --json`
//! for one-shot turns and `codex app-server --listen stdio://` for sessions.
//! Codex reads AGENTS.md itself; MCP servers and policy go in `-c`
//! overrides (codex-cli 0.167.0 or newer: features.image_generation needs
//! it). It authenticates headless with CODEX_API_KEY.

mod rawjson;
mod session;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::agentdef::{
    HARNESS_CODEX, OPTION_IMAGE_GENERATION, OPTION_NO_MCP, OPTION_NO_TOOLS, OPTION_WEB_SEARCH,
    Resolved, caps_of,
};
use crate::core::{
    ActivityPhase, ActivityTracker, CodexPlanItem, Event, EventBody, Harness, HarnessCapabilities,
    HarnessError, ImageInputSupport, Invocation, Parser, PolicyHook, PriceTable, ReplyScanner,
    SteerMode, TOOL_HOOK_PATH, TOOL_SHELL, TOOL_WEB_SEARCH, ToolCallEvent, ToolResultEvent, Turn,
    TurnResult, Usage, UsageEvent, VESPER_MCP_SERVER, Workspace, apply_computed_cost, clip,
    codex_plan, hook_command_environment, hook_environment_at, hook_files, mcp_tool_name,
    plan_event, scope_allowed, thinking_event, usage_limit,
};
use crate::gocompat::{go_quote, null_default};
use crate::session::{PersistentSessionHarness, SessionHarness};
use crate::skills::skill_files_for;

/// The AGENTS.md budget Vesper gives Codex.
pub const CODEX_PROJECT_DOC_MAX_BYTES: usize = 128 * 1024;

/// Per-tool output token cap Vesper gives Codex (`-c tool_output_token_limit`,
/// verified against codex-cli 0.177.4). Keeps noisy Bash/test logs from
/// saturating long coding sessions (aligned with Claude/Local's 16 KB cap).
pub const CODEX_TOOL_OUTPUT_TOKEN_LIMIT: usize = 4_000;

/// Bounds a tool result in the event stream; the raw log keeps it all.
const TOOL_OUTPUT_CLIP: usize = 4000;

/// The notice `--dangerously-bypass-hook-trust` prints on every exec run. It
/// is expected, not a failure.
const HOOK_TRUST_NOTICE: &str = "`--dangerously-bypass-hook-trust` is enabled. Enabled hooks may run without review for this invocation.";

/// The Codex adapter. `baseline` is the resumed session's cumulative usage
/// so far: Codex reports session totals, and a turn's usage is the
/// difference.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codex {
    pub prices: PriceTable,
    pub baseline: Usage,
}

fn toml_string(s: &str) -> String {
    go_quote(s)
}

fn option<'a>(spec: &'a Resolved, key: &str) -> &'a str {
    spec.harness_options.get(key).map_or("", String::as_str)
}

/// Lexical path cleaning, `/`-separated.
fn clean_path(p: &str) -> String {
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

/// Joins two path elements and cleans the result.
fn join_path(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => String::new(),
        (true, false) => clean_path(b),
        (false, true) => clean_path(a),
        (false, false) => clean_path(&format!("{a}/{b}")),
    }
}

/// Where the turn's policy hook lives; a config tag keeps turns that share
/// a workspace from overwriting each other's hook.
fn codex_hook_rel_path(tag: &str) -> String {
    if tag.is_empty() {
        TOOL_HOOK_PATH.to_string()
    } else {
        join_path(".vesper-run", &format!("{tag}-tool-policy.py"))
    }
}

fn hook_kind(no_tools: bool) -> PolicyHook {
    if no_tools {
        PolicyHook::NoTools
    } else {
        PolicyHook::Check
    }
}

/// The hook's environment. A turn with no tools and no MCP URL has nothing
/// for the hook to call, so it gets only the command.
fn codex_hook_env(
    ws: &Workspace,
    rel: &str,
    no_tools: bool,
) -> Result<BTreeMap<String, String>, HarnessError> {
    if no_tools && ws.mcp_url.is_empty() {
        return hook_command_environment(ws, rel, PolicyHook::NoTools);
    }
    hook_environment_at(ws, rel, hook_kind(no_tools))
}

struct CodexConfig {
    env: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    cfg: Vec<String>,
}

fn build_codex_config(
    ws: &Workspace,
    t: &Turn,
    include_cache_in_perm: bool,
) -> Result<CodexConfig, HarnessError> {
    let spec = &t.spec;
    let no_tools = option(spec, OPTION_NO_TOOLS) == "true";
    let no_mcp = no_tools || option(spec, OPTION_NO_MCP) == "true";
    let hook_rel = codex_hook_rel_path(&t.config_tag);
    let mut env = codex_hook_env(ws, &hook_rel, no_tools)?;
    if !no_mcp && !ws.token_env.is_empty() && !ws.token.is_empty() {
        env.insert(ws.token_env.clone(), ws.token.clone());
    }
    let command = env
        .get("VESPER_POLICY_HOOK_COMMAND")
        .cloned()
        .unwrap_or_default();
    let sandbox = match option(spec, "sandbox") {
        "" => "workspace-write",
        s => s,
    };
    let mut cfg = vec![
        "features.hooks=true".to_string(),
        // Delegation stays in the run-scoped service.
        "features.multi_agent=false".to_string(),
        format!(
            "hooks.PreToolUse=[{{matcher=\"*\",hooks=[{{type=\"command\",command={},timeout={}}}]}}]",
            toml_string(&command),
            ws.policy_hook_timeout(20)
        ),
        // Nobody answers prompts headless.
        format!("approval_policy={}", toml_string("never")),
        // Codex 0.169 truncates AGENTS.md past 32 KiB, global and thread
        // instructions included. A chat's generated section can be most of
        // that by itself (memory index, persona), so the repository's own
        // AGENTS.md at the end was cut off. Room for both (LAZYAGENTS-253).
        format!("project_doc_max_bytes={CODEX_PROJECT_DOC_MAX_BYTES}"),
        // Cap per-tool outputs stored in Codex conversation history (default is
        // 10k-12k tokens) so noisy shell/test runs do not saturate the window.
        format!("tool_output_token_limit={CODEX_TOOL_OUTPUT_TOKEN_LIMIT}"),
    ];
    if !no_mcp {
        let tool_timeout = format!(
            ".tool_timeout_sec={}",
            caps_of(HARNESS_CODEX).mcp_tool_timeout_sec
        );
        let v = VESPER_MCP_SERVER;
        cfg.extend([
            format!("mcp_servers.{v}.url={}", toml_string(&ws.mcp_url)),
            format!(
                "mcp_servers.{v}.bearer_token_env_var={}",
                toml_string(&ws.token_env)
            ),
            // These are the service's own authenticated workflow tools. MCP's
            // approval policy is separate from shell approval_policy: without
            // this, unannotated tools prompt and are rejected headless. Scope
            // checks and human approvals still happen inside Vesper.
            format!(
                "mcp_servers.{v}.default_tools_approval_mode={}",
                toml_string("approve")
            ),
            format!("mcp_servers.{v}.required=true"),
            format!("mcp_servers.{v}{tool_timeout}"),
        ]);
        for m in &spec.mcp_servers {
            let n = &m.name;
            if m.connector {
                // Vesper enforces each tool's permission; a call can wait on a person.
                cfg.extend([
                    format!(
                        "mcp_servers.{n}.url={}",
                        toml_string(&format!("{}/connectors/{n}", ws.mcp_url))
                    ),
                    format!(
                        "mcp_servers.{n}.bearer_token_env_var={}",
                        toml_string(&ws.token_env)
                    ),
                    format!(
                        "mcp_servers.{n}.default_tools_approval_mode={}",
                        toml_string("approve")
                    ),
                    format!("mcp_servers.{n}{tool_timeout}"),
                ]);
                continue;
            }
            cfg.extend([
                format!("mcp_servers.{n}.url={}", toml_string(&m.url)),
                format!(
                    "mcp_servers.{n}.default_tools_approval_mode={}",
                    toml_string("approve")
                ),
            ]);
        }
    }
    // Legacy workspace-write protects .git even when the workspace is writable.
    // Headless turns cannot request an exception, so explicitly grant Git writes
    // to repository writers while retaining the other workspace protections.
    if ws.container_sandbox {
        // The container is the isolation boundary (Docker blocks the
        // namespaces bwrap needs); the policy hook still holds read-only
        // turns to read-only tools.
        cfg.push(format!(
            "sandbox_mode={}",
            toml_string("danger-full-access")
        ));
    } else if sandbox == "workspace-write" && scope_allowed(spec, "repo:write") {
        let mut fs_rules = r#"":workspace_roots"={".git"="write"}"#.to_string();
        if include_cache_in_perm && !ws.dependency_cache_dir.is_empty() {
            fs_rules.push_str(&format!(
                ",{}=\"write\"",
                toml_string(&ws.dependency_cache_dir)
            ));
        }
        cfg.extend([
            r#"default_permissions="vesper-repo-write""#.to_string(),
            // One TOML table preserves quoted path keys; dotted -c keys split
            // the dot in ".git" and produce an invalid filesystem rule.
            format!(
                r#"permissions.vesper-repo-write={{extends=":workspace",filesystem={{{fs_rules}}},network={{enabled=true}}}}"#
            ),
        ]);
    } else if sandbox == "read-only" && option(spec, OPTION_IMAGE_GENERATION) == "true" {
        // An image-generating chat copies pictures into the workspace outbox
        // and nowhere else, so that is the only place it may write. Syntax
        // checked under --strict-config against codex-cli 0.167.0 (":read-only"
        // is a built-in base; a bad base or access value fails config load).
        cfg.extend([
            r#"default_permissions="vesper-image-outbox""#.to_string(),
            r#"permissions.vesper-image-outbox={extends=":read-only",filesystem={":workspace_roots"={".vesper-run/outbox"="write"}}}"#.to_string(),
        ]);
    } else {
        cfg.push(format!("sandbox_mode={}", toml_string(sandbox)));
    }
    // Codex can't route web search through Vesper approval, so it's live only
    // when web:read is plainly allowed.
    let web = if option(spec, OPTION_WEB_SEARCH) == "true" {
        // The assistant's own search option. cached searches OpenAI's index
        // without live fetches of arbitrary URLs, which could carry data out
        // (ADR "Assistant web access").
        "cached"
    } else if scope_allowed(spec, "web:read") && option(spec, "readonly") != "true" {
        "live"
    } else {
        "disabled"
    };
    cfg.push(format!("web_search={}", toml_string(web)));
    // Image generation is a default-on feature in codex-cli 0.167.0, so it is
    // switched off unless the chat's persona has the images capability.
    cfg.push(format!(
        "features.image_generation={}",
        option(spec, OPTION_IMAGE_GENERATION) == "true"
    ));
    let effort = option(spec, "effort");
    if !effort.is_empty() {
        cfg.push(format!("model_reasoning_effort={}", toml_string(effort)));
    }
    let mut files = skill_files_for(&spec.skills, HARNESS_CODEX);
    files.extend(hook_files(ws, &hook_rel, hook_kind(no_tools)));
    Ok(CodexConfig { env, files, cfg })
}

impl Harness for Codex {
    fn name(&self) -> &'static str {
        HARNESS_CODEX
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            sessions: true,
            persistent_sessions: true,
            // `turn/start` carries the model and effort.
            live_selection: true,
            restores_session: true,
            steer_mode: SteerMode::Push,
            images: ImageInputSupport::FilePath,
            reports_context_tokens: true,
            loads_workspace_rules: true,
            gates_shell_at_launch: false,
            cli: Some("codex"),
        }
    }

    fn process_rules<'a>(&self, section: &'a str) -> &'a str {
        section
    }

    fn invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        let b = build_codex_config(ws, t, false)?;
        let spec = &t.spec;
        let mut opts: Vec<String> = Vec::new();
        let image_paths = t.image_paths();
        if !image_paths.is_empty() {
            // --image takes several comma-separated files (exec and exec
            // resume, codex-cli 0.167.0) and keeps consuming values, so it
            // goes first: the flags after it end the list before the
            // positional prompt.
            opts.extend(["--image".to_string(), image_paths.join(",")]);
        }
        opts.extend(
            [
                "--json",
                "--skip-git-repo-check",
                "--dangerously-bypass-hook-trust",
                "--strict-config",
            ]
            .map(String::from),
        );
        if !spec.model.trim().is_empty() {
            opts.extend(["-m".to_string(), spec.model.clone()]);
        }
        for c in b.cfg {
            opts.extend(["-c".to_string(), c]);
        }
        if !t.system_append.is_empty() {
            opts.extend([
                "-c".to_string(),
                format!("developer_instructions={}", toml_string(&t.system_append)),
            ]);
        }
        let mut argv = vec!["codex".to_string(), "exec".to_string()];
        // --add-dir belongs to exec, not its resume subcommand. Keep it before
        // resume so later turns retain cache access without a CLI parse failure.
        // It grants writes, so `ws.read_dirs` never goes here: Codex's
        // read-only sandbox already reads the whole filesystem, and an aside's
        // view of its parent's checkout must stay unwritable.
        if !ws.dependency_cache_dir.is_empty()
            && (scope_allowed(spec, "tests:run") || scope_allowed(spec, "repo:write"))
        {
            argv.extend(["--add-dir".to_string(), ws.dependency_cache_dir.clone()]);
        }
        if !t.session_id.is_empty() {
            argv.push("resume".to_string());
            argv.extend(opts);
            argv.extend([t.session_id.clone(), t.prompt.clone()]);
        } else {
            argv.extend(opts);
            argv.push(t.prompt.clone());
        }
        Ok(Invocation {
            argv,
            env: b.env,
            files: b.files,
        })
    }

    fn new_parser(&self, model: &str) -> Box<dyn Parser + Send> {
        Box::new(CodexParser {
            model: model.to_string(),
            prices: self.prices.clone(),
            baseline: self.baseline.clone(),
            ..CodexParser::default()
        })
    }

    fn as_session(&self) -> Option<&dyn SessionHarness> {
        Some(self)
    }

    fn as_persistent(&self) -> Option<&dyn PersistentSessionHarness> {
        Some(self)
    }
}

/// The cumulative-usage baseline that applies to `session_id`: none for
/// another session, or when the totals went backwards (a new session that
/// reused the ID, or a reset).
fn effective_baseline(
    baseline: &Usage,
    session_id: &str,
    input: i64,
    output: i64,
    cached: Option<i64>,
) -> Usage {
    let other_session = !baseline.session_id.is_empty() && baseline.session_id != session_id;
    let went_back = input < baseline.session_input_tokens
        || output < baseline.session_output_tokens
        || cached.is_some_and(|c| c < baseline.session_cached_tokens);
    if other_session || went_back {
        Usage::default()
    } else {
        baseline.clone()
    }
}

/// Sets `u` from Codex's cumulative session totals minus the baseline. The
/// cache counter is trusted only when it is present and consistent, for
/// this turn and for the baseline it is measured against.
fn apply_session_totals(
    u: &mut Usage,
    baseline: &Usage,
    session_id: &str,
    input: i64,
    output: i64,
    cached: Option<i64>,
) {
    let base = effective_baseline(baseline, session_id, input, output, cached);
    let cached_total = cached.unwrap_or(0);
    u.input_tokens = input - base.session_input_tokens;
    u.output_tokens = output - base.session_output_tokens;
    u.cached_tokens = match cached {
        Some(c) => (c - base.session_cached_tokens).max(0),
        None => 0,
    };
    u.session_id = session_id.to_string();
    u.session_input_tokens = input;
    u.session_output_tokens = output;
    u.session_cached_tokens = cached_total;
    let consistent = cached.is_some() && cached_total >= 0 && cached_total <= input;
    u.session_cache_known = consistent;
    if consistent
        && (base.session_input_tokens == 0 || base.session_cache_known)
        && u.cached_tokens <= u.input_tokens
    {
        u.cache_reported_input_tokens = u.input_tokens;
    }
}

/// Prices the turn and returns its usage event.
fn usage_event(model: &str, u: &mut Usage, prices: &PriceTable) -> Event {
    let known = apply_computed_cost(model, u, prices);
    EventBody::Usage(UsageEvent {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_tokens: Some(u.cached_tokens),
        cache_reported_input_tokens: Some(u.cache_reported_input_tokens),
        cost_usd: known.then_some(u.cost_usd),
        emit_null_cost: false,
        cost_source: u.cost_source.clone(),
        cost_known: known,
        num_turns: None,
        duration_ms: None,
    })
    .into()
}

fn error_event(msg: &str) -> Event {
    EventBody::Error {
        message: msg.to_string(),
    }
    .into()
}

fn started_event(model: &str, session_id: &str) -> Event {
    EventBody::HarnessStarted {
        harness: HARNESS_CODEX.into(),
        model: model.to_string(),
        session_id: session_id.to_string(),
    }
    .into()
}

/// An MCP tool call's result event. `result` and `error` are the raw JSON
/// Codex sent (absent: empty), shown verbatim.
fn mcp_result_event(
    u: &mut Usage,
    id: &str,
    tool: &str,
    status: &str,
    result: &[u8],
    err: &[u8],
) -> Event {
    let has_error = !err.is_empty() && err != b"null";
    let flags: Value = serde_json::from_slice(result).unwrap_or(Value::Null);
    let flag = |k: &str| flags.get(k).and_then(Value::as_bool).unwrap_or(false);
    let out = String::from_utf8_lossy(if has_error { err } else { result }).into_owned();
    u.add_tool_output(tool, out.len() as i64);
    EventBody::ToolResult(ToolResultEvent {
        id: id.to_string(),
        tool: tool.to_string(),
        is_error: status == "failed" || has_error || flag("isError") || flag("is_error"),
        output: clip(&out, TOOL_OUTPUT_CLIP),
        exit_code: None,
        links: Vec::new(),
        subagent: false,
    })
    .into()
}

fn shell_call_event(u: &mut Usage, id: &str, command: &str) -> Event {
    u.tool_calls += 1;
    EventBody::ToolCall(ToolCallEvent {
        id: id.to_string(),
        tool: TOOL_SHELL.into(),
        input: json!({"command": command}),
        status: None,
        subagent: false,
        context_tokens: None,
        denied_by_harness: false,
    })
    .into()
}

fn shell_result_event(u: &mut Usage, id: &str, output: &str, exit: i64, is_error: bool) -> Event {
    u.add_tool_output(TOOL_SHELL, output.len() as i64);
    EventBody::ToolResult(ToolResultEvent {
        id: id.to_string(),
        tool: TOOL_SHELL.into(),
        is_error: exit != 0 || is_error,
        output: clip(output, TOOL_OUTPUT_CLIP),
        exit_code: Some(exit),
        links: Vec::new(),
        subagent: false,
    })
    .into()
}

fn mcp_call_event(u: &mut Usage, id: &str, tool: &str, args: Value) -> Event {
    u.tool_calls += 1;
    EventBody::ToolCall(ToolCallEvent {
        id: id.to_string(),
        tool: tool.to_string(),
        input: args,
        status: None,
        subagent: false,
        context_tokens: None,
        denied_by_harness: false,
    })
    .into()
}

fn patch_event(u: &mut Usage, id: &str, files: Vec<String>, status: &str) -> Event {
    u.tool_calls += 1;
    EventBody::ToolCall(ToolCallEvent {
        id: id.to_string(),
        tool: "apply_patch".into(),
        input: json!({"files": files}),
        status: Some(status.to_string()),
        subagent: false,
        context_tokens: None,
        denied_by_harness: false,
    })
    .into()
}

fn web_search_event(u: &mut Usage, id: &str, query: &str) -> Event {
    u.tool_calls += 1;
    EventBody::ToolCall(ToolCallEvent {
        id: id.to_string(),
        tool: TOOL_WEB_SEARCH.into(),
        input: json!({"query": query}),
        status: None,
        subagent: false,
        context_tokens: None,
        denied_by_harness: false,
    })
    .into()
}

fn assistant_event(text: &str) -> Event {
    EventBody::AssistantMessage {
        text: text.to_string(),
        delta: None,
        streaming: false,
    }
    .into()
}

#[derive(Default, Deserialize)]
struct ExecChange {
    #[serde(default, deserialize_with = "null_default")]
    path: String,
    #[serde(default, deserialize_with = "null_default")]
    kind: String,
}

#[derive(Default, Deserialize)]
struct ExecItem {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    text: String,
    #[serde(default, deserialize_with = "null_default")]
    message: String,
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
    changes: Vec<ExecChange>,
    #[serde(default, deserialize_with = "null_default")]
    query: String,
    /// todo_list
    #[serde(default, deserialize_with = "null_default")]
    items: Vec<CodexPlanItem>,
}

#[derive(Deserialize)]
struct ExecUsage {
    #[serde(default, deserialize_with = "null_default")]
    input_tokens: i64,
    #[serde(default)]
    cached_input_tokens: Option<i64>,
    #[serde(default, deserialize_with = "null_default")]
    output_tokens: i64,
    #[serde(default)]
    last_input_tokens: Option<i64>,
    #[serde(default)]
    context_tokens: Option<i64>,
}

#[derive(Deserialize)]
struct ExecTokenCountInfo {
    #[serde(default)]
    last_token_usage: Option<ExecUsage>,
}

#[derive(Deserialize)]
struct ExecTokenUsage {
    #[serde(default)]
    last: Option<ExecUsage>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default, deserialize_with = "null_default")]
    message: String,
}

#[derive(Deserialize)]
struct ExecLine {
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_default")]
    thread_id: String,
    #[serde(default, deserialize_with = "null_default")]
    message: String,
    #[serde(default)]
    item: Option<ExecItem>,
    #[serde(default)]
    usage: Option<ExecUsage>,
    #[serde(default)]
    info: Option<ExecTokenCountInfo>,
    #[serde(default, rename = "tokenUsage")]
    token_usage: Option<ExecTokenUsage>,
    #[serde(default)]
    error: Option<Message>,
}

/// Reads `codex exec --json`.
#[derive(Default)]
struct CodexParser {
    hook_trust_notice: bool,
    baseline: Usage,
    model: String,
    prices: PriceTable,
    res: TurnResult,
    reply: ReplyScanner,
    reply_item_id: String,
    reply_offset: usize,
    activity: ActivityTracker,
    /// Distinct model request steps observed during this turn. Used when
    /// `codex exec --json` reports only turn-cumulative `input_tokens` without
    /// a dedicated per-step `last_input_tokens` / `context_tokens` field.
    model_steps: i64,
    saw_tool_result: bool,
}

impl Parser for CodexParser {
    fn line(&mut self, b: &[u8]) -> Vec<Event> {
        let Ok(l) = serde_json::from_slice::<ExecLine>(b) else {
            return Vec::new();
        };
        match l.kind.as_str() {
            "thread.started" => {
                self.res.session_id = l.thread_id;
                vec![started_event(&self.model, &self.res.session_id)]
            }
            "token_count" | "thread.token_usage.updated" => {
                let last_input = l
                    .info
                    .and_then(|i| i.last_token_usage)
                    .or_else(|| l.token_usage.and_then(|tu| tu.last))
                    .map(|u| {
                        u.context_tokens
                            .or(u.last_input_tokens)
                            .unwrap_or(u.input_tokens)
                    })
                    .unwrap_or(0);
                if last_input > 0 {
                    self.res.usage.context_tokens = last_input;
                }
                Vec::new()
            }
            "turn.completed" => {
                if let Some(u) = l.usage {
                    let explicit_ctx = u.context_tokens.or(u.last_input_tokens).filter(|&n| n > 0);
                    apply_session_totals(
                        &mut self.res.usage,
                        &self.baseline,
                        &self.res.session_id,
                        u.input_tokens,
                        u.output_tokens,
                        u.cached_input_tokens,
                    );
                    if let Some(ctx) = explicit_ctx {
                        self.res.usage.context_tokens = ctx;
                    } else if self.res.usage.context_tokens == 0 && self.res.usage.input_tokens > 0
                    {
                        // `codex exec --json` emits turn-level input_tokens without a
                        // separate last-request prompt size. For a single-step turn
                        // `input_tokens` is exact; for multi-step turns divide by
                        // distinct model request steps so auto-rollover and the
                        // context meter track real window size instead of staying 0
                        // or exploding to cumulative totals.
                        let steps = self.model_steps.max(1);
                        self.res.usage.context_tokens =
                            (self.res.usage.input_tokens / steps).max(1);
                    }
                }
                vec![usage_event(&self.model, &mut self.res.usage, &self.prices)]
            }
            "turn.failed" => {
                let msg = l
                    .error
                    .map_or_else(|| "turn failed".to_string(), |e| e.message);
                self.res.is_error = true;
                self.res.usage_limited = self.res.usage_limited || usage_limit(&msg);
                self.res.error = msg;
                vec![error_event(&self.res.error)]
            }
            "error" => {
                if l.message == HOOK_TRUST_NOTICE {
                    if self.hook_trust_notice {
                        return Vec::new();
                    }
                    self.hook_trust_notice = true;
                    return vec![
                        EventBody::HarnessNotice {
                            code: "hook_trust_automation".into(),
                            message: l.message,
                        }
                        .into(),
                    ];
                }
                // Transient ("Reconnecting… 2/5") errors are noise until the last.
                if l.message.starts_with("Reconnecting") {
                    return Vec::new();
                }
                self.res.usage_limited = self.res.usage_limited || usage_limit(&l.message);
                self.res.error = l.message;
                vec![error_event(&self.res.error)]
            }
            "item.started" | "item.updated" | "item.completed" => match l.item {
                Some(it) => {
                    let raw = rawjson::field(b, "item").unwrap_or_default();
                    self.item(l.kind == "item.completed", it, raw)
                }
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn result(&self) -> TurnResult {
        self.res.clone()
    }

    fn context_tokens(&self) -> i64 {
        self.res.usage.context_tokens
    }
}

impl CodexParser {
    fn note_model_output(&mut self) {
        if self.model_steps == 0 || self.saw_tool_result {
            self.model_steps += 1;
            self.saw_tool_result = false;
        }
    }

    fn item(&mut self, done: bool, it: ExecItem, raw: &[u8]) -> Vec<Event> {
        match it.kind.as_str() {
            "agent_message" => {
                self.note_model_output();
                if !done {
                    return self.agent_message_snapshot(&it.id, &it.text);
                }
                self.reply = ReplyScanner::new();
                self.reply_item_id.clear();
                self.reply_offset = 0;
                self.activity.reset();
                if it.text.trim().is_empty() {
                    return Vec::new();
                }
                self.res.final_text = it.text;
                vec![assistant_event(&self.res.final_text)]
            }
            "command_execution" => {
                self.activity.reset();
                if !done {
                    self.note_model_output();
                    return vec![shell_call_event(&mut self.res.usage, &it.id, &it.command)];
                }
                self.saw_tool_result = true;
                let exit = it.exit_code.unwrap_or(0);
                vec![shell_result_event(
                    &mut self.res.usage,
                    &it.id,
                    &it.aggregated_output,
                    exit,
                    it.status == "failed",
                )]
            }
            "mcp_tool_call" => {
                self.activity.reset();
                let tool = mcp_tool_name(&it.server, &it.tool);
                if !done {
                    self.note_model_output();
                    return vec![mcp_call_event(
                        &mut self.res.usage,
                        &it.id,
                        &tool,
                        it.arguments.unwrap_or(Value::Null),
                    )];
                }
                self.saw_tool_result = true;
                let result = rawjson::field(raw, "result").unwrap_or_default();
                let err = rawjson::field(raw, "error").unwrap_or_default();
                vec![mcp_result_event(
                    &mut self.res.usage,
                    &it.id,
                    &tool,
                    &it.status,
                    result,
                    err,
                )]
            }
            "file_change" => {
                if !done {
                    self.note_model_output();
                    return Vec::new();
                }
                self.saw_tool_result = true;
                self.activity.reset();
                let files = it
                    .changes
                    .iter()
                    .map(|c| format!("{} {}", c.kind, c.path))
                    .collect();
                vec![patch_event(&mut self.res.usage, &it.id, files, &it.status)]
            }
            "web_search" if done => {
                self.note_model_output();
                self.saw_tool_result = true;
                self.activity.reset();
                vec![web_search_event(&mut self.res.usage, &it.id, &it.query)]
            }
            "reasoning" => {
                self.note_model_output();
                if !done {
                    return self.activity.thinking_text(&it.text);
                }
                self.activity.reset();
                thinking_event(&it.text).into_iter().collect()
            }
            "error" if done => vec![error_event(&it.message)],
            // Codex's own plan, sent whole on every change.
            "todo_list" => vec![plan_event("codex", &codex_plan(&it.items))],
            _ => Vec::new(),
        }
    }

    /// Exec reports a streaming reply as whole-text snapshots; only the new
    /// suffix is scanned for rich blocks.
    fn agent_message_snapshot(&mut self, id: &str, text: &str) -> Vec<Event> {
        if !id.is_empty() && id != self.reply_item_id {
            self.reply = ReplyScanner::new();
            self.reply_item_id = id.to_string();
            self.reply_offset = 0;
            self.activity.reset_text();
        }
        let mut out = Vec::new();
        if text.len() > self.reply_offset {
            // A snapshot that splits a character (never seen from Codex) is
            // scanned from the next boundary instead of panicking.
            let delta = text.get(self.reply_offset..).unwrap_or("");
            self.reply_offset = text.len();
            let blocks = self.reply.feed(delta);
            if !blocks.is_empty() {
                self.activity.touch();
                out.extend(blocks);
            }
        }
        if !self.reply.in_fence() {
            out.extend(self.activity.text_snapshot(text));
        } else if out.is_empty() {
            out.extend(self.activity.heartbeat_if_due(ActivityPhase::WritingReply));
        }
        out
    }
}
