package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/pushreq"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// GetChatCodeReview is what the Code dock shows: each repository's branch as
// the runner last read it, kept after the workspace is gone.
func (s *Server) GetChatCodeReview(ctx context.Context, req api.GetChatCodeReviewRequestObject) (api.GetChatCodeReviewResponseObject, error) {
	if _, err := s.ownChat(ctx, req.Id); err != nil {
		return nil, err
	}
	rows, err := s.Q.ChatCodeReviews(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	out := make([]api.CodeReview, 0, len(rows))
	for _, r := range rows {
		tree := []api.CodeReviewFile{}
		_ = json.Unmarshal(r.Tree, &tree)
		treeTruncated := r.TreeTruncated
		cr := api.CodeReview{Repository: r.RepoUrl, Branch: r.Branch, BaseSha: r.BaseSha, HeadSha: r.HeadSha, Dirty: r.Dirty, Live: r.Live,
			UpdatedAt: r.UpdatedAt, Commits: []api.CodeCommit{}, Files: []api.ChatCodeChange{}, Tree: &tree, TreeTruncated: &treeTruncated}
		_ = json.Unmarshal(r.Commits, &cr.Commits)
		_ = json.Unmarshal(r.Files, &cr.Files)
		out = append(out, cr)
	}
	return api.GetChatCodeReview200JSONResponse{Repositories: out}, nil
}

// ListPushRequests is the push cards under a chat.
func (s *Server) ListPushRequests(ctx context.Context, req api.ListPushRequestsRequestObject) (api.ListPushRequestsResponseObject, error) {
	c, err := s.ownChat(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	rows, err := s.Q.ChatPushRequests(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toPushRequests(ctx, c.WorkspaceID, rows)
	if err != nil {
		return nil, err
	}
	return api.ListPushRequests200JSONResponse{Requests: out}, nil
}

// DecidePushRequest pushes a staged branch and opens its pull request, or
// declines it. Claiming the request (pending → pushing) is the only step in a
// transaction, so a second click finds it decided; the GitHub calls run after,
// and the request always ends pushed or failed with why.
func (s *Server) DecidePushRequest(ctx context.Context, req api.DecidePushRequestRequestObject) (api.DecidePushRequestResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil || !req.Body.Decision.Valid() {
		return nil, apperr.Invalid("decision", "must be push, always or deny")
	}
	cur, err := s.Q.GetPushRequest(ctx, store.GetPushRequestParams{ID: req.Id, WorkspaceID: ws, UserID: u.ID})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if cur.State != "pending" {
		return nil, apperr.Conflict("this push is no longer waiting")
	}
	chat, err := s.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: cur.ChatID, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}
	gh := &pushreq.GitHub{BaseURL: s.GitHubAPIURL}
	if s.Secrets != nil {
		project := runs.ProjectIDOrNil(chat.ProjectID)
		token, err := s.Secrets.Reveal(ctx, ws, &project, "git:pat")
		if err != nil && !errors.Is(err, apperr.ErrNotFound) && !errors.Is(err, secrets.ErrNoKey) {
			return nil, err
		}
		gh.Token = token
	}
	if req.Body.Decision == api.PushRequestDecisionDecisionDeny {
		r, err := s.Q.DeclinePushRequest(ctx, store.DeclinePushRequestParams{ID: req.Id, WorkspaceID: ws, UserID: u.ID})
		if errors.Is(err, pgx.ErrNoRows) {
			return nil, apperr.Conflict("this push is no longer waiting")
		}
		if err != nil {
			return nil, err
		}
		if gh.Token != "" {
			pushreq.Discard(context.WithoutCancel(ctx), gh, r)
		}
		if err := runs.SyncCoordinatorChildState(ctx, s.Q, r.ChatID); err != nil {
			s.Log.Warn("sync coordinator child state after push decline", "chat", r.ChatID, "err", err)
		}
		out, err := s.toPushRequests(ctx, ws, []store.PushRequest{r})
		if err != nil {
			return nil, err
		}
		return api.DecidePushRequest200JSONResponse(out[0]), nil
	}
	if gh.Token == "" {
		return nil, apperr.Conflict("no GitHub token: add git:pat in Settings → Connections & secrets")
	}
	overrideGates := req.Body.OverrideGates != nil && *req.Body.OverrideGates
	always := req.Body.Decision == api.PushRequestDecisionDecisionAlways
	if len(cur.GateReport) > 0 {
		var rep prgates.Report
		if err := json.Unmarshal(cur.GateReport, &rep); err == nil {
			if rep.Status == prgates.StatusFailed && rep.RequireOverride && !overrideGates {
				return nil, apperr.Conflict("PR quality gates failed (%d failed check(s)); confirm override_gates to push anyway", rep.FailedCount)
			}
			if always && (rep.Status == prgates.StatusFailed || rep.ConfigModified) {
				return nil, apperr.Conflict("cannot enable Always allow on a push with failed gates or modified .vesper/gates.yaml; use override to push once")
			}
		}
	}
	title, body, draft := cur.Title, cur.Body, cur.Draft
	if req.Body.Title != nil {
		if title = strings.TrimSpace(*req.Body.Title); title == "" {
			return nil, apperr.Invalid("title", "required")
		}
	}
	if req.Body.Body != nil {
		body = *req.Body.Body
	}
	if req.Body.Draft != nil {
		draft = *req.Body.Draft
	}
	claimed, err := s.Q.ClaimPushRequest(ctx, store.ClaimPushRequestParams{ID: req.Id, WorkspaceID: ws, UserID: u.ID,
		Title: title, Body: body, Draft: draft, Auto: false})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.Conflict("this push is no longer waiting")
	}
	if err != nil {
		return nil, err
	}
	if always {
		if _, err := s.Q.SetRepositoryPushPolicy(ctx, store.SetRepositoryPushPolicyParams{WorkspaceID: ws, UserID: u.ID, RepoUrl: claimed.RepoUrl, AutoPush: true}); err != nil {
			s.Log.Warn("always allow pushes", "repo", claimed.RepoUrl, "err", err)
		}
	}
	// The person's click must not be lost to a closed tab: finish regardless.
	sctx := context.WithoutCancel(ctx)
	res, shipErr := pushreq.Ship(sctx, gh, claimed)
	done, err := pushreq.Finish(sctx, s.Q, claimed, res, shipErr)
	if err != nil {
		return nil, err
	}
	if shipErr == nil && done.State == "pushed" && done.PrUrl != nil && *done.PrUrl != "" {
		if _, cerr := pushreq.CleanupChatCheckpoints(sctx, gh, s.Q, done); cerr != nil {
			s.Log.Warn("cleanup chat checkpoints", "push_request", done.ID, "err", cerr)
		}
	}
	if err := runs.SyncCoordinatorChildState(sctx, s.Q, done.ChatID); err != nil {
		s.Log.Warn("sync coordinator child state after push", "chat", done.ChatID, "err", err)
	}
	out, err := s.toPushRequests(ctx, ws, []store.PushRequest{done})
	if err != nil {
		return nil, err
	}
	return api.DecidePushRequest200JSONResponse(out[0]), nil
}

func (s *Server) AddressPushRequestPRFeedback(ctx context.Context, req api.AddressPushRequestPRFeedbackRequestObject) (api.AddressPushRequestPRFeedbackResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	msg, err := s.Runs.AddressPushRequestPRFeedback(ctx, ws, u.ID, req.Id, string(req.Body.Mode))
	if err != nil {
		return nil, err
	}
	msgs, err := s.toMessages(ctx, []store.ChatMessage{msg})
	if err != nil {
		return nil, err
	}
	return api.AddressPushRequestPRFeedback201JSONResponse(msgs[0]), nil
}

func (s *Server) RemediatePushRequestGates(ctx context.Context, req api.RemediatePushRequestGatesRequestObject) (api.RemediatePushRequestGatesResponseObject, error) {
	u, _, ws := me(ctx)
	msg, err := s.Runs.RemediatePushRequestGates(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	msgs, err := s.toMessages(ctx, []store.ChatMessage{msg})
	if err != nil {
		return nil, err
	}
	return api.RemediatePushRequestGates201JSONResponse(msgs[0]), nil
}

// ListRepositoryPushPolicies is the repositories with auto-push, gate storage preference, or custom PR gate configs.
func (s *Server) ListRepositoryPushPolicies(ctx context.Context, _ api.ListRepositoryPushPoliciesRequestObject) (api.ListRepositoryPushPoliciesResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Q.ListRepositoryPushPolicies(ctx, store.ListRepositoryPushPoliciesParams{WorkspaceID: ws, UserID: u.ID})
	if err != nil {
		return nil, err
	}
	out := make([]api.RepositoryPushPolicy, 0, len(rows))
	for _, r := range rows {
		out = append(out, api.RepositoryPushPolicy{
			Repository:  r.RepoUrl,
			AutoPush:    r.AutoPush,
			GateStorage: toAPIGateStorage(r.GateStorage),
			GateConfig:  toAPIRepoGateConfig(r.GateConfig),
		})
	}
	return api.ListRepositoryPushPolicies200JSONResponse{Policies: out}, nil
}

// SetRepositoryPushPolicy updates a repository's auto-push flag, optional gate storage preference, and optional custom PR gate config.
func (s *Server) SetRepositoryPushPolicy(ctx context.Context, req api.SetRepositoryPushPolicyRequestObject) (api.SetRepositoryPushPolicyResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil || strings.TrimSpace(req.Body.Repository) == "" {
		return nil, apperr.Invalid("repository", "required")
	}
	_, gateCfgRaw, err := fromAPIRepoGateConfig(req.Body.GateConfig)
	if err != nil {
		return nil, err
	}
	gateStorage, err := fromAPIGateStorage(req.Body.GateStorage)
	if err != nil {
		return nil, err
	}
	r, err := s.Q.SetRepositoryPushPolicy(ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: ws, UserID: u.ID, RepoUrl: strings.TrimSpace(req.Body.Repository), AutoPush: req.Body.AutoPush, GateConfig: gateCfgRaw, GateStorage: gateStorage,
	})
	if err != nil {
		return nil, err
	}
	return api.SetRepositoryPushPolicy200JSONResponse{
		Repository:  r.RepoUrl,
		AutoPush:    r.AutoPush,
		GateStorage: toAPIGateStorage(r.GateStorage),
		GateConfig:  toAPIRepoGateConfig(r.GateConfig),
	}, nil
}

func (s *Server) toPushRequests(ctx context.Context, ws uuid.UUID, rows []store.PushRequest) ([]api.PushRequest, error) {
	var prURLs []string
	for _, r := range rows {
		if r.PrUrl != nil && *r.PrUrl != "" {
			prURLs = append(prURLs, *r.PrUrl)
		}
	}
	feedbackByURL, err := s.prFeedbackByURLs(ctx, ws, prURLs)
	if err != nil {
		return nil, err
	}
	out := make([]api.PushRequest, 0, len(rows))
	for _, r := range rows {
		item := s.toPushRequest(ctx, r)
		if r.PrUrl != nil {
			if fb, ok := feedbackByURL[*r.PrUrl]; ok {
				item.Feedback = toPRFeedback(fb)
			}
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) toPushRequest(ctx context.Context, r store.PushRequest) api.PushRequest {
	out := api.PushRequest{Id: r.ID, Repository: r.RepoUrl, Branch: r.Branch, BaseBranch: r.BaseBranch, BaseSha: r.BaseSha, HeadSha: r.HeadSha,
		Title: r.Title, Body: r.Body, Draft: r.Draft, State: api.PushRequestState(r.State), Auto: r.Auto, PrUrl: r.PrUrl, GateReport: toAPIPRGateReport(r.GateReport), Error: r.Error,
		RunId: r.RunID, MessageId: r.MessageID, CreatedAt: r.CreatedAt, DecidedAt: r.DecidedAt, Commits: []api.CodeCommit{}, Files: []api.ChatCodeChange{}}
	if r.PrNumber != nil {
		n := int(*r.PrNumber)
		out.PrNumber = &n
	}
	if r.PrState != nil {
		st := api.PullRequestState(*r.PrState)
		out.PrState = &st
	}
	_ = json.Unmarshal(r.Commits, &out.Commits)
	_ = json.Unmarshal(r.Files, &out.Files)
	if r.PersonaID != nil {
		if p, err := s.Q.GetPersona(ctx, store.GetPersonaParams{ID: *r.PersonaID, WorkspaceID: r.WorkspaceID, UserID: r.UserID}); err == nil {
			out.Persona = toPersonaSummary(p)
		}
	}
	return out
}
