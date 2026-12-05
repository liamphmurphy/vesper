package runs

import (
	"context"
	"errors"
	"slices"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	// PurposeChat is an ordinary Personal Assistant conversation.
	PurposeChat = "chat"
	// PurposeSpaceCoordinator is a Space's orchestration-only Coordinator chat.
	PurposeSpaceCoordinator = "space_coordinator"
)

// IsChatPurpose reports whether a run purpose belongs to an interactive chat
// session (ordinary chat or Space Coordinator) for shared turn lifecycle,
// messaging, SSE, cost attribution, and Live Activity plumbing.
func IsChatPurpose(purpose string) bool {
	return purpose == PurposeChat || purpose == PurposeSpaceCoordinator
}

// CoordinatorReadTools are the read-only Space Coordinator MCP tools that are
// also callable programmatically inside run_script for coordinator runs.
var CoordinatorReadTools = []string{
	"list_space_threads",
	"read_thread_digest",
}

// CoordinatorWriteTools are the direct-only Space Coordinator MCP tools that
// spawn, steer, resolve child threads, or propose durable Space memories.
var CoordinatorWriteTools = []string{
	"spawn_space_thread",
	"steer_space_thread",
	"update_space_thread_state",
	"propose_space_memory",
}

// CoordinatorOnlyTools are the MCP tools exclusive to runs.purpose = 'space_coordinator'.
var CoordinatorOnlyTools = append(slices.Clone(CoordinatorReadTools), CoordinatorWriteTools...)

// coordinatorExcludedChatTools are direct repo-coding, push, playground, and
// PR-gate tools withheld from orchestration-only Space Coordinator runs.
var coordinatorExcludedChatTools = []string{
	"use_repository",
	"request_push",
	"start_playground",
	"playground_status",
	"stop_playground",
	"set_playground_openapi",
	"infer_repo_gates",
	"run_pr_gates",
	"propose_pr_gate_settings",
	"request_packages",
	"start_video",
	"update_video",
	"finish_video",
	"fail_video",
	"start_audio",
	"update_audio",
	"finish_audio",
	"fail_audio",
}

// CoordinatorTools is the default-deny MCP allowlist for Space Coordinator
// runs: orchestration-safe chat tools plus the six coordinator tools.
var CoordinatorTools = buildCoordinatorTools()

func buildCoordinatorTools() []string {
	out := make([]string, 0, len(ChatTools)+len(CoordinatorOnlyTools))
	for _, name := range ChatTools {
		if slices.Contains(coordinatorExcludedChatTools, name) {
			continue
		}
		out = append(out, name)
	}
	out = append(out, CoordinatorOnlyTools...)
	return out
}

// CoordinatorToolsFor is the MCP surface of a Space Coordinator run with spec:
// CoordinatorTools, less Code Mode's tools when its persona turned Code Mode off.
func CoordinatorToolsFor(spec agentdef.Resolved) []string {
	if agentdef.CodeModeOn(spec) {
		return CoordinatorTools
	}
	return slices.DeleteFunc(slices.Clone(CoordinatorTools), func(name string) bool {
		return slices.Contains(agentdef.CodeModeTools, name)
	})
}

// SpaceCoordinatorSpec freezes an orchestration-only Space Coordinator run's
// capabilities. Even when the persona can code, coding scopes and repo bindings
// are stripped so repo modifications always run in isolated child threads.
func SpaceCoordinatorSpec(r agentdef.Resolved, caps ChatCaps) agentdef.Resolved {
	caps.Code = false
	caps.RepoURL = ""
	caps.WorkBranches = nil
	caps.Aside = false
	spec := ChatSpec(r, caps)
	spec.HarnessOptions[agentdef.OptionSpaceCoordinator] = "true"
	spec.Instructions += "\n\n" + agents.SpaceCoordinatorInstructions
	return spec
}

// isCoordinatorChat reports whether chat is currently pinned as its Space's
// Coordinator chat.
func isCoordinatorChat(ctx context.Context, q *store.Queries, chat store.ChatSession) (bool, error) {
	if chat.SpaceID == nil || chat.ParentChatID != nil || chat.ParentCoordinatorChatID != nil {
		return false, nil
	}
	sp, err := q.GetChatSpaceByID(ctx, *chat.SpaceID)
	if errors.Is(err, pgx.ErrNoRows) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	return sp.CoordinatorChatID != nil && *sp.CoordinatorChatID == chat.ID, nil
}
