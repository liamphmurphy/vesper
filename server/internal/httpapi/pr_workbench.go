package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

func (s *Server) prWorkbenchStore() *githubpr.WorkbenchStore {
	return &githubpr.WorkbenchStore{Pool: s.Pool}
}

func (s *Server) revealGitHubToken(ctx context.Context, ws uuid.UUID) (string, error) {
	if s.Secrets == nil {
		return "", nil
	}
	token, err := s.Secrets.Reveal(ctx, ws, "git:pat")
	if err != nil && !errors.Is(err, apperr.ErrNotFound) && !errors.Is(err, secrets.ErrNoKey) {
		return "", err
	}
	return strings.TrimSpace(token), nil
}

func (s *Server) requireGitHubToken(ctx context.Context, ws uuid.UUID) (string, error) {
	token, err := s.revealGitHubToken(ctx, ws)
	if err != nil {
		return "", err
	}
	if token == "" {
		return "", apperr.Conflict("no GitHub token: add git:pat in Settings → Connections & secrets")
	}
	return token, nil
}

func (s *Server) prWorkbenchRoutes(mux *http.ServeMux) {
	writeJSONStatus := func(w http.ResponseWriter, status int, v any) {
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(status)
		_ = json.NewEncoder(w).Encode(v)
	}
	handle := func(pattern string, status int, fn func(*http.Request) (any, error)) {
		mux.HandleFunc(pattern, func(w http.ResponseWriter, r *http.Request) {
			res, err := fn(r)
			if err != nil {
				if errors.Is(err, pgx.ErrNoRows) {
					err = apperr.ErrNotFound
				}
				s.responseError(w, r, err)
				return
			}
			if status == http.StatusNoContent {
				w.Header().Set("Cache-Control", "no-store")
				w.WriteHeader(http.StatusNoContent)
				return
			}
			writeJSONStatus(w, status, res)
		})
	}

	// 1. List open PRs for the workbench (enriched with linked push request & local review status).
	handle("GET /api/v1/github/prs", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		scope := strings.TrimSpace(r.URL.Query().Get("scope"))
		if scope == "" {
			scope = "all"
		}
		refresh := r.URL.Query().Get("refresh") == "1" || strings.EqualFold(r.URL.Query().Get("refresh"), "true")

		token, err := s.revealGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		st := s.prWorkbenchStore()
		pending, _ := st.ListPendingReviews(r.Context(), ws, u.ID)
		if pending == nil {
			pending = []githubpr.PRReviewRecord{}
		}
		if token == "" {
			return map[string]any{
				"configured":      false,
				"scope":           scope,
				"synced_at":       time.Now().UTC(),
				"items":           []githubpr.WorkbenchPRItem{},
				"pending_reviews": pending,
			}, nil
		}

		feed, err := s.githubPRService().ListWorkbenchPRs(r.Context(), ws, token, scope, refresh)
		if err != nil {
			return nil, err
		}
		localStatuses, _ := st.LocalReviewStatuses(r.Context(), ws, u.ID)
		linkedByURL := s.linkedPushRequestsByPRURL(r.Context(), ws, u.ID)

		for i := range feed.Items {
			key := strings.ToLower(feed.Items[i].ID)
			if status, ok := localStatuses[key]; ok {
				feed.Items[i].LocalReviewStatus = status
			}
			if prID, ok := linkedByURL[strings.ToLower(feed.Items[i].URL)]; ok {
				id := prID
				feed.Items[i].LinkedPushRequestID = &id
			}
		}

		return map[string]any{
			"configured":      true,
			"viewer_login":    feed.ViewerLogin,
			"scope":           feed.Scope,
			"synced_at":       feed.SyncedAt,
			"items":           feed.Items,
			"pending_reviews": pending,
		}, nil
	})

	// 2. Full PR detail + local draft/pending reviews + comments + latest pre-review + linked push request.
	handle("GET /api/v1/github/prs/{owner}/{repo}/{number}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		detail, err := s.githubPRService().GetPRDetail(r.Context(), token, owner, repo, number)
		if err != nil {
			return nil, err
		}
		active, err := s.prWorkbenchStore().GetActiveReview(r.Context(), ws, u.ID, owner, repo, number)
		if err != nil {
			return nil, err
		}
		views, err := s.prWorkbenchStore().ListFileViews(r.Context(), ws, u.ID, owner, repo, number)
		if err != nil {
			return nil, err
		}
		linked := s.findLinkedPushRequest(r.Context(), ws, u.ID, owner, repo, number)
		return map[string]any{
			"pr":                  detail,
			"active_review":       active,
			"linked_push_request": linked,
			"guide":               githubpr.BuildReviewGuide(detail, active.Comments, views),
		}, nil
	})

	// 2b. Guided review: mark one changed file viewed (or not) at the diff the reviewer saw.
	handle("PUT /api/v1/github/prs/{owner}/{repo}/{number}/viewed", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			Path      string `json:"path"`
			PatchHash string `json:"patch_hash"`
			Viewed    bool   `json:"viewed"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		if err := s.prWorkbenchStore().SetFileViewed(r.Context(), ws, u.ID, owner, repo, number, body.Path, body.PatchHash, body.Viewed); err != nil {
			return nil, err
		}
		view := githubpr.GuideViewUnviewed
		if body.Viewed {
			view = githubpr.GuideViewViewed
		}
		return map[string]any{"path": strings.TrimSpace(body.Path), "view": view}, nil
	})

	// 3. Check run log (Actions log or fallback check-run output/annotations).
	handle("GET /api/v1/github/prs/{owner}/{repo}/{number}/checks/{check_id}/log", http.StatusOK, func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		owner, repo, _, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		checkID, err := strconv.ParseInt(strings.TrimSpace(r.PathValue("check_id")), 10, 64)
		if err != nil || checkID <= 0 {
			return nil, apperr.Invalid("check_id", "must be a positive integer")
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		return s.githubPRService().GetCheckRunLog(r.Context(), token, owner, repo, checkID)
	})

	// 4. Parallel 4-angle AI Pre-Review.
	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/prereview", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			Angles []string `json:"angles"`
		}
		if err := decodeWorkbenchJSON(r, &body, true); err != nil {
			return nil, err
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		detail, err := s.githubPRService().GetPRDetail(r.Context(), token, owner, repo, number)
		if err != nil {
			return nil, err
		}
		return githubpr.RunParallelPreReview(r.Context(), s.prWorkbenchStore(), ws, u.ID, detail, body.Angles)
	})

	// 5. Create/update draft review (event/body).
	handle("PUT /api/v1/github/prs/{owner}/{repo}/{number}/review", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			Event   string `json:"event"`
			Body    string `json:"body"`
			HeadSHA string `json:"head_sha"`
			BaseSHA string `json:"base_sha"`
			Title   string `json:"title"`
			PRURL   string `json:"pr_url"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		prURL := strings.TrimSpace(body.PRURL)
		if prURL == "" {
			prURL = fmt.Sprintf("https://github.com/%s/%s/pull/%d", owner, repo, number)
		}
		return s.prWorkbenchStore().UpsertDraftReview(r.Context(), ws, u.ID, githubpr.DraftReviewInput{
			RepoOwner:  owner,
			RepoName:   repo,
			PRNumber:   number,
			PRURL:      prURL,
			Title:      body.Title,
			HeadSHA:    body.HeadSHA,
			BaseSHA:    body.BaseSHA,
			DraftEvent: body.Event,
			DraftBody:  body.Body,
		})
	})

	// 6. Add inline draft comment.
	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/comments", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			ReviewID  *uuid.UUID `json:"review_id"`
			Path      string     `json:"path"`
			Line      int        `json:"line"`
			Side      string     `json:"side"`
			StartLine *int       `json:"start_line"`
			Body      string     `json:"body"`
			HeadSHA   string     `json:"head_sha"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		st := s.prWorkbenchStore()
		var reviewID uuid.UUID
		if body.ReviewID != nil && *body.ReviewID != uuid.Nil {
			reviewID = *body.ReviewID
		} else {
			draft, err := st.UpsertDraftReview(r.Context(), ws, u.ID, githubpr.DraftReviewInput{
				RepoOwner:  owner,
				RepoName:   repo,
				PRNumber:   number,
				PRURL:      fmt.Sprintf("https://github.com/%s/%s/pull/%d", owner, repo, number),
				HeadSHA:    body.HeadSHA,
				DraftEvent: "COMMENT",
			})
			if err != nil {
				return nil, err
			}
			reviewID = draft.ID
		}
		return st.AddComment(r.Context(), ws, u.ID, reviewID, githubpr.AddCommentInput{
			Path:      body.Path,
			Line:      body.Line,
			Side:      body.Side,
			StartLine: body.StartLine,
			Body:      body.Body,
			Source:    "user",
			Status:    "draft",
		})
	})

	// 7. Update / Delete inline comment.
	handle("PATCH /api/v1/github/prs/comments/{id}", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		commentID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid comment UUID")
		}
		var body struct {
			Body      *string `json:"body"`
			Line      *int    `json:"line"`
			Side      *string `json:"side"`
			StartLine *int    `json:"start_line"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		return s.prWorkbenchStore().UpdateComment(r.Context(), ws, u.ID, commentID, githubpr.UpdateCommentInput{
			Body:      body.Body,
			Line:      body.Line,
			Side:      body.Side,
			StartLine: body.StartLine,
		})
	})

	handle("DELETE /api/v1/github/prs/comments/{id}", http.StatusNoContent, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		commentID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid comment UUID")
		}
		return nil, s.prWorkbenchStore().DeleteComment(r.Context(), ws, u.ID, commentID)
	})

	// 8. Promote / Dismiss AI pre-review suggestion.
	handle("POST /api/v1/github/prs/comments/{id}/promote", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		commentID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid comment UUID")
		}
		var body struct {
			Body string `json:"body"`
		}
		if err := decodeWorkbenchJSON(r, &body, true); err != nil {
			return nil, err
		}
		return s.prWorkbenchStore().PromoteSuggestion(r.Context(), ws, u.ID, commentID, body.Body)
	})

	handle("POST /api/v1/github/prs/comments/{id}/dismiss", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		commentID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid comment UUID")
		}
		return s.prWorkbenchStore().DismissSuggestion(r.Context(), ws, u.ID, commentID)
	})

	// 9. Human-gated review submission to GitHub.
	handle("POST /api/v1/github/prs/reviews/{id}/submit", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		reviewID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid review UUID")
		}
		var body struct {
			Event    string `json:"event"`
			Body     string `json:"body"`
			CommitID string `json:"commit_id"`
		}
		if err := decodeWorkbenchJSON(r, &body, true); err != nil {
			return nil, err
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		st := s.prWorkbenchStore()
		rev, priorStatus, comments, err := st.ClaimReviewForSubmit(r.Context(), ws, u.ID, reviewID)
		if err != nil {
			return nil, err
		}
		completed := false
		defer func() {
			if !completed {
				revertCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
				defer cancel()
				_ = st.RevertReviewSubmit(revertCtx, rev.ID, priorStatus)
			}
		}()

		event := strings.TrimSpace(body.Event)
		if event == "" {
			event = rev.DraftEvent
		}
		reviewBody := body.Body
		if reviewBody == "" {
			reviewBody = rev.DraftBody
		}
		commitID := strings.TrimSpace(body.CommitID)
		if commitID == "" {
			commitID = rev.HeadSHA
		}

		var ghComments []githubpr.SubmitReviewComment
		var submittedIDs []uuid.UUID
		for _, c := range comments {
			if c.Status != "draft" && c.Status != "promoted" {
				continue
			}
			ghComments = append(ghComments, githubpr.SubmitReviewComment{
				Path:      c.Path,
				Line:      c.Line,
				Side:      c.Side,
				StartLine: c.StartLine,
				Body:      c.Body,
			})
			submittedIDs = append(submittedIDs, c.ID)
		}

		submitted, err := s.githubPRService().SubmitPRReview(r.Context(), token, rev.RepoOwner, rev.RepoName, rev.PRNumber, githubpr.SubmitReviewInput{
			Event:    event,
			Body:     reviewBody,
			CommitID: commitID,
			Comments: ghComments,
		})
		if err != nil {
			return nil, err
		}
		completed = true
		markCtx, markCancel := context.WithTimeout(context.WithoutCancel(r.Context()), 10*time.Second)
		defer markCancel()
		updated, err := st.MarkReviewSubmitted(markCtx, rev.ID, submittedIDs)
		if err != nil {
			return nil, err
		}
		return map[string]any{
			"review":             updated,
			"github_review":      submitted,
			"submitted_comments": len(submittedIDs),
		}, nil
	})

	// 10. Reject a draft or pending_approval review.
	handle("POST /api/v1/github/prs/reviews/{id}/reject", http.StatusOK, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		reviewID, err := uuid.Parse(strings.TrimSpace(r.PathValue("id")))
		if err != nil {
			return nil, apperr.Invalid("id", "invalid review UUID")
		}
		return s.prWorkbenchStore().RejectReview(r.Context(), ws, u.ID, reviewID)
	})

	// 11. Reply to & resolve GitHub review threads.
	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/reply", http.StatusCreated, func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			InReplyToID int64  `json:"in_reply_to_id"`
			Body        string `json:"body"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		if body.InReplyToID <= 0 || strings.TrimSpace(body.Body) == "" {
			return nil, apperr.Invalid("body", "in_reply_to_id and body are required")
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		return s.githubPRService().ReplyToReviewComment(r.Context(), token, owner, repo, number, body.InReplyToID, body.Body)
	})

	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/threads/resolve", http.StatusOK, func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		if _, _, _, err := parsePRPathParams(r); err != nil {
			return nil, err
		}
		var body struct {
			ThreadNodeID string `json:"thread_node_id"`
			Resolved     bool   `json:"resolved"`
		}
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		if strings.TrimSpace(body.ThreadNodeID) == "" {
			return nil, apperr.Invalid("thread_node_id", "required")
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		if err := s.githubPRService().ResolveReviewThread(r.Context(), token, body.ThreadNodeID, body.Resolved); err != nil {
			return nil, err
		}
		return map[string]any{"thread_node_id": body.ThreadNodeID, "resolved": body.Resolved}, nil
	})

	// 11b. Merge the pull request at the head commit the person reviewed.
	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/merge", http.StatusOK, func(r *http.Request) (any, error) {
		_, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body githubpr.MergeInput
		if err := decodeWorkbenchJSON(r, &body, false); err != nil {
			return nil, err
		}
		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		return s.githubPRService().MergePR(r.Context(), token, owner, repo, number, body)
	})

	// 12. Closed-loop Fix-CI / Address-Review endpoint.
	handle("POST /api/v1/github/prs/{owner}/{repo}/{number}/fix-loop", http.StatusCreated, func(r *http.Request) (any, error) {
		u, _, ws := me(r.Context())
		owner, repo, number, err := parsePRPathParams(r)
		if err != nil {
			return nil, err
		}
		var body struct {
			Mode              string `json:"mode"` // all | ci | review
			ExtraInstructions string `json:"extra_instructions"`
		}
		if err := decodeWorkbenchJSON(r, &body, true); err != nil {
			return nil, err
		}
		mode := strings.ToLower(strings.TrimSpace(body.Mode))
		if mode == "" {
			mode = "all"
		}
		if mode != "all" && mode != "ci" && mode != "review" {
			return nil, apperr.Invalid("mode", "must be all, ci, or review")
		}

		token, err := s.requireGitHubToken(r.Context(), ws)
		if err != nil {
			return nil, err
		}
		gh := s.githubPRService()
		detail, err := gh.GetPRDetail(r.Context(), token, owner, repo, number)
		if err != nil {
			return nil, err
		}

		var failingChecks []githubpr.PRCheckRun
		checkLogs := map[int64]string{}
		if mode == "all" || mode == "ci" {
			for _, cr := range detail.CheckRuns {
				if cr.Status == "completed" && isPRCheckFailure(cr.Conclusion) {
					failingChecks = append(failingChecks, cr)
					if len(checkLogs) < 3 {
						if logRes, lerr := gh.GetCheckRunLog(r.Context(), token, owner, repo, cr.ID); lerr == nil && strings.TrimSpace(logRes.Log) != "" {
							snippet := logRes.Log
							if len(snippet) > 4000 {
								snippet = snippet[len(snippet)-4000:]
							}
							checkLogs[cr.ID] = snippet
						}
					}
				}
			}
		}

		var unresolvedThreads []githubpr.PRReviewThreadItem
		if mode == "all" || mode == "review" {
			for _, th := range detail.Threads {
				if !th.Resolved && len(th.Comments) > 0 {
					unresolvedThreads = append(unresolvedThreads, th)
				}
			}
		}

		prompt := buildWorkbenchFixLoopPrompt(detail, mode, failingChecks, checkLogs, unresolvedThreads, body.ExtraInstructions)
		linked := s.findLinkedPushRequest(r.Context(), ws, u.ID, owner, repo, number)

		var chatID uuid.UUID
		var messageID *uuid.UUID
		var linkedID *uuid.UUID

		if linked != nil {
			linkedID = &linked.ID
			if msg, perr := s.Runs.PostChatMessage(r.Context(), ws, u.ID, linked.ChatID, runs.ChatMessageInput{Body: prompt}); perr == nil {
				chatID = linked.ChatID
				messageID = &msg.ID
			}
		}
		if chatID == uuid.Nil {
			title := fmt.Sprintf("Fix PR #%d: %s", number, detail.Title)
			if len([]rune(title)) > 180 {
				title = string([]rune(title)[:179]) + "…"
			}
			chat, serr := s.Runs.StartChat(r.Context(), ws, u.ID, runs.ChatInput{
				Title:   title,
				RepoURL: fmt.Sprintf("https://github.com/%s/%s.git", owner, repo),
				Message: &runs.ChatMessageInput{Body: prompt},
			})
			if serr != nil {
				return nil, serr
			}
			chatID = chat.ID
		}

		return map[string]any{
			"chat_id":                chatID,
			"message_id":             messageID,
			"linked_push_request_id": linkedID,
			"repository":             detail.Repository,
			"pr_number":              detail.Number,
			"branch":                 detail.HeadRef,
			"failing_checks":         len(failingChecks),
			"unresolved_threads":     len(unresolvedThreads),
		}, nil
	})
}

func parsePRPathParams(r *http.Request) (owner, repo string, number int, err error) {
	owner = strings.TrimSpace(r.PathValue("owner"))
	repo = strings.TrimSpace(r.PathValue("repo"))
	numStr := strings.TrimSpace(r.PathValue("number"))
	number, err = strconv.Atoi(numStr)
	if owner == "" || repo == "" || err != nil || number <= 0 {
		return "", "", 0, apperr.Invalid("pull_request", "valid owner, repo, and positive PR number are required")
	}
	return owner, repo, number, nil
}

func decodeWorkbenchJSON(r *http.Request, dst any, optional bool) error {
	if r.Body == nil {
		if optional {
			return nil
		}
		return apperr.Invalid("body", "JSON body is required")
	}
	raw, err := io.ReadAll(io.LimitReader(r.Body, 1<<20))
	if err != nil {
		return err
	}
	if len(strings.TrimSpace(string(raw))) == 0 {
		if optional {
			return nil
		}
		return apperr.Invalid("body", "JSON body is required")
	}
	if err := json.Unmarshal(raw, dst); err != nil {
		return apperr.Invalid("body", "invalid JSON: %s", err.Error())
	}
	return nil
}

type linkedPushRequestSummary struct {
	ID      uuid.UUID `json:"id"`
	ChatID  uuid.UUID `json:"chat_id"`
	Branch  string    `json:"branch"`
	RepoURL string    `json:"repo_url"`
	State   string    `json:"state"`
	PRURL   string    `json:"pr_url"`
}

func (s *Server) linkedPushRequestsByPRURL(ctx context.Context, ws, userID uuid.UUID) map[string]uuid.UUID {
	out := map[string]uuid.UUID{}
	if s.Pool == nil {
		return out
	}
	rows, err := s.Pool.Query(ctx, `
		SELECT id, pr_url
		FROM push_requests
		WHERE workspace_id = $1 AND user_id = $2 AND pr_url IS NOT NULL AND pr_url <> ''
		ORDER BY created_at DESC`, ws, userID)
	if err != nil {
		return out
	}
	defer rows.Close()
	for rows.Next() {
		var id uuid.UUID
		var prURL string
		if rows.Scan(&id, &prURL) == nil {
			key := strings.ToLower(strings.TrimSpace(prURL))
			if _, exists := out[key]; !exists {
				out[key] = id
			}
		}
	}
	return out
}

func (s *Server) findLinkedPushRequest(ctx context.Context, ws, userID uuid.UUID, owner, repo string, number int) *linkedPushRequestSummary {
	if s.Pool == nil {
		return nil
	}
	prURL := fmt.Sprintf("https://github.com/%s/%s/pull/%d", owner, repo, number)
	var out linkedPushRequestSummary
	err := s.Pool.QueryRow(ctx, `
		SELECT id, chat_id, branch, repo_url, state, COALESCE(pr_url, '')
		FROM push_requests
		WHERE workspace_id = $1 AND user_id = $2 AND lower(pr_url) = lower($3)
		ORDER BY created_at DESC
		LIMIT 1`, ws, userID, prURL).Scan(&out.ID, &out.ChatID, &out.Branch, &out.RepoURL, &out.State, &out.PRURL)
	if err != nil {
		return nil
	}
	return &out
}

func isPRCheckFailure(conclusion string) bool {
	switch strings.ToLower(strings.TrimSpace(conclusion)) {
	case "failure", "timed_out", "action_required", "startup_failure":
		return true
	default:
		return false
	}
}

func buildWorkbenchFixLoopPrompt(
	detail githubpr.PRDetail,
	mode string,
	failingChecks []githubpr.PRCheckRun,
	checkLogs map[int64]string,
	unresolvedThreads []githubpr.PRReviewThreadItem,
	extra string,
) string {
	var b strings.Builder
	fmt.Fprintf(&b, "Work on pull request %s (`%s#%d`: %s).\n", detail.URL, detail.Repository, detail.Number, detail.Title)
	if detail.HeadRef != "" {
		fmt.Fprintf(&b, "Check out and commit onto existing branch `%s` (base `%s`; run `git fetch origin` first so you include the latest commits).\n\n", detail.HeadRef, detail.BaseRef)
	}

	if len(failingChecks) > 0 {
		fmt.Fprintf(&b, "## Failing CI Checks (%d)\n\n", len(failingChecks))
		for i, cr := range failingChecks {
			fmt.Fprintf(&b, "%d. **%s** (%s)", i+1, cr.Name, cr.Conclusion)
			if cr.Title != "" {
				b.WriteString(" — " + cr.Title)
			}
			b.WriteByte('\n')
			if cr.Summary != "" {
				b.WriteString("   " + strings.ReplaceAll(cr.Summary, "\n", "\n   ") + "\n")
			}
			if snippet, ok := checkLogs[cr.ID]; ok {
				b.WriteString("```text\n" + snippet + "\n```\n")
			}
		}
		b.WriteByte('\n')
	}

	if len(unresolvedThreads) > 0 {
		fmt.Fprintf(&b, "## Unresolved Review Threads (%d)\n\n", len(unresolvedThreads))
		for i, th := range unresolvedThreads {
			loc := th.Path
			if th.Line > 0 {
				loc = fmt.Sprintf("%s:%d", th.Path, th.Line)
			}
			fmt.Fprintf(&b, "### %d. `%s`\n", i+1, loc)
			for _, c := range th.Comments {
				fmt.Fprintf(&b, "- **@%s**: %s\n", c.AuthorLogin, strings.TrimSpace(c.Body))
			}
			b.WriteByte('\n')
		}
	}

	if len(failingChecks) == 0 && len(unresolvedThreads) == 0 {
		fmt.Fprintf(&b, "Requested fix mode: `%s`. Inspect the PR branch `%s`, verify tests and lint pass, and address any remaining issues.\n\n", mode, detail.HeadRef)
	}

	if strings.TrimSpace(extra) != "" {
		b.WriteString("## Additional Instructions\n\n")
		b.WriteString(strings.TrimSpace(extra) + "\n\n")
	}

	b.WriteString("After fixing the issues and running the relevant test suite:\n")
	if detail.HeadRef != "" {
		fmt.Fprintf(&b, "1. Commit your changes on `%s` and call `request_push` targeting that branch so the PR updates.\n", detail.HeadRef)
	} else {
		b.WriteString("1. Commit your changes on the PR branch and call `request_push` so the PR updates.\n")
	}
	b.WriteString("2. If you addressed review threads, stage draft replies with `draft_pr_thread_reply` so the person can review and send them.\n")
	return b.String()
}
