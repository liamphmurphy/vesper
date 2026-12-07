package githubpr

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
)

const (
	maxCheckLogBytes = 32 * 1024
	maxRawLogRead    = 2 << 20 // 2 MiB
)

var ansiEscapeRe = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)`)

// WorkbenchPRItem is one open pull request shown in the PR Review Workbench.
type WorkbenchPRItem struct {
	ID                    string     `json:"id"`
	Owner                 string     `json:"owner"`
	Repo                  string     `json:"repo"`
	Repository            string     `json:"repository"`
	Number                int        `json:"number"`
	Title                 string     `json:"title"`
	URL                   string     `json:"url"`
	State                 string     `json:"state"`
	Draft                 bool       `json:"draft"`
	AuthorLogin           string     `json:"author_login"`
	AuthorAvatarURL       string     `json:"author_avatar_url,omitempty"`
	HeadRef               string     `json:"head_ref"`
	BaseRef               string     `json:"base_ref"`
	HeadSHA               string     `json:"head_sha"`
	Additions             int        `json:"additions"`
	Deletions             int        `json:"deletions"`
	ChangedFiles          int        `json:"changed_files"`
	CommentCount          int        `json:"comment_count"`
	ReviewThreadCount     int        `json:"review_thread_count"`
	UnresolvedThreadCount int        `json:"unresolved_thread_count"`
	ReviewDecision        string     `json:"review_decision,omitempty"`
	CIState               string     `json:"ci_state"`
	Authored              bool       `json:"authored"`
	ReviewRequested       bool       `json:"review_requested"`
	Direct                bool       `json:"direct,omitempty"`
	Team                  bool       `json:"team,omitempty"`
	Teams                 []string   `json:"teams,omitempty"`
	CreatedAt             time.Time  `json:"created_at"`
	UpdatedAt             time.Time  `json:"updated_at"`
	LinkedPushRequestID   *uuid.UUID `json:"linked_push_request_id,omitempty"`
	LocalReviewStatus     string     `json:"local_review_status,omitempty"`
}

// WorkbenchFeed is the response returned by ListWorkbenchPRs.
type WorkbenchFeed struct {
	ViewerLogin string            `json:"viewer_login,omitempty"`
	Scope       string            `json:"scope"`
	SyncedAt    time.Time         `json:"synced_at"`
	Items       []WorkbenchPRItem `json:"items"`
}

// PRCommit is one commit on a pull request.
type PRCommit struct {
	SHA     string    `json:"sha"`
	Message string    `json:"message"`
	Author  string    `json:"author"`
	Date    time.Time `json:"date"`
	HTMLURL string    `json:"html_url,omitempty"`
}

// PRFile is one changed file in a pull request, including its unified patch.
type PRFile struct {
	Filename         string `json:"filename"`
	PreviousFilename string `json:"previous_filename,omitempty"`
	Status           string `json:"status"`
	Additions        int    `json:"additions"`
	Deletions        int    `json:"deletions"`
	Changes          int    `json:"changes"`
	Patch            string `json:"patch,omitempty"`
	BlobURL          string `json:"blob_url,omitempty"`
}

// PRCheckRun is one GitHub check run on the PR head commit.
type PRCheckRun struct {
	ID          int64      `json:"id"`
	Name        string     `json:"name"`
	Status      string     `json:"status"`
	Conclusion  string     `json:"conclusion,omitempty"`
	DetailsURL  string     `json:"details_url,omitempty"`
	HTMLURL     string     `json:"html_url,omitempty"`
	StartedAt   *time.Time `json:"started_at,omitempty"`
	CompletedAt *time.Time `json:"completed_at,omitempty"`
	Title       string     `json:"title,omitempty"`
	Summary     string     `json:"summary,omitempty"`
}

// PRReviewSummary is one submitted GitHub review on a PR.
type PRReviewSummary struct {
	ID          int64     `json:"id"`
	AuthorLogin string    `json:"author_login"`
	State       string    `json:"state"`
	Body        string    `json:"body,omitempty"`
	SubmittedAt time.Time `json:"submitted_at"`
	HTMLURL     string    `json:"html_url,omitempty"`
}

// PRReviewCommentItem is one inline review comment on a PR.
type PRReviewCommentItem struct {
	ID          int64     `json:"id"`
	NodeID      string    `json:"node_id,omitempty"`
	InReplyToID *int64    `json:"in_reply_to_id,omitempty"`
	Path        string    `json:"path"`
	Line        int       `json:"line,omitempty"`
	Side        string    `json:"side,omitempty"`
	DiffHunk    string    `json:"diff_hunk,omitempty"`
	AuthorLogin string    `json:"author_login"`
	Body        string    `json:"body"`
	HTMLURL     string    `json:"html_url,omitempty"`
	CreatedAt   time.Time `json:"created_at"`
	UpdatedAt   time.Time `json:"updated_at"`
}

// PRReviewThreadItem groups inline comments into a review conversation thread.
type PRReviewThreadItem struct {
	ThreadNodeID string                `json:"thread_node_id,omitempty"`
	RootID       int64                 `json:"root_id,omitempty"`
	Path         string                `json:"path"`
	Line         int                   `json:"line,omitempty"`
	Side         string                `json:"side,omitempty"`
	Resolved     bool                  `json:"resolved"`
	Outdated     bool                  `json:"outdated"`
	Comments     []PRReviewCommentItem `json:"comments"`
}

// PRDetail is the full GitHub state for one pull request.
type PRDetail struct {
	Owner           string                `json:"owner"`
	Repo            string                `json:"repo"`
	Repository      string                `json:"repository"`
	Number          int                   `json:"number"`
	Title           string                `json:"title"`
	Body            string                `json:"body"`
	URL             string                `json:"url"`
	State           string                `json:"state"`
	Draft           bool                  `json:"draft"`
	Merged          bool                  `json:"merged"`
	Mergeable       *bool                 `json:"mergeable,omitempty"`
	MergeableState  string                `json:"mergeable_state,omitempty"`
	AuthorLogin     string                `json:"author_login"`
	AuthorAvatarURL string                `json:"author_avatar_url,omitempty"`
	HeadRef         string                `json:"head_ref"`
	HeadSHA         string                `json:"head_sha"`
	BaseRef         string                `json:"base_ref"`
	BaseSHA         string                `json:"base_sha"`
	Additions       int                   `json:"additions"`
	Deletions       int                   `json:"deletions"`
	ChangedFiles    int                   `json:"changed_files"`
	CreatedAt       time.Time             `json:"created_at"`
	UpdatedAt       time.Time             `json:"updated_at"`
	Commits         []PRCommit            `json:"commits"`
	Files           []PRFile              `json:"files"`
	CheckRuns       []PRCheckRun          `json:"check_runs"`
	Statuses        []PRCommitStatus      `json:"statuses"`
	CI              PRCISummary           `json:"ci"`
	MergeMethods    []string              `json:"merge_methods"`              // allowed by the repo, preferred first; empty when unknown
	ViewerCanMerge  *bool                 `json:"viewer_can_merge,omitempty"` // token has write access; nil when GitHub didn't say
	Reviews         []PRReviewSummary     `json:"reviews"`
	Comments        []PRReviewCommentItem `json:"comments"`
	Threads         []PRReviewThreadItem  `json:"threads"`
}

// CheckRunLog is the sanitized log or output text for one check run.
type CheckRunLog struct {
	CheckRunID int64  `json:"check_run_id"`
	Name       string `json:"name,omitempty"`
	Status     string `json:"status,omitempty"`
	Conclusion string `json:"conclusion,omitempty"`
	Source     string `json:"source"` // actions_log | check_run_output
	Log        string `json:"log"`
	Truncated  bool   `json:"truncated"`
}

// SubmitReviewComment is one inline comment submitted as part of a GitHub PR review.
type SubmitReviewComment struct {
	Path      string `json:"path"`
	Line      int    `json:"line"`
	Side      string `json:"side,omitempty"`
	StartLine *int   `json:"start_line,omitempty"`
	StartSide string `json:"start_side,omitempty"`
	Body      string `json:"body"`
}

// SubmitReviewInput is the payload for SubmitPRReview.
type SubmitReviewInput struct {
	Event    string                `json:"event"` // APPROVE | REQUEST_CHANGES | COMMENT
	Body     string                `json:"body,omitempty"`
	CommitID string                `json:"commit_id,omitempty"`
	Comments []SubmitReviewComment `json:"comments,omitempty"`
}

// SubmittedReview is GitHub's response to creating a pull request review.
type SubmittedReview struct {
	ID          int64     `json:"id"`
	State       string    `json:"state"`
	Body        string    `json:"body"`
	HTMLURL     string    `json:"html_url"`
	CommitID    string    `json:"commit_id"`
	SubmittedAt time.Time `json:"submitted_at"`
}

type cachedWorkbenchFeed struct {
	feed    WorkbenchFeed
	expires time.Time
}

var (
	workbenchCacheMu sync.Mutex
	workbenchCache   = map[string]cachedWorkbenchFeed{}
)

func (s *Service) baseURL() string {
	if s.BaseURL != "" {
		return strings.TrimRight(s.BaseURL, "/")
	}
	return DefaultBaseURL
}

func (s *Service) httpClient() *http.Client {
	if s.HTTP != nil {
		return s.HTTP
	}
	return &http.Client{Timeout: 20 * time.Second}
}

func (s *Service) restRequest(ctx context.Context, method, path, token string, body any) (int, []byte, error) {
	var bodyReader io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			return 0, nil, err
		}
		bodyReader = bytes.NewReader(raw)
	}
	req, err := http.NewRequestWithContext(ctx, method, s.baseURL()+path, bodyReader)
	if err != nil {
		return 0, nil, err
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	req.Header.Set("X-GitHub-Api-Version", "2022-11-28")
	req.Header.Set("User-Agent", "vesper")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if body != nil {
		req.Header.Set("Content-Type", "application/json")
	}
	res, err := s.httpClient().Do(req)
	if err != nil {
		return 0, nil, fmt.Errorf("GitHub request failed: %w", err)
	}
	defer res.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(res.Body, 4<<20))
	if err != nil {
		return res.StatusCode, nil, err
	}
	if res.StatusCode < 200 || res.StatusCode >= 300 {
		var apiErr struct {
			Message string `json:"message"`
		}
		_ = json.Unmarshal(raw, &apiErr)
		if apiErr.Message != "" {
			return res.StatusCode, raw, fmt.Errorf("GitHub answered %d: %s", res.StatusCode, apiErr.Message)
		}
		return res.StatusCode, raw, fmt.Errorf("GitHub answered %d", res.StatusCode)
	}
	return res.StatusCode, raw, nil
}

const workbenchPRFragment = `
fragment WorkbenchPR on PullRequest {
  number
  title
  url
  state
  isDraft
  additions
  deletions
  changedFiles
  reviewDecision
  headRefName
  baseRefName
  headRefOid
  createdAt
  updatedAt
  repository { nameWithOwner }
  author { login avatarUrl }
  comments { totalCount }
  reviewThreads(first: 50) {
    totalCount
    nodes { isResolved }
  }
  commits(last: 1) {
    nodes {
      commit {
        statusCheckRollup { state }
      }
    }
  }
  reviewRequests(first: 20) {
    nodes {
      requestedReviewer {
        __typename
        ... on User { login }
        ... on Team { slug }
      }
    }
  }
}`

const workbenchAllGraphQL = `query WorkbenchPRs($rq: String!, $aq: String!) {
  viewer { login }
  reviewRequested: search(query: $rq, type: ISSUE, first: 30) {
    nodes { ... on PullRequest { ...WorkbenchPR } }
  }
  authored: search(query: $aq, type: ISSUE, first: 30) {
    nodes { ... on PullRequest { ...WorkbenchPR } }
  }
}` + workbenchPRFragment

const workbenchSingleGraphQL = `query WorkbenchPRsSingle($q: String!) {
  viewer { login }
  search(query: $q, type: ISSUE, first: 40) {
    nodes { ... on PullRequest { ...WorkbenchPR } }
  }
}` + workbenchPRFragment

type gqlWorkbenchPRNode struct {
	Number         int       `json:"number"`
	Title          string    `json:"title"`
	URL            string    `json:"url"`
	State          string    `json:"state"`
	IsDraft        bool      `json:"isDraft"`
	Additions      int       `json:"additions"`
	Deletions      int       `json:"deletions"`
	ChangedFiles   int       `json:"changedFiles"`
	ReviewDecision string    `json:"reviewDecision"`
	HeadRefName    string    `json:"headRefName"`
	BaseRefName    string    `json:"baseRefName"`
	HeadRefOid     string    `json:"headRefOid"`
	CreatedAt      time.Time `json:"createdAt"`
	UpdatedAt      time.Time `json:"updatedAt"`
	Repository     struct {
		NameWithOwner string `json:"nameWithOwner"`
	} `json:"repository"`
	Author *struct {
		Login     string `json:"login"`
		AvatarURL string `json:"avatarUrl"`
	} `json:"author"`
	Comments struct {
		TotalCount int `json:"totalCount"`
	} `json:"comments"`
	ReviewThreads struct {
		TotalCount int `json:"totalCount"`
		Nodes      []struct {
			IsResolved bool `json:"isResolved"`
		} `json:"nodes"`
	} `json:"reviewThreads"`
	Commits struct {
		Nodes []struct {
			Commit struct {
				StatusCheckRollup *struct {
					State string `json:"state"`
				} `json:"statusCheckRollup"`
			} `json:"commit"`
		} `json:"nodes"`
	} `json:"commits"`
	ReviewRequests struct {
		Nodes []struct {
			RequestedReviewer *struct {
				TypeName string `json:"__typename"`
				Login    string `json:"login"`
				Slug     string `json:"slug"`
			} `json:"requestedReviewer"`
		} `json:"nodes"`
	} `json:"reviewRequests"`
}

type gqlWorkbenchResp struct {
	Data struct {
		Viewer struct {
			Login string `json:"login"`
		} `json:"viewer"`
		Search struct {
			Nodes []gqlWorkbenchPRNode `json:"nodes"`
		} `json:"search"`
		ReviewRequested struct {
			Nodes []gqlWorkbenchPRNode `json:"nodes"`
		} `json:"reviewRequested"`
		Authored struct {
			Nodes []gqlWorkbenchPRNode `json:"nodes"`
		} `json:"authored"`
	} `json:"data"`
	Errors []struct {
		Message string `json:"message"`
	} `json:"errors"`
}

// ListWorkbenchPRs returns open GitHub PRs for the PR Review Workbench.
// scope is "all", "review_requested", or "authored".
func (s *Service) ListWorkbenchPRs(ctx context.Context, ws uuid.UUID, token, scope string, refresh bool) (WorkbenchFeed, error) {
	scope = normalizeWorkbenchScope(scope)
	key := fmt.Sprintf("%p/%s/%s/%x", s, ws, scope, sha256.Sum256([]byte(token)))
	now := s.now()
	if !refresh {
		workbenchCacheMu.Lock()
		cached, ok := workbenchCache[key]
		workbenchCacheMu.Unlock()
		if ok && now.Before(cached.expires) {
			return cloneWorkbenchFeed(cached.feed), nil
		}
	}

	var raw []byte
	var err error
	switch scope {
	case "review_requested":
		raw, err = s.graphQL(ctx, token, workbenchSingleGraphQL, map[string]any{"q": searchQuery})
	case "authored":
		raw, err = s.graphQL(ctx, token, workbenchSingleGraphQL, map[string]any{"q": authoredSearchQuery})
	default:
		raw, err = s.graphQL(ctx, token, workbenchAllGraphQL, map[string]any{
			"rq": searchQuery,
			"aq": authoredSearchQuery,
		})
	}
	if err != nil {
		return WorkbenchFeed{}, err
	}
	var resp gqlWorkbenchResp
	if err := json.Unmarshal(raw, &resp); err != nil {
		return WorkbenchFeed{}, fmt.Errorf("decode GitHub response: %w", err)
	}
	if len(resp.Errors) > 0 && len(resp.Data.Search.Nodes) == 0 && len(resp.Data.ReviewRequested.Nodes) == 0 && len(resp.Data.Authored.Nodes) == 0 {
		return WorkbenchFeed{}, fmt.Errorf("GitHub GraphQL error: %s", resp.Errors[0].Message)
	}

	viewer := resp.Data.Viewer.Login
	byID := map[string]WorkbenchPRItem{}
	mergeNode := func(n gqlWorkbenchPRNode, isAuthored, isReviewRequested bool) {
		if n.Number == 0 || n.URL == "" {
			return
		}
		item := convertWorkbenchNode(n, viewer, isAuthored, isReviewRequested)
		if existing, ok := byID[item.ID]; ok {
			existing.Authored = existing.Authored || item.Authored
			existing.ReviewRequested = existing.ReviewRequested || item.ReviewRequested
			existing.Direct = existing.Direct || item.Direct
			existing.Team = existing.Team || item.Team
			if len(existing.Teams) == 0 && len(item.Teams) > 0 {
				existing.Teams = item.Teams
			}
			byID[item.ID] = existing
			return
		}
		byID[item.ID] = item
	}

	switch scope {
	case "review_requested":
		for _, n := range resp.Data.Search.Nodes {
			mergeNode(n, false, true)
		}
	case "authored":
		for _, n := range resp.Data.Search.Nodes {
			mergeNode(n, true, false)
		}
	default:
		for _, n := range resp.Data.ReviewRequested.Nodes {
			mergeNode(n, false, true)
		}
		for _, n := range resp.Data.Authored.Nodes {
			mergeNode(n, true, false)
		}
	}

	items := make([]WorkbenchPRItem, 0, len(byID))
	for _, it := range byID {
		items = append(items, it)
	}
	slices.SortFunc(items, func(a, b WorkbenchPRItem) int {
		if a.UpdatedAt.After(b.UpdatedAt) {
			return -1
		}
		if a.UpdatedAt.Before(b.UpdatedAt) {
			return 1
		}
		return strings.Compare(a.ID, b.ID)
	})

	feed := WorkbenchFeed{
		ViewerLogin: viewer,
		Scope:       scope,
		SyncedAt:    now,
		Items:       items,
	}
	workbenchCacheMu.Lock()
	workbenchCache[key] = cachedWorkbenchFeed{feed: cloneWorkbenchFeed(feed), expires: now.Add(s.ttl())}
	workbenchCacheMu.Unlock()
	return feed, nil
}

func normalizeWorkbenchScope(scope string) string {
	switch strings.ToLower(strings.TrimSpace(scope)) {
	case "review_requested":
		return "review_requested"
	case "authored":
		return "authored"
	default:
		return "all"
	}
}

func cloneWorkbenchFeed(f WorkbenchFeed) WorkbenchFeed {
	out := f
	out.Items = slices.Clone(f.Items)
	for i := range out.Items {
		out.Items[i].Teams = slices.Clone(out.Items[i].Teams)
	}
	return out
}

func convertWorkbenchNode(n gqlWorkbenchPRNode, viewer string, isAuthored, isReviewRequested bool) WorkbenchPRItem {
	repoFull := n.Repository.NameWithOwner
	owner, repo, _ := strings.Cut(repoFull, "/")
	authorLogin := "ghost"
	authorAvatar := ""
	if n.Author != nil && n.Author.Login != "" {
		authorLogin = n.Author.Login
		authorAvatar = n.Author.AvatarURL
	}
	if viewer != "" && strings.EqualFold(authorLogin, viewer) {
		isAuthored = true
	}

	var direct, team bool
	var teams []string
	seenTeam := map[string]bool{}
	for _, rr := range n.ReviewRequests.Nodes {
		if rr.RequestedReviewer == nil {
			continue
		}
		switch rr.RequestedReviewer.TypeName {
		case "User":
			if viewer != "" && strings.EqualFold(rr.RequestedReviewer.Login, viewer) {
				direct = true
				isReviewRequested = true
			}
		case "Team":
			if slug := rr.RequestedReviewer.Slug; slug != "" {
				team = true
				tag := "@" + slug
				if !seenTeam[tag] {
					seenTeam[tag] = true
					teams = append(teams, tag)
				}
			}
		}
	}
	if isReviewRequested && !direct && !team {
		direct = true
	}

	unresolved := 0
	for _, th := range n.ReviewThreads.Nodes {
		if !th.IsResolved {
			unresolved++
		}
	}

	ciState := "unknown"
	if len(n.Commits.Nodes) > 0 && n.Commits.Nodes[0].Commit.StatusCheckRollup != nil {
		ciState = mapRollupState(n.Commits.Nodes[0].Commit.StatusCheckRollup.State)
	}

	state := strings.ToLower(strings.TrimSpace(n.State))
	if state == "" {
		state = "open"
	}
	if n.IsDraft && state == "open" {
		state = "draft"
	}

	return WorkbenchPRItem{
		ID:                    fmt.Sprintf("%s#%d", repoFull, n.Number),
		Owner:                 owner,
		Repo:                  repo,
		Repository:            repoFull,
		Number:                n.Number,
		Title:                 n.Title,
		URL:                   n.URL,
		State:                 state,
		Draft:                 n.IsDraft,
		AuthorLogin:           authorLogin,
		AuthorAvatarURL:       authorAvatar,
		HeadRef:               n.HeadRefName,
		BaseRef:               n.BaseRefName,
		HeadSHA:               n.HeadRefOid,
		Additions:             n.Additions,
		Deletions:             n.Deletions,
		ChangedFiles:          n.ChangedFiles,
		CommentCount:          n.Comments.TotalCount,
		ReviewThreadCount:     n.ReviewThreads.TotalCount,
		UnresolvedThreadCount: unresolved,
		ReviewDecision:        n.ReviewDecision,
		CIState:               ciState,
		Authored:              isAuthored,
		ReviewRequested:       isReviewRequested,
		Direct:                direct,
		Team:                  team,
		Teams:                 teams,
		CreatedAt:             n.CreatedAt,
		UpdatedAt:             n.UpdatedAt,
	}
}

func mapRollupState(s string) string {
	switch strings.ToUpper(strings.TrimSpace(s)) {
	case "SUCCESS":
		return "passing"
	case "FAILURE", "ERROR":
		return "failing"
	case "PENDING", "EXPECTED":
		return "pending"
	default:
		return "unknown"
	}
}

// GetPRDetail fetches full pull request metadata, commits, files with patches,
// check runs, reviews, and review comments/threads from GitHub.
func (s *Service) GetPRDetail(ctx context.Context, token, owner, repo string, number int) (PRDetail, error) {
	owner = strings.TrimSpace(owner)
	repo = strings.TrimSpace(repo)
	if owner == "" || repo == "" || number <= 0 {
		return PRDetail{}, fmt.Errorf("invalid pull request coordinates")
	}

	escOwner := url.PathEscape(owner)
	escRepo := url.PathEscape(repo)
	prPath := fmt.Sprintf("/repos/%s/%s/pulls/%d", escOwner, escRepo, number)

	_, prRaw, err := s.restRequest(ctx, http.MethodGet, prPath, token, nil)
	if err != nil {
		return PRDetail{}, err
	}
	var ghPR struct {
		Number         int       `json:"number"`
		Title          string    `json:"title"`
		Body           string    `json:"body"`
		HTMLURL        string    `json:"html_url"`
		State          string    `json:"state"`
		Draft          bool      `json:"draft"`
		Merged         bool      `json:"merged"`
		Mergeable      *bool     `json:"mergeable"`
		MergeableState string    `json:"mergeable_state"`
		Additions      int       `json:"additions"`
		Deletions      int       `json:"deletions"`
		ChangedFiles   int       `json:"changed_files"`
		CreatedAt      time.Time `json:"created_at"`
		UpdatedAt      time.Time `json:"updated_at"`
		User           *struct {
			Login     string `json:"login"`
			AvatarURL string `json:"avatar_url"`
		} `json:"user"`
		Head struct {
			Ref string `json:"ref"`
			SHA string `json:"sha"`
		} `json:"head"`
		Base struct {
			Ref string `json:"ref"`
			SHA string `json:"sha"`
		} `json:"base"`
	}
	if err := json.Unmarshal(prRaw, &ghPR); err != nil {
		return PRDetail{}, fmt.Errorf("decode pull request: %w", err)
	}

	authorLogin := "ghost"
	authorAvatar := ""
	if ghPR.User != nil && ghPR.User.Login != "" {
		authorLogin = ghPR.User.Login
		authorAvatar = ghPR.User.AvatarURL
	}
	state := strings.ToLower(strings.TrimSpace(ghPR.State))
	if ghPR.Merged {
		state = "merged"
	} else if ghPR.Draft && state == "open" {
		state = "draft"
	}

	detail := PRDetail{
		Owner:           owner,
		Repo:            repo,
		Repository:      owner + "/" + repo,
		Number:          number,
		Title:           ghPR.Title,
		Body:            ghPR.Body,
		URL:             ghPR.HTMLURL,
		State:           state,
		Draft:           ghPR.Draft,
		Merged:          ghPR.Merged,
		Mergeable:       ghPR.Mergeable,
		MergeableState:  ghPR.MergeableState,
		AuthorLogin:     authorLogin,
		AuthorAvatarURL: authorAvatar,
		HeadRef:         ghPR.Head.Ref,
		HeadSHA:         ghPR.Head.SHA,
		BaseRef:         ghPR.Base.Ref,
		BaseSHA:         ghPR.Base.SHA,
		Additions:       ghPR.Additions,
		Deletions:       ghPR.Deletions,
		ChangedFiles:    ghPR.ChangedFiles,
		CreatedAt:       ghPR.CreatedAt,
		UpdatedAt:       ghPR.UpdatedAt,
		Commits:         []PRCommit{},
		Files:           []PRFile{},
		CheckRuns:       []PRCheckRun{},
		Statuses:        []PRCommitStatus{},
		MergeMethods:    []string{},
		Reviews:         []PRReviewSummary{},
		Comments:        []PRReviewCommentItem{},
		Threads:         []PRReviewThreadItem{},
	}

	var wg sync.WaitGroup
	var mu sync.Mutex
	var firstErr error
	setErr := func(e error) {
		if e == nil {
			return
		}
		mu.Lock()
		if firstErr == nil {
			firstErr = e
		}
		mu.Unlock()
	}

	// Commits
	wg.Add(1)
	go func() {
		defer wg.Done()
		_, raw, err := s.restRequest(ctx, http.MethodGet, prPath+"/commits?per_page=100", token, nil)
		if err != nil {
			setErr(err)
			return
		}
		var rows []struct {
			SHA     string `json:"sha"`
			HTMLURL string `json:"html_url"`
			Commit  struct {
				Message string `json:"message"`
				Author  struct {
					Name string    `json:"name"`
					Date time.Time `json:"date"`
				} `json:"author"`
			} `json:"commit"`
			Author *struct {
				Login string `json:"login"`
			} `json:"author"`
		}
		if err := json.Unmarshal(raw, &rows); err != nil {
			setErr(err)
			return
		}
		out := make([]PRCommit, 0, len(rows))
		for _, r := range rows {
			author := r.Commit.Author.Name
			if r.Author != nil && r.Author.Login != "" {
				author = r.Author.Login
			}
			out = append(out, PRCommit{
				SHA:     r.SHA,
				Message: r.Commit.Message,
				Author:  author,
				Date:    r.Commit.Author.Date,
				HTMLURL: r.HTMLURL,
			})
		}
		mu.Lock()
		detail.Commits = out
		mu.Unlock()
	}()

	// Files with patches
	wg.Add(1)
	go func() {
		defer wg.Done()
		_, raw, err := s.restRequest(ctx, http.MethodGet, prPath+"/files?per_page=100", token, nil)
		if err != nil {
			setErr(err)
			return
		}
		var rows []PRFile
		if err := json.Unmarshal(raw, &rows); err != nil {
			setErr(err)
			return
		}
		mu.Lock()
		detail.Files = rows
		mu.Unlock()
	}()

	// Check runs (best-effort if head SHA is present)
	if detail.HeadSHA != "" {
		wg.Add(1)
		go func() {
			defer wg.Done()
			checkPath := fmt.Sprintf("/repos/%s/%s/commits/%s/check-runs?per_page=100", escOwner, escRepo, url.PathEscape(detail.HeadSHA))
			_, raw, err := s.restRequest(ctx, http.MethodGet, checkPath, token, nil)
			if err != nil {
				return
			}
			var parsed struct {
				CheckRuns []struct {
					ID          int64      `json:"id"`
					Name        string     `json:"name"`
					Status      string     `json:"status"`
					Conclusion  string     `json:"conclusion"`
					DetailsURL  string     `json:"details_url"`
					HTMLURL     string     `json:"html_url"`
					StartedAt   *time.Time `json:"started_at"`
					CompletedAt *time.Time `json:"completed_at"`
					Output      struct {
						Title   string `json:"title"`
						Summary string `json:"summary"`
					} `json:"output"`
				} `json:"check_runs"`
			}
			if json.Unmarshal(raw, &parsed) != nil {
				return
			}
			out := make([]PRCheckRun, 0, len(parsed.CheckRuns))
			for _, cr := range parsed.CheckRuns {
				out = append(out, PRCheckRun{
					ID:          cr.ID,
					Name:        cr.Name,
					Status:      cr.Status,
					Conclusion:  cr.Conclusion,
					DetailsURL:  cr.DetailsURL,
					HTMLURL:     cr.HTMLURL,
					StartedAt:   cr.StartedAt,
					CompletedAt: cr.CompletedAt,
					Title:       cr.Output.Title,
					Summary:     cr.Output.Summary,
				})
			}
			mu.Lock()
			detail.CheckRuns = out
			mu.Unlock()
		}()
	}

	// Commit statuses (best-effort, like check runs)
	if detail.HeadSHA != "" {
		wg.Add(1)
		go func() {
			defer wg.Done()
			statuses, err := s.fetchCommitStatuses(ctx, token, owner, repo, detail.HeadSHA)
			if err != nil {
				return
			}
			mu.Lock()
			detail.Statuses = statuses
			mu.Unlock()
		}()
	}

	// Repository merge settings (best-effort: the merge itself is the authority)
	if detail.State == "open" {
		wg.Add(1)
		go func() {
			defer wg.Done()
			settings, err := s.fetchRepoMergeSettings(ctx, token, owner, repo)
			if err != nil {
				return
			}
			mu.Lock()
			detail.MergeMethods = settings.methods
			detail.ViewerCanMerge = settings.canMerge
			mu.Unlock()
		}()
	}

	// Reviews
	wg.Add(1)
	go func() {
		defer wg.Done()
		_, raw, err := s.restRequest(ctx, http.MethodGet, prPath+"/reviews?per_page=100", token, nil)
		if err != nil {
			return
		}
		var rows []struct {
			ID          int64     `json:"id"`
			State       string    `json:"state"`
			Body        string    `json:"body"`
			SubmittedAt time.Time `json:"submitted_at"`
			HTMLURL     string    `json:"html_url"`
			User        *struct {
				Login string `json:"login"`
			} `json:"user"`
		}
		if json.Unmarshal(raw, &rows) != nil {
			return
		}
		out := make([]PRReviewSummary, 0, len(rows))
		for _, r := range rows {
			login := "ghost"
			if r.User != nil && r.User.Login != "" {
				login = r.User.Login
			}
			out = append(out, PRReviewSummary{
				ID:          r.ID,
				AuthorLogin: login,
				State:       r.State,
				Body:        r.Body,
				SubmittedAt: r.SubmittedAt,
				HTMLURL:     r.HTMLURL,
			})
		}
		mu.Lock()
		detail.Reviews = out
		mu.Unlock()
	}()

	// Review comments
	wg.Add(1)
	go func() {
		defer wg.Done()
		_, raw, err := s.restRequest(ctx, http.MethodGet, prPath+"/comments?per_page=100", token, nil)
		if err != nil {
			return
		}
		var rows []struct {
			ID           int64     `json:"id"`
			NodeID       string    `json:"node_id"`
			InReplyToID  *int64    `json:"in_reply_to_id"`
			Path         string    `json:"path"`
			Line         *int      `json:"line"`
			OriginalLine *int      `json:"original_line"`
			Side         string    `json:"side"`
			DiffHunk     string    `json:"diff_hunk"`
			Body         string    `json:"body"`
			HTMLURL      string    `json:"html_url"`
			CreatedAt    time.Time `json:"created_at"`
			UpdatedAt    time.Time `json:"updated_at"`
			User         *struct {
				Login string `json:"login"`
			} `json:"user"`
		}
		if json.Unmarshal(raw, &rows) != nil {
			return
		}
		out := make([]PRReviewCommentItem, 0, len(rows))
		for _, r := range rows {
			line := 0
			if r.Line != nil && *r.Line > 0 {
				line = *r.Line
			} else if r.OriginalLine != nil && *r.OriginalLine > 0 {
				line = *r.OriginalLine
			}
			login := "ghost"
			if r.User != nil && r.User.Login != "" {
				login = r.User.Login
			}
			side := r.Side
			if side == "" {
				side = "RIGHT"
			}
			out = append(out, PRReviewCommentItem{
				ID:          r.ID,
				NodeID:      r.NodeID,
				InReplyToID: r.InReplyToID,
				Path:        r.Path,
				Line:        line,
				Side:        side,
				DiffHunk:    r.DiffHunk,
				AuthorLogin: login,
				Body:        r.Body,
				HTMLURL:     r.HTMLURL,
				CreatedAt:   r.CreatedAt,
				UpdatedAt:   r.UpdatedAt,
			})
		}
		mu.Lock()
		detail.Comments = out
		mu.Unlock()
	}()

	// Optional GraphQL review thread resolution metadata
	var gqlThreads []PRReviewThreadItem
	wg.Add(1)
	go func() {
		defer wg.Done()
		if th, ok := s.fetchDetailThreadsGraphQL(ctx, token, owner, repo, number); ok {
			mu.Lock()
			gqlThreads = th
			mu.Unlock()
		}
	}()

	wg.Wait()
	if firstErr != nil {
		return PRDetail{}, firstErr
	}

	if len(gqlThreads) > 0 {
		detail.Threads = gqlThreads
	} else {
		detail.Threads = groupCommentsIntoThreads(detail.Comments)
	}
	detail.CI = SummarizeCI(detail.CheckRuns, detail.Statuses)
	return detail, nil
}

const prDetailThreadsGraphQL = `query PRDetailThreads($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 50) {
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          originalLine
          diffSide
          comments(first: 20) {
            nodes {
              databaseId
              id
              body
              url
              diffHunk
              createdAt
              updatedAt
              author { login }
            }
          }
        }
      }
    }
  }
}`

func (s *Service) fetchDetailThreadsGraphQL(ctx context.Context, token, owner, repo string, number int) ([]PRReviewThreadItem, bool) {
	raw, err := s.graphQL(ctx, token, prDetailThreadsGraphQL, map[string]any{
		"owner":  owner,
		"repo":   repo,
		"number": number,
	})
	if err != nil {
		return nil, false
	}
	var resp struct {
		Data struct {
			Repository *struct {
				PullRequest *struct {
					ReviewThreads struct {
						Nodes []struct {
							ID           string `json:"id"`
							IsResolved   bool   `json:"isResolved"`
							IsOutdated   bool   `json:"isOutdated"`
							Path         string `json:"path"`
							Line         *int   `json:"line"`
							OriginalLine *int   `json:"originalLine"`
							DiffSide     string `json:"diffSide"`
							Comments     struct {
								Nodes []struct {
									DatabaseID int64     `json:"databaseId"`
									ID         string    `json:"id"`
									Body       string    `json:"body"`
									URL        string    `json:"url"`
									DiffHunk   string    `json:"diffHunk"`
									CreatedAt  time.Time `json:"createdAt"`
									UpdatedAt  time.Time `json:"updatedAt"`
									Author     *struct {
										Login string `json:"login"`
									} `json:"author"`
								} `json:"nodes"`
							} `json:"comments"`
						} `json:"nodes"`
					} `json:"reviewThreads"`
				} `json:"pullRequest"`
			} `json:"repository"`
		} `json:"data"`
	}
	if json.Unmarshal(raw, &resp) != nil || resp.Data.Repository == nil || resp.Data.Repository.PullRequest == nil {
		return nil, false
	}
	nodes := resp.Data.Repository.PullRequest.ReviewThreads.Nodes
	out := make([]PRReviewThreadItem, 0, len(nodes))
	for _, n := range nodes {
		line := 0
		if n.Line != nil && *n.Line > 0 {
			line = *n.Line
		} else if n.OriginalLine != nil && *n.OriginalLine > 0 {
			line = *n.OriginalLine
		}
		side := n.DiffSide
		if side == "" {
			side = "RIGHT"
		}
		var rootID int64
		comments := make([]PRReviewCommentItem, 0, len(n.Comments.Nodes))
		for i, c := range n.Comments.Nodes {
			if i == 0 {
				rootID = c.DatabaseID
			}
			login := "ghost"
			if c.Author != nil && c.Author.Login != "" {
				login = c.Author.Login
			}
			comments = append(comments, PRReviewCommentItem{
				ID:          c.DatabaseID,
				NodeID:      c.ID,
				Path:        n.Path,
				Line:        line,
				Side:        side,
				DiffHunk:    c.DiffHunk,
				AuthorLogin: login,
				Body:        c.Body,
				HTMLURL:     c.URL,
				CreatedAt:   c.CreatedAt,
				UpdatedAt:   c.UpdatedAt,
			})
		}
		out = append(out, PRReviewThreadItem{
			ThreadNodeID: n.ID,
			RootID:       rootID,
			Path:         n.Path,
			Line:         line,
			Side:         side,
			Resolved:     n.IsResolved,
			Outdated:     n.IsOutdated,
			Comments:     comments,
		})
	}
	return out, true
}

func groupCommentsIntoThreads(comments []PRReviewCommentItem) []PRReviewThreadItem {
	byRoot := map[int64]*PRReviewThreadItem{}
	var order []int64
	for _, c := range comments {
		rootID := c.ID
		if c.InReplyToID != nil && *c.InReplyToID > 0 {
			rootID = *c.InReplyToID
		}
		th, ok := byRoot[rootID]
		if !ok {
			th = &PRReviewThreadItem{
				RootID: rootID,
				Path:   c.Path,
				Line:   c.Line,
				Side:   c.Side,
			}
			byRoot[rootID] = th
			order = append(order, rootID)
		}
		th.Comments = append(th.Comments, c)
	}
	out := make([]PRReviewThreadItem, 0, len(order))
	for _, id := range order {
		out = append(out, *byRoot[id])
	}
	return out
}

// GetCheckRunLog fetches the Actions job log for checkRunID, falling back to
// the check run's output/annotations if logs are unavailable. ANSI escapes are
// stripped and the returned text is capped to the last 32 KiB.
func (s *Service) GetCheckRunLog(ctx context.Context, token, owner, repo string, checkRunID int64) (CheckRunLog, error) {
	if strings.TrimSpace(owner) == "" || strings.TrimSpace(repo) == "" || checkRunID <= 0 {
		return CheckRunLog{}, fmt.Errorf("invalid check run parameters")
	}
	escOwner := url.PathEscape(strings.TrimSpace(owner))
	escRepo := url.PathEscape(strings.TrimSpace(repo))

	// 1. Try GitHub Actions job logs endpoint.
	logURL := fmt.Sprintf("%s/repos/%s/%s/actions/jobs/%d/logs", s.baseURL(), escOwner, escRepo, checkRunID)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, logURL, nil)
	if err != nil {
		return CheckRunLog{}, err
	}
	req.Header.Set("Accept", "application/vnd.github+json")
	req.Header.Set("X-GitHub-Api-Version", "2022-11-28")
	req.Header.Set("User-Agent", "vesper")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if res, err := s.httpClient().Do(req); err == nil {
		raw, rerr := io.ReadAll(io.LimitReader(res.Body, maxRawLogRead))
		res.Body.Close()
		if rerr == nil && res.StatusCode == http.StatusOK && len(bytes.TrimSpace(raw)) > 0 {
			cleaned, truncated := sanitizeAndCapLog(string(raw), maxCheckLogBytes)
			return CheckRunLog{
				CheckRunID: checkRunID,
				Source:     "actions_log",
				Log:        cleaned,
				Truncated:  truncated || len(raw) >= maxRawLogRead,
			}, nil
		}
	}

	// 2. Fallback to Check Run output + annotations.
	crPath := fmt.Sprintf("/repos/%s/%s/check-runs/%d", escOwner, escRepo, checkRunID)
	_, raw, err := s.restRequest(ctx, http.MethodGet, crPath, token, nil)
	if err != nil {
		return CheckRunLog{}, err
	}
	var cr struct {
		ID         int64  `json:"id"`
		Name       string `json:"name"`
		Status     string `json:"status"`
		Conclusion string `json:"conclusion"`
		Output     struct {
			Title   string `json:"title"`
			Summary string `json:"summary"`
			Text    string `json:"text"`
		} `json:"output"`
	}
	if err := json.Unmarshal(raw, &cr); err != nil {
		return CheckRunLog{}, fmt.Errorf("decode check run: %w", err)
	}

	var b strings.Builder
	if cr.Output.Title != "" {
		b.WriteString(cr.Output.Title + "\n")
	}
	if cr.Output.Summary != "" {
		b.WriteString(cr.Output.Summary + "\n")
	}
	if cr.Output.Text != "" {
		b.WriteString(cr.Output.Text + "\n")
	}

	// Best-effort annotations fetch.
	if _, annRaw, annErr := s.restRequest(ctx, http.MethodGet, crPath+"/annotations?per_page=50", token, nil); annErr == nil {
		var anns []struct {
			Path            string `json:"path"`
			StartLine       int    `json:"start_line"`
			AnnotationLevel string `json:"annotation_level"`
			Message         string `json:"message"`
		}
		if json.Unmarshal(annRaw, &anns) == nil && len(anns) > 0 {
			b.WriteString("\n--- Annotations ---\n")
			for _, a := range anns {
				fmt.Fprintf(&b, "[%s] %s:%d: %s\n", a.AnnotationLevel, a.Path, a.StartLine, a.Message)
			}
		}
	}

	cleaned, truncated := sanitizeAndCapLog(strings.TrimSpace(b.String()), maxCheckLogBytes)
	return CheckRunLog{
		CheckRunID: checkRunID,
		Name:       cr.Name,
		Status:     cr.Status,
		Conclusion: cr.Conclusion,
		Source:     "check_run_output",
		Log:        cleaned,
		Truncated:  truncated,
	}, nil
}

func sanitizeAndCapLog(s string, maxBytes int) (string, bool) {
	cleaned := ansiEscapeRe.ReplaceAllString(s, "")
	cleaned = strings.ReplaceAll(cleaned, "\r\n", "\n")
	cleaned = strings.ReplaceAll(cleaned, "\r", "\n")
	if len(cleaned) <= maxBytes {
		return cleaned, false
	}
	// Keep the tail (most recent failure output) and align on a newline boundary if possible.
	tail := cleaned[len(cleaned)-maxBytes:]
	if idx := strings.IndexByte(tail, '\n'); idx >= 0 && idx < 256 {
		tail = tail[idx+1:]
	}
	return tail, true
}

// SubmitPRReview submits a pull request review (APPROVE, REQUEST_CHANGES, or COMMENT)
// with optional inline comments to GitHub.
func (s *Service) SubmitPRReview(ctx context.Context, token, owner, repo string, number int, in SubmitReviewInput) (SubmittedReview, error) {
	event := strings.ToUpper(strings.TrimSpace(in.Event))
	if event == "" {
		event = "COMMENT"
	}
	switch event {
	case "APPROVE", "REQUEST_CHANGES", "COMMENT":
	default:
		return SubmittedReview{}, fmt.Errorf("invalid review event %q", in.Event)
	}

	payload := map[string]any{
		"event": event,
		"body":  in.Body,
	}
	if strings.TrimSpace(in.CommitID) != "" {
		payload["commit_id"] = strings.TrimSpace(in.CommitID)
	}
	if len(in.Comments) > 0 {
		comments := make([]map[string]any, 0, len(in.Comments))
		for _, c := range in.Comments {
			side := strings.ToUpper(strings.TrimSpace(c.Side))
			if side != "LEFT" && side != "RIGHT" {
				side = "RIGHT"
			}
			item := map[string]any{
				"path": c.Path,
				"line": c.Line,
				"side": side,
				"body": c.Body,
			}
			if c.StartLine != nil && *c.StartLine > 0 && *c.StartLine < c.Line {
				item["start_line"] = *c.StartLine
				startSide := strings.ToUpper(strings.TrimSpace(c.StartSide))
				if startSide != "LEFT" && startSide != "RIGHT" {
					startSide = side
				}
				item["start_side"] = startSide
			}
			comments = append(comments, item)
		}
		payload["comments"] = comments
	}

	path := fmt.Sprintf("/repos/%s/%s/pulls/%d/reviews", url.PathEscape(owner), url.PathEscape(repo), number)
	_, raw, err := s.restRequest(ctx, http.MethodPost, path, token, payload)
	if err != nil {
		return SubmittedReview{}, err
	}
	var out SubmittedReview
	if err := json.Unmarshal(raw, &out); err != nil {
		return SubmittedReview{}, fmt.Errorf("decode submitted review: %w", err)
	}
	return out, nil
}

// ReplyToReviewComment posts a reply to an existing inline pull request review comment.
func (s *Service) ReplyToReviewComment(ctx context.Context, token, owner, repo string, number int, inReplyToID int64, body string) (PRReviewCommentItem, error) {
	body = strings.TrimSpace(body)
	if body == "" || inReplyToID <= 0 {
		return PRReviewCommentItem{}, fmt.Errorf("reply body and in_reply_to_id are required")
	}
	path := fmt.Sprintf("/repos/%s/%s/pulls/%d/comments/%d/replies", url.PathEscape(owner), url.PathEscape(repo), number, inReplyToID)
	_, raw, err := s.restRequest(ctx, http.MethodPost, path, token, map[string]string{"body": body})
	if err != nil {
		return PRReviewCommentItem{}, err
	}
	var gh struct {
		ID          int64     `json:"id"`
		NodeID      string    `json:"node_id"`
		InReplyToID *int64    `json:"in_reply_to_id"`
		Path        string    `json:"path"`
		Line        *int      `json:"line"`
		Side        string    `json:"side"`
		DiffHunk    string    `json:"diff_hunk"`
		Body        string    `json:"body"`
		HTMLURL     string    `json:"html_url"`
		CreatedAt   time.Time `json:"created_at"`
		UpdatedAt   time.Time `json:"updated_at"`
		User        *struct {
			Login string `json:"login"`
		} `json:"user"`
	}
	if err := json.Unmarshal(raw, &gh); err != nil {
		return PRReviewCommentItem{}, fmt.Errorf("decode reply comment: %w", err)
	}
	line := 0
	if gh.Line != nil {
		line = *gh.Line
	}
	login := "ghost"
	if gh.User != nil && gh.User.Login != "" {
		login = gh.User.Login
	}
	return PRReviewCommentItem{
		ID:          gh.ID,
		NodeID:      gh.NodeID,
		InReplyToID: gh.InReplyToID,
		Path:        gh.Path,
		Line:        line,
		Side:        gh.Side,
		DiffHunk:    gh.DiffHunk,
		AuthorLogin: login,
		Body:        gh.Body,
		HTMLURL:     gh.HTMLURL,
		CreatedAt:   gh.CreatedAt,
		UpdatedAt:   gh.UpdatedAt,
	}, nil
}

const (
	resolveReviewThreadMutation = `mutation ResolveReviewThread($threadId: ID!) {
  resolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}`
	unresolveReviewThreadMutation = `mutation UnresolveReviewThread($threadId: ID!) {
  unresolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}`
)

// ResolveReviewThread resolves or unresolves a GitHub pull request review thread by its GraphQL node ID.
func (s *Service) ResolveReviewThread(ctx context.Context, token, threadNodeID string, resolved bool) error {
	threadNodeID = strings.TrimSpace(threadNodeID)
	if threadNodeID == "" {
		return fmt.Errorf("thread_node_id is required")
	}
	q := resolveReviewThreadMutation
	if !resolved {
		q = unresolveReviewThreadMutation
	}
	raw, err := s.graphQL(ctx, token, q, map[string]any{"threadId": threadNodeID})
	if err != nil {
		return err
	}
	var resp struct {
		Errors []struct {
			Message string `json:"message"`
		} `json:"errors"`
	}
	if err := json.Unmarshal(raw, &resp); err != nil {
		return fmt.Errorf("decode GraphQL response: %w", err)
	}
	if len(resp.Errors) > 0 {
		return fmt.Errorf("GitHub GraphQL error: %s", resp.Errors[0].Message)
	}
	return nil
}
