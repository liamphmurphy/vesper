package githubpr

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// PRCommitStatus is one legacy commit status on the PR head commit. Services that
// don't use check runs (Vercel, CircleCI, Buildkite, …) report CI this way.
type PRCommitStatus struct {
	Context     string     `json:"context"`
	State       string     `json:"state"` // pending | success | failure | error
	Description string     `json:"description,omitempty"`
	TargetURL   string     `json:"target_url,omitempty"`
	UpdatedAt   *time.Time `json:"updated_at,omitempty"`
}

// CI states shared with the queue's ci_state.
const (
	CIStatePassing = "passing"
	CIStateFailing = "failing"
	CIStatePending = "pending"
	CIStateNone    = "none"
)

// PRCISummary rolls the head commit's check runs and commit statuses up into one state.
type PRCISummary struct {
	State   string `json:"state"`
	Total   int    `json:"total"`
	Passing int    `json:"passing"`
	Failing int    `json:"failing"`
	Pending int    `json:"pending"`
	Skipped int    `json:"skipped"`
}

// SummarizeCI rolls check runs and commit statuses up the way GitHub's status
// check rollup does: anything failing fails it, else anything unfinished keeps it
// pending. Cancelled runs count as failing, as they do on GitHub.
func SummarizeCI(checkRuns []PRCheckRun, statuses []PRCommitStatus) PRCISummary {
	var sum PRCISummary
	for _, cr := range checkRuns {
		sum.Total++
		if !strings.EqualFold(strings.TrimSpace(cr.Status), "completed") {
			sum.Pending++
			continue
		}
		switch strings.ToLower(strings.TrimSpace(cr.Conclusion)) {
		case "success":
			sum.Passing++
		case "skipped", "neutral", "stale":
			sum.Skipped++
		case "failure", "timed_out", "action_required", "startup_failure", "cancelled":
			sum.Failing++
		default:
			// A completed run with no conclusion yet is still settling.
			sum.Pending++
		}
	}
	for _, st := range statuses {
		sum.Total++
		switch strings.ToLower(strings.TrimSpace(st.State)) {
		case "success":
			sum.Passing++
		case "failure", "error":
			sum.Failing++
		default:
			sum.Pending++
		}
	}
	switch {
	case sum.Failing > 0:
		sum.State = CIStateFailing
	case sum.Pending > 0:
		sum.State = CIStatePending
	case sum.Total > 0:
		sum.State = CIStatePassing
	default:
		sum.State = CIStateNone
	}
	return sum
}

// Merge methods GitHub accepts.
const (
	MergeMethodMerge  = "merge"
	MergeMethodSquash = "squash"
	MergeMethodRebase = "rebase"
)

// fetchCommitStatuses reads the combined status for a commit: GitHub keeps only
// the latest status per context there.
func (s *Service) fetchCommitStatuses(ctx context.Context, token, owner, repo, sha string) ([]PRCommitStatus, error) {
	path := fmt.Sprintf("/repos/%s/%s/commits/%s/status?per_page=100", url.PathEscape(owner), url.PathEscape(repo), url.PathEscape(sha))
	_, raw, err := s.restRequest(ctx, http.MethodGet, path, token, nil)
	if err != nil {
		return nil, err
	}
	var parsed struct {
		Statuses []PRCommitStatus `json:"statuses"`
	}
	if err := json.Unmarshal(raw, &parsed); err != nil {
		return nil, fmt.Errorf("decode commit statuses: %w", err)
	}
	if parsed.Statuses == nil {
		parsed.Statuses = []PRCommitStatus{}
	}
	return parsed.Statuses, nil
}

// repoMergeSettings is what the repository allows and whether the token can merge into it.
type repoMergeSettings struct {
	methods  []string
	canMerge *bool
}

func (s *Service) fetchRepoMergeSettings(ctx context.Context, token, owner, repo string) (repoMergeSettings, error) {
	path := fmt.Sprintf("/repos/%s/%s", url.PathEscape(owner), url.PathEscape(repo))
	_, raw, err := s.restRequest(ctx, http.MethodGet, path, token, nil)
	if err != nil {
		return repoMergeSettings{}, err
	}
	// GitHub leaves the allow_* fields out for tokens that can't administer the
	// repository, so a missing field means "not known to be off".
	var parsed struct {
		AllowMergeCommit *bool `json:"allow_merge_commit"`
		AllowSquashMerge *bool `json:"allow_squash_merge"`
		AllowRebaseMerge *bool `json:"allow_rebase_merge"`
		Permissions      *struct {
			Push     bool `json:"push"`
			Maintain bool `json:"maintain"`
			Admin    bool `json:"admin"`
		} `json:"permissions"`
	}
	if err := json.Unmarshal(raw, &parsed); err != nil {
		return repoMergeSettings{}, fmt.Errorf("decode repository: %w", err)
	}
	out := repoMergeSettings{methods: []string{}}
	allowed := func(v *bool) bool { return v == nil || *v }
	if allowed(parsed.AllowSquashMerge) {
		out.methods = append(out.methods, MergeMethodSquash)
	}
	if allowed(parsed.AllowMergeCommit) {
		out.methods = append(out.methods, MergeMethodMerge)
	}
	if allowed(parsed.AllowRebaseMerge) {
		out.methods = append(out.methods, MergeMethodRebase)
	}
	if parsed.Permissions != nil {
		can := parsed.Permissions.Push || parsed.Permissions.Maintain || parsed.Permissions.Admin
		out.canMerge = &can
	}
	return out, nil
}

// MergeInput is the payload for MergePR.
type MergeInput struct {
	Method string `json:"method"`
	// ExpectedHeadSHA is the head commit the person reviewed. GitHub refuses the
	// merge if the branch has moved since, so nobody merges commits they haven't seen.
	ExpectedHeadSHA string `json:"expected_head_sha"`
	CommitTitle     string `json:"commit_title,omitempty"`
	CommitMessage   string `json:"commit_message,omitempty"`
}

// MergeResult is GitHub's answer to a merge.
type MergeResult struct {
	Merged  bool   `json:"merged"`
	SHA     string `json:"sha"`
	Message string `json:"message"`
	Method  string `json:"method"`
}

// MergePR merges a pull request on GitHub at the head commit the caller expects.
func (s *Service) MergePR(ctx context.Context, token, owner, repo string, number int, in MergeInput) (MergeResult, error) {
	method := strings.ToLower(strings.TrimSpace(in.Method))
	switch method {
	case MergeMethodMerge, MergeMethodSquash, MergeMethodRebase:
	default:
		return MergeResult{}, apperr.Invalid("method", "must be merge, squash or rebase")
	}
	sha := strings.TrimSpace(in.ExpectedHeadSHA)
	if sha == "" {
		return MergeResult{}, apperr.Invalid("expected_head_sha", "is required: the head commit you reviewed")
	}
	payload := map[string]any{"merge_method": method, "sha": sha}
	if title := strings.TrimSpace(in.CommitTitle); title != "" {
		payload["commit_title"] = title
	}
	if msg := strings.TrimSpace(in.CommitMessage); msg != "" {
		payload["commit_message"] = msg
	}

	path := fmt.Sprintf("/repos/%s/%s/pulls/%d/merge", url.PathEscape(owner), url.PathEscape(repo), number)
	status, raw, err := s.restRequest(ctx, http.MethodPut, path, token, payload)
	if err != nil {
		switch status {
		// 405: not mergeable (conflicts, failing required checks, missing reviews).
		// 409: the head moved past expected_head_sha.
		// 422: the method isn't allowed on this repository.
		case http.StatusMethodNotAllowed, http.StatusConflict, http.StatusUnprocessableEntity:
			return MergeResult{}, apperr.Conflict("%s", err.Error())
		}
		return MergeResult{}, err
	}
	var out MergeResult
	if err := json.Unmarshal(raw, &out); err != nil {
		return MergeResult{}, fmt.Errorf("decode merge result: %w", err)
	}
	out.Method = method
	return out, nil
}
