package agentapi

import (
	"context"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// Space Coordinator MCP tools: allowlisted exclusively for
// runs.purpose = 'space_coordinator'. The two read tools (list_space_threads,
// read_thread_digest) are also exposed inside run_script for coordinators so
// parallel status polling stays out of the Coordinator's context window.

func coordinatorScope(ctx context.Context, d Deps, c agents.Caller, tool string) (*chatScope, error) {
	refuse := apperr.Conflict("%s is only available inside a Space Coordinator run", tool)
	if c.RunID == nil {
		return nil, refuse
	}
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	if run.Purpose != runs.PurposeSpaceCoordinator {
		return nil, refuse
	}
	s, err := chatScopeFor(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if s == nil || s.SpaceID == nil {
		return nil, apperr.Conflict("%s requires a Space Coordinator chat attached to a space", tool)
	}
	return s, nil
}

type ListSpaceThreadsIn struct {
	States []string `json:"states,omitempty" jsonschema:"Optional coordinator_state filter: working, waiting_on_you, ready_for_review, paused_budget, resolved"`
	Limit  int      `json:"limit,omitempty" jsonschema:"Maximum child threads to return (default 50, max 100)"`
}

func listSpaceThreadsTool(ctx context.Context, d Deps, c agents.Caller, in ListSpaceThreadsIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "list_space_threads")
	if err != nil {
		return nil, err
	}
	return d.Runs.ListSpaceThreads(ctx, c.Agent.WorkspaceID, s.UserID, *s.SpaceID, in.States, in.Limit)
}

type ReadThreadDigestIn struct {
	ChatID           uuid.UUID `json:"chat_id" jsonschema:"UUID of the thread inside this Space to inspect"`
	IncludeDiffStats bool      `json:"include_diff_stats,omitempty" jsonschema:"Include current repository branch/commit/dirty stats for this thread"`
	TailMessages     int       `json:"tail_messages,omitempty" jsonschema:"Optional number of most recent clipped messages to include (0–10, default 0)"`
}

func readThreadDigestTool(ctx context.Context, d Deps, c agents.Caller, in ReadThreadDigestIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "read_thread_digest")
	if err != nil {
		return nil, err
	}
	if in.ChatID == uuid.Nil {
		return nil, apperr.Invalid("chat_id", "is required")
	}
	return d.Runs.ReadThreadDigest(ctx, c.Agent.WorkspaceID, s.UserID, *s.SpaceID, in.ChatID, in.IncludeDiffStats, in.TailMessages)
}

type SpawnSpaceThreadIn struct {
	Title          string     `json:"title" jsonschema:"Short, descriptive title for the new child thread (1–200 characters)"`
	Brief          string     `json:"brief" jsonschema:"Self-contained task brief with explicit files, goals, and done criteria (1–12000 characters)"`
	PersonaID      *uuid.UUID `json:"persona_id,omitempty" jsonschema:"Optional persona UUID for the child thread (defaults to the Space's persona)"`
	Persona        string     `json:"persona,omitempty" jsonschema:"Optional persona name for the child thread (defaults to the Space's persona)"`
	Repo           string     `json:"repo,omitempty" jsonschema:"Optional repository URL or saved short name; defaults to the Space's repos when the persona can code"`
	NoRepo         bool       `json:"no_repo,omitempty" jsonschema:"Skip attaching Space repositories for a non-coding or research child thread"`
	Tier           string     `json:"tier,omitempty" jsonschema:"Execution tier: auto, fast, standard, or deep (defaults to the Space's coordinator_default_tier)"`
	TokenBudgetCap *int64     `json:"token_budget_cap,omitempty" jsonschema:"Optional per-thread soft token budget cap overriding the Space default"`
}

func spawnSpaceThreadTool(ctx context.Context, d Deps, c agents.Caller, in SpawnSpaceThreadIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "spawn_space_thread")
	if err != nil {
		return nil, err
	}
	return d.Runs.SpawnSpaceThread(ctx, c.Agent.WorkspaceID, s.UserID, s.ChatID, runs.SpawnSpaceThreadInput{
		Title:          in.Title,
		Brief:          in.Brief,
		PersonaID:      in.PersonaID,
		Persona:        in.Persona,
		Repo:           in.Repo,
		NoRepo:         in.NoRepo,
		Tier:           in.Tier,
		TokenBudgetCap: in.TokenBudgetCap,
	})
}

type SteerSpaceThreadIn struct {
	ChatID  uuid.UUID `json:"chat_id" jsonschema:"UUID of the child thread to guide"`
	Message string    `json:"message" jsonschema:"Follow-up guidance for the child thread; cannot approve gated actions or override budget pauses"`
}

func steerSpaceThreadTool(ctx context.Context, d Deps, c agents.Caller, in SteerSpaceThreadIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "steer_space_thread")
	if err != nil {
		return nil, err
	}
	if in.ChatID == uuid.Nil {
		return nil, apperr.Invalid("chat_id", "is required")
	}
	return d.Runs.SteerSpaceThread(ctx, c.Agent.WorkspaceID, s.UserID, s.ChatID, in.ChatID, in.Message)
}

type UpdateSpaceThreadStateIn struct {
	ChatID         uuid.UUID `json:"chat_id" jsonschema:"UUID of the child thread to update"`
	State          string    `json:"state" jsonschema:"Target state: 'resolved' or 'ready_for_review'"`
	ResolutionNote string    `json:"resolution_note,omitempty" jsonschema:"Optional short note summarizing the outcome"`
}

func updateSpaceThreadStateTool(ctx context.Context, d Deps, c agents.Caller, in UpdateSpaceThreadStateIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "update_space_thread_state")
	if err != nil {
		return nil, err
	}
	if in.ChatID == uuid.Nil {
		return nil, apperr.Invalid("chat_id", "is required")
	}
	updated, err := d.Runs.UpdateSpaceThreadState(ctx, c.Agent.WorkspaceID, s.UserID, s.ChatID, in.ChatID, in.State, in.ResolutionNote)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"chat_id":           updated.ID,
		"coordinator_state": updated.CoordinatorState,
		"resolution_note":   updated.CoordinatorResolutionNote,
	}, nil
}

type ProposeSpaceMemoryIn struct {
	Title string `json:"title" jsonschema:"Short title for the durable Space convention or decision (1–160 characters)"`
	Fact  string `json:"fact" jsonschema:"The durable Space convention, architecture note, or preference to remember (1–4000 characters)"`
	Why   string `json:"why,omitempty" jsonschema:"Brief explanation of why this belongs in Space memory (up to 1000 characters)"`
}

func proposeSpaceMemoryTool(ctx context.Context, d Deps, c agents.Caller, in ProposeSpaceMemoryIn) (any, error) {
	s, err := coordinatorScope(ctx, d, c, "propose_space_memory")
	if err != nil {
		return nil, err
	}
	prop, err := d.Runs.ProposeSpaceMemory(ctx, c.Agent.WorkspaceID, s.UserID, s.ChatID, c.RunID, in.Title, in.Fact, in.Why)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"proposal_id":     prop.ID,
		"space_id":        prop.SpaceID,
		"title":           prop.Title,
		"state":           prop.State,
		"tell_the_person": "Staged Space memory proposal '" + prop.Title + "' for your review in Needs You / the Space Hub. It will be added to Space memory once you approve it.",
	}, nil
}
