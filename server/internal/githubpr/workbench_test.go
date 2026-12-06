package githubpr_test

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestWorkbenchGitHubClientMethods(t *testing.T) {
	var gqlCalls atomic.Int32
	var submittedPayload map[string]any
	var resolvedMutations []string

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/graphql":
			gqlCalls.Add(1)
			raw, _ := io.ReadAll(r.Body)
			var req struct {
				Query     string         `json:"query"`
				Variables map[string]any `json:"variables"`
			}
			_ = json.Unmarshal(raw, &req)
			w.Header().Set("Content-Type", "application/json")

			switch {
			case strings.Contains(req.Query, "unresolveReviewThread"):
				resolvedMutations = append(resolvedMutations, "unresolve:"+req.Variables["threadId"].(string))
				_, _ = io.WriteString(w, `{"data":{"unresolveReviewThread":{"thread":{"id":"PRRT_1","isResolved":false}}}}`)
			case strings.Contains(req.Query, "resolveReviewThread"):
				resolvedMutations = append(resolvedMutations, "resolve:"+req.Variables["threadId"].(string))
				_, _ = io.WriteString(w, `{"data":{"resolveReviewThread":{"thread":{"id":"PRRT_1","isResolved":true}}}}`)
			case strings.Contains(req.Query, "PRDetailThreads"):
				_, _ = io.WriteString(w, `{
					"data": {
						"repository": {
							"pullRequest": {
								"reviewThreads": {
									"nodes": [{
										"id": "PRRT_1",
										"isResolved": false,
										"isOutdated": false,
										"path": "server/app.go",
										"line": 22,
										"diffSide": "RIGHT",
										"comments": {
											"nodes": [{
												"databaseId": 9001,
												"id": "PRRC_1",
												"body": "Check nil error here",
												"url": "https://github.com/acme/vesper/pull/42#discussion_r9001",
												"diffHunk": "@@ -20,3 +20,4 @@",
												"createdAt": "2026-11-30T01:00:00Z",
												"updatedAt": "2026-11-30T01:00:00Z",
												"author": {"login": "alice"}
											}]
										}
									}]
								}
							}
						}
					}
				}`)
			default:
				// WorkbenchPRs query
				_ = json.NewEncoder(w).Encode(map[string]any{
					"data": map[string]any{
						"viewer": map[string]any{"login": "liam"},
						"reviewRequested": map[string]any{
							"nodes": []any{
								map[string]any{
									"number":         42,
									"title":          "feat: PR workbench",
									"url":            "https://github.com/acme/vesper/pull/42",
									"state":          "OPEN",
									"isDraft":        false,
									"additions":      180,
									"deletions":      24,
									"changedFiles":   5,
									"reviewDecision": "REVIEW_REQUIRED",
									"headRefName":    "feat/pr-workbench",
									"baseRefName":    "main",
									"headRefOid":     "deadbeef123",
									"createdAt":      "2026-11-29T10:00:00Z",
									"updatedAt":      "2026-11-30T02:00:00Z",
									"repository":     map[string]any{"nameWithOwner": "acme/vesper"},
									"author":         map[string]any{"login": "alex", "avatarUrl": "https://example.com/a.png"},
									"comments":       map[string]any{"totalCount": 3},
									"reviewThreads":  map[string]any{"totalCount": 2, "nodes": []any{map[string]any{"isResolved": false}, map[string]any{"isResolved": true}}},
									"commits":        map[string]any{"nodes": []any{map[string]any{"commit": map[string]any{"statusCheckRollup": map[string]any{"state": "FAILURE"}}}}},
									"reviewRequests": map[string]any{"nodes": []any{map[string]any{"requestedReviewer": map[string]any{"__typename": "User", "login": "liam"}}}},
								},
							},
						},
						"authored": map[string]any{
							"nodes": []any{
								map[string]any{
									"number":         43,
									"title":          "fix: check logs",
									"url":            "https://github.com/acme/vesper/pull/43",
									"state":          "OPEN",
									"isDraft":        true,
									"additions":      30,
									"deletions":      5,
									"changedFiles":   2,
									"reviewDecision": "APPROVED",
									"headRefName":    "fix/check-logs",
									"baseRefName":    "main",
									"headRefOid":     "cafebabe456",
									"createdAt":      "2026-11-28T10:00:00Z",
									"updatedAt":      "2026-11-30T01:00:00Z",
									"repository":     map[string]any{"nameWithOwner": "acme/vesper"},
									"author":         map[string]any{"login": "liam"},
									"comments":       map[string]any{"totalCount": 0},
									"reviewThreads":  map[string]any{"totalCount": 0, "nodes": []any{}},
									"commits":        map[string]any{"nodes": []any{map[string]any{"commit": map[string]any{"statusCheckRollup": map[string]any{"state": "SUCCESS"}}}}},
									"reviewRequests": map[string]any{"nodes": []any{}},
								},
							},
						},
					},
				})
			}

		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42":
			_, _ = io.WriteString(w, `{
				"number": 42, "title": "feat: PR workbench", "body": "PR description",
				"html_url": "https://github.com/acme/vesper/pull/42", "state": "open", "draft": false, "merged": false,
				"additions": 180, "deletions": 24, "changed_files": 2,
				"created_at": "2026-11-29T10:00:00Z", "updated_at": "2026-11-30T02:00:00Z",
				"user": {"login": "alex"},
				"head": {"ref": "feat/pr-workbench", "sha": "deadbeef123"},
				"base": {"ref": "main", "sha": "base000"}
			}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/commits":
			_, _ = io.WriteString(w, `[{"sha":"deadbeef123","html_url":"https://github.com/acme/vesper/commit/deadbeef123","commit":{"message":"add workbench","author":{"name":"Alex","date":"2026-11-30T01:00:00Z"}},"author":{"login":"alex"}}]`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/files":
			_, _ = io.WriteString(w, `[{"filename":"server/app.go","status":"modified","additions":10,"deletions":2,"changes":12,"patch":"@@ -18,3 +18,6 @@\n func run() {\n+\t_ = doThing()\n }"}]`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/deadbeef123/check-runs":
			_, _ = io.WriteString(w, `{"check_runs":[{"id":555,"name":"go-test","status":"completed","conclusion":"failure","output":{"title":"Tests failed","summary":"FAIL TestWorkbench"}}]}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/reviews":
			_, _ = io.WriteString(w, `[{"id":701,"state":"COMMENTED","body":"Looks good overall","submitted_at":"2026-11-30T01:30:00Z","user":{"login":"alice"}}]`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/42/comments":
			_, _ = io.WriteString(w, `[{"id":9001,"node_id":"PRRC_1","path":"server/app.go","line":22,"side":"RIGHT","body":"Check nil error here","created_at":"2026-11-30T01:00:00Z","updated_at":"2026-11-30T01:00:00Z","user":{"login":"alice"}}]`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/actions/jobs/555/logs":
			// Include ANSI color codes and > 32 KiB of text to verify sanitization & tail cap.
			_, _ = io.WriteString(w, strings.Repeat("old log line\n", 4000)+"\x1b[31mFAIL: TestWorkbench\x1b[0m\n")
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/actions/jobs/556/logs":
			w.WriteHeader(http.StatusNotFound)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/check-runs/556":
			_, _ = io.WriteString(w, `{"id":556,"name":"lint","status":"completed","conclusion":"failure","output":{"title":"Lint error","summary":"1 issue found","text":"\u001b[33munused var x\u001b[0m"}}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/check-runs/556/annotations":
			_, _ = io.WriteString(w, `[{"path":"server/app.go","start_line":19,"annotation_level":"failure","message":"x declared and not used"}]`)
		case r.Method == http.MethodPost && r.URL.Path == "/repos/acme/vesper/pulls/42/reviews":
			raw, _ := io.ReadAll(r.Body)
			_ = json.Unmarshal(raw, &submittedPayload)
			_, _ = io.WriteString(w, `{"id":8001,"state":"REQUEST_CHANGES","body":"Please fix","html_url":"https://github.com/acme/vesper/pull/42#pullrequestreview-8001","commit_id":"deadbeef123","submitted_at":"2026-11-30T03:00:00Z"}`)
		case r.Method == http.MethodPost && r.URL.Path == "/repos/acme/vesper/pulls/42/comments/9001/replies":
			_, _ = io.WriteString(w, `{"id":9002,"node_id":"PRRC_2","in_reply_to_id":9001,"path":"server/app.go","line":22,"side":"RIGHT","body":"Fixed in latest commit","created_at":"2026-11-30T03:05:00Z","updated_at":"2026-11-30T03:05:00Z","user":{"login":"liam"}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	svc := &githubpr.Service{BaseURL: srv.URL, TTL: time.Minute}
	ctx := context.Background()
	ws := uuid.New()

	// 1. ListWorkbenchPRs
	feed, err := svc.ListWorkbenchPRs(ctx, ws, "ghp_tok", "all", false)
	if err != nil {
		t.Fatalf("ListWorkbenchPRs: %v", err)
	}
	if len(feed.Items) != 2 {
		t.Fatalf("expected 2 PR items, got %d", len(feed.Items))
	}
	if feed.Items[0].Number != 42 || feed.Items[0].CIState != "failing" || feed.Items[0].UnresolvedThreadCount != 1 || !feed.Items[0].ReviewRequested {
		t.Fatalf("unexpected first PR item: %+v", feed.Items[0])
	}
	if feed.Items[1].Number != 43 || feed.Items[1].CIState != "passing" || !feed.Items[1].Authored || !feed.Items[1].Draft {
		t.Fatalf("unexpected second PR item: %+v", feed.Items[1])
	}

	// Cache hit
	before := gqlCalls.Load()
	if _, err := svc.ListWorkbenchPRs(ctx, ws, "ghp_tok", "all", false); err != nil {
		t.Fatalf("cached ListWorkbenchPRs: %v", err)
	}
	if gqlCalls.Load() != before {
		t.Fatalf("expected cache hit, calls went %d -> %d", before, gqlCalls.Load())
	}

	// 2. GetPRDetail
	detail, err := svc.GetPRDetail(ctx, "ghp_tok", "acme", "vesper", 42)
	if err != nil {
		t.Fatalf("GetPRDetail: %v", err)
	}
	if detail.HeadSHA != "deadbeef123" || len(detail.Commits) != 1 || len(detail.Files) != 1 || len(detail.CheckRuns) != 1 || len(detail.Reviews) != 1 || len(detail.Threads) != 1 {
		t.Fatalf("unexpected detail: commits=%d files=%d checks=%d reviews=%d threads=%d",
			len(detail.Commits), len(detail.Files), len(detail.CheckRuns), len(detail.Reviews), len(detail.Threads))
	}
	if detail.Threads[0].ThreadNodeID != "PRRT_1" || detail.Threads[0].Resolved {
		t.Fatalf("unexpected thread metadata: %+v", detail.Threads[0])
	}

	// 3. GetCheckRunLog (actions log with ANSI stripping + cap)
	logRes, err := svc.GetCheckRunLog(ctx, "ghp_tok", "acme", "vesper", 555)
	if err != nil {
		t.Fatalf("GetCheckRunLog actions: %v", err)
	}
	if logRes.Source != "actions_log" || !logRes.Truncated {
		t.Fatalf("expected truncated actions_log, got %+v", logRes)
	}
	if strings.Contains(logRes.Log, "\x1b[") || !strings.Contains(logRes.Log, "FAIL: TestWorkbench") {
		t.Fatalf("expected ANSI stripped tail containing FAIL, got tail=%q", logRes.Log[max(0, len(logRes.Log)-80):])
	}
	if len(logRes.Log) > 32*1024 {
		t.Fatalf("log exceeded 32 KiB cap: %d", len(logRes.Log))
	}

	// 4. GetCheckRunLog fallback to check-run output + annotations
	fallbackLog, err := svc.GetCheckRunLog(ctx, "ghp_tok", "acme", "vesper", 556)
	if err != nil {
		t.Fatalf("GetCheckRunLog fallback: %v", err)
	}
	if fallbackLog.Source != "check_run_output" || strings.Contains(fallbackLog.Log, "\x1b[") || !strings.Contains(fallbackLog.Log, "x declared and not used") {
		t.Fatalf("unexpected fallback log: %+v", fallbackLog)
	}

	// 5. SubmitPRReview
	submitted, err := svc.SubmitPRReview(ctx, "ghp_tok", "acme", "vesper", 42, githubpr.SubmitReviewInput{
		Event:    "REQUEST_CHANGES",
		Body:     "Please fix",
		CommitID: "deadbeef123",
		Comments: []githubpr.SubmitReviewComment{{Path: "server/app.go", Line: 19, Side: "RIGHT", Body: "Handle error"}},
	})
	if err != nil {
		t.Fatalf("SubmitPRReview: %v", err)
	}
	if submitted.ID != 8001 || submitted.State != "REQUEST_CHANGES" || submittedPayload["event"] != "REQUEST_CHANGES" {
		t.Fatalf("unexpected submitted review: %+v payload=%+v", submitted, submittedPayload)
	}

	// 6. ReplyToReviewComment & ResolveReviewThread
	reply, err := svc.ReplyToReviewComment(ctx, "ghp_tok", "acme", "vesper", 42, 9001, "Fixed in latest commit")
	if err != nil {
		t.Fatalf("ReplyToReviewComment: %v", err)
	}
	if reply.ID != 9002 || reply.AuthorLogin != "liam" {
		t.Fatalf("unexpected reply: %+v", reply)
	}
	if err := svc.ResolveReviewThread(ctx, "ghp_tok", "PRRT_1", true); err != nil {
		t.Fatalf("ResolveReviewThread true: %v", err)
	}
	if err := svc.ResolveReviewThread(ctx, "ghp_tok", "PRRT_1", false); err != nil {
		t.Fatalf("ResolveReviewThread false: %v", err)
	}
	if len(resolvedMutations) != 2 || resolvedMutations[0] != "resolve:PRRT_1" || resolvedMutations[1] != "unresolve:PRRT_1" {
		t.Fatalf("unexpected resolve mutations: %v", resolvedMutations)
	}
}

func TestWorkbenchStoreAndParallelPreReview(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	st := &githubpr.WorkbenchStore{Pool: pool}

	// Synthetic PRDetail with issues across all 4 angles at exact diff line numbers.
	detail := githubpr.PRDetail{
		Owner:      "acme",
		Repo:       "vesper",
		Repository: "acme/vesper",
		Number:     108,
		Title:      "feat: risky query & migration",
		URL:        "https://github.com/acme/vesper/pull/108",
		HeadSHA:    "headsha108",
		BaseSHA:    "basesha108",
		Files: []githubpr.PRFile{
			{
				Filename: "server/internal/billing/charge.go",
				Status:   "modified",
				Patch: strings.Join([]string{
					"@@ -10,2 +10,9 @@",
					" func Charge(ctx context.Context, db *DB, id string) error {",
					"+\t// TODO: add retry backoff",
					"+\t_ = notifyWebhook(context.Background())",
					"+\tq := fmt.Sprintf(\"SELECT * FROM invoices WHERE id = '%s'\", id)",
					"+\tfor _, item := range items {",
					"+\t\t_, err := db.Query(q)",
					"+\t\treturn err",
					"+\t}",
					"+\treturn nil",
					" }",
				}, "\n"),
			},
			{
				Filename: "server/migrations/00999_drop_old.sql",
				Status:   "added",
				Patch: strings.Join([]string{
					"@@ -0,0 +1,4 @@",
					"+-- +goose Up",
					"+DROP TABLE old_invoices;",
					"+CREATE TABLE invoice_notes (id uuid PRIMARY KEY, invoice_id uuid REFERENCES invoices(id));",
				}, "\n"),
			},
			{
				Filename: "server/internal/other/other_test.go",
				Status:   "modified",
				Patch: strings.Join([]string{
					"@@ -5,1 +5,3 @@",
					" func TestSomething(t *testing.T) {",
					"+\tt.Skip(\"flaky\")",
					" }",
				}, "\n"),
			},
		},
	}

	res, err := githubpr.RunParallelPreReview(ctx, st, ws, me.ID, detail, nil)
	if err != nil {
		t.Fatalf("RunParallelPreReview: %v", err)
	}
	if res.Run.Status != "completed" || res.Run.FindingsCount != len(res.Findings) || len(res.Comments) == 0 {
		t.Fatalf("unexpected prereview result: status=%s count=%d comments=%d", res.Run.Status, res.Run.FindingsCount, len(res.Comments))
	}

	anglesSeen := map[string]int{}
	for _, c := range res.Comments {
		anglesSeen[c.Angle]++
		if c.Source != "ai_prereview" || c.Status != "suggested" || c.Side != "RIGHT" || c.Line < 1 {
			t.Fatalf("unexpected pinned suggestion comment: %+v", c)
		}
	}
	for _, want := range []string{"correctness", "security", "migrations_perf", "tests"} {
		if anglesSeen[want] == 0 {
			t.Fatalf("expected findings for angle %q, saw %v", want, anglesSeen)
		}
	}

	// Verify exact right-side line pinning on SQL injection finding (line 13 in charge.go).
	foundSQLInjectionAt13 := false
	for _, f := range res.Findings {
		if f.Angle == "security" && f.Path == "server/internal/billing/charge.go" && f.Line == 13 {
			foundSQLInjectionAt13 = true
		}
	}
	if !foundSQLInjectionAt13 {
		t.Fatalf("expected security finding pinned at charge.go:13, findings=%+v", res.Findings)
	}

	// Promote first suggestion and dismiss second suggestion.
	if len(res.Comments) < 2 {
		t.Fatalf("expected at least 2 suggestions, got %d", len(res.Comments))
	}
	promoted, err := st.PromoteSuggestion(ctx, ws, me.ID, res.Comments[0].ID, "Edited promoted comment")
	if err != nil {
		t.Fatalf("PromoteSuggestion: %v", err)
	}
	if promoted.Status != "promoted" || promoted.Body != "Edited promoted comment" {
		t.Fatalf("unexpected promoted comment: %+v", promoted)
	}
	dismissed, err := st.DismissSuggestion(ctx, ws, me.ID, res.Comments[1].ID)
	if err != nil {
		t.Fatalf("DismissSuggestion: %v", err)
	}
	if dismissed.Status != "dismissed" {
		t.Fatalf("unexpected dismissed comment: %+v", dismissed)
	}

	// Persona ProposeReview must be gated as pending_approval and never submitted directly.
	proposedRev, proposedComments, err := st.ProposeReview(ctx, ws, me.ID, githubpr.ProposeReviewInput{
		RepoOwner:  "acme",
		RepoName:   "vesper",
		PRNumber:   108,
		PRURL:      detail.URL,
		Title:      detail.Title,
		HeadSHA:    detail.HeadSHA,
		DraftEvent: "REQUEST_CHANGES",
		DraftBody:  "Found SQL injection and destructive migration",
		Comments: []githubpr.AddCommentInput{
			{Path: "server/internal/billing/charge.go", Line: 13, Side: "RIGHT", Body: "Use $1 placeholder", Angle: "security", Severity: "blocker"},
		},
	})
	if err != nil {
		t.Fatalf("ProposeReview: %v", err)
	}
	if proposedRev.Status != "pending_approval" || len(proposedComments) != 1 || proposedComments[0].Source != "persona" {
		t.Fatalf("unexpected proposed review: %+v comments=%+v", proposedRev, proposedComments)
	}

	pendingList, err := st.ListPendingReviews(ctx, ws, me.ID)
	if err != nil || len(pendingList) != 1 || pendingList[0].ID != proposedRev.ID {
		t.Fatalf("ListPendingReviews: err=%v list=%+v", err, pendingList)
	}

	active, err := st.GetActiveReview(ctx, ws, me.ID, "acme", "vesper", 108)
	if err != nil {
		t.Fatalf("GetActiveReview: %v", err)
	}
	if active.Draft == nil || len(active.PendingReviews) != 1 || active.LatestPreReview == nil {
		t.Fatalf("unexpected active review state: draft=%v pending=%d prereview=%v", active.Draft != nil, len(active.PendingReviews), active.LatestPreReview != nil)
	}
	for _, c := range active.Comments {
		if c.ID == dismissed.ID {
			t.Fatalf("dismissed comment should be excluded from GetActiveReview")
		}
	}

	// Mark proposed review submitted and verify status transitions.
	submittedRev, err := st.MarkReviewSubmitted(ctx, proposedRev.ID, []uuid.UUID{proposedComments[0].ID})
	if err != nil || submittedRev.Status != "submitted" || submittedRev.SubmittedAt == nil {
		t.Fatalf("MarkReviewSubmitted: err=%v rev=%+v", err, submittedRev)
	}

	// Reject draft review.
	rejected, err := st.RejectReview(ctx, ws, me.ID, active.Draft.ID)
	if err != nil || rejected.Status != "rejected" {
		t.Fatalf("RejectReview: err=%v rev=%+v", err, rejected)
	}
}

func TestWorkbenchStoreClaimReviewForSubmitConcurrencyAndRevert(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	me, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	ws := me.WorkspaceID
	st := &githubpr.WorkbenchStore{Pool: pool}

	rev, _, err := st.ProposeReview(ctx, ws, me.ID, githubpr.ProposeReviewInput{
		RepoOwner:  "acme",
		RepoName:   "vesper",
		PRNumber:   109,
		HeadSHA:    "head109",
		DraftEvent: "APPROVE",
		DraftBody:  "LGTM",
	})
	if err != nil {
		t.Fatalf("ProposeReview: %v", err)
	}

	// Concurrent claims: exactly one must win; the other must receive Conflict.
	start := make(chan struct{})
	var wg sync.WaitGroup
	var wins, conflicts atomic.Int32
	errs := make(chan error, 2)
	for i := 0; i < 2; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			<-start
			claimed, prior, _, cerr := st.ClaimReviewForSubmit(ctx, ws, me.ID, rev.ID)
			if cerr == nil {
				if claimed.Status != "submitting" || prior != "pending_approval" {
					errs <- errors.New("unexpected claimed state: " + claimed.Status + "/" + prior)
					return
				}
				wins.Add(1)
				return
			}
			var ce *apperr.ConflictError
			if errors.As(cerr, &ce) {
				conflicts.Add(1)
				return
			}
			errs <- cerr
		}()
	}
	close(start)
	wg.Wait()
	close(errs)
	for cerr := range errs {
		t.Fatalf("unexpected ClaimReviewForSubmit error: %v", cerr)
	}
	if wins.Load() != 1 || conflicts.Load() != 1 {
		t.Fatalf("wins=%d conflicts=%d, want 1 and 1", wins.Load(), conflicts.Load())
	}

	// Revert restores pending_approval so a subsequent claim + submit succeeds.
	if err := st.RevertReviewSubmit(ctx, rev.ID, "pending_approval"); err != nil {
		t.Fatalf("RevertReviewSubmit: %v", err)
	}
	reclaimed, prior, _, err := st.ClaimReviewForSubmit(ctx, ws, me.ID, rev.ID)
	if err != nil || reclaimed.Status != "submitting" || prior != "pending_approval" {
		t.Fatalf("re-claim after revert: rev=%+v prior=%q err=%v", reclaimed, prior, err)
	}
	submitted, err := st.MarkReviewSubmitted(ctx, rev.ID, nil)
	if err != nil || submitted.Status != "submitted" {
		t.Fatalf("MarkReviewSubmitted: rev=%+v err=%v", submitted, err)
	}
}
