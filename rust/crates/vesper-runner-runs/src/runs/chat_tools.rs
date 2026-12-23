//! The chat MCP surface.

use vesper_harness::agentdef::{CODE_MODE_TOOLS, Resolved, code_mode_on, outside_space};

/// The whole MCP surface of a chat run: workspace context, Knowledge,
/// memory, canvases, designs, custom apps, and wiki notes (`write_note`,
/// which a chat's frozen `wiki:write` turns into suggestions, see
/// [`super::chat::chat_spec`]). The Agent API serves exactly these to chats;
/// a segment remembers the set it was last told about
/// (`runs.chat_tool_names`) so a new one is announced on the next message.
#[rustfmt::skip]
pub const CHAT_TOOLS: &[&str] = &[
    "whoami", "search_knowledge", "read_page", "read_artifact", "get_backlinks", "list_spaces",
    "run_subagent", "run_subagents", "code_symbols", "code_definition", "code_callers",
    "code_grep", "code_search", "librarian_pass", "daily_note", "import_vault", "list_pages",
    "list_bases", "query_base", "create_base", "update_base_properties", "page_outline",
    "patch_page", "set_properties", "move_page", "move_folder", "delete_page", "delete_folder",
    "list_page_versions", "restore_page_version", "file_capture", "attach_file",
    "list_page_reviews", "withdraw_suggestion", "set_page_controls", "attach_chat_to_page",
    "promote_canvas", "knowledge_graph", "list_imports", "confirm_import", "cancel_import",
    "undo_import", "create_page", "capture_note", "suggest_links", "write_note", "search_memory",
    "read_memory", "save_memory", "update_memory", "forget_memory", "search_chats", "read_chat",
    "list_turn_timings",
    "search_repositories", "use_repository", "request_push", "set_chat_title", "set_plan",
    "generate_image", "start_video", "update_video", "finish_video", "fail_video", "start_audio",
    "update_audio", "finish_audio", "fail_audio", "generate_music", "save_file", "render_pdf",
    "create_mockup", "start_playground", "playground_status", "stop_playground",
    "set_playground_openapi", "get_video_transcript", "propose_persona",
    "propose_persona_character", "list_saved_links", "save_link", "browser_snapshot",
    "browser_observe", "browser_act", "desktop_observe", "desktop_screenshot", "desktop_act",
    "search_library", "read_library_item", "list_inbox",
    "clear_inbox", "submit_research_report", "canvas_create", "canvas_patch", "canvas_read",
    "canvas_list", "canvas_comment", "canvas_reply", "design_list", "design_outline",
    "design_read", "design_render", "design_patch", "design_import", "design_comments",
    "design_comment", "design_reply", "design_create", "list_workflows", "read_workflow",
    "propose_workflow_edit", "propose_connector", "propose_mcp_service", "propose_secret",
    "list_connectors",
    "list_secret_names", "create_space", "create_scheduled_task", "list_scheduled_tasks",
    "update_scheduled_task", "delete_scheduled_task", "create_learning_module",
    "list_learning_modules", "get_learning_progress", "design_flows", "design_components",
    "design_tokens", "design_inspect", "list_custom_apps", "get_custom_app", "create_custom_app",
    "update_custom_app", "delete_custom_app", "custom_app_sql", "sync_custom_app_nix_profile",
    "http_list_workspaces", "http_get_workspace", "http_save_request", "http_run_request",
    "mail_list_mailboxes", "mail_create_mailbox", "mail_rename_mailbox", "mail_search",
    "mail_move_messages", "mail_list_rules", "mail_create_rule", "mail_delete_rule",
    "mail_triage_log", "mail_undo_move", "mail_clear_triage_log", "list_reader_annotations",
    "create_reader_annotation", "list_retention_cards", "create_retention_cards",
    "record_retention_review", "sheet_list", "sheet_read", "sheet_create", "sheet_propose_edits",
    "sheet_evaluate_formula", "sheet_bind_base", "sheet_import_file", "sheet_add_chart",
    "sheet_query_pivot", "list_calendar_events", "find_free_slots", "propose_calendar_event",
    "list_saved_places", "save_place", "list_reminders", "create_reminder", "complete_reminder",
    "list_recordings", "read_recording", "search_transcripts", "update_recording_notes",
    "get_live_meeting_context", "append_meeting_note", "match_meeting_speakers",
    "extract_meeting_commitments", "list_local_models", "mesh_inference", "mail_read_thread",
    "mail_extract_attachment", "mail_propose_draft", "mail_list_messages", "mail_snooze_thread",
    "mail_track_followup", "mail_propose_unsubscribe", "list_eval_suites", "create_eval_suite",
    "run_eval", "compare_eval_runs", "list_triggers", "propose_trigger", "test_trigger",
    "search_workspace", "recall_context", "list_folder_syncs", "sync_folder_now", "get_pr_diff",
    "get_pr_review_guide", "list_pr_checks", "propose_pr_review", "draft_pr_thread_reply",
    "start_war_room", "get_war_room_synthesis", "record_decision_outcome",
    "list_due_decision_reviews", "codegraph_blast_radius", "codegraph_package_deps",
    "db_inspect_schema", "db_run_readonly_query", "web_search", "fetch_url", "check_ui",
    "list_messaging_bridges", "send_channel_notification", "list_turn_checkpoints",
    "propose_skill", "list_skill_proposals", "list_skill_mining_jobs", "trigger_skill_mining",
    "get_pr_gate_config", "infer_repo_gates", "validate_gates_yaml", "run_pr_gates",
    "propose_pr_gate_settings", "propose_execution_backend", "run_script", "search_tools", "request_packages",
    "list_installed_packages", "propose_space_packages", "list_home_feed",
    "post_home_card", "dismiss_home_card", "get_runner_storage", "prune_runner_storage",
    "k8s_snapshot",
    "propose_goal", "get_goal", "report_progress", "declare_blocked", "submit_goal_verdict",
    "list_wisps", "sleep_wisp", "wake_wisp", "update_wisp_contract",
    "propose_chat_move",
];

/// Chat tools only a chat in a Space gets: repositories and code, pull
/// requests and gates, delegation and scripts, building tools (designs,
/// custom apps, HTTP workbench, evals, skills, packages) and runner admin.
/// A chat outside every Space keeps the personal-assistant rest, plus
/// [`CHAT_ONLY_TOOLS`] to hand work to a Space.
#[rustfmt::skip]
pub const SPACE_ONLY_CHAT_TOOLS: &[&str] = &[
    "run_subagent", "run_subagents", "code_symbols", "code_definition", "code_callers",
    "code_grep", "code_search", "list_turn_timings", "search_repositories", "use_repository",
    "request_push", "create_mockup", "start_playground", "playground_status",
    "stop_playground", "set_playground_openapi", "design_list", "design_outline", "design_read",
    "design_render", "design_patch", "design_import", "design_comments", "design_comment",
    "design_reply", "design_create", "design_flows", "design_components", "design_tokens",
    "design_inspect", "propose_workflow_edit", "propose_mcp_service", "create_custom_app",
    "update_custom_app", "delete_custom_app", "custom_app_sql", "sync_custom_app_nix_profile",
    "http_list_workspaces", "http_get_workspace", "http_save_request", "http_run_request",
    "list_eval_suites", "create_eval_suite", "run_eval", "compare_eval_runs", "get_pr_diff",
    "get_pr_review_guide", "list_pr_checks", "propose_pr_review", "draft_pr_thread_reply",
    "start_war_room", "get_war_room_synthesis", "codegraph_blast_radius",
    "codegraph_package_deps", "db_inspect_schema", "db_run_readonly_query", "propose_skill",
    "list_skill_proposals", "list_skill_mining_jobs", "trigger_skill_mining",
    "get_pr_gate_config", "infer_repo_gates", "validate_gates_yaml", "run_pr_gates",
    "propose_pr_gate_settings", "run_script", "search_tools", "request_packages",
    "list_installed_packages", "propose_space_packages", "get_runner_storage",
    "prune_runner_storage", "k8s_snapshot",
];

/// Chat tools only a chat outside every Space gets: a chat in a Space
/// already has its home.
pub const CHAT_ONLY_TOOLS: &[&str] = &["propose_chat_move"];

/// Whether a chat with `outside_space` set may see `name`.
pub fn chat_tool_in_place(name: &str, outside_space: bool) -> bool {
    if outside_space {
        !SPACE_ONLY_CHAT_TOOLS.contains(&name)
    } else {
        !CHAT_ONLY_TOOLS.contains(&name)
    }
}

/// Chat tools a turn on the person's own machine doesn't get: Vesper's
/// package installs only reach microVMs. On host the persona installs with
/// the machine's own package manager, one approval per install.
pub const HOST_HIDDEN_CHAT_TOOLS: &[&str] = &["request_packages", "list_installed_packages"];

/// Whether a run's resolved spec runs on the person's own machine (host or
/// contained).
pub fn runs_on_host(resolved_spec: &serde_json::Value) -> bool {
    crate::execution::is_host_class(crate::execution::run_isolation(resolved_spec))
}

/// The MCP surface of a chat run with `spec`: [`CHAT_TOOLS`] for where the
/// chat is ([`chat_tool_in_place`]), less Code Mode's tools when its persona
/// turned Code Mode off, less [`HOST_HIDDEN_CHAT_TOOLS`] on host or
/// contained, and less `web_search` on harnesses with native web search when
/// no Vesper search backend is configured.
pub fn chat_tools_for(spec: &Resolved) -> Vec<String> {
    let host = crate::execution::is_host_class(spec.option(crate::execution::OPTION_ISOLATION));
    let hide_vesper_web_search = vesper_harness::agentdef::caps_of(&spec.harness).native_web_search
        && spec.option(vesper_harness::agentdef::OPTION_VESPER_WEB_SEARCH) != "true";
    let outside_space = outside_space(spec);
    without_code_mode_tools(CHAT_TOOLS, spec)
        .into_iter()
        .filter(|name| chat_tool_in_place(name, outside_space))
        .filter(|name| !host || !HOST_HIDDEN_CHAT_TOOLS.contains(&name.as_str()))
        .filter(|name| !hide_vesper_web_search || name != "web_search")
        .collect()
}

/// `tools` as owned names, dropping Code Mode's when `spec` has it off.
pub(crate) fn without_code_mode_tools(tools: &[&str], spec: &Resolved) -> Vec<String> {
    let on = code_mode_on(spec);
    tools
        .iter()
        .filter(|name| on || !CODE_MODE_TOOLS.contains(name))
        .map(|name| (*name).to_owned())
        .collect()
}
