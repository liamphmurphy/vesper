//! Phase 0/1 Agent API & MCP tool modules, profile allowlists, and core meta
//! tools (`whoami`, `set_plan`, `run_efficiency`).
//!
//! Each submodule owns a disjoint set of tools.

pub mod chat;
pub mod codemode;
pub mod comms;
pub mod customapps;
pub mod desktop_copilot;
pub mod dev_tools;
pub mod dev_workbench;
pub mod goals;
pub mod k8s;
pub mod knowledge;
pub mod parity;
pub mod runners;
pub mod runs_coord;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    self, CODE_MODE_TOOLS, EAGER_CODE_VESPER_TOOLS, EAGER_COORDINATOR_VESPER_TOOLS,
    EAGER_VESPER_TOOLS, Mode, OPTION_ASIDE, OPTION_WEB_SEARCH,
};
use vesper_runner::agents::service as agent_service;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::runs::{
    self, PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR,
    chat_personas::chat_speaker_id,
    chat_tools::{CHAT_TOOLS as RUNNER_CHAT_TOOLS, HOST_HIDDEN_CHAT_TOOLS, chat_tool_in_place},
    coordinator_spec::{COORDINATOR_READ_TOOLS, COORDINATOR_TOOLS as RUNNER_COORDINATOR_TOOLS},
    learning::PURPOSE_LEARNING,
    research::PURPOSE_RESEARCH,
    spaces::chat_memory_space,
    workflow::PURPOSE_WORKFLOW,
};
use vesper_runner::store::models::Run;
use vesper_runner::store::{chat as chat_store, runs as run_store, workflows as wf_store};

use crate::error::McpError;
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

// ---------------------------------------------------------------------------
// Profiles & allowlists
// ---------------------------------------------------------------------------

pub const PROFILE_CHAT: &str = "chat";
pub const PROFILE_CHAT_CODE: &str = "chat-code";
pub const PROFILE_CHAT_NO_SCRIPT: &str = "chat-no-script";
pub const PROFILE_CHAT_CODE_NO_SCRIPT: &str = "chat-code-no-script";
/// A chat outside every Space: the personal-assistant tools, without Space work.
pub const PROFILE_CHAT_QUICK: &str = "chat-quick";
pub const PROFILE_SPACE_COORDINATOR: &str = "space-coordinator";
pub const PROFILE_SPACE_COORDINATOR_NO_SCRIPT: &str = "space-coordinator-no-script";
pub const PROFILE_ASIDE: &str = "aside";
pub const PROFILE_PLANNING: &str = "planning";
pub const PROFILE_RESEARCH: &str = "research";
pub const PROFILE_LEARNING: &str = "learning";
pub const PROFILE_WORKFLOW: &str = "workflow";
pub const PROFILE_WORKFLOW_WEB: &str = "workflow-web";
pub const PROFILE_SUBAGENT: &str = "subagent";
pub const PROFILE_LEAD: &str = "lead";
pub const PROFILE_FULL: &str = "full";

/// Whole MCP surface of a regular chat run (`runs.ChatTools`).
pub const CHAT_TOOLS: &[&str] = RUNNER_CHAT_TOOLS;

/// Read-only MCP surface of an aside chat run.
#[rustfmt::skip]
pub const ASIDE_TOOLS: &[&str] = &[
    "list_pages", "list_bases", "query_base", "page_outline", "list_page_versions",
    "list_page_reviews", "knowledge_graph", "list_imports", "suggest_links", "whoami",
    "search_knowledge", "read_page", "read_artifact", "get_backlinks", "list_spaces",
    "code_symbols", "code_definition", "code_callers", "code_grep", "code_search",
    "search_memory", "read_memory", "search_chats", "read_chat", "list_turn_timings", "search_repositories",
    "get_video_transcript", "list_saved_links", "search_library", "read_library_item",
    "list_inbox", "canvas_read", "canvas_list", "design_flows", "list_workflows",
    "read_workflow", "list_scheduled_tasks", "list_learning_modules",
    "get_learning_progress", "list_connectors", "list_secret_names", "list_custom_apps",
    "get_custom_app", "http_list_workspaces", "http_get_workspace", "mail_list_mailboxes",
    "mail_search", "mail_list_rules", "mail_triage_log", "list_reader_annotations",
    "list_retention_cards", "sheet_list", "sheet_read", "sheet_evaluate_formula",
    "sheet_query_pivot", "list_calendar_events", "find_free_slots", "list_saved_places",
    "list_reminders", "list_recordings", "read_recording", "search_transcripts",
    "list_local_models", "mail_read_thread", "mail_list_messages", "list_eval_suites",
    "compare_eval_runs", "list_triggers", "search_workspace", "recall_context",
    "list_folder_syncs", "get_pr_diff", "get_pr_review_guide", "list_pr_checks",
    "get_war_room_synthesis", "list_due_decision_reviews", "codegraph_blast_radius",
    "codegraph_package_deps", "db_inspect_schema", "db_run_readonly_query", "web_search",
    "fetch_url", "check_ui", "list_messaging_bridges", "list_turn_checkpoints", "list_skill_proposals",
    "list_skill_mining_jobs", "get_pr_gate_config", "validate_gates_yaml",
    "list_installed_packages", "list_home_feed",
    "get_runner_storage", "k8s_snapshot", "list_runners", "desktop_observe", "desktop_screenshot",
];

/// Default-deny MCP surface of a Space Coordinator run (`runs.CoordinatorTools`).
pub static COORDINATOR_TOOLS: LazyLock<Vec<&'static str>> =
    LazyLock::new(|| RUNNER_COORDINATOR_TOOLS.clone());

/// Whole MCP surface of a researcher run.
pub const RESEARCH_TOOLS: &[&str] = &["submit_findings"];

/// Whole MCP surface of a course/learning run.
pub const LEARNING_TOOLS: &[&str] = &["submit_outline", "submit_lesson", "submit_review"];

/// Default MCP surface of a workflow step.
pub const WORKFLOW_TOOLS: &[&str] = &[
    "submit_workflow_output",
    "search_knowledge",
    "read_page",
    "read_artifact",
    "get_backlinks",
];

/// Surface of a workflow step with web search enabled.
pub const WORKFLOW_WEB_TOOLS: &[&str] = &["submit_workflow_output"];

/// Whole MCP surface of a planning run.
#[rustfmt::skip]
pub const PLANNING_TOOLS: &[&str] = &[
    "whoami", "read_artifact", "search_knowledge", "read_page", "get_backlinks",
    "list_bases", "query_base", "run_subagent", "run_subagents", "code_symbols",
    "code_definition", "code_callers", "code_grep", "code_search",
];

/// Whole MCP surface of a delegated subagent run.
#[rustfmt::skip]
pub const SUBAGENT_TOOLS: &[&str] = &[
    "search_memory", "read_memory", "read_artifact", "search_knowledge", "find_pattern",
    "propose_pattern", "list_proposed_patterns", "read_page", "write_note",
    "get_backlinks", "list_bases", "query_base", "run_subagent", "run_subagents",
    "code_symbols", "code_definition", "code_callers", "code_grep", "code_search",
];

/// Tools hidden from managed lead/ticket runs.
#[rustfmt::skip]
pub const LEAD_HIDDEN_TOOLS: &[&str] = &[
    "submit_outline", "submit_lesson", "submit_review", "submit_workflow_output",
    "list_workflows", "read_workflow", "propose_workflow_edit", "submit_findings",
    "submit_research_report", "save_memory", "update_memory", "forget_memory",
    "search_chats", "read_chat", "list_turn_timings", "search_repositories", "use_repository", "request_push",
    "set_chat_title", "set_plan", "generate_image", "start_video", "update_video",
    "finish_video", "fail_video", "start_audio", "update_audio", "finish_audio",
    "fail_audio", "generate_music", "save_file", "render_pdf", "start_playground",
    "playground_status", "stop_playground", "set_playground_openapi",
    "get_video_transcript", "propose_persona", "propose_persona_character",
    "list_saved_links", "save_link", "browser_snapshot", "browser_observe", "browser_act",
    "desktop_observe", "desktop_screenshot", "desktop_act",
    "search_library", "read_library_item", "list_inbox", "clear_inbox", "canvas_create",
    "canvas_patch", "canvas_read", "canvas_list", "canvas_comment", "canvas_reply",
    "design_list", "design_outline", "design_read", "design_render", "design_patch",
    "design_import", "design_comments", "design_comment", "design_reply", "design_create",
    "list_connectors", "list_secret_names", "list_spaces", "create_space",
    "create_scheduled_task", "list_scheduled_tasks", "update_scheduled_task",
    "delete_scheduled_task", "create_learning_module", "list_learning_modules",
    "get_learning_progress", "design_flows", "design_components", "design_tokens",
    "design_inspect", "list_custom_apps", "get_custom_app", "create_custom_app",
    "update_custom_app", "delete_custom_app", "custom_app_sql",
    "sync_custom_app_nix_profile", "http_list_workspaces", "http_get_workspace",
    "http_save_request", "http_run_request", "mail_list_mailboxes",
    "mail_create_mailbox", "mail_rename_mailbox", "mail_search", "mail_move_messages",
    "mail_list_rules", "mail_create_rule", "mail_delete_rule", "mail_triage_log",
    "mail_undo_move", "mail_clear_triage_log", "create_base", "update_base_properties",
    "list_reader_annotations", "create_reader_annotation", "list_retention_cards",
    "create_retention_cards", "record_retention_review", "sheet_list", "sheet_read",
    "sheet_create", "sheet_propose_edits", "sheet_evaluate_formula", "sheet_bind_base",
    "sheet_import_file", "sheet_add_chart", "sheet_query_pivot", "list_calendar_events",
    "find_free_slots", "propose_calendar_event", "list_saved_places", "save_place",
    "list_reminders", "create_reminder", "complete_reminder", "list_recordings",
    "read_recording", "search_transcripts", "update_recording_notes",
    "get_live_meeting_context", "append_meeting_note", "match_meeting_speakers",
    "extract_meeting_commitments", "list_local_models", "mesh_inference", "mail_read_thread",
    "mail_extract_attachment", "mail_propose_draft", "mail_list_messages",
    "mail_snooze_thread", "mail_track_followup", "mail_propose_unsubscribe",
    "list_eval_suites", "create_eval_suite", "run_eval", "compare_eval_runs",
    "list_triggers", "propose_trigger", "test_trigger", "search_workspace",
    "recall_context", "list_folder_syncs", "sync_folder_now", "get_pr_diff",
    "get_pr_review_guide", "list_pr_checks", "propose_pr_review",
    "draft_pr_thread_reply", "start_war_room", "get_war_room_synthesis",
    "record_decision_outcome", "list_due_decision_reviews", "codegraph_blast_radius",
    "codegraph_package_deps", "db_inspect_schema", "db_run_readonly_query", "web_search",
    "fetch_url", "check_ui", "list_messaging_bridges", "send_channel_notification",
    "list_turn_checkpoints", "propose_skill", "list_skill_proposals",
    "list_skill_mining_jobs", "trigger_skill_mining", "get_pr_gate_config",
    "infer_repo_gates", "validate_gates_yaml", "run_pr_gates",
    "propose_pr_gate_settings", "propose_execution_backend", "run_script", "search_tools", "list_space_threads",
    "read_thread_digest", "spawn_space_thread", "steer_space_thread",
    "update_space_thread_state", "propose_space_memory", "request_packages",
    "list_installed_packages", "propose_space_packages",
    "list_home_feed", "post_home_card", "dismiss_home_card",
    "get_runner_storage", "prune_runner_storage", "k8s_snapshot", "list_runners",
];

/// Read-only tools a regular chat's `run_script` program may call.
pub const SCRIPT_TOOLS: &[&str] = ASIDE_TOOLS;

/// Read-only tools a Space Coordinator's `run_script` program may call
///.
pub static COORDINATOR_SCRIPT_TOOLS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    ASIDE_TOOLS
        .iter()
        .chain(COORDINATOR_READ_TOOLS.iter())
        .copied()
        .collect()
});

/// Opt-in workflow agent `tool_scopes`.
fn workflow_scope_tools(scope: &str) -> &'static [&'static str] {
    match scope {
        "knowledge" => &[
            "search_knowledge",
            "read_page",
            "read_artifact",
            "get_backlinks",
            "list_pages",
            "page_outline",
            "list_bases",
            "query_base",
        ],
        "workspace_search" => &["search_workspace", "recall_context"],
        "calendar" => &[
            "list_calendar_events",
            "find_free_slots",
            "propose_calendar_event",
            "list_saved_places",
            "save_place",
        ],
        "reminders" => &["list_reminders", "create_reminder", "complete_reminder"],
        "mail_read" => &[
            "mail_search",
            "mail_list_messages",
            "mail_read_thread",
            "mail_triage_log",
            "mail_propose_draft",
        ],
        "recordings" => &[
            "list_recordings",
            "read_recording",
            "search_transcripts",
            "update_recording_notes",
            "get_live_meeting_context",
            "append_meeting_note",
            "match_meeting_speakers",
            "extract_meeting_commitments",
        ],
        "sheets" => &[
            "sheet_list",
            "sheet_read",
            "sheet_evaluate_formula",
            "sheet_propose_edits",
            "sheet_bind_base",
            "sheet_import_file",
            "sheet_add_chart",
            "sheet_query_pivot",
        ],
        "custom_apps" => &["list_custom_apps", "get_custom_app", "custom_app_sql"],
        "connectors" => &["list_connectors"],
        _ => &[],
    }
}

/// Reports whether a chat run answers an aside (fail closed on unreadable spec).
pub fn is_aside_run(run: &Run) -> bool {
    match runs::spec(run) {
        Ok(spec) => spec.option(OPTION_ASIDE) == "true",
        Err(_) => true,
    }
}

/// Reports whether a chat run is outside every Space (`agentdef::outside_space`).
pub fn is_outside_space_run(run: &Run) -> bool {
    runs::spec(run).is_ok_and(|spec| agentdef::outside_space(&spec))
}

/// Reports whether a chat run has `repo:read` enabled (coding chat).
pub fn is_coding_chat_run(run: &Run) -> bool {
    runs::spec(run).is_ok_and(|spec| spec.mode("repo:read") != Mode::Denied)
}

/// Reports whether a run has Code Mode enabled (`agentdef::code_mode_on`).
pub fn is_code_mode_run(run: &Run) -> bool {
    runs::spec(run).is_ok_and(|spec| agentdef::code_mode_on(&spec))
}

/// Reports whether a workflow step has web search enabled (fail closed on unreadable spec).
pub fn workflow_step_has_web(run: &Run) -> bool {
    match runs::spec(run) {
        Ok(spec) => spec.option(OPTION_WEB_SEARCH) == "true",
        Err(_) => true,
    }
}

/// Computes the allowed MCP tool names for a workflow step run, honoring
/// `workflow_tool_scopes` and `workflow_untrusted_input`.
pub fn workflow_tools_for(run: &Run) -> Vec<String> {
    if workflow_step_has_web(run) {
        return WORKFLOW_WEB_TOOLS.iter().map(|s| (*s).to_owned()).collect();
    }
    let Ok(spec) = runs::spec(run) else {
        return WORKFLOW_TOOLS.iter().map(|s| (*s).to_owned()).collect();
    };
    let raw_scopes = spec.option("workflow_tool_scopes").trim();
    if raw_scopes.is_empty() {
        return WORKFLOW_TOOLS.iter().map(|s| (*s).to_owned()).collect();
    }
    let mut allowed: Vec<String> = WORKFLOW_TOOLS.iter().map(|s| (*s).to_owned()).collect();
    let untrusted = spec.option("workflow_untrusted_input") == "true";
    for sc in raw_scopes.split(',').map(str::trim) {
        if untrusted && sc == "custom_apps" {
            continue;
        }
        for tool_name in workflow_scope_tools(sc) {
            if !allowed.iter().any(|existing| existing == tool_name) {
                allowed.push((*tool_name).to_owned());
            }
        }
    }
    allowed
}

/// Derives the MCP tool profile for `run`.
pub fn profile_for(run: &Run) -> &'static str {
    match run.purpose.as_str() {
        PURPOSE_CHAT => {
            if is_aside_run(run) {
                return PROFILE_ASIDE;
            }
            if is_outside_space_run(run) {
                return PROFILE_CHAT_QUICK;
            }
            match (is_coding_chat_run(run), is_code_mode_run(run)) {
                (true, true) => PROFILE_CHAT_CODE,
                (true, false) => PROFILE_CHAT_CODE_NO_SCRIPT,
                (false, true) => PROFILE_CHAT,
                (false, false) => PROFILE_CHAT_NO_SCRIPT,
            }
        }
        PURPOSE_SPACE_COORDINATOR => {
            if is_code_mode_run(run) {
                PROFILE_SPACE_COORDINATOR
            } else {
                PROFILE_SPACE_COORDINATOR_NO_SCRIPT
            }
        }
        PURPOSE_RESEARCH => PROFILE_RESEARCH,
        PURPOSE_LEARNING => PROFILE_LEARNING,
        PURPOSE_WORKFLOW => {
            if workflow_step_has_web(run) {
                PROFILE_WORKFLOW_WEB
            } else {
                PROFILE_WORKFLOW
            }
        }
        _ => PROFILE_LEAD,
    }
}

/// Whether `profile` marks `EAGER_CODE_VESPER_TOOLS` with `anthropic/alwaysLoad`.
pub fn profile_eager_code(profile: &str) -> bool {
    matches!(
        profile,
        PROFILE_CHAT_CODE
            | PROFILE_CHAT_CODE_NO_SCRIPT
            | PROFILE_PLANNING
            | PROFILE_SUBAGENT
            | PROFILE_LEAD
            | PROFILE_FULL
    )
}

/// Whether `name` should carry `_meta: { "anthropic/alwaysLoad": true }` in MCP `tools/list`.
pub fn is_eager_tool(name: &str, eager_code: bool) -> bool {
    EAGER_VESPER_TOOLS.contains(&name)
        || CODE_MODE_TOOLS.contains(&name)
        || EAGER_COORDINATOR_VESPER_TOOLS.contains(&name)
        || (eager_code && EAGER_CODE_VESPER_TOOLS.contains(&name))
}

/// Returns the server instructions string for `profile`.
pub fn profile_instructions(profile: &str) -> &'static str {
    match profile {
        PROFILE_RESEARCH => {
            "You are a researcher working for Vesper. Your question and AGENTS.md are your instructions; report through submit_findings."
        }
        PROFILE_LEARNING => {
            "You are one step of building a Vesper learning module. Your task and AGENTS.md are your instructions; report through the submit tool they name."
        }
        PROFILE_WORKFLOW | PROFILE_WORKFLOW_WEB => {
            "You are one step of a Vesper workflow. Your task and AGENTS.md are your instructions; report through submit_workflow_output."
        }
        PROFILE_CHAT
        | PROFILE_CHAT_CODE
        | PROFILE_CHAT_NO_SCRIPT
        | PROFILE_CHAT_CODE_NO_SCRIPT
        | PROFILE_CHAT_QUICK => {
            "You are answering a person in a Vesper chat. Your instructions are in AGENTS.md. Use the Vesper tools to look up context and help the person when asked."
        }
        PROFILE_SPACE_COORDINATOR => {
            "You are the orchestration-only Space Coordinator for this Space. Your instructions are in AGENTS.md. Delegate substantive or repo-modifying work to isolated child threads with spawn_space_thread and inspect parallel threads via run_script with tools.list_space_threads and tools.read_thread_digest."
        }
        PROFILE_SPACE_COORDINATOR_NO_SCRIPT => {
            "You are the orchestration-only Space Coordinator for this Space. Your instructions are in AGENTS.md. Delegate substantive or repo-modifying work to isolated child threads with spawn_space_thread and inspect parallel threads with list_space_threads and read_thread_digest."
        }
        PROFILE_ASIDE => {
            "You are answering an aside in a Vesper chat: one question about a reply that is still running. Use the Vesper tools only to read; you can't change anything here."
        }
        PROFILE_PLANNING => {
            "This is a Vesper planning run. Follow the planner instructions returned by whoami: read context and finish with propose_tickets; do not claim a ticket."
        }
        PROFILE_SUBAGENT => {
            "You are a sub agent: a main agent delegated one task to you through Vesper. Your task brief and AGENTS.md are your instructions."
        }
        PROFILE_LEAD => {
            "You are working through Vesper, the tracker your team uses to supervise agents.\n\
Your run instructions are in AGENTS.md, so you don't need whoami. Call claim_ticket; it returns the ticket, so skip get_ticket. Read only relevant attached context; reuse local context instead of fetching it again. post_plan once before editing (step 1 starts current); update_step(n, done) advances to the next step. Tick several criteria at once with check_criterion ns.\n\
Scopes marked requires_approval need request_approval first; brokered ones (like db:migrate) run via\n\
run_gated after approval. When you need a person, comment and call await_human.\n\
Verify every acceptance criterion and check it only with evidence. Implement or delegate any gaps.\n\
Once all criteria are satisfied, commit and push changes within your authorized scopes, record the PR with set_pr,\n\
and finish with complete_run(status=done). Delegate a review only when the change is risky or large."
        }
        _ => {
            "You are working through Vesper, the tracker your team uses to supervise agents.\n\
For planning runs, follow the planner instructions returned by whoami: read context and finish with propose_tickets; do not claim a ticket.\n\
For ticket execution, start with whoami, then claim_ticket (it returns the ticket, so skip get_ticket). Read attached artifacts with read_artifact before\n\
planning, then post_plan before editing anything and call update_step(n, done) as steps finish (done advances to the next step).\n\
Scopes marked requires_approval need request_approval first; brokered ones (like db:migrate) run via\n\
run_gated after approval. When you need a person, comment and call await_human.\n\
Verify every acceptance criterion and check it only with evidence. Implement or delegate any gaps.\n\
Once all criteria are satisfied, commit and push changes within your authorized scopes, record the PR with set_pr,\n\
and finish with complete_run(status=done)."
        }
    }
}

/// Filters `registry` to the tools visible under `profile`.
pub fn allowed_tools_for_profile<'a>(
    registry: &'a ToolRegistry,
    profile: &str,
) -> Vec<&'a ToolDef> {
    registry
        .all()
        .iter()
        .filter(|t| is_tool_allowed_in_profile(t.name.as_str(), profile))
        .collect()
}

/// Filters `registry` to the tools visible for an optional active `run`
/// (honoring per-run workflow `workflow_tool_scopes` in addition to static profiles).
pub fn allowed_tools_for_run<'a>(
    registry: &'a ToolRegistry,
    run: Option<&Run>,
) -> Vec<&'a ToolDef> {
    let Some(run) = run else {
        return allowed_tools_for_profile(registry, PROFILE_FULL);
    };
    if run.purpose == PURPOSE_WORKFLOW {
        let allowed = workflow_tools_for(run);
        return registry
            .all()
            .iter()
            .filter(|t| allowed.iter().any(|name| name == &t.name))
            .collect();
    }
    let host = run.purpose == PURPOSE_CHAT && runs::chat_tools::runs_on_host(&run.resolved_spec);
    allowed_tools_for_profile(registry, profile_for(run))
        .into_iter()
        .filter(|t| !host || !HOST_HIDDEN_CHAT_TOOLS.contains(&t.name.as_str()))
        .collect()
}

/// Reports whether `name` is permitted by the static allowlist for `profile`.
pub fn is_tool_allowed_in_profile(name: &str, profile: &str) -> bool {
    match profile {
        PROFILE_CHAT | PROFILE_CHAT_CODE => {
            CHAT_TOOLS.contains(&name) && chat_tool_in_place(name, false)
        }
        PROFILE_CHAT_NO_SCRIPT | PROFILE_CHAT_CODE_NO_SCRIPT => {
            CHAT_TOOLS.contains(&name)
                && chat_tool_in_place(name, false)
                && !CODE_MODE_TOOLS.contains(&name)
        }
        PROFILE_CHAT_QUICK => {
            CHAT_TOOLS.contains(&name)
                && chat_tool_in_place(name, true)
                && !CODE_MODE_TOOLS.contains(&name)
        }
        PROFILE_SPACE_COORDINATOR => COORDINATOR_TOOLS.contains(&name),
        PROFILE_SPACE_COORDINATOR_NO_SCRIPT => {
            COORDINATOR_TOOLS.contains(&name) && !CODE_MODE_TOOLS.contains(&name)
        }
        PROFILE_ASIDE => ASIDE_TOOLS.contains(&name),
        PROFILE_PLANNING => PLANNING_TOOLS.contains(&name),
        PROFILE_RESEARCH => RESEARCH_TOOLS.contains(&name),
        PROFILE_LEARNING => LEARNING_TOOLS.contains(&name),
        PROFILE_WORKFLOW => WORKFLOW_TOOLS.contains(&name),
        PROFILE_WORKFLOW_WEB => WORKFLOW_WEB_TOOLS.contains(&name),
        PROFILE_SUBAGENT => SUBAGENT_TOOLS.contains(&name),
        PROFILE_LEAD => !LEAD_HIDDEN_TOOLS.contains(&name),
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Chat scope helper
// ---------------------------------------------------------------------------

/// Who a chat or workflow run acts for.
#[derive(Debug, Clone)]
pub struct ChatScope {
    pub chat_id: Uuid,
    pub user_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub memory_space_id: Option<Uuid>,
    pub temporary: bool,
}

/// Resolves the caller's chat scope (`None` unless the token belongs to a chat,
/// Space Coordinator, or workflow step run).
pub async fn chat_scope_for(deps: &Deps, caller: &Caller) -> Result<Option<ChatScope>, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(None);
    };
    let run = run_store::get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("run not found"))?;
    if run.purpose == PURPOSE_WORKFLOW {
        let wf = wf_store::workflow_run_for_agent_run(&deps.pool, Some(run.id))
            .await?
            .ok_or_else(|| McpError::conflict("this step is no longer part of a workflow"))?;
        return Ok(Some(ChatScope {
            chat_id: wf.chat_id,
            user_id: wf.user_id,
            persona_id: None,
            space_id: None,
            memory_space_id: None,
            temporary: false,
        }));
    }
    if !runs::is_chat_purpose(&run.purpose) {
        return Ok(None);
    }
    let chat = chat_store::chat_session_for_run(&deps.pool, Some(run.id))
        .await?
        .ok_or_else(|| McpError::conflict("this chat run is no longer attached to a chat"))?;
    let mut conn = deps.pool.acquire().await?;
    let mem_space = chat_memory_space(&mut conn, &chat).await?;
    Ok(Some(ChatScope {
        chat_id: chat.id,
        user_id: chat.created_by,
        persona_id: chat_speaker_id(&chat),
        space_id: chat.space_id,
        memory_space_id: mem_space,
        temporary: chat.temporary,
    }))
}

/// Like [`chat_scope_for`], returning a conflict error when outside chat.
pub async fn require_chat(deps: &Deps, caller: &Caller) -> Result<ChatScope, McpError> {
    chat_scope_for(deps, caller)
        .await?
        .ok_or_else(|| McpError::conflict("this tool is only available in chat"))
}

// ---------------------------------------------------------------------------
// `whoami`
// ---------------------------------------------------------------------------

const CHAT_INSTRUCTIONS_TEMPLATE: &str = "You are the person's Personal Assistant, chatting in Vesper (chat {chat_id}). Answer directly.\n\
Look things up with search_knowledge, read_page, read_artifact and get_backlinks; search first and open only what matters. Cite what you used with [[…]] links.\n\
You keep a private memory of this person: find entries with search_memory and read_memory, save with save_memory (it updates near-duplicates), and tell the person whenever you save something. Never store credentials or tokens. Honour \"forget that\" with forget_memory, and save nothing when told \"don't remember this\". In a persona chat, about: \"persona\" reaches the persona's own memory (its identity and shared moments) instead.\n\
set_chat_title names the conversation on its first message. When the person shares a YouTube link, read it with get_video_transcript before reacting to the video.\n\
Tools from other MCP servers are the person's Connectors & Managed Plugins (remote_http, server_stdio, or desktop_stdio). Check list_connectors first to inspect each plugin's kind, live runtime_state, Space bindings, desktop host online/offline presence, and available_templates. For official remote MCPs, call propose_connector with template (github, notion, linear, atlassian, sentry, stripe, supabase, cloudflare, google-drive; plus readonly: true for Linear read-only) instead of guessing URLs. A write tool may pause until the person approves it; if a tool says it was denied, don't retry it. If a desktop_stdio plugin's host is offline, fall back to headless microVM checks rather than retrying or hanging. To stage a custom remote or managed plugin (nix_flake, npx_uvx, local_binary), use propose_connector when you're allowed to; never ask for a token in chat. To build a persona-authored MCP service, use create_custom_app(headless: true) for a headless Custom App, or propose_mcp_service to stage a content-hash-pinned scripted server or desktop bundle (or a version update via update_connector_id) for human review and approval.\n\
To call an API with the person's token or key, use http_request from vesper_secrets (list_secrets shows what you may use); you never see a value. If you need one they haven't added (list_secret_names shows what they have), use propose_secret when you're allowed to, and never ask for it in chat. If someone pastes a token into chat anyway, don't repeat it; suggest saving it in Customization › Secrets.\n\
When the person asks, inspect or set things up for them with list_spaces, create_space, create_scheduled_task and create_learning_module, then link what you made. Change, pause or remove their scheduled tasks with list_scheduled_tasks, update_scheduled_task and delete_scheduled_task.";

fn format_chat_instructions(chat_id: Uuid) -> String {
    CHAT_INSTRUCTIONS_TEMPLATE.replace("{chat_id}", &chat_id.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoamiOut {
    pub id: String,
    pub name: String,
    pub handle: String,
    pub role: String,
    pub model: String,
    pub instructions: String,
    pub scopes: BTreeMap<String, String>,
    pub session: String,
    pub live_runs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
}

async fn whoami_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let mut conn = ctx.deps.pool.acquire().await?;
    let (spec, _) = agent_service::current_spec(&mut conn, &ctx.caller.agent).await?;
    drop(conn);

    let mut scopes: BTreeMap<String, String> = spec
        .scopes
        .into_iter()
        .map(|(k, m)| (k, m.as_str().to_owned()))
        .collect();
    let mut model = spec.model;
    let mut instructions = spec.instructions;

    if let Some(run_id) = ctx.caller.run_id
        && let Ok(Some(run)) =
            run_store::get_run(&ctx.deps.pool, run_id, ctx.caller.agent.workspace_id).await
        && let Ok(resolved) = runs::spec(&run)
    {
        model = resolved.model;
        instructions = resolved.instructions;
        scopes.clear();
        for sc in resolved.scopes {
            scopes.insert(sc.scope, sc.mode.as_str().to_owned());
        }
    }

    let mut out = WhoamiOut {
        id: ctx.caller.agent.id.to_string(),
        name: ctx.caller.agent.name.clone(),
        handle: ctx.caller.agent.handle.clone(),
        role: ctx.caller.agent.role.clone(),
        model,
        instructions,
        scopes,
        session: ctx.caller.kind.clone(),
        live_runs: Vec::new(),
        chat_id: None,
    };

    if let Some(scope) = chat_scope_for(&ctx.deps, &ctx.caller).await? {
        out.instructions = format!(
            "{}\n\n{}",
            format_chat_instructions(scope.chat_id),
            out.instructions
        );
        out.chat_id = Some(scope.chat_id.to_string());
        return Ok(serde_json::to_value(out)?);
    }

    let live = run_store::active_runs_for_agent(&ctx.deps.pool, ctx.caller.agent.id).await?;
    out.live_runs = live.into_iter().map(|r| r.id.to_string()).collect();
    Ok(serde_json::to_value(out)?)
}

// ---------------------------------------------------------------------------
// `set_plan`
// ---------------------------------------------------------------------------

const SET_PLAN_MAX_STEPS: usize = 50;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SetPlanIn {
    #[serde(default)]
    pub steps: Vec<SetPlanStep>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SetPlanStep {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub detail: String,
}

async fn set_plan_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let scope = chat_scope_for(&ctx.deps, &ctx.caller).await?;
    if scope.is_none() {
        return Err(McpError::conflict(
            "set_plan only works in a chat; a ticket run posts its plan with post_plan",
        ));
    }
    let input: SetPlanIn = if args.is_null() {
        SetPlanIn::default()
    } else {
        serde_json::from_value(args)?
    };
    if input.steps.len() > SET_PLAN_MAX_STEPS {
        return Err(
            AppError::invalid("steps", format!("give at most {SET_PLAN_MAX_STEPS} steps")).into(),
        );
    }
    for st in &input.steps {
        if st.title.trim().is_empty() {
            return Err(AppError::invalid("steps", "every step needs a title").into());
        }
        if !matches!(
            st.status.as_str(),
            "" | "pending" | "in_progress" | "completed" | "failed"
        ) {
            return Err(AppError::invalid(
                "steps",
                "status must be pending, in_progress, completed or failed",
            )
            .into());
        }
    }
    Ok(json!({ "steps": input.steps.len() }))
}

// ---------------------------------------------------------------------------
// Run efficiency
// ---------------------------------------------------------------------------

/// One test command execution observed in a run's events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub command: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub ms: i64,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Registers all Phase 3a tools into `reg`.
pub fn register_all(reg: &mut ToolRegistry) {
    // @port:meta
    reg.register(ToolDef::new(
        "whoami",
        "Your identity, instructions, scopes and current context.",
        json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        true,
        whoami_tool,
    ));
    reg.register(ToolDef::new(
        "set_plan",
        "Show the person this turn's checklist above the message box: the whole list each time, in order, as steps start, finish or fail. Only for work with several steps. If your harness has its own plan tool (Claude Code's TodoWrite or tasks, Codex's update_plan), use that instead: Vesper reads it the same way.",
        json!({
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "description": "The whole checklist, in order; an empty list clears it",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": {
                                "type": "string",
                                "description": "One short sentence"
                            },
                            "status": {
                                "type": "string",
                                "description": "pending (default), in_progress, completed or failed"
                            },
                            "detail": {
                                "type": "string",
                                "description": "Optional short live note (e.g. which test suite or check this step is waiting on)"
                            }
                        },
                        "required": ["title"]
                    }
                }
            },
            "required": ["steps"]
        }),
        false,
        set_plan_tool,
    ));

    codemode::register(reg);
    chat::register(reg);
    runs_coord::register(reg);
    dev_tools::register(reg);
    knowledge::register(reg);
    comms::register(reg);
    customapps::register(reg);
    dev_workbench::register(reg);
    goals::register(reg);
    desktop_copilot::register(reg);
    k8s::register(reg);
    runners::register(reg);
    parity::register(reg);
}
