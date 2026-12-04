package runs

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/ingestguard"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/repositories"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	CoordinatorStateWorking        = "working"
	CoordinatorStateWaitingOnYou   = "waiting_on_you"
	CoordinatorStateReadyForReview = "ready_for_review"
	CoordinatorStatePausedBudget   = "paused_budget"
	CoordinatorStateResolved       = "resolved"

	CoordinatorTierAuto     = "auto"
	CoordinatorTierFast     = "fast"
	CoordinatorTierStandard = "standard"
	CoordinatorTierDeep     = "deep"

	BudgetPauseReasonTokenCap  = "token_cap"
	BudgetPauseReasonRateLimit = "rate_limit"

	DefaultCoordinatorMaxParallel = 4
	MaxCoordinatorMaxParallel     = 16
	DefaultBudgetContinueTokens   = int64(50_000)

	maxCoordinatorBriefRunes      = 12_000
	maxCoordinatorResolutionRunes = 1_000
	maxDigestSummaryRunes         = 1_000
	maxDigestTailMessages         = 10
	maxDigestTailMessageRunes     = 800
	maxMemoryProposalTitleRunes   = 160
	maxMemoryProposalFactRunes    = 4_000
	maxMemoryProposalWhyRunes     = 1_000
)

// CoordinatorTiers are the valid child-thread tier choices.
var CoordinatorTiers = []string{
	CoordinatorTierAuto,
	CoordinatorTierFast,
	CoordinatorTierStandard,
	CoordinatorTierDeep,
}

// CoordinatorStates are the valid child-thread lifecycle states.
var CoordinatorStates = []string{
	CoordinatorStateWorking,
	CoordinatorStateWaitingOnYou,
	CoordinatorStateReadyForReview,
	CoordinatorStatePausedBudget,
	CoordinatorStateResolved,
}

// CoordinatorDigest is the compact deterministic summary persisted on a child
// thread when a turn finishes so the Coordinator can poll parallel threads
// through Code Mode without pulling full transcripts into its context.
type CoordinatorDigest struct {
	Outcome            string    `json:"outcome"`
	Summary            string    `json:"summary"`
	FilesChanged       []string  `json:"files_changed,omitempty"`
	Branches           []string  `json:"branches,omitempty"`
	PRUrl              string    `json:"pr_url,omitempty"`
	PRNumber           int       `json:"pr_number,omitempty"`
	PRState            string    `json:"pr_state,omitempty"`
	PendingApprovals   int       `json:"pending_approvals"`
	TokensUsed         int64     `json:"tokens_used"`
	TokenBudgetCap     *int64    `json:"token_budget_cap,omitempty"`
	BudgetPausedReason string    `json:"budget_paused_reason,omitempty"`
	Tainted            bool      `json:"tainted"`
	TaintSources       []string  `json:"taint_sources,omitempty"`
	UpdatedAt          time.Time `json:"updated_at"`
}

// SpaceThreadSummary is one child thread row returned by ListSpaceThreads.
type SpaceThreadSummary struct {
	ChatID             uuid.UUID          `json:"chat_id"`
	Title              string             `json:"title"`
	PersonaID          *uuid.UUID         `json:"persona_id,omitempty"`
	PersonaName        string             `json:"persona_name,omitempty"`
	PersonaColor       string             `json:"persona_color,omitempty"`
	Harness            string             `json:"harness"`
	Model              string             `json:"model"`
	Tier               string             `json:"tier"`
	CoordinatorState   string             `json:"coordinator_state"`
	ChatState          string             `json:"chat_state"`
	Brief              string             `json:"brief,omitempty"`
	ResolutionNote     string             `json:"resolution_note,omitempty"`
	TokensUsed         int64              `json:"tokens_used"`
	TokenBudgetCap     *int64             `json:"token_budget_cap,omitempty"`
	BudgetPausedReason string             `json:"budget_paused_reason,omitempty"`
	RepoURL            string             `json:"repo_url,omitempty"`
	Branches           []string           `json:"branches,omitempty"`
	PRUrl              string             `json:"pr_url,omitempty"`
	PRNumber           int                `json:"pr_number,omitempty"`
	PRState            string             `json:"pr_state,omitempty"`
	PendingApprovals   int                `json:"pending_approvals"`
	Tainted            bool               `json:"tainted"`
	Digest             *CoordinatorDigest `json:"digest,omitempty"`
	CreatedAt          time.Time          `json:"created_at"`
	UpdatedAt          time.Time          `json:"updated_at"`
}

// SpaceThreadsResult is returned by ListSpaceThreads.
type SpaceThreadsResult struct {
	SpaceID           uuid.UUID            `json:"space_id"`
	CoordinatorChatID *uuid.UUID           `json:"coordinator_chat_id,omitempty"`
	MaxParallel       int                  `json:"max_parallel"`
	ActiveCount       int                  `json:"active_count"`
	DefaultTier       string               `json:"default_tier"`
	DefaultBudgetCap  *int64               `json:"default_budget_cap,omitempty"`
	Threads           []SpaceThreadSummary `json:"threads"`
}

// ThreadApprovalSummary describes a pending approval blocking a child thread.
type ThreadApprovalSummary struct {
	Kind      string    `json:"kind"`
	ID        string    `json:"id"`
	Summary   string    `json:"summary"`
	CreatedAt time.Time `json:"created_at"`
}

// ThreadDiffStat summarizes repository changes on a child thread.
type ThreadDiffStat struct {
	RepoURL string `json:"repo_url"`
	Branch  string `json:"branch,omitempty"`
	HeadSHA string `json:"head_sha,omitempty"`
	Dirty   bool   `json:"dirty"`
}

// ThreadTailMessage is one clipped recent message for ReadThreadDigest.
type ThreadTailMessage struct {
	Seq     int64  `json:"seq"`
	Role    string `json:"role"`
	Persona string `json:"persona,omitempty"`
	Body    string `json:"body"`
}

// SpaceThreadDigest is returned by ReadThreadDigest.
type SpaceThreadDigest struct {
	ChatID             uuid.UUID               `json:"chat_id"`
	Title              string                  `json:"title"`
	CoordinatorState   string                  `json:"coordinator_state"`
	ChatState          string                  `json:"chat_state"`
	Tier               string                  `json:"tier,omitempty"`
	Brief              string                  `json:"brief,omitempty"`
	ResolutionNote     string                  `json:"resolution_note,omitempty"`
	TokensUsed         int64                   `json:"tokens_used"`
	TokenBudgetCap     *int64                  `json:"token_budget_cap,omitempty"`
	BudgetPausedReason string                  `json:"budget_paused_reason,omitempty"`
	Branches           []string                `json:"branches,omitempty"`
	PRUrl              string                  `json:"pr_url,omitempty"`
	PRNumber           int                     `json:"pr_number,omitempty"`
	PRState            string                  `json:"pr_state,omitempty"`
	Digest             *CoordinatorDigest      `json:"digest,omitempty"`
	PendingApprovals   []ThreadApprovalSummary `json:"pending_approvals"`
	DiffStats          []ThreadDiffStat        `json:"diff_stats,omitempty"`
	TailMessages       []ThreadTailMessage     `json:"tail_messages,omitempty"`
	Tainted            bool                    `json:"tainted"`
	TaintSources       []string                `json:"taint_sources,omitempty"`
	UpdatedAt          time.Time               `json:"updated_at"`
}

// SpawnSpaceThreadInput configures SpawnSpaceThread.
type SpawnSpaceThreadInput struct {
	Title          string
	Brief          string
	PersonaID      *uuid.UUID
	Persona        string
	Repo           string
	NoRepo         bool
	Tier           string
	TokenBudgetCap *int64
}

// SpawnSpaceThreadResult is returned when a child thread starts.
type SpawnSpaceThreadResult struct {
	ChatID           uuid.UUID  `json:"chat_id"`
	Title            string     `json:"title"`
	PersonaID        *uuid.UUID `json:"persona_id,omitempty"`
	PersonaName      string     `json:"persona_name,omitempty"`
	Harness          string     `json:"harness"`
	Model            string     `json:"model"`
	Effort           string     `json:"effort,omitempty"`
	Tier             string     `json:"tier"`
	RepoURL          string     `json:"repo_url,omitempty"`
	CoordinatorState string     `json:"coordinator_state"`
	TokenBudgetCap   *int64     `json:"token_budget_cap,omitempty"`
}

// SteerSpaceThreadResult describes how follow-up guidance was delivered.
type SteerSpaceThreadResult struct {
	ChatID           uuid.UUID `json:"chat_id"`
	Delivered        string    `json:"delivered"` // "steered" | "queued"
	CoordinatorState string    `json:"coordinator_state"`
}

// BudgetDecisionInput resolves a paused_budget child thread from Needs You.
type BudgetDecisionInput struct {
	Action    string // "continue" | "stop"
	AddTokens int64
	Uncap     bool
	Message   string
	Resolve   bool
}

// CoordinatorTurnFinishInput carries runner turn completion details for a
// child thread's digest and budget check.
type CoordinatorTurnFinishInput struct {
	Replied      bool
	Reply        string
	ErrorBody    string
	UsageLimited bool
	CodeChanges  []byte
	Branches     []string
}

func normalizeCoordinatorTier(raw string) (string, error) {
	t := strings.ToLower(strings.TrimSpace(raw))
	if t == "" {
		return "", nil
	}
	if !slices.Contains(CoordinatorTiers, t) {
		return "", apperr.Invalid("tier", "must be one of %s", strings.Join(CoordinatorTiers, ", "))
	}
	return t, nil
}

func effectiveCoordinatorState(stored *string, pendingApprovals int) string {
	state := deref(stored)
	if state == CoordinatorStatePausedBudget {
		return state
	}
	if pendingApprovals > 0 {
		return CoordinatorStateWaitingOnYou
	}
	if state == "" {
		return CoordinatorStateReadyForReview
	}
	return state
}

// SpawnSpaceThread creates a first-class isolated child chat in the Coordinator's
// Space, resolves persona + tier + token budget, enforces coordinator_max_parallel,
// and starts its first turn atomically.
func (s *Service) SpawnSpaceThread(ctx context.Context, ws, user, coordinatorChatID uuid.UUID, in SpawnSpaceThreadInput) (SpawnSpaceThreadResult, error) {
	var out SpawnSpaceThreadResult
	title := strings.TrimSpace(in.Title)
	if n := utf8.RuneCountInString(title); n < 1 || n > 200 {
		return out, apperr.Invalid("title", "must be 1–200 characters")
	}
	brief := strings.TrimSpace(in.Brief)
	if n := utf8.RuneCountInString(brief); n < 1 || n > maxCoordinatorBriefRunes {
		return out, apperr.Invalid("brief", "must be 1–%d characters", maxCoordinatorBriefRunes)
	}
	tier, err := normalizeCoordinatorTier(in.Tier)
	if err != nil {
		return out, err
	}
	if in.TokenBudgetCap != nil && *in.TokenBudgetCap <= 0 {
		return out, apperr.Invalid("token_budget_cap", "must be a positive integer")
	}
	repoURL := strings.TrimSpace(in.Repo)
	if repoURL != "" && !strings.Contains(repoURL, "/") {
		resolved, err := s.Repositories().Resolve(ctx, repositories.Owner{WorkspaceID: ws, UserID: user}, repoURL)
		if err != nil {
			return out, err
		}
		repoURL = resolved
	}

	err = s.tx(ctx, func(q *store.Queries) error {
		coordChat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: coordinatorChatID, WorkspaceID: ws})
		if errors.Is(err, pgx.ErrNoRows) || (err == nil && coordChat.CreatedBy != user) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if coordChat.SpaceID == nil {
			return apperr.Conflict("this chat does not belong to a space")
		}
		sp, err := q.LockChatSpace(ctx, store.LockChatSpaceParams{ID: *coordChat.SpaceID, WorkspaceID: ws, UserID: user})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if sp.CoordinatorChatID == nil || *sp.CoordinatorChatID != coordChat.ID {
			return apperr.Conflict("only the space's active Coordinator chat may spawn child threads")
		}
		active, err := q.CountActiveSpaceCoordinatorThreads(ctx, &coordChat.ID)
		if err != nil {
			return err
		}
		maxParallel := int(sp.CoordinatorMaxParallel)
		if maxParallel < 1 {
			maxParallel = DefaultCoordinatorMaxParallel
		}
		if int(active) >= maxParallel {
			return apperr.Conflict("at most %d parallel child threads may be active in this space; wait for one to finish or resolve one first", maxParallel)
		}

		// Cross-persona spawning: explicit persona_id or persona name wins;
		// otherwise default to the Space's configured persona (or user default).
		personaID := in.PersonaID
		if personaID == nil && strings.TrimSpace(in.Persona) != "" {
			want := strings.ToLower(strings.TrimPrefix(strings.TrimSpace(in.Persona), "@"))
			all, err := q.ListPersonas(ctx, store.ListPersonasParams{WorkspaceID: ws, UserID: user})
			if err != nil {
				return err
			}
			for _, p := range all {
				if strings.ToLower(strings.TrimSpace(p.Name)) == want {
					id := p.ID
					personaID = &id
					break
				}
			}
			if personaID == nil {
				return apperr.Invalid("persona", "unknown persona %q", in.Persona)
			}
		}
		if personaID == nil && sp.PersonaID != nil {
			personaID = sp.PersonaID
		}

		var persona *store.Persona
		if personaID != nil {
			pp, err := q.GetPersona(ctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: ws, UserID: user})
			if errors.Is(err, pgx.ErrNoRows) {
				return apperr.Invalid("persona_id", "unknown persona")
			}
			if err != nil {
				return err
			}
			persona = &pp
		} else if pp, err := q.DefaultPersona(ctx, store.DefaultPersonaParams{WorkspaceID: ws, UserID: user}); err == nil {
			persona = &pp
			id := pp.ID
			personaID = &id
		} else if !errors.Is(err, pgx.ErrNoRows) {
			return err
		}

		if tier == "" {
			tier = sp.CoordinatorDefaultTier
		}
		if tier == "" {
			tier = CoordinatorTierAuto
		}

		budgetCap := in.TokenBudgetCap
		if budgetCap == nil {
			budgetCap = sp.CoordinatorThreadBudgetTokens
		}

		// Resolve harness/model/effort for non-auto tiers via the workspace's
		// vendor-agnostic subagent tier ladder (effort scaling or configured models).
		harnessName, modelName, effortName := "", "", ""
		if tier != CoordinatorTierAuto {
			harnessName, modelName, effortName, err = s.resolveCoordinatorThreadSelection(ctx, q, ws, coordChat, persona, tier)
			if err != nil {
				return err
			}
		}

		chatIn := ChatInput{
			Title:     title,
			SpaceID:   &sp.ID,
			PersonaID: personaID,
			Harness:   harnessName,
			Model:     modelName,
			Effort:    effortName,
			RepoURL:   repoURL,
			NoRepo:    in.NoRepo,
			Message:   &ChatMessageInput{Body: brief},
		}
		child, _, err := s.startChatWithMessage(ctx, q, ws, user, chatIn)
		if err != nil {
			return err
		}
		state := CoordinatorStateWorking
		child, err = q.SetChatSessionCoordinatorChild(ctx, store.SetChatSessionCoordinatorChildParams{
			ID:                      child.ID,
			ParentCoordinatorChatID: &coordChat.ID,
			CoordinatorState:        &state,
			CoordinatorBrief:        &brief,
			CoordinatorTier:         &tier,
			TokenBudgetCap:          budgetCap,
		})
		if err != nil {
			return err
		}
		personaName := ""
		if persona != nil {
			personaName = persona.Name
		}
		out = SpawnSpaceThreadResult{
			ChatID:           child.ID,
			Title:            child.Title,
			PersonaID:        child.PersonaID,
			PersonaName:      personaName,
			Harness:          child.Harness,
			Model:            child.Model,
			Effort:           child.Effort,
			Tier:             tier,
			RepoURL:          deref(child.RepoUrl),
			CoordinatorState: state,
			TokenBudgetCap:   child.TokenBudgetCap,
		}
		return nil
	})
	return out, err
}

func (s *Service) resolveCoordinatorThreadSelection(ctx context.Context, q *store.Queries, ws uuid.UUID, coordChat store.ChatSession, persona *store.Persona, tier string) (string, string, string, error) {
	baseHarness, baseModel, baseEffort := coordChat.Harness, coordChat.Model, coordChat.Effort
	if persona != nil && persona.DefaultHarness != "" && persona.DefaultModel != "" {
		baseHarness, baseModel = persona.DefaultHarness, persona.DefaultModel
		if persona.DefaultEffort != "" {
			baseEffort = persona.DefaultEffort
		}
	}
	if baseHarness == "" || baseModel == "" {
		a, err := agents.EnsureAssistant(ctx, q, ws)
		if err != nil {
			return "", "", "", err
		}
		spec, err := agents.Resolve(ctx, q, ws, a, "")
		if err != nil {
			return "", "", "", err
		}
		baseHarness, baseModel = spec.Harness, spec.Model
	}
	models := s.ChatCatalog().ModelsForHarness(ctx, q, ws, baseHarness)
	if len(models) == 0 {
		// Catalog unavailable (e.g. cold startup or headless tests): keep the
		// persona/space default selection rather than failing thread creation.
		return "", "", "", nil
	}
	var rules chatmodels.SubagentTierRules
	if cfg, err := q.WorkspaceRunnerSettings(ctx, ws); err == nil && cfg.SubagentTierRouting {
		rules = chatmodels.DecodeSubagentTierRules(cfg.SubagentTierModels)
	}
	agentType := agentdef.HelperAgent
	if tier == CoordinatorTierFast {
		agentType = agentdef.ExplorerAgent
	}
	resolved := chatmodels.ResolveSubagentFromModels(
		baseHarness,
		baseModel,
		baseEffort,
		agentType,
		tier,
		"",
		models,
		rules.ForHarness(baseHarness),
	)
	model := resolved.Model
	if model == "" {
		model = baseModel
	}
	effort := resolved.Effort
	if effort == "" {
		effort = baseEffort
	}
	return baseHarness, model, effort, nil
}

// SteerSpaceThread delivers follow-up guidance from a Coordinator to one of its
// child threads. It never approves gated actions and refuses threads that are
// paused on budget or waiting on a human approval.
func (s *Service) SteerSpaceThread(ctx context.Context, ws, user, coordinatorChatID, childChatID uuid.UUID, message string) (SteerSpaceThreadResult, error) {
	var out SteerSpaceThreadResult
	msg := strings.TrimSpace(message)
	if n := utf8.RuneCountInString(msg); n < 1 || n > 20000 {
		return out, apperr.Invalid("message", "provide 1–20000 characters")
	}

	var running bool
	err := s.tx(ctx, func(q *store.Queries) error {
		child, err := lockChat(ctx, q, ws, user, childChatID)
		if err != nil {
			return err
		}
		if child.ParentCoordinatorChatID == nil || *child.ParentCoordinatorChatID != coordinatorChatID {
			return apperr.Conflict("that chat is not a child thread of this Coordinator")
		}
		if child.Archived {
			return apperr.Conflict("that child thread is archived")
		}
		if deref(child.CoordinatorState) == CoordinatorStatePausedBudget {
			return apperr.Conflict("that child thread is paused on its token budget; the person must continue or stop it in Needs You")
		}
		pending, err := q.CountPendingChatApprovals(ctx, &child.ID)
		if err != nil {
			return err
		}
		if pending > 0 || deref(child.CoordinatorState) == CoordinatorStateWaitingOnYou {
			return apperr.Conflict("that child thread is waiting on the person's approval; the Coordinator cannot approve or bypass gated actions")
		}
		running = child.State == "running" && child.CurrentRunID != nil
		if !running {
			st := CoordinatorStateWorking
			if _, err := q.UpdateChatSessionCoordinatorState(ctx, store.UpdateChatSessionCoordinatorStateParams{
				ID:                child.ID,
				CoordinatorState:  &st,
				ClearBudgetReason: true,
			}); err != nil {
				return err
			}
		}
		return nil
	})
	if err != nil {
		return out, err
	}

	if running {
		if _, _, err := s.SteerChat(ctx, ws, user, childChatID, msg); err != nil {
			return out, err
		}
		return SteerSpaceThreadResult{
			ChatID:           childChatID,
			Delivered:        "steered",
			CoordinatorState: CoordinatorStateWorking,
		}, nil
	}
	if _, err := s.PostChatMessage(ctx, ws, user, childChatID, ChatMessageInput{Body: msg}); err != nil {
		return out, err
	}
	return SteerSpaceThreadResult{
		ChatID:           childChatID,
		Delivered:        "queued",
		CoordinatorState: CoordinatorStateWorking,
	}, nil
}

// UpdateSpaceThreadState lets a Coordinator move a reviewed child thread between
// ready_for_review and resolved, refusing to mask pending approvals or budget pauses.
func (s *Service) UpdateSpaceThreadState(ctx context.Context, ws, user, coordinatorChatID, childChatID uuid.UUID, state, resolutionNote string) (store.ChatSession, error) {
	var out store.ChatSession
	state = strings.TrimSpace(state)
	if state != CoordinatorStateResolved && state != CoordinatorStateReadyForReview {
		return out, apperr.Invalid("state", "must be 'resolved' or 'ready_for_review'")
	}
	note := strings.TrimSpace(resolutionNote)
	if utf8.RuneCountInString(note) > maxCoordinatorResolutionRunes {
		return out, apperr.Invalid("resolution_note", "must be at most %d characters", maxCoordinatorResolutionRunes)
	}
	err := s.tx(ctx, func(q *store.Queries) error {
		child, err := lockChat(ctx, q, ws, user, childChatID)
		if err != nil {
			return err
		}
		if child.ParentCoordinatorChatID == nil || *child.ParentCoordinatorChatID != coordinatorChatID {
			return apperr.Conflict("that chat is not a child thread of this Coordinator")
		}
		if deref(child.CoordinatorState) == CoordinatorStatePausedBudget {
			return apperr.Conflict("cannot change state while the thread is paused on its budget; the person must decide in Needs You")
		}
		pending, err := q.CountPendingChatApprovals(ctx, &child.ID)
		if err != nil {
			return err
		}
		if pending > 0 {
			return apperr.Conflict("cannot mark thread %s while %d approval(s) are waiting on the person", state, pending)
		}
		var notePtr *string
		if note != "" {
			notePtr = &note
		}
		out, err = q.UpdateChatSessionCoordinatorState(ctx, store.UpdateChatSessionCoordinatorStateParams{
			ID:                        child.ID,
			CoordinatorState:          &state,
			SetResolutionNote:         note != "",
			CoordinatorResolutionNote: notePtr,
		})
		return err
	})
	return out, err
}

// ListSpaceThreads returns the Coordinator child threads of a Space with live
// pending approval counts, cumulative token spend, and branch/PR metadata.
func (s *Service) ListSpaceThreads(ctx context.Context, ws, user, spaceID uuid.UUID, states []string, limit int) (SpaceThreadsResult, error) {
	var out SpaceThreadsResult
	if limit <= 0 {
		limit = 50
	}
	if limit > 100 {
		limit = 100
	}
	cleanStates := make([]string, 0, len(states))
	for _, st := range states {
		st = strings.TrimSpace(st)
		if st == "" {
			continue
		}
		if !slices.Contains(CoordinatorStates, st) {
			return out, apperr.Invalid("states", "unknown coordinator state %q", st)
		}
		if !slices.Contains(cleanStates, st) {
			cleanStates = append(cleanStates, st)
		}
	}

	q := store.New(s.Pool)
	sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: spaceID, WorkspaceID: ws, UserID: user})
	if errors.Is(err, pgx.ErrNoRows) {
		return out, apperr.ErrNotFound
	}
	if err != nil {
		return out, err
	}
	out = SpaceThreadsResult{
		SpaceID:           sp.ID,
		CoordinatorChatID: sp.CoordinatorChatID,
		MaxParallel:       int(sp.CoordinatorMaxParallel),
		DefaultTier:       sp.CoordinatorDefaultTier,
		DefaultBudgetCap:  sp.CoordinatorThreadBudgetTokens,
		Threads:           []SpaceThreadSummary{},
	}
	if sp.CoordinatorChatID == nil {
		return out, nil
	}
	active, err := q.CountActiveSpaceCoordinatorThreads(ctx, sp.CoordinatorChatID)
	if err != nil {
		return out, err
	}
	out.ActiveCount = int(active)
	rows, err := q.ListSpaceCoordinatorThreads(ctx, store.ListSpaceCoordinatorThreadsParams{
		CoordinatorChatID: sp.CoordinatorChatID,
		States:            cleanStates,
		RowLimit:          int32(limit),
	})
	if err != nil {
		return out, err
	}
	for _, r := range rows {
		var digest *CoordinatorDigest
		if len(r.CoordinatorDigest) > 0 {
			var d CoordinatorDigest
			if json.Unmarshal(r.CoordinatorDigest, &d) == nil {
				digest = &d
			}
		}
		tainted := digest != nil && digest.Tainted
		state := effectiveCoordinatorState(r.CoordinatorState, int(r.PendingApprovals))
		branches := slices.Clone(r.WorkBranches)
		if r.LatestPrBranch != "" && !slices.Contains(branches, r.LatestPrBranch) {
			branches = append(branches, r.LatestPrBranch)
		}
		tier := deref(r.CoordinatorTier)
		if tier == "" {
			tier = CoordinatorTierAuto
		}
		out.Threads = append(out.Threads, SpaceThreadSummary{
			ChatID:             r.ID,
			Title:              r.Title,
			PersonaID:          r.PersonaID,
			PersonaName:        r.PersonaName,
			PersonaColor:       r.PersonaColor,
			Harness:            r.Harness,
			Model:              r.Model,
			Tier:               tier,
			CoordinatorState:   state,
			ChatState:          r.State,
			Brief:              deref(r.CoordinatorBrief),
			ResolutionNote:     deref(r.CoordinatorResolutionNote),
			TokensUsed:         r.TokensUsed,
			TokenBudgetCap:     r.TokenBudgetCap,
			BudgetPausedReason: deref(r.BudgetPausedReason),
			RepoURL:            deref(r.RepoUrl),
			Branches:           branches,
			PRUrl:              r.LatestPrUrl,
			PRNumber:           int(r.LatestPrNumber),
			PRState:            r.LatestPrState,
			PendingApprovals:   int(r.PendingApprovals),
			Tainted:            tainted,
			Digest:             digest,
			CreatedAt:          r.CreatedAt,
			UpdatedAt:          r.UpdatedAt,
		})
	}
	return out, nil
}

// ReadThreadDigest returns a compact structured digest for a chat inside spaceID,
// keeping raw transcripts out of the Coordinator's context while preserving taint
// provenance from any untrusted external reads performed by the child thread.
func (s *Service) ReadThreadDigest(ctx context.Context, ws, user, spaceID, chatID uuid.UUID, includeDiffStats bool, tailMessages int) (SpaceThreadDigest, error) {
	var out SpaceThreadDigest
	if tailMessages < 0 {
		tailMessages = 0
	}
	if tailMessages > maxDigestTailMessages {
		tailMessages = maxDigestTailMessages
	}
	q := store.New(s.Pool)
	chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatID, WorkspaceID: ws})
	if errors.Is(err, pgx.ErrNoRows) || (err == nil && chat.CreatedBy != user) {
		return out, apperr.ErrNotFound
	}
	if err != nil {
		return out, err
	}
	if chat.SpaceID == nil || *chat.SpaceID != spaceID {
		return out, apperr.ErrNotFound
	}
	tokensUsed, err := q.ChatTotalTokens(ctx, chat.ID)
	if err != nil {
		return out, err
	}
	approvals, err := q.ListPendingChatApprovalSummaries(ctx, &chat.ID)
	if err != nil {
		return out, err
	}
	taintSources, err := q.ChatTaintSources(ctx, chat.ID)
	if err != nil {
		return out, err
	}
	var digest *CoordinatorDigest
	if len(chat.CoordinatorDigest) > 0 {
		var d CoordinatorDigest
		if json.Unmarshal(chat.CoordinatorDigest, &d) == nil {
			digest = &d
			for _, src := range d.TaintSources {
				if !slices.Contains(taintSources, src) {
					taintSources = append(taintSources, src)
				}
			}
		}
	}
	slices.Sort(taintSources)
	pendingList := make([]ThreadApprovalSummary, 0, len(approvals))
	for _, a := range approvals {
		pendingList = append(pendingList, ThreadApprovalSummary{
			Kind:      a.Kind,
			ID:        a.ID,
			Summary:   a.Summary,
			CreatedAt: a.CreatedAt,
		})
	}
	out = SpaceThreadDigest{
		ChatID:             chat.ID,
		Title:              chat.Title,
		CoordinatorState:   effectiveCoordinatorState(chat.CoordinatorState, len(pendingList)),
		ChatState:          chat.State,
		Tier:               deref(chat.CoordinatorTier),
		Brief:              deref(chat.CoordinatorBrief),
		ResolutionNote:     deref(chat.CoordinatorResolutionNote),
		TokensUsed:         tokensUsed,
		TokenBudgetCap:     chat.TokenBudgetCap,
		BudgetPausedReason: deref(chat.BudgetPausedReason),
		Branches:           slices.Clone(chat.WorkBranches),
		Digest:             digest,
		PendingApprovals:   pendingList,
		Tainted:            len(taintSources) > 0,
		TaintSources:       taintSources,
		UpdatedAt:          chat.UpdatedAt,
	}
	if digest != nil {
		out.PRUrl, out.PRNumber, out.PRState = digest.PRUrl, digest.PRNumber, digest.PRState
	}
	if includeDiffStats {
		reviews, err := q.ChatCodeReviews(ctx, chat.ID)
		if err != nil {
			return out, err
		}
		for _, rev := range reviews {
			out.DiffStats = append(out.DiffStats, ThreadDiffStat{
				RepoURL: rev.RepoUrl,
				Branch:  deref(rev.Branch),
				HeadSHA: deref(rev.HeadSha),
				Dirty:   rev.Dirty,
			})
			if rev.Branch != nil && *rev.Branch != "" && !slices.Contains(out.Branches, *rev.Branch) {
				out.Branches = append(out.Branches, *rev.Branch)
			}
		}
	}
	if tailMessages > 0 {
		msgs, err := q.ListRecentChatMessages(ctx, store.ListRecentChatMessagesParams{
			SessionID: chat.ID,
			MaxChars:  maxDigestTailMessageRunes,
			RowLimit:  int32(tailMessages),
		})
		if err != nil {
			return out, err
		}
		// Reverse newest-first into chronological order.
		slices.Reverse(msgs)
		out.TailMessages = make([]ThreadTailMessage, 0, len(msgs))
		for _, m := range msgs {
			out.TailMessages = append(out.TailMessages, ThreadTailMessage{
				Seq:     m.Seq,
				Role:    m.Role,
				Persona: m.PersonaName,
				Body:    m.BodyMd,
			})
		}
	}
	return out, nil
}

// ProposeSpaceMemory stages a Space-level memory convention from the Coordinator
// for the person to approve or reject into Space memory.
func (s *Service) ProposeSpaceMemory(ctx context.Context, ws, user, coordinatorChatID uuid.UUID, runID *uuid.UUID, title, fact, why string) (store.SpaceMemoryProposal, error) {
	var out store.SpaceMemoryProposal
	title = strings.TrimSpace(title)
	fact = strings.TrimSpace(fact)
	why = strings.TrimSpace(why)
	if n := utf8.RuneCountInString(title); n < 1 || n > maxMemoryProposalTitleRunes {
		return out, apperr.Invalid("title", "must be 1–%d characters", maxMemoryProposalTitleRunes)
	}
	if n := utf8.RuneCountInString(fact); n < 1 || n > maxMemoryProposalFactRunes {
		return out, apperr.Invalid("fact", "must be 1–%d characters", maxMemoryProposalFactRunes)
	}
	if utf8.RuneCountInString(why) > maxMemoryProposalWhyRunes {
		return out, apperr.Invalid("why", "must be at most %d characters", maxMemoryProposalWhyRunes)
	}
	if guard := ingestguard.Scan(ingestguard.SurfaceMemory, title, fact, why); guard.Blocked {
		return out, apperr.Invalid("fact", "%s", guard.ErrorMessage())
	}
	err := s.tx(ctx, func(q *store.Queries) error {
		coordChat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: coordinatorChatID, WorkspaceID: ws})
		if errors.Is(err, pgx.ErrNoRows) || (err == nil && coordChat.CreatedBy != user) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if coordChat.SpaceID == nil {
			return apperr.Conflict("this chat does not belong to a space")
		}
		sp, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: *coordChat.SpaceID, WorkspaceID: ws, UserID: user})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if sp.CoordinatorChatID == nil || *sp.CoordinatorChatID != coordChat.ID {
			return apperr.Conflict("only the space's active Coordinator chat may propose space memories")
		}
		out, err = q.CreateSpaceMemoryProposal(ctx, store.CreateSpaceMemoryProposalParams{
			WorkspaceID:       ws,
			SpaceID:           sp.ID,
			UserID:            user,
			CoordinatorChatID: coordChat.ID,
			RunID:             runID,
			Title:             title,
			Fact:              fact,
			Why:               why,
		})
		return err
	})
	return out, err
}

// ListSpaceMemoryProposals returns proposals for a Space, optionally filtered by state.
func (s *Service) ListSpaceMemoryProposals(ctx context.Context, ws, user, spaceID uuid.UUID, state string, limit int) ([]store.SpaceMemoryProposal, error) {
	if limit <= 0 {
		limit = 50
	}
	if limit > 100 {
		limit = 100
	}
	var st *string
	if state = strings.TrimSpace(state); state != "" {
		if !slices.Contains([]string{"pending", "approved", "rejected"}, state) {
			return nil, apperr.Invalid("state", "must be pending, approved, or rejected")
		}
		st = &state
	}
	q := store.New(s.Pool)
	if _, err := q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: spaceID, WorkspaceID: ws, UserID: user}); errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	} else if err != nil {
		return nil, err
	}
	return q.ListSpaceMemoryProposals(ctx, store.ListSpaceMemoryProposalsParams{
		SpaceID:     spaceID,
		WorkspaceID: ws,
		UserID:      user,
		State:       st,
		RowLimit:    int32(limit),
	})
}

// DecideSpaceMemoryProposal approves (writing into Space memory) or rejects a
// pending Space memory proposal.
func (s *Service) DecideSpaceMemoryProposal(ctx context.Context, ws, user, spaceID, proposalID uuid.UUID, approve bool) (store.SpaceMemoryProposal, error) {
	var out store.SpaceMemoryProposal
	err := s.tx(ctx, func(q *store.Queries) error {
		prop, err := q.LockSpaceMemoryProposal(ctx, store.LockSpaceMemoryProposalParams{
			ID:          proposalID,
			SpaceID:     spaceID,
			WorkspaceID: ws,
			UserID:      user,
		})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if prop.State != "pending" {
			return apperr.Conflict("this space memory proposal has already been %s", prop.State)
		}
		if !approve {
			out, err = q.DecideSpaceMemoryProposal(ctx, store.DecideSpaceMemoryProposalParams{
				ID:    prop.ID,
				State: "rejected",
			})
			return err
		}
		body := prop.Fact
		if prop.Why != "" {
			body += "\n\nWhy: " + prop.Why
		}
		summary := clipRunes(prop.Fact, 240)
		saved, err := memory.New(q).Save(ctx, memory.Owner{
			WorkspaceID: ws,
			UserID:      user,
			SpaceID:     &spaceID,
		}, memory.Input{
			Title:   prop.Title,
			Summary: summary,
			Body:    body,
			Type:    "project",
			Tags:    []string{"space-coordinator"},
		}, memory.Source{
			Label:  "space_coordinator",
			ChatID: &prop.CoordinatorChatID,
			RunID:  prop.RunID,
		})
		if err != nil {
			return err
		}
		out, err = q.DecideSpaceMemoryProposal(ctx, store.DecideSpaceMemoryProposalParams{
			ID:       prop.ID,
			State:    "approved",
			MemoryID: &saved.Memory.ID,
		})
		return err
	})
	return out, err
}

// DecidePausedBudgetThread lets the person unblock a paused_budget child thread
// by granting additional tokens (or uncapping) or stopping it into review/resolved.
func (s *Service) DecidePausedBudgetThread(ctx context.Context, ws, user, spaceID, chatID uuid.UUID, in BudgetDecisionInput) (store.ChatSession, error) {
	var out store.ChatSession
	action := strings.ToLower(strings.TrimSpace(in.Action))
	if action != "continue" && action != "stop" {
		return out, apperr.Invalid("action", "must be 'continue' or 'stop'")
	}
	if action == "continue" && !in.Uncap && in.AddTokens < 0 {
		return out, apperr.Invalid("add_tokens", "must be positive")
	}
	resumeMsg := strings.TrimSpace(in.Message)

	err := s.tx(ctx, func(q *store.Queries) error {
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		if chat.SpaceID == nil || *chat.SpaceID != spaceID || chat.ParentCoordinatorChatID == nil {
			return apperr.ErrNotFound
		}
		if deref(chat.CoordinatorState) != CoordinatorStatePausedBudget {
			return apperr.Conflict("this child thread is not paused on its budget")
		}
		if action == "stop" {
			nextState := CoordinatorStateReadyForReview
			if in.Resolve {
				nextState = CoordinatorStateResolved
			}
			out, err = q.UpdateChatSessionBudgetCap(ctx, store.UpdateChatSessionBudgetCapParams{
				ID:               chat.ID,
				TokenBudgetCap:   chat.TokenBudgetCap,
				CoordinatorState: &nextState,
			})
			return err
		}

		// Continue: raise cap above current spend (or uncap) and clear pause state.
		var nextCap *int64
		clearCap := in.Uncap
		if !in.Uncap {
			used, err := q.ChatTotalTokens(ctx, chat.ID)
			if err != nil {
				return err
			}
			add := in.AddTokens
			if add <= 0 {
				add = DefaultBudgetContinueTokens
			}
			base := used
			if chat.TokenBudgetCap != nil && *chat.TokenBudgetCap > base {
				base = *chat.TokenBudgetCap
			}
			v := base + add
			nextCap = &v
		}
		nextState := CoordinatorStateReadyForReview
		if resumeMsg != "" {
			nextState = CoordinatorStateWorking
		}
		out, err = q.UpdateChatSessionBudgetCap(ctx, store.UpdateChatSessionBudgetCapParams{
			ID:               chat.ID,
			ClearCap:         clearCap,
			TokenBudgetCap:   nextCap,
			CoordinatorState: &nextState,
		})
		return err
	})
	if err != nil {
		return out, err
	}
	if action == "continue" && resumeMsg != "" {
		if _, err := s.PostChatMessage(ctx, ws, user, chatID, ChatMessageInput{Body: resumeMsg}); err != nil {
			return out, err
		}
		q := store.New(s.Pool)
		if latest, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatID, WorkspaceID: ws}); err == nil {
			out = latest
		}
	}
	return out, nil
}

// SyncCoordinatorChildState reconciles a child thread's coordinator_state with
// its live pending approval count. Call inside or right after any transaction
// that creates or resolves an approval on a chat.
func SyncCoordinatorChildState(ctx context.Context, q *store.Queries, chatID uuid.UUID) error {
	chat, err := q.LockChatSessionByID(ctx, chatID)
	if errors.Is(err, pgx.ErrNoRows) {
		return nil
	}
	if err != nil {
		return err
	}
	if chat.ParentCoordinatorChatID == nil {
		return nil
	}
	cur := deref(chat.CoordinatorState)
	if cur == CoordinatorStatePausedBudget {
		return nil
	}
	pending, err := q.CountPendingChatApprovals(ctx, &chat.ID)
	if err != nil {
		return err
	}
	var next string
	switch {
	case pending > 0:
		next = CoordinatorStateWaitingOnYou
	case cur == CoordinatorStateWaitingOnYou:
		if chat.State == "running" {
			next = CoordinatorStateWorking
		} else {
			next = CoordinatorStateReadyForReview
		}
	default:
		return nil
	}
	if next == cur {
		return nil
	}
	_, err = q.UpdateChatSessionCoordinatorState(ctx, store.UpdateChatSessionCoordinatorStateParams{
		ID:               chat.ID,
		CoordinatorState: &next,
	})
	return err
}

// RecordCoordinatorChildTurnFinish updates a child thread's deterministic
// completion digest and enforces post-turn soft token budget caps and rate-limit
// pauses. Child completion stays silent (it never auto-wakes the Coordinator).
// Returns true when the thread transitioned to paused_budget (callers should
// hold steers/follow-ups rather than starting another turn).
func RecordCoordinatorChildTurnFinish(ctx context.Context, q *store.Queries, chat store.ChatSession, in CoordinatorTurnFinishInput) (bool, error) {
	if chat.ParentCoordinatorChatID == nil {
		return false, nil
	}
	totalTokens, err := q.ChatTotalTokens(ctx, chat.ID)
	if err != nil {
		return false, err
	}
	pending, err := q.CountPendingChatApprovals(ctx, &chat.ID)
	if err != nil {
		return false, err
	}
	taintSources, err := q.ChatTaintSources(ctx, chat.ID)
	if err != nil {
		return false, err
	}

	var filesChanged []string
	if len(in.CodeChanges) > 2 {
		var changes []struct {
			Path string `json:"path"`
			File string `json:"file"`
		}
		if json.Unmarshal(in.CodeChanges, &changes) == nil {
			for _, ch := range changes {
				p := ch.Path
				if p == "" {
					p = ch.File
				}
				if p != "" && !slices.Contains(filesChanged, p) {
					filesChanged = append(filesChanged, p)
				}
			}
		}
	}
	branches := slices.Clone(chat.WorkBranches)
	for _, b := range in.Branches {
		if b != "" && !slices.Contains(branches, b) {
			branches = append(branches, b)
		}
	}
	var prURL, prState string
	var prNumber int
	if prs, err := q.ChatPushRequests(ctx, chat.ID); err == nil && len(prs) > 0 {
		latest := prs[len(prs)-1]
		prURL = deref(latest.PrUrl)
		prState = deref(latest.PrState)
		if latest.PrNumber != nil {
			prNumber = int(*latest.PrNumber)
		}
		if latest.Branch != "" && !slices.Contains(branches, latest.Branch) {
			branches = append(branches, latest.Branch)
		}
	}

	var nextState string
	var pauseReason *string
	outcome := "completed"
	if !in.Replied {
		outcome = "failed"
	}
	switch {
	case in.UsageLimited:
		nextState = CoordinatorStatePausedBudget
		r := BudgetPauseReasonRateLimit
		pauseReason = &r
		outcome = "rate_limited"
	case chat.TokenBudgetCap != nil && totalTokens >= *chat.TokenBudgetCap:
		nextState = CoordinatorStatePausedBudget
		r := BudgetPauseReasonTokenCap
		pauseReason = &r
		outcome = "paused_budget"
	case pending > 0:
		nextState = CoordinatorStateWaitingOnYou
		outcome = "waiting_on_you"
	default:
		nextState = CoordinatorStateReadyForReview
	}

	summarySrc := strings.TrimSpace(in.Reply)
	if summarySrc == "" {
		summarySrc = strings.TrimSpace(in.ErrorBody)
	}
	digest := CoordinatorDigest{
		Outcome:            outcome,
		Summary:            clipRunes(summarySrc, maxDigestSummaryRunes),
		FilesChanged:       filesChanged,
		Branches:           branches,
		PRUrl:              prURL,
		PRNumber:           prNumber,
		PRState:            prState,
		PendingApprovals:   int(pending),
		TokensUsed:         totalTokens,
		TokenBudgetCap:     chat.TokenBudgetCap,
		BudgetPausedReason: deref(pauseReason),
		Tainted:            len(taintSources) > 0,
		TaintSources:       taintSources,
		UpdatedAt:          time.Now().UTC(),
	}
	rawDigest, err := json.Marshal(digest)
	if err != nil {
		return false, err
	}
	if _, err := q.UpdateChatSessionCoordinatorDigest(ctx, store.UpdateChatSessionCoordinatorDigestParams{
		ID:                 chat.ID,
		CoordinatorState:   &nextState,
		CoordinatorDigest:  rawDigest,
		BudgetPausedReason: pauseReason,
	}); err != nil {
		return false, err
	}
	return nextState == CoordinatorStatePausedBudget, nil
}

func (s *Service) enableOrUpdateSpaceCoordinator(ctx context.Context, q *store.Queries, ws, user uuid.UUID, sp store.ChatSpace, in SpaceInput) (store.ChatSpace, error) {
	wantsChange := in.CoordinatorEnabled != nil ||
		in.CoordinatorDefaultTier != nil ||
		in.CoordinatorThreadBudgetTokens != nil ||
		in.ClearCoordinatorThreadBudget ||
		in.CoordinatorMaxParallel != nil
	if !wantsChange {
		return sp, nil
	}
	var coordChatID *uuid.UUID
	clearCoord := false
	if in.CoordinatorEnabled != nil {
		if *in.CoordinatorEnabled {
			if sp.CoordinatorChatID == nil {
				coordChat, _, err := s.startChatWithMessage(ctx, q, ws, user, ChatInput{
					Title:     sp.Name + " Coordinator",
					SpaceID:   &sp.ID,
					PersonaID: sp.PersonaID,
					NoRepo:    true,
				})
				if err != nil {
					return sp, err
				}
				coordChatID = &coordChat.ID
			}
		} else {
			clearCoord = true
		}
	}
	var maxParallel *int32
	if in.CoordinatorMaxParallel != nil {
		v := int32(*in.CoordinatorMaxParallel)
		maxParallel = &v
	}
	var tierPtr *string
	if in.CoordinatorDefaultTier != nil {
		t, err := normalizeCoordinatorTier(*in.CoordinatorDefaultTier)
		if err != nil {
			return sp, err
		}
		if t != "" {
			tierPtr = &t
		}
	}
	return q.SetChatSpaceCoordinator(ctx, store.SetChatSpaceCoordinatorParams{
		ID:                            sp.ID,
		WorkspaceID:                   ws,
		UserID:                        user,
		ClearCoordinator:              clearCoord,
		CoordinatorChatID:             coordChatID,
		CoordinatorDefaultTier:        tierPtr,
		ClearBudget:                   in.ClearCoordinatorThreadBudget,
		CoordinatorThreadBudgetTokens: in.CoordinatorThreadBudgetTokens,
		CoordinatorMaxParallel:        maxParallel,
	})
}
