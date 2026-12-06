package agentapi

import (
	"context"
	"encoding/json"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// A coding chat's turn holds no credential that can push. The persona commits
// on a work branch and asks with request_push; when the turn ends the runner
// stages the branch's tip, and the person approves the push and pull request
// on a card (or has said to always allow the repository). See package pushreq.

// maxOpenPushRequests bounds the push cards waiting in one chat.
const maxOpenPushRequests = 10

type RequestPushIn struct {
	Repository string `json:"repository,omitempty" jsonschema:"Repository URL or checkout directory; the chat's active repository when omitted"`
	Branch     string `json:"branch" jsonschema:"The local work branch to push, named TYPE/short-description; commit everything on it first"`
	Title      string `json:"title" jsonschema:"Pull request title: imperative, at most 72 characters"`
	Body       string `json:"body,omitempty" jsonschema:"Pull request description in Markdown"`
	Draft      bool   `json:"draft,omitempty" jsonschema:"Open the pull request as a draft"`
	SkipGates  bool   `json:"skip_gates,omitempty" jsonschema:"Skip this persona's PR quality gates for this push. Only when the person asked you to in this chat, never on your own. Vesper still scans for secrets, and the push always waits for the person's approval on the card"`
	// SkipGatesReason is recorded on the push card so the person sees why.
	SkipGatesReason string `json:"skip_gates_reason,omitempty" jsonschema:"Required with skip_gates: quote what the person said when they asked to skip the gates"`
}

func requestPush(ctx context.Context, d Deps, c agents.Caller, in RequestPushIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}
	spec, err := runs.Spec(run)
	if err != nil {
		return nil, err
	}
	if spec.Mode("repo:write") != agentdef.Allowed {
		return nil, apperr.Conflict("this chat can't write code")
	}
	in.Branch = strings.TrimSpace(in.Branch)
	in.Title = strings.TrimSpace(in.Title)
	if !personas.ValidWorkBranch(in.Branch) {
		return nil, apperr.Invalid("branch", "name a work branch TYPE/short-description (feat/..., fix/..., chore/...)")
	}
	if in.Title == "" || len([]rune(in.Title)) > 200 {
		return nil, apperr.Invalid("title", "required, at most 200 characters")
	}
	if len(in.Body) > 60000 {
		return nil, apperr.Invalid("body", "at most 60000 characters")
	}
	in.SkipGatesReason = strings.TrimSpace(in.SkipGatesReason)
	if in.SkipGates && in.SkipGatesReason == "" {
		return nil, apperr.Invalid("skip_gates_reason", "required with skip_gates: quote what the person said when they asked to skip the gates")
	}
	if len([]rune(in.SkipGatesReason)) > prgates.MaxSkipReasonLength {
		return nil, apperr.Invalid("skip_gates_reason", "at most %d characters", prgates.MaxSkipReasonLength)
	}
	chat, err := d.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: s.ChatID, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}
	repos, err := d.Q.ChatRepositories(ctx, s.ChatID)
	if err != nil {
		return nil, err
	}
	want := strings.TrimSpace(in.Repository)
	if want == "" && chat.RepoUrl != nil {
		want = *chat.RepoUrl
	}
	var repo *store.ChatRepository
	for i := range repos {
		r := repos[i]
		if r.RepoUrl == want || r.Directory == want || strings.TrimSuffix(r.RepoUrl, ".git") == strings.TrimSuffix(want, ".git") {
			repo = &r
			break
		}
	}
	if repo == nil {
		return nil, apperr.Invalid("repository", "not attached to this chat; use_repository first")
	}
	n, err := d.Q.CountOpenPushRequests(ctx, s.ChatID)
	if err != nil {
		return nil, err
	}
	if n >= maxOpenPushRequests {
		return nil, apperr.Conflict("%d push requests already wait in this chat; ask the person to decide those first", n)
	}
	turn, err := chatTurn(ctx, d, c)
	if err != nil {
		return nil, err
	}

	// Enforce persona-level synchronous PR contract gate before staging, and
	// seed the pending gate checklist on the new push request so chat cards show
	// queued checks immediately.
	policy := prgates.PresetPolicy(prgates.PresetOff)
	personaName := ""
	if s.PersonaID != nil {
		if p, perr := d.Q.GetPersona(ctx, store.GetPersonaParams{ID: *s.PersonaID, WorkspaceID: ws, UserID: s.UserID}); perr == nil {
			policy = prgates.ParsePolicy(p.PrGates)
			personaName = p.Name
		}
	}
	var initialReport []byte
	skipping := in.SkipGates && policy.AnyEnabled()
	if skipping {
		// Staging reads the skip back from this report, so it must be recorded
		// even when no gate is left to run.
		runPolicy, skippedIDs := policy.WithGatesSkipped()
		rep := prgates.NewPendingReport(runPolicy, personaName, repo.RepoUrl, in.Branch)
		rep.MarkGatesSkipped(in.SkipGatesReason, skippedIDs)
		initialReport, _ = json.Marshal(rep)
	} else if policy.AnyEnabled() {
		rep := prgates.NewPendingReport(policy, personaName, repo.RepoUrl, in.Branch)
		if policy.PRContract {
			contract := prgates.CheckPRContract(policy, in.Title, in.Body, in.Draft)
			if contract.Status == prgates.StatusFailed {
				return nil, apperr.Invalid("pr_contract", "PR quality gate failed: %s. Update the title/body and call request_push again.", contract.Summary)
			}
			rep.SetCheck(contract)
		}
		initialReport, _ = json.Marshal(rep)
	}

	r, err := d.Q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws, UserID: s.UserID, ChatID: s.ChatID, RunID: c.RunID, TurnID: turn, PersonaID: s.PersonaID, AgentID: c.Agent.ID,
		RepoUrl: repo.RepoUrl, Branch: in.Branch, Title: in.Title, Body: in.Body, Draft: in.Draft, GateReport: initialReport,
	})
	if err != nil {
		return nil, err
	}
	superseded, err := d.Q.SupersedePushRequests(ctx, store.SupersedePushRequestsParams{ChatID: s.ChatID, RepoUrl: repo.RepoUrl, Branch: in.Branch, ID: r.ID})
	if err != nil {
		return nil, err
	}
	if d.DiscardPush != nil {
		for _, old := range superseded {
			if old.StagingRef != nil && *old.StagingRef != "" {
				d.DiscardPush(ctx, old)
			}
		}
	}
	auto := false
	if p, err := d.Q.GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{UserID: s.UserID, RepoUrl: repo.RepoUrl}); err == nil {
		auto = p.AutoPush
	}
	tell := "Requested, not pushed. When your turn ends Vesper stages the commit at the tip of " + in.Branch +
		" (uncommitted changes are left out, so commit everything first) and the person approves the push and pull request on a card in this chat. Don't say it's pushed or that a pull request exists; the Repositories section of your next turn shows how it went."
	if auto {
		tell = "Requested. The person always allows pushes to this repository: when your turn ends Vesper stages the commit at the tip of " + in.Branch +
			" (uncommitted changes are left out, so commit everything first), pushes it and opens the pull request. Say it will be pushed when your turn ends, not that it's done."
	}
	switch {
	case skipping:
		tell += " The PR quality gates are skipped for this push, as the person asked; Vesper still scans it for secrets, and it won't be pushed until the person approves it on the card."
	case policy.AnyEnabled():
		tell += " Vesper will also independently run this persona's PR quality gates (" + policy.Preset + ") while staging; any failed gate blocks auto-push and requires explicit human override."
	}
	return map[string]any{"request_id": r.ID, "state": r.State, "repository": repo.RepoUrl, "branch": in.Branch, "gates_enabled": policy.EnabledCount(), "gates_skipped": skipping, "tell_the_person": tell}, nil
}
