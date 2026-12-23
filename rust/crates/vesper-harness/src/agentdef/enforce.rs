use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, Mode};
use crate::gocompat::{is_false, is_zero_i64, null_default};

/// What Vesper can enforce or observe on a harness. Field order and
/// `omitempty` rules are kept stable so the capabilities endpoint's JSON
/// is unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    /// Allow/deny individual tools.
    #[serde(default, deserialize_with = "null_default")]
    pub tool_gating: bool,
    /// Route permission prompts to Vesper.
    #[serde(default, deserialize_with = "null_default")]
    pub permission_prompt: bool,
    /// The harness reports cost itself.
    #[serde(default, deserialize_with = "null_default")]
    pub native_cost: bool,
    /// Resume a session by id.
    #[serde(default, deserialize_with = "null_default")]
    pub resume: bool,
    /// Generates images in-turn into the outbox.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub chat_inline_image_gen: bool,
    /// Can run workflow image steps.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub workflow_image_gen: bool,
    /// The runner harvests saved image paths instead of the agent copying
    /// them to the outbox.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub collects_generated_images: bool,
    /// Composes rich `ui` replies well enough to earn the generated grammar
    /// card at the head of its `vesper-ui-composition` reference.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub ui_schema_card: bool,
    /// Reports the latest request's prompt size in tokens.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub reports_context_tokens: bool,
    /// Resumed turns include earlier turns' session totals.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub cumulative_session_usage: bool,
    /// How long the harness waits for one MCP tool call before giving up.
    /// Blocking tools such as run_subagents only behave the same everywhere
    /// when every harness is configured with the same value.
    #[serde(
        default,
        skip_serializing_if = "is_zero_i64",
        deserialize_with = "null_default"
    )]
    pub mcp_tool_timeout_sec: i64,
    /// Where the harness discovers skills by itself; empty means it needs an
    /// index of them in AGENTS.md.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub skills_dir: String,
    /// A message sent during a running turn joins that turn.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub steer: bool,
    /// The harness ships its own built-in web search tool.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub native_web_search: bool,
    /// The harness's web search reports result URLs, so fetch_url can open
    /// them.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub search_result_urls: bool,
    /// Accepts inline image attachments in chat turns.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub vision: bool,
    /// Can delegate in-turn subagents cleanly.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub subagents: bool,
    /// Full multi-tool harness tier (false for lightweight offline harnesses).
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub full_tier: bool,
}

/// Bounds a Vesper MCP tool call on the CLI harnesses.
const CLI_MCP_TOOL_TIMEOUT_SEC: i64 = 2400;

/// The capability row for every harness, keyed by name. Claude Code, Codex
/// and Antigravity run over stateful bidirectional stdio protocols with
/// Vesper enforcing tool policy and approvals in-process.
pub fn capabilities() -> BTreeMap<&'static str, Caps> {
    BTreeMap::from([
        (HARNESS_ANTIGRAVITY, caps_of(HARNESS_ANTIGRAVITY)),
        (HARNESS_CLAUDE_CODE, caps_of(HARNESS_CLAUDE_CODE)),
        (HARNESS_CODEX, caps_of(HARNESS_CODEX)),
        (HARNESS_LOCAL, caps_of(HARNESS_LOCAL)),
    ])
}

/// The capability flags for a harness name; zero for an unknown one.
pub fn caps_of(harness: &str) -> Caps {
    match harness {
        HARNESS_CLAUDE_CODE => Caps {
            ui_schema_card: true,
            tool_gating: true,
            permission_prompt: true,
            native_cost: true,
            resume: true,
            reports_context_tokens: true,
            cumulative_session_usage: true,
            mcp_tool_timeout_sec: CLI_MCP_TOOL_TIMEOUT_SEC,
            skills_dir: ".claude/skills".into(),
            steer: true,
            native_web_search: true,
            search_result_urls: true,
            vision: true,
            subagents: true,
            full_tier: true,
            ..Caps::default()
        },
        HARNESS_CODEX => Caps {
            ui_schema_card: true,
            tool_gating: true,
            permission_prompt: true,
            resume: true,
            chat_inline_image_gen: true,
            workflow_image_gen: true,
            reports_context_tokens: true,
            cumulative_session_usage: true,
            mcp_tool_timeout_sec: CLI_MCP_TOOL_TIMEOUT_SEC,
            skills_dir: ".agents/skills".into(),
            steer: true,
            native_web_search: true,
            vision: true,
            subagents: true,
            full_tier: true,
            ..Caps::default()
        },
        HARNESS_ANTIGRAVITY => Caps {
            ui_schema_card: true,
            tool_gating: true,
            permission_prompt: true,
            resume: true,
            workflow_image_gen: true,
            collects_generated_images: true,
            reports_context_tokens: true,
            mcp_tool_timeout_sec: CLI_MCP_TOOL_TIMEOUT_SEC,
            skills_dir: ".agents/skills".into(),
            steer: true,
            native_web_search: true,
            search_result_urls: true,
            vision: true,
            subagents: true,
            full_tier: true,
            ..Caps::default()
        },
        HARNESS_LOCAL => Caps {
            tool_gating: true,
            permission_prompt: true,
            native_cost: true,
            resume: true,
            reports_context_tokens: true,
            mcp_tool_timeout_sec: CLI_MCP_TOOL_TIMEOUT_SEC,
            ..Caps::default()
        },
        _ => Caps::default(),
    }
}

/// How a harness hands generated workflow images back to the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageDelivery {
    /// The runner harvests saved paths from the harness's own output directory.
    Collected,
    /// The turn copies files into .vesper-run/outbox/.
    Outbox,
}

impl ImageDelivery {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageDelivery::Collected => "collected",
            ImageDelivery::Outbox => "outbox",
        }
    }
}

impl Caps {
    pub fn workflow_image_delivery(&self) -> ImageDelivery {
        if self.collects_generated_images {
            ImageDelivery::Collected
        } else {
            ImageDelivery::Outbox
        }
    }
}

/// How strongly a scope holds, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Enforcement {
    /// The agent only gets the secret when the scope is allowed.
    #[serde(rename = "credential")]
    ByCredential,
    /// Vesper performs the action (run_gated) after approval.
    #[serde(rename = "brokered")]
    ByBroker,
    /// Best-effort tool rules in the harness.
    #[serde(rename = "harness")]
    ByHarness,
    /// Nothing stops it beyond instructions.
    #[serde(rename = "none")]
    ByNothing,
}

impl Enforcement {
    pub fn as_str(self) -> &'static str {
        match self {
            Enforcement::ByCredential => "credential",
            Enforcement::ByBroker => "brokered",
            Enforcement::ByHarness => "harness",
            Enforcement::ByNothing => "none",
        }
    }
}

/// Describes a well-known scope. Unknown scopes are allowed in definitions;
/// they're enforced by the harness only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeInfo {
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
    /// The credential this scope gates, if any. Empty = none exists for it.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub secret: String,
    /// Brokered scopes can run server-side through run_gated after approval.
    #[serde(default, deserialize_with = "null_default")]
    pub brokered: bool,
    /// Scopes for actions that only exist in the Vesper API (wiki edits), so
    /// the server enforces every mode itself.
    #[serde(
        default,
        skip_serializing_if = "is_false",
        deserialize_with = "null_default"
    )]
    pub api_only: bool,
}

/// The well-known scopes.
pub fn catalog() -> BTreeMap<&'static str, ScopeInfo> {
    let info = |description: &str, secret: &str, brokered: bool, api_only: bool| ScopeInfo {
        description: description.into(),
        secret: secret.into(),
        brokered,
        api_only,
    };
    BTreeMap::from([
        (
            "repo:read",
            info("Clone and read the project repo", "git:pat", false, false),
        ),
        (
            "repo:write",
            info("Push branches, open PRs", "git:pat", false, false),
        ),
        ("tests:run", info("Run the test suite", "", false, false)),
        (
            "web:read",
            info("Fetch web pages and search the web", "", false, false),
        ),
        (
            "db:migrate",
            info("Apply migrations to staging", "db:staging", true, false),
        ),
        (
            "db:read-staging",
            info(
                "Query the staging snapshot",
                "db:staging-readonly",
                false,
                false,
            ),
        ),
        (
            "deploy:staging",
            info("Trigger a staging deploy", "deploy:staging", true, false),
        ),
        (
            "wiki:write",
            info(
                "Edit wiki pages outside the agent's own memory",
                "",
                false,
                true,
            ),
        ),
        (
            "tracker:epics",
            info(
                "Check off epic acceptance criteria (check_epic_criterion)",
                "",
                false,
                true,
            ),
        ),
    ])
}

/// How a resolved scope is held on a harness, with a sentence for the UI's
/// "How" column.
pub fn enforcement_for(scope: &str, mode: &Mode, harness: &str) -> (Enforcement, String) {
    let info = catalog().remove(scope).unwrap_or_default();
    let caps = caps_of(harness);
    let (e, why): (Enforcement, String) = match () {
        _ if scope == "tracker:epics" && *mode == Mode::Allowed => {
            (Enforcement::ByBroker, "check_epic_criterion is served by Vesper".into())
        }
        _ if scope == "tracker:epics" => (
            Enforcement::ByBroker,
            "check_epic_criterion is refused unless allowed (requires_approval counts as denied in v1)".into(),
        ),
        _ if info.api_only && *mode == Mode::Allowed => {
            (Enforcement::ByBroker, "Edits go through Vesper and publish directly".into())
        }
        _ if info.api_only && *mode == Mode::RequiresApproval => {
            (Enforcement::ByBroker, "Edits are saved as suggestions a person accepts".into())
        }
        _ if info.api_only => (Enforcement::ByBroker, "Only the agent's own memory pages can be written".into()),
        _ if *mode == Mode::RequiresApproval && info.brokered => {
            (Enforcement::ByBroker, "Runs server-side after a person approves".into())
        }
        _ if *mode == Mode::RequiresApproval => {
            if caps.permission_prompt {
                (Enforcement::ByHarness, "Each use prompts for approval through Vesper".into())
            } else {
                (Enforcement::ByNothing, "This harness can't pause for approval; the agent is told to ask first".into())
            }
        }
        _ if !info.secret.is_empty() && *mode == Mode::Denied => {
            (Enforcement::ByCredential, format!("The {} secret is never injected", info.secret))
        }
        _ if !info.secret.is_empty() => {
            (Enforcement::ByCredential, format!("The {} secret is injected into the container", info.secret))
        }
        _ if caps.tool_gating && *mode == Mode::Denied => (Enforcement::ByHarness, "Matching tools are disallowed".into()),
        _ if caps.tool_gating => (Enforcement::ByHarness, "Matching tools are allowed".into()),
        _ => (Enforcement::ByNothing, "Sandbox mode only; the agent is instructed".into()),
    };
    (e, why)
}
