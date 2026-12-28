//! The remaining 20 main `/mcp` tools:
//! - Library: `search_library`, `read_library_item`
//! - Inbox: `list_inbox`, `clear_inbox`
//! - Research: `submit_findings`, `submit_research_report`
//! - Workflows: `list_workflows`, `read_workflow`,
//!   `propose_workflow_edit`, `submit_workflow_output`
//! - Learning: `submit_outline`,
//!   `submit_lesson`, `submit_review`, `list_learning_modules`,
//!   `get_learning_progress`
//! - Triggers: `list_triggers`, `propose_trigger`,
//!   `test_trigger`
//! - CodeGraph: `codegraph_blast_radius`,
//!   `codegraph_package_deps` (backed by pluggable [`CodeGraphMcpProvider`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_knowledge::wiki::assets::AssetError;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::personas::store::get_persona;
use vesper_runner::runs::automations::{TriggerCreateInput, automation_templates};
use vesper_runner::runs::chat_svg::speaker_can_create_workflows;
use vesper_runner::runs::inbox::inbox_needs_you;
use vesper_runner::runs::learning::CourseOutline;
use vesper_runner::runs::learning_content::{LessonReview, LessonSubmission, lesson_progress};
use vesper_runner::runs::research::{ResearchFinding, ResearchReport};
use vesper_runner::runs::workflow::WorkflowProposalInput;
use vesper_runner::runs::workflow_graph::{WorkflowOp, parse_workflow_graph, validate_workflow};
use vesper_runner::store::chat::get_chat_session;
use vesper_runner::store::learning as learning_store;
use vesper_runner::store::models::{
    LearningAttempt, LearningCheck, LearningCourse, LibraryItem, Workflow,
};
use vesper_runner::store::workflows as wf_store;

use crate::error::McpError;
use crate::tools::{ChatScope, chat_scope_for};
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

// ---------------------------------------------------------------------------
// Pluggable CodeGraph provider extension
// ---------------------------------------------------------------------------

/// Input for [`CodeGraphMcpProvider::blast_radius`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeGraphBlastRadiusRequest {
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub symbol: String,
    #[serde(default)]
    pub container: String,
    #[serde(default)]
    pub git_base: String,
    #[serde(default)]
    pub max_depth: i32,
}

/// Input for [`CodeGraphMcpProvider::package_deps`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CodeGraphPackageDepsRequest {
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub path_prefix: String,
}

/// Trait allowing `vesper-http` / `bins/vesper` to inject a live CodeGraph
/// Explorer implementation into `vesper-mcp` without circular crate deps.
pub trait CodeGraphMcpProvider: Send + Sync {
    /// Computes the transitive reverse-caller blast radius for modified files,
    /// a symbol, or a git base diff. Should return the JSON payload expected
    /// by `codegraph_blast_radius` (`{ repo, blast_radius, url }`).
    fn blast_radius<'a>(
        &'a self,
        workspace_id: Uuid,
        user_id: Uuid,
        req: CodeGraphBlastRadiusRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Value, McpError>> + Send + 'a>>;

    /// Inspects a repository's package/module dependency graph and circular
    /// dependency cycles. Should return `{ repo, graph, url }`.
    fn package_deps<'a>(
        &'a self,
        workspace_id: Uuid,
        user_id: Uuid,
        req: CodeGraphPackageDepsRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Value, McpError>> + Send + 'a>>;
}

/// Concrete wrapper stored inside [`Deps`] extensions for [`CodeGraphMcpProvider`].
#[derive(Clone)]
pub struct CodeGraphMcpExtension(pub Arc<dyn CodeGraphMcpProvider>);

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Registers the 20 parity tools (Library, Inbox, Research, Workflows,
/// Learning, Triggers, CodeGraph) into `reg`.
#[allow(clippy::too_many_lines)]
pub fn register(reg: &mut ToolRegistry) {
    // ---- Library ----
    reg.register(ToolDef::new(
        "search_library",
        "Find things in the person's Library made with their personas: images, videos, diagrams, saved links, files, audio and exports, newest first. Shows what each is and where it came from, not its file; their documents aren't searched.",
        json!({
            "type": "object",
            "properties": {
                "q": {
                    "type": "string",
                    "description": "Words that must all appear in the title, file name, note, site or address; empty lists the newest"
                },
                "kind": {
                    "type": "string",
                    "description": "Only one kind: image, video, diagram, link, file, audio or export"
                },
                "limit": {
                    "type": "integer",
                    "description": "Up to 50, default 20"
                }
            }
        }),
        true,
        search_library_tool,
    ));

    reg.register(ToolDef::new(
        "read_library_item",
        "One Library item in full: metadata (including filename, content_type, size_bytes and detail for stored files), a saved link's note and summary, and the chat and persona it came from. Pass include_content: true to read a stored file's bytes (up to 1 MiB) as UTF-8 text or base64.",
        json!({
            "type": "object",
            "properties": {
                "item_id": {
                    "type": "string",
                    "description": "Item id from search_library"
                },
                "include_content": {
                    "type": "boolean",
                    "description": "When true, include the stored file's bytes (up to 1 MiB) as content, encoding and content_bytes"
                },
                "encoding": {
                    "type": "string",
                    "description": "With include_content: 'text', 'base64', or omit to auto-detect UTF-8 text vs base64"
                }
            },
            "required": ["item_id"]
        }),
        true,
        read_library_item_tool,
    ));

    // ---- Inbox ----
    reg.register(ToolDef::new(
        "list_inbox",
        "What needs the person: the open items in their Inbox (approvals, questions, reviews, mockups, suggestions, scheduled results), newest first, with how many are unread. Read-only: they decide each item on its own card, and reading here doesn't mark anything read.",
        json!({
            "type": "object",
            "properties": {
                "project": {
                    "type": "string",
                    "description": "Only items in this project key, e.g. PAY"
                },
                "space_id": {
                    "type": "string",
                    "description": "Only items belonging to this Space UUID"
                },
                "kind": {
                    "type": "string",
                    "description": "Only one kind, e.g. approval, question, review, blocked, mockup, suggestion, scheduled, workflow_gate, budget_paused, space_memory_proposal, or skill_proposal"
                },
                "include_resolved": {
                    "type": "boolean",
                    "description": "Also list items already decided or done"
                },
                "limit": {
                    "type": "integer",
                    "description": "Up to 100, default 30"
                }
            }
        }),
        true,
        list_inbox_tool,
    ));

    reg.register(ToolDef::new(
        "clear_inbox",
        "Mark open Inbox items (Needs you, Updates, or specific IDs) read/done when the person asks to clear their Inbox. Non-destructive and reversible; never approves, denies, or deletes underlying work.",
        json!({
            "type": "object",
            "properties": {
                "scope": {
                    "type": "string",
                    "description": "Which open items to mark read when ids is omitted: needs_you, updates, or all (default needs_you)"
                },
                "project": {
                    "type": "string",
                    "description": "Only clear items in this project key, e.g. PAY"
                },
                "space_id": {
                    "type": "string",
                    "description": "Only clear items belonging to this Space UUID"
                },
                "ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional explicit inbox item IDs from list_inbox to mark read/done (up to 500)"
                }
            }
        }),
        false,
        clear_inbox_tool,
    ));

    // ---- Research ----
    reg.register(ToolDef::new(
        "submit_findings",
        "Report what you found: specific claims, each with the pages that support it. Call it as you go; it adds to what you've already sent.",
        json!({
            "type": "object",
            "properties": {
                "findings": {
                    "type": "array",
                    "description": "New findings; they add to what you've already sent",
                    "items": { "type": "object" }
                }
            },
            "required": ["findings"]
        }),
        false,
        submit_findings_tool,
    ));

    reg.register(ToolDef::new(
        "submit_research_report",
        "Save the finished research report. Only when Vesper asks you to write one up.",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "bottom_line": { "type": "string" },
                "sections": { "type": "array", "items": { "type": "object" } },
                "open_questions": { "type": "array", "items": { "type": "string" } },
                "sources": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["title", "bottom_line"]
        }),
        false,
        submit_research_report_tool,
    ));

    // ---- Workflows ----
    reg.register(ToolDef::new(
        "list_workflows",
        "List the person's workflows, drafts included: id, name, description and whether each is published.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        list_workflows_tool,
    ));

    reg.register(ToolDef::new(
        "read_workflow",
        "Read a workflow's current draft graph before proposing a change to it.",
        json!({
            "type": "object",
            "properties": {
                "workflow_id": {
                    "type": "string",
                    "description": "Workflow UUID from list_workflows"
                }
            },
            "required": ["workflow_id"]
        }),
        true,
        read_workflow_tool,
    ));

    reg.register(ToolDef::new(
        "propose_workflow_edit",
        "Suggest a new workflow or a change to a draft: a list of graph edits the person reviews and applies in the editor. Omit workflow_id and give a name to start a new one. Refused with the reasons if the result wouldn't be a valid workflow.",
        json!({
            "type": "object",
            "properties": {
                "workflow_id": {
                    "type": "string",
                    "description": "The workflow to change; omit to start a new one"
                },
                "name": {
                    "type": "string",
                    "description": "Required for a new workflow"
                },
                "description": {
                    "type": "string",
                    "description": "For a new workflow: when it should be used"
                },
                "summary": {
                    "type": "string",
                    "description": "One sentence on what this change does"
                },
                "ops": {
                    "type": "array",
                    "description": "The edits, applied in order",
                    "items": { "type": "object" }
                }
            },
            "required": ["summary", "ops"]
        }),
        false,
        propose_workflow_edit_tool,
    ));

    reg.register(ToolDef::new(
        "submit_workflow_output",
        "Submit this workflow step's finished result. Only in a workflow step.",
        json!({
            "type": "object",
            "properties": {
                "output": {
                    "type": "string",
                    "description": "Your complete result, in markdown"
                },
                "check": {
                    "type": "string",
                    "description": "Only when your task says this step is a check: pass if every requirement is met, otherwise fail"
                }
            },
            "required": ["output"]
        }),
        false,
        submit_workflow_output_tool,
    ));

    // ---- Learning ----
    reg.register(ToolDef::new(
        "submit_outline",
        "Submit the module's outline. Only when building a module. Refused with the reason if it isn't sound; fix it and call again.",
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "overview": { "type": "string" },
                "units": { "type": "array", "items": { "type": "object" } },
                "parts": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["title", "units"]
        }),
        false,
        submit_outline_tool,
    ));

    reg.register(ToolDef::new(
        "submit_lesson",
        "Submit one finished lesson with its checks. Only when writing a module. Refused with the reason if it isn't valid; fix it and call again.",
        json!({
            "type": "object",
            "properties": {
                "key": { "type": "string" },
                "blocks": { "type": "array", "items": { "type": "object" } },
                "checks": { "type": "array", "items": { "type": "object" } }
            },
            "required": ["key", "blocks"]
        }),
        false,
        submit_lesson_tool,
    ));

    reg.register(ToolDef::new(
        "submit_review",
        "Submit your verdict on lessons you reviewed. Only when reviewing a module.",
        json!({
            "type": "object",
            "properties": {
                "reviews": {
                    "type": "array",
                    "description": "One verdict per lesson you reviewed",
                    "items": { "type": "object" }
                }
            },
            "required": ["reviews"]
        }),
        false,
        submit_review_tool,
    ));

    reg.register(ToolDef::new(
        "list_learning_modules",
        "List the person's Guided Learning modules: topic, level, state and the lesson they're on.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        list_learning_modules_tool,
    ));

    reg.register(ToolDef::new(
        "get_learning_progress",
        "Where the person is in a learning module you tutor: each lesson's progress (complete once every check is right, solid if right first time), the lesson they're on, and checks they've missed and not yet got right.",
        json!({
            "type": "object",
            "properties": {
                "module_id": {
                    "type": "string",
                    "description": "Module id from list_learning_modules"
                }
            },
            "required": ["module_id"]
        }),
        true,
        get_learning_progress_tool,
    ));

    // ---- Triggers ----
    reg.register(ToolDef::new(
        "list_triggers",
        "List the person's event-driven workflow automation triggers, flagship templates, and optional recent firing/dry-run events.",
        json!({
            "type": "object",
            "properties": {
                "include_events": {
                    "type": "boolean",
                    "description": "Include up to 20 recent automation firing and dry-run log entries"
                }
            }
        }),
        true,
        list_triggers_tool,
    ));

    reg.register(ToolDef::new(
        "propose_trigger",
        "Create a disabled event-driven automation trigger (recording_finished, calendar_upcoming, calendar_ended, mail_matched, pr_event, knowledge_updated, or webhook) for the person to review and enable in Workflows.",
        json!({
            "type": "object",
            "properties": {
                "workflow_id": {
                    "type": "string",
                    "description": "Published or draft workflow UUID to attach this trigger to"
                },
                "space_id": {
                    "type": "string",
                    "description": "Optional Space UUID where triggered runs open their hidden chat"
                },
                "name": {
                    "type": "string",
                    "description": "Short human-readable trigger name (up to 120 chars)"
                },
                "kind": {
                    "type": "string",
                    "description": "recording_finished (a recording becomes ready), calendar_upcoming, calendar_ended, mail_matched (Mail Butler triages a message), pr_event (a GitHub PR changes; event_type is \"approved\" for a PR you authored, or for PRs Vesper pushed \"ci_failed\", \"ci_passed\", \"review_comment\", \"merged\" or \"closed\"; filter with event_type and repo_contains), knowledge_updated (the person saves a Knowledge page), or webhook"
                },
                "filter": {
                    "type": "object",
                    "description": "Optional event filter key/values (e.g. lead_minutes, folder, sender, subject_contains, min_duration_sec, folder_prefix, tag, event_type)",
                    "additionalProperties": { "type": "string" }
                },
                "cooldown_seconds": {
                    "type": "integer",
                    "description": "Minimum seconds between fires (0..86400; default 60)"
                },
                "max_runs_per_hour": {
                    "type": "integer",
                    "description": "Maximum fires per hour (1..500; default 20)"
                }
            },
            "required": ["workflow_id", "name", "kind"]
        }),
        false,
        propose_trigger_tool,
    ));

    reg.register(ToolDef::new(
        "test_trigger",
        "Dry-run an automation trigger's filter and workflow input formatting against a sample event payload without starting a live run.",
        json!({
            "type": "object",
            "properties": {
                "trigger_id": {
                    "type": "string",
                    "description": "Trigger UUID from list_triggers or propose_trigger"
                },
                "payload": {
                    "type": "object",
                    "description": "Optional sample event payload; omit to use a realistic default sample for this trigger kind"
                }
            },
            "required": ["trigger_id"]
        }),
        false,
        test_trigger_tool,
    ));

    // ---- CodeGraph ----
    reg.register(ToolDef::new(
        "codegraph_blast_radius",
        "Compute the transitive reverse-caller blast radius for modified files, a symbol, or a git base diff across a repository's CodeGraph index, classifying impacted handlers, services, UI, and tests and returning ready-to-run suggested_test_commands.",
        json!({
            "type": "object",
            "properties": {
                "repo": {
                    "type": "string",
                    "description": "Optional repository ID, name, or local path (defaults to the active workspace repository)"
                },
                "changed_files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repository-relative modified file paths to trace reverse callers from"
                },
                "symbol": {
                    "type": "string",
                    "description": "Optional exact symbol name to trace reverse impact from"
                },
                "container": {
                    "type": "string",
                    "description": "Optional enclosing type/receiver for symbol"
                },
                "git_base": {
                    "type": "string",
                    "description": "Optional git base ref (e.g. main, origin/HEAD) to diff changed files automatically when changed_files is empty"
                },
                "max_depth": {
                    "type": "integer",
                    "description": "Maximum reverse-call hop depth (1-5, default 3)"
                }
            }
        }),
        true,
        codegraph_blast_radius_tool,
    ));

    reg.register(ToolDef::new(
        "codegraph_package_deps",
        "Inspect a repository's package/module dependency graph and circular dependency cycles detected via Tarjan SCC across Go, Swift, TypeScript, JavaScript, Kotlin, Python, and Rust.",
        json!({
            "type": "object",
            "properties": {
                "repo": {
                    "type": "string",
                    "description": "Optional repository ID, name, or local path (defaults to active workspace repository)"
                },
                "path_prefix": {
                    "type": "string",
                    "description": "Optional directory prefix filter (e.g. server/internal or macos/Sources/VesperCore)"
                }
            }
        }),
        true,
        codegraph_package_deps_tool,
    ));
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn parse_args<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, McpError> {
    let v = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(v).map_err(|e| McpError::invalid(e.to_string()))
}

async fn person_chat_scope(
    deps: &Deps,
    caller: &Caller,
    tool: &str,
) -> Result<ChatScope, McpError> {
    chat_scope_for(deps, caller)
        .await?
        .ok_or_else(|| McpError::conflict(format!("{tool} only works in a chat with a person")))
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

const LIBRARY_KINDS: &[&str] = &[
    "image", "video", "diagram", "link", "file", "audio", "export",
];
const READ_LIBRARY_CONTENT_MAX_BYTES: i64 = 1 << 20;
const SEARCH_LIBRARY_DEFAULT: i64 = 20;
const SEARCH_LIBRARY_MAX: i64 = 50;
const SEARCH_LIBRARY_WORDS: usize = 10;

#[derive(Deserialize)]
struct SearchLibraryIn {
    #[serde(default)]
    q: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct LibraryItemOut {
    item_id: Uuid,
    kind: String,
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    filename: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    content_type: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    size_bytes: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    site: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    link_status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    summary: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    size: String,
    #[serde(skip_serializing_if = "is_zero_i32")]
    seconds: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    persona: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    chat: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    chat_href: String,
    saved_at: String,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LibraryContentEncoding {
    Auto,
    Text,
    Base64,
}

fn parse_library_content_encoding(raw: &str) -> Result<LibraryContentEncoding, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => Ok(LibraryContentEncoding::Auto),
        "text" => Ok(LibraryContentEncoding::Text),
        "base64" => Ok(LibraryContentEncoding::Base64),
        _ => Err(AppError::invalid("encoding", "text, base64 or empty")),
    }
}

fn encode_library_content(
    bytes: &[u8],
    requested: LibraryContentEncoding,
) -> Result<(&'static str, String), AppError> {
    let as_utf8 = || {
        (!bytes.contains(&0))
            .then(|| std::str::from_utf8(bytes).ok())
            .flatten()
    };
    match requested {
        LibraryContentEncoding::Base64 => Ok((
            "base64",
            base64::engine::general_purpose::STANDARD.encode(bytes),
        )),
        LibraryContentEncoding::Text => match as_utf8() {
            Some(text) => Ok(("text", text.to_owned())),
            None => Err(AppError::invalid(
                "encoding",
                "file is not valid UTF-8 text; use encoding \"base64\"",
            )),
        },
        LibraryContentEncoding::Auto => match as_utf8() {
            Some(text) => Ok(("text", text.to_owned())),
            None => Ok((
                "base64",
                base64::engine::general_purpose::STANDARD.encode(bytes),
            )),
        },
    }
}

impl LibraryItemOut {
    fn apply_media(&mut self, w: Option<i32>, h: Option<i32>, ms: Option<i32>) {
        if let (Some(w), Some(h)) = (w, h) {
            self.size = format!("{w}×{h}");
        }
        if let Some(ms) = ms {
            self.seconds = ms / 1000;
        }
    }
}

#[derive(sqlx::FromRow)]
struct SearchLibraryRow {
    id: Uuid,
    kind: String,
    title: String,
    url: String,
    site: String,
    link_status: String,
    width: Option<i32>,
    height: Option<i32>,
    duration_ms: Option<i32>,
    created_at: DateTime<Utc>,
    chat_title: Option<String>,
    persona_name: Option<String>,
}

async fn search_library_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SearchLibraryIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "search_library").await?;

    if input.limit > SEARCH_LIBRARY_MAX {
        return Err(AppError::invalid("limit", format!("at most {SEARCH_LIBRARY_MAX}")).into());
    }
    let row_limit = if input.limit > 0 {
        input.limit
    } else {
        SEARCH_LIBRARY_DEFAULT
    };
    let words: Vec<String> = input.q.split_whitespace().map(str::to_owned).collect();
    if words.len() > SEARCH_LIBRARY_WORDS {
        return Err(
            AppError::invalid("q", format!("use at most {SEARCH_LIBRARY_WORDS} words")).into(),
        );
    }
    let kind_filter: Option<String> = {
        let k = input.kind.trim().to_ascii_lowercase();
        if k.is_empty() {
            None
        } else if LIBRARY_KINDS.contains(&k.as_str()) {
            Some(k)
        } else {
            return Err(AppError::invalid(
                "kind",
                "image, video, diagram, link, file, audio or export",
            )
            .into());
        }
    };

    let rows: Vec<SearchLibraryRow> = sqlx::query_as(
        "SELECT l.id, l.kind, l.title, l.url, l.site, l.link_status, \
                l.width, l.height, l.duration_ms, l.created_at, \
                c.title AS chat_title, p.name AS persona_name \
         FROM library_items l \
         LEFT JOIN chat_sessions c ON c.id = l.chat_id \
         LEFT JOIN personas p ON p.id = l.persona_id \
         WHERE l.workspace_id = $1 AND l.user_id = $2 AND l.kind <> 'document' \
           AND ($3::text IS NULL OR l.kind = $3) \
           AND NOT EXISTS ( \
               SELECT 1 FROM unnest($4::text[]) w \
               WHERE concat_ws(' ', l.title, l.filename, l.note, l.site, l.url, l.summary) NOT ILIKE '%' || w || '%' \
           ) \
         ORDER BY l.created_at DESC, l.id DESC \
         LIMIT $5",
    )
    .bind(ctx.caller.agent.workspace_id)
    .bind(s.user_id)
    .bind(kind_filter.as_deref())
    .bind(&words)
    .bind(row_limit)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let link_status = if r.kind == "link" {
            r.link_status
        } else {
            String::new()
        };
        let mut item = LibraryItemOut {
            item_id: r.id,
            kind: r.kind,
            title: r.title,
            filename: String::new(),
            content_type: String::new(),
            size_bytes: 0,
            detail: String::new(),
            url: r.url,
            site: r.site,
            note: String::new(),
            link_status,
            summary: String::new(),
            size: String::new(),
            seconds: 0,
            persona: r.persona_name.unwrap_or_default(),
            chat: r.chat_title.unwrap_or_default(),
            chat_href: String::new(),
            saved_at: r.created_at.format("%Y-%m-%d").to_string(),
        };
        item.apply_media(r.width, r.height, r.duration_ms);
        out.push(item);
    }

    Ok(json!({ "items": out, "href": "/library" }))
}

#[derive(Deserialize)]
struct ReadLibraryItemIn {
    item_id: Uuid,
    #[serde(default)]
    include_content: bool,
    #[serde(default)]
    encoding: String,
}

async fn read_library_item_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ReadLibraryItemIn = parse_args(args)?;
    let encoding = parse_library_content_encoding(&input.encoding)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "read_library_item").await?;
    let ws = ctx.caller.agent.workspace_id;

    let item: Option<LibraryItem> = sqlx::query_as(
        "SELECT * FROM library_items WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(input.item_id)
    .bind(ws)
    .bind(s.user_id)
    .fetch_optional(&ctx.deps.pool)
    .await?;

    let Some(l) = item.filter(|l| LIBRARY_KINDS.contains(&l.kind.as_str())) else {
        return Err(
            AppError::invalid("item_id", format!("no Library item {}", input.item_id)).into(),
        );
    };

    let (link_status, summary) = if l.kind == "link" {
        (l.link_status, l.summary)
    } else {
        (String::new(), String::new())
    };
    let mut out = LibraryItemOut {
        item_id: l.id,
        kind: l.kind,
        title: l.title,
        filename: l.filename,
        content_type: l.content_type,
        size_bytes: l.size_bytes,
        detail: l.detail,
        url: l.url,
        site: l.site,
        note: l.note,
        link_status,
        summary,
        size: String::new(),
        seconds: 0,
        persona: String::new(),
        chat: String::new(),
        chat_href: String::new(),
        saved_at: l.created_at.format("%Y-%m-%d").to_string(),
    };
    out.apply_media(l.width, l.height, l.duration_ms);

    if let Some(pid) = l.persona_id
        && let Some(p) = get_persona(&ctx.deps.pool, pid, ws, s.user_id).await?
    {
        out.persona = p.name;
    }
    if let Some(cid) = l.chat_id
        && let Some(chat) = get_chat_session(&ctx.deps.pool, cid, ws).await?
        && chat.created_by == s.user_id
    {
        out.chat = chat.title;
        out.chat_href = format!("/chat/{}", chat.id);
    }

    let mut response = json!({ "item": out, "href": "/library" });
    if input.include_content {
        let (_, bytes) = ctx
            .deps
            .services
            .wiki
            .read_library_item(ws, s.user_id, input.item_id, READ_LIBRARY_CONTENT_MAX_BYTES)
            .await
            .map_err(|err| match err {
                AssetError::NoFile => McpError::from(AppError::invalid(
                    "include_content",
                    "this Library item has no stored file to read",
                )),
                AssetError::TooLarge => McpError::from(AppError::invalid(
                    "include_content",
                    "file exceeds the 1 MiB limit for inline reads",
                )),
                AssetError::AttachmentForbidden | AssetError::App(AppError::NotFound) => {
                    McpError::from(AppError::invalid(
                        "item_id",
                        format!("no Library item {}", input.item_id),
                    ))
                }
                AssetError::App(app) => McpError::from(app),
            })?;
        let (enc, content) = encode_library_content(&bytes, encoding)?;
        response["content"] = json!(content);
        response["encoding"] = json!(enc);
        response["content_bytes"] = json!(bytes.len());
    }
    Ok(response)
}

// ---------------------------------------------------------------------------
// Inbox
// ---------------------------------------------------------------------------

const LIST_INBOX_DEFAULT: usize = 30;
const LIST_INBOX_MAX: usize = 100;
const CLEAR_INBOX_MAX: usize = 500;

const LIST_INBOX_SQL: &str = r#"
WITH items AS (
 SELECT ('approval:'||a.id)::text AS id, 'approval'::text AS kind,
 coalesce(nullif(cs.title, ''), 'Chat')::text AS title, a.action_summary AS summary,
 ('/chat/'||cs.id)::text AS href, ''::text AS project, ''::text AS ticket_key, a.created_at,
 a.state <> 'pending' AS resolved, a.agent_id, a.run_id, NULL::uuid AS artifact_id, cs.id::uuid AS chat_id, cs.space_id::uuid AS space_id
 FROM approval_requests a JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND cs.created_by=$2
 UNION ALL
 SELECT ('pr_ci_failed:push:'||pr.id)::text, 'pr_ci_failed'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.failed_checks_count||' failing CI check'||CASE WHEN pf.failed_checks_count=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, ''::text, ''::text, coalesce(pf.ci_failed_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.ci_state='failing' AND pf.failed_checks_count > 0
 UNION ALL
 SELECT ('pr_review_comments:push:'||pr.id)::text, 'pr_review_comments'::text,
 coalesce(nullif(pr.title,''), nullif(cs.title,''), 'Pull request')::text,
 ('PR #'||coalesce(pr.pr_number::text,'')||' has '||pf.unresolved_threads||' unresolved review comment'||CASE WHEN pf.unresolved_threads=1 THEN '' ELSE 's' END)::text,
 ('/chat/'||pr.chat_id)::text, ''::text, ''::text, coalesce(pf.review_updated_at, pf.updated_at)::timestamptz, false,
 pr.agent_id, pr.run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM push_requests pr JOIN chat_sessions cs ON cs.id=pr.chat_id
 JOIN pr_feedback pf ON pf.workspace_id=pr.workspace_id AND pf.pr_url=pr.pr_url
 WHERE pr.workspace_id=$1 AND pr.user_id=$2
 AND NOT cs.archived AND pr.state='pushed' AND pr.pr_url IS NOT NULL AND coalesce(pr.pr_state, 'open') IN ('open', 'draft')
 AND pf.unresolved_threads > 0
 UNION ALL
 SELECT 'pr_approved:'||g.id||':'||(extract(epoch FROM g.approved_at)*1000)::bigint,'pr_approved',g.title,
 'Pull request '||g.repository||'#'||g.number||' approved'||CASE WHEN g.approver<>'' THEN ' by '||g.approver ELSE '' END,
 g.url,'','',g.approved_at,false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM github_pr_approvals g
 WHERE g.workspace_id=$1 AND g.approved_at>now()-interval '14 days'
 UNION ALL
 SELECT 'suggestion:'||v.id,'suggestion',ar.title,v.note,'/wiki/'||ar.path,'','',v.created_at,v.state<>'suggested',
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND v.state IN ('suggested','published','rejected') AND (v.based_on_version_id IS NOT NULL OR v.state <> 'published')
 UNION ALL
 SELECT 'mockup:'||v.id,'mockup',ar.title,
 CASE v.review_state WHEN 'pending' THEN 'Mockup '||v.label||' is waiting for your approval'
 WHEN 'approved' THEN 'Mockup '||v.label||' approved' ELSE 'Changes requested on mockup '||v.label END,
 '/artifacts/'||ar.id||'/review','','',
 v.created_at,(v.review_state<>'pending' OR v.id<>ar.current_version_id),
 CASE WHEN v.created_by_type='agent' THEN v.created_by_id END,NULL::uuid,ar.id,NULL::uuid,NULL::uuid
 FROM artifact_versions v JOIN artifacts ar ON ar.id=v.artifact_id
 WHERE artifact_visible(ar.audience, ar.owner_user_id, $2::uuid) AND ar.workspace_id=$1 AND ar.type='mockup' AND v.review_state IS NOT NULL
 UNION ALL
 SELECT 'scheduled:'||r.id,'scheduled',st.name,CASE WHEN r.state='failed' THEN 'Failed: '||r.error ELSE left(r.summary,240) END,
 coalesce(CASE WHEN st.kind='custom_app' THEN coalesce('/apps/'||ca.slug,'/scheduled') WHEN r.workflow_run_id IS NOT NULL THEN '/workflows/runs/'||r.workflow_run_id WHEN r.chat_id IS NOT NULL AND r.trigger_message_id IS NOT NULL THEN '/chat/'||r.chat_id||'?message='||r.trigger_message_id ELSE '/chat/'||r.chat_id END,'/scheduled'),'','',r.finished_at,false,NULL::uuid,NULL::uuid,NULL::uuid,r.chat_id::uuid,cs.space_id::uuid
 FROM scheduled_task_runs r JOIN scheduled_tasks st ON st.id=r.task_id LEFT JOIN custom_apps ca ON ca.id=st.custom_app_id LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE st.workspace_id=$1 AND st.user_id=$2 AND r.finished_at IS NOT NULL
 AND ((st.kind='custom_app' AND r.state='failed') OR (st.kind<>'custom_app' AND r.state IN ('done','failed')))
 UNION ALL
 SELECT 'connector_approval:'||a.id,'connector_approval',cn.name,'Wants to use '||a.tool,'/chat/'||a.chat_id,'','',a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM connector_approvals a JOIN connectors cn ON cn.id=a.connector_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'secret_approval:'||a.id,'secret_approval',us.name,'Wants to send '||a.method||' to '||coalesce(substring(a.url FROM '^[a-z]+://([^/?#]+)'),a.url),'/chat/'||a.chat_id,'','',a.created_at,a.state<>'pending',NULL::uuid,NULL::uuid,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM user_secret_approvals a JOIN user_secrets us ON us.id=a.secret_id LEFT JOIN chat_sessions cs ON cs.id=a.chat_id
 WHERE a.workspace_id=$1 AND a.user_id=$2 AND a.state='pending'
 UNION ALL
 SELECT 'vm_dep_approval:'||r.id,'vm_dep_approval',
 CASE
   WHEN r.kind='capability' THEN 'VM capability: '||r.capability
   WHEN r.kind='space_packages' THEN 'Update Space Nix packages'
   WHEN r.kind='space_resources' THEN 'Update Space resource limits'
   ELSE 'Install '||coalesce(array_length(r.packages,1),0)::text||' Nix package(s)'
 END,
 coalesce(nullif(r.reason,''), CASE WHEN r.kind='capability' THEN 'Wants to enable '||r.capability ELSE array_to_string(r.packages, ', ') END),
 '/chat/'||r.chat_id,'','',r.created_at,r.state<>'pending',NULL::uuid,r.run_id,NULL::uuid,cs.id::uuid,cs.space_id::uuid
 FROM vm_dependency_requests r LEFT JOIN chat_sessions cs ON cs.id=r.chat_id
 WHERE r.workspace_id=$1 AND r.user_id=$2 AND r.state='pending'
 UNION ALL
 SELECT 'secret_expiring:'||us.id||':'||extract(epoch FROM us.expires_at)::bigint,'secret_expiring',us.name,
 CASE WHEN us.expires_at<=now() THEN 'Expired. Replace it to keep using it.' ELSE 'Expires within a day. Replace it to keep using it.' END,
 '/settings?section=secrets&tab=api&secret='||us.id,'','',us.expires_at-interval '1 day',false,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM user_secrets us
 WHERE us.workspace_id=$1 AND us.user_id=$2 AND us.expires_at<now()+interval '1 day'
 UNION ALL
 SELECT 'workflow_gate:'||s.id,'workflow_gate',wr.name,'A workflow step is waiting for your approval','/workflows/runs/'||wr.id,'','',s.created_at,s.state<>'waiting',NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid,NULL::uuid
 FROM workflow_steps s JOIN workflow_runs wr ON wr.id=s.run_id
 WHERE wr.workspace_id=$1 AND wr.user_id=$2 AND (s.state='waiting' OR s.decision<>'')
 UNION ALL
 SELECT ('budget_paused:'||cs.id)::text, 'budget_paused'::text,
 coalesce(nullif(cs.title, ''), 'Child thread')::text,
 CASE cs.budget_paused_reason
   WHEN 'rate_limit' THEN 'Paused after hitting a provider rate limit — continue when ready or stop & summarize'
   ELSE 'Paused after reaching its token budget cap (' || coalesce(cs.token_budget_cap::text, 'cap') || ' tokens) — continue with more tokens or stop & summarize'
 END::text,
 ('/chat/'||cs.id)::text, ''::text, ''::text, cs.updated_at,
 (cs.coordinator_state <> 'paused_budget'), cs.agent_id, cs.current_run_id, NULL::uuid, cs.id::uuid, cs.space_id::uuid
 FROM chat_sessions cs
 WHERE cs.workspace_id=$1 AND cs.created_by=$2
   AND cs.parent_coordinator_chat_id IS NOT NULL AND NOT cs.archived
   AND cs.coordinator_state='paused_budget'
 UNION ALL
 SELECT ('space_memory_proposal:'||smp.id)::text, 'space_memory_proposal'::text,
 smp.title::text,
 coalesce(nullif(smp.why, ''), left(smp.fact, 240))::text,
 ('/spaces/'||smp.space_id)::text, ''::text, ''::text, smp.created_at,
 (smp.state <> 'pending'), NULL::uuid, smp.run_id, NULL::uuid, smp.coordinator_chat_id::uuid, smp.space_id::uuid
 FROM space_memory_proposals smp
 WHERE smp.workspace_id=$1 AND smp.user_id=$2 AND smp.state='pending'
 UNION ALL
 SELECT ('skill_proposal:'||sp.id)::text, 'skill_proposal'::text,
 CASE sp.kind
   WHEN 'curator_cleanup' THEN 'Remove stale skill: '||sp.name
   WHEN 'auto_mined' THEN 'Learned skill: '||sp.name
   ELSE 'Skill proposal: '||sp.name
 END::text,
 coalesce(nullif(sp.evidence_summary,''), nullif(sp.rationale,''), left(sp.description, 240))::text,
 CASE
   WHEN sp.chat_id IS NOT NULL THEN '/chat/'||sp.chat_id
   WHEN sp.scope='space' AND sp.target_id<>'' THEN '/spaces/'||sp.target_id
   ELSE '/settings?section=personas'
 END::text,
 ''::text, ''::text, sp.created_at,
 (sp.status <> 'pending'), NULL::uuid, sp.source_run_id, NULL::uuid, sp.chat_id::uuid, cs.space_id::uuid
 FROM skill_proposals sp LEFT JOIN chat_sessions cs ON cs.id=sp.chat_id
 WHERE sp.workspace_id=$1 AND sp.status='pending'
   AND (sp.chat_id IS NULL OR cs.created_by=$2)
 UNION ALL
 SELECT 'goal_paused:'||gr.id, 'goal_paused'::text,
  ('Goal paused: '||gr.title)::text,
  coalesce(nullif(gr.pause_summary,''), 'Goal run paused and needs your input.')::text,
  ('/chat/'||gr.chat_id)::text,
  ''::text, ''::text, gr.updated_at,
  false::boolean, cs.agent_id, cs.current_run_id, NULL::uuid, gr.chat_id::uuid, cs.space_id::uuid
 FROM goal_runs gr JOIN chat_sessions cs ON cs.id=gr.chat_id
 WHERE gr.workspace_id=$1 AND gr.status='paused_needs_you' AND cs.created_by=$2
)
SELECT items.id, items.kind, items.title, items.summary, items.href, items.project, items.ticket_key, items.created_at, items.resolved,
 items.chat_id, items.space_id, coalesce(ag.handle,'')::text AS agent_handle,
 false::boolean AS read,
 (count(*) FILTER (WHERE NOT items.resolved) OVER ())::int AS unread_count
FROM items LEFT JOIN inbox_reads rd ON rd.user_id=$2 AND rd.item_id=items.id
LEFT JOIN agents ag ON ag.id=items.agent_id
WHERE ($3::text IS NULL OR items.project=$3)
  AND ($4::uuid IS NULL OR items.space_id=$4)
  AND (rd.read_at IS NULL OR rd.read_at<items.created_at)
ORDER BY items.resolved,
 CASE WHEN items.kind IN ('merged','pr_approved') OR (items.kind='scheduled' AND items.summary NOT LIKE 'Failed: %') THEN 2 WHEN items.kind='mention' THEN 1 ELSE 0 END,
 items.created_at DESC,items.id LIMIT 500
"#;

#[derive(sqlx::FromRow)]
struct InboxRow {
    id: String,
    kind: String,
    title: String,
    summary: String,
    href: String,
    project: String,
    ticket_key: String,
    created_at: DateTime<Utc>,
    resolved: bool,
    chat_id: Option<Uuid>,
    space_id: Option<Uuid>,
    agent_handle: String,
    read: bool,
    unread_count: i32,
}

#[derive(Deserialize)]
struct ListInboxIn {
    #[serde(default)]
    project: String,
    #[serde(default)]
    space_id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    include_resolved: bool,
    #[serde(default)]
    limit: usize,
}

#[derive(Serialize)]
struct InboxItemOut {
    id: String,
    kind: String,
    needs_you: bool,
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    summary: String,
    href: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    project: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    ticket: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    chat_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    space_id: String,
    at: String,
    read: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    resolved: bool,
}

async fn list_inbox_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ListInboxIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_inbox").await?;

    if input.limit > LIST_INBOX_MAX {
        return Err(AppError::invalid("limit", format!("at most {LIST_INBOX_MAX}")).into());
    }
    let limit = if input.limit == 0 {
        LIST_INBOX_DEFAULT
    } else {
        input.limit
    };
    let project_filter: Option<String> = {
        let p = input.project.trim();
        if p.is_empty() {
            None
        } else {
            Some(p.to_owned())
        }
    };
    let space_filter: Option<Uuid> = {
        let raw = input.space_id.trim();
        if raw.is_empty() {
            None
        } else {
            Some(
                Uuid::parse_str(raw)
                    .map_err(|_| AppError::invalid("space_id", "must be a valid UUID"))?,
            )
        }
    };

    let rows: Vec<InboxRow> = sqlx::query_as(LIST_INBOX_SQL)
        .bind(ctx.caller.agent.workspace_id)
        .bind(s.user_id)
        .bind(project_filter.as_deref())
        .bind(space_filter)
        .fetch_all(&ctx.deps.pool)
        .await?;

    let kind = input.kind.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    let mut unread = 0i32;
    for r in rows {
        unread = r.unread_count;
        if ((r.resolved || r.read) && !input.include_resolved)
            || (!kind.is_empty() && r.kind != kind)
        {
            continue;
        }
        if out.len() == limit {
            break;
        }
        let needs_you = inbox_needs_you(&r.kind, &r.summary);
        out.push(InboxItemOut {
            id: r.id,
            kind: r.kind,
            needs_you,
            title: r.title,
            summary: r.summary,
            href: r.href,
            project: r.project,
            ticket: r.ticket_key,
            agent: r.agent_handle,
            chat_id: r.chat_id.map(|u| u.to_string()).unwrap_or_default(),
            space_id: r.space_id.map(|u| u.to_string()).unwrap_or_default(),
            at: r.created_at.to_rfc3339(),
            read: r.read,
            resolved: r.resolved,
        });
    }

    Ok(json!({ "items": out, "unread": unread, "href": "/inbox" }))
}

#[derive(Deserialize)]
struct ClearInboxIn {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    space_id: String,
    #[serde(default)]
    ids: Vec<String>,
}

async fn clear_inbox_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ClearInboxIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "clear_inbox").await?;

    let ids: Vec<String> = if !input.ids.is_empty() {
        if input.ids.len() > CLEAR_INBOX_MAX {
            return Err(
                AppError::invalid("ids", format!("at most {CLEAR_INBOX_MAX} item ids")).into(),
            );
        }
        let mut seen = HashSet::with_capacity(input.ids.len());
        let mut deduped = Vec::with_capacity(input.ids.len());
        for raw in input.ids {
            let id = raw.trim().to_owned();
            if id.is_empty() || id.len() > 200 {
                return Err(AppError::invalid("ids", "invalid item id").into());
            }
            if seen.insert(id.clone()) {
                deduped.push(id);
            }
        }
        deduped
    } else {
        let scope = {
            let sc = input.scope.trim().to_ascii_lowercase();
            if sc.is_empty() {
                "needs_you".to_owned()
            } else {
                sc
            }
        };
        if !matches!(scope.as_str(), "all" | "needs_you" | "updates") {
            return Err(AppError::invalid("scope", "must be needs_you, updates, or all").into());
        }
        let project_filter: Option<String> = {
            let p = input.project.trim();
            if p.is_empty() {
                None
            } else {
                Some(p.to_owned())
            }
        };
        let space_filter: Option<Uuid> = {
            let raw = input.space_id.trim();
            if raw.is_empty() {
                None
            } else {
                Some(
                    Uuid::parse_str(raw)
                        .map_err(|_| AppError::invalid("space_id", "must be a valid UUID"))?,
                )
            }
        };
        let rows: Vec<InboxRow> = sqlx::query_as(LIST_INBOX_SQL)
            .bind(ctx.caller.agent.workspace_id)
            .bind(s.user_id)
            .bind(project_filter.as_deref())
            .bind(space_filter)
            .fetch_all(&ctx.deps.pool)
            .await?;

        let mut matched = Vec::with_capacity(rows.len());
        for r in rows {
            if r.resolved || r.read {
                continue;
            }
            let needs_you = inbox_needs_you(&r.kind, &r.summary);
            if scope == "needs_you" && !needs_you {
                continue;
            }
            if scope == "updates" && needs_you {
                continue;
            }
            matched.push(r.id);
        }
        matched
    };

    if ids.is_empty() {
        return Ok(json!({ "cleared_count": 0, "cleared_ids": Vec::<String>::new() }));
    }

    sqlx::query(
        "INSERT INTO inbox_reads (user_id, item_id, read_at) \
         SELECT $1::uuid, unnest($2::text[]), clock_timestamp() \
         ON CONFLICT (user_id, item_id) DO UPDATE SET read_at = clock_timestamp()",
    )
    .bind(s.user_id)
    .bind(&ids)
    .execute(&ctx.deps.pool)
    .await?;

    Ok(json!({ "cleared_count": ids.len(), "cleared_ids": ids }))
}

// ---------------------------------------------------------------------------
// Research
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SubmitFindingsIn {
    #[serde(default)]
    findings: Vec<ResearchFinding>,
}

async fn submit_findings_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SubmitFindingsIn = parse_args(args)?;
    let Some(run_id) = ctx.caller.run_id else {
        return Err(McpError::conflict(
            "submit_findings only works in a research run",
        ));
    };
    let n = ctx
        .deps
        .runs
        .submit_research_findings(run_id, input.findings)
        .await?;
    Ok(json!({ "findings_saved": n }))
}

async fn submit_research_report_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ResearchReport = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "submit_research_report").await?;
    let (job, sp) = ctx
        .deps
        .runs
        .save_research_report(&ctx.caller, s.chat_id, input)
        .await?;
    let mut out = Map::new();
    out.insert("saved".to_owned(), json!(true));
    out.insert("artifact_id".to_owned(), json!(job.report_artifact_id));
    if !sp.space.is_empty() {
        let msg = if sp.added {
            format!("Added to the sources of the space {:?}.", sp.space)
        } else {
            format!(
                "Not added to the space {:?}: {}. Tell the person.",
                sp.space, sp.reason
            )
        };
        out.insert("space_source".to_owned(), json!(msg));
    }
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Workflows
// ---------------------------------------------------------------------------

async fn list_workflows_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_workflows").await?;
    let rows: Vec<Workflow> = sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, draft, published, \
                published_version, created_at, updated_at \
         FROM workflows \
         WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY updated_at DESC, id LIMIT 200",
    )
    .bind(ctx.caller.agent.workspace_id)
    .bind(s.user_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let out: Vec<Value> = rows
        .into_iter()
        .map(|w| {
            json!({
                "id": w.id,
                "name": w.name,
                "description": w.description,
                "published_version": w.published_version,
            })
        })
        .collect();
    Ok(json!({ "workflows": out }))
}

#[derive(Deserialize)]
struct ReadWorkflowIn {
    workflow_id: Uuid,
}

async fn read_workflow_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ReadWorkflowIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "read_workflow").await?;
    let Some(w) = wf_store::get_workflow(
        &ctx.deps.pool,
        input.workflow_id,
        ctx.caller.agent.workspace_id,
        s.user_id,
    )
    .await?
    else {
        return Err(McpError::not_found("not found"));
    };
    let g = parse_workflow_graph(&w.draft)?;
    let issues = validate_workflow(&g);
    Ok(json!({
        "id": w.id,
        "name": w.name,
        "description": w.description,
        "published_version": w.published_version,
        "draft": g,
        "issues": issues,
    }))
}

#[derive(Deserialize)]
struct ProposeWorkflowEditIn {
    #[serde(default)]
    workflow_id: Option<Uuid>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    ops: Vec<WorkflowOp>,
}

async fn propose_workflow_edit_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeWorkflowEditIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "propose_workflow_edit").await?;
    let ws = ctx.caller.agent.workspace_id;
    let chat = get_chat_session(&ctx.deps.pool, s.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("chat not found"))?;
    let mut conn = ctx.deps.pool.acquire().await?;
    let can = speaker_can_create_workflows(&mut conn, &chat).await?;
    drop(conn);
    if !can {
        return Err(McpError::conflict(
            "This persona can't create workflows; tell the person it isn't enabled in Manage personas.",
        ));
    }
    let proposal = ctx
        .deps
        .runs
        .propose_workflow_edit(
            ws,
            s.user_id,
            Some(s.chat_id),
            WorkflowProposalInput {
                workflow_id: input.workflow_id,
                name: input.name,
                description: input.description,
                summary: input.summary,
                ops: input.ops,
            },
        )
        .await?;
    Ok(json!({
        "proposed": true,
        "workflow_id": proposal.workflow_id,
        "proposal_id": proposal.id,
        "workflows_url": format!("/workflows/{}", proposal.workflow_id),
        "state": "waiting for the person to apply it",
    }))
}

#[derive(Deserialize)]
struct SubmitWorkflowOutputIn {
    #[serde(default)]
    output: String,
    #[serde(default)]
    check: String,
}

async fn submit_workflow_output_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SubmitWorkflowOutputIn = parse_args(args)?;
    let Some(run_id) = ctx.caller.run_id else {
        return Err(McpError::conflict(
            "submit_workflow_output only works in a workflow step",
        ));
    };
    ctx.deps
        .runs
        .submit_workflow_output(run_id, &input.output, &input.check)
        .await?;
    Ok(json!({ "saved": true }))
}

// ---------------------------------------------------------------------------
// Learning
// ---------------------------------------------------------------------------

const MAX_MISSED_CHECKS: usize = 10;

fn require_course_run(caller: &Caller) -> Result<Uuid, McpError> {
    caller
        .run_id
        .ok_or_else(|| McpError::conflict("this tool only works in a course run"))
}

async fn submit_outline_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let run_id = require_course_run(&ctx.caller)?;
    let outline: CourseOutline = parse_args(args)?;
    let n = ctx.deps.runs.submit_course_outline(run_id, outline).await?;
    Ok(json!({ "saved": true, "lessons": n }))
}

async fn submit_lesson_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let run_id = require_course_run(&ctx.caller)?;
    let lesson: LessonSubmission = parse_args(args)?;
    ctx.deps.runs.submit_course_lesson(run_id, lesson).await?;
    Ok(json!({ "saved": true }))
}

#[derive(Deserialize)]
struct SubmitReviewIn {
    #[serde(default)]
    reviews: Vec<LessonReview>,
}

async fn submit_review_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let run_id = require_course_run(&ctx.caller)?;
    let input: SubmitReviewIn = parse_args(args)?;
    ctx.deps
        .runs
        .submit_course_reviews(run_id, &input.reviews)
        .await?;
    Ok(json!({ "saved": input.reviews.len() }))
}

#[derive(Serialize)]
struct LearningModuleOut {
    module_id: Uuid,
    topic: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    goal: String,
    level: String,
    state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    current_lesson: String,
    started_at: String,
    href: String,
}

fn to_learning_module(c: &LearningCourse) -> LearningModuleOut {
    LearningModuleOut {
        module_id: c.id,
        topic: c.topic.clone(),
        goal: c.goal.clone(),
        level: c.level.clone(),
        state: c.state.clone(),
        current_lesson: c.current_lesson.clone(),
        started_at: c.created_at.to_rfc3339(),
        href: format!("/learn/{}", c.id),
    }
}

async fn list_learning_modules_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_learning_modules").await?;
    let rows: Vec<LearningCourse> = sqlx::query_as(
        "SELECT id, workspace_id, user_id, chat_id, research_job_id, topic, goal, level, \
                minutes_budget, state, error, round, max_sources, max_minutes, max_cost_micros, \
                outline, current_lesson, created_at, ready_at, part, origin_chat_id, origin_run_id \
         FROM learning_courses \
         WHERE workspace_id = $1 AND user_id = $2 \
         ORDER BY created_at DESC, id DESC LIMIT 100",
    )
    .bind(ctx.caller.agent.workspace_id)
    .bind(s.user_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let modules: Vec<LearningModuleOut> = rows.iter().map(to_learning_module).collect();
    Ok(json!({ "modules": modules, "href": "/learn" }))
}

#[derive(Deserialize)]
struct LearningProgressIn {
    module_id: Uuid,
}

#[derive(Serialize)]
struct LessonProgressOut {
    key: String,
    title: String,
    status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    progress: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    current: bool,
}

async fn get_learning_progress_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: LearningProgressIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "get_learning_progress").await?;

    let Some(course) = learning_store::get_learning_course(
        &ctx.deps.pool,
        input.module_id,
        ctx.caller.agent.workspace_id,
        s.user_id,
    )
    .await?
    else {
        return Err(AppError::invalid(
            "module_id",
            format!("no learning module {}", input.module_id),
        )
        .into());
    };

    let lessons = learning_store::list_learning_lessons(&ctx.deps.pool, course.id).await?;
    let check_rows = learning_store::list_learning_checks(&ctx.deps.pool, course.id).await?;
    let attempt_rows =
        learning_store::list_learning_attempts(&ctx.deps.pool, course.id, course.user_id).await?;

    let mut checks_by_lesson: HashMap<Uuid, Vec<LearningCheck>> = HashMap::new();
    for k in &check_rows {
        checks_by_lesson
            .entry(k.lesson_id)
            .or_default()
            .push(k.clone());
    }
    let mut attempts_by_check: HashMap<Uuid, Vec<LearningAttempt>> = HashMap::new();
    for a in attempt_rows {
        attempts_by_check.entry(a.check_id).or_default().push(a);
    }

    let mut out = Vec::with_capacity(lessons.len());
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut studyable = 0usize;
    for l in &lessons {
        let mut row = LessonProgressOut {
            key: l.key.clone(),
            title: l.title.clone(),
            status: l.status.clone(),
            progress: String::new(),
            current: l.key == course.current_lesson,
        };
        let lesson_checks = checks_by_lesson.get(&l.id);
        if l.status != "known"
            && let Some(kc) = lesson_checks
            && !kc.is_empty()
        {
            studyable += 1;
            let prog = lesson_progress(kc, &attempts_by_check);
            row.progress = prog.to_owned();
            *counts.entry(prog).or_insert(0) += 1;
        }
        out.push(row);
    }

    let mut missed = Vec::new();
    for k in &check_rows {
        let (mut wrong, mut right) = (false, false);
        if let Some(atts) = attempts_by_check.get(&k.id) {
            for a in atts {
                if let Some(c) = a.correct {
                    wrong = wrong || !c;
                    right = right || c;
                }
            }
        }
        if wrong && !right && missed.len() < MAX_MISSED_CHECKS {
            missed.push(k.prompt.clone());
        }
    }

    let solid = *counts.get("solid").unwrap_or(&0);
    let complete = *counts.get("complete").unwrap_or(&0) + solid;

    Ok(json!({
        "module": to_learning_module(&course),
        "lessons": out,
        "studyable": studyable,
        "complete": complete,
        "solid": solid,
        "still_missed": missed,
    }))
}

// ---------------------------------------------------------------------------
// Triggers
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ListTriggersIn {
    #[serde(default)]
    include_events: bool,
}

async fn list_triggers_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ListTriggersIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "list_triggers").await?;
    let ws = ctx.caller.agent.workspace_id;
    let triggers = ctx.deps.runs.list_triggers(ws, s.user_id).await?;
    let mut out = Map::new();
    out.insert("triggers".to_owned(), serde_json::to_value(triggers)?);
    out.insert(
        "templates".to_owned(),
        serde_json::to_value(automation_templates())?,
    );
    if input.include_events {
        let events = ctx
            .deps
            .runs
            .list_automation_events(ws, s.user_id, None, 20)
            .await?;
        out.insert("recent_events".to_owned(), serde_json::to_value(events)?);
    }
    Ok(Value::Object(out))
}

#[derive(Deserialize)]
struct ProposeTriggerIn {
    workflow_id: Uuid,
    #[serde(default)]
    space_id: Option<Uuid>,
    name: String,
    kind: String,
    #[serde(default)]
    filter: Option<BTreeMap<String, String>>,
    #[serde(default)]
    cooldown_seconds: Option<i32>,
    #[serde(default)]
    max_runs_per_hour: Option<i32>,
}

async fn propose_trigger_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeTriggerIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "propose_trigger").await?;
    let ws = ctx.caller.agent.workspace_id;
    let chat = get_chat_session(&ctx.deps.pool, s.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("chat not found"))?;
    let mut conn = ctx.deps.pool.acquire().await?;
    let can = speaker_can_create_workflows(&mut conn, &chat).await?;
    drop(conn);
    if !can {
        return Err(McpError::conflict(
            "This persona can't create workflows or automation triggers; tell the person it isn't enabled in Manage personas.",
        ));
    }
    let (trig, secret) = ctx
        .deps
        .runs
        .create_trigger(
            ws,
            s.user_id,
            TriggerCreateInput {
                workflow_id: input.workflow_id,
                space_id: input.space_id,
                name: input.name,
                kind: input.kind,
                filter: input.filter,
                enabled: Some(false),
                cooldown_seconds: input.cooldown_seconds,
                max_runs_per_hour: input.max_runs_per_hour,
            },
        )
        .await?;

    let mut resp = Map::new();
    resp.insert("proposed".to_owned(), json!(true));
    resp.insert("trigger".to_owned(), serde_json::to_value(trig)?);
    resp.insert("workflows_url".to_owned(), json!("/workflows"));
    resp.insert(
        "state".to_owned(),
        json!(
            "created disabled — ask the person to review and enable it in Workflows › Automations"
        ),
    );
    if !secret.is_empty() {
        resp.insert(
            "note".to_owned(),
            json!("Webhook secret was minted; the person can rotate or copy it in Workflows › Automations."),
        );
    }
    Ok(Value::Object(resp))
}

#[derive(Deserialize)]
struct TestTriggerIn {
    trigger_id: Uuid,
    #[serde(default)]
    payload: Option<Map<String, Value>>,
}

async fn test_trigger_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: TestTriggerIn = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "test_trigger").await?;
    let res = ctx
        .deps
        .runs
        .test_trigger(
            ctx.caller.agent.workspace_id,
            s.user_id,
            input.trigger_id,
            input.payload,
            true,
        )
        .await?;
    Ok(serde_json::to_value(res)?)
}

// ---------------------------------------------------------------------------
// CodeGraph
// ---------------------------------------------------------------------------

async fn codegraph_blast_radius_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeGraphBlastRadiusRequest = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "codegraph_blast_radius").await?;
    let Some(provider) = &ctx.deps.codegraph_provider else {
        return Err(McpError::conflict("CodeGraph Explorer is unavailable"));
    };
    let mut out = provider
        .blast_radius(ctx.caller.agent.workspace_id, s.user_id, input)
        .await?;
    if let Some(obj) = out.as_object_mut() {
        obj.entry("url".to_owned())
            .or_insert_with(|| json!("/codegraph"));
    }
    Ok(out)
}

async fn codegraph_package_deps_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeGraphPackageDepsRequest = parse_args(args)?;
    let s = person_chat_scope(&ctx.deps, &ctx.caller, "codegraph_package_deps").await?;
    let Some(provider) = &ctx.deps.codegraph_provider else {
        return Err(McpError::conflict("CodeGraph Explorer is unavailable"));
    };
    let mut out = provider
        .package_deps(ctx.caller.agent.workspace_id, s.user_id, input)
        .await?;
    if let Some(obj) = out.as_object_mut() {
        obj.entry("url".to_owned())
            .or_insert_with(|| json!("/codegraph"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ASIDE_TOOLS;

    const EXPECTED_PARITY_TOOLS: &[&str] = &[
        "search_library",
        "read_library_item",
        "list_inbox",
        "clear_inbox",
        "submit_findings",
        "submit_research_report",
        "list_workflows",
        "read_workflow",
        "propose_workflow_edit",
        "submit_workflow_output",
        "submit_outline",
        "submit_lesson",
        "submit_review",
        "list_learning_modules",
        "get_learning_progress",
        "list_triggers",
        "propose_trigger",
        "test_trigger",
        "codegraph_blast_radius",
        "codegraph_package_deps",
    ];

    #[test]
    fn registers_all_20_parity_tools_with_valid_schemas_and_read_only_flags() {
        let mut reg = ToolRegistry::new();
        register(&mut reg);
        assert_eq!(reg.len(), EXPECTED_PARITY_TOOLS.len());

        let aside: HashSet<&str> = ASIDE_TOOLS.iter().copied().collect();
        for &name in EXPECTED_PARITY_TOOLS {
            let def = reg
                .get(name)
                .unwrap_or_else(|| panic!("missing parity tool {name}"));
            assert!(
                !def.description.trim().is_empty(),
                "{name}: empty description"
            );
            assert_eq!(def.input_schema["type"], "object", "{name}: schema type");
            if aside.contains(name) {
                assert!(def.read_only, "aside tool {name} must be read_only");
            }
        }
        for mutating in [
            "clear_inbox",
            "submit_findings",
            "submit_research_report",
            "propose_workflow_edit",
            "submit_workflow_output",
            "submit_outline",
            "submit_lesson",
            "submit_review",
            "propose_trigger",
            "test_trigger",
        ] {
            assert!(
                !reg.get(mutating).expect(mutating).read_only,
                "mutating tool {mutating} must have read_only = false"
            );
        }
    }

    #[test]
    fn no_duplicate_tool_names_across_full_default_registry() {
        let reg = ToolRegistry::default_phase3a();
        for &name in EXPECTED_PARITY_TOOLS {
            assert!(reg.get(name).is_some(), "missing {name} in default_phase3a");
        }
        let unique: HashSet<&str> = reg.all().iter().map(|t| t.name.as_str()).collect();
        assert_eq!(unique.len(), reg.len());
    }

    #[test]
    fn library_kinds_include_file_audio_and_export_but_not_document() {
        for kind in [
            "image", "video", "diagram", "link", "file", "audio", "export",
        ] {
            assert!(LIBRARY_KINDS.contains(&kind), "missing kind {kind}");
        }
        assert!(!LIBRARY_KINDS.contains(&"document"));
    }

    #[test]
    fn read_library_item_schema_exposes_include_content_and_encoding() {
        let mut reg = ToolRegistry::new();
        register(&mut reg);
        let search = reg.get("search_library").expect("search_library");
        assert!(
            search.input_schema["properties"]["kind"]["description"]
                .as_str()
                .unwrap()
                .contains("file")
        );
        let read = reg.get("read_library_item").expect("read_library_item");
        assert_eq!(
            read.input_schema["properties"]["include_content"]["type"],
            "boolean"
        );
        assert_eq!(
            read.input_schema["properties"]["encoding"]["type"],
            "string"
        );
    }

    #[test]
    fn parse_and_encode_library_content_handles_text_binary_and_invalid_encoding() {
        assert_eq!(
            parse_library_content_encoding("").unwrap(),
            LibraryContentEncoding::Auto
        );
        assert_eq!(
            parse_library_content_encoding(" TEXT ").unwrap(),
            LibraryContentEncoding::Text
        );
        assert_eq!(
            parse_library_content_encoding("Base64").unwrap(),
            LibraryContentEncoding::Base64
        );
        assert!(parse_library_content_encoding("utf16").is_err());

        assert_eq!(
            encode_library_content(b"hello\nworld", LibraryContentEncoding::Auto).unwrap(),
            ("text", "hello\nworld".to_owned())
        );
        assert_eq!(
            encode_library_content(b"hello", LibraryContentEncoding::Base64).unwrap(),
            ("base64", "aGVsbG8=".to_owned())
        );

        let binary = [0x89, 0x50, 0x4e, 0x47, 0x00, 0xff];
        assert_eq!(
            encode_library_content(&binary, LibraryContentEncoding::Auto).unwrap(),
            (
                "base64",
                base64::engine::general_purpose::STANDARD.encode(binary)
            )
        );
        assert!(encode_library_content(&binary, LibraryContentEncoding::Text).is_err());
    }
}
