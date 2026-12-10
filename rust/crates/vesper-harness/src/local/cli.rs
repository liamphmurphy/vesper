//! `vesper local-harness`: one turn of the local agent loop with Vesper's
//! MCP tools, written to stdout as JSON lines (ported from
//! `server/internal/localmodel/mcp_bridge.go`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::client::{
    AgentLoopRequest, Client, StreamEvent, ToolDefinition, ToolExecutor, ToolFunctionSchema,
};
use super::mcp::{McpSession, McpTool};
use crate::core::HarnessError;
use crate::gocompat::go_quote;

/// The CLI harnesses' 40-minute MCP tool timeout, so long-running approval
/// tools (request_packages, run_subagents, run_pr_gates) behave the same on
/// local models.
const DEFAULT_LOCAL_MCP_TIMEOUT: Duration = Duration::from_secs(2400);
pub(super) const DEFAULT_BASE_URL: &str = "http://127.0.0.1:11434/v1";

/// The MCP request timeout: `VESPER_LOCAL_MCP_TIMEOUT_SEC` when it's a
/// positive integer, else 2400s.
pub fn local_mcp_timeout(raw: &str) -> Duration {
    match raw.trim().parse::<u64>() {
        Ok(sec) if sec > 0 => Duration::from_secs(sec),
        _ => DEFAULT_LOCAL_MCP_TIMEOUT,
    }
}

/// Whether a tool may be exposed and run under `VESPER_LOCAL_READONLY=1`:
/// an explicit destructive hint blocks, an explicit read-only hint allows,
/// and otherwise the name decides, failing closed.
pub fn is_read_only_tool(tool: &McpTool) -> bool {
    if let Some(a) = &tool.annotations {
        if a.destructive_hint == Some(true) {
            return false;
        }
        if a.read_only_hint {
            return true;
        }
    }
    is_read_only_tool_name(&tool.name)
}

fn is_read_only_tool_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    let n = lower.rsplit_once("__").map_or(lower.as_str(), |(_, n)| n);
    if matches!(
        n,
        "read"
            | "glob"
            | "grep"
            | "toolsearch"
            | "whoami"
            | "next_ticket"
            | "playground_status"
            | "web_search"
            | "fetch_url"
            | "websearch"
            | "webfetch"
    ) {
        return true;
    }
    const PREFIXES: [&str; 12] = [
        "read_",
        "get_",
        "list_",
        "search_",
        "find_",
        "show_",
        "view_",
        "describe_",
        "inspect_",
        "query_",
        "lookup_",
        "fetch_",
    ];
    const SUFFIXES: [&str; 16] = [
        "_read",
        "_list",
        "_get",
        "_search",
        "_find",
        "_status",
        "_outline",
        "_render",
        "_info",
        "_diff",
        "_log",
        "_show",
        "_view",
        "_describe",
        "_query",
        "_lookup",
    ];
    PREFIXES.iter().any(|p| n.starts_with(p)) || SUFFIXES.iter().any(|s| n.ends_with(s))
}

/// The parsed `local-harness` flags.
#[derive(Debug, Default, PartialEq, Eq)]
struct Flags {
    prompt_file: String,
    model: String,
    workspace: String,
}

/// Parses flags as Go's `flag` package does: `-name value`, `--name value`
/// or `-name=value`, stopping at the first non-flag or `--`.
fn parse_flags(args: &[String]) -> Result<Flags, HarnessError> {
    let mut flags = Flags::default();
    // --session is accepted for the invocation's sake; sessions aren't resumed.
    let mut session = String::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        if arg == "--" || !arg.starts_with('-') || arg == "-" {
            break;
        }
        let body = arg.trim_start_matches('-');
        let (name, inline) = match body.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (body, None),
        };
        let slot = match name {
            "prompt-file" => &mut flags.prompt_file,
            "model" => &mut flags.model,
            "workspace" => &mut flags.workspace,
            "session" => &mut session,
            _ => {
                return Err(HarnessError::Protocol(format!(
                    "flag provided but not defined: -{name}"
                )));
            }
        };
        *slot = match inline {
            Some(v) => v,
            None => it.next().cloned().ok_or_else(|| {
                HarnessError::Protocol(format!("flag needs an argument: -{name}"))
            })?,
        };
    }
    Ok(flags)
}

/// Runs a tool call through the MCP session, enforcing read-only mode on
/// tools the model names even when they weren't advertised.
pub(super) struct McpExecutor {
    pub(super) session: Arc<McpSession>,
    pub(super) readonly: bool,
    pub(super) allowed: BTreeSet<String>,
    pub(super) cancel: CancellationToken,
}

impl ToolExecutor for McpExecutor {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>> {
        Box::pin(async move {
            if self.readonly && !self.allowed.contains(name) {
                return Err(HarnessError::Protocol(format!(
                    "local-harness: tool {} is blocked in read-only mode",
                    go_quote(name)
                )));
            }
            // Go decodes into a map, so anything but an object is sent as
            // null arguments.
            let args = match serde_json::from_str::<Value>(args_json) {
                Ok(v @ Value::Object(_)) => v,
                _ => Value::Null,
            };
            self.session.call_tool(name, args, &self.cancel).await
        })
    }
}

/// Connects to Vesper's MCP endpoint and lists its tools; any failure means
/// a turn without tools, as in Go.
pub(super) async fn connect_tools(
    mcp_url: &str,
    token: &str,
    timeout: Duration,
    readonly: bool,
    cancel: &CancellationToken,
) -> Option<(Arc<McpSession>, Vec<ToolDefinition>, BTreeSet<String>)> {
    let session = McpSession::connect(mcp_url, token, timeout, cancel)
        .await
        .ok()?;
    let listed = match session.list_tools(cancel).await {
        Ok(tools) => tools,
        Err(_) => {
            session.close().await;
            return None;
        }
    };
    let mut tools = Vec::new();
    let mut allowed = BTreeSet::new();
    for t in listed {
        if readonly && !is_read_only_tool(&t) {
            continue;
        }
        allowed.insert(t.name.clone());
        let parameters = match t.input_schema {
            Some(v) if !v.is_null() => v,
            _ => json!({"type": "object", "properties": {}}),
        };
        tools.push(ToolDefinition {
            kind: "function".into(),
            function: ToolFunctionSchema {
                name: t.name,
                description: t.description,
                parameters: Some(parameters),
            },
        });
    }
    Some((Arc::new(session), tools, allowed))
}

/// Executes one `vesper local-harness` turn: reads the prompt file, connects
/// to Vesper's MCP server (when `VESPER_LOCAL_MCP_URL` is set and tools
/// aren't disabled), runs the agent loop against the local provider, and
/// writes each `StreamEvent` to `stdout` as a JSON line. `env` reads the
/// `VESPER_LOCAL_*` configuration ("" when unset).
pub async fn run_cli<W: std::io::Write + Send>(
    args: &[String],
    env: &(dyn Fn(&str) -> String + Sync),
    stdout: &mut W,
    cancel: &CancellationToken,
) -> Result<(), HarnessError> {
    let flags = parse_flags(args)?;
    let base_url = match env("VESPER_LOCAL_BASE_URL").trim() {
        "" => DEFAULT_BASE_URL.to_string(),
        url => url.to_string(),
    };
    let model = match flags.model.trim() {
        "" => env("VESPER_LOCAL_MODEL").trim().to_string(),
        m => m.to_string(),
    };
    let no_tools = env("VESPER_LOCAL_NO_TOOLS") == "1";
    let readonly = env("VESPER_LOCAL_READONLY") == "1";
    let mcp_url = env("VESPER_LOCAL_MCP_URL").trim().to_string();

    let prompt_path = flags.prompt_file.trim();
    if prompt_path.is_empty() {
        return Err(HarnessError::Protocol(
            "local-harness: --prompt-file is required".into(),
        ));
    }
    let mut path = Path::new(prompt_path).to_path_buf();
    if !path.is_absolute() && !flags.workspace.is_empty() {
        path = Path::new(&flags.workspace).join(path);
    }
    let raw_prompt = tokio::fs::read(&path)
        .await
        .map_err(|e| HarnessError::Protocol(format!("local-harness: read prompt: {e}")))?;

    let mut req = AgentLoopRequest {
        base_url,
        api_key: env("VESPER_LOCAL_API_KEY").trim().to_string(),
        model,
        system_prompt: env("VESPER_LOCAL_SYSTEM_APPEND").trim().to_string(),
        user_prompt: String::from_utf8_lossy(&raw_prompt).into_owned(),
        ..AgentLoopRequest::default()
    };
    let mut session = None;
    if !no_tools && !mcp_url.is_empty() {
        let timeout = local_mcp_timeout(&env("VESPER_LOCAL_MCP_TIMEOUT_SEC"));
        let token = env("VESPER_LOCAL_MCP_TOKEN").trim().to_string();
        if let Some((s, tools, allowed)) =
            connect_tools(&mcp_url, &token, timeout, readonly, cancel).await
        {
            req.tools = tools;
            req.tool_executor = Some(Arc::new(McpExecutor {
                session: Arc::clone(&s),
                readonly,
                allowed,
                cancel: cancel.clone(),
            }));
            session = Some(s);
        }
    }

    let mut on_event = |ev: StreamEvent| {
        // Like Go's json.Encoder here, a failed write is dropped: the runner
        // sees the turn end through the process's exit instead.
        if let Ok(mut line) = serde_json::to_vec(&ev) {
            line.push(b'\n');
            let _ = stdout.write_all(&line);
        }
    };
    let result = Client::default()
        .run_agent_loop(&req, &mut on_event, cancel)
        .await;
    if let Some(s) = session {
        s.close().await;
    }
    result.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flags_parse_like_go() {
        let f = parse_flags(&args(&[
            "--prompt-file",
            "p.txt",
            "-model=qwen",
            "--workspace",
            "/w",
            "--session",
            "s1",
        ]));
        assert_eq!(
            f.ok(),
            Some(Flags {
                prompt_file: "p.txt".into(),
                model: "qwen".into(),
                workspace: "/w".into(),
            })
        );
        assert!(parse_flags(&args(&["--bogus", "x"])).is_err());
        assert!(parse_flags(&args(&["--model"])).is_err());
    }
}
