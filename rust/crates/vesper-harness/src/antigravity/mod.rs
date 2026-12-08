//! The Antigravity (`agy`) adapter, ported from `antigravity.go` and
//! `antigravity_session.go`, plus native replacements for `agy_policy.py` and
//! `agy_launch.py`.
//!
//! A turn runs `agy -p … --output-format stream-json` (or `agy acp --stdio`
//! for sessions). Headless agy authenticates with the saved native login in
//! `$HOME`, reads MCP servers from `~/.gemini/config/mcp_config.json`, and
//! takes turn overrides from `~/.gemini/antigravity-cli/settings.json`; the
//! launcher installs those from `.vesper-run/agy-config.json` just before agy
//! starts. Two layers keep a turn inside its scopes, so a hook that fails to
//! load still fails closed: `settings.permissions.deny` holds what the spec
//! rules out whatever the hook says, and the PreToolUse hook answers
//! `auto_approve` only for what Vesper's policy allows.
//!
//! Deliberate difference from Go (the same one `core::tool_hook` makes): with
//! `Workspace::policy_hook_command` set, the launcher and the hook are the
//! native `vesper-harness agy-launch` and `vesper-harness agy-policy`
//! subcommands, so the turn writes no `.py` files and needs no Python: argv
//! starts with the binary's argv prefix plus `agy-launch` instead of
//! `python3 .vesper-run/agy-launch.py`, and `VESPER_POLICY_HOOK_COMMAND` (also
//! the config's `hook_command`) is `'<binary>' agy-policy`. The native
//! launcher reads its default config from `<cwd>/.vesper-run/agy-config.json`,
//! where the Python one used the script's own directory (the same directory,
//! as turns run in the workspace). With an empty prefix the Go behavior is
//! kept exactly, Python scripts included.

mod hook;
mod launch;
mod ojson;
mod parser;
mod session;

pub use hook::{AGY_STOP_WAIT_DEFAULT_SECS, AgyHookEnv, agy_policy};
pub use launch::{LaunchError, agy_launch_main, prepare_launch};
pub use ojson::{OMap, OValue};
pub use parser::AgyParser;
pub use session::AgyControl;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::agentdef::{
    self, HARNESS_ANTIGRAVITY, OPTION_IMAGE_GENERATION, OPTION_NO_MCP, OPTION_NO_TOOLS,
    OPTION_SUBAGENTS, OPTION_WEB_SEARCH, Resolved,
};
use crate::core::{
    Harness, HarnessError, Invocation, Parser, PolicyHook, PriceTable, Turn, VESPER_MCP_SERVER,
    Workspace, hook_command_environment, hook_environment_at, scope_allowed, shell_quote,
};
use crate::gocompat::go_json_string;
use crate::session::{PersistentSessionHarness, SessionHarness};
use crate::skills::skill_files_for;

/// Go's python launcher, written into the workspace in python mode only.
pub const AGY_LAUNCH_SCRIPT: &[u8] =
    include_bytes!("../../../../../server/internal/harness/agy_launch.py");
/// Go's python policy/Stop hook, written into the workspace in python mode only.
pub const AGY_POLICY_SCRIPT: &[u8] =
    include_bytes!("../../../../../server/internal/harness/agy_policy.py");

pub const AGY_POLICY_PATH: &str = ".vesper-run/agy-policy.py";
pub const AGY_CONFIG_PATH: &str = ".vesper-run/agy-config.json";
pub const AGY_LAUNCH_PATH: &str = ".vesper-run/agy-launch.py";

/// The `vesper-harness` subcommands that replace the two scripts.
pub const AGY_POLICY_SUBCOMMAND: &str = "agy-policy";
pub const AGY_LAUNCH_SUBCOMMAND: &str = "agy-launch";

/// Turns agy's terminal sandbox off for this session only. The container is
/// the boundary, as for Codex. settings.json can't do it alone: agy treats
/// `"enableTerminalSandbox": false` as unset, so a sandbox-on value from
/// another source (an OAuth account's synced preferences) would win; a
/// `--settings` value overrides it. Default agent mode keeps Auto mode's
/// command review out of the way; Vesper's hook decides instead.
pub const AGY_SESSION_SETTINGS: &str = r#"{"enableTerminalSandbox":false,"agentMode":""}"#;

/// The Antigravity adapter.
#[derive(Clone, Debug, Default)]
pub struct Antigravity {
    /// Operator model price overrides; agy reports no cost itself.
    pub prices: PriceTable,
}

fn config_path_for_tag(tag: &str) -> String {
    if tag.is_empty() {
        AGY_CONFIG_PATH.to_string()
    } else {
        format!(".vesper-run/{tag}-agy-config.json")
    }
}

fn policy_path_for_tag(tag: &str) -> String {
    if tag.is_empty() {
        AGY_POLICY_PATH.to_string()
    } else {
        format!(".vesper-run/{tag}-agy-policy.py")
    }
}

fn option_on(spec: &Resolved, key: &str) -> bool {
    spec.option(key) == "true"
}

/// What `build_config` produces for both invocation kinds.
struct ConfigBuild {
    env: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    config_rel: String,
    no_tools: bool,
}

/// The hook environment: Go's python command, or the native subcommand.
fn hook_env(
    ws: &Workspace,
    policy_rel: &str,
    with_urls: bool,
) -> Result<BTreeMap<String, String>, HarnessError> {
    let mut env = if with_urls {
        hook_environment_at(ws, policy_rel, PolicyHook::Check)?
    } else {
        hook_command_environment(ws, policy_rel, PolicyHook::Check)?
    };
    if let Some(bin) = ws.policy_hook_command.first() {
        env.insert("VESPER_POLICY_HOOK_PATH".into(), bin.clone());
        env.insert(
            "VESPER_POLICY_HOOK_COMMAND".into(),
            native_command(ws, AGY_POLICY_SUBCOMMAND),
        );
    }
    Ok(env)
}

/// `'<binary>' … <subcommand>` as a shell command line.
fn native_command(ws: &Workspace, subcommand: &str) -> String {
    let mut parts: Vec<String> = ws
        .policy_hook_command
        .iter()
        .map(|a| shell_quote(a))
        .collect();
    parts.push(subcommand.to_string());
    parts.join(" ")
}

/// The launcher's argv prefix, before `agy`.
fn launcher_argv(ws: &Workspace, tag: &str, config_rel: &str) -> Vec<String> {
    let mut argv = if ws.policy_hook_command.is_empty() {
        vec!["python3".to_string(), AGY_LAUNCH_PATH.to_string()]
    } else {
        let mut a = ws.policy_hook_command.clone();
        a.push(AGY_LAUNCH_SUBCOMMAND.to_string());
        a
    };
    if !tag.is_empty() {
        argv.push("--config".into());
        argv.push(config_rel.to_string());
    }
    argv
}

fn build_config(ws: &Workspace, t: &Turn) -> Result<ConfigBuild, HarnessError> {
    let spec = &t.spec;
    let policy_rel = policy_path_for_tag(&t.config_tag);
    let no_tools = option_on(spec, OPTION_NO_TOOLS);
    let no_mcp = no_tools || option_on(spec, OPTION_NO_MCP);

    // A no-tools turn without an MCP URL has nothing for the hook to call.
    let mut env = hook_env(ws, &policy_rel, !(no_tools && ws.mcp_url.is_empty()))?;
    let mut token_env = String::new();
    if !no_mcp && !ws.token_env.is_empty() && !ws.token.is_empty() {
        token_env = ws.token_env.clone();
        env.insert(ws.token_env.clone(), ws.token.clone());
    }

    let mut servers = serde_json::Map::new();
    let mut allow: Vec<Value> = Vec::new();
    let mut add_server = |servers: &mut serde_json::Map<String, Value>,
                          name: &str,
                          url: &str,
                          bearer: bool,
                          timeout: i64| {
        let mut s = serde_json::Map::new();
        s.insert("serverUrl".into(), Value::from(url));
        if bearer {
            s.insert(
                "headers".into(),
                serde_json::json!({"Authorization": "Bearer {{token}}"}),
            );
        }
        if timeout > 0 {
            s.insert("timeoutSeconds".into(), Value::from(timeout));
        }
        servers.insert(name.to_string(), Value::Object(s));
        // Vesper enforces each of its tools' scopes (and a connector tool's
        // approval) itself; without a rule agy would ask, and headless asks
        // are denied.
        allow.push(Value::from(format!("mcp({name}/*)")));
    };
    let tool_timeout = agentdef::caps_of(HARNESS_ANTIGRAVITY).mcp_tool_timeout_sec;
    if !no_mcp {
        add_server(
            &mut servers,
            VESPER_MCP_SERVER,
            &ws.mcp_url,
            true,
            tool_timeout,
        );
        // agy lists MCP tools lazily (the model reads a schema file before its
        // first call); core tools load up front, plus codegraph tools on
        // coding turns.
        let eager: serde_json::Map<String, Value> = agentdef::eager_tools_for_spec(spec)
            .into_iter()
            .map(|n| (n.to_string(), serde_json::json!({"eager": true})))
            .collect();
        if let Some(Value::Object(s)) = servers.get_mut(VESPER_MCP_SERVER) {
            s.insert("tools".into(), Value::Object(eager));
        }
        for m in &spec.mcp_servers {
            if m.connector {
                let url = format!("{}/connectors/{}", ws.mcp_url, m.name);
                add_server(&mut servers, &m.name, &url, true, tool_timeout);
            } else {
                add_server(&mut servers, &m.name, &m.url, false, 0);
            }
        }
    }

    let mut permissions = serde_json::Map::new();
    permissions.insert("allow".into(), Value::Array(allow));
    permissions.insert("ask".into(), Value::Array(Vec::new()));
    permissions.insert(
        "deny".into(),
        Value::Array(deny_rules(spec).into_iter().map(Value::from).collect()),
    );
    let mut settings = serde_json::Map::new();
    settings.insert("toolPermission".into(), Value::from("request-review"));
    // Default mode; agy 1.5.7+ otherwise defaults to "auto", which forces the
    // terminal sandbox.
    settings.insert("agentMode".into(), Value::from(""));
    // The container is the boundary, as for Codex.
    settings.insert("enableTerminalSandbox".into(), Value::Bool(false));
    settings.insert(
        "trustedWorkspaces".into(),
        Value::Array(vec![Value::from(ws.dir.clone())]),
    );
    settings.insert("permissions".into(), Value::Object(permissions));

    let hook_command = env
        .get("VESPER_POLICY_HOOK_COMMAND")
        .cloned()
        .unwrap_or_default();
    let body = config_json(
        ws.container_sandbox,
        !t.config_tag.is_empty(),
        &token_env,
        &hook_command,
        &Value::Object(settings),
        &Value::Object(servers),
    );

    // agy 1.5.8 lists .agents/skills/*/SKILL.md to the model.
    let mut files = skill_files_for(&spec.skills, HARNESS_ANTIGRAVITY);
    let config_rel = config_path_for_tag(&t.config_tag);
    if ws.policy_hook_command.is_empty() {
        files.insert(policy_rel, AGY_POLICY_SCRIPT.to_vec());
        files.insert(AGY_LAUNCH_PATH.to_string(), AGY_LAUNCH_SCRIPT.to_vec());
    }
    files.insert(config_rel.clone(), body.into_bytes());
    Ok(ConfigBuild {
        env,
        files,
        config_rel,
        no_tools,
    })
}

/// `.vesper-run/agy-config.json` byte for byte as Go's `json.MarshalIndent`
/// of its `agyConfig` struct writes it (field order, `omitempty`, HTML-safe
/// string escapes).
fn config_json(
    install: bool,
    isolated_home: bool,
    token_env: &str,
    hook_command: &str,
    settings: &Value,
    servers: &Value,
) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"install\": {install},\n"));
    if isolated_home {
        out.push_str("  \"isolated_home\": true,\n");
    }
    out.push_str(&format!(
        "  \"token_env\": {},\n",
        go_json_string(token_env)
    ));
    out.push_str(&format!(
        "  \"hook_command\": {},\n",
        go_json_string(hook_command)
    ));
    out.push_str("  \"settings\": ");
    go_indent(&mut out, settings, 1);
    out.push_str(",\n  \"mcp_servers\": ");
    go_indent(&mut out, servers, 1);
    out.push_str("\n}");
    out
}

/// Go's `json.MarshalIndent(v, "", "  ")` of a value built from maps
/// (sorted keys, as `serde_json::Map` keeps them) and slices.
fn go_indent(out: &mut String, v: &Value, depth: usize) {
    let pad = |n: usize| "  ".repeat(n);
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push_str("[\n");
            for (i, item) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(depth + 1));
                go_indent(out, item, depth + 1);
            }
            out.push('\n');
            out.push_str(&pad(depth));
            out.push(']');
        }
        Value::Object(m) if !m.is_empty() => {
            out.push_str("{\n");
            for (i, (k, item)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&pad(depth + 1));
                out.push_str(&go_json_string(k));
                out.push_str(": ");
                go_indent(out, item, depth + 1);
            }
            out.push('\n');
            out.push_str(&pad(depth));
            out.push('}');
        }
        Value::Array(_) => out.push_str("[]"),
        Value::Object(_) => out.push_str("{}"),
        Value::String(s) => out.push_str(&go_json_string(s)),
        other => out.push_str(&other.to_string()),
    }
}

/// The permission rules a spec rules out regardless of the hook. Deny >
/// ask > allow, and deny applies in every mode.
pub fn deny_rules(spec: &Resolved) -> Vec<&'static str> {
    if option_on(spec, OPTION_NO_TOOLS) {
        return vec![
            "command(*)",
            "read_file(*)",
            "write_file(*)",
            "read_url(*)",
            "execute_url(*)",
            "mcp(*)",
        ];
    }
    let mut deny = Vec::new();
    let readonly = option_on(spec, "readonly");
    // agy declares no Grep/Glob/LS tools, so an explorer subagent with
    // repo:read searches via read-only run_command gated by the hook and
    // CheckToolWithSpec instead of a static command(*) deny.
    let explorer_read_only = option_on(spec, OPTION_NO_MCP)
        && spec.option(OPTION_SUBAGENTS) == "false"
        && readonly
        && scope_allowed(spec, "repo:read");
    if !explorer_read_only
        && (readonly || (!scope_allowed(spec, "tests:run") && !scope_allowed(spec, "repo:write")))
    {
        deny.push("command(*)");
    }
    // An image step's generator saves outside the workspace; the hook holds
    // it to the image tool, so a blanket write rule would only break it.
    if !scope_allowed(spec, "repo:write") && !option_on(spec, OPTION_IMAGE_GENERATION) {
        deny.push("write_file(*)");
    }
    if !option_on(spec, OPTION_WEB_SEARCH) && !scope_allowed(spec, "web:read") {
        deny.push("read_url(*)");
        deny.push("execute_url(*)");
    }
    if option_on(spec, OPTION_NO_MCP) {
        deny.push("mcp(*)");
    }
    deny
}

/// Points agy at reference images, which its stream input can't carry (text
/// blocks only): it opens them with its file viewer.
fn image_note(images: &[String]) -> String {
    if images.is_empty() {
        return String::new();
    }
    format!(
        "Reference images (open each with your file viewer): {}",
        images.join(", ")
    )
}

/// The turn's prompt: per-turn instructions first, then the reference-image
/// note unless the turn has no tools to open them with.
fn prompt_text(t: &Turn, no_tools: bool) -> String {
    let mut prompt = t.prompt.clone();
    if !t.system_append.is_empty() {
        prompt = if prompt.is_empty() {
            t.system_append.clone()
        } else {
            format!("{}\n\n{}", t.system_append, prompt)
        };
    }
    if !no_tools {
        let note = image_note(&t.images);
        if !note.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&note);
        }
    }
    prompt
}

/// The model to pass and the effort: a legacy model slug carrying its own
/// effort suffix ("gemini-4-carbon-medium") conflicts with `--effort`.
fn model_and_effort(spec: &Resolved) -> (String, String) {
    let effort = spec.option("effort").to_string();
    let mut model = spec.model.clone();
    if !effort.is_empty()
        && let Some((base, _)) = agentdef::cut_effort_suffix(&spec.model)
    {
        model = base.to_string();
    }
    (model, effort)
}

/// Image-generation turns run over `agy -p --output-format stream-json`
/// instead of `agy acp --stdio`: agy's asynchronous `image-generator`
/// subagent wakes the parent in a follow-up turn carrying the saved image
/// path, which ACP's `session/prompt` doesn't wait for and `agy -p` does.
pub fn uses_stream_json(spec: &Resolved) -> bool {
    option_on(spec, OPTION_IMAGE_GENERATION)
}

impl Antigravity {
    fn stream_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        let b = build_config(ws, t)?;
        let mut argv = launcher_argv(ws, &t.config_tag, &b.config_rel);
        argv.extend([
            "agy".to_string(),
            "-p".to_string(),
            prompt_text(t, b.no_tools),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--settings".to_string(),
            AGY_SESSION_SETTINGS.to_string(),
        ]);
        let (model, effort) = model_and_effort(&t.spec);
        if !model.is_empty() {
            argv.push("--model".into());
            argv.push(model);
        }
        if !effort.is_empty() {
            argv.push("--effort".into());
            argv.push(effort);
        }
        if !t.session_id.is_empty() {
            argv.push("--conversation".into());
            argv.push(t.session_id.clone());
        }
        Ok(Invocation {
            argv,
            env: b.env,
            files: b.files,
        })
    }

    fn acp_invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        if uses_stream_json(&t.spec) {
            return self.stream_invocation(ws, t);
        }
        let mut b = build_config(ws, t)?;
        b.env.insert("VESPER_AGY_ACP".into(), "1".into());
        let mut argv = launcher_argv(ws, &t.config_tag, &b.config_rel);
        argv.extend(["agy", "acp", "--stdio", "--disable-telemetry"].map(String::from));
        Ok(Invocation {
            argv,
            env: b.env,
            files: b.files,
        })
    }
}

impl Harness for Antigravity {
    fn name(&self) -> &'static str {
        HARNESS_ANTIGRAVITY
    }

    fn invocation(&self, ws: &Workspace, turn: &Turn) -> Result<Invocation, HarnessError> {
        self.stream_invocation(ws, turn)
    }

    fn new_parser(&self, model: &str) -> Box<dyn Parser + Send> {
        Box::new(AgyParser::new(model, self.prices.clone()))
    }

    fn as_session(&self) -> Option<&dyn SessionHarness> {
        Some(self)
    }

    fn as_persistent(&self) -> Option<&dyn PersistentSessionHarness> {
        Some(self)
    }
}

// ---------------------------------------------------------------- tool names

static AGY_IMAGE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    // Go's RE2 \s is ASCII-only, so it is spelled out.
    agentdef::re(r#"(/[^\t\n\f\r "'<>`\\]+\.(?:png|jpe?g|webp|gif))"#)
});

static AGY_MCP_NAME: LazyLock<Regex> = LazyLock::new(|| agentdef::re(r"^mcp[_./:-]+(.+)$"));

/// Remembers image files a tool or reply says it saved, for the runner to
/// collect (`TurnResult::images`); the runner only reads them from under
/// agy's own home. At most eight, without repeats.
fn note_images(images: &mut Vec<String>, s: &str) {
    for m in AGY_IMAGE_PATH.find_iter(s).take(8) {
        if images.len() < 8 && !images.iter().any(|i| i == m.as_str()) {
            images.push(m.as_str().to_string());
        }
    }
}

const PATH_KEYS: [&str; 7] = [
    "AbsolutePath",
    "TargetFile",
    "file_path",
    "path",
    "Path",
    "DirectoryPath",
    "SearchPath",
];

/// The first of `keys` whose value is a non-empty string.
fn first_str(args: Option<&OMap>, keys: &[&str]) -> String {
    let Some(args) = args else {
        return String::new();
    };
    keys.iter()
        .find_map(|k| {
            args.get(k)
                .and_then(OValue::as_str)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
        .to_string()
}

/// Renames one of agy's tool calls to the names Claude Code's events and
/// Vesper's policy use, so the activity scenes and CheckTool need no second
/// vocabulary. Unknown tools keep their name (CheckTool then requires
/// tests:run for them). The input keeps member order, as the Python hook
/// sent it; `None` stands for Go's nil map. The parser and the hook share
/// this one mapping (Go kept two copies in sync with a test).
pub fn antigravity_tool(name: &str, args: Option<&OMap>) -> (String, Option<OMap>) {
    let s = |keys: &[&str]| OValue::String(first_str(args, keys));
    // The names agy 1.5.8 declares to the model come first; the others are
    // its internal names (init's tool list), kept in case a step reports one.
    match name {
        "run_command" => {
            let mut out = OMap::from([("command", s(&["CommandLine", "command", "cmd"]))]);
            let desc = first_str(args, &["toolSummary", "description"]);
            if !desc.is_empty() {
                out.insert("description", OValue::String(desc));
            }
            ("Bash".into(), Some(out))
        }
        "read_file" | "view_file" | "view_file_outline" => (
            "Read".into(),
            Some(OMap::from([("file_path", s(&PATH_KEYS))])),
        ),
        "write_file" | "write_to_file" | "create_file" => (
            "Write".into(),
            Some(OMap::from([("file_path", s(&PATH_KEYS))])),
        ),
        "call_mcp_tool" => {
            // Every MCP tool goes through this one: name it as Claude Code
            // would, so the policy governs it as an MCP tool.
            let server = first_str(args, &["ServerName"]);
            let tool = first_str(args, &["ToolName"]);
            if server.is_empty() || tool.is_empty() {
                return (name.to_string(), args.cloned());
            }
            let input = args
                .and_then(|a| a.get("Arguments"))
                .and_then(OValue::as_object)
                .cloned();
            (format!("mcp__{server}__{tool}"), input)
        }
        "invoke_subagent" | "define_subagent" | "manage_subagents" | "swarm" | "send_message"
        | "run_workflow" => {
            // Native orchestration tools, which Vesper's policy refuses in
            // favor of Vesper MCP run_subagent.
            let mut out = OMap::from([(
                "description",
                s(&["Role", "Name", "TypeName", "action", "Description"]),
            )]);
            if name == "invoke_subagent" {
                let st = first_str(args, &["TypeName"]);
                if !st.is_empty() {
                    out.insert("subagent_type", OValue::String(st));
                }
            }
            ("Agent".into(), Some(out))
        }
        "replace_file_content" | "multi_replace_file_content" | "edit_file" => (
            "Edit".into(),
            Some(OMap::from([("file_path", s(&PATH_KEYS))])),
        ),
        "list_dir" => ("LS".into(), Some(OMap::from([("path", s(&PATH_KEYS))]))),
        "grep_search" => (
            "Grep".into(),
            Some(OMap::from([
                ("pattern", s(&["Query", "query", "pattern"])),
                ("path", s(&PATH_KEYS)),
            ])),
        ),
        "find_by_name" => (
            "Glob".into(),
            Some(OMap::from([
                ("pattern", s(&["Pattern", "pattern"])),
                ("path", s(&PATH_KEYS)),
            ])),
        ),
        "search_web" => (
            "WebSearch".into(),
            Some(OMap::from([("query", s(&["query", "Query"]))])),
        ),
        "read_url_content" => (
            "WebFetch".into(),
            Some(OMap::from([("url", s(&["Url", "url", "URL"]))])),
        ),
        _ => match AGY_MCP_NAME.captures(name).and_then(|c| c.get(1)) {
            Some(rest) => (format!("mcp__{}", rest.as_str()), args.cloned()),
            None => (name.to_string(), args.cloned()),
        },
    }
}

/// `antigravity_tool` over a `serde_json` object, for event payloads and
/// the in-process policy (both sort keys, as Go's maps do).
fn antigravity_tool_serde(
    name: &str,
    args: Option<&serde_json::Map<String, Value>>,
) -> (String, Option<serde_json::Map<String, Value>>) {
    let args = args.map(OMap::from_serde);
    let (tool, input) = antigravity_tool(name, args.as_ref());
    (tool, input.map(|m| m.to_serde()))
}

/// A tool's output as text: a JSON string unquoted, null as "", anything
/// else as JSON.
fn raw_text(v: &OValue) -> String {
    match v {
        OValue::String(s) => s.clone(),
        OValue::Null => String::new(),
        other => other.go_compact(),
    }
}

#[cfg(test)]
mod tests;
