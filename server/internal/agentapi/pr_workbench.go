package agentapi

import (
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

func prWorkbenchGitHubToken(ctx context.Context, d Deps, ws uuid.UUID) (string, error) {
	if d.GitHubToken != nil {
		token, err := d.GitHubToken(ctx, ws)
		if err != nil {
			return "", err
		}
		if token = strings.TrimSpace(token); token != "" {
			return token, nil
		}
		return "", apperr.Conflict("no GitHub token: ask the person to add git:pat in Settings → Connections & secrets")
	}
	if d.Runs == nil || d.Runs.Secrets == nil {
		return "", apperr.Conflict("GitHub token is not configured in this workspace")
	}
	token, err := d.Runs.Secrets.Reveal(ctx, ws, "git:pat")
	if err != nil {
		if errors.Is(err, apperr.ErrNotFound) || errors.Is(err, secrets.ErrNoKey) {
			return "", apperr.Conflict("no GitHub token: ask the person to add git:pat in Settings → Connections & secrets")
		}
		return "", err
	}
	token = strings.TrimSpace(token)
	if token == "" {
		return "", apperr.Conflict("no GitHub token: ask the person to add git:pat in Settings → Connections & secrets")
	}
	return token, nil
}

func prWorkbenchStore(d Deps) (*githubpr.WorkbenchStore, error) {
	if d.Runs == nil || d.Runs.Pool == nil {
		return nil, apperr.Conflict("PR workbench storage is unavailable")
	}
	return &githubpr.WorkbenchStore{Pool: d.Runs.Pool}, nil
}

// ---- get_pr_diff ----

type GetPRDiffIn struct {
	Owner         string `json:"owner" jsonschema:"GitHub repository owner (user or org)"`
	Repo          string `json:"repo" jsonschema:"GitHub repository name"`
	Number        int    `json:"number" jsonschema:"Pull request number"`
	MaxPatchChars int    `json:"max_patch_chars,omitempty" jsonschema:"Optional max characters per file patch (default 12000)"`
}

func getPRDiffTool(ctx context.Context, d Deps, c agents.Caller, in GetPRDiffIn) (any, error) {
	if _, err := personChatScope(ctx, d, c, "get_pr_diff"); err != nil {
		return nil, err
	}
	owner := strings.TrimSpace(in.Owner)
	repo := strings.TrimSpace(in.Repo)
	if owner == "" || repo == "" || in.Number <= 0 {
		return nil, apperr.Invalid("pull_request", "owner, repo, and positive number are required")
	}
	token, err := prWorkbenchGitHubToken(ctx, d, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	gh := d.GitHubPR
	if gh == nil {
		gh = &githubpr.Service{}
	}
	detail, err := gh.GetPRDetail(ctx, token, owner, repo, in.Number)
	if err != nil {
		return nil, err
	}
	maxPatch := in.MaxPatchChars
	if maxPatch <= 0 || maxPatch > 40000 {
		maxPatch = 12000
	}
	files := make([]githubpr.PRFile, len(detail.Files))
	for i, f := range detail.Files {
		if len(f.Patch) > maxPatch {
			f.Patch = f.Patch[:maxPatch] + "\n... [patch truncated]"
		}
		files[i] = f
	}
	return map[string]any{
		"repository":    detail.Repository,
		"number":        detail.Number,
		"title":         detail.Title,
		"body":          detail.Body,
		"url":           detail.URL,
		"state":         detail.State,
		"draft":         detail.Draft,
		"author":        detail.AuthorLogin,
		"head_ref":      detail.HeadRef,
		"head_sha":      detail.HeadSHA,
		"base_ref":      detail.BaseRef,
		"base_sha":      detail.BaseSHA,
		"additions":     detail.Additions,
		"deletions":     detail.Deletions,
		"changed_files": detail.ChangedFiles,
		"commits":       detail.Commits,
		"files":         files,
		"threads":       detail.Threads,
	}, nil
}

// ---- get_pr_review_guide ----

type GetPRReviewGuideIn struct {
	Owner    string `json:"owner" jsonschema:"GitHub repository owner (user or org)"`
	Repo     string `json:"repo" jsonschema:"GitHub repository name"`
	Number   int    `json:"number" jsonschema:"Pull request number"`
	MaxStops int    `json:"max_stops,omitempty" jsonschema:"Optional cap on the hunks returned, riskiest first (default 25, at most 100)"`
}

func getPRReviewGuideTool(ctx context.Context, d Deps, c agents.Caller, in GetPRReviewGuideIn) (any, error) {
	scope, err := personChatScope(ctx, d, c, "get_pr_review_guide")
	if err != nil {
		return nil, err
	}
	owner := strings.TrimSpace(in.Owner)
	repo := strings.TrimSpace(in.Repo)
	if owner == "" || repo == "" || in.Number <= 0 {
		return nil, apperr.Invalid("pull_request", "owner, repo, and positive number are required")
	}
	token, err := prWorkbenchGitHubToken(ctx, d, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	gh := d.GitHubPR
	if gh == nil {
		gh = &githubpr.Service{}
	}
	detail, err := gh.GetPRDetail(ctx, token, owner, repo, in.Number)
	if err != nil {
		return nil, err
	}
	st, err := prWorkbenchStore(d)
	if err != nil {
		return nil, err
	}
	active, err := st.GetActiveReview(ctx, c.Agent.WorkspaceID, scope.UserID, owner, repo, in.Number)
	if err != nil {
		return nil, err
	}
	views, err := st.ListFileViews(ctx, c.Agent.WorkspaceID, scope.UserID, owner, repo, in.Number)
	if err != nil {
		return nil, err
	}
	guide := githubpr.BuildReviewGuide(detail, active.Comments, views)
	maxStops := in.MaxStops
	if maxStops <= 0 {
		maxStops = 25
	}
	if maxStops > 100 {
		maxStops = 100
	}
	omitted := 0
	if len(guide.Stops) > maxStops {
		omitted = len(guide.Stops) - maxStops
		guide.Stops = guide.Stops[:maxStops]
	}
	return map[string]any{
		"repository":    detail.Repository,
		"number":        detail.Number,
		"title":         detail.Title,
		"url":           detail.URL,
		"guide":         guide,
		"stops_omitted": omitted,
	}, nil
}

// ---- list_pr_checks ----

type ListPRChecksIn struct {
	Owner              string `json:"owner" jsonschema:"GitHub repository owner (user or org)"`
	Repo               string `json:"repo" jsonschema:"GitHub repository name"`
	Number             int    `json:"number" jsonschema:"Pull request number"`
	CheckRunID         int64  `json:"check_run_id,omitempty" jsonschema:"Optional specific check run ID to fetch full sanitized log for"`
	IncludeFailingLogs bool   `json:"include_failing_logs,omitempty" jsonschema:"When true, fetch sanitized log snippets for up to 3 failing check runs"`
}

func listPRChecksTool(ctx context.Context, d Deps, c agents.Caller, in ListPRChecksIn) (any, error) {
	if _, err := personChatScope(ctx, d, c, "list_pr_checks"); err != nil {
		return nil, err
	}
	owner := strings.TrimSpace(in.Owner)
	repo := strings.TrimSpace(in.Repo)
	if owner == "" || repo == "" || in.Number <= 0 {
		return nil, apperr.Invalid("pull_request", "owner, repo, and positive number are required")
	}
	token, err := prWorkbenchGitHubToken(ctx, d, c.Agent.WorkspaceID)
	if err != nil {
		return nil, err
	}
	gh := d.GitHubPR
	if gh == nil {
		gh = &githubpr.Service{}
	}
	detail, err := gh.GetPRDetail(ctx, token, owner, repo, in.Number)
	if err != nil {
		return nil, err
	}

	logs := []githubpr.CheckRunLog{}
	if in.CheckRunID > 0 {
		if l, lerr := gh.GetCheckRunLog(ctx, token, owner, repo, in.CheckRunID); lerr == nil {
			logs = append(logs, l)
		}
	} else if in.IncludeFailingLogs {
		for _, cr := range detail.CheckRuns {
			if len(logs) >= 3 {
				break
			}
			conc := strings.ToLower(strings.TrimSpace(cr.Conclusion))
			if cr.Status == "completed" && (conc == "failure" || conc == "timed_out" || conc == "action_required" || conc == "startup_failure") {
				if l, lerr := gh.GetCheckRunLog(ctx, token, owner, repo, cr.ID); lerr == nil {
					if len(l.Log) > 6000 {
						l.Log = l.Log[len(l.Log)-6000:]
						l.Truncated = true
					}
					logs = append(logs, l)
				}
			}
		}
	}

	return map[string]any{
		"repository":      detail.Repository,
		"number":          detail.Number,
		"state":           detail.State,
		"head_sha":        detail.HeadSHA,
		"ci":              detail.CI,
		"check_runs":      detail.CheckRuns,
		"statuses":        detail.Statuses,
		"mergeable":       detail.Mergeable,
		"mergeable_state": detail.MergeableState,
		"merge_methods":   detail.MergeMethods,
		"logs":            logs,
	}, nil
}

// ---- propose_pr_review ----

type ProposePRReviewCommentIn struct {
	Path      string `json:"path" jsonschema:"Repository-relative file path"`
	Line      int    `json:"line" jsonschema:"1-based line number in the diff"`
	Side      string `json:"side,omitempty" jsonschema:"RIGHT (default, added/head side) or LEFT (deleted/base side)"`
	StartLine *int   `json:"start_line,omitempty" jsonschema:"Optional start line for a multi-line comment"`
	Body      string `json:"body" jsonschema:"Inline review comment in Markdown"`
	Angle     string `json:"angle,omitempty" jsonschema:"Optional review angle: correctness, security, migrations_perf, or tests"`
	Severity  string `json:"severity,omitempty" jsonschema:"Optional severity: blocker, warning, suggestion, or nit"`
}

type ProposePRReviewIn struct {
	Owner    string                     `json:"owner" jsonschema:"GitHub repository owner (user or org)"`
	Repo     string                     `json:"repo" jsonschema:"GitHub repository name"`
	Number   int                        `json:"number" jsonschema:"Pull request number"`
	Event    string                     `json:"event" jsonschema:"Proposed review verdict: COMMENT, APPROVE, or REQUEST_CHANGES"`
	Body     string                     `json:"body" jsonschema:"Top-level review summary in Markdown"`
	Comments []ProposePRReviewCommentIn `json:"comments,omitempty" jsonschema:"Optional inline diff comments"`
}

// proposePRReviewTool stages an approval-gated review in Vesper's PR Workbench.
// Personas NEVER submit reviews directly to GitHub without human approval.
func proposePRReviewTool(ctx context.Context, d Deps, c agents.Caller, in ProposePRReviewIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "propose_pr_review")
	if err != nil {
		return nil, err
	}
	owner := strings.TrimSpace(in.Owner)
	repo := strings.TrimSpace(in.Repo)
	if owner == "" || repo == "" || in.Number <= 0 {
		return nil, apperr.Invalid("pull_request", "owner, repo, and positive number are required")
	}
	st, err := prWorkbenchStore(d)
	if err != nil {
		return nil, err
	}

	prURL := fmt.Sprintf("https://github.com/%s/%s/pull/%d", owner, repo, in.Number)
	var headSHA, baseSHA, title string
	if token, terr := prWorkbenchGitHubToken(ctx, d, c.Agent.WorkspaceID); terr == nil && token != "" {
		if detail, derr := (&githubpr.Service{}).GetPRDetail(ctx, token, owner, repo, in.Number); derr == nil {
			headSHA = detail.HeadSHA
			baseSHA = detail.BaseSHA
			title = detail.Title
			if detail.URL != "" {
				prURL = detail.URL
			}
		}
	}

	comments := make([]githubpr.AddCommentInput, 0, len(in.Comments))
	for _, cm := range in.Comments {
		comments = append(comments, githubpr.AddCommentInput{
			Path:      cm.Path,
			Line:      cm.Line,
			Side:      cm.Side,
			StartLine: cm.StartLine,
			Body:      cm.Body,
			Source:    "persona",
			Angle:     cm.Angle,
			Severity:  cm.Severity,
			Status:    "draft",
		})
	}

	sessionID := s.ChatID
	rev, savedComments, err := st.ProposeReview(ctx, c.Agent.WorkspaceID, s.UserID, githubpr.ProposeReviewInput{
		SessionID:  &sessionID,
		PersonaID:  s.PersonaID,
		RepoOwner:  owner,
		RepoName:   repo,
		PRNumber:   in.Number,
		PRURL:      prURL,
		Title:      title,
		HeadSHA:    headSHA,
		BaseSHA:    baseSHA,
		DraftEvent: in.Event,
		DraftBody:  in.Body,
		Comments:   comments,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"proposed":        true,
		"status":          rev.Status,
		"review":          rev,
		"comments":        savedComments,
		"workbench_path":  fmt.Sprintf("/prs/%s/%s/%d", owner, repo, in.Number),
		"tell_the_person": "Staged as a pending-approval review in Vesper's PR Workbench. Nothing has been submitted to GitHub; the person must review and approve it first.",
	}, nil
}

// ---- draft_pr_thread_reply ----

type DraftPRThreadReplyIn struct {
	Owner       string `json:"owner" jsonschema:"GitHub repository owner (user or org)"`
	Repo        string `json:"repo" jsonschema:"GitHub repository name"`
	Number      int    `json:"number" jsonschema:"Pull request number"`
	Path        string `json:"path" jsonschema:"Repository-relative file path of the review thread"`
	Line        int    `json:"line" jsonschema:"1-based line number of the review thread"`
	Side        string `json:"side,omitempty" jsonschema:"RIGHT (default) or LEFT"`
	InReplyToID int64  `json:"in_reply_to_id,omitempty" jsonschema:"Optional GitHub review comment ID being replied to"`
	Body        string `json:"body" jsonschema:"Draft reply text in Markdown"`
}

// draftPRThreadReplyTool stages a draft thread reply comment in Vesper's PR Workbench
// for human review and approval. Never posts directly to GitHub.
func draftPRThreadReplyTool(ctx context.Context, d Deps, c agents.Caller, in DraftPRThreadReplyIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "draft_pr_thread_reply")
	if err != nil {
		return nil, err
	}
	owner := strings.TrimSpace(in.Owner)
	repo := strings.TrimSpace(in.Repo)
	body := strings.TrimSpace(in.Body)
	if owner == "" || repo == "" || in.Number <= 0 {
		return nil, apperr.Invalid("pull_request", "owner, repo, and positive number are required")
	}
	if strings.TrimSpace(in.Path) == "" || in.Line < 1 || body == "" {
		return nil, apperr.Invalid("reply", "path, line (>= 1), and body are required")
	}
	st, err := prWorkbenchStore(d)
	if err != nil {
		return nil, err
	}
	draft, err := st.UpsertDraftReview(ctx, c.Agent.WorkspaceID, s.UserID, githubpr.DraftReviewInput{
		RepoOwner:  owner,
		RepoName:   repo,
		PRNumber:   in.Number,
		PRURL:      fmt.Sprintf("https://github.com/%s/%s/pull/%d", owner, repo, in.Number),
		DraftEvent: "COMMENT",
	})
	if err != nil {
		return nil, err
	}
	if in.InReplyToID > 0 {
		body = fmt.Sprintf("_(Draft reply to comment #%d)_\n\n%s", in.InReplyToID, body)
	}
	comment, err := st.AddComment(ctx, c.Agent.WorkspaceID, s.UserID, draft.ID, githubpr.AddCommentInput{
		Path:   in.Path,
		Line:   in.Line,
		Side:   in.Side,
		Body:   body,
		Source: "persona",
		Status: "suggested",
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"staged":          true,
		"review_id":       draft.ID,
		"comment":         comment,
		"workbench_path":  fmt.Sprintf("/prs/%s/%s/%d", owner, repo, in.Number),
		"tell_the_person": "Draft reply staged in Vesper's PR Workbench for your approval; nothing was posted to GitHub.",
	}, nil
}
