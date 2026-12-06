package pushreq

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

// StagingPrefix names the refs the runner stages reviewed commits on, under
// the hidden namespace Vesper already pushes checkpoints to.
const StagingPrefix = CheckpointRefPrefix + "push/"

// StagingBranch is where request id's commit waits for the person.
func StagingBranch(id fmt.Stringer) string { return StagingPrefix + id.String() }

// Commit is one commit a request ships, as the card lists it.
type Commit struct {
	SHA     string `json:"sha"`
	Subject string `json:"subject"`
}

// Result is what shipping did.
type Result struct {
	PRNumber int
	PRURL    string
	PRState  string
	Opened   bool // false: the branch already had an open pull request, now updated
	Promoted bool // true: an existing draft pull request was marked ready for review
}

// Refusal is a reason shipping can't go ahead that the person should read
// (the branch moved, the token can't push): the request fails with it, as
// opposed to an error on the way, which leaves nothing changed either.
type Refusal struct{ Reason string }

func (r *Refusal) Error() string { return r.Reason }

func pushBranchRef(ctx context.Context, gh *GitHub, owner, name, branch, sha string) error {
	current, err := gh.BranchSHA(ctx, owner, name, branch)
	if err != nil {
		return refuse(err)
	}
	switch {
	case current == "":
		err = gh.CreateBranch(ctx, owner, name, branch, sha)
	case current != sha:
		err = gh.FastForward(ctx, owner, name, branch, sha)
		var api *APIError
		if errors.As(err, &api) && api.Status == http.StatusUnprocessableEntity {
			return &Refusal{fmt.Sprintf("%s moved on GitHub since this was staged, and Vesper never force-pushes. Ask the persona to build on the branch's latest commit and request the push again.", branch)}
		}
	}
	if err != nil {
		return refuse(err)
	}
	return nil
}

// EnsureDraftPR points branch at headSHA (fast-forward only) and opens a draft
// pull request into base if none is open yet. When an open pull request already
// exists for branch, it keeps that PR (updating title/body on a draft when
// changed) and never forces or downgrades an already-ready PR.
func EnsureDraftPR(ctx context.Context, gh *GitHub, repoURL, branch, base, headSHA, title, body string) (Result, error) {
	owner, name, ok := ParseRepo(repoURL)
	if !ok {
		return Result{}, &Refusal{"Vesper only pushes to github.com repositories."}
	}
	if strings.TrimSpace(branch) == "" || strings.TrimSpace(base) == "" || strings.TrimSpace(headSHA) == "" {
		return Result{}, &Refusal{"Missing branch, base, or commit SHA for draft backup."}
	}
	if err := pushBranchRef(ctx, gh, owner, name, branch, headSHA); err != nil {
		return Result{}, err
	}
	out := Result{}
	pr, err := gh.OpenPullRequest(ctx, owner, name, branch)
	if err != nil {
		return Result{}, refuse(err)
	}
	title = strings.TrimSpace(title)
	if pr == nil {
		if title == "" {
			title = branch
		}
		if pr, err = gh.CreatePullRequest(ctx, owner, name, branch, base, title, body, true); err != nil {
			return Result{}, refuse(err)
		}
		out.Opened = true
	} else if pr.Draft && title != "" && (title != pr.Title || (body != "" && body != pr.Body)) {
		if updated, uerr := gh.UpdatePullRequest(ctx, owner, name, pr.Number, title, body); uerr != nil {
			return Result{}, refuse(uerr)
		} else if updated != nil {
			pr = updated
		}
	}
	out.PRNumber, out.PRURL = pr.Number, pr.HTMLURL
	if pr.Draft || out.Opened {
		out.PRState = "draft"
	} else {
		out.PRState = "open"
	}
	return out, nil
}

// Ship points the request's branch at its reviewed commit and opens its pull
// request (or marks an existing draft PR ready for review when r.Draft is false).
// It never force-pushes: a branch that moved since the persona staged the commit
// is refused, and the persona is asked to build on it.
func Ship(ctx context.Context, gh *GitHub, r store.PushRequest) (Result, error) {
	owner, name, ok := ParseRepo(r.RepoUrl)
	if !ok {
		return Result{}, &Refusal{"Vesper only pushes to github.com repositories."}
	}
	if r.HeadSha == nil || r.BaseBranch == nil || *r.HeadSha == "" || *r.BaseBranch == "" {
		return Result{}, &Refusal{"This request was never staged, so there is nothing to push."}
	}
	sha, base := *r.HeadSha, *r.BaseBranch
	if err := pushBranchRef(ctx, gh, owner, name, r.Branch, sha); err != nil {
		return Result{}, err
	}
	out := Result{}
	pr, err := gh.OpenPullRequest(ctx, owner, name, r.Branch)
	if err != nil {
		return Result{}, refuse(err)
	}
	title := strings.TrimSpace(r.Title)
	if pr == nil {
		if title == "" {
			title = r.Branch
		}
		if pr, err = gh.CreatePullRequest(ctx, owner, name, r.Branch, base, title, r.Body, r.Draft); err != nil {
			return Result{}, refuse(err)
		}
		out.Opened = true
	} else if pr.Draft && !r.Draft {
		if title != "" && (title != pr.Title || (r.Body != "" && r.Body != pr.Body)) {
			if updated, uerr := gh.UpdatePullRequest(ctx, owner, name, pr.Number, title, r.Body); uerr != nil {
				return Result{}, refuse(uerr)
			} else if updated != nil {
				if updated.NodeID == "" {
					updated.NodeID = pr.NodeID
				}
				pr = updated
			}
		}
		if err := gh.MarkPullRequestReadyForReview(ctx, pr.NodeID); err != nil {
			return Result{}, refuse(err)
		}
		pr.Draft = false
		out.Promoted = true
	}
	out.PRNumber, out.PRURL = pr.Number, pr.HTMLURL
	if pr.Draft || (out.Opened && r.Draft) {
		out.PRState = "draft"
	} else {
		out.PRState = "open"
	}
	if r.StagingRef != nil && *r.StagingRef != "" {
		// Best effort: the branch already shipped, a leftover staging ref is only clutter.
		gh.deleteCheckpoint(ctx, owner, name, *r.StagingRef)
	}
	return out, nil
}

// refuse turns GitHub's answers that a person can act on into refusals.
func refuse(err error) error {
	var api *APIError
	if errors.As(err, &api) {
		switch api.Status {
		case http.StatusUnauthorized:
			return &Refusal{"GitHub rejected the token in Settings → Connections & secrets (git:pat): " + api.Message}
		case http.StatusForbidden:
			return &Refusal{"The GitHub token can't push to this repository: " + api.Message}
		case http.StatusUnprocessableEntity:
			return &Refusal{"GitHub refused: " + api.Message}
		}
	}
	if errors.Is(err, ErrNotFound) {
		return &Refusal{"GitHub can't find the repository with this token (it may lack access)."}
	}
	return err
}

// Discard drops a declined or replaced request's staging ref, best effort.
func Discard(ctx context.Context, gh *GitHub, r store.PushRequest) {
	owner, name, ok := ParseRepo(r.RepoUrl)
	if !ok || r.StagingRef == nil || *r.StagingRef == "" {
		return
	}
	gh.deleteCheckpoint(ctx, owner, name, *r.StagingRef)
}

// Finish records how shipping a claimed request went: pushed with its pull
// request, or failed with the refusal's reason. Any other error is recorded
// too, as a failure the person can retry by asking again; the request is
// never left claimed.
func Finish(ctx context.Context, q *store.Queries, r store.PushRequest, res Result, shipErr error) (store.PushRequest, error) {
	if shipErr != nil {
		msg := shipErr.Error()
		var refusal *Refusal
		if !errors.As(shipErr, &refusal) {
			msg = "Pushing failed: " + msg
		}
		return q.FinishPushRequest(ctx, store.FinishPushRequestParams{ID: r.ID, State: "failed", Error: &msg})
	}
	n := int32(res.PRNumber)
	prState := res.PRState
	if prState == "" {
		if r.Draft {
			prState = "draft"
		} else {
			prState = "open"
		}
	}
	out, err := q.FinishPushRequest(ctx, store.FinishPushRequestParams{ID: r.ID, State: "pushed", PrUrl: &res.PRURL, PrNumber: &n, PrState: &prState})
	if err != nil {
		return out, err
	}
	return out, q.AddChatWorkBranch(ctx, store.AddChatWorkBranchParams{ChatID: r.ChatID, RepoUrl: r.RepoUrl, Branch: r.Branch})
}
