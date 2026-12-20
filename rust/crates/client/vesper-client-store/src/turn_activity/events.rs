//! Tool classification, target extraction, narration & thinking heading parsing, and memory diff
//! extraction, ported from `ChatTurnActivity.swift`.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::fold::{TaIntentTag, TaMemoryDiff, TaMemoryDiffAction};
use super::shell;

pub const REPLY_BLOCK_TOOL: &str = "reply_block";

/// A single raw run event passed across FFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaRunEvent {
    pub seq: i64,
    pub event_type: String,
    pub at: String,
    pub payload_json: String,
}

/// A tool call correlated with its result.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaToolCall {
    pub key: i64,
    pub tool: String,
    pub input_json: String,
    pub done: bool,
    pub output: Option<String>,
    pub failed: bool,
}

/// Activity scene kind raw value + human-readable status phrase.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct TaStatusInfo {
    pub kind: String,
    pub phrase: String,
}

impl TaStatusInfo {
    pub fn new(kind: &str, phrase: impl Into<String>) -> Self {
        Self {
            kind: kind.to_string(),
            phrase: phrase.into(),
        }
    }
}

/// Parsed mid-turn narration with optional `"New approach:"` / `"Surprise:"` tag.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaParsedNarration {
    pub tag: Option<TaIntentTag>,
    pub text: String,
}

const BOOKKEEPING: &[&str] = &[
    "TodoWrite",
    "todowrite",
    "TaskCreate",
    "TaskUpdate",
    "TaskList",
    "TaskGet",
    "set_plan",
    "ToolSearch",
    "search_tools",
    "Skill",
    "set_chat_title",
    "whoami",
];

/// Quiet metadata/memory calls that do not elevate a casual conversation out of `PureChat`.
const QUIET_TIER_HOUSEKEEPING: &[&str] = &[
    "read_memory",
    "save_memory",
    "update_memory",
    "forget_memory",
    "search_memory",
    "recall_context",
    "list_spaces",
];

/// Fast read-only lookups attributed by the `Sources` pill in `GroundedChat` without opening
/// the full Work Log Inspector.
const GROUNDED_LOOKUP_TOOLS: &[&str] = &[
    "search_knowledge",
    "read_page",
    "page_outline",
    "get_backlinks",
    "read_artifact",
    "list_pages",
    "search_library",
    "read_library_item",
    "web_search",
    "fetch_url",
    "list_saved_links",
    "search_chats",
    "read_chat",
    "list_calendar_events",
    "mail_search",
    "mail_list_messages",
    "mail_read_thread",
    "list_reminders",
    "list_bases",
    "query_base",
    "search_workspace",
];

/// Dynamic progressive-escalation tier for a single turn across all harnesses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaTurnTier {
    /// Zero tools or invisible housekeeping only (no Work Log button, no right pane).
    PureChat,
    /// 1–2 quick read-only lookups attributed by the `Sources` pill (still single-pane).
    GroundedChat,
    /// Execution, mutations, subagents, failures, pivots, or 3+ non-housekeeping steps.
    RealWork,
}

pub fn is_quiet_tier_housekeeping(tool: &str) -> bool {
    let bare = bare_tool(tool);
    is_bookkeeping(&bare) || QUIET_TIER_HOUSEKEEPING.contains(&bare.as_str())
}

pub fn is_grounded_lookup_tool(tool: &str) -> bool {
    let bare = bare_tool(tool);
    GROUNDED_LOOKUP_TOOLS.contains(&bare.as_str())
}

/// Classifies a turn from canonical bare tool names and structural execution signals.
/// Vendor-agnostic: never inspects harness provider IDs.
#[uniffi::export]
pub fn ta_classify_turn_tier(
    tool_names: Vec<String>,
    has_subagents: bool,
    has_failed_tool: bool,
    has_mid_turn_pivot: bool,
) -> TaTurnTier {
    if has_subagents || has_failed_tool || has_mid_turn_pivot {
        return TaTurnTier::RealWork;
    }
    let mut lookup_count = 0usize;
    for tool in &tool_names {
        let bare = bare_tool(tool);
        if is_bookkeeping(&bare) || QUIET_TIER_HOUSEKEEPING.contains(&bare.as_str()) {
            continue;
        }
        if GROUNDED_LOOKUP_TOOLS.contains(&bare.as_str()) {
            lookup_count += 1;
            if lookup_count > 2 {
                return TaTurnTier::RealWork;
            }
            continue;
        }
        return TaTurnTier::RealWork;
    }
    if lookup_count == 0 {
        TaTurnTier::PureChat
    } else {
        TaTurnTier::GroundedChat
    }
}

const FAILABLE_KINDS: &[&str] = &[
    "tests",
    "build",
    "install",
    "commit",
    "push",
    "pull-request",
    "github",
    "terminal",
    "connector",
    "secret",
    "image",
];

pub fn is_bookkeeping(tool: &str) -> bool {
    let bare = bare_tool(tool);
    BOOKKEEPING.contains(&bare.as_str())
}

pub fn is_failable_kind(kind: &str) -> bool {
    FAILABLE_KINDS.contains(&kind)
}

pub fn json_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u).ok()
            } else {
                n.as_f64()
                    .filter(|d| d.is_finite())
                    .map(|d| d.round() as i64)
            }
        }
        _ => None,
    }
}

pub fn json_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

pub fn val_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Value::as_str)
}

/// Strips MCP server / harness prefixes to yield the canonical bare tool name.
pub fn bare_tool(tool: &str) -> String {
    if let Some(after_prefix) = tool.strip_prefix("mcp__")
        && let Some(sep) = after_prefix.find("__")
    {
        let server = &after_prefix[..sep];
        let name = &after_prefix[sep + 2..];
        return if server == "vesper" || server == "lazyagents" {
            name.to_string()
        } else {
            format!("{server}.{name}")
        };
    }
    for prefix in [
        "mcp_vesper_",
        "mcp_lazyagents_",
        "vesper.",
        "vesper_",
        "lazyagents.",
        "lazyagents_",
    ] {
        if let Some(rest) = tool.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    tool.to_string()
}

/// Derives the activity scene kind and human-readable status phrase for any tool call.
pub fn status_of_tool(raw_tool: &str, input: &Value) -> TaStatusInfo {
    let tool = bare_tool(raw_tool);
    match tool.as_str() {
        // Knowledge
        "read_page" | "read_artifact" | "get_backlinks" | "search_knowledge" | "find_pattern"
        | "list_pages" | "page_outline" | "list_page_versions" | "list_page_reviews"
        | "knowledge_graph" | "list_imports" => {
            TaStatusInfo::new("wiki", "looking through the wiki")
        }
        "write_note" | "create_page" | "patch_page" | "capture_note" | "daily_note"
        | "set_properties" | "suggest_links" | "librarian_pass" => {
            TaStatusInfo::new("wiki", "writing a wiki note")
        }
        "move_page" | "move_folder" => TaStatusInfo::new("wiki", "moving pages"),
        "delete_page" | "delete_folder" => TaStatusInfo::new("wiki", "deleting pages"),
        "file_capture" => TaStatusInfo::new("wiki", "filing a note"),
        "restore_page_version" => TaStatusInfo::new("wiki", "restoring an earlier version"),
        "attach_file" => TaStatusInfo::new("wiki", "attaching a file"),
        "withdraw_suggestion" => TaStatusInfo::new("wiki", "withdrawing a suggestion"),
        "set_page_controls" => TaStatusInfo::new("wiki", "changing a page's settings"),
        "attach_chat_to_page" | "promote_canvas" => {
            TaStatusInfo::new("wiki", "saving to Knowledge")
        }
        "import_vault" | "confirm_import" | "cancel_import" | "undo_import" => {
            TaStatusInfo::new("wiki", "working on a vault import")
        }
        "list_bases" | "query_base" => TaStatusInfo::new("wiki", "querying a Knowledge base"),
        "create_base" => TaStatusInfo::new("wiki", "setting up a Knowledge base"),
        "update_base_properties" => TaStatusInfo::new("wiki", "updating page properties"),
        "list_folder_syncs" => TaStatusInfo::new("wiki", "checking your folder syncs"),
        "sync_folder_now" => TaStatusInfo::new("wiki", "syncing a folder into Knowledge"),

        // Tickets and runs
        "get_ticket" | "list_epics" | "list_tickets" | "get_epic" | "claim_ticket"
        | "next_ticket" => TaStatusInfo::new("ticket-lookup", "checking tickets"),
        "create_ticket"
        | "create_epic"
        | "update_ticket"
        | "comment_ticket"
        | "update_ticket_blockers"
        | "update_epic" => TaStatusInfo::new("tickets", "updating a ticket"),
        "list_runs" | "get_run" | "reply_to_run" => TaStatusInfo::new("runs", "checking on runs"),
        "set_plan" | "TodoWrite" | "todowrite" | "TaskCreate" | "TaskUpdate" => {
            TaStatusInfo::new("next-step", "planning its next steps")
        }

        // Memory and past chats
        "search_memory" | "read_memory" => {
            TaStatusInfo::new("memory", "recalling what it knows about you")
        }
        "forget_memory" => TaStatusInfo::new("memory", "forgetting that"),
        "save_memory" | "update_memory" => TaStatusInfo::new("memory-save", "making a note"),
        "search_chats" => TaStatusInfo::new("chat-history", "looking back through your past chats"),
        "read_chat" => TaStatusInfo::new("chat-history", "rereading an earlier chat"),
        "search_workspace" | "recall_context" => {
            TaStatusInfo::new("recall", "pulling context from across your apps")
        }

        // Web and browser
        "WebSearch" | "web_search" | "websearch" => TaStatusInfo::new("web", "searching the web"),
        "WebFetch" | "webfetch" | "fetch_url" => TaStatusInfo::new("web-page", "reading a page"),
        "find_photos" => TaStatusInfo::new("image-view", "finding photos"),
        "browser_snapshot" => TaStatusInfo::new("web-page", "reading the browser tab you shared"),
        "browser_observe" => TaStatusInfo::new("copilot", "looking over the browser tab"),
        "browser_act" => TaStatusInfo::new("copilot", "driving the browser"),
        "get_video_transcript" => TaStatusInfo::new("video", "watching a video"),

        // Saved links, Library and Home
        "list_saved_links" => TaStatusInfo::new("saved-links", "checking your saved links"),
        "save_link" => TaStatusInfo::new("saved-links", "saving a link"),
        "search_library" => TaStatusInfo::new("library", "looking through your Library"),
        "read_library_item" => TaStatusInfo::new("library", "opening something from your Library"),
        "save_file" => TaStatusInfo::new("library", "saving a file to your Library"),
        "list_inbox" | "list_home_feed" => TaStatusInfo::new("inbox", "checking what needs you"),
        "clear_inbox" => TaStatusInfo::new("inbox", "clearing your inbox"),
        "post_home_card" => TaStatusInfo::new("inbox", "posting to your Home feed"),
        "dismiss_home_card" => TaStatusInfo::new("inbox", "dismissing a Home card"),

        // Mail
        "mail_list_messages" | "mail_search" | "mail_list_mailboxes" | "mail_triage_log" => {
            TaStatusInfo::new("mail", "checking your mail")
        }
        "mail_read_thread" => TaStatusInfo::new("mail", "reading an email thread"),
        "mail_propose_draft" => TaStatusInfo::new("mail", "drafting an email"),
        "mail_extract_attachment" => TaStatusInfo::new("mail", "saving an email attachment"),
        "mail_snooze_thread" | "mail_track_followup" => {
            TaStatusInfo::new("mail", "setting a mail reminder")
        }
        "mail_propose_unsubscribe" => TaStatusInfo::new("mail", "lining up an unsubscribe"),
        "mail_move_messages" | "mail_undo_move" | "mail_create_mailbox" | "mail_rename_mailbox" => {
            TaStatusInfo::new("mail", "sorting your mail")
        }
        "mail_list_rules" | "mail_create_rule" | "mail_delete_rule" | "mail_clear_triage_log" => {
            TaStatusInfo::new("mail", "tidying your mail rules")
        }

        // Sheets
        "sheet_list" | "sheet_read" => TaStatusInfo::new("sheets", "looking through your sheets"),
        "sheet_evaluate_formula" | "sheet_query_pivot" => {
            TaStatusInfo::new("sheets", "crunching numbers in a sheet")
        }
        "sheet_create" => TaStatusInfo::new("sheets", "starting a sheet"),
        "sheet_propose_edits" => TaStatusInfo::new("sheets", "suggesting sheet edits"),
        "sheet_bind_base" => TaStatusInfo::new("sheets", "linking a sheet to Knowledge"),
        "sheet_add_chart" => TaStatusInfo::new("chart", "charting a sheet"),
        "sheet_import_file" => TaStatusInfo::new("finance-sort", "importing a statement"),

        // Calendar, reminders and places
        "list_calendar_events" | "find_free_slots" => {
            TaStatusInfo::new("calendar", "checking your calendar")
        }
        "propose_calendar_event" => TaStatusInfo::new("calendar", "proposing a calendar event"),
        "list_reminders" => TaStatusInfo::new("calendar", "checking your reminders"),
        "create_reminder" => TaStatusInfo::new("calendar", "setting a reminder"),
        "complete_reminder" => TaStatusInfo::new("calendar", "checking off a reminder"),
        "list_saved_places" | "save_place" => TaStatusInfo::new("calendar", "checking your places"),

        // Meetings and recordings
        "list_recordings" | "read_recording" | "search_transcripts" => {
            TaStatusInfo::new("meeting", "going through your recordings")
        }
        "get_live_meeting_context" => TaStatusInfo::new("meeting", "following the meeting"),
        "append_meeting_note" => TaStatusInfo::new("meeting", "taking meeting notes"),
        "match_meeting_speakers" => TaStatusInfo::new("meeting", "matching meeting speakers"),
        "extract_meeting_commitments" => TaStatusInfo::new("meeting", "pulling out action items"),
        "update_recording_notes" => TaStatusInfo::new("meeting", "writing up the meeting"),

        // Deep Reader and retention
        "list_reader_annotations" => TaStatusInfo::new("reader", "checking your highlights"),
        "create_reader_annotation" => TaStatusInfo::new("reader", "highlighting a passage"),
        "list_retention_cards" => TaStatusInfo::new("learning", "checking your flashcards"),
        "create_retention_cards" => TaStatusInfo::new("learning", "making flashcards"),
        "record_retention_review" => TaStatusInfo::new("learning", "logging a flashcard review"),

        // Spaces, personas, schedules, learning and research
        "list_spaces" => TaStatusInfo::new("space", "looking over your spaces"),
        "create_space" => TaStatusInfo::new("space", "setting up a space"),
        "list_space_threads" | "read_thread_digest" => {
            TaStatusInfo::new("space", "checking on the space's threads")
        }
        "spawn_space_thread" => TaStatusInfo::new("space", "starting a thread in the space"),
        "steer_space_thread" | "update_space_thread_state" => {
            TaStatusInfo::new("space", "steering a thread")
        }
        "propose_space_memory" => TaStatusInfo::new("memory-save", "suggesting a space memory"),
        "propose_persona" => TaStatusInfo::new("persona", "sketching a new persona"),
        "propose_persona_character" => {
            TaStatusInfo::new("persona", "designing an animated character")
        }
        "create_scheduled_task" => TaStatusInfo::new("schedule", "scheduling a task"),
        "list_scheduled_tasks" => TaStatusInfo::new("schedule", "checking your scheduled tasks"),
        "update_scheduled_task" => TaStatusInfo::new("schedule", "changing a scheduled task"),
        "delete_scheduled_task" => TaStatusInfo::new("schedule", "removing a scheduled task"),
        "create_learning_module" => TaStatusInfo::new("learning", "starting a learning module"),
        "list_learning_modules" => {
            TaStatusInfo::new("learning", "looking over your learning modules")
        }
        "get_learning_progress" => TaStatusInfo::new("learning", "checking your progress"),
        "submit_research_report" => TaStatusInfo::new("research", "writing up its research"),

        // Skills
        "list_skill_proposals" | "list_skill_mining_jobs" => {
            TaStatusInfo::new("skills", "checking its skills")
        }
        "propose_skill" => TaStatusInfo::new("skills", "writing up a skill"),
        "trigger_skill_mining" => TaStatusInfo::new("skills", "learning from this chat"),

        // War room and decisions
        "start_war_room" => TaStatusInfo::new("war-room", "convening a war room"),
        "get_war_room_synthesis" => TaStatusInfo::new("war-room", "reading the war room's verdict"),
        "list_due_decision_reviews" => {
            TaStatusInfo::new("war-room", "checking decisions due for review")
        }
        "record_decision_outcome" => TaStatusInfo::new("war-room", "scoring a past decision"),

        // Eval lab
        "list_eval_suites" | "create_eval_suite" => TaStatusInfo::new("eval", "setting up an eval"),
        "run_eval" => TaStatusInfo::new("eval", "running an eval"),
        "compare_eval_runs" => TaStatusInfo::new("eval", "comparing eval runs"),

        // Canvases, designs and playgrounds
        "canvas_list" | "canvas_read" => TaStatusInfo::new("canvas", "looking at a canvas"),
        "canvas_create" => TaStatusInfo::new("canvas", "drafting a canvas"),
        "canvas_patch" => TaStatusInfo::new("canvas", "revising a canvas"),
        "canvas_comment" | "canvas_reply" => {
            TaStatusInfo::new("canvas-comment", "commenting on a canvas")
        }
        "design_create" => TaStatusInfo::new("design", "starting a design"),
        "create_mockup" => TaStatusInfo::new("design", "creating a mockup"),
        "design_patch" => TaStatusInfo::new("design", "suggesting design changes"),
        "design_import" => TaStatusInfo::new("design", "importing a diagram into a design"),
        "design_comment" | "design_reply" => TaStatusInfo::new("design", "commenting on a design"),
        "design_list" => TaStatusInfo::new("design-view", "looking through your designs"),
        "design_read" | "design_outline" | "design_components" | "design_tokens"
        | "design_inspect" => TaStatusInfo::new("design-view", "looking at a design"),
        "design_flows" => TaStatusInfo::new("design-view", "tracing a design's flow"),
        "design_render" => TaStatusInfo::new("design-view", "rendering a design"),
        "design_comments" => TaStatusInfo::new("design-view", "reading comments on a design"),
        "start_playground" | "playground_status" | "stop_playground" | "set_playground_openapi" => {
            TaStatusInfo::new("playground", "working on the playground")
        }

        // Workflows and automations
        "list_workflows" | "read_workflow" => {
            TaStatusInfo::new("workflow", "looking over a workflow")
        }
        "propose_workflow_edit" => TaStatusInfo::new("workflow", "sketching a workflow"),
        "list_triggers" => TaStatusInfo::new("workflow", "checking your automations"),
        "propose_trigger" => TaStatusInfo::new("workflow", "sketching an automation"),
        "test_trigger" => TaStatusInfo::new("workflow", "dry-running an automation"),

        // Media
        "generate_image" | "image_generation" | "image_gen" => {
            TaStatusInfo::new("image", "creating an image")
        }
        "start_video" | "update_video" | "finish_video" | "fail_video" => {
            TaStatusInfo::new("video-render", "rendering a video")
        }
        "start_audio" | "update_audio" | "finish_audio" | "fail_audio" | "generate_music" => {
            TaStatusInfo::new("audio-render", "rendering audio")
        }
        "render_pdf" => TaStatusInfo::new("pdf", "creating a PDF"),

        // Connectors, secrets, apps and data
        "list_connectors" => TaStatusInfo::new("connector", "checking your connectors"),
        "propose_connector" => TaStatusInfo::new("connector", "suggesting a connector"),
        "list_messaging_bridges" => TaStatusInfo::new("inbox", "checking your messaging bridges"),
        "send_channel_notification" => TaStatusInfo::new("inbox", "sending you a notification"),
        "list_local_models" => TaStatusInfo::new("install", "checking your local models"),
        "list_secret_names" => TaStatusInfo::new("secret", "checking which secrets you have"),
        "propose_secret" => TaStatusInfo::new("secret", "asking for a secret"),
        "list_custom_apps" | "get_custom_app" => {
            TaStatusInfo::new("custom-app", "inspecting a custom app")
        }
        "create_custom_app" => TaStatusInfo::new("custom-app", "creating a custom app"),
        "update_custom_app" | "sync_custom_app_nix_profile" => {
            TaStatusInfo::new("custom-app", "updating a custom app")
        }
        "delete_custom_app" => TaStatusInfo::new("custom-app", "deleting a custom app"),
        "custom_app_sql" => TaStatusInfo::new("database", "querying app data"),
        "db_inspect_schema" => TaStatusInfo::new("database", "inspecting a database schema"),
        "db_run_readonly_query" => TaStatusInfo::new("database", "running a read-only query"),
        "http_list_workspaces" | "http_get_workspace" => {
            TaStatusInfo::new("http", "checking HTTP collections")
        }
        "http_save_request" => TaStatusInfo::new("http", "saving an HTTP request"),
        "http_run_request" => TaStatusInfo::new("http", "sending an HTTP request"),

        // Delegation and Code Mode
        "Agent" | "Task" | "delegate" | "run_subagent" | "run_subagents" => {
            TaStatusInfo::new("subagent", "delegating to a helper")
        }
        "run_script" => TaStatusInfo::new("script", "running a script"),
        "search_tools" => TaStatusInfo::new("script", "looking up tools for a script"),

        // Repositories, code and pull requests
        "search_repositories" => TaStatusInfo::new("repo-search", "looking for a repository"),
        "use_repository" => TaStatusInfo::new("repo-attach", "checking out a repository"),
        "code_symbols" | "code_definition" | "code_callers" => {
            TaStatusInfo::new("searching-code", "tracing symbols in the code")
        }
        "code_grep" | "code_search" => TaStatusInfo::new("searching-code", "searching the code"),
        "codegraph_blast_radius" => {
            TaStatusInfo::new("searching-code", "tracing what a change touches")
        }
        "codegraph_package_deps" => {
            TaStatusInfo::new("searching-code", "mapping package dependencies")
        }
        "sync_workspace_edits" | "list_turn_checkpoints" => {
            TaStatusInfo::new("repo-history", "looking over the workspace's changes")
        }
        "request_packages" => TaStatusInfo::new("install", "asking to install packages"),
        "list_installed_packages" => TaStatusInfo::new("install", "checking installed packages"),
        "propose_space_packages" => TaStatusInfo::new("install", "proposing space packages"),
        "get_pr_diff" | "get_pr_review_guide" => {
            TaStatusInfo::new("pull-request", "reviewing a pull request")
        }
        "list_pr_checks" => TaStatusInfo::new("tests", "checking a pull request's checks"),
        "propose_pr_review" | "draft_pr_thread_reply" => {
            TaStatusInfo::new("pull-request", "drafting a pull request review")
        }
        "request_push" => TaStatusInfo::new("push", "asking to push a branch"),
        "get_pr_gate_config" => TaStatusInfo::new("tests", "checking PR quality gate settings"),
        "infer_repo_gates" => {
            TaStatusInfo::new("searching-code", "analyzing repository for gates.yaml")
        }
        "validate_gates_yaml" => TaStatusInfo::new("tests", "validating gates.yaml rules"),
        "run_pr_gates" => TaStatusInfo::new("tests", "running PR quality gates"),
        "propose_pr_gate_settings" => {
            TaStatusInfo::new("persona", "proposing PR quality gate settings")
        }
        "propose_execution_backend" => {
            TaStatusInfo::new("persona", "asking where this chat should run")
        }

        // Bookkeeping
        "whoami" => TaStatusInfo::new("thinking", "getting its bearings"),
        "set_chat_title" => TaStatusInfo::new("thinking", "naming the conversation"),

        // Harness file & shell tools
        "Read" | "read" | "read_file" | "LS" | "list" | "list_dir" => {
            if let Some(fp) = val_str(input, "file_path")
                && (fp.contains(".vesper-run/attachments/generated/")
                    || fp.contains(".lazyagents/attachments/generated/"))
            {
                return TaStatusInfo::new("image-view", "looking at the image");
            }
            TaStatusInfo::new("reading-code", "reading the code")
        }
        "Glob" | "glob" | "Grep" | "grep" => {
            TaStatusInfo::new("searching-code", "searching the code")
        }
        "Edit" | "edit" | "MultiEdit" | "Write" | "write" | "NotebookEdit" | "apply_patch"
        | "patch" => TaStatusInfo::new("writing-code", "writing code"),
        "shell" | "Bash" | "bash" | "exec_command" | "shell_command" | "run_command" => {
            let cmd = val_str(input, "command")
                .or_else(|| val_str(input, "cmd"))
                .or_else(|| val_str(input, "CommandLine"))
                .unwrap_or("");
            shell::status_of(cmd)
        }
        REPLY_BLOCK_TOOL => reply_block_status(val_str(input, "kind").unwrap_or("")),
        _ => {
            if tool.starts_with("vesper_secrets.") {
                return TaStatusInfo::new("secret", "checking its secrets");
            }
            if let Some(github) = github_connector_status(&tool) {
                return github;
            }
            if tool.contains('.') {
                return TaStatusInfo::new("connector", "using a connector");
            }
            TaStatusInfo::new("thinking", "working on it")
        }
    }
}

fn github_connector_status(tool: &str) -> Option<TaStatusInfo> {
    static RE_GITHUB: OnceLock<Regex> = OnceLock::new();
    static RE_PR: OnceLock<Regex> = OnceLock::new();
    let re_gh = RE_GITHUB.get_or_init(|| Regex::new(r"(?i)(^|[._-])github[._-]").unwrap());
    if !re_gh.is_match(tool) {
        return None;
    }
    let re_pr =
        RE_PR.get_or_init(|| Regex::new(r"(?i)(create|update|merge)\w*pull_?request").unwrap());
    if re_pr.is_match(tool) {
        Some(TaStatusInfo::new(
            "pull-request",
            "preparing a pull request",
        ))
    } else {
        Some(TaStatusInfo::new("github", "working on GitHub"))
    }
}

fn reply_block_status(kind: &str) -> TaStatusInfo {
    let kind = vesper_client_rich_blocks::streaming::rb_streaming_canonical_kind(kind.to_owned());
    match kind.as_str() {
        "mockup" => TaStatusInfo::new("design", "creating a mockup"),
        "canvas" => TaStatusInfo::new("canvas", "working on a canvas"),
        "research-plan" => TaStatusInfo::new("research", "planning research"),
        "base" => TaStatusInfo::new("database", "preparing a database view"),
        "math" => TaStatusInfo::new("writing-reply", "typesetting an equation"),
        "sheet-range" => TaStatusInfo::new("sheets", "preparing a sheet"),
        "sheet-chart" => TaStatusInfo::new("chart", "drawing a sheet chart"),
        "gallery" => TaStatusInfo::new("image", "arranging a gallery"),
        "product" => TaStatusInfo::new("web", "comparing products"),
        "map" => TaStatusInfo::new("web", "plotting locations"),
        "app" => TaStatusInfo::new("app", "building an interactive app"),
        "svg-image" => TaStatusInfo::new("image", "drawing an image"),
        "svg-steps" => TaStatusInfo::new("image", "drawing a step-through"),
        "chart" => TaStatusInfo::new("chart", "drawing a chart"),
        "stats" => TaStatusInfo::new("chart", "putting together metrics"),
        "mermaid" => TaStatusInfo::new("diagram", "drawing a diagram"),
        "choices" => TaStatusInfo::new("choices", "laying out your options"),
        "workflow-run" => TaStatusInfo::new("workflow", "lining up a workflow"),
        "recommend" => TaStatusInfo::new("web", "picking something for you to look at"),
        "pdf" => TaStatusInfo::new("pdf", "attaching a PDF"),
        "diff" => TaStatusInfo::new("writing-code", "preparing a diff"),
        "compare" => TaStatusInfo::new("choices", "building a comparison matrix"),
        "timeline" => TaStatusInfo::new("chart", "laying out a timeline"),
        "tree" => TaStatusInfo::new("diagram", "outlining a hierarchy"),
        "compare-images" => TaStatusInfo::new("image", "comparing images"),
        "graph" => TaStatusInfo::new("diagram", "mapping a relationship graph"),
        "plot" => TaStatusInfo::new("chart", "plotting a function"),
        "datatable" => TaStatusInfo::new("chart", "building a data table"),
        "code-group" => TaStatusInfo::new("writing-code", "putting together code tabs"),
        "kv" => TaStatusInfo::new("wiki", "summarizing specs"),
        "json-tree" => TaStatusInfo::new("reading-code", "formatting JSON"),
        "http" => TaStatusInfo::new("http", "formatting an HTTP exchange"),
        "tabs" => TaStatusInfo::new("wiki", "organizing tabbed sections"),
        "details" => TaStatusInfo::new("wiki", "formatting collapsible details"),
        // ChatRichBlockKind.status cases
        "run" => TaStatusInfo::new("tests", "formatting a command run"),
        "stacktrace" => TaStatusInfo::new("reading-code", "laying out a stack trace"),
        "changeset" => TaStatusInfo::new("writing-code", "listing changed files"),
        "flame" => TaStatusInfo::new("chart", "building a flame graph"),
        "logs" => TaStatusInfo::new("terminal", "formatting logs"),
        "cron" => TaStatusInfo::new("schedule", "reading a schedule"),
        "code-tour" => TaStatusInfo::new("reading-code", "preparing a code tour"),
        "estimate" => TaStatusInfo::new("chart", "estimating the work"),
        "decision" => TaStatusInfo::new("choices", "writing up a decision"),
        "positions" => TaStatusInfo::new("choices", "lining up positions"),
        "palette" => TaStatusInfo::new("design", "mixing a palette"),
        "gauge" => TaStatusInfo::new("chart", "measuring progress"),
        "annotate" => TaStatusInfo::new("image-view", "annotating an image"),
        "ask" => TaStatusInfo::new("choices", "preparing a few questions"),
        "quiz" => TaStatusInfo::new("learning", "preparing a quiz"),
        "week" => TaStatusInfo::new("schedule", "laying out the week"),
        "workout" => TaStatusInfo::new("schedule", "planning a workout"),
        "recipe" => TaStatusInfo::new("wiki", "writing a recipe"),
        "itinerary" => TaStatusInfo::new("web", "planning an itinerary"),
        "briefing" | "hero" => TaStatusInfo::new("web", "composing a briefing"),
        "statblock" => TaStatusInfo::new("wiki", "writing a stat block"),
        "initiative" => TaStatusInfo::new("choices", "rolling initiative"),
        "handout" => TaStatusInfo::new("image", "preparing a handout"),
        "scene" => TaStatusInfo::new("writing-reply", "setting the scene"),
        _ => TaStatusInfo::new("thinking", "working on it"),
    }
}

/// Extracts a concise, human-scannable concrete target from a tool call's input payload.
pub fn target_of_tool(raw_tool: &str, input: &Value) -> Option<String> {
    let tool = bare_tool(raw_tool);
    match tool.as_str() {
        "Read" | "read" | "read_file" | "Edit" | "edit" | "MultiEdit" | "Write" | "write"
        | "NotebookEdit" => val_str(input, "file_path")
            .or_else(|| val_str(input, "Path"))
            .or_else(|| val_str(input, "path"))
            .and_then(short_path),
        "LS" | "list" | "list_dir" => val_str(input, "path")
            .or_else(|| val_str(input, "directory"))
            .and_then(short_path),
        "Grep" | "grep" => val_str(input, "pattern")
            .or_else(|| val_str(input, "query"))
            .and_then(|p| trimmed_single_line(p, 44)),
        "Glob" | "glob" => val_str(input, "pattern").and_then(|p| trimmed_single_line(p, 44)),
        "apply_patch" | "patch" => {
            if let Some(files) = input.get("files").and_then(Value::as_array)
                && let Some(first) = files.first().and_then(Value::as_str)
            {
                static RE_PREFIX: OnceLock<Regex> = OnceLock::new();
                let re =
                    RE_PREFIX.get_or_init(|| Regex::new(r"(?i)^(update|add|delete)\s+").unwrap());
                let stripped = re.replace(first, "");
                return short_path(&stripped);
            }
            val_str(input, "file_path")
                .or_else(|| val_str(input, "path"))
                .and_then(short_path)
        }
        "shell" | "Bash" | "bash" | "exec_command" | "shell_command" | "run_command" => {
            if let Some(summary) = val_str(input, "toolSummary")
                && let Some(clean) = trimmed_single_line(summary, 52)
            {
                return Some(clean);
            }
            let cmd = val_str(input, "command")
                .or_else(|| val_str(input, "cmd"))
                .or_else(|| val_str(input, "CommandLine"))
                .unwrap_or("");
            trimmed_single_line(&shell::unwrapped(cmd), 52)
        }
        "WebSearch" | "web_search" | "websearch" => val_str(input, "query")
            .or_else(|| val_str(input, "q"))
            .and_then(|q| trimmed_single_line(q, 48)),
        "WebFetch" | "webfetch" | "browser_snapshot" | "fetch_url" => {
            let raw = val_str(input, "url")?;
            let trimmed = trimmed_single_line(raw, 120)?;
            if let Some(host_path) = extract_url_host_and_path(&trimmed) {
                return trimmed_single_line(&host_path, 48);
            }
            trimmed_single_line(&trimmed, 48)
        }
        "read_page" | "patch_page" | "create_page" | "move_page" | "delete_page"
        | "page_outline" | "set_properties" | "write_note" => val_str(input, "path")
            .or_else(|| val_str(input, "title"))
            .and_then(|p| trimmed_single_line(p, 48)),
        "search_knowledge"
        | "search_memory"
        | "search_chats"
        | "search_library"
        | "search_repositories" => val_str(input, "query")
            .or_else(|| val_str(input, "q"))
            .and_then(|q| trimmed_single_line(q, 48)),
        "run_subagent" => val_str(input, "role")
            .or_else(|| val_str(input, "type"))
            .and_then(|l| trimmed_single_line(l, 44)),
        "run_subagents" => {
            if let Some(tasks) = input.get("tasks").and_then(Value::as_array)
                && !tasks.is_empty()
            {
                let n = tasks.len();
                return Some(format!(
                    "{n} parallel {}",
                    if n == 1 { "worker" } else { "workers" }
                ));
            }
            None
        }
        "get_ticket" | "update_ticket" | "comment_ticket" | "claim_ticket" => val_str(input, "key")
            .or_else(|| val_str(input, "id"))
            .or_else(|| val_str(input, "title"))
            .and_then(|k| trimmed_single_line(k, 44)),
        "generate_image" | "image_generation" | "image_gen" | "generate_music" => {
            val_str(input, "prompt").and_then(|p| trimmed_single_line(p, 48))
        }
        "http_run_request" | "http_request" => {
            let method = val_str(input, "method").unwrap_or("").to_uppercase();
            let url = val_str(input, "url").unwrap_or("");
            let combined = [method.as_str(), url]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            trimmed_single_line(&combined, 52)
        }
        "get_pr_gate_config" | "infer_repo_gates" | "run_pr_gates" => val_str(input, "repository")
            .or_else(|| val_str(input, "branch"))
            .or_else(|| val_str(input, "preset"))
            .and_then(|t| trimmed_single_line(t, 48)),
        "propose_pr_gate_settings" => val_str(input, "space")
            .or_else(|| val_str(input, "persona"))
            .or_else(|| val_str(input, "repository"))
            .and_then(|t| trimmed_single_line(t, 48)),
        "propose_execution_backend" => val_str(input, "backend").map(|b| match b {
            "host" => "on your Mac".to_string(),
            "contained" => "sandboxed on your Mac".to_string(),
            _ => "in a microVM".to_string(),
        }),
        "validate_gates_yaml" => Some(".vesper/gates.yaml".to_string()),
        _ => None,
    }
}

fn extract_url_host_and_path(trimmed: &str) -> Option<String> {
    let scheme_end = trimmed.find("://")?;
    let scheme = &trimmed[..scheme_end];
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
    {
        return None;
    }
    let after_scheme = &trimmed[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let host_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let host = if let Some(bracket_end) = host_port.find(']')
        && host_port.starts_with('[')
    {
        &host_port[..=bracket_end]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return None;
    }
    let rest = &after_scheme[authority_end..];
    let path = if rest.starts_with('/') {
        let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
        &rest[..path_end]
    } else {
        ""
    };
    if path.is_empty() || path == "/" {
        Some(host.to_string())
    } else {
        Some(format!("{host}{path}"))
    }
}

pub fn short_path(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("/workspace/") {
        s = rest;
    }
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
    let Some(&last) = parts.last() else {
        return trimmed_single_line(s, 48);
    };
    if parts.len() >= 2 {
        let two = format!("{}/{last}", parts[parts.len() - 2]);
        if two.chars().count() <= 46 {
            return Some(two);
        }
    }
    trimmed_single_line(last, 48)
}

pub fn trimmed_single_line(raw: &str, max_length: usize) -> Option<String> {
    let first_line = raw
        .split(['\n', '\r'])
        .map(|l| l.trim_matches(|c: char| c.is_whitespace()))
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let collapsed = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_with_ellipsis(&collapsed, max_length))
}

pub fn truncate_with_ellipsis(s: &str, max_length: usize) -> String {
    if s.chars().count() <= max_length {
        return s.to_string();
    }
    let keep = max_length.saturating_sub(1).max(1);
    let prefix: String = s.chars().take(keep).collect();
    format!("{prefix}…")
}

/// Parses a mid-turn assistant narration line, extracting `"New approach:"` / `"Surprise:"` tags.
pub fn parse_narration(raw_text: &str) -> Option<TaParsedNarration> {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() || trimmed.contains("```") {
        return None;
    }
    let first_line = trimmed
        .split('\n')
        .find(|l| !l.is_empty())
        .map(str::trim)
        .unwrap_or(trimmed);
    let lower = first_line.to_lowercase();
    if lower.starts_with("new approach:") {
        let body = first_line["new approach:".len()..].trim();
        if body.is_empty() {
            return None;
        }
        return Some(TaParsedNarration {
            tag: Some(TaIntentTag::Approach),
            text: truncate_with_ellipsis(body, 220),
        });
    }
    if lower.starts_with("surprise:") {
        let body = first_line["surprise:".len()..].trim();
        if body.is_empty() {
            return None;
        }
        return Some(TaParsedNarration {
            tag: Some(TaIntentTag::Surprise),
            text: truncate_with_ellipsis(body, 220),
        });
    }
    if trimmed.chars().count() > 220 {
        return None;
    }
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(TaParsedNarration {
        tag: None,
        text: collapsed,
    })
}

/// Mirrors `ChatTurnActivity.thinkingHeading`.
pub fn thinking_heading(text: &str) -> Option<String> {
    let mut latest: Option<String> = None;
    for raw in text.split('\n') {
        let s = raw.trim();
        if s.is_empty() {
            continue;
        }
        let candidate = if let Some(inner) = s
            .strip_prefix("**")
            .and_then(|r| r.strip_suffix("**"))
            .filter(|_| s.len() > 4)
        {
            if inner.contains("**") {
                continue;
            }
            inner.to_string()
        } else {
            let mut hashes = 0usize;
            let bytes = s.as_bytes();
            while hashes < bytes.len() && bytes[hashes] == b'#' && hashes < 4 {
                hashes += 1;
            }
            if !(1..=3).contains(&hashes)
                || hashes >= bytes.len()
                || !(bytes[hashes] == b' ' || bytes[hashes] == b'\t')
            {
                continue;
            }
            s[hashes..].trim().to_string()
        };

        let no_ticks = candidate.replace('`', "");
        let collapsed = no_ticks.split_whitespace().collect::<Vec<_>>().join(" ");
        let cleaned = collapsed.trim_matches(|c| c == ':' || c == '.').trim();
        let len = cleaned.chars().count();
        if !(3..=90).contains(&len) {
            continue;
        }
        if cleaned.contains("://")
            || cleaned.contains('=')
            || cleaned.contains("/Users/")
            || cleaned.contains("/home/")
            || cleaned.contains("/etc/")
            || cleaned.contains("/var/")
            || cleaned.contains("/tmp/")
        {
            continue;
        }
        latest = Some(truncate_with_ellipsis(cleaned, 64));
    }
    latest
}

/// Parses successful `save_memory`, `update_memory`, and `forget_memory` calls into inline diff pills.
pub fn extract_memory_diffs(calls: &[TaToolCall]) -> Vec<TaMemoryDiff> {
    let mut diffs = Vec::new();
    for call in calls {
        if !call.done || call.failed {
            continue;
        }
        let name = bare_tool(&call.tool);
        if !matches!(
            name.as_str(),
            "save_memory" | "update_memory" | "forget_memory"
        ) {
            continue;
        }
        let input_val: Value = serde_json::from_str(&call.input_json).unwrap_or(Value::Null);
        let input_obj = input_val.as_object();
        let output_val: Value = call
            .output
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(Value::Null);
        let output_obj = output_val.as_object();

        match name.as_str() {
            "save_memory" => {
                let mem_id = output_obj
                    .and_then(|o| json_str(o, "id"))
                    .map(str::to_string);
                let action_raw = output_obj
                    .and_then(|o| json_str(o, "action"))
                    .unwrap_or("created");
                let action = if action_raw == "updated" {
                    TaMemoryDiffAction::Updated
                } else {
                    TaMemoryDiffAction::Created
                };
                let title = output_obj
                    .and_then(|o| json_str(o, "title"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "title")))
                    .unwrap_or("Memory")
                    .to_string();
                let summary = input_obj
                    .and_then(|o| json_str(o, "summary"))
                    .unwrap_or("")
                    .to_string();
                let about = output_obj
                    .and_then(|o| json_str(o, "about"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "about")))
                    .unwrap_or("person")
                    .to_string();
                let prev_obj = output_obj
                    .and_then(|o| o.get("previous"))
                    .and_then(Value::as_object);
                let id_part = mem_id.as_deref().unwrap_or(&title);
                diffs.push(TaMemoryDiff {
                    id: format!("mem:{}:{id_part}", call.key),
                    action,
                    memory_id: mem_id,
                    about,
                    title,
                    summary,
                    previous_title: prev_obj
                        .and_then(|o| json_str(o, "title"))
                        .map(str::to_string),
                    previous_summary: prev_obj
                        .and_then(|o| json_str(o, "summary"))
                        .map(str::to_string),
                    memory_type: input_obj
                        .and_then(|o| json_str(o, "type"))
                        .or_else(|| prev_obj.and_then(|o| json_str(o, "type")))
                        .map(str::to_string),
                });
            }
            "update_memory" => {
                let mem_obj = output_obj
                    .and_then(|o| o.get("memory"))
                    .and_then(Value::as_object)
                    .or(output_obj);
                let mem_id = mem_obj
                    .and_then(|o| json_str(o, "id"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "id")))
                    .map(str::to_string);
                let title = mem_obj
                    .and_then(|o| json_str(o, "title"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "title")))
                    .unwrap_or("Memory")
                    .to_string();
                let summary = mem_obj
                    .and_then(|o| json_str(o, "summary"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "summary")))
                    .unwrap_or("")
                    .to_string();
                let about = mem_obj
                    .and_then(|o| json_str(o, "about"))
                    .unwrap_or("person")
                    .to_string();
                let id_part = mem_id.as_deref().unwrap_or(&title);
                diffs.push(TaMemoryDiff {
                    id: format!("mem:{}:{id_part}", call.key),
                    action: TaMemoryDiffAction::Updated,
                    memory_id: mem_id,
                    about,
                    title,
                    summary,
                    previous_title: None,
                    previous_summary: None,
                    memory_type: mem_obj
                        .and_then(|o| json_str(o, "type"))
                        .or_else(|| input_obj.and_then(|o| json_str(o, "type")))
                        .map(str::to_string),
                });
            }
            "forget_memory" => {
                let mem_id = output_obj
                    .and_then(|o| json_str(o, "forgotten"))
                    .or_else(|| input_obj.and_then(|o| json_str(o, "id")))
                    .map(str::to_string);
                let title = output_obj
                    .and_then(|o| json_str(o, "title"))
                    .unwrap_or("Memory")
                    .to_string();
                let id_part = mem_id.as_deref().unwrap_or(&title);
                diffs.push(TaMemoryDiff {
                    id: format!("mem:{}:{id_part}", call.key),
                    action: TaMemoryDiffAction::Forgotten,
                    memory_id: mem_id,
                    about: "person".to_string(),
                    title,
                    summary: String::new(),
                    previous_title: None,
                    previous_summary: None,
                    memory_type: None,
                });
            }
            _ => {}
        }
    }
    diffs
}
