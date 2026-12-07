package runner

import (
	"context"
	"encoding/json"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testenv"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

type gitDirKey struct{}

func gitDirectory(ctx context.Context) string { d, _ := ctx.Value(gitDirKey{}).(string); return d }
func inRepository(ctx context.Context, dir string) context.Context {
	if dir == "." {
		dir = ""
	}
	return context.WithValue(ctx, gitDirKey{}, dir)
}

func (r *Runner) chatRepositoryBases(ctx context.Context, c runCtx) map[string]string {
	out := map[string]string{}
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return out
	}
	repos, err := r.q().ChatRepositories(ctx, chat.ID)
	if err != nil {
		return out
	}
	for _, repo := range repos {
		out[repo.RepoUrl] = r.workspaceBase(inRepository(ctx, repo.Directory), c.run.ID.String())
	}
	return out
}
func (r *Runner) chatRepositoryCodeChanges(ctx context.Context, c runCtx, bases map[string]string, legacy string, env map[string]string, res harness.Result, code int, waitErr error) []byte {
	if len(bases) == 0 {
		return r.chatCodeChanges(ctx, c, legacy, env, res, code, waitErr)
	}
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return []byte("[]")
	}
	repos, err := r.q().ChatRepositories(ctx, chat.ID)
	if err != nil {
		return []byte("[]")
	}
	all := []CodeChange{}
	for _, repo := range repos {
		rc := inRepository(ctx, repo.Directory)
		base := bases[repo.RepoUrl]
		if base == "" {
			out, _, status, err := r.gitCmd(rc, c.run.ID.String(), nil, 1024, "config", "--get", "vesper.base")
			if err == nil && status == 0 {
				base = strings.TrimSpace(string(out))
			}
		}
		if !commitRe.MatchString(base) {
			continue
		}
		raw := r.chatCodeChanges(rc, c, base, env, res, code, waitErr)
		var changes []CodeChange
		_ = json.Unmarshal(raw, &changes)
		for i := range changes {
			changes[i].Repository = repo.RepoUrl
		}
		all = append(all, changes...)
	}
	raw, _ := json.Marshal(ApplyCodeChangeBudget(all))
	return raw
}
func (r *Runner) chatRepositoryBranches(ctx context.Context, c runCtx) map[string][]string {
	out := map[string][]string{}
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return out
	}
	repos, err := r.q().ChatRepositories(ctx, chat.ID)
	if err != nil {
		return out
	}
	for _, repo := range repos {
		out[repo.RepoUrl] = r.chatPushedBranches(inRepository(ctx, repo.Directory), c)
	}
	return out
}
func (r *Runner) chatTestEnvironmentScript(ctx context.Context, c runCtx) string {
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		return ""
	}
	vmCfg := r.resolveChatVMDeps(ctx, c)
	var preinstall []string
	if vmCfg.persona.NixPolicy != vmdeps.NixPolicyDisabled {
		for _, pkg := range vmCfg.space.NixPackages {
			preinstall = append(preinstall, "nixpkgs#"+pkg)
		}
		for _, pkg := range vmCfg.persona.PreinstalledPackages {
			preinstall = append(preinstall, "nixpkgs#"+pkg)
		}
	}
	if chat.RepoUrl != nil {
		repos, err := r.q().ChatRepositories(ctx, chat.ID)
		if err != nil {
			return ""
		}
		for _, repo := range repos {
			if repo.RepoUrl == *chat.RepoUrl {
				recipe, found := r.loadTestEnv(ctx, c, testEnvRepo(ctx, r.q(), c))
				nixScript := ""
				if vmCfg.persona.NixPolicy != vmdeps.NixPolicyDisabled {
					if len(preinstall) > 0 {
						recipe, _ = recipe.AddNixPackages(preinstall)
					}
					nixScript = recipe.NixInstallScript()
				}
				infer := ""
				if !found {
					infer = testFilesScript()
				}
				return "(cd " + shellQuote(repo.Directory) + "\n" + chatDependencySetupScript() + "\n" + nixScript + infer + ")\n"
			}
		}
	}
	if len(preinstall) > 0 {
		var recipe testenv.Recipe
		recipe, _ = recipe.AddNixPackages(preinstall)
		return recipe.NixInstallScript()
	}
	return ""
}

// chatRepositoryNote is refreshed even when a harness session is resumed.
func chatRepositoryNote(ctx context.Context, q *store.Queries, chat store.ChatSession) (string, error) {
	repos, err := q.ChatRepositories(ctx, chat.ID)
	if err != nil {
		return "", err
	}
	sources, err := q.ListRepositorySources(ctx, store.ListRepositorySourcesParams{WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy})
	if err != nil {
		return "", err
	}
	var b strings.Builder
	b.WriteString("\n## Repositories\nGitHub credential access determines which repositories you can work on. Saved sources are discovery shortcuts, never an allowlist. Use search_repositories to find names, and use_repository to attach or select another repository in this conversation. Run its setup_command before working there. Never guess when a short name is ambiguous.\nAll paths below are relative to the workspace root. Keep commands in the correct checkout; read its own AGENTS.md before changing it.\n")
	for _, repo := range repos {
		active := ""
		if chat.RepoUrl != nil && repo.RepoUrl == *chat.RepoUrl {
			active = " (active for this turn)"
		}
		b.WriteString("- " + repo.RepoUrl + " at " + repo.Directory + active + "; this chat's branches: " + strings.Join(repo.WorkBranches, ", ") + "\n")
	}
	for i, source := range sources {
		if i >= 30 {
			b.WriteString("More saved sources are available through search_repositories.\n")
			break
		}
		kind := source.Kind
		if kind == "organization" {
			kind = "GitHub owner"
		}
		b.WriteString("- Saved " + kind + ": " + source.Name + "\n")
	}
	if len(repos) == 0 {
		b.WriteString("No repository selected yet. You can use_repository now.\n")
	}
	b.WriteString("Pushing waits for the person: your turn has no credential that can push, so git push and gh writes fail. Commit on a work branch, then call request_push; the person approves the push and pull request on a card. A private repository attached during a turn is cloned for you when the next message starts.\n")
	if speakerID := chatSpeaker(chat); speakerID != nil {
		if persona, perr := q.GetPersona(ctx, store.GetPersonaParams{ID: *speakerID, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy}); perr == nil {
			var repoOverride *prgates.RepoConfig
			repoStorage := prgates.StorageUnset
			if chat.RepoUrl != nil && *chat.RepoUrl != "" {
				if rpol, rerr := q.GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{UserID: chat.CreatedBy, RepoUrl: *chat.RepoUrl}); rerr == nil {
					cfg := prgates.ParseRepoConfigJSON(rpol.GateConfig)
					if !cfg.Empty() {
						repoOverride = &cfg
					}
					repoStorage = prgates.NormalizeGateStorage(rpol.GateStorage)
				}
			}
			policy := prgates.ParsePolicy(persona.PrGates)
			if policy.AnyEnabled() {
				b.WriteString(policy.PromptMarkdown(persona.Name, repoOverride, repoStorage))
			} else if repoStorage == prgates.StorageInternal {
				b.WriteString("- PR gate storage for the active repository is set to internal in Vesper: do not create `.vesper/gates.yaml`; propose gate config via `propose_pr_gate_settings`.\n")
			}
		}
	}
	pushes, err := q.ChatPushRequests(ctx, chat.ID)
	if err != nil {
		return "", err
	}
	if len(pushes) > 0 {
		b.WriteString("Push requests in this chat, oldest first:\n")
		for _, p := range pushes {
			b.WriteString("- " + p.Branch + " in " + p.RepoUrl + ": " + pushStateNote(p) + "\n")
		}
	}
	return b.String(), nil
}

// pushStateNote says how a push request went, for the persona's next turn.
func pushStateNote(p store.PushRequest) string {
	switch p.State {
	case "staging":
		return "staged when this turn ends"
	case "pending":
		if len(p.GateReport) > 0 {
			var rep prgates.Report
			if json.Unmarshal(p.GateReport, &rep) == nil && rep.Status == prgates.StatusFailed {
				var failed []string
				for _, c := range rep.Checks {
					if c.Status == prgates.StatusFailed {
						failed = append(failed, c.Name)
					}
				}
				if len(failed) > 0 {
					return "waiting for the person to approve (PR quality gates failed: " + strings.Join(failed, ", ") + ")"
				}
				return "waiting for the person to approve (PR quality gates failed)"
			}
		}
		return "waiting for the person to approve"
	case "pushing":
		return "being pushed"
	case "pushed":
		if p.PrUrl != nil {
			return "pushed; pull request " + *p.PrUrl
		}
		return "pushed"
	case "declined":
		if p.Error != nil {
			return "declined (" + *p.Error + ")"
		}
		return "declined by the person"
	}
	if p.Error != nil {
		return "failed: " + *p.Error
	}
	return p.State
}
