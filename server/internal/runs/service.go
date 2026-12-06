// Package runs is the run lifecycle shared by the Agent API (MCP and REST)
// and the people supervising it: chats, workflows, research, learning,
// scheduled tasks, approvals, waiting and resuming.
package runs

import (
	"context"
	"encoding/json"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/repositories"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/transcript"
)

// Lifecycle verbs recorded on runs.
const (
	VerbRunStarted        = "run_started"        // {run_id, mode}
	VerbApprovalRequested = "approval_requested" // {approval_id, scope, summary}
	VerbApprovalApproved  = "approval_approved"  // {approval_id, scope, note}
	VerbApprovalDenied    = "approval_denied"    // {approval_id, scope, note}
	VerbWaitingForHuman   = "waiting_for_human"  // {run_id, reason}
	VerbRunPaused         = "run_paused"
	VerbRunResumed        = "run_resumed"
	VerbRunCancelled      = "run_cancelled"
	VerbRunCompleted      = "run_completed" // {run_id, outcome}
	VerbRunFailed         = "run_failed"    // {run_id, reason}
)

var Terminal = []string{"completed", "failed", "cancelled"}

type Service struct {
	RepositoryCatalog *repositories.Service
	Pool              *pgxpool.Pool
	Secrets           *secrets.Service
	Artifacts         *artifacts.Service
	CustomApps        *customapps.Service
	// RequireHarnessKey mirrors the runner's setting: chats can't select a
	// harness whose API-key secret is missing.
	RequireHarnessKey bool
	// ModelDiscovery overrides live provider discovery for embedded backends and tests.
	ModelDiscovery func(context.Context, string, string) ([]chatmodels.Model, error)
	// PlanModels lists plan-login models through a runner (chatmodels.Catalog.PlanModels).
	PlanModels func(context.Context, uuid.UUID, string, bool) ([]chatmodels.Model, error)
	// Poll is how often waits re-check state (tests shorten it).
	Poll time.Duration
	// HandoffChars bounds the prior transcript handed to a chat segment started
	// by a harness switch (0: DefaultHandoffChars).
	HandoffChars int
	// Transcripts fetches a chat message's YouTube links ahead of its turn; nil
	// leaves that to the chat's own tool call.
	Transcripts *transcript.YouTube
	// RolloverContextTokens mirrors the runner's setting (ROLLOVER_CONTEXT_TOKENS):
	// a run at least this large continues in a fresh session. 0 is off.
	RolloverContextTokens int64
	// GeminiImageStatus reports whether the Gemini media provider is configured
	// for image generation in ws, returning its active model ID and any
	// unavailability reason. Kept as a callback so runs does not import media.
	GeminiImageStatus func(ctx context.Context, ws uuid.UUID) (model string, available bool, reason string)
}

type Caller = agents.Caller

func (s *Service) tx(ctx context.Context, fn func(q *store.Queries) error) error {
	return pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error { return fn(store.New(tx)) })
}

func event(ctx context.Context, q *store.Queries, runID uuid.UUID, typ string, payload map[string]any) error {
	raw, _ := json.Marshal(payload)
	return q.AddRunEvent(ctx, store.AddRunEventParams{RunID: runID, Type: typ, Payload: raw})
}

// RecomputeAgentStatus derives running/waiting/blocked/idle from live runs.
func RecomputeAgentStatus(ctx context.Context, q *store.Queries, agentID uuid.UUID) error {
	live, err := q.ActiveRunsForAgent(ctx, agentID)
	if err != nil {
		return err
	}
	status := "idle"
	rank := map[string]int{"idle": 0, "waiting": 1, "blocked": 2, "running": 3}
	for _, r := range live {
		if IsChatPurpose(r.Purpose) && r.State == "waiting" {
			continue // idle chats do not make the agent busy
		}
		st := "running"
		switch r.State {
		case "queued":
			continue // dispatched, not started: the agent isn't busy yet
		case "waiting", "waiting_for_quota", "paused":
			st = "waiting"
		case "blocked":
			st = "blocked"
		}
		if rank[st] > rank[status] {
			status = st
		}
	}
	return q.SetAgentStatus(ctx, store.SetAgentStatusParams{ID: agentID, Status: status})
}

func deref[T any](p *T) T {
	var z T
	if p == nil {
		return z
	}
	return *p
}

// Spec decodes a run's frozen resolved definition.
func Spec(run store.Run) (agentdef.Resolved, error) {
	var r agentdef.Resolved
	err := json.Unmarshal(run.ResolvedSpec, &r)
	return r, err
}

func ptr[T any](v T) *T { return &v }

func truncate(s string, n int) string {
	if utf8.RuneCountInString(s) <= n {
		return s
	}
	return string([]rune(s)[:n-1]) + "…"
}
