package pushreq

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestParseRepo(t *testing.T) {
	for in, want := range map[string]string{
		"https://github.com/acme/app.git": "acme/app",
		"https://github.com/acme/app":     "acme/app",
		"git@github.com:acme/app.git":     "acme/app",
		"ssh://git@github.com/acme/app":   "acme/app",
		"https://gitlab.com/acme/app":     "",
		"https://github.com/acme":         "",
	} {
		o, n, ok := ParseRepo(in)
		if got := o + "/" + n; ok && got != want || !ok && want != "" {
			t.Errorf("ParseRepo(%q) = %q %v, want %q", in, got, ok, want)
		}
	}
}

func staged() store.PushRequest {
	sha, base, ref := "abc123", "main", StagingBranch(uuid.Nil)
	return store.PushRequest{RepoUrl: "https://github.com/acme/app.git", Branch: "feat/x", HeadSha: &sha, BaseBranch: &base, StagingRef: &ref, Title: "T"}
}

// A branch that moved on GitHub since staging is refused with a reason the
// person can act on, and nothing else happens: no force-push, no pull request.
func TestShipRefusesABranchThatMoved(t *testing.T) {
	var calls []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls = append(calls, r.Method+" "+r.URL.Path)
		switch r.Method {
		case "GET":
			_ = json.NewEncoder(w).Encode(map[string]any{"object": map[string]any{"sha": "other"}})
		case "PATCH":
			var in map[string]any
			_ = json.NewDecoder(r.Body).Decode(&in)
			if in["force"] != false {
				t.Errorf("shipping must never force: %v", in)
			}
			w.WriteHeader(422)
			_, _ = w.Write([]byte(`{"message":"Update is not a fast forward"}`))
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
		}
	}))
	defer srv.Close()
	_, err := Ship(context.Background(), &GitHub{BaseURL: srv.URL, Token: "t"}, staged())
	var refusal *Refusal
	if !errors.As(err, &refusal) || !strings.Contains(refusal.Reason, "never force-pushes") {
		t.Fatalf("err = %v", err)
	}
	if strings.Join(calls, ",") != "GET /repos/acme/app/git/ref/heads/feat/x,PATCH /repos/acme/app/git/refs/heads/feat/x" {
		t.Fatalf("calls = %v", calls)
	}
}

func TestShipExplainsABadToken(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(401)
		_, _ = w.Write([]byte(`{"message":"Bad credentials"}`))
	}))
	defer srv.Close()
	_, err := Ship(context.Background(), &GitHub{BaseURL: srv.URL, Token: "t"}, staged())
	var refusal *Refusal
	if !errors.As(err, &refusal) || !strings.Contains(refusal.Reason, "git:pat") || !strings.Contains(refusal.Reason, "Bad credentials") {
		t.Fatalf("err = %v", err)
	}
}

func TestShipRefusesAnUnstagedRequest(t *testing.T) {
	r := staged()
	r.HeadSha = nil
	if _, err := Ship(context.Background(), &GitHub{BaseURL: "http://127.0.0.1:1"}, r); err == nil || !strings.Contains(err.Error(), "never staged") {
		t.Fatalf("err = %v", err)
	}
	r = staged()
	r.RepoUrl = "https://gitlab.com/acme/app"
	if _, err := Ship(context.Background(), &GitHub{BaseURL: "http://127.0.0.1:1"}, r); err == nil || !strings.Contains(err.Error(), "github.com") {
		t.Fatalf("err = %v", err)
	}
}

func TestShipSetsPRState(t *testing.T) {
	for _, draft := range []bool{false, true} {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			switch {
			case r.Method == "GET" && strings.Contains(r.URL.Path, "/git/ref/"):
				_ = json.NewEncoder(w).Encode(map[string]any{"object": map[string]any{"sha": "abc123"}})
			case r.Method == "GET" && strings.HasSuffix(r.URL.Path, "/pulls"):
				_, _ = w.Write([]byte(`[]`))
			case r.Method == "POST" && strings.HasSuffix(r.URL.Path, "/pulls"):
				_ = json.NewEncoder(w).Encode(map[string]any{"number": 7, "html_url": "https://github.com/acme/app/pull/7", "draft": draft})
			case r.Method == "DELETE":
				w.WriteHeader(204)
			default:
				t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
			}
		}))
		req := staged()
		req.Draft = draft
		res, err := Ship(context.Background(), &GitHub{BaseURL: srv.URL, Token: "t"}, req)
		srv.Close()
		if err != nil {
			t.Fatalf("draft=%v: %v", draft, err)
		}
		want := "open"
		if draft {
			want = "draft"
		}
		if res.PRState != want {
			t.Fatalf("draft=%v: PRState=%q, want %q", draft, res.PRState, want)
		}
	}
}

func TestEnsureDraftPRCreatesAndUpdatesDraft(t *testing.T) {
	branchSHA := ""
	var pr map[string]any
	var calls []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls = append(calls, r.Method+" "+r.URL.Path)
		var in map[string]any
		_ = json.NewDecoder(r.Body).Decode(&in)
		switch {
		case r.Method == "GET" && strings.Contains(r.URL.Path, "/git/ref/"):
			if branchSHA == "" {
				w.WriteHeader(404)
				return
			}
			_ = json.NewEncoder(w).Encode(map[string]any{"object": map[string]any{"sha": branchSHA}})
		case r.Method == "POST" && strings.HasSuffix(r.URL.Path, "/git/refs"):
			branchSHA = in["sha"].(string)
			w.WriteHeader(201)
		case r.Method == "PATCH" && strings.Contains(r.URL.Path, "/git/refs/"):
			branchSHA = in["sha"].(string)
			w.WriteHeader(200)
		case r.Method == "GET" && strings.HasSuffix(r.URL.Path, "/pulls"):
			if pr == nil {
				_, _ = w.Write([]byte(`[]`))
				return
			}
			_ = json.NewEncoder(w).Encode([]map[string]any{pr})
		case r.Method == "POST" && strings.HasSuffix(r.URL.Path, "/pulls"):
			if in["draft"] != true {
				t.Errorf("EnsureDraftPR must open with draft=true, got %v", in["draft"])
			}
			pr = map[string]any{
				"number":   12,
				"node_id":  "PR_kwDO12",
				"html_url": "https://github.com/acme/app/pull/12",
				"title":    in["title"],
				"body":     in["body"],
				"draft":    true,
			}
			_ = json.NewEncoder(w).Encode(pr)
		case r.Method == "PATCH" && strings.HasSuffix(r.URL.Path, "/pulls/12"):
			pr["title"] = in["title"]
			if b, ok := in["body"]; ok {
				pr["body"] = b
			}
			_ = json.NewEncoder(w).Encode(pr)
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
		}
	}))
	defer srv.Close()

	gh := &GitHub{BaseURL: srv.URL, Token: "t"}
	res1, err := EnsureDraftPR(context.Background(), gh, "https://github.com/acme/app.git", "feat/x", "main", "sha1", "Draft title", "Draft body")
	if err != nil {
		t.Fatalf("first EnsureDraftPR: %v", err)
	}
	if !res1.Opened || res1.PRState != "draft" || res1.PRNumber != 12 {
		t.Fatalf("res1 = %+v", res1)
	}

	res2, err := EnsureDraftPR(context.Background(), gh, "https://github.com/acme/app.git", "feat/x", "main", "sha2", "Refined title", "Refined body")
	if err != nil {
		t.Fatalf("second EnsureDraftPR: %v", err)
	}
	if res2.Opened || res2.PRState != "draft" || branchSHA != "sha2" || pr["title"] != "Refined title" {
		t.Fatalf("res2 = %+v branchSHA=%q pr=%v", res2, branchSHA, pr)
	}
}

func TestShipPromotesExistingDraftPRToReady(t *testing.T) {
	pr := map[string]any{
		"number":   19,
		"node_id":  "PR_kwDO19",
		"html_url": "https://github.com/acme/app/pull/19",
		"title":    "Initial draft",
		"body":     "Draft body",
		"draft":    true,
	}
	patchedTitle := ""
	markedNodeID := ""
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var in map[string]any
		_ = json.NewDecoder(r.Body).Decode(&in)
		switch {
		case r.Method == "GET" && strings.Contains(r.URL.Path, "/git/ref/"):
			_ = json.NewEncoder(w).Encode(map[string]any{"object": map[string]any{"sha": "abc123"}})
		case r.Method == "GET" && strings.HasSuffix(r.URL.Path, "/pulls"):
			_ = json.NewEncoder(w).Encode([]map[string]any{pr})
		case r.Method == "PATCH" && strings.HasSuffix(r.URL.Path, "/pulls/19"):
			patchedTitle, _ = in["title"].(string)
			pr["title"] = patchedTitle
			_ = json.NewEncoder(w).Encode(pr)
		case r.Method == "POST" && r.URL.Path == "/graphql":
			vars, _ := in["variables"].(map[string]any)
			markedNodeID, _ = vars["id"].(string)
			pr["draft"] = false
			_ = json.NewEncoder(w).Encode(map[string]any{
				"data": map[string]any{
					"markPullRequestReadyForReview": map[string]any{
						"pullRequest": map[string]any{"isDraft": false},
					},
				},
			})
		case r.Method == "DELETE":
			w.WriteHeader(204)
		default:
			t.Errorf("unexpected %s %s", r.Method, r.URL.Path)
		}
	}))
	defer srv.Close()

	// 1. When request.Draft is true, Ship must NOT mark the draft ready.
	draftReq := staged()
	draftReq.Draft = true
	resDraft, err := Ship(context.Background(), &GitHub{BaseURL: srv.URL, Token: "t"}, draftReq)
	if err != nil {
		t.Fatalf("draft Ship: %v", err)
	}
	if resDraft.PRState != "draft" || resDraft.Promoted || markedNodeID != "" {
		t.Fatalf("draft Ship unexpectedly promoted: %+v marked=%q", resDraft, markedNodeID)
	}

	// 2. When request.Draft is false, Ship updates title/body and marks PR ready via GraphQL.
	readyReq := staged()
	readyReq.Draft = false
	readyReq.Title = "Final ready PR"
	readyReq.Body = "Final body"
	resReady, err := Ship(context.Background(), &GitHub{BaseURL: srv.URL, Token: "t"}, readyReq)
	if err != nil {
		t.Fatalf("ready Ship: %v", err)
	}
	if resReady.PRState != "open" || !resReady.Promoted || patchedTitle != "Final ready PR" || markedNodeID != "PR_kwDO19" {
		t.Fatalf("ready Ship = %+v patched=%q marked=%q", resReady, patchedTitle, markedNodeID)
	}
}
