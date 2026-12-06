package httpapi

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// Each caller kind is served its own tool set and instructions.
func TestMCPProfiles(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	atlas, _ := q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "atlas"})
	tr := &tracker.Service{Pool: pool}
	srv := &Server{
		AnonymousAPI: true,
		Version:      "test", Pool: pool, Q: q, Tracker: tr, Artifacts: arts, Agents: &agents.Service{Pool: pool},
		Log:  slog.New(slog.NewTextHandler(io.Discard, nil)),
		Runs: &runs.Service{Pool: pool, Tracker: tr, Artifacts: arts},
		Wiki: &wiki.Service{Pool: pool, Artifacts: arts, Tracker: tr},
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	ticket, err := tr.Create(ctx, ws, tracker.UserActor(me.ID), tracker.NewTicket{ProjectKey: "PAY", Title: "Profiles"})
	if err != nil {
		t.Fatal(err)
	}
	mkRun := func(ticketID, parent *uuid.UUID, purpose string) string {
		t.Helper()
		run, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, TicketID: ticketID, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{}`), Harness: "claude", Model: "test", ParentRunID: parent, Purpose: purpose})
		if err != nil {
			t.Fatal(err)
		}
		tok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles", &run.ID, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		return tok
	}
	lead, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, TicketID: &ticket.ID, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{}`), Harness: "claude", Model: "test", Purpose: "ticket"})
	if err != nil {
		t.Fatal(err)
	}
	leadTok, _, _ := agents.IssueToken(ctx, q, atlas.ID, "run", "lead", &lead.ID, nil, nil)
	unmanaged, _, _ := agents.IssueToken(ctx, q, atlas.ID, "unmanaged", "profiles", nil, nil, nil)

	var all []string
	for _, tl := range agentapi.Tools {
		all = append(all, tl.Name)
	}
	without := func(hide ...string) []string {
		return slices.DeleteFunc(slices.Clone(all), func(n string) bool { return slices.Contains(hide, n) })
	}
	subTools := []string{"get_ticket", "search_memory", "read_memory", "read_artifact", "create_artifact", "comment", "request_approval", "wait_for_approval", "run_gated", "await_human", "search_knowledge", "find_pattern", "propose_pattern", "list_proposed_patterns", "read_page", "write_note", "get_backlinks", "list_bases", "query_base", "complete_run", "run_subagent", "run_subagents", "code_symbols", "code_definition", "code_callers", "code_grep", "code_search"}
	chatTools := slices.Clone(runs.ChatTools)
	planTools := []string{"whoami", "get_ticket", "read_artifact", "search_knowledge", "read_page", "get_backlinks", "list_bases", "query_base", "propose_tickets", "run_subagent", "run_subagents", "code_symbols", "code_definition", "code_callers", "code_grep", "code_search"}

	connect := func(tok string) *mcp.ClientSession {
		t.Helper()
		client := mcp.NewClient(&mcp.Implementation{Name: "test-agent", Version: "1"}, nil)
		sess, err := client.Connect(ctx, &mcp.StreamableClientTransport{
			Endpoint: ts.URL + "/mcp", HTTPClient: &http.Client{Transport: bearer{tok, http.DefaultTransport}}, DisableStandaloneSSE: true,
		}, nil)
		if err != nil {
			t.Fatal(err)
		}
		releaseOnCleanup(t, func() { _ = sess.Close() })
		return sess
	}
	names := func(sess *mcp.ClientSession) []string {
		t.Helper()
		res, err := sess.ListTools(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, tl := range res.Tools {
			out = append(out, tl.Name)
		}
		slices.Sort(out)
		return out
	}
	check := func(label string, sess *mcp.ClientSession, want []string) {
		t.Helper()
		want = slices.Sorted(slices.Values(want))
		if got := names(sess); !slices.Equal(got, want) {
			t.Errorf("%s tools = %v, want %v", label, got, want)
		}
	}

	sub := connect(mkRun(&ticket.ID, &lead.ID, "ticket"))
	leadSess := connect(leadTok)
	check("subagent", sub, subTools)
	check("lead", leadSess, without("submit_outline", "submit_lesson", "submit_review", "submit_workflow_output", "list_workflows", "read_workflow", "propose_workflow_edit", "submit_findings", "submit_research_report", "list_saved_links", "save_link", "browser_snapshot", "browser_observe", "browser_act", "search_library", "read_library_item", "list_inbox", "clear_inbox", "report_usage", "next_ticket", "save_memory", "update_memory", "forget_memory", "search_chats", "read_chat", "search_repositories", "use_repository", "request_push", "set_chat_title", "set_plan", "list_tickets", "list_runs", "get_run", "generate_image", "start_video", "update_video", "finish_video", "fail_video", "start_audio", "update_audio", "finish_audio", "fail_audio", "generate_music", "save_file", "render_pdf", "start_playground", "playground_status", "stop_playground", "set_playground_openapi", "get_video_transcript", "propose_persona", "propose_persona_character", "canvas_create", "canvas_patch", "canvas_read", "canvas_list", "canvas_comment", "canvas_reply", "design_list", "design_outline", "design_read", "design_render", "design_patch", "design_import", "design_comments", "design_comment", "design_reply", "design_create", "list_connectors", "list_secret_names", "list_spaces", "create_space", "create_scheduled_task", "list_scheduled_tasks", "update_scheduled_task", "delete_scheduled_task", "create_learning_module", "list_learning_modules", "get_learning_progress", "design_flows", "design_components", "design_tokens", "design_inspect", "design_link_ticket", "list_custom_apps", "get_custom_app", "create_custom_app", "update_custom_app", "delete_custom_app", "custom_app_sql", "sync_custom_app_nix_profile", "http_list_workspaces", "http_get_workspace", "http_save_request", "http_run_request", "mail_list_mailboxes", "mail_create_mailbox", "mail_rename_mailbox", "mail_search", "mail_move_messages", "mail_list_rules", "mail_create_rule", "mail_delete_rule", "mail_triage_log", "mail_undo_move", "mail_clear_triage_log", "create_base", "update_base_properties", "list_reader_annotations", "create_reader_annotation", "list_retention_cards", "create_retention_cards", "record_retention_review", "sheet_list", "sheet_read", "sheet_create", "sheet_propose_edits", "sheet_evaluate_formula", "sheet_bind_base", "sheet_import_file", "sheet_add_chart", "sheet_query_pivot", "list_calendar_events", "find_free_slots", "propose_calendar_event", "list_saved_places", "save_place", "list_reminders", "create_reminder", "complete_reminder", "list_recordings", "read_recording", "search_transcripts", "update_recording_notes", "get_live_meeting_context", "append_meeting_note", "match_meeting_speakers", "extract_meeting_commitments", "list_local_models", "mail_read_thread", "mail_extract_attachment", "mail_propose_draft", "mail_list_messages", "mail_snooze_thread", "mail_track_followup", "mail_propose_unsubscribe", "list_eval_suites", "create_eval_suite", "run_eval", "compare_eval_runs", "list_triggers", "propose_trigger", "test_trigger", "search_workspace", "recall_context", "list_folder_syncs", "sync_folder_now", "get_pr_diff", "get_pr_review_guide", "list_pr_checks", "propose_pr_review", "draft_pr_thread_reply", "start_war_room", "get_war_room_synthesis", "record_decision_outcome", "list_due_decision_reviews", "codegraph_blast_radius", "codegraph_package_deps", "db_inspect_schema", "db_run_readonly_query", "web_search", "fetch_url", "list_messaging_bridges", "send_channel_notification", "list_turn_checkpoints", "propose_skill", "list_skill_proposals", "list_skill_mining_jobs", "trigger_skill_mining", "get_pr_gate_config", "infer_repo_gates", "validate_gates_yaml", "run_pr_gates", "propose_pr_gate_settings", "run_script", "search_tools", "list_space_threads", "read_thread_digest", "spawn_space_thread", "steer_space_thread", "update_space_thread_state", "propose_space_memory", "request_packages", "list_installed_packages", "sync_workspace_edits", "list_home_feed", "post_home_card", "dismiss_home_card"))
	check("chat without Code Mode", connect(mkRun(nil, nil, "chat")), slices.DeleteFunc(slices.Clone(chatTools), func(n string) bool { return slices.Contains(agentdef.CodeModeTools, n) }))
	// Claude Code defers MCP tools behind tool search unless the server marks
	// them alwaysLoad: the tools nearly every turn starts with are marked, and
	// coding turns additionally mark code-graph search tools alwaysLoad so agents
	// call them in one shot instead of paying a discovery turn (LAZYAGENTS-254).
	alwaysLoad := func(sess *mcp.ClientSession) []string {
		t.Helper()
		res, err := sess.ListTools(ctx, nil)
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, tl := range res.Tools {
			if tl.Meta["anthropic/alwaysLoad"] == true {
				out = append(out, tl.Name)
			}
		}
		slices.Sort(out)
		return out
	}
	for _, name := range slices.Concat(agentdef.EagerVesperTools, agentdef.EagerCodeVesperTools, agentdef.EagerCoordinatorVesperTools) {
		if !slices.Contains(all, name) {
			t.Errorf("eager tool %s isn't a Vesper tool", name)
		}
	}
	if got, want := alwaysLoad(connect(mkRun(nil, nil, "chat"))), []string{"request_push", "run_subagent", "run_subagents", "set_chat_title"}; !slices.Equal(got, want) {
		t.Errorf("non-coding chat alwaysLoad tools = %v, want %v", got, want)
	}
	codingChatRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  ws,
		AgentID:      atlas.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: json.RawMessage(`{"scopes":[{"scope":"repo:read","mode":"allowed"}]}`),
		Harness:      "claude",
		Model:        "test",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	codingChatTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-code", &codingChatRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	wantCodingChatAlways := []string{"code_callers", "code_definition", "code_grep", "code_search", "code_symbols", "request_push", "run_subagent", "run_subagents", "set_chat_title"}
	if got := alwaysLoad(connect(codingChatTok)); !slices.Equal(got, wantCodingChatAlways) {
		t.Errorf("coding chat alwaysLoad tools = %v, want %v", got, wantCodingChatAlways)
	}
	scriptRun, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{"harness_options":{"code_mode":"true"}}`), Harness: "claude", Model: "test", Purpose: "chat"})
	if err != nil {
		t.Fatal(err)
	}
	scriptTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-script", &scriptRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	scriptSess := connect(scriptTok)
	check("chat with Code Mode", scriptSess, chatTools)
	if got, want := alwaysLoad(scriptSess), []string{"request_push", "run_script", "run_subagent", "run_subagents", "search_tools", "set_chat_title"}; !slices.Equal(got, want) {
		t.Errorf("Code Mode chat alwaysLoad tools = %v, want %v", got, want)
	}
	coordRun, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  ws,
		AgentID:      atlas.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: json.RawMessage(`{"harness_options":{"code_mode":"true","space_coordinator":"true"}}`),
		Harness:      "claude",
		Model:        "test",
		Purpose:      runs.PurposeSpaceCoordinator,
	})
	if err != nil {
		t.Fatal(err)
	}
	coordTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles-coord", &coordRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	coordSess := connect(coordTok)
	check("space_coordinator with Code Mode", coordSess, runs.CoordinatorTools)
	wantCoordAlways := []string{"list_space_threads", "propose_space_memory", "read_thread_digest", "run_script", "run_subagent", "run_subagents", "search_tools", "set_chat_title", "spawn_space_thread", "steer_space_thread", "update_space_thread_state"}
	if got := alwaysLoad(coordSess); !slices.Equal(got, wantCoordAlways) {
		t.Errorf("space_coordinator alwaysLoad tools = %v, want %v", got, wantCoordAlways)
	}
	check("space_coordinator without Code Mode", connect(mkRun(nil, nil, runs.PurposeSpaceCoordinator)), slices.DeleteFunc(slices.Clone(runs.CoordinatorTools), func(n string) bool { return slices.Contains(agentdef.CodeModeTools, n) }))
	if got := alwaysLoad(leadSess); !slices.Contains(got, "claim_ticket") || !slices.Contains(got, "complete_run") || !slices.Contains(got, "code_grep") || !slices.Contains(got, "code_search") || slices.Contains(got, "read_page") {
		t.Errorf("lead alwaysLoad tools = %v", got)
	}
	if got := alwaysLoad(sub); !slices.Contains(got, "code_symbols") || !slices.Contains(got, "code_grep") || !slices.Contains(got, "code_search") {
		t.Errorf("subagent alwaysLoad tools = %v", got)
	}
	check("planning", connect(mkRun(nil, nil, "planning")), planTools)
	check("course run", connect(mkRun(nil, nil, "learning")), []string{"submit_outline", "submit_lesson", "submit_review"})
	check("workflow step", connect(mkRun(nil, nil, "workflow")), []string{"submit_workflow_output", "search_knowledge", "read_page", "read_artifact", "get_ticket", "get_backlinks"})
	// A step that reads the web gets nothing from the workspace.
	webRun, err := q.CreateRun(ctx, store.CreateRunParams{WorkspaceID: ws, AgentID: atlas.ID, Mode: "managed", State: "running", ResolvedSpec: json.RawMessage(`{"harness_options":{"web_search":"true"}}`), Harness: "claude", Model: "test", Purpose: "workflow"})
	if err != nil {
		t.Fatal(err)
	}
	webTok, _, err := agents.IssueToken(ctx, q, atlas.ID, "run", "profiles", &webRun.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	check("web workflow step", connect(webTok), []string{"submit_workflow_output"})
	check("unmanaged", connect(unmanaged), all)

	subIns, leadIns := sub.InitializeResult().Instructions, leadSess.InitializeResult().Instructions
	if subIns == leadIns || strings.Contains(subIns, "skip get_ticket") || !strings.Contains(leadIns, "skip get_ticket") {
		t.Errorf("instructions not per profile:\nsub: %s\nlead: %s", subIns, leadIns)
	}

	// The profile check refuses hidden tools by name, and leaves allowed ones alone.
	for _, name := range []string{"post_plan", "claim_ticket"} {
		res, err := sub.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: map[string]any{}})
		if err == nil && !res.IsError {
			t.Errorf("delegated run called %s without error", name)
		}
	}
	callRaw := func(tok, name string, args any) (int, string) {
		raw, _ := json.Marshal(args)
		req, _ := http.NewRequest("POST", ts.URL+"/api/v1/agent/tools/"+name, strings.NewReader(string(raw)))
		req.Header.Set("Authorization", "Bearer "+tok)
		res, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		b, _ := io.ReadAll(res.Body)
		return res.StatusCode, string(b)
	}
	subTok := mkRun(&ticket.ID, &lead.ID, "ticket")
	if code, body := callRaw(subTok, "post_plan", map[string]any{}); code != 409 || !strings.Contains(body, "isn't available to delegated runs") {
		t.Errorf("post_plan = %d %s", code, body)
	}
	if code, body := callRaw(subTok, "get_ticket", map[string]any{"ticket": ticket.Key}); code != 200 {
		t.Errorf("get_ticket = %d %s", code, body)
	}
	if code, body := callRaw(subTok, "complete_run", map[string]any{"status": "done", "summary": "ok"}); strings.Contains(body, "isn't available") {
		t.Errorf("complete_run blocked by profile: %d %s", code, body)
	}
}
