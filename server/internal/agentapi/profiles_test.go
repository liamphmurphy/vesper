package agentapi

import (
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// A renamed tool must not silently drop out of a profile.
func TestProfileToolsExist(t *testing.T) {
	for name, list := range map[string][]string{"chat": chatTools, "space_coordinator": coordinatorTools, "planning": planningTools, "subagent": subagentTools, "lead hidden": leadHidden} {
		for _, n := range list {
			if _, ok := ByName[n]; !ok {
				t.Errorf("%s profile lists %q, which isn't in Tools", name, n)
			}
		}
	}
}

// Board writes are lead-only (ADR Kanban board, Decision 6): chat, planning
// and delegated runs are neither served nor allowed them.
func TestBoardToolsLeadOnly(t *testing.T) {
	for _, tool := range []string{"estimate_ticket", "check_epic_criterion", "recheck_review"} {
		if _, ok := ByName[tool]; !ok {
			t.Fatalf("%s isn't in Tools", tool)
		}
		for name, list := range map[string][]string{"chat": chatTools, "space_coordinator": coordinatorTools, "planning": planningTools, "subagent": subagentTools, "lead hidden": leadHidden} {
			if slices.Contains(list, tool) {
				t.Errorf("%s profile allows %s", name, tool)
			}
		}
		for _, p := range []string{profileChat, profilePlanning, profileSubagent} {
			if slices.ContainsFunc(profileTools(p), func(tl Tool) bool { return tl.Name == tool }) {
				t.Errorf("%s profile serves %s", p, tool)
			}
		}
		if !slices.ContainsFunc(profileTools(profileLead), func(tl Tool) bool { return tl.Name == tool }) {
			t.Errorf("lead profile doesn't serve %s", tool)
		}
	}
	// The sub agent profile names the role and points at the brief and AGENTS.md,
	// which carries the lifecycle rules.
	if s := profileInstructions[profileSubagent]; strings.Contains(s, "claim_ticket") || strings.Contains(s, "complete_run") || !strings.Contains(s, "AGENTS.md") {
		t.Errorf("sub agent profile text restates rules: %q", s)
	}
	// get_ticket (with the estimate and epic payload) stays on planning and subagent profiles.
	for name, list := range map[string][]string{"planning": planningTools, "subagent": subagentTools} {
		if !slices.Contains(list, "get_ticket") {
			t.Errorf("%s profile lost get_ticket", name)
		}
	}
}

// asideRefused are the chat tools that change something. Every chat tool is
// either one of these or readable in an aside, so a new chat tool has to be
// classified before an aside can be given it.
var asideRefused = []string{"librarian_pass", "daily_note", "import_vault", "patch_page", "set_properties", "create_base", "update_base_properties", "move_page", "move_folder", "delete_page", "delete_folder", "restore_page_version", "file_capture", "attach_file", "withdraw_suggestion", "set_page_controls", "attach_chat_to_page", "promote_canvas", "confirm_import", "cancel_import", "undo_import", "create_page", "capture_note",
	"write_note", "save_memory", "update_memory", "forget_memory", "use_repository", "request_push", "set_chat_title", "set_plan", "generate_image", "start_video", "update_video", "finish_video", "fail_video", "start_audio", "update_audio", "finish_audio", "fail_audio", "generate_music", "save_file", "render_pdf", "create_mockup",
	"start_playground", "playground_status", "stop_playground", "set_playground_openapi", "propose_persona", "propose_persona_character", "save_link", "browser_snapshot", "browser_observe", "browser_act",
	"submit_research_report", "canvas_create", "canvas_patch", "canvas_comment", "canvas_reply", "design_list", "design_outline", "design_read", "design_render", "design_patch", "design_import", "design_comments", "design_comment", "design_reply", "design_create", "design_components", "design_tokens", "design_inspect", "propose_workflow_edit", "propose_connector", "propose_secret",
	"create_space", "create_scheduled_task", "update_scheduled_task", "delete_scheduled_task", "create_learning_module", "create_custom_app", "update_custom_app", "delete_custom_app", "custom_app_sql", "sync_custom_app_nix_profile", "http_save_request", "http_run_request", "run_subagent", "run_subagents",
	"mail_create_mailbox", "mail_rename_mailbox", "mail_move_messages", "mail_create_rule", "mail_delete_rule", "mail_undo_move", "mail_clear_triage_log", "clear_inbox", "create_reader_annotation", "create_retention_cards", "record_retention_review", "sheet_create", "sheet_propose_edits", "sheet_bind_base", "sheet_import_file", "sheet_add_chart", "propose_calendar_event", "save_place", "create_reminder", "complete_reminder", "update_recording_notes", "get_live_meeting_context", "append_meeting_note", "match_meeting_speakers", "extract_meeting_commitments", "mail_extract_attachment", "mail_propose_draft", "mail_snooze_thread", "mail_track_followup", "mail_propose_unsubscribe", "create_eval_suite", "run_eval", "propose_trigger", "test_trigger", "sync_folder_now", "propose_pr_review", "draft_pr_thread_reply", "start_war_room", "record_decision_outcome", "send_channel_notification", "propose_skill", "trigger_skill_mining", "infer_repo_gates", "run_pr_gates", "propose_pr_gate_settings", "request_packages", "post_home_card", "dismiss_home_card"}

func TestAsideToolsOnlyRead(t *testing.T) {
	for _, n := range asideTools {
		if !slices.Contains(chatTools, n) {
			t.Errorf("aside tool %q isn't a chat tool", n)
		}
		if slices.Contains(asideRefused, n) {
			t.Errorf("aside tool %q changes something", n)
		}
	}
	for _, n := range chatTools {
		// Code Mode's tools are neither: an aside never has Code Mode, and a
		// script can't call them (asideTools are what scripts call).
		if slices.Contains(agentdef.CodeModeTools, n) {
			if slices.Contains(asideTools, n) {
				t.Errorf("Code Mode tool %q is readable in an aside, so scripts could call it", n)
			}
			continue
		}
		if !slices.Contains(asideTools, n) && !slices.Contains(asideRefused, n) {
			t.Errorf("chat tool %q is neither readable in an aside nor refused there", n)
		}
	}
}

// A chat run whose spec marks an aside gets the aside's tools; any other chat
// run keeps the chat's, and an unreadable spec fails closed.
func TestAsideProfile(t *testing.T) {
	run := func(spec string) store.Run { return store.Run{Purpose: "chat", ResolvedSpec: []byte(spec)} }
	if got := profileFor(run(`{"harness_options":{"aside":"true"}}`)); got != profileAside {
		t.Fatalf("aside run profile %q", got)
	}
	if got := profileFor(run(`{"harness_options":{"sandbox":"read-only","code_mode":"true"}}`)); got != profileChat {
		t.Fatalf("chat run profile %q", got)
	}
	if got := profileFor(run(`not json`)); got != profileAside {
		t.Fatalf("unreadable spec profile %q", got)
	}
	for _, tl := range profileTools(profileAside) {
		if !slices.Contains(asideTools, tl.Name) {
			t.Errorf("aside profile serves %s", tl.Name)
		}
	}
}

// Code Mode's tools are served, and loaded up front, only to chats that have
// it; a persona that turned it off and every other run kind go without.
func TestCodeModeProfiles(t *testing.T) {
	run := func(spec string) store.Run { return store.Run{Purpose: "chat", ResolvedSpec: []byte(spec)} }
	for spec, want := range map[string]string{
		`{"harness_options":{"code_mode":"true"}}`: profileChat,
		`{"harness_options":{}}`:                   profileChatNoScript,
		`{"harness_options":{"code_mode":"true"},"scopes":[{"scope":"repo:read","mode":"allowed"}]}`: profileChatCode,
		`{"harness_options":{},"scopes":[{"scope":"repo:read","mode":"allowed"}]}`:                   profileChatCodeNoScript,
	} {
		if got := profileFor(run(spec)); got != want {
			t.Errorf("profileFor(%s) = %q, want %q", spec, got, want)
		}
	}
	serves := func(profile, tool string) bool {
		return slices.ContainsFunc(profileTools(profile), func(tl Tool) bool { return tl.Name == tool })
	}
	for _, tool := range agentdef.CodeModeTools {
		for _, p := range []string{profileChat, profileChatCode} {
			if !serves(p, tool) {
				t.Errorf("%s profile doesn't serve %s", p, tool)
			}
		}
		for _, p := range []string{profileChatNoScript, profileChatCodeNoScript, profileAside, profileLead, profilePlanning, profileSubagent} {
			if serves(p, tool) {
				t.Errorf("%s profile serves %s", p, tool)
			}
		}
	}
	if profileInstructions[profileChatNoScript] == "" || !profileEagerCode(profileChatCodeNoScript) {
		t.Fatal("no-script chat profiles must mirror the chat profiles")
	}
}

func TestChatProfileInstructionsOmitWorkReferences(t *testing.T) {
	for name, text := range map[string]string{
		"profileChat":      profileInstructions[profileChat],
		"chatInstructions": chatInstructions,
	} {
		for _, bad := range []string{"ticket", "epic", "list_projects", "list_runs", "get_run"} {
			if strings.Contains(strings.ToLower(text), bad) {
				t.Errorf("%s still mentions %q:\n%s", name, bad, text)
			}
		}
	}
	for _, want := range []string{"list_spaces", "create_space"} {
		if !strings.Contains(chatInstructions, want) {
			t.Errorf("chatInstructions missing %q", want)
		}
	}
}

// Every registered Vesper tool promised in chatInstructions must actually be
// exposed in runs.ChatTools, otherwise chat personas are instructed to call
// tools their MCP server refuses or never serves.
func TestChatInstructionsToolsAreInChatProfile(t *testing.T) {
	identRe := regexp.MustCompile(`\b[a-z][a-z0-9_]{2,}\b`)
	mentioned := map[string]bool{}
	for _, tok := range identRe.FindAllString(chatInstructions, -1) {
		if _, ok := ByName[tok]; ok {
			mentioned[tok] = true
		}
	}
	for name := range mentioned {
		if !slices.Contains(chatTools, name) {
			t.Errorf("chatInstructions promises tool %q, which is missing from runs.ChatTools", name)
		}
	}
}

// leadOnlyOrInternalTools are registered tools intentionally NOT served to
// chats, planning, subagents, research, learning, or workflow profiles (e.g.
// managed ticket lead tools or deprecated/internal tools). Any newly registered
// tool must be placed in an explicit profile or listed here so a chat tool can
// never silently fall through to profileLead by omission.
var leadOnlyOrInternalTools = []string{
	"report_usage",
	"list_tickets", "next_ticket", "claim_ticket", "update_ticket", "comment_ticket",
	"create_ticket", "update_ticket_blockers", "estimate_ticket",
	"create_epic", "get_epic", "update_epic", "list_epics", "check_epic_criterion",
	"list_runs", "get_run", "reply_to_run",
	"post_plan", "update_step", "log_event", "set_branch", "set_pr",
	"get_prior_attempts", "check_criterion", "await_signal",
	"publish_pattern", "reject_pattern", "delegate", "recheck_review",
	"design_link_ticket",
}

func TestEveryRegisteredToolHasExplicitProfile(t *testing.T) {
	explicit := map[string]bool{}
	for _, list := range [][]string{chatTools, coordinatorTools, planningTools, subagentTools, researchTools, learningTools, workflowTools, leadOnlyOrInternalTools} {
		for _, n := range list {
			explicit[n] = true
		}
	}
	for _, tl := range Tools {
		if !explicit[tl.Name] {
			t.Errorf("registered tool %q is not classified in any profile (runs.ChatTools, runs.CoordinatorTools, planningTools, subagentTools, researchTools, learningTools, workflowTools, or leadOnlyOrInternalTools)", tl.Name)
		}
	}
	for _, n := range leadOnlyOrInternalTools {
		if _, ok := ByName[n]; !ok {
			t.Errorf("leadOnlyOrInternalTools lists stale tool %q not in Tools", n)
		}
		if slices.Contains(chatTools, n) {
			t.Errorf("leadOnlyOrInternalTools lists chat tool %q", n)
		}
	}
}

func TestSpaceCoordinatorProfileAndScriptAllowlist(t *testing.T) {
	coordRun := func(spec string) store.Run {
		return store.Run{Purpose: runs.PurposeSpaceCoordinator, ResolvedSpec: []byte(spec)}
	}
	if got := profileFor(coordRun(`{"harness_options":{"code_mode":"true"}}`)); got != profileSpaceCoordinator {
		t.Fatalf("coordinator profile with code_mode = %q, want %q", got, profileSpaceCoordinator)
	}
	if got := profileFor(coordRun(`{"harness_options":{}}`)); got != profileSpaceCoordinatorNoScript {
		t.Fatalf("coordinator profile without code_mode = %q, want %q", got, profileSpaceCoordinatorNoScript)
	}

	serves := func(profile, tool string) bool {
		return slices.ContainsFunc(profileTools(profile), func(tl Tool) bool { return tl.Name == tool })
	}
	for _, tool := range runs.CoordinatorOnlyTools {
		for _, p := range []string{profileSpaceCoordinator, profileSpaceCoordinatorNoScript} {
			if !serves(p, tool) {
				t.Errorf("%s profile missing coordinator tool %s", p, tool)
			}
		}
		for _, p := range []string{profileChat, profileChatCode, profileChatNoScript, profileChatCodeNoScript, profileAside, profilePlanning, profileSubagent, profileLead, profileResearch, profileLearning, profileWorkflow, profileWorkflowWeb} {
			if serves(p, tool) {
				t.Errorf("non-coordinator profile %s serves coordinator tool %s", p, tool)
			}
		}
	}
	for _, tool := range agentdef.CodeModeTools {
		if !serves(profileSpaceCoordinator, tool) {
			t.Errorf("profileSpaceCoordinator missing %s", tool)
		}
		if serves(profileSpaceCoordinatorNoScript, tool) {
			t.Errorf("profileSpaceCoordinatorNoScript serves %s", tool)
		}
	}
	for _, excluded := range []string{"request_push", "use_repository", "start_playground", "run_pr_gates"} {
		if serves(profileSpaceCoordinator, excluded) {
			t.Errorf("orchestration-only profileSpaceCoordinator must not serve %s", excluded)
		}
	}

	// Code Mode script allowlist: coordinators get list_space_threads and
	// read_thread_digest (read-only), never coordinator write tools; ordinary
	// chats get none of the coordinator tools in run_script.
	chatScript := scriptToolsFor(store.Run{Purpose: runs.PurposeChat})
	coordScript := scriptToolsFor(store.Run{Purpose: runs.PurposeSpaceCoordinator})
	for _, tool := range runs.CoordinatorReadTools {
		if !slices.Contains(coordScript, tool) {
			t.Errorf("coordinator script tools missing read-only tool %s", tool)
		}
		if slices.Contains(chatScript, tool) {
			t.Errorf("ordinary chat script tools must not include coordinator tool %s", tool)
		}
	}
	for _, tool := range runs.CoordinatorWriteTools {
		if slices.Contains(coordScript, tool) || slices.Contains(chatScript, tool) {
			t.Errorf("mutating coordinator tool %s must never be callable inside run_script", tool)
		}
	}
}
