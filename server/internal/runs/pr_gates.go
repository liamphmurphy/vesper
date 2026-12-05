package runs

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/repositories"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	// TriggerPRGateRemediation is the run_turns trigger for an automatic bounded
	// follow-up turn started by the runner when staging PR quality gates fail.
	TriggerPRGateRemediation = "pr_gate_remediation"

	MaxPendingPRGateProposals   = 10
	MaxPRGateProposalSummaryLen = 800
)

// PRGateProposalInput is what propose_pr_gate_settings submits.
type PRGateProposalInput struct {
	PersonaName string
	PRGates     *prgates.Policy
	Repository  string
	RepoConfig  *prgates.RepoConfig
	GateStorage string
	Summary     string
}

// PRGateProposalDecision holds the decided proposal and any updated persona.
type PRGateProposalDecision struct {
	Proposal      store.PrGateProposal
	TargetPersona *store.Persona
}

// ProposePRGateSettings validates and records an approval-gated PR quality
// gates configuration proposal for a persona and/or repository.
func (s *Service) ProposePRGateSettings(ctx context.Context, ws, runID uuid.UUID, in PRGateProposalInput) (store.PrGateProposal, *store.Persona, error) {
	var out store.PrGateProposal
	var target *store.Persona

	rawStorage := strings.TrimSpace(in.GateStorage)
	if in.PRGates == nil && in.RepoConfig == nil && rawStorage == "" {
		return out, nil, apperr.Invalid("proposal", "provide pr_gates (for a persona), repo_config, and/or gate_storage (for a repository)")
	}
	var prGatesRaw []byte
	if in.PRGates != nil {
		var err error
		prGatesRaw, err = in.PRGates.MarshalJSONBytes()
		if err != nil {
			return out, nil, err
		}
	}
	var proposedStorage *string
	if rawStorage != "" {
		parsed, err := prgates.ParseGateStorage(rawStorage)
		if err != nil {
			return out, nil, err
		}
		proposedStorage = &parsed
	}
	var repoCfgRaw []byte
	repoURL := strings.TrimSpace(in.Repository)
	if in.RepoConfig != nil {
		cfgCopy := *in.RepoConfig
		if err := cfgCopy.NormalizeAndValidate(); err != nil {
			return out, nil, err
		}
		var err error
		repoCfgRaw, err = json.Marshal(cfgCopy)
		if err != nil {
			return out, nil, err
		}
	}
	summary := strings.TrimSpace(in.Summary)
	if utf8.RuneCountInString(summary) > MaxPRGateProposalSummaryLen {
		return out, nil, apperr.Invalid("summary", "must be at most %d characters", MaxPRGateProposalSummaryLen)
	}

	err := s.tx(ctx, func(q *store.Queries) error {
		run, err := q.GetRun(ctx, store.GetRunParams{ID: runID, WorkspaceID: ws})
		if err != nil {
			return err
		}
		if run.Purpose != "chat" || run.State != "running" {
			return apperr.Conflict("propose_pr_gate_settings only works while answering a message in a chat")
		}
		found, err := q.ChatSessionForRun(ctx, &run.ID)
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.Conflict("this chat run is no longer attached to a chat")
		}
		if err != nil {
			return err
		}
		chat, err := q.LockChatSession(ctx, store.LockChatSessionParams{ID: found.ID, WorkspaceID: ws})
		if err != nil {
			return err
		}
		ps, err := ownerPersonas(ctx, q, chat)
		if err != nil {
			return err
		}

		var targetID *uuid.UUID
		if in.PRGates != nil {
			t, err := resolveCharacterTarget(ps, chat, in.PersonaName)
			if err != nil {
				var ve *apperr.ValidationError
				if errors.As(err, &ve) && strings.Contains(ve.Error(), "this character") {
					return apperr.Invalid("persona", "specify which persona these PR gate settings are for (pass persona)")
				}
				return err
			}
			target = &t
			id := t.ID
			targetID = &id
		}

		var repoPtr *string
		if in.RepoConfig != nil || proposedStorage != nil {
			repos, err := q.ChatRepositories(ctx, chat.ID)
			if err != nil {
				return err
			}
			repoURL = canonicalizeChatRepo(repoURL, chat.RepoUrl, repos)
			if repoURL == "" {
				return apperr.Invalid("repository", "specify which repository these gate settings apply to")
			}
			repoPtr = &repoURL
		}

		if err := q.SupersedePendingPRGateProposals(ctx, store.SupersedePendingPRGateProposalsParams{
			ChatID:          chat.ID,
			TargetPersonaID: targetID,
			Repository:      repoPtr,
		}); err != nil {
			return err
		}
		n, err := q.CountPendingPRGateProposals(ctx, chat.ID)
		if err != nil {
			return err
		}
		if n >= MaxPendingPRGateProposals {
			return apperr.Conflict("%d PR gate proposals are already waiting in this chat; ask the person to decide those first", n)
		}

		var proposedBy *uuid.UUID
		if speaker := ChatSpeakerID(chat); speaker != nil {
			if slices.ContainsFunc(ps, func(p store.Persona) bool { return p.ID == *speaker }) {
				proposedBy = speaker
			}
		}

		out, err = q.CreatePRGateProposal(ctx, store.CreatePRGateProposalParams{
			WorkspaceID:         ws,
			UserID:              chat.CreatedBy,
			ChatID:              chat.ID,
			RunID:               &run.ID,
			ProposedBy:          proposedBy,
			TargetPersonaID:     targetID,
			ProposedPrGates:     prGatesRaw,
			Repository:          repoPtr,
			ProposedRepoCfg:     repoCfgRaw,
			ProposedGateStorage: proposedStorage,
			Summary:             summary,
		})
		if err != nil {
			return err
		}
		if _, err = q.BumpChatRevision(ctx, chat.ID); err != nil {
			return err
		}
		return SyncCoordinatorChildState(ctx, q, chat.ID)
	})
	return out, target, err
}

// ListPRGateProposals lists PR gate configuration proposals in a chat, oldest first.
func (s *Service) ListPRGateProposals(ctx context.Context, ws, user, chatID uuid.UUID) ([]store.PrGateProposal, error) {
	q := store.New(s.Pool)
	chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatID, WorkspaceID: ws})
	if errors.Is(err, pgx.ErrNoRows) || (err == nil && chat.CreatedBy != user) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	return q.ListPRGateProposals(ctx, chat.ID)
}

// DecidePRGateProposal approves or declines a pending PR gate proposal.
// Approving atomically updates the target persona's pr_gates and/or the
// repository's per-repo gate_config override.
func (s *Service) DecidePRGateProposal(ctx context.Context, ws, user, chatID, id uuid.UUID, approve bool) (PRGateProposalDecision, error) {
	var out PRGateProposalDecision
	o := personas.Owner{WorkspaceID: ws, UserID: user}
	err := s.tx(ctx, func(q *store.Queries) error {
		if err := personas.LockOwner(ctx, q, o); err != nil {
			return err
		}
		chat, err := lockChat(ctx, q, ws, user, chatID)
		if err != nil {
			return err
		}
		prop, err := q.LockPRGateProposal(ctx, store.LockPRGateProposalParams{ID: id, ChatID: chat.ID})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if prop.State != "pending" {
			return apperr.Conflict("this PR gate proposal was already %s", prop.State)
		}

		nextState := "declined"
		if approve {
			nextState = "approved"
			if prop.TargetPersonaID != nil && len(prop.ProposedPrGates) > 0 {
				updated, err := q.SetPersonaPRGates(ctx, store.SetPersonaPRGatesParams{
					ID:          *prop.TargetPersonaID,
					WorkspaceID: ws,
					UserID:      user,
					PrGates:     prop.ProposedPrGates,
				})
				if errors.Is(err, pgx.ErrNoRows) {
					return apperr.Conflict("the target persona no longer exists")
				}
				if err != nil {
					return err
				}
				out.TargetPersona = &updated
				if err := personas.NotifyChats(ctx, q, updated.ID); err != nil {
					return err
				}
			}
			if prop.Repository != nil && strings.TrimSpace(*prop.Repository) != "" && (len(prop.ProposedRepoCfg) > 0 || prop.ProposedGateStorage != nil) {
				var gateCfg []byte
				if len(prop.ProposedRepoCfg) > 0 {
					gateCfg = prop.ProposedRepoCfg
				}
				if _, err := q.SetRepositoryGateConfig(ctx, store.SetRepositoryGateConfigParams{
					WorkspaceID: ws,
					UserID:      user,
					RepoUrl:     strings.TrimSpace(*prop.Repository),
					GateConfig:  gateCfg,
					GateStorage: prop.ProposedGateStorage,
				}); err != nil {
					return err
				}
			}
		}

		decided, err := q.DecidePRGateProposal(ctx, store.DecidePRGateProposalParams{ID: prop.ID, State: nextState})
		if err != nil {
			return err
		}
		out.Proposal = decided
		if _, err = q.BumpChatRevision(ctx, chat.ID); err != nil {
			return err
		}
		return SyncCoordinatorChildState(ctx, q, chat.ID)
	})
	return out, err
}

// RemediatePushRequestGates posts a focused prompt to the originating chat
// instructing the persona to fix failed PR quality gates on a pending push
// request's branch and submit an updated request_push.
func (s *Service) RemediatePushRequestGates(ctx context.Context, ws, userID, pushReqID uuid.UUID) (store.ChatMessage, error) {
	var msg store.ChatMessage
	err := s.tx(ctx, func(q *store.Queries) error {
		pr, err := q.GetPushRequest(ctx, store.GetPushRequestParams{ID: pushReqID, WorkspaceID: ws, UserID: userID})
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}
		if pr.State != "pending" {
			return apperr.Conflict("this push request is no longer waiting")
		}
		var rep prgates.Report
		if len(pr.GateReport) == 0 || json.Unmarshal(pr.GateReport, &rep) != nil || rep.Status != prgates.StatusFailed || rep.FailedCount == 0 {
			return apperr.Conflict("this push request has no failed PR quality gates to fix")
		}
		prompt, err := prgates.FormatRemediationPrompt([]prgates.RemediationTarget{{
			Repository: pr.RepoUrl,
			Branch:     pr.Branch,
			Title:      pr.Title,
			Draft:      pr.Draft,
			Report:     rep,
		}}, 0, 0, false)
		if err != nil {
			return err
		}

		chat, err := lockChat(ctx, q, ws, userID, pr.ChatID)
		if err != nil {
			return err
		}
		if chat.Archived {
			return apperr.Conflict("restore the chat before sending")
		}
		if chat.State == "running" || chat.InterruptMessageID != nil {
			return apperr.Conflict("wait for the current reply to finish before fixing failed PR gates")
		}
		caps, err := chatCaps(ctx, q, chat)
		if err != nil {
			return err
		}
		if !caps.Code {
			return apperr.Conflict("this persona cannot write code")
		}
		if _, err := q.AttachChatRepository(ctx, store.AttachChatRepositoryParams{
			ChatID: chat.ID, RepoUrl: pr.RepoUrl, Directory: repositories.Directory(pr.RepoUrl),
		}); err != nil {
			return err
		}
		if chat.RepoUrl == nil || *chat.RepoUrl != pr.RepoUrl || chat.PendingRepoUrl != nil {
			if err := q.ClearPendingChatRepository(ctx, chat.ID); err != nil {
				return err
			}
			if chat, err = q.ActivateChatRepository(ctx, store.ActivateChatRepositoryParams{ID: chat.ID, RepoUrl: pr.RepoUrl}); err != nil {
				return err
			}
		}
		if err := q.AddChatWorkBranch(ctx, store.AddChatWorkBranchParams{ChatID: chat.ID, RepoUrl: pr.RepoUrl, Branch: pr.Branch}); err != nil {
			return err
		}
		if err := q.AddChatWorkBranches(ctx, store.AddChatWorkBranchesParams{ID: chat.ID, Branches: []string{pr.Branch}, MaxBranches: personas.MaxWorkBranches}); err != nil {
			return err
		}
		if chat, err = q.GetChatSession(ctx, store.GetChatSessionParams{ID: chat.ID, WorkspaceID: ws}); err != nil {
			return err
		}

		_, msg, err = postChatMessage(ctx, q, s.ChatCatalog(), chat, ChatMessageInput{Body: prompt}, s.HandoffChars)
		return err
	})
	return msg, err
}

// canonicalizeChatRepo resolves a directory (e.g. "."), owner/repo slug, or
// .git-less URL to the canonical repo_url stored on chat_repositories so
// repository_push_policies lookups always match.
func canonicalizeChatRepo(want string, active *string, repos []store.ChatRepository) string {
	want = strings.TrimSpace(want)
	if want == "" && active != nil {
		want = strings.TrimSpace(*active)
	}
	if want == "" {
		if len(repos) > 0 {
			return repos[0].RepoUrl
		}
		return ""
	}
	wantTrim := strings.TrimSuffix(want, ".git")
	wantSlug := "/" + strings.Trim(wantTrim, "/")
	for _, r := range repos {
		repoTrim := strings.TrimSuffix(r.RepoUrl, ".git")
		if r.RepoUrl == want || r.Directory == want || repoTrim == wantTrim ||
			(strings.Count(strings.Trim(wantTrim, "/"), "/") == 1 && !strings.Contains(wantTrim, "://") && strings.HasSuffix(strings.ToLower(repoTrim), strings.ToLower(wantSlug))) {
			return r.RepoUrl
		}
	}
	return want
}
