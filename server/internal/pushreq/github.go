// Package pushreq ships a branch a persona asked to push from a coding chat,
// once the person approves it (or always allows the repository). The runner
// has already pushed the reviewed commit to a staging branch, so shipping is
// only GitHub API calls: point the branch at that commit, open the pull
// request (or find the one already open), and drop the staging branch. No
// workspace, no persona and no git are involved, which is what lets a card
// be approved after the chat's workspace was cleaned up.
package pushreq

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// DefaultBaseURL is GitHub's REST API.
const DefaultBaseURL = "https://api.github.com"

// GitHub is the slice of the REST API shipping needs. BaseURL and HTTP are
// replaceable for tests.
type GitHub struct {
	BaseURL string
	HTTP    *http.Client
	Token   string
}

// ErrNotFound is GitHub's 404.
var ErrNotFound = errors.New("pushreq: not found on GitHub")

// APIError is any other error response.
type APIError struct {
	Status  int
	Message string
}

func (e *APIError) Error() string { return fmt.Sprintf("GitHub answered %d: %s", e.Status, e.Message) }

var repoRe = regexp.MustCompile(`^(?:https://github\.com/|git@github\.com:|ssh://git@github\.com/)([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?$`)

// ParseRepo reads owner and name from a github.com repository URL (https or
// SSH). ok is false for any other host: shipping only talks to GitHub.
func ParseRepo(repoURL string) (owner, name string, ok bool) {
	m := repoRe.FindStringSubmatch(strings.TrimSpace(repoURL))
	if m == nil {
		return "", "", false
	}
	return m[1], m[2], true
}

// HTTPSURL is the https form of a github.com repository URL, the only one the
// runner pushes to with a token.
func HTTPSURL(repoURL string) (string, bool) {
	owner, name, ok := ParseRepo(repoURL)
	if !ok {
		return "", false
	}
	return "https://github.com/" + owner + "/" + name + ".git", true
}

func (g *GitHub) do(ctx context.Context, method, path string, in, out any) error {
	base := g.BaseURL
	if base == "" {
		base = DefaultBaseURL
	}
	var body io.Reader
	if in != nil {
		b, err := json.Marshal(in)
		if err != nil {
			return err
		}
		body = bytes.NewReader(b)
	}
	req, err := http.NewRequestWithContext(ctx, method, strings.TrimRight(base, "/")+path, body)
	if err != nil {
		return err
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	req.Header.Set("X-GitHub-Api-Version", "2022-11-28")
	req.Header.Set("Authorization", "Bearer "+g.Token)
	if in != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	client := g.HTTP
	if client == nil {
		client = &http.Client{Timeout: 30 * time.Second}
	}
	res, err := client.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(res.Body, 1<<20))
	if err != nil {
		return err
	}
	if res.StatusCode == http.StatusNotFound {
		return ErrNotFound
	}
	if res.StatusCode >= 300 {
		var e struct {
			Message string `json:"message"`
			Errors  []struct {
				Message string `json:"message"`
			} `json:"errors"`
		}
		_ = json.Unmarshal(raw, &e)
		msg := e.Message
		for _, x := range e.Errors {
			if x.Message != "" {
				msg += ": " + x.Message
			}
		}
		if msg == "" {
			msg = http.StatusText(res.StatusCode)
		}
		return &APIError{Status: res.StatusCode, Message: msg}
	}
	if out != nil && len(raw) > 0 {
		return json.Unmarshal(raw, out)
	}
	return nil
}

// gitRefPath is the path of ref (a full ref, such as refs/heads/main) under
// one of GitHub's git endpoints: "ref" to read it, "refs" to change it.
func gitRefPath(owner, name, endpoint, ref string) string {
	return "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name) + "/git/" + endpoint + "/" + escapeBranch(strings.TrimPrefix(ref, "refs/"))
}

// escapeBranch keeps a branch's slashes: GitHub's ref endpoints take them as path segments.
func escapeBranch(branch string) string {
	parts := strings.Split(branch, "/")
	for i, p := range parts {
		parts[i] = url.PathEscape(p)
	}
	return strings.Join(parts, "/")
}

// BranchSHA is the commit a branch points at, or "" when it doesn't exist.
func (g *GitHub) BranchSHA(ctx context.Context, owner, name, branch string) (string, error) {
	return g.RefSHA(ctx, owner, name, "refs/heads/"+branch)
}

// RefSHA is the commit any full ref points at, or "" when it doesn't exist.
func (g *GitHub) RefSHA(ctx context.Context, owner, name, ref string) (string, error) {
	var out struct {
		Object struct {
			SHA string `json:"sha"`
		} `json:"object"`
	}
	if err := g.do(ctx, "GET", gitRefPath(owner, name, "ref", ref), nil, &out); err != nil {
		if errors.Is(err, ErrNotFound) {
			return "", nil
		}
		return "", err
	}
	return out.Object.SHA, nil
}

// CreateBranch makes branch at sha.
func (g *GitHub) CreateBranch(ctx context.Context, owner, name, branch, sha string) error {
	return g.do(ctx, "POST", "/repos/"+url.PathEscape(owner)+"/"+url.PathEscape(name)+"/git/refs",
		map[string]any{"ref": "refs/heads/" + branch, "sha": sha}, nil)
}

// FastForward moves branch to sha. GitHub refuses (422) unless sha descends
// from the branch's tip: shipping never rewrites what's already there.
func (g *GitHub) FastForward(ctx context.Context, owner, name, branch, sha string) error {
	return g.do(ctx, "PATCH", gitRefPath(owner, name, "refs", "refs/heads/"+branch), map[string]any{"sha": sha, "force": false}, nil)
}

// DeleteBranch removes branch; one already gone is fine.
func (g *GitHub) DeleteBranch(ctx context.Context, owner, name, branch string) error {
	return g.DeleteRef(ctx, owner, name, "refs/heads/"+branch)
}

// DeleteRef removes any full ref; one already gone is fine.
func (g *GitHub) DeleteRef(ctx context.Context, owner, name, ref string) error {
	err := g.do(ctx, "DELETE", gitRefPath(owner, name, "refs", ref), nil, nil)
	var api *APIError
	if errors.Is(err, ErrNotFound) || (errors.As(err, &api) && api.Status == http.StatusUnprocessableEntity) {
		return nil
	}
	return err
}

// deleteCheckpoint removes a stored checkpoint or staging name wherever it
// may be (see CheckpointRefs), best effort.
func (g *GitHub) deleteCheckpoint(ctx context.Context, owner, name, stored string) {
	for _, ref := range CheckpointRefs(stored) {
		_ = g.DeleteRef(ctx, owner, name, ref)
	}
}

// PullRequest is the part of one shipping and checkpoint cleanup report.
type PullRequest struct {
	Number  int    `json:"number"`
	NodeID  string `json:"node_id"`
	HTMLURL string `json:"html_url"`
	Title   string `json:"title"`
	Body    string `json:"body"`
	Draft   bool   `json:"draft"`
	State   string `json:"state"`
	Merged  bool   `json:"merged"`
	Head    struct {
		SHA string `json:"sha"`
		Ref string `json:"ref"`
	} `json:"head"`
	Base struct {
		SHA string `json:"sha"`
		Ref string `json:"ref"`
	} `json:"base"`
}

var prURLRe = regexp.MustCompile(`^https://github\.com/([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+)/pull/(\d+)(?:[/?#].*)?$`)

// ParsePRURL extracts owner, repository name, and pull request number from a GitHub PR URL.
func ParsePRURL(raw string) (owner, name string, number int, ok bool) {
	m := prURLRe.FindStringSubmatch(strings.TrimSpace(raw))
	if m == nil {
		return "", "", 0, false
	}
	n, err := strconv.Atoi(m[3])
	if err != nil || n <= 0 {
		return "", "", 0, false
	}
	return m[1], m[2], n, true
}

// GetPullRequest fetches a pull request by number.
func (g *GitHub) GetPullRequest(ctx context.Context, owner, name string, number int) (*PullRequest, error) {
	var pr PullRequest
	path := "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name) + "/pulls/" + strconv.Itoa(number)
	if err := g.do(ctx, "GET", path, nil, &pr); err != nil {
		return nil, err
	}
	return &pr, nil
}

// CommitTreeSHA returns the tree SHA recorded on commit sha.
func (g *GitHub) CommitTreeSHA(ctx context.Context, owner, name, sha string) (string, error) {
	var c struct {
		Tree struct {
			SHA string `json:"sha"`
		} `json:"tree"`
	}
	path := "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name) + "/git/commits/" + url.PathEscape(sha)
	if err := g.do(ctx, "GET", path, nil, &c); err != nil {
		return "", err
	}
	return c.Tree.SHA, nil
}

// CompareCommit is one commit entry in a GitHub compare response.
type CompareCommit struct {
	SHA    string `json:"sha"`
	Commit struct {
		Tree struct {
			SHA string `json:"sha"`
		} `json:"tree"`
	} `json:"commit"`
}

// CompareFile is one changed file entry in a GitHub compare response.
type CompareFile struct {
	Filename         string `json:"filename"`
	PreviousFilename string `json:"previous_filename"`
	Status           string `json:"status"`
	SHA              string `json:"sha"`
}

// CompareResult is the subset of GitHub's compare endpoint used to verify
// whether a PR head contains all changes in a checkpoint.
type CompareResult struct {
	Status          string          `json:"status"` // identical | ahead | behind | diverged
	AheadBy         int             `json:"ahead_by"`
	BehindBy        int             `json:"behind_by"`
	BaseCommit      CompareCommit   `json:"base_commit"`
	MergeBaseCommit CompareCommit   `json:"merge_base_commit"`
	Commits         []CompareCommit `json:"commits"`
	Files           []CompareFile   `json:"files"`
}

// Compare runs GitHub's three-dot compare between base and head.
func (g *GitHub) Compare(ctx context.Context, owner, name, base, head string) (*CompareResult, error) {
	var res CompareResult
	path := "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name) + "/compare/" + escapeBranch(base) + "..." + escapeBranch(head)
	if err := g.do(ctx, "GET", path, nil, &res); err != nil {
		return nil, err
	}
	return &res, nil
}

// OpenPullRequest is the open pull request from branch, if there is one.
func (g *GitHub) OpenPullRequest(ctx context.Context, owner, name, branch string) (*PullRequest, error) {
	var prs []PullRequest
	q := url.Values{"state": {"open"}, "head": {owner + ":" + branch}, "per_page": {"1"}}
	if err := g.do(ctx, "GET", "/repos/"+url.PathEscape(owner)+"/"+url.PathEscape(name)+"/pulls?"+q.Encode(), nil, &prs); err != nil {
		return nil, err
	}
	if len(prs) == 0 {
		return nil, nil
	}
	return &prs[0], nil
}

// CreatePullRequest opens one from head into base.
func (g *GitHub) CreatePullRequest(ctx context.Context, owner, name, head, base, title, body string, draft bool) (*PullRequest, error) {
	var pr PullRequest
	err := g.do(ctx, "POST", "/repos/"+url.PathEscape(owner)+"/"+url.PathEscape(name)+"/pulls",
		map[string]any{"title": title, "head": head, "base": base, "body": body, "draft": draft}, &pr)
	if err != nil {
		return nil, err
	}
	return &pr, nil
}

// UpdatePullRequest updates an open pull request's title and/or body.
func (g *GitHub) UpdatePullRequest(ctx context.Context, owner, name string, number int, title, body string) (*PullRequest, error) {
	payload := map[string]any{}
	if strings.TrimSpace(title) != "" {
		payload["title"] = strings.TrimSpace(title)
	}
	if body != "" {
		payload["body"] = body
	}
	if len(payload) == 0 {
		return nil, nil
	}
	var pr PullRequest
	path := "/repos/" + url.PathEscape(owner) + "/" + url.PathEscape(name) + "/pulls/" + strconv.Itoa(number)
	if err := g.do(ctx, "PATCH", path, payload, &pr); err != nil {
		return nil, err
	}
	return &pr, nil
}

// MarkPullRequestReadyForReview transitions a draft pull request to ready for
// review via GitHub's GraphQL API (REST PATCH cannot clear draft on a PR).
func (g *GitHub) MarkPullRequestReadyForReview(ctx context.Context, nodeID string) error {
	if strings.TrimSpace(nodeID) == "" {
		return &Refusal{"GitHub did not return a pull request node_id to mark the draft ready for review."}
	}
	var resp struct {
		Data struct {
			MarkPullRequestReadyForReview struct {
				PullRequest struct {
					IsDraft bool `json:"isDraft"`
				} `json:"pullRequest"`
			} `json:"markPullRequestReadyForReview"`
		} `json:"data"`
		Errors []struct {
			Message string `json:"message"`
		} `json:"errors"`
	}
	const mutation = `mutation($id: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $id }) { pullRequest { isDraft } } }`
	if err := g.do(ctx, "POST", "/graphql", map[string]any{
		"query":     mutation,
		"variables": map[string]any{"id": nodeID},
	}, &resp); err != nil {
		return err
	}
	if len(resp.Errors) > 0 {
		msgs := make([]string, 0, len(resp.Errors))
		for _, e := range resp.Errors {
			if e.Message != "" {
				msgs = append(msgs, e.Message)
			}
		}
		if len(msgs) == 0 {
			msgs = append(msgs, "markPullRequestReadyForReview failed")
		}
		return &APIError{Status: http.StatusUnprocessableEntity, Message: strings.Join(msgs, "; ")}
	}
	return nil
}
