package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"time"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// ensureWorkspace creates a run's workspace: in a folder on the person's
// machine when they turned host folders on and this runner has a folder
// configured, otherwise as the backend always has.
func (r *Runner) ensureWorkspace(ctx context.Context, run store.Run) error {
	hf, ok := r.Backend.(HostFolders)
	if !ok || hf.HostWorkspacesDir() == "" {
		return r.Backend.EnsureWorkspace(ctx, run.ID.String())
	}
	on, err := r.q().HostFolderWorkspaces(ctx, run.WorkspaceID)
	if err != nil {
		return err
	}
	if !on {
		return r.Backend.EnsureWorkspace(ctx, run.ID.String())
	}
	folder, err := hf.EnsureHostWorkspace(ctx, run.ID.String())
	if err != nil || folder == "" {
		return err
	}
	return r.q().SetRunWorkspaceHostPath(ctx, store.SetRunWorkspaceHostPathParams{ID: run.ID, WorkspaceHostPath: &folder})
}

// wsID names the workspace a run executes in.
func wsID(run store.Run) string {
	return run.ID.String()
}

// childDir is kept as a no-op helper after delegated worktrees were removed.
func childDir(_ store.Run) string {
	return ""
}

// ---------------------------------------------------------------- start

// start prepares a queued run's workspace and marks it running; its first
// turn (created at dispatch) is picked up by the next Tick.
func (r *Runner) start(ctx context.Context, run store.Run) {
	c, err := r.load(ctx, run.ID)
	if err != nil {
		r.Log.Error("load run", "run", run.ID, "err", err)
		return
	}
	log := r.Log.With("run", run.ID, "label", c.label)
	fail := func(msg string) {
		log.Warn("run failed to start", "reason", msg)
		r.end(ctx, c, "failed", msg, runs.VerbRunFailed)
	}
	if err := r.checkSpec(c.spec); err != nil {
		fail(err.Error())
		return
	}
	plan, err := PlanSecrets(ctx, r.q(), run.WorkspaceID, nil, c.spec)
	if err != nil {
		fail("Couldn't read secrets: " + err.Error())
		return
	}

	if runs.IsChatPurpose(c.run.Purpose) {
		plan = ChatSecretPlan(plan, c.spec)
	}
	key, _ := HarnessKey(c.spec)
	if r.Cfg.RequireHarnessKey && key.Secret != "" && !hasSecret(plan, key.Secret) {
		fail(fmt.Sprintf("No %s secret: add an API key in Settings → Connections & secrets, then dispatch again.", key.Secret))
		return
	}
	env, err := SecretEnv(ctx, r.Secrets, run.WorkspaceID, nil, plan)
	if err != nil {
		fail("Couldn't decrypt secrets: " + err.Error())
		return
	}
	// Setup may clone a private repo even when the agent can only read it.
	if gh := env["GH_TOKEN"]; gh == "" && (allowedScope(c.spec, "repo:read") || allowedScope(c.spec, "repo:write")) {
		if v, err := r.Secrets.Reveal(ctx, run.WorkspaceID, "git:pat"); err == nil {
			env["GH_TOKEN"] = v
		}
	}
	// Same for the SSH key: setup clones over SSH even when the agent only reads.
	if env[SSHKeyEnv] == "" && (allowedScope(c.spec, "repo:read") || allowedScope(c.spec, "repo:write")) {
		if v, err := r.Secrets.Reveal(ctx, run.WorkspaceID, "git:ssh"); err == nil {
			env[SSHKeyEnv] = v
		}
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		if !allowedScope(c.spec, "repo:write") {
			ScrubChatGitEnv(env, "")
		}
	}
	setupStart := time.Now()
	if runs.IsChatPurpose(c.run.Purpose) {
		chat, e := r.q().ChatSessionForRun(ctx, &c.run.ID)
		if e != nil {
			fail("Could not find the chat for recovery.")
			return
		}
		previous, e := r.q().PreviousChatWorkspaces(ctx, store.PreviousChatWorkspacesParams{RunID: c.run.ID, ChatID: chat.ID})
		if e != nil {
			fail("Could not find earlier workspaces.")
			return
		}
		for _, old := range previous {
			if e = r.checkpoint(ctx, old.ID); e != nil {
				fail("Could not save an earlier chat workspace: " + e.Error())
				return
			}
		}
	}
	// Recovering earlier work can take minutes; a run cancelled meanwhile must
	// not get a workspace nobody records, so it would never be removed.
	if cur, err := r.q().LockRunNoWait(ctx, run.ID); err != nil || cur.State != "starting" {
		if err != nil {
			log.Error("recheck run before setup", "err", err)
		}
		return
	}
	if err := r.ensureWorkspace(ctx, run); err != nil {
		fail("Couldn't create the workspace: " + err.Error())
		return
	}
	// Record workspace_volume immediately so failed, timed-out, or cancelled
	// setups are tracked and never orphan allocated workspace disks.
	vol := run.ID.String()
	if err := r.q().SetRunWorkspace(ctx, store.SetRunWorkspaceParams{ID: run.ID, WorkspaceVolume: &vol}); err != nil {
		_ = r.Backend.RemoveWorkspace(context.Background(), vol)
		fail("Couldn't record the workspace: " + err.Error())
		return
	}
	c.run.WorkspaceVolume = &vol
	branch := BranchName(c.agent.Handle, c.label, c.title)
	ident, err := runCommitEnv(ctx, r.q(), c)
	if err != nil {
		fail("Couldn't load the commit author: " + err.Error())
		return
	}
	maps.Copy(env, ident)
	script := SetupScriptWithCheckpoint("", "", "", "", branch, ident["GIT_AUTHOR_NAME"], ident["GIT_AUTHOR_EMAIL"], c.spec.Setup)
	if r.wantsRepoMap(c) {
		script += "\n" + baseCommitScript("", "")
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		if script, err = chatSetupScript(ctx, r.q(), c); err != nil {
			fail("Couldn't prepare the chat workspace: " + err.Error())
			return
		}
	}
	// The repository's test environment: install its tools, or, the first
	// time, report the files a first recipe is inferred from.
	testRepo := testEnvRepo(ctx, r.q(), c)
	recipe, hasRecipe := r.loadTestEnv(ctx, c, testRepo)
	if runs.IsChatPurpose(c.run.Purpose) {
		script += "\n" + chatSetupCredentialsDone(c) + r.chatTestEnvironmentScript(ctx, c)
	} else {
		script += "\n" + recipe.NixInstallScript()
		if testRepo != "" && !hasRecipe && len(c.spec.Services) == 0 {
			script += testFilesScript()
		}
	}
	r.event(ctx, run.ID, "lifecycle", map[string]any{"state": "starting", "runner": r.Cfg.ID, "backend": r.Backend.Name(), "branch": branch})
	var (
		output     string
		tail       string
		baseCommit string
		baseRef    string
	)
	if c.spec.Harness == agentdef.HarnessLocal && runs.IsChatPurpose(c.run.Purpose) && !allowedScope(c.spec, "repo:write") {
		// Pure conversation local-model chats run in-process on the runner host
		// and don't need to boot a microVM just to run mkdir.
		r.addTiming(run.ID, time.Since(setupStart), 0, 0)
	} else {
		proc, err := r.Backend.Start(ctx, run.ID.String(), ExecSpec{
			Name: "vesper-setup-" + run.ID.String(), Argv: []string{"sh", "-c", script}, Env: env,
		})
		if err != nil {
			fail("Couldn't start the workspace setup: " + err.Error())
			return
		}
		stop := r.supervise(ctx, c, proc, ScriptTimeout, nil, nil)
		var code int
		output, code, err = captureProcess(ctx, proc)
		expired, _ := stop()
		if ctx.Err() != nil {
			return
		}
		if runs.IsChatPurpose(c.run.Purpose) && r.finishStoppedChatSetup(ctx, c) {
			return
		}
		if expired {
			err = errors.Join(err, errors.New("workspace setup timed out"))
		}
		r.addTiming(run.ID, time.Since(setupStart), 0, 0)
		var testFiles map[string][]byte
		output, testFiles = takeTestFiles(redact(output, env))
		output, baseCommit, baseRef = takeBaseCommit(output)
		output = r.recordEnvironment(ctx, c, output, err != nil || code != 0)
		tail = lastLines(output, 30)
		if err != nil || code != 0 {
			fail(fmt.Sprintf("Workspace setup failed (exit %d):\n%s", code, tail))
			return
		}
		r.inferTestEnv(ctx, c, testRepo, testFiles)
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		r.recordRecoveredChatCheckpoints(ctx, run.ID, output)
	}
	if baseCommit != "" {
		r.event(ctx, run.ID, "lifecycle", map[string]any{"state": repoMapEvent, "commit": baseCommit, "ref": baseRef})
	}
	r.event(ctx, run.ID, "lifecycle", map[string]any{"state": "workspace_ready", "branch": branch, "log": tail})

	err = pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		var chat store.ChatSession
		if runs.IsChatPurpose(c.run.Purpose) {
			var err error
			chat, err = lockRunChat(ctx, q, c.run)
			if err != nil {
				return err
			}
		}
		cur, err := q.LockRun(ctx, run.ID)
		if err != nil {
			return err
		}
		if token := executionToken(ctx); token != nil && (cur.ExecutionToken == nil || *cur.ExecutionToken != *token || cur.ExecutionExpiresAt == nil || !cur.ExecutionExpiresAt.After(time.Now())) {
			return errors.New("setup execution lease was lost")
		}
		if runs.IsChatPurpose(c.run.Purpose) && cur.State == "paused" {
			if err := idleChat(ctx, q, chat, cur, "idle"); err != nil {
				return err
			}
			return runs.ResumeInterruptedChat(ctx, q, chat.ID, run.ID, nil, 0)
		}
		if cur.State != "starting" {
			return nil // cancelled while setting up
		}
		if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: run.ID, State: "running"}); err != nil {
			return err
		}
		b, _ := json.Marshal(map[string]any{"state": "running", "mode": "managed"})
		if err := q.AddRunEvent(ctx, store.AddRunEventParams{RunID: run.ID, Type: "lifecycle", Payload: b}); err != nil {
			return err
		}
		return runs.RecomputeAgentStatus(ctx, q, c.agent.ID)
	})
	if err != nil {
		log.Error("mark running", "err", err)
		return
	}
	log.Info("run started", "branch", branch)
}

func hasSecret(plan []SecretDecision, name string) bool {
	for _, d := range plan {
		if d.Name == name && d.Injected {
			return true
		}
	}
	return false
}

func allowedScope(spec agentdef.Resolved, scope string) bool {
	for _, s := range spec.Scopes {
		if s.Scope == scope {
			return s.Mode == agentdef.Allowed
		}
	}
	return false
}
