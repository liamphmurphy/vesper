package agentapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	prGateJobPollInterval = 40 * time.Millisecond
	prGateInferTimeout    = 45 * time.Second
	prGateRunTimeout      = 30 * time.Minute
)

// PRGateInferJobParams are queued on pr_gate_jobs for op="infer".
type PRGateInferJobParams struct {
	Repository string `json:"repository,omitempty"`
	Directory  string `json:"directory,omitempty"`
	UserID     string `json:"user_id,omitempty"`
}

// PRGateRunJobParams are queued on pr_gate_jobs for op="run".
type PRGateRunJobParams struct {
	Repository  string         `json:"repository,omitempty"`
	Directory   string         `json:"directory,omitempty"`
	Branch      string         `json:"branch,omitempty"`
	Title       string         `json:"title,omitempty"`
	Body        string         `json:"body,omitempty"`
	Draft       bool           `json:"draft,omitempty"`
	Policy      prgates.Policy `json:"policy"`
	PersonaName string         `json:"persona_name,omitempty"`
	UserID      string         `json:"user_id,omitempty"`
}

type GetPRGateConfigIn struct {
	Persona    string `json:"persona,omitempty" jsonschema:"Optional persona name to inspect (defaults to the speaking persona, or the chat host)"`
	Repository string `json:"repository,omitempty" jsonschema:"Optional repository URL or checkout directory (defaults to the chat's active repository)"`
}

func getPRGateConfigTool(ctx context.Context, d Deps, c agents.Caller, in GetPRGateConfigIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	chat, err := d.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: s.ChatID, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}

	// Resolve target persona.
	ps, err := d.Q.ListPersonas(ctx, store.ListPersonasParams{WorkspaceID: ws, UserID: s.UserID})
	if err != nil {
		return nil, err
	}
	var persona *store.Persona
	if wantName := strings.TrimSpace(in.Persona); wantName != "" {
		for i := range ps {
			if strings.EqualFold(strings.TrimSpace(ps[i].Name), wantName) {
				persona = &ps[i]
				break
			}
		}
		if persona == nil {
			return nil, apperr.Invalid("persona", "no persona named %q", wantName)
		}
	} else if s.PersonaID != nil {
		for i := range ps {
			if ps[i].ID == *s.PersonaID {
				persona = &ps[i]
				break
			}
		}
	}

	policy := prgates.PresetPolicy(prgates.PresetOff)
	personaName := "Assistant"
	var personaID any
	if persona != nil {
		policy = prgates.ParsePolicy(persona.PrGates)
		personaName = persona.Name
		personaID = persona.ID
	}

	// Resolve active or requested repository and its saved push/gate policy.
	repos, err := d.Q.ChatRepositories(ctx, s.ChatID)
	if err != nil {
		return nil, err
	}
	wantRepo := strings.TrimSpace(in.Repository)
	if wantRepo == "" && chat.RepoUrl != nil {
		wantRepo = *chat.RepoUrl
	}
	var repoURL string
	for _, r := range repos {
		if wantRepo == "" || r.RepoUrl == wantRepo || r.Directory == wantRepo || strings.TrimSuffix(r.RepoUrl, ".git") == strings.TrimSuffix(wantRepo, ".git") {
			repoURL = r.RepoUrl
			break
		}
	}
	if repoURL == "" {
		repoURL = wantRepo
	}

	var repoPolicyOut map[string]any
	if repoURL != "" {
		row, err := d.Q.GetRepositoryPushPolicy(ctx, store.GetRepositoryPushPolicyParams{UserID: s.UserID, RepoUrl: repoURL})
		if err == nil {
			cfg := prgates.ParseRepoConfigJSON(row.GateConfig)
			repoPolicyOut = map[string]any{
				"repository":       row.RepoUrl,
				"auto_push":        row.AutoPush,
				"gate_storage":     prgates.NormalizeGateStorage(row.GateStorage),
				"has_gate_config":  !cfg.Empty(),
				"repo_gate_config": cfg,
			}
		} else if !errors.Is(err, pgx.ErrNoRows) {
			return nil, err
		} else {
			repoPolicyOut = map[string]any{
				"repository":      repoURL,
				"auto_push":       false,
				"gate_storage":    prgates.StorageUnset,
				"has_gate_config": false,
			}
		}
	}

	return map[string]any{
		"persona_id":        personaID,
		"persona_name":      personaName,
		"persona_pr_gates":  policy,
		"enabled_gate_ids":  policy.EnabledGateIDs(),
		"enabled_count":     policy.EnabledCount(),
		"total_gates":       prgates.TotalGates(),
		"repository_policy": repoPolicyOut,
		"catalog":           prgates.Catalog(),
	}, nil
}

type InferRepoGatesIn struct {
	Repository string `json:"repository,omitempty" jsonschema:"Repository URL or checkout directory attached to this chat; defaults to the active repository"`
}

func inferRepoGatesTool(ctx context.Context, d Deps, c agents.Caller, in InferRepoGatesIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	repo, err := resolveCodingChatRepo(ctx, d, c, in.Repository)
	if err != nil {
		return nil, err
	}
	return runPRGateJob(ctx, d, c, "infer_repo_gates", "infer", PRGateInferJobParams{
		Repository: repo.RepoUrl,
		Directory:  repo.Directory,
		UserID:     s.UserID.String(),
	}, prGateInferTimeout)
}

type ValidateGatesYAMLIn struct {
	YAML             string   `json:"yaml" jsonschema:"Candidate .vesper/gates.yaml content to validate"`
	SamplePaths      []string `json:"sample_paths,omitempty" jsonschema:"Optional repository-relative file paths to dry-run when_changed command filters and pattern path globs"`
	SampleAddedLines []string `json:"sample_added_lines,omitempty" jsonschema:"Optional sample added code lines (without leading +) to test forbidden_patterns and secret detection"`
}

func validateGatesYAMLTool(_ context.Context, _ Deps, _ agents.Caller, in ValidateGatesYAMLIn) (any, error) {
	if strings.TrimSpace(in.YAML) == "" {
		return nil, apperr.Invalid("yaml", "yaml content is required")
	}
	return prgates.ValidateYAMLWithSamples(in.YAML, in.SamplePaths, in.SampleAddedLines), nil
}

type RunPRGatesIn struct {
	Repository string          `json:"repository,omitempty" jsonschema:"Repository URL or checkout directory; defaults to the chat's active repository"`
	Branch     string          `json:"branch,omitempty" jsonschema:"Optional branch name to report (defaults to current HEAD branch)"`
	Title      string          `json:"title,omitempty" jsonschema:"Optional candidate PR title to validate against the PR contract gate"`
	Body       string          `json:"body,omitempty" jsonschema:"Optional candidate PR description Markdown to validate against the PR contract gate"`
	Draft      bool            `json:"draft,omitempty" jsonschema:"Treat this pre-flight run as a draft PR"`
	Preset     string          `json:"preset,omitempty" jsonschema:"Optional preset override (fast, standard, strict) to dry-run instead of the persona's saved PR gate settings"`
	Policy     *prgates.Policy `json:"policy,omitempty" jsonschema:"Optional explicit PR gate policy override for a dry-run"`
}

func runPRGatesTool(ctx context.Context, d Deps, c agents.Caller, in RunPRGatesIn) (any, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	repo, err := resolveCodingChatRepo(ctx, d, c, in.Repository)
	if err != nil {
		return nil, err
	}

	policy := prgates.PresetPolicy(prgates.PresetOff)
	personaName := "Assistant"
	if s.PersonaID != nil {
		if p, err := d.Q.GetPersona(ctx, store.GetPersonaParams{ID: *s.PersonaID, WorkspaceID: c.Agent.WorkspaceID, UserID: s.UserID}); err == nil {
			policy = prgates.ParsePolicy(p.PrGates)
			personaName = p.Name
		}
	}
	if in.Policy != nil {
		p := *in.Policy
		if err := p.Normalize(); err != nil {
			return nil, err
		}
		policy = p
	} else if strings.TrimSpace(in.Preset) != "" {
		p := prgates.Policy{Preset: strings.TrimSpace(in.Preset)}
		if err := p.Normalize(); err != nil {
			return nil, err
		}
		policy = p
	}
	if !policy.AnyEnabled() {
		// If the persona has PR gates off and didn't specify a preset, default
		// pre-flight run_pr_gates to "standard" so the tool is immediately useful!
		policy = prgates.PresetPolicy(prgates.PresetStandard)
	}

	return runPRGateJob(ctx, d, c, "run_pr_gates", "run", PRGateRunJobParams{
		Repository:  repo.RepoUrl,
		Directory:   repo.Directory,
		Branch:      strings.TrimSpace(in.Branch),
		Title:       strings.TrimSpace(in.Title),
		Body:        in.Body,
		Draft:       in.Draft,
		Policy:      policy,
		PersonaName: personaName,
		UserID:      s.UserID.String(),
	}, prGateRunTimeout)
}

type ProposePRGateSettingsIn struct {
	Persona     string              `json:"persona,omitempty" jsonschema:"Target persona name to update (defaults to you or the chat host) when proposing pr_gates"`
	PRGates     *prgates.Policy     `json:"pr_gates,omitempty" jsonschema:"Proposed persona-level PR quality gate policy (pass preset like fast/standard/strict, individual boolean checkboxes, limits, auto_remediate / max_remediation_attempts, or run_mode: always, or ask to have the persona ask the person before running gates)"`
	Repository  string              `json:"repository,omitempty" jsonschema:"Target repository URL when proposing repo_config or gate_storage (defaults to the chat's active repository)"`
	GateStorage string              `json:"gate_storage,omitempty" jsonschema:"Optional per-repository gate storage preference: 'internal' (store gate config inside Vesper with no .vesper/gates.yaml in the repo), 'repo' (commit .vesper/gates.yaml in the repo), or 'unset' (ask before creating)"`
	RepoConfig  *prgates.RepoConfig `json:"repo_config,omitempty" jsonschema:"Optional repository-level gate commands/patterns stored internally in Vesper without editing the repo"`
	Summary     string              `json:"summary,omitempty" jsonschema:"Concise explanation for the person on why these settings fit their workflow, at most 800 characters"`
}

func proposePRGateSettingsTool(ctx context.Context, d Deps, c agents.Caller, in ProposePRGateSettingsIn) (any, error) {
	s, err := chatScopeFor(ctx, d, c)
	if err != nil {
		return nil, err
	}
	if s == nil {
		return nil, apperr.Conflict("propose_pr_gate_settings only works in a chat with a person")
	}
	prop, target, err := d.Runs.ProposePRGateSettings(ctx, c.Agent.WorkspaceID, *c.RunID, runs.PRGateProposalInput{
		PersonaName: in.Persona,
		PRGates:     in.PRGates,
		Repository:  in.Repository,
		RepoConfig:  in.RepoConfig,
		GateStorage: in.GateStorage,
		Summary:     in.Summary,
	})
	if err != nil {
		return nil, err
	}
	var targetDesc []string
	if target != nil {
		targetDesc = append(targetDesc, "persona "+target.Name)
	}
	if prop.Repository != nil && *prop.Repository != "" {
		targetDesc = append(targetDesc, "repository "+*prop.Repository)
	}
	tell := fmt.Sprintf("Proposed PR quality gate settings for %s. The person sees an interactive approval card in chat with Apply settings and Decline; nothing changes until they approve.", strings.Join(targetDesc, " and "))
	out := map[string]any{
		"proposal_id":     prop.ID,
		"state":           prop.State,
		"tell_the_person": tell,
	}
	if target != nil {
		out["target_persona"] = target.Name
	}
	if prop.Repository != nil {
		out["repository"] = *prop.Repository
	}
	if prop.ProposedGateStorage != nil {
		out["gate_storage"] = *prop.ProposedGateStorage
	}
	return out, nil
}

func resolveCodingChatRepo(ctx context.Context, d Deps, c agents.Caller, want string) (store.ChatRepository, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return store.ChatRepository{}, err
	}
	ws := c.Agent.WorkspaceID
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: ws})
	if err != nil {
		return store.ChatRepository{}, err
	}
	spec, err := runs.Spec(run)
	if err != nil {
		return store.ChatRepository{}, err
	}
	if spec.Mode("repo:read") == agentdef.Denied {
		return store.ChatRepository{}, apperr.Conflict("this chat cannot inspect repositories")
	}
	chat, err := d.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: s.ChatID, WorkspaceID: ws})
	if err != nil {
		return store.ChatRepository{}, err
	}
	repos, err := d.Q.ChatRepositories(ctx, s.ChatID)
	if err != nil {
		return store.ChatRepository{}, err
	}
	want = strings.TrimSpace(want)
	if want == "" && chat.RepoUrl != nil {
		want = *chat.RepoUrl
	}
	for _, r := range repos {
		if want == "" || r.RepoUrl == want || r.Directory == want || strings.TrimSuffix(r.RepoUrl, ".git") == strings.TrimSuffix(want, ".git") {
			return r, nil
		}
	}
	return store.ChatRepository{}, apperr.Invalid("repository", "no matching repository attached to this chat; call use_repository first")
}

func runPRGateJob(ctx context.Context, d Deps, c agents.Caller, toolName, op string, params any, timeout time.Duration) (any, error) {
	if c.RunID == nil {
		return nil, apperr.Conflict("%s requires a running turn", toolName)
	}
	run, err := d.Q.GetRun(ctx, store.GetRunParams{ID: *c.RunID, WorkspaceID: c.Agent.WorkspaceID})
	if err != nil {
		return nil, err
	}
	if run.State != "running" {
		return nil, apperr.Conflict("run is not running")
	}
	rawParams, err := json.Marshal(params)
	if err != nil {
		return nil, err
	}
	row, err := d.Q.CreatePRGateJob(ctx, store.CreatePRGateJobParams{
		RunID:  run.ID,
		Op:     op,
		Params: rawParams,
	})
	if err != nil {
		return nil, err
	}
	pollCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	t := time.NewTicker(prGateJobPollInterval)
	defer t.Stop()
	for {
		cur, err := d.Q.GetPRGateJob(pollCtx, row.ID)
		if err != nil {
			return nil, err
		}
		switch cur.Status {
		case "completed":
			var out any
			if len(cur.Result) > 0 {
				if err := json.Unmarshal(cur.Result, &out); err != nil {
					return nil, err
				}
			}
			return out, nil
		case "failed", "canceled":
			msg := cur.Error
			if msg == "" {
				msg = "PR gate job " + cur.Status
			}
			return nil, apperr.Conflict("%s %s: %s", toolName, cur.Status, msg)
		}
		select {
		case <-pollCtx.Done():
			failMsg := toolName + " timed out waiting for the runner"
			if ctx.Err() != nil {
				failMsg = toolName + " canceled by caller"
			}
			cctx, ccancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
			_ = d.Q.FailPRGateJob(cctx, store.FailPRGateJobParams{ID: row.ID, Error: failMsg})
			ccancel()
			return nil, apperr.Conflict("%s", failMsg)
		case <-t.C:
		}
	}
}
