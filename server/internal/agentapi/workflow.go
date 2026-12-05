package agentapi

import (
	"context"
	"errors"
	"slices"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// workflowTools is a workflow step's default MCP surface: read its project, then report.
var workflowTools = []string{"submit_workflow_output", "search_knowledge", "read_page", "read_artifact", "get_ticket", "get_backlinks"}

// workflowWebTools is the surface of a step that reads the web: it can't also
// read the workspace, so a page's instructions have nothing to carry out.
var workflowWebTools = []string{"submit_workflow_output"}

// workflowScopeTools maps opt-in workflow agent tool_scopes to allowed MCP tools.
var workflowScopeTools = map[string][]string{
	"knowledge":        {"search_knowledge", "read_page", "read_artifact", "get_backlinks", "list_pages", "page_outline", "list_bases", "query_base"},
	"workspace_search": {"search_workspace", "recall_context"},
	"calendar":         {"list_calendar_events", "find_free_slots", "propose_calendar_event", "list_saved_places", "save_place"},
	"reminders":        {"list_reminders", "create_reminder", "complete_reminder"},
	"mail_read":        {"mail_search", "mail_list_messages", "mail_read_thread", "mail_triage_log", "mail_propose_draft"},
	"recordings":       {"list_recordings", "read_recording", "search_transcripts", "update_recording_notes", "get_live_meeting_context", "append_meeting_note", "match_meeting_speakers", "extract_meeting_commitments"},
	"sheets":           {"sheet_list", "sheet_read", "sheet_evaluate_formula", "sheet_propose_edits", "sheet_bind_base", "sheet_import_file", "sheet_add_chart", "sheet_query_pivot"},
	"custom_apps":      {"list_custom_apps", "get_custom_app", "custom_app_sql"},
	"connectors":       {"list_connectors"},
}

func workflowStepHasWeb(run store.Run) bool {
	spec, err := runs.Spec(run)
	return err != nil || spec.HarnessOptions[agentdef.OptionWebSearch] == "true"
}

func workflowToolsFor(run store.Run) []string {
	if workflowStepHasWeb(run) {
		return workflowWebTools
	}
	spec, err := runs.Spec(run)
	if err != nil {
		return workflowTools
	}
	rawScopes := strings.TrimSpace(spec.HarnessOptions["workflow_tool_scopes"])
	if rawScopes == "" {
		return workflowTools
	}
	allowed := slices.Clone(workflowTools)
	untrusted := spec.HarnessOptions["workflow_untrusted_input"] == "true"
	for _, sc := range strings.Split(rawScopes, ",") {
		sc = strings.TrimSpace(sc)
		if untrusted && sc == "custom_apps" {
			continue
		}
		for _, toolName := range workflowScopeTools[sc] {
			if !slices.Contains(allowed, toolName) {
				allowed = append(allowed, toolName)
			}
		}
	}
	return allowed
}

// workflowScope is a workflow step's chat scope: like the chat itself, it reads
// every project, and its chat's project is the default for anything it creates.
func workflowScope(ctx context.Context, d Deps, run store.Run) (*chatScope, error) {
	wf, err := d.Q.WorkflowRunForAgentRun(ctx, &run.ID)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.Conflict("this step is no longer part of a workflow")
	}
	if err != nil {
		return nil, err
	}
	p, err := runs.OptionalProject(ctx, d.Q, wf.WorkspaceID, wf.ProjectID)
	if err != nil {
		return nil, err
	}
	return &chatScope{ChatID: wf.ChatID, ProjectKey: p.Key, UserID: wf.UserID}, nil
}

func workflowChatScope(ctx context.Context, d Deps, c agents.Caller, tool string) (*chatScope, error) {
	s, err := chatScopeFor(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if s == nil {
		return nil, apperr.Conflict("%s only works in a chat with a person", tool)
	}
	return s, nil
}

type NoWorkflowIn struct{}

func listWorkflows(ctx context.Context, d Deps, c agents.Caller, _ NoWorkflowIn) (any, error) {
	s, err := workflowChatScope(ctx, d, c, "list_workflows")
	if err != nil {
		return nil, err
	}
	rows, err := d.Q.ListWorkflows(ctx, store.ListWorkflowsParams{WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	out := make([]map[string]any, 0, len(rows))
	for _, w := range rows {
		out = append(out, map[string]any{"id": w.ID, "name": w.Name, "description": w.Description, "published_version": w.PublishedVersion})
	}
	return map[string]any{"workflows": out}, nil
}

type ReadWorkflowIn struct {
	WorkflowID uuid.UUID `json:"workflow_id"`
}

func readWorkflow(ctx context.Context, d Deps, c agents.Caller, in ReadWorkflowIn) (any, error) {
	s, err := workflowChatScope(ctx, d, c, "read_workflow")
	if err != nil {
		return nil, err
	}
	w, err := d.Q.GetWorkflow(ctx, store.GetWorkflowParams{ID: in.WorkflowID, WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	} else if err != nil {
		return nil, err
	}
	g, err := runs.ParseWorkflowGraph(w.Draft)
	if err != nil {
		return nil, err
	}
	return map[string]any{"id": w.ID, "name": w.Name, "description": w.Description, "published_version": w.PublishedVersion, "draft": g, "issues": runs.ValidateWorkflow(g)}, nil
}

type ProposeWorkflowEditIn struct {
	WorkflowID  *uuid.UUID        `json:"workflow_id,omitempty" jsonschema:"The workflow to change; omit to start a new one"`
	Name        string            `json:"name,omitempty" jsonschema:"Required for a new workflow"`
	Description string            `json:"description,omitempty" jsonschema:"For a new workflow: when it should be used"`
	Summary     string            `json:"summary" jsonschema:"One sentence on what this change does"`
	Ops         []runs.WorkflowOp `json:"ops" jsonschema:"The edits, applied in order"`
}

func proposeWorkflowEdit(ctx context.Context, d Deps, c agents.Caller, in ProposeWorkflowEditIn) (any, error) {
	s, err := workflowChatScope(ctx, d, c, "propose_workflow_edit")
	if err != nil {
		return nil, err
	}
	chat, err := d.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: s.ChatID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	can, err := runs.SpeakerCanCreateWorkflows(ctx, d.Q, chat)
	if err != nil {
		return nil, err
	}
	if !can {
		return nil, apperr.Conflict("This persona can't create workflows; tell the person it isn't enabled in Manage personas.")
	}
	p, err := d.Runs.ProposeWorkflowEdit(ctx, c.Agent.WorkspaceID, s.UserID, &s.ChatID, runs.WorkflowProposalInput{WorkflowID: in.WorkflowID, Name: in.Name, Description: in.Description, Summary: in.Summary, Ops: in.Ops})
	if err != nil {
		return nil, err
	}
	return map[string]any{"proposed": true, "workflow_id": p.WorkflowID, "proposal_id": p.ID, "workflows_url": "/workflows/" + p.WorkflowID.String(), "state": "waiting for the person to apply it"}, nil
}

type SubmitWorkflowOutputIn struct {
	Output string `json:"output" jsonschema:"Your complete result, in markdown"`
	Check  string `json:"check,omitempty" jsonschema:"Only when your task says this step is a check: pass if every requirement is met, otherwise fail"`
}

func submitWorkflowOutput(ctx context.Context, d Deps, c agents.Caller, in SubmitWorkflowOutputIn) (any, error) {
	if c.RunID == nil {
		return nil, apperr.Conflict("submit_workflow_output only works in a workflow step")
	}
	if err := d.Runs.SubmitWorkflowOutput(ctx, *c.RunID, in.Output, in.Check); err != nil {
		return nil, err
	}
	return map[string]any{"saved": true}, nil
}
