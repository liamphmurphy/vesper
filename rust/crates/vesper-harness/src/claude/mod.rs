//! Claude Code: runs
//! `claude -p --output-format stream-json` (checked against Claude Code
//! 2.1.316). Instructions come from AGENTS.md, MCP from a generated
//! `--mcp-config`, tool rules from scopes. Headless turns authorize tools
//! through a PreToolUse command hook (see `core::tool_hook`); stdio sessions
//! answer the CLI's `hook_callback` / `can_use_tool` control requests
//! in-process (see `session`).

mod session;

use std::collections::BTreeMap;

use base64::Engine;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use crate::agentdef::{self, HARNESS_CLAUDE_CODE, Mode, OPTION_NO_MCP, OPTION_NO_TOOLS};
use crate::core::{
    ActivityPhase, ActivityTracker, DEFAULT_MODEL_TOOL_OUTPUT_BYTES, Event, EventBody, Harness,
    HarnessCapabilities, HarnessError, ImageInputSupport, InlineImage, Invocation, Parser,
    PolicyHook, ReplyScanner, SteerMode, TOOL_HOOK_PATH, TOOL_WEB_SEARCH, ToolCallEvent,
    ToolResultEvent, Turn, TurnResult, Usage, UsageEvent, VESPER_MCP_SERVER, Workspace,
    anthropic_model, claude_tool_name, clip, hook_environment, hook_files, scope_denied,
    search_result_links, thinking_event, usage_limit,
};
use crate::gocompat::null_default;
use crate::session::{PersistentSessionHarness, SessionHarness, StrCallback};
use crate::skills::skill_files_for;

/// Runs the claude CLI. `baseline` is the previous turn's usage in the same
/// session: a resumed session reports `total_cost_usd` for the whole
/// session, so the turn's cost is the difference.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeCode {
    pub baseline: Usage,
}

/// Keeps the CLI from sending anything beyond the model requests themselves
/// (names checked against Claude Code 2.1.316). Vesper owns memory, so the
/// CLI's own auto-memory is off too: it would be a second, unsynced store
/// inside the workspace. These are set one by one rather than via
/// CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC, which would also stop the
/// autoupdater of a local runner's shared install.
const CLAUDE_PRIVACY_ENV: [(&str, &str); 5] = [
    ("DISABLE_TELEMETRY", "1"),       // Statsig usage metrics
    ("DISABLE_ERROR_REPORTING", "1"), // Sentry error reports
    ("DISABLE_BUG_COMMAND", "1"),     // /bug transcript uploads
    ("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
];

/// One `--mcp-config` server entry.
struct McpEntry {
    url: String,
    /// The bearer token for servers reached through Vesper; external servers
    /// get no headers.
    bearer: Option<String>,
}

fn config_path(tag: &str, base: &str) -> String {
    if tag.is_empty() {
        format!(".vesper-run/{base}")
    } else {
        format!(".vesper-run/{tag}-{base}")
    }
}

fn option_on(t: &Turn, key: &str) -> bool {
    t.spec.harness_options.get(key).is_some_and(|v| v == "true")
}

fn option<'a>(t: &'a Turn, key: &str) -> &'a str {
    t.spec.harness_options.get(key).map_or("", String::as_str)
}

struct ClaudeConfig {
    env: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    allow: Vec<String>,
    deny: Vec<String>,
    mode: String,
    no_tools: bool,
    mcp_file: String,
    settings_file: String,
    input_file: String,
}

/// The env, files and tool rules a turn shares between the headless and the
/// stdio-session invocations. `command_hook` adds the PreToolUse command
/// hook; sessions answer hook callbacks in-process instead.
fn build_config(
    ws: &Workspace,
    t: &Turn,
    command_hook: bool,
) -> Result<ClaudeConfig, HarnessError> {
    let spec = &t.spec;
    let mut env = if command_hook {
        hook_environment(ws)?
    } else {
        BTreeMap::new()
    };
    let no_tools = option_on(t, OPTION_NO_TOOLS);
    let no_mcp = no_tools || option_on(t, OPTION_NO_MCP);
    if !no_mcp && !ws.token_env.is_empty() && !ws.token.is_empty() {
        env.insert(ws.token_env.clone(), ws.token.clone());
    }
    for (k, v) in CLAUDE_PRIVACY_ENV {
        env.insert(k.to_string(), v.to_string());
    }
    // Cap Bash output fed back into Claude Code's context window (default is
    // 30,000 chars) so verbose build/test logs don't bloat long coding turns.
    env.insert(
        "BASH_MAX_OUTPUT_LENGTH".into(),
        DEFAULT_MODEL_TOOL_OUTPUT_BYTES.to_string(),
    );
    let mut servers: BTreeMap<String, McpEntry> = BTreeMap::new();
    if !no_mcp {
        // Claude Code reads its MCP tool-call timeout only from the environment.
        let timeout = agentdef::caps_of(HARNESS_CLAUDE_CODE).mcp_tool_timeout_sec * 1000;
        env.insert("MCP_TOOL_TIMEOUT".into(), timeout.to_string());
        // Newer Claude Code also aborts a tool that sends nothing for 300s.
        // run_subagents and run_pr_gates wait silently for minutes, so the
        // idle limit must match the overall one.
        env.insert(
            "CLAUDE_CODE_MCP_TOOL_IDLE_TIMEOUT".into(),
            timeout.to_string(),
        );
        // The run token is written into the (git-excluded) config; it's
        // revoked when the run ends.
        let vesper = || Some(format!("Bearer {}", ws.token));
        servers.insert(
            VESPER_MCP_SERVER.to_string(),
            McpEntry {
                url: ws.mcp_url.clone(),
                bearer: vesper(),
            },
        );
        for m in &spec.mcp_servers {
            let entry = if m.connector {
                McpEntry {
                    url: format!("{}/connectors/{}", ws.mcp_url, m.name),
                    bearer: vesper(),
                }
            } else {
                McpEntry {
                    url: m.url.clone(),
                    bearer: None,
                }
            };
            servers.insert(m.name.clone(), entry);
        }
    }

    // "readonly" (planning runs) is enforced by the tool allow/deny lists
    // below. It must not use Claude's own "plan" permission mode: that mode
    // withholds approval for MCP tools, so propose_tickets is denied headless.
    let readonly = option_on(t, "readonly");
    let mut mode = option(t, "permission_mode").to_string();
    if mode.is_empty() || mode == "plan" {
        mode = if readonly { "default" } else { "acceptEdits" }.to_string();
    }
    let strs = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let mut allow: Vec<String> = Vec::new();
    if !no_tools {
        allow = strs(&[
            "Read",
            "Edit",
            "Write",
            "Glob",
            "Grep",
            "TodoWrite",
            "TaskCreate",
            "TaskUpdate",
            "Skill",
            "ToolSearch",
        ]);
    }
    if !no_mcp {
        allow.insert(0, format!("mcp__{VESPER_MCP_SERVER}"));
        allow.extend(spec.mcp_servers.iter().map(|m| format!("mcp__{}", m.name)));
    }
    // Shell access backs tests and git; it's granted when either scope is.
    let shell = !no_tools
        && ["tests:run", "repo:write", "repo:read"]
            .iter()
            .any(|s| spec.mode(s) != Mode::Denied);
    if shell {
        allow.push("Bash".into());
    }
    // Web tools need web:read; requires_approval goes through the policy hook.
    let web_read = spec.mode("web:read") != Mode::Denied;
    if !no_tools && web_read {
        allow.extend(strs(&["WebFetch", "WebSearch"]));
    }
    let mut deny: Vec<String> = Vec::new();
    if readonly && !no_tools {
        allow = strs(&["Read", "Glob", "Grep", "ToolSearch"]);
        if !no_mcp {
            allow.insert(0, format!("mcp__{VESPER_MCP_SERVER}"));
            allow.extend(
                spec.mcp_servers
                    .iter()
                    .filter(|m| m.connector)
                    .map(|m| format!("mcp__{}", m.name)),
            );
        }
        // The web tools are handled below: a denied tool beats an allowed one.
        deny.extend(strs(&["Edit", "Write", "NotebookEdit"]));
        // A Plan turn whose writes the node holds keeps its shell.
        if shell && option_on(t, agentdef::OPTION_PLAN_SHELL) {
            allow.push("Bash".into());
        } else {
            deny.push("Bash".into());
        }
    }
    // The assistant's web_search option grants web tools even to read-only
    // chat; otherwise read-only runs never get the web.
    if !no_tools {
        if option_on(t, agentdef::OPTION_WEB_SEARCH) {
            allow.extend(strs(&["WebSearch", "WebFetch"]));
        } else if readonly || !web_read {
            deny.extend(strs(&["WebSearch", "WebFetch"]));
        }
        if scope_denied(spec, "repo:write") {
            deny.extend(strs(&["Bash(git push:*)", "Bash(gh pr create:*)"]));
        }
        // A read dir's `.vesper-run` holds its own run's private files (its
        // MCP config carries that run's bearer token), so the file tools
        // never open it. `//` marks an absolute path in Claude's rules.
        for dir in &ws.read_dirs {
            deny.push(format!(
                "Read(/{}/.vesper-run/**)",
                dir.trim_end_matches('/')
            ));
        }
    }

    let mcp_file = config_path(&t.config_tag, "mcp.json");
    let settings_file = config_path(&t.config_tag, "claude-settings.json");
    let input_file = config_path(&t.config_tag, "claude-input.jsonl");

    let mut files = skill_files_for(&spec.skills, HARNESS_CLAUDE_CODE);
    files.insert(mcp_file.clone(), mcp_config(&servers)?);
    if command_hook {
        files.extend(hook_files(ws, TOOL_HOOK_PATH, PolicyHook::Check));
        let command = env
            .get("VESPER_POLICY_HOOK_COMMAND")
            .map_or("", String::as_str);
        let settings = json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
            {"type": "command", "command": command, "timeout": ws.policy_hook_timeout(20)}
        ]}]}});
        files.insert(settings_file.clone(), serde_json::to_vec(&settings)?);
    } else {
        files.insert(settings_file.clone(), b"{}".to_vec());
    }
    Ok(ClaudeConfig {
        env,
        files,
        allow,
        deny,
        mode,
        no_tools,
        mcp_file,
        settings_file,
        input_file,
    })
}

/// The `--mcp-config` document: servers sorted by name with each server's
/// HTTP endpoint and optional bearer header.
fn mcp_config(servers: &BTreeMap<String, McpEntry>) -> Result<Vec<u8>, HarnessError> {
    let mut entries = serde_json::Map::new();
    for (name, e) in servers {
        let mut obj = serde_json::Map::new();
        obj.insert("type".into(), Value::from("http"));
        obj.insert("url".into(), Value::from(e.url.as_str()));
        if let Some(bearer) = &e.bearer {
            obj.insert("headers".into(), json!({"Authorization": bearer}));
        }
        entries.insert(name.clone(), Value::Object(obj));
    }
    Ok(serde_json::to_vec_pretty(&json!({"mcpServers": entries}))?)
}

/// The flags both invocations end with: extra readable directories, tool
/// rules, partial messages, resume, appended instructions and effort.
fn append_common_flags(argv: &mut Vec<String>, ws: &Workspace, c: &ClaudeConfig, t: &Turn) {
    // Read dirs (an aside's view of its parent's checkout) widen what the file
    // tools may open; a read-only turn's deny rules still refuse every edit.
    // One flag per directory: `--add-dir` is variadic and would otherwise eat
    // whatever follows it.
    for dir in &ws.read_dirs {
        argv.push(format!("--add-dir={dir}"));
    }
    if !c.allow.is_empty() {
        argv.extend(["--allowedTools".to_string(), c.allow.join(",")]);
    }
    if !c.deny.is_empty() {
        argv.extend(["--disallowedTools".to_string(), c.deny.join(",")]);
    }
    if c.no_tools {
        argv.extend(["--tools".to_string(), String::new()]);
    } else {
        // Lets the chat see rich blocks being written; messages still arrive whole.
        argv.push("--include-partial-messages".into());
    }
    if !t.session_id.is_empty() {
        argv.extend(["--resume".to_string(), t.session_id.clone()]);
    }
    if !t.system_append.is_empty() {
        argv.extend([
            "--append-system-prompt".to_string(),
            t.system_append.clone(),
        ]);
    }
    // The flag, not settings: it takes every level (settings files refuse max)
    // and applies per invocation, so a chat can change it between turns.
    let effort = option(t, "effort");
    if !effort.is_empty() {
        argv.extend(["--effort".to_string(), effort.to_string()]);
    }
}

fn args(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// Appends `--model <id>` unless `model` is blank: Claude Code rejects
/// `--model ""`, and leaving the flag out means its own default, as the other
/// harnesses do (a goal verifier with no model set relies on that).
fn push_model_flag(argv: &mut Vec<String>, model: &str) {
    if !model.trim().is_empty() {
        argv.extend(["--model".to_string(), anthropic_model(model)]);
    }
}

impl ClaudeCode {
    /// The command, env and files for driving Claude Code over its
    /// bidirectional stream-json stdio protocol.
    fn stdio_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        let c = build_config(ws, t, false)?;
        let mut argv = args(&[
            "claude",
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-prompt-tool",
            "stdio",
        ]);
        push_model_flag(&mut argv, &t.spec.model);
        argv.extend(["--mcp-config".to_string(), c.mcp_file.clone()]);
        argv.push("--strict-mcp-config".into());
        argv.extend(["--permission-mode".to_string(), c.mode.clone()]);
        argv.extend(["--settings".to_string(), c.settings_file.clone()]);
        // Skip the host's user settings: on the fake runner HOME is the
        // host's, and a user-level "agent", plugins or permissions would
        // replace this run's tools and prompt. Login isn't a setting source.
        argv.extend(args(&["--setting-sources", "project,local"]));
        append_common_flags(&mut argv, ws, &c, t);
        // Stdio sessions deliver text through on_text_delta even when a
        // conversational turn deliberately exposes no tools.
        if c.no_tools {
            argv.push("--include-partial-messages".into());
        }
        Ok(Invocation {
            argv,
            env: c.env,
            files: c.files,
        })
    }
}

impl Harness for ClaudeCode {
    fn name(&self) -> &'static str {
        HARNESS_CLAUDE_CODE
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            sessions: true,
            persistent_sessions: true,
            // `set_model` and `apply_flag_settings` control requests.
            live_selection: true,
            restores_session: true,
            steer_mode: SteerMode::Push,
            images: ImageInputSupport::InlineBytes,
            reports_context_tokens: true,
            loads_workspace_rules: false,
            gates_shell_at_launch: true,
            cli: Some("claude"),
        }
    }

    fn invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        let mut c = build_config(ws, t, true)?;
        let mut argv = args(&["claude", "-p"]);
        argv.push(t.prompt.clone());
        argv.extend(args(&["--output-format", "stream-json", "--verbose"]));
        push_model_flag(&mut argv, &t.spec.model);
        argv.extend(["--mcp-config".to_string(), c.mcp_file.clone()]);
        argv.push("--strict-mcp-config".into());
        argv.extend(["--permission-mode".to_string(), c.mode.clone()]);
        // Nobody answers prompts headless: anything not allowed is denied
        // and the agent is told to use request_approval.
        argv.extend(args(&["--permission-prompts", "none"]));
        argv.extend(["--settings".to_string(), c.settings_file.clone()]);
        // Skip the host's user settings (see `stdio_invocation`).
        argv.extend(args(&["--setting-sources", "project,local"]));
        append_common_flags(&mut argv, ws, &c, t);
        let inline = t.inline_images();
        if !inline.is_empty() {
            let mut input = serde_json::to_vec(&user_message(&t.prompt, &inline))?;
            input.push(b'\n');
            c.files.insert(c.input_file.clone(), input);
            // Images need the stream-json message form, read from stdin
            // (checked against claude 2.1.311), so the prompt moves out of
            // the arguments.
            let mut wrapped = vec![
                "sh".to_string(),
                "-c".to_string(),
                format!("exec \"$@\" < {}", c.input_file),
                "vesper-claude-input".to_string(),
            ];
            wrapped.extend(argv[..2].iter().cloned());
            wrapped.extend(argv[3..].iter().cloned());
            wrapped.extend(args(&["--input-format", "stream-json"]));
            argv = wrapped;
        }
        Ok(Invocation {
            argv,
            env: c.env,
            files: c.files,
        })
    }

    fn new_parser(&self, _model: &str) -> Box<dyn Parser + Send> {
        Box::new(ClaudeParser::new(self.baseline.clone()))
    }

    fn as_session(&self) -> Option<&dyn SessionHarness> {
        Some(self)
    }

    fn as_persistent(&self) -> Option<&dyn PersistentSessionHarness> {
        Some(self)
    }
}

/// One user message: the plain prompt, or a text block followed by the
/// images as base64 content blocks.
pub(crate) fn user_message(prompt: &str, images: &[&InlineImage]) -> Value {
    if images.is_empty() {
        return json!({"type": "user", "message": {"role": "user", "content": prompt}});
    }
    let mut content = vec![json!({"type": "text", "text": prompt})];
    for im in images {
        content.push(json!({"type": "image", "source": {
            "type": "base64",
            "media_type": im.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&im.data),
        }}));
    }
    json!({"type": "user", "message": {"role": "user", "content": content}})
}

// ---- stream-json parsing ----
//
// The wire structs are strict: a field of the wrong type fails the whole
// decode (so the line is skipped), while `null`
// decodes to the zero value and unknown fields are ignored.

/// Keeps a field's raw JSON: `None` when absent,
/// `Some(Value::Null)` for an explicit null.
fn raw<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Decodes a struct from raw JSON: `null` is the zero value,
/// anything that isn't the struct's shape is an error (`None`).
fn go_unmarshal<T: serde::de::DeserializeOwned + Default>(raw: Option<&Value>) -> Option<T> {
    match raw? {
        Value::Null => Some(T::default()),
        v => T::deserialize(v).ok(),
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Line {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    error: String,
    #[serde(deserialize_with = "null_default")]
    subtype: String,
    #[serde(deserialize_with = "null_default")]
    session_id: String,
    #[serde(deserialize_with = "null_default")]
    model: String,
    #[serde(deserialize_with = "raw")]
    message: Option<Value>,
    /// stream_event: a piece of the message being written.
    #[serde(deserialize_with = "raw")]
    event: Option<Value>,
    /// Set on a sub agent's lines; `None` is the main agent.
    parent_tool_use_id: Option<String>,
    /// An assistant message the CLI wrote itself to report a failed API
    /// call (model `<synthetic>`), never the model's reply.
    #[serde(deserialize_with = "null_default")]
    is_api_error_message: bool,
    // result
    #[serde(deserialize_with = "null_default")]
    is_error: bool,
    #[serde(deserialize_with = "null_default")]
    result: String,
    total_cost_usd: Option<f64>,
    #[serde(deserialize_with = "null_default")]
    num_turns: i64,
    #[serde(deserialize_with = "null_default")]
    duration_ms: i64,
    #[serde(deserialize_with = "null_default")]
    terminal_reason: String,
    usage: Option<WireUsage>,
    #[serde(deserialize_with = "null_default")]
    permission_denials: Vec<Value>,
    #[serde(deserialize_with = "null_default")]
    mcp_servers: Vec<Option<McpStatus>>,
    // rate_limit_event
    #[serde(deserialize_with = "raw")]
    rate_limit_info: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct McpStatus {
    #[serde(deserialize_with = "null_default")]
    name: String,
    #[serde(deserialize_with = "null_default")]
    status: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct WireUsage {
    #[serde(deserialize_with = "null_default")]
    input_tokens: i64,
    #[serde(deserialize_with = "null_default")]
    output_tokens: i64,
    /// Absent means the CLI didn't report cache reads, not zero hits.
    cache_read_input_tokens: Option<i64>,
    #[serde(deserialize_with = "null_default")]
    cache_creation_input_tokens: i64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Message {
    #[serde(deserialize_with = "null_default")]
    content: Vec<Option<Block>>,
    usage: Option<WireUsage>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Block {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    text: String,
    #[serde(deserialize_with = "null_default")]
    thinking: String,
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(deserialize_with = "null_default")]
    name: String,
    #[serde(deserialize_with = "raw")]
    input: Option<Value>,
    #[serde(deserialize_with = "null_default")]
    tool_use_id: String,
    #[serde(deserialize_with = "raw")]
    content: Option<Value>,
    #[serde(deserialize_with = "null_default")]
    is_error: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StreamEvent {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    content_block: TypeOnly,
    #[serde(deserialize_with = "null_default")]
    delta: Delta,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TypeOnly {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Delta {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    text: String,
    #[serde(deserialize_with = "null_default")]
    thinking: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchInput {
    #[serde(deserialize_with = "null_default")]
    query: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Denial {
    #[serde(deserialize_with = "null_default")]
    tool_name: String,
    #[serde(deserialize_with = "null_default")]
    tool_use_id: String,
    #[serde(deserialize_with = "raw")]
    tool_input: Option<Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TextPart {
    #[serde(rename = "type", deserialize_with = "null_default")]
    kind: String,
    #[serde(deserialize_with = "null_default")]
    text: String,
}

/// Reads Claude Code's stream-json output, one line at a time.
pub struct ClaudeParser {
    res: TurnResult,
    /// tool_use id → name.
    tools: BTreeMap<String, String>,
    /// WebSearch tool_use id → first-seen query.
    search_queries: BTreeMap<String, String>,
    baseline: Usage,
    reply: ReplyScanner,
    activity: ActivityTracker,
    on_text_delta: Option<StrCallback>,
    /// The CLI reported `authentication_failed`: its login or key was
    /// rejected, and no retry will help until the person signs in again.
    signed_out: bool,
}

impl ClaudeParser {
    pub fn new(baseline: Usage) -> ClaudeParser {
        ClaudeParser {
            res: TurnResult::default(),
            tools: BTreeMap::new(),
            search_queries: BTreeMap::new(),
            baseline,
            reply: ReplyScanner::new(),
            activity: ActivityTracker::new(),
            on_text_delta: None,
            signed_out: false,
        }
    }

    /// Streams the main agent's reply text to `f` as it's written.
    pub fn with_text_delta(mut self, f: Option<StrCallback>) -> ClaudeParser {
        self.on_text_delta = f;
        self
    }

    /// The result so far, without cloning it (sessions check it per line).
    pub fn result_ref(&self) -> &TurnResult {
        &self.res
    }

    fn stream_event(&mut self, l: &Line) -> Vec<Event> {
        if l.parent_tool_use_id.is_some() {
            return Vec::new();
        }
        let Some(ev) = go_unmarshal::<StreamEvent>(l.event.as_ref()) else {
            return Vec::new();
        };
        match ev.kind.as_str() {
            "content_block_start" => match ev.content_block.kind.as_str() {
                "thinking" => return self.activity.thinking_start(),
                "tool_use" => self.activity.tool_input_start_now(),
                _ => {
                    self.reply = ReplyScanner::new();
                    self.activity.reset_text();
                }
            },
            "content_block_delta" => match ev.delta.kind.as_str() {
                "thinking_delta" => return self.activity.thinking_delta(&ev.delta.thinking),
                "text_delta" => {
                    let text = &ev.delta.text;
                    if let Some(f) = &self.on_text_delta
                        && !text.is_empty()
                    {
                        f(text);
                    }
                    let mut out = self.reply.feed(text);
                    if !out.is_empty() {
                        self.activity.touch();
                    }
                    if !self.reply.in_fence() {
                        out.extend(self.activity.text_delta(text));
                    } else if out.is_empty() {
                        out.extend(self.activity.heartbeat_if_due(ActivityPhase::WritingReply));
                    }
                    return out;
                }
                "input_json_delta" => return self.activity.tool_input_delta(),
                _ => {}
            },
            _ => {}
        }
        Vec::new()
    }

    fn system(&mut self, l: &Line) -> Vec<Event> {
        if l.subtype != "init" {
            return Vec::new();
        }
        let started = EventBody::HarnessStarted {
            harness: HARNESS_CLAUDE_CODE.into(),
            model: l.model.clone(),
            session_id: l.session_id.clone(),
        }
        .into();
        let failed = l
            .mcp_servers
            .iter()
            .map(|m| {
                m.as_ref()
                    .map_or(("", ""), |m| (&m.name[..], &m.status[..]))
            })
            .find(|(_, status)| *status != "connected");
        match failed {
            Some((name, status)) => vec![
                started,
                EventBody::Error {
                    message: format!("MCP server {name} is {status}"),
                }
                .into(),
            ],
            None => vec![started],
        }
    }

    fn message(&mut self, l: &Line) -> Vec<Event> {
        let assistant = l.kind == "assistant";
        let sub = l.parent_tool_use_id.is_some(); // a sub agent's message, on the main stream
        if assistant && l.is_api_error_message {
            // The same text ends the turn as its error (the result line), so
            // posting it as the reply too showed the failure twice. Keep it
            // as the error in case no result line follows.
            if !sub {
                let text = go_unmarshal::<Message>(l.message.as_ref())
                    .into_iter()
                    .flat_map(|m| m.content.into_iter().flatten())
                    .filter(|b| b.kind == "text")
                    .map(|b| b.text)
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.trim().is_empty() {
                    self.res.is_error = true;
                    self.res.error = self.error_text(&text);
                }
            }
            return Vec::new();
        }
        let Some(msg) = go_unmarshal::<Message>(l.message.as_ref()) else {
            // User (and some assistant) messages can be a plain string.
            if let Some(Value::Object(m)) = &l.message
                && let Some(Value::String(s)) = m.get("content")
                && !s.is_empty()
                && assistant
                && !sub
            {
                self.res.final_text = s.clone();
                return vec![
                    EventBody::AssistantMessage {
                        text: s.clone(),
                        delta: None,
                        streaming: false,
                    }
                    .into(),
                ];
            }
            return Vec::new();
        };
        // This request's prompt size, stamped on its tool calls; only the
        // main agent's counts.
        let mut req_context = 0;
        if assistant
            && !sub
            && let Some(u) = &msg.usage
        {
            let n = u.input_tokens
                + u.cache_read_input_tokens.unwrap_or(0)
                + u.cache_creation_input_tokens;
            if n > 0 {
                self.res.usage.context_tokens = n;
                req_context = n;
            }
        }
        let mut out = Vec::new();
        for bl in msg.content.into_iter().flatten() {
            match bl.kind.as_str() {
                "text" => {
                    // A sub agent's text is its report to the main agent,
                    // which arrives as the Agent tool's result: never the reply.
                    if assistant && !sub && !bl.text.trim().is_empty() {
                        self.activity.reset();
                        out.push(
                            EventBody::AssistantMessage {
                                text: bl.text.clone(),
                                delta: None,
                                streaming: false,
                            }
                            .into(),
                        );
                        self.res.final_text = bl.text;
                    }
                }
                "thinking" => {
                    // Kept for the Activity tab; never the reply. Redacted or
                    // summarised-away thinking arrives empty and is skipped.
                    if let Some(ev) = thinking_event(&bl.thinking)
                        && assistant
                        && !sub
                    {
                        out.push(ev);
                    }
                }
                "tool_use" => out.push(self.tool_use(bl, sub, req_context)),
                "tool_result" => out.push(self.tool_result(bl, sub)),
                _ => {}
            }
        }
        out
    }

    fn tool_use(&mut self, bl: Block, sub: bool, req_context: i64) -> Event {
        let name = claude_tool_name(&bl.name).to_string();
        self.tools.insert(bl.id.clone(), name.clone());
        // The first query per id sticks, so a repeated id can't swap the
        // query its result's links are checked against.
        if name == TOOL_WEB_SEARCH
            && !self.search_queries.contains_key(&bl.id)
            && let Some(q) = go_unmarshal::<SearchInput>(bl.input.as_ref())
        {
            self.search_queries.insert(bl.id.clone(), q.query);
        }
        let context_tokens = if sub {
            self.res.usage.subagent_tool_calls += 1;
            None
        } else {
            self.activity.reset();
            self.res.usage.tool_calls += 1;
            // Per-call context growth, for run analysis.
            (req_context > 0).then_some(req_context)
        };
        EventBody::ToolCall(ToolCallEvent {
            id: bl.id,
            tool: name,
            input: bl.input.unwrap_or(Value::Null),
            status: None,
            subagent: sub,
            context_tokens,
            denied_by_harness: false,
        })
        .into()
    }

    fn tool_result(&mut self, bl: Block, sub: bool) -> Event {
        let text = block_text(bl.content.as_ref());
        let tool = self.tools.get(&bl.tool_use_id).cloned().unwrap_or_default();
        // Parse WebSearch links before the 4,000-character clip so links past
        // the cut remain fetchable while failing closed on the recorded query.
        let links = if tool == TOOL_WEB_SEARCH
            && !bl.is_error
            && let Some(query) = self.search_queries.get(&bl.tool_use_id)
        {
            search_result_links(query, &text)
        } else {
            Vec::new()
        };
        if !sub {
            self.activity.reset();
            self.res.usage.add_tool_output(&tool, text.len() as i64);
        }
        EventBody::ToolResult(ToolResultEvent {
            id: bl.tool_use_id,
            tool,
            is_error: bl.is_error,
            output: clip(&text, 4000),
            exit_code: None,
            links,
            subagent: sub,
        })
        .into()
    }

    /// What the person reads for a failed turn: the CLI's own words, plus
    /// what to do when the login was rejected. Host runs use the runner
    /// machine's own `claude` login; microVM runs use the one in Settings.
    fn error_text(&self, detail: &str) -> String {
        if self.signed_out {
            format!(
                "Claude Code is signed out ({detail}). Sign in again in Settings → \
                 Credentials & API Secrets for microVM runs, or run `claude` and sign in \
                 on the runner's machine for host runs."
            )
        } else {
            detail.to_string()
        }
    }

    fn result_line(&mut self, l: Line) -> Vec<Event> {
        self.res.is_error = l.is_error;
        if !l.result.is_empty() && !l.is_error {
            self.res.final_text = l.result.clone();
        }
        if l.is_error {
            let detail = if l.result.is_empty() {
                &l.terminal_reason
            } else {
                &l.result
            };
            self.res.error = self.error_text(detail);
        }
        let u = &mut self.res.usage;
        if let Some(wu) = &l.usage {
            let cached = wu.cache_read_input_tokens.unwrap_or(0);
            u.input_tokens = wu.input_tokens + wu.cache_creation_input_tokens + cached;
            u.cached_tokens = cached;
            if wu.cache_read_input_tokens.is_some() && cached >= 0 && cached <= u.input_tokens {
                u.cache_reported_input_tokens = u.input_tokens;
            }
            u.output_tokens = wu.output_tokens;
        }
        u.cost_source = "unknown".into();
        let cost_usd = if let Some(total) = l.total_cost_usd {
            // Token counts are per process, but total_cost_usd covers the
            // whole session, earlier resumed turns included.
            let mut base = self.baseline.session_cost_usd;
            if self.baseline.session_id != self.res.session_id || total < base {
                base = 0.0;
            }
            u.cost_usd = total - base;
            u.cost_source = "harness".into();
            u.session_id = self.res.session_id.clone();
            u.session_cost_usd = total;
            Some(u.cost_usd)
        } else {
            None
        };
        let mut out = vec![
            EventBody::Usage(UsageEvent {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cached_tokens: Some(u.cached_tokens),
                cache_reported_input_tokens: Some(u.cache_reported_input_tokens),
                cost_usd,
                emit_null_cost: true,
                cost_source: u.cost_source.clone(),
                cost_known: l.total_cost_usd.is_some(),
                num_turns: Some(l.num_turns),
                duration_ms: Some(l.duration_ms),
            })
            .into(),
        ];
        for d in &l.permission_denials {
            if let Some(den) = go_unmarshal::<Denial>(Some(d)) {
                out.push(
                    EventBody::ToolCall(ToolCallEvent {
                        id: den.tool_use_id,
                        tool: den.tool_name,
                        input: den.tool_input.unwrap_or(Value::Null),
                        status: None,
                        subagent: false,
                        context_tokens: None,
                        denied_by_harness: true,
                    })
                    .into(),
                );
            }
        }
        if l.is_error {
            out.push(
                EventBody::Error {
                    message: self.res.error.clone(),
                }
                .into(),
            );
        }
        out
    }
}

impl Parser for ClaudeParser {
    fn line(&mut self, b: &[u8]) -> Vec<Event> {
        // stderr noise or a partial line; the raw log keeps it.
        let Ok(l) = serde_json::from_slice::<Line>(b) else {
            return Vec::new();
        };
        if l.kind.is_empty() {
            return Vec::new();
        }
        if !l.session_id.is_empty() {
            self.res.session_id = l.session_id.clone();
        }
        if l.error == "authentication_failed" {
            self.signed_out = true;
        }
        if usage_limit(&l.error)
            || (l.kind == "result"
                && l.is_error
                && usage_limit(&format!("{} {}", l.result, l.terminal_reason)))
        {
            self.res.usage_limited = true;
        }
        match l.kind.as_str() {
            "rate_limit_event" => {
                if let Some(info) = l.rate_limit_info
                    && !info.is_null()
                {
                    self.res.rate_limits.push(info);
                }
                Vec::new()
            }
            "stream_event" => self.stream_event(&l),
            "system" => self.system(&l),
            "assistant" | "user" => self.message(&l),
            "result" => self.result_line(l),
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

/// Flattens a tool_result's content: a string, or its text blocks joined by
/// newlines. Anything else is kept as JSON.
fn block_text(raw: Option<&Value>) -> String {
    match raw {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v @ Value::Array(_)) => match Vec::<Option<TextPart>>::deserialize(v) {
            Ok(parts) => parts
                .into_iter()
                .flatten()
                .filter(|p| p.kind == "text")
                .map(|p| p.text)
                .collect::<Vec<_>>()
                .join("\n"),
            Err(_) => v.to_string(),
        },
        // The CLI writes compact JSON, which re-encoding reproduces except
        // for object key order.
        Some(v) => v.to_string(),
    }
}

#[cfg(test)]
mod tests;
