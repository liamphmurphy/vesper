package httpapi

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
)

func TestPRWorkbenchHTTPPreReviewGatingAndMCPFlow(t *testing.T) {
	t.Parallel()
	var submittedReviews atomic.Int32
	ghServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/graphql":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"data": map[string]any{
					"viewer": map[string]any{"login": "liamphmurphy"},
					"reviewRequested": map[string]any{"nodes": []map[string]any{
						{
							"id": "PR_1", "number": 42, "title": "Add token cache",
							"url": "https://github.com/acme/vesper/pull/42", "isDraft": false,
							"additions": 30, "deletions": 4, "changedFiles": 1,
							"headRefName": "feat/token-cache", "baseRefName": "main",
							"headRefOid": "abc1234567890", "reviewDecision": "REVIEW_REQUIRED",
							"createdAt": "2026-11-29T10:00:00Z", "updatedAt": "2026-11-30T01:00:00Z",
							"repository": map[string]any{"nameWithOwner": "acme/vesper"},
							"author":     map[string]any{"login": "julia"},
						},
					}},
					"authored": map[string]any{"nodes": []any{}},
				},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"number": 42, "title": "Add token cache", "body": "Caches tokens.", "state": "open",
				"html_url": "https://github.com/acme/vesper/pull/42", "additions": 30, "deletions": 4, "changed_files": 1,
				"user": map[string]any{"login": "julia"},
				"head": map[string]any{"ref": "feat/token-cache", "sha": "abc1234567890"},
				"base": map[string]any{"ref": "main", "sha": "def0000000000"},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/commits":
			_ = json.NewEncoder(w).Encode([]map[string]any{
				{"sha": "abc1234567890", "commit": map[string]any{"message": "feat: add cache", "author": map[string]any{"name": "Julia", "date": "2026-11-30T00:00:00Z"}}},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/files":
			_ = json.NewEncoder(w).Encode([]map[string]any{
				{
					"filename": "server/auth.go", "status": "modified", "additions": 6, "deletions": 0,
					"patch": "@@ -10,0 +11,4 @@\n+func queryUser(db DB, name string) {\n+    q := fmt.Sprintf(\"SELECT * FROM users WHERE name = '%s'\", name)\n+    _ = db.Exec(q)\n+}",
				},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/abc1234567890/check-runs":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"check_runs": []map[string]any{
					{"id": 9001, "name": "go test", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/acme/vesper/runs/9001"},
				},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/actions/jobs/9001/logs":
			w.Header().Set("Content-Type", "text/plain")
			_, _ = w.Write([]byte("FAIL TestAuthCache: expected 200 got 500\n"))
		case r.Method == http.MethodGet && (r.URL.Path == "/repos/acme/vesper/pulls/42/comments" || r.URL.Path == "/repos/acme/vesper/pulls/42/reviews"):
			_ = json.NewEncoder(w).Encode([]any{})
		case r.Method == http.MethodPost && r.URL.Path == "/repos/acme/vesper/pulls/42/reviews":
			submittedReviews.Add(1)
			_ = json.NewEncoder(w).Encode(map[string]any{"id": 777, "state": "CHANGES_REQUESTED", "html_url": "https://github.com/acme/vesper/pull/42#pullrequestreview-777"})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ghServer.Close()

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.GitHubAPIURL = ghServer.URL
		s.GitHubPR = &githubpr.Service{BaseURL: ghServer.URL, HTTP: ghServer.Client()}
	})

	// Seed workspace git:pat secret.
	e.want("PUT", "/secrets", map[string]any{
		"name":  "git:pat",
		"value": "ghp_testtoken1234567890",
	}, http.StatusOK)

	// 1. List workbench PRs & open PR detail.
	listed := e.want("GET", "/github/prs?scope=all&refresh=1", nil, http.StatusOK)
	if listed["configured"] != true || len(listed["items"].([]any)) != 1 {
		t.Fatalf("expected 1 workbench PR, got %v", listed)
	}
	detail := e.want("GET", "/github/prs/acme/vesper/42", nil, http.StatusOK)
	if detail["pr"].(map[string]any)["title"] != "Add token cache" {
		t.Fatalf("unexpected PR detail: %v", detail)
	}

	// 2. Fetch failing check run log.
	logResp := e.want("GET", "/github/prs/acme/vesper/42/checks/9001/log", nil, http.StatusOK)
	if !strings.Contains(logResp["log"].(string), "FAIL TestAuthCache") {
		t.Fatalf("expected check log content, got %v", logResp)
	}

	// 3. Run parallel 4-angle pre-review -> SQL interpolation & missing tests flagged.
	pre := e.want("POST", "/github/prs/acme/vesper/42/prereview", map[string]any{}, http.StatusOK)
	suggestions := pre["comments"].([]any)
	if len(suggestions) == 0 {
		t.Fatalf("expected pinned pre-review suggestions, got %v", pre)
	}
	firstID := suggestions[0].(map[string]any)["id"].(string)
	promoted := e.want("POST", "/github/prs/comments/"+firstID+"/promote", map[string]any{}, http.StatusOK)
	if promoted["status"] != "promoted" {
		t.Fatalf("expected promoted status, got %v", promoted)
	}

	// 4. Persona MCP tools: get_pr_diff, list_pr_checks, propose_pr_review (must NOT submit directly!).
	chat := e.want("POST", "/chats", map[string]any{"title": "PR review chat"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, diffOut := e.tool(token, "get_pr_diff", map[string]any{"owner": "acme", "repo": "vesper", "number": 42})
	if code != 200 || len(diffOut["files"].([]any)) != 1 {
		t.Fatalf("get_pr_diff %d %v", code, diffOut)
	}
	code, checksOut := e.tool(token, "list_pr_checks", map[string]any{"owner": "acme", "repo": "vesper", "number": 42, "include_failing_logs": true})
	if code != 200 || len(checksOut["check_runs"].([]any)) != 1 || len(checksOut["logs"].([]any)) != 1 {
		t.Fatalf("list_pr_checks %d %v", code, checksOut)
	}
	if ci, _ := checksOut["ci"].(map[string]any); ci["state"] != "failing" || ci["failing"] != float64(1) {
		t.Fatalf("list_pr_checks ci = %v, want the failing go test rolled up", checksOut["ci"])
	}
	code, propOut := e.tool(token, "propose_pr_review", map[string]any{
		"owner": "acme", "repo": "vesper", "number": 42,
		"event": "REQUEST_CHANGES",
		"body":  "Please parameterize the SQL query before merging.",
		"comments": []map[string]any{
			{"path": "server/auth.go", "line": 12, "side": "RIGHT", "body": "SQL injection risk: use bound params."},
		},
	})
	if code != 200 || propOut["status"] != "pending_approval" {
		t.Fatalf("propose_pr_review %d %v", code, propOut)
	}
	if submittedReviews.Load() != 0 {
		t.Fatalf("propose_pr_review must NEVER submit directly to GitHub")
	}

	// 5. Human explicitly approves and submits the staged review -> GitHub API called once.
	reviewID := propOut["review"].(map[string]any)["id"].(string)
	sub := e.want("POST", "/github/prs/reviews/"+reviewID+"/submit", map[string]any{}, http.StatusOK)
	if sub["review"].(map[string]any)["status"] != "submitted" || submittedReviews.Load() != 1 {
		t.Fatalf("expected submitted review with 1 GitHub call, got %v count=%d", sub, submittedReviews.Load())
	}
}

// A reviewer's viewed marks are kept per file and per diff: the guide in the
// PR detail leads with the risky hunk, a viewed file stays viewed across a
// push that didn't touch it, and one the push changed asks to be read again.
func TestPRWorkbenchGuidedReviewViewedMarksFollowTheDiff(t *testing.T) {
	t.Parallel()
	var loginPatch atomic.Value
	loginPatch.Store("@@ -10,0 +11,2 @@\n+func login(db DB) {\n+    go func() { refresh() }()")
	ghServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/graphql":
			_ = json.NewEncoder(w).Encode(map[string]any{"data": map[string]any{}})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/7":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"number": 7, "title": "Refresh sessions in the background", "state": "open",
				"html_url": "https://github.com/acme/vesper/pull/7", "additions": 3, "deletions": 0, "changed_files": 3,
				"user": map[string]any{"login": "julia"},
				"head": map[string]any{"ref": "feat/refresh", "sha": "abc1234567890"},
				"base": map[string]any{"ref": "main", "sha": "def0000000000"},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/7/files":
			_ = json.NewEncoder(w).Encode([]map[string]any{
				{"filename": "README.md", "status": "modified", "additions": 1, "deletions": 0, "patch": "@@ -1,0 +2,1 @@\n+Sessions refresh themselves."},
				{"filename": "go.sum", "status": "modified", "additions": 1, "deletions": 0, "patch": "@@ -1,0 +2,1 @@\n+example.test/mod v1.0.0 h1:abc"},
				{"filename": "server/internal/auth/login.go", "status": "modified", "additions": 2, "deletions": 0, "patch": loginPatch.Load().(string)},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/abc1234567890/check-runs":
			_ = json.NewEncoder(w).Encode(map[string]any{"check_runs": []map[string]any{
				{"id": 1, "name": "go test", "status": "completed", "conclusion": "failure"},
			}})
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/repos/acme/vesper/pulls/7/"):
			_ = json.NewEncoder(w).Encode([]any{})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ghServer.Close()

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}
	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.GitHubAPIURL = ghServer.URL
		s.GitHubPR = &githubpr.Service{BaseURL: ghServer.URL, HTTP: ghServer.Client()}
	})
	e.want("PUT", "/secrets", map[string]any{"name": "git:pat", "value": "ghp_testtoken1234567890"}, http.StatusOK)

	const login = "server/internal/auth/login.go"
	guideOf := func() map[string]any {
		t.Helper()
		detail := e.want("GET", "/github/prs/acme/vesper/7", nil, http.StatusOK)
		guide, ok := detail["guide"].(map[string]any)
		if !ok {
			t.Fatalf("PR detail has no guide: %v", detail)
		}
		return guide
	}
	fileOf := func(guide map[string]any, path string) map[string]any {
		t.Helper()
		for _, f := range guide["files"].([]any) {
			if f := f.(map[string]any); f["path"] == path {
				return f
			}
		}
		t.Fatalf("guide has no file %s: %v", path, guide["files"])
		return nil
	}
	setViewed := func(path, hash string, viewed bool) {
		t.Helper()
		e.want("PUT", "/github/prs/acme/vesper/7/viewed", map[string]any{"path": path, "patch_hash": hash, "viewed": viewed}, http.StatusOK)
	}

	guide := guideOf()
	stops := guide["stops"].([]any)
	first := stops[0].(map[string]any)
	if len(stops) != 2 || first["path"] != login || first["level"] != "high" {
		t.Fatalf("want the untested auth hunk first and no stop for go.sum, got %v", stops)
	}
	if got := fileOf(guide, "go.sum"); got["category"] != "mechanical" || got["mechanical_reason"] != "Lockfile" {
		t.Fatalf("go.sum = %v, want a mechanical lockfile", got)
	}
	summary := guide["summary"].(map[string]any)
	if failing := summary["failing_checks"].([]any); len(failing) != 1 || failing[0] != "go test" {
		t.Fatalf("summary %v doesn't name the failing check", summary)
	}

	for _, path := range []string{login, "README.md"} {
		f := fileOf(guide, path)
		if f["view"] != "unviewed" {
			t.Fatalf("%s starts %v, want unviewed", path, f["view"])
		}
		setViewed(path, f["patch_hash"].(string), true)
	}
	guide = guideOf()
	if v := guide["summary"].(map[string]any)["viewed"]; v != float64(2) {
		t.Fatalf("viewed = %v after marking two files", v)
	}

	// A push rewrites the auth hunk and leaves the README alone.
	loginPatch.Store("@@ -10,0 +11,2 @@\n+func login(db DB) {\n+    refresh()")
	guide = guideOf()
	if v := fileOf(guide, login)["view"]; v != "changed" {
		t.Fatalf("the rewritten file is %v after the push, want changed", v)
	}
	if v := fileOf(guide, "README.md")["view"]; v != "viewed" {
		t.Fatalf("the untouched file is %v after the push, want viewed", v)
	}

	// Viewing it again acknowledges the new diff; clearing the mark un-views it.
	setViewed(login, fileOf(guide, login)["patch_hash"].(string), true)
	if v := fileOf(guideOf(), login)["view"]; v != "viewed" {
		t.Fatalf("re-viewed file is %v, want viewed", v)
	}
	setViewed(login, "", false)
	if v := fileOf(guideOf(), login)["view"]; v != "unviewed" {
		t.Fatalf("cleared file is %v, want unviewed", v)
	}
	e.want("PUT", "/github/prs/acme/vesper/7/viewed", map[string]any{"path": login, "viewed": true}, http.StatusUnprocessableEntity)
	e.want("PUT", "/github/prs/acme/vesper/7/viewed", map[string]any{"patch_hash": "abc", "viewed": true}, http.StatusUnprocessableEntity)

	// Personas read the same guide, including the person's viewed marks.
	chat := e.want("POST", "/chats", map[string]any{"title": "Guided review chat"}, http.StatusCreated)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))
	code, out := e.tool(token, "get_pr_review_guide", map[string]any{"owner": "acme", "repo": "vesper", "number": 7, "max_stops": 1})
	if code != 200 {
		t.Fatalf("get_pr_review_guide %d %v", code, out)
	}
	toolGuide := out["guide"].(map[string]any)
	if s := toolGuide["stops"].([]any); len(s) != 1 || s[0].(map[string]any)["path"] != login || out["stops_omitted"] != float64(1) {
		t.Fatalf("get_pr_review_guide should return the riskiest stop and count the rest: %v", out)
	}
	if v := fileOf(toolGuide, "README.md")["view"]; v != "viewed" {
		t.Fatalf("the persona's guide lost the person's viewed mark: %v", v)
	}
}

func TestPRWorkbenchConcurrentSubmitAndRetryAfterFailure(t *testing.T) {
	t.Parallel()
	var failGitHub atomic.Bool
	var blockSubmit atomic.Bool
	var concurrentSubmitCalls atomic.Int32
	submitStarted := make(chan struct{}, 4)
	releaseSubmit := make(chan struct{})

	ghServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.Method == http.MethodPost && r.URL.Path == "/repos/acme/vesper/pulls/42/reviews" {
			if failGitHub.Load() {
				w.WriteHeader(http.StatusBadGateway)
				_ = json.NewEncoder(w).Encode(map[string]any{"message": "upstream unavailable"})
				return
			}
			concurrentSubmitCalls.Add(1)
			if blockSubmit.Load() {
				submitStarted <- struct{}{}
				<-releaseSubmit
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"id":       888,
				"state":    "APPROVED",
				"html_url": "https://github.com/acme/vesper/pull/42#pullrequestreview-888",
			})
			return
		}
		http.NotFound(w, r)
	}))
	defer ghServer.Close()

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.GitHubAPIURL = ghServer.URL
		s.GitHubPR = &githubpr.Service{BaseURL: ghServer.URL, HTTP: ghServer.Client()}
	})
	e.want("PUT", "/secrets", map[string]any{"name": "git:pat", "value": "ghp_testtoken1234567890"}, http.StatusOK)

	// Create a draft review.
	draft := e.want("PUT", "/github/prs/acme/vesper/42/review", map[string]any{
		"head_sha": "abc1234",
		"event":    "APPROVE",
		"body":     "Looks good!",
	}, http.StatusOK)
	reviewID := draft["id"].(string)

	// 1. Transient GitHub failure must revert status back to 'draft' so a retry succeeds.
	failGitHub.Store(true)
	failCode, _ := e.do("POST", "/github/prs/reviews/"+reviewID+"/submit", map[string]any{})
	if failCode == http.StatusOK {
		t.Fatalf("expected error on GitHub 502, got 200")
	}
	wbStore := &githubpr.WorkbenchStore{Pool: e.pool}
	revAfterFail, _, err := wbStore.GetReview(context.Background(), e.me.WorkspaceID, e.me.ID, uuid.MustParse(reviewID))
	if err != nil {
		t.Fatalf("GetReview after failure: %v", err)
	}
	if revAfterFail.Status != "draft" {
		t.Fatalf("status after GitHub failure = %q, want draft", revAfterFail.Status)
	}

	// 2. Two concurrent submit requests: first calls GitHub, second gets 409 Conflict,
	//    and GitHub receives exactly ONE SubmitPRReview call.
	failGitHub.Store(false)
	blockSubmit.Store(true)

	var firstStatus int
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		firstStatus, _ = e.do("POST", "/github/prs/reviews/"+reviewID+"/submit", map[string]any{})
	}()

	select {
	case <-submitStarted:
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for first submit to reach GitHub")
	}

	// Second concurrent request while first is in flight must receive 409 Conflict.
	secondStatus, _ := e.do("POST", "/github/prs/reviews/"+reviewID+"/submit", map[string]any{})
	if secondStatus != http.StatusConflict {
		close(releaseSubmit)
		wg.Wait()
		t.Fatalf("second concurrent submit status = %d, want 409 Conflict", secondStatus)
	}

	close(releaseSubmit)
	wg.Wait()

	if firstStatus != http.StatusOK {
		t.Fatalf("first submit status = %d, want 200 OK", firstStatus)
	}
	if got := concurrentSubmitCalls.Load(); got != 1 {
		t.Fatalf("GitHub SubmitPRReview calls = %d, want 1", got)
	}
	revFinal, _, err := wbStore.GetReview(context.Background(), e.me.WorkspaceID, e.me.ID, uuid.MustParse(reviewID))
	if err != nil {
		t.Fatalf("GetReview final: %v", err)
	}
	if revFinal.Status != "submitted" {
		t.Fatalf("final review status = %q, want submitted", revFinal.Status)
	}
}

func TestPRWorkbenchMergeAtReviewedHead(t *testing.T) {
	t.Parallel()
	var mergeCalls atomic.Int32
	var mergedMethod atomic.Value
	ghServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/graphql":
			_ = json.NewEncoder(w).Encode(map[string]any{"data": map[string]any{}})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/7":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"number": 7, "title": "Add merge", "state": "open", "mergeable": true, "mergeable_state": "clean",
				"user": map[string]any{"login": "liam"},
				"head": map[string]any{"ref": "feat/merge", "sha": "head777"},
				"base": map[string]any{"ref": "main", "sha": "base000"},
			})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/head777/check-runs":
			_ = json.NewEncoder(w).Encode(map[string]any{"check_runs": []map[string]any{
				{"id": 1, "name": "go test", "status": "completed", "conclusion": "success"},
			}})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/head777/status":
			_ = json.NewEncoder(w).Encode(map[string]any{"statuses": []any{}})
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper":
			_ = json.NewEncoder(w).Encode(map[string]any{"allow_squash_merge": true, "allow_merge_commit": true, "allow_rebase_merge": true, "permissions": map[string]any{"push": true}})
		case r.Method == http.MethodPut && r.URL.Path == "/repos/acme/vesper/pulls/7/merge":
			mergeCalls.Add(1)
			var body map[string]any
			_ = json.NewDecoder(r.Body).Decode(&body)
			if body["sha"] != "head777" {
				w.WriteHeader(http.StatusConflict)
				_ = json.NewEncoder(w).Encode(map[string]any{"message": "Head branch was modified. Review and try the merge again."})
				return
			}
			mergedMethod.Store(body["merge_method"])
			_ = json.NewEncoder(w).Encode(map[string]any{"sha": "merged999", "merged": true, "message": "Pull Request successfully merged"})
		case r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, "/repos/acme/vesper/pulls/7/"):
			_ = json.NewEncoder(w).Encode([]any{})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ghServer.Close()

	rawKey := make([]byte, 32)
	_, _ = rand.Read(rawKey)
	box, err := secrets.NewBox(base64.StdEncoding.EncodeToString(rawKey))
	if err != nil {
		t.Fatalf("secrets box: %v", err)
	}
	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Secrets = &secrets.Service{Q: s.Q, Box: box}
		s.GitHubAPIURL = ghServer.URL
		s.GitHubPR = &githubpr.Service{BaseURL: ghServer.URL, HTTP: ghServer.Client()}
	})
	e.want("PUT", "/secrets", map[string]any{"name": "git:pat", "value": "ghp_testtoken1234567890"}, http.StatusOK)

	detail := e.want("GET", "/github/prs/acme/vesper/7", nil, http.StatusOK)
	pr := detail["pr"].(map[string]any)
	if ci := pr["ci"].(map[string]any); ci["state"] != "passing" || ci["total"] != float64(1) {
		t.Fatalf("detail ci = %v, want one passing check", ci)
	}
	if methods := pr["merge_methods"].([]any); len(methods) != 3 || methods[0] != "squash" {
		t.Fatalf("detail merge_methods = %v, want squash first of three", methods)
	}

	// Without the reviewed head there's nothing to pin the merge to, so it never reaches GitHub.
	e.want("POST", "/github/prs/acme/vesper/7/merge", map[string]any{"method": "squash"}, http.StatusUnprocessableEntity)
	if mergeCalls.Load() != 0 {
		t.Fatalf("a merge without expected_head_sha reached GitHub")
	}
	// A head that moved since review is refused as a conflict.
	e.want("POST", "/github/prs/acme/vesper/7/merge", map[string]any{"method": "squash", "expected_head_sha": "older1"}, http.StatusConflict)

	res := e.want("POST", "/github/prs/acme/vesper/7/merge", map[string]any{"method": "squash", "expected_head_sha": "head777"}, http.StatusOK)
	if res["merged"] != true || res["sha"] != "merged999" || res["method"] != "squash" || mergedMethod.Load() != "squash" {
		t.Fatalf("merge response = %v (GitHub saw method %v)", res, mergedMethod.Load())
	}
}
