package httpapi

import (
	"context"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (s *Server) ListChatSpaceCoordinatorThreads(ctx context.Context, req api.ListChatSpaceCoordinatorThreadsRequestObject) (api.ListChatSpaceCoordinatorThreadsResponseObject, error) {
	u, _, ws := me(ctx)
	var states []string
	if req.Params.States != nil && strings.TrimSpace(*req.Params.States) != "" {
		for _, part := range strings.Split(*req.Params.States, ",") {
			if p := strings.TrimSpace(part); p != "" {
				states = append(states, p)
			}
		}
	}
	res, err := s.Runs.ListSpaceThreads(ctx, ws, u.ID, req.SpaceId, states, deref(req.Params.Limit))
	if err != nil {
		return nil, err
	}
	threads := make([]api.SpaceCoordinatorThread, 0, len(res.Threads))
	for _, t := range res.Threads {
		item := api.SpaceCoordinatorThread{
			ChatId:           t.ChatID,
			Title:            t.Title,
			PersonaId:        t.PersonaID,
			Harness:          t.Harness,
			Model:            t.Model,
			Tier:             api.SpaceCoordinatorTier(t.Tier),
			CoordinatorState: api.SpaceCoordinatorState(t.CoordinatorState),
			ChatState:        api.ChatState(t.ChatState),
			TokensUsed:       t.TokensUsed,
			TokenBudgetCap:   t.TokenBudgetCap,
			PendingApprovals: t.PendingApprovals,
			Tainted:          t.Tainted,
			CreatedAt:        t.CreatedAt,
			UpdatedAt:        t.UpdatedAt,
		}
		if t.PersonaName != "" {
			v := t.PersonaName
			item.PersonaName = &v
		}
		if t.PersonaColor != "" {
			v := t.PersonaColor
			item.PersonaColor = &v
		}
		if t.Brief != "" {
			v := t.Brief
			item.Brief = &v
		}
		if t.ResolutionNote != "" {
			v := t.ResolutionNote
			item.ResolutionNote = &v
		}
		if t.BudgetPausedReason != "" {
			v := api.SpaceCoordinatorThreadBudgetPausedReason(t.BudgetPausedReason)
			item.BudgetPausedReason = &v
		}
		if t.RepoURL != "" {
			v := t.RepoURL
			item.RepoUrl = &v
		}
		if len(t.Branches) > 0 {
			b := t.Branches
			item.Branches = &b
		}
		if t.PRUrl != "" {
			v := t.PRUrl
			item.PrUrl = &v
		}
		if t.PRNumber > 0 {
			v := t.PRNumber
			item.PrNumber = &v
		}
		if t.PRState != "" {
			v := t.PRState
			item.PrState = &v
		}
		if t.Digest != nil {
			item.Digest = toCoordinatorDigest(t.Digest)
		}
		threads = append(threads, item)
	}
	return api.ListChatSpaceCoordinatorThreads200JSONResponse{
		SpaceId:           res.SpaceID,
		CoordinatorChatId: res.CoordinatorChatID,
		MaxParallel:       res.MaxParallel,
		ActiveCount:       res.ActiveCount,
		DefaultTier:       api.SpaceCoordinatorTier(res.DefaultTier),
		DefaultBudgetCap:  res.DefaultBudgetCap,
		Threads:           threads,
	}, nil
}

func toCoordinatorDigest(d *runs.CoordinatorDigest) *api.SpaceCoordinatorDigest {
	if d == nil {
		return nil
	}
	out := &api.SpaceCoordinatorDigest{
		Outcome:          d.Outcome,
		Summary:          d.Summary,
		PendingApprovals: d.PendingApprovals,
		TokensUsed:       d.TokensUsed,
		TokenBudgetCap:   d.TokenBudgetCap,
		Tainted:          d.Tainted,
		UpdatedAt:        d.UpdatedAt,
	}
	if len(d.FilesChanged) > 0 {
		v := d.FilesChanged
		out.FilesChanged = &v
	}
	if len(d.Branches) > 0 {
		v := d.Branches
		out.Branches = &v
	}
	if d.PRUrl != "" {
		v := d.PRUrl
		out.PrUrl = &v
	}
	if d.PRNumber > 0 {
		v := d.PRNumber
		out.PrNumber = &v
	}
	if d.PRState != "" {
		v := d.PRState
		out.PrState = &v
	}
	if d.BudgetPausedReason != "" {
		v := d.BudgetPausedReason
		out.BudgetPausedReason = &v
	}
	if len(d.TaintSources) > 0 {
		v := d.TaintSources
		out.TaintSources = &v
	}
	return out
}

func (s *Server) DecideSpaceThreadBudget(ctx context.Context, req api.DecideSpaceThreadBudgetRequestObject) (api.DecideSpaceThreadBudgetResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	b := req.Body
	in := runs.BudgetDecisionInput{
		Action:    string(b.Action),
		AddTokens: deref(b.AddTokens),
		Uncap:     deref(b.Uncap),
		Resolve:   deref(b.Resolve),
		Message:   deref(b.Message),
	}
	chat, err := s.Runs.DecidePausedBudgetThread(ctx, ws, u.ID, req.SpaceId, req.ChatId, in)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, chat)
	return api.DecideSpaceThreadBudget200JSONResponse(out), err
}

func (s *Server) ListChatSpaceMemoryProposals(ctx context.Context, req api.ListChatSpaceMemoryProposalsRequestObject) (api.ListChatSpaceMemoryProposalsResponseObject, error) {
	u, _, ws := me(ctx)
	state := ""
	if req.Params.State != nil {
		state = string(*req.Params.State)
	}
	rows, err := s.Runs.ListSpaceMemoryProposals(ctx, ws, u.ID, req.SpaceId, state, deref(req.Params.Limit))
	if err != nil {
		return nil, err
	}
	out := make([]api.SpaceMemoryProposal, 0, len(rows))
	for _, r := range rows {
		out = append(out, toSpaceMemoryProposal(r))
	}
	return api.ListChatSpaceMemoryProposals200JSONResponse{Proposals: out}, nil
}

func (s *Server) DecideChatSpaceMemoryProposal(ctx context.Context, req api.DecideChatSpaceMemoryProposalRequestObject) (api.DecideChatSpaceMemoryProposalResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	decision := strings.ToLower(strings.TrimSpace(string(req.Body.Decision)))
	if decision != "approve" && decision != "reject" {
		return nil, apperr.Invalid("decision", "must be 'approve' or 'reject'")
	}
	row, err := s.Runs.DecideSpaceMemoryProposal(ctx, ws, u.ID, req.SpaceId, req.ProposalId, decision == "approve")
	if err != nil {
		return nil, err
	}
	return api.DecideChatSpaceMemoryProposal200JSONResponse(toSpaceMemoryProposal(row)), nil
}

func toSpaceMemoryProposal(r store.SpaceMemoryProposal) api.SpaceMemoryProposal {
	return api.SpaceMemoryProposal{
		Id:                r.ID,
		SpaceId:           r.SpaceID,
		CoordinatorChatId: r.CoordinatorChatID,
		RunId:             r.RunID,
		Title:             r.Title,
		Fact:              r.Fact,
		Why:               r.Why,
		State:             api.SpaceMemoryProposalState(r.State),
		MemoryId:          r.MemoryID,
		CreatedAt:         r.CreatedAt,
		DecidedAt:         r.DecidedAt,
	}
}
