//! The local/offline model harness.
//!
//! A local turn is a CLI like the vendor harnesses: the runner
//! executes `vesper local-harness` (see `run_cli`), which talks to the
//! OpenAI-compatible provider and bridges the model's tool calls to Vesper's
//! MCP endpoint with the run token, and `LocalParser` reads its JSON lines.
//! Tool policy is enforced by the MCP server behind that token, so this
//! adapter has no in-process hook. Local models cost nothing: usage is
//! reported as computed at $0.
//!
//! Provider configuration (stored providers, secrets, Local Only locks)
//! stays server-side.

mod cli;
mod client;
mod mcp;
mod session;
#[cfg(test)]
mod tests;

pub use cli::{is_read_only_tool, local_mcp_timeout, run_cli};
pub use client::{
    APPLE_FOUNDATION_TOKEN_ENV, AgentLoopRequest, AgentLoopResult, ChatCompletionRequest,
    ChatCompletionResult, ChatMessage, Client, DiscoveredModel, KIND_APPLE_FOUNDATION, KIND_MLX,
    KIND_OLLAMA, KIND_OPENAI_COMPAT, SteerQueue, StreamDelta, StreamEvent, TokenUsage, ToolCall,
    ToolCallFunction, ToolDefinition, ToolExecutor, ToolFunctionSchema, effective_api_key,
    effective_api_key_with, error_message, is_loopback_url, validate_local_base_url,
};
pub use mcp::{McpSession, McpTool, McpToolAnnotations};
pub use session::{LocalControl, run_stdio_cli};

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::agentdef::{self, HARNESS_LOCAL, OPTION_NO_MCP, OPTION_NO_TOOLS};
use crate::core::{
    Event, EventBody, Harness, HarnessCapabilities, HarnessError, ImageInputSupport, Invocation,
    Parser, SteerMode, ToolCallEvent, ToolResultEvent, Turn, TurnResult, UsageEvent, Workspace,
    clip, usage_limit,
};
use crate::session::{PersistentSessionHarness, SessionHarness};

/// Adapts `vesper local-harness` to the `Harness` contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalHarness {
    /// The executable; "vesper" when empty.
    pub binary: String,
    /// The provider base URL when the turn's `local_base_url` option is unset.
    pub base_url: String,
    /// A provider API key, passed as `VESPER_LOCAL_API_KEY`.
    pub api_key: String,
}

impl Default for LocalHarness {
    fn default() -> Self {
        LocalHarness {
            binary: "vesper".into(),
            base_url: String::new(),
            api_key: String::new(),
        }
    }
}

fn local_prompt_file(tag: &str) -> String {
    if tag.is_empty() {
        ".vesper-run/local-prompt.txt".into()
    } else {
        format!(".vesper-run/{tag}-local-prompt.txt")
    }
}

impl LocalHarness {
    pub(super) fn build_invocation(
        &self,
        ws: &Workspace,
        t: &Turn,
        stdio: bool,
    ) -> Result<Invocation, HarnessError> {
        let bin = match self.binary.trim() {
            "" => "vesper",
            b => b,
        };
        let spec = &t.spec;
        let opt = |k: &str| spec.harness_options.get(k).map_or("", String::as_str);
        let model = spec.model.trim();
        let base_url = match opt("local_base_url").trim() {
            "" => self.base_url.trim(),
            u => u,
        };
        let no_tools = opt(OPTION_NO_TOOLS) == "true";
        let no_mcp = no_tools || opt(OPTION_NO_MCP) == "true";
        let readonly = opt("readonly") == "true";

        let mut env = BTreeMap::new();
        env.insert("VESPER_LOCAL_MODEL".to_string(), model.to_string());
        if !base_url.is_empty() {
            env.insert("VESPER_LOCAL_BASE_URL".into(), base_url.to_string());
        }
        if !self.api_key.is_empty() {
            env.insert("VESPER_LOCAL_API_KEY".into(), self.api_key.clone());
        }
        if !no_mcp && !ws.mcp_url.is_empty() {
            env.insert("VESPER_LOCAL_MCP_URL".into(), ws.mcp_url.clone());
            if !ws.token.is_empty() {
                env.insert("VESPER_LOCAL_MCP_TOKEN".into(), ws.token.clone());
            }
            let timeout = agentdef::caps_of(HARNESS_LOCAL).mcp_tool_timeout_sec;
            if timeout > 0 {
                env.insert("VESPER_LOCAL_MCP_TIMEOUT_SEC".into(), timeout.to_string());
            }
        }
        if !no_mcp && !ws.token_env.is_empty() && !ws.token.is_empty() {
            env.insert(ws.token_env.clone(), ws.token.clone());
        }
        if !t.session_id.is_empty() {
            env.insert("VESPER_LOCAL_SESSION_ID".into(), t.session_id.clone());
        }
        if !t.system_append.trim().is_empty() {
            env.insert("VESPER_LOCAL_SYSTEM_APPEND".into(), t.system_append.clone());
        }
        if no_tools {
            env.insert("VESPER_LOCAL_NO_TOOLS".into(), "1".into());
        }
        if readonly {
            env.insert("VESPER_LOCAL_READONLY".into(), "1".into());
        }

        let mut argv = vec![bin.to_string(), "local-harness".into()];
        let mut files = BTreeMap::new();
        if stdio {
            argv.push("--stdio".into());
        } else {
            let prompt_rel = local_prompt_file(&t.config_tag);
            argv.extend(["--prompt-file".into(), prompt_rel.clone()]);
            files.insert(prompt_rel, t.prompt.as_bytes().to_vec());
        }
        if !model.is_empty() {
            argv.extend(["--model".into(), model.to_string()]);
        }
        if !ws.dir.is_empty() {
            argv.extend(["--workspace".into(), ws.dir.clone()]);
        }
        if !t.session_id.is_empty() {
            argv.extend(["--session".into(), t.session_id.clone()]);
        }

        Ok(Invocation { argv, env, files })
    }
}

impl Harness for LocalHarness {
    fn name(&self) -> &'static str {
        HARNESS_LOCAL
    }

    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            sessions: true,
            persistent_sessions: true,
            // Every request names its model; Local has no effort control.
            live_selection: true,
            restores_session: false,
            steer_mode: SteerMode::Push,
            images: ImageInputSupport::None,
            reports_context_tokens: true,
            loads_workspace_rules: false,
            gates_shell_at_launch: false,
            cli: None,
        }
    }

    fn invocation(&self, ws: &Workspace, t: &Turn) -> Result<Invocation, HarnessError> {
        self.build_invocation(ws, t, false)
    }

    fn new_parser(&self, model: &str) -> Box<dyn Parser + Send> {
        Box::new(LocalParser::new(model))
    }

    fn as_session(&self) -> Option<&dyn SessionHarness> {
        Some(self)
    }

    fn as_persistent(&self) -> Option<&dyn PersistentSessionHarness> {
        Some(self)
    }
}

/// Reads `local-harness` JSON lines (`StreamEvent`s) into run events.
#[derive(Debug, Default)]
pub struct LocalParser {
    model: String,
    /// Tool names by call ID, for results that don't repeat the name.
    tools: HashMap<String, String>,
    /// Text since the last tool call.
    buf: String,
    res: TurnResult,
}

impl LocalParser {
    pub fn new(model: &str) -> LocalParser {
        LocalParser {
            model: model.to_string(),
            ..LocalParser::default()
        }
    }

    pub(super) fn set_session_id(&mut self, sid: &str) {
        self.res.session_id = sid.to_string();
    }

    fn usage_event(&self) -> Event {
        EventBody::Usage(UsageEvent {
            input_tokens: self.res.usage.input_tokens,
            output_tokens: self.res.usage.output_tokens,
            cached_tokens: None,
            cache_reported_input_tokens: None,
            cost_usd: Some(0.0),
            emit_null_cost: false,
            cost_source: "computed".into(),
            cost_known: true,
            num_turns: None,
            duration_ms: None,
        })
        .into()
    }

    fn mark_free(&mut self) {
        self.res.usage.cost_usd = 0.0;
        self.res.usage.cost_source = "computed".into();
    }
}

impl Parser for LocalParser {
    fn line(&mut self, line: &[u8]) -> Vec<Event> {
        let Ok(ev) = serde_json::from_slice::<StreamEvent>(line) else {
            return Vec::new();
        };
        if ev.kind.is_empty() {
            return Vec::new();
        }
        if !ev.session_id.is_empty() {
            self.res.session_id.clone_from(&ev.session_id);
        }

        match ev.kind.as_str() {
            "init" | "lifecycle" => {
                let model = if ev.model.is_empty() {
                    self.model.clone()
                } else {
                    ev.model
                };
                vec![
                    EventBody::HarnessStarted {
                        harness: HARNESS_LOCAL.into(),
                        model,
                        session_id: self.res.session_id.clone(),
                    }
                    .into(),
                ]
            }
            "text_delta" => {
                if ev.text.is_empty() {
                    return Vec::new();
                }
                self.buf.push_str(&ev.text);
                self.res.final_text.clone_from(&self.buf);
                vec![
                    EventBody::AssistantMessage {
                        text: ev.text.clone(),
                        delta: Some(ev.text),
                        streaming: true,
                    }
                    .into(),
                ]
            }
            "tool_call" => {
                self.buf.clear();
                self.tools
                    .insert(ev.tool_call_id.clone(), ev.tool_name.clone());
                self.res.usage.tool_calls += 1;
                let input = if ev.tool_args.is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str(&ev.tool_args)
                        .unwrap_or_else(|_| Value::String(ev.tool_args.clone()))
                };
                vec![
                    EventBody::ToolCall(ToolCallEvent {
                        id: ev.tool_call_id,
                        tool: ev.tool_name,
                        input,
                        status: None,
                        subagent: false,
                        context_tokens: None,
                        denied_by_harness: false,
                    })
                    .into(),
                ]
            }
            "tool_result" => {
                let tool = if ev.tool_name.is_empty() {
                    self.tools
                        .get(&ev.tool_call_id)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    ev.tool_name
                };
                let n = i64::try_from(ev.tool_output.len()).unwrap_or(i64::MAX);
                self.res.usage.add_tool_output(&tool, n);
                vec![
                    EventBody::ToolResult(ToolResultEvent {
                        id: ev.tool_call_id,
                        tool,
                        is_error: ev.is_error,
                        output: clip(&ev.tool_output, 4000),
                        exit_code: None,
                        links: Vec::new(),
                        subagent: false,
                    })
                    .into(),
                ]
            }
            "usage" => {
                let Some(u) = ev.usage else {
                    return Vec::new();
                };
                self.res.usage.input_tokens += u.prompt_tokens;
                self.res.usage.output_tokens += u.completion_tokens;
                if u.prompt_tokens > 0 {
                    self.res.usage.context_tokens = u.prompt_tokens;
                }
                self.mark_free();
                vec![self.usage_event()]
            }
            "done" => {
                let final_text = if ev.text.is_empty() {
                    self.buf.clone()
                } else {
                    ev.text
                };
                if !final_text.is_empty() {
                    self.res.final_text.clone_from(&final_text);
                }
                // "done" carries the loop's cumulative totals when present.
                if let Some(u) = ev.usage {
                    if u.prompt_tokens >= self.res.usage.input_tokens {
                        self.res.usage.input_tokens = u.prompt_tokens;
                    }
                    if u.completion_tokens >= self.res.usage.output_tokens {
                        self.res.usage.output_tokens = u.completion_tokens;
                    }
                    if self.res.usage.context_tokens == 0 && u.prompt_tokens > 0 {
                        self.res.usage.context_tokens = u.prompt_tokens;
                    }
                }
                self.mark_free();
                let mut out = Vec::with_capacity(2);
                if !final_text.is_empty() {
                    out.push(
                        EventBody::AssistantMessage {
                            text: final_text,
                            delta: None,
                            streaming: false,
                        }
                        .into(),
                    );
                }
                out.push(self.usage_event());
                out
            }
            "error" => {
                let msg = if ev.error.is_empty() {
                    ev.text
                } else {
                    ev.error
                };
                self.res.is_error = true;
                self.res.error.clone_from(&msg);
                if usage_limit(&msg) {
                    self.res.usage_limited = true;
                }
                vec![EventBody::Error { message: msg }.into()]
            }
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
