package githubpr_test

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
)

func TestSummarizeCI(t *testing.T) {
	t.Parallel()
	run := func(status, conclusion string) githubpr.PRCheckRun {
		return githubpr.PRCheckRun{Status: status, Conclusion: conclusion}
	}
	st := func(state string) githubpr.PRCommitStatus { return githubpr.PRCommitStatus{State: state} }

	cases := []struct {
		name     string
		runs     []githubpr.PRCheckRun
		statuses []githubpr.PRCommitStatus
		want     githubpr.PRCISummary
	}{
		{"nothing reported", nil, nil, githubpr.PRCISummary{State: "none"}},
		{
			"all green, skipped doesn't block",
			[]githubpr.PRCheckRun{run("completed", "success"), run("completed", "skipped")},
			[]githubpr.PRCommitStatus{st("success")},
			githubpr.PRCISummary{State: "passing", Total: 3, Passing: 2, Skipped: 1},
		},
		{
			"a running check keeps it pending",
			[]githubpr.PRCheckRun{run("completed", "success"), run("in_progress", "")},
			nil,
			githubpr.PRCISummary{State: "pending", Total: 2, Passing: 1, Pending: 1},
		},
		{
			"a failing status beats a pending check",
			[]githubpr.PRCheckRun{run("queued", "")},
			[]githubpr.PRCommitStatus{st("error")},
			githubpr.PRCISummary{State: "failing", Total: 2, Failing: 1, Pending: 1},
		},
		{
			"cancelled counts as failing, as on GitHub",
			[]githubpr.PRCheckRun{run("completed", "cancelled")},
			nil,
			githubpr.PRCISummary{State: "failing", Total: 1, Failing: 1},
		},
		{
			"a pending status alone is pending",
			nil,
			[]githubpr.PRCommitStatus{st("pending")},
			githubpr.PRCISummary{State: "pending", Total: 1, Pending: 1},
		},
	}
	for _, tc := range cases {
		if got := githubpr.SummarizeCI(tc.runs, tc.statuses); got != tc.want {
			t.Errorf("%s: SummarizeCI = %+v, want %+v", tc.name, got, tc.want)
		}
	}
}

func TestPRDetailCIAndMerge(t *testing.T) {
	t.Parallel()
	var mergePayload map[string]any
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/pulls/7":
			_, _ = io.WriteString(w, `{"number":7,"title":"Add merge","state":"open","mergeable":true,"mergeable_state":"clean",
				"user":{"login":"liam"},"head":{"ref":"feat/merge","sha":"head777"},"base":{"ref":"main","sha":"base000"}}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/head777/check-runs":
			_, _ = io.WriteString(w, `{"check_runs":[{"id":1,"name":"go test","status":"completed","conclusion":"success"}]}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper/commits/head777/status":
			_, _ = io.WriteString(w, `{"state":"pending","statuses":[{"context":"vercel","state":"pending","description":"Building","target_url":"https://vercel.example/x"}]}`)
		case r.Method == http.MethodGet && r.URL.Path == "/repos/acme/vesper":
			// No allow_merge_commit: GitHub omits fields it won't show this token.
			_, _ = io.WriteString(w, `{"allow_squash_merge":true,"allow_rebase_merge":false,"permissions":{"push":true}}`)
		case r.Method == http.MethodPut && r.URL.Path == "/repos/acme/vesper/pulls/7/merge":
			raw, _ := io.ReadAll(r.Body)
			_ = json.Unmarshal(raw, &mergePayload)
			switch mergePayload["sha"] {
			case "head777":
				_, _ = io.WriteString(w, `{"sha":"merged999","merged":true,"message":"Pull Request successfully merged"}`)
			case "stale":
				w.WriteHeader(http.StatusConflict)
				_, _ = io.WriteString(w, `{"message":"Head branch was modified. Review and try the merge again."}`)
			default:
				w.WriteHeader(http.StatusMethodNotAllowed)
				_, _ = io.WriteString(w, `{"message":"Pull Request is not mergeable"}`)
			}
		case r.Method == http.MethodGet:
			// Commits, files, reviews and comments: empty is fine here.
			_, _ = io.WriteString(w, `[]`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	svc := &githubpr.Service{BaseURL: srv.URL, HTTP: srv.Client()}
	ctx := context.Background()

	detail, err := svc.GetPRDetail(ctx, "tok", "acme", "vesper", 7)
	if err != nil {
		t.Fatalf("GetPRDetail: %v", err)
	}
	if len(detail.Statuses) != 1 || detail.Statuses[0].Context != "vercel" {
		t.Fatalf("statuses = %+v, want the vercel status", detail.Statuses)
	}
	if want := (githubpr.PRCISummary{State: "pending", Total: 2, Passing: 1, Pending: 1}); detail.CI != want {
		t.Fatalf("CI = %+v, want %+v", detail.CI, want)
	}
	if got := detail.MergeMethods; len(got) != 2 || got[0] != "squash" || got[1] != "merge" {
		t.Fatalf("merge methods = %v, want [squash merge] (rebase off, merge commit unknown)", got)
	}
	if detail.ViewerCanMerge == nil || !*detail.ViewerCanMerge {
		t.Fatalf("viewer_can_merge = %v, want true", detail.ViewerCanMerge)
	}

	res, err := svc.MergePR(ctx, "tok", "acme", "vesper", 7, githubpr.MergeInput{Method: "Squash", ExpectedHeadSHA: "head777", CommitTitle: "Add merge (#7)"})
	if err != nil {
		t.Fatalf("MergePR: %v", err)
	}
	if !res.Merged || res.SHA != "merged999" || res.Method != "squash" {
		t.Fatalf("merge result = %+v", res)
	}
	if mergePayload["merge_method"] != "squash" || mergePayload["sha"] != "head777" || mergePayload["commit_title"] != "Add merge (#7)" {
		t.Fatalf("merge payload = %+v", mergePayload)
	}

	var conflict *apperr.ConflictError
	if _, err := svc.MergePR(ctx, "tok", "acme", "vesper", 7, githubpr.MergeInput{Method: "merge", ExpectedHeadSHA: "stale"}); !errors.As(err, &conflict) {
		t.Fatalf("merge at a stale head: err = %v, want a conflict", err)
	}
	if _, err := svc.MergePR(ctx, "tok", "acme", "vesper", 7, githubpr.MergeInput{Method: "merge", ExpectedHeadSHA: "blocked"}); !errors.As(err, &conflict) {
		t.Fatalf("merge when not mergeable: err = %v, want a conflict", err)
	}

	var invalid *apperr.ValidationError
	for _, in := range []githubpr.MergeInput{
		{Method: "octopus", ExpectedHeadSHA: "head777"},
		{Method: "merge"},
	} {
		if _, err := svc.MergePR(ctx, "tok", "acme", "vesper", 7, in); !errors.As(err, &invalid) {
			t.Fatalf("MergePR(%+v): err = %v, want a validation error", in, err)
		}
	}
}
