package runner_test

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/runner"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testenv"
)

func TestRunnerPRGatesStageEnforcementAndTamperProtection(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	t.Setenv("FAKE_HARNESS_MODE", "chat")

	// Prepare a bare repo whose base branch (main) has a real .vesper/gates.yaml.
	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	if err := os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755); err != nil {
		t.Fatal(err)
	}
	gatesYAML := `version: 1
commands:
  build:
    - name: Check build
      run: test -f app.go
  lint:
    - name: Check lint
      run: '! grep -q "FORBIDDEN_LINT" app.go'
  tests:
    - name: Check tests
      run: test -f app_test.go
forbidden_patterns:
  - id: no-swallowed-sql
    name: No swallowed SQL errors
    pattern: '_\s*=\s*pool\.QueryRow\('
    paths: ["**/*.go"]
    exclude_paths: ["**/*_test.go"]
    message: Handle SQL errors explicitly
`
	if err := os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n\nfunc Hello() string { return \"ok\" }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "app_test.go"), []byte("package app\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go", "app_test.go")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml and app")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/alpha.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	if _, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"}); err != nil {
		t.Fatal(err)
	}
	gh := &fakeGitHub{t: t, bare: bare}
	srv := httptest.NewServer(gh)
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	// Enable auto_push on the repo so we can verify failed gates BLOCK auto_push!
	repoURL := "https://github.com/acme/alpha.git"
	if _, err := e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	}); err != nil {
		t.Fatal(err)
	}

	// Create a coding persona with Standard PR Quality Gates enabled.
	p := e.persona("JudyStrict", true, false)
	stdBytes, err := prgates.PresetPolicy(prgates.PresetStandard).MarshalJSONBytes()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: stdBytes,
	}); err != nil {
		t.Fatal(err)
	}

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/alpha", nil); err != nil {
		t.Fatal(err)
	}
	dir := ".lazyagents/repos/acme/alpha"

	// Case 1: Branch violates base .vesper/gates.yaml forbidden_patterns AND tries to
	// delete .vesper/gates.yaml on the PR head to bypass it!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/tamper && rm .vesper/gates.yaml && printf 'package app\\nfunc Bad() { _ = pool.QueryRow() }\\n' > app.go && printf 'package app\\n// test\\n' >> app_test.go && git add -A && git commit -qm 'Attempt bypass'")
	run := e.chatRun(chat.ID)
	goodBody := "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR"
	req1, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/tamper", Title: "Attempt bypass", Body: goodBody,
	})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "cd "+dir+" && true")

	staged1, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req1.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	// Must NOT auto-ship! Must remain pending with failed gate_report + config_modified=true!
	if staged1.State != "pending" {
		t.Fatalf("tampered/failing push state = %q, want pending (auto_push must be blocked)", staged1.State)
	}
	var rep1 prgates.Report
	if err := json.Unmarshal(staged1.GateReport, &rep1); err != nil {
		t.Fatalf("unmarshal gate_report: %v (raw=%s)", err, staged1.GateReport)
	}
	if rep1.Status != prgates.StatusFailed || !rep1.ConfigModified || rep1.ConfigSource != prgates.SourceCheckedInYAML {
		t.Fatalf("rep1 = %+v, want failed + config_modified=true + base .vesper/gates.yaml", rep1)
	}
	foundPatternFail := false
	for _, ch := range rep1.Checks {
		if ch.ID == prgates.GateNoSecretsAndPatterns && ch.Status == prgates.StatusFailed && strings.Contains(ch.Detail, "no-swallowed-sql") {
			foundPatternFail = true
		}
	}
	if !foundPatternFail {
		t.Fatalf("base .vesper/gates.yaml forbidden_patterns did not catch swallowed SQL: %+v", rep1.Checks)
	}

	// Verify live lifecycle state="pr_gates" run events were emitted for the animated card!
	evts, err := e.q.ListRunEvents(e.ctx, store.ListRunEventsParams{RunID: run.ID, Seq: 0})
	if err != nil {
		t.Fatal(err)
	}
	prGateEvents := 0
	for _, ev := range evts {
		if ev.Type != "lifecycle" {
			continue
		}
		var pl map[string]any
		if json.Unmarshal(ev.Payload, &pl) == nil && pl["state"] == "pr_gates" {
			prGateEvents++
		}
	}
	if prGateEvents < 3 {
		t.Fatalf("expected live pr_gates lifecycle events (>=3), got %d", prGateEvents)
	}

	// Verify prompt injection wrote the persona's active PR quality gates into the turn instructions.
	instReply := e.postSh(chat.ID, "cat AGENTS.md .agents/rules/vesper-*.md 2>/dev/null || true")
	if !strings.Contains(instReply, "PR Quality Gates (JudyStrict") || !strings.Contains(instReply, "run_pr_gates") {
		t.Fatalf("persona PR quality gates not injected into turn instructions: %.600s", instReply)
	}

	// Case 2: Clean branch that passes every gate -> auto_push ships cleanly!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/clean-win && printf 'package app\\nfunc Hello() string { return \"clean\" }\\n' > app.go && printf '// ok\\n' >> app_test.go && git add -A && git commit -qm 'Clean change with test'")
	req2, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/clean-win", Title: "Ship clean change", Body: goodBody,
	})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "cd "+dir+" && true")

	staged2, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req2.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if staged2.State != "pushed" || staged2.PrUrl == nil {
		t.Fatalf("clean passing push state=%q err=%v report=%s", staged2.State, staged2.Error, staged2.GateReport)
	}
	var rep2 prgates.Report
	if err := json.Unmarshal(staged2.GateReport, &rep2); err != nil {
		t.Fatal(err)
	}
	if rep2.Status != prgates.StatusPassed || rep2.FailedCount != 0 || rep2.ConfigModified {
		t.Fatalf("rep2 = %+v, want passed with 0 failures", rep2)
	}

	// Case 3: Multi-branch staging — branch feat/fails-lint contains FORBIDDEN_LINT,
	// then workspace checks out clean branch feat/clean-win before staging runs.
	// Detached worktree verification must evaluate feat/fails-lint's exact commit,
	// not HEAD (feat/clean-win), so lint catches FORBIDDEN_LINT and blocks auto_push.
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/fails-lint && printf 'package app\\n// FORBIDDEN_LINT\\nfunc X() {}\\n' > app.go && printf '// test\\n' >> app_test.go && git add -A && git commit -qm 'Add lint violation' && git checkout -q feat/clean-win")
	req3, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/fails-lint", Title: "Branch with lint violation", Body: goodBody,
	})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "cd "+dir+" && true")

	staged3, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req3.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	if staged3.State != "pending" {
		t.Fatalf("multi-branch failing push state=%q, want pending (must evaluate feat/fails-lint, not HEAD)", staged3.State)
	}
	var rep3 prgates.Report
	if err := json.Unmarshal(staged3.GateReport, &rep3); err != nil {
		t.Fatal(err)
	}
	lintFailed := false
	for _, ch := range rep3.Checks {
		if ch.ID == prgates.GateLint && ch.Status == prgates.StatusFailed {
			lintFailed = true
		}
	}
	if rep3.Status != prgates.StatusFailed || !lintFailed {
		t.Fatalf("expected lint failure on detached worktree for feat/fails-lint, got %+v", rep3)
	}
}

func TestRunnerInTurnPRGateInferAndRunJobs(t *testing.T) {
	e := setup(t)
	t.Setenv("FAKE_HARNESS_MODE", "chat")

	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	if err := os.WriteFile(filepath.Join(seedDir, "go.mod"), []byte("module example.com/demo\n\ngo 1.24\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "main.go"), []byte("package main\n\nfunc main() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, seedDir, "add", "go.mod", "main.go")
	gitIn(t, seedDir, "commit", "-qm", "Add go module")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/demo.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)

	p := e.persona("Inspector", true, false)
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/demo", nil); err != nil {
		t.Fatal(err)
	}

	// First turn clones the repo into .lazyagents/repos/acme/demo.
	dir := ".lazyagents/repos/acme/demo"
	e.postSh(chat.ID, "cd "+dir+" && ls")
	run := e.chatRun(chat.ID)

	// Queue an infer job and run a turn so the live pr_gates worker claims & completes it.
	inferParams, _ := json.Marshal(agentapi.PRGateInferJobParams{
		Repository: "https://github.com/acme/demo.git",
		Directory:  dir,
		UserID:     e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "infer", Params: inferParams})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "sleep 0.3")
	done, err := e.q.GetPRGateJob(e.ctx, job.ID)
	if err != nil {
		t.Fatal(err)
	}
	if done.Status != "completed" {
		t.Fatalf("infer job status=%q err=%q", done.Status, done.Error)
	}
	var inf prgates.InferenceResult
	if err := json.Unmarshal(done.Result, &inf); err != nil {
		t.Fatalf("unmarshal infer result: %v", err)
	}
	if len(inf.Stacks) != 1 || inf.Stacks[0] != "go" || !strings.Contains(inf.SuggestedYAML, "go test ./...") {
		t.Fatalf("unexpected inference result: %+v", inf)
	}
	if !inf.AskStorageLocation || inf.GateStorage != prgates.StorageUnset {
		t.Fatalf("fresh repo infer should ask storage location, got %+v", inf)
	}

	// Save internal storage + custom repo config; next infer must report internal and NOT ask.
	internalCfgBytes, _ := json.Marshal(prgates.RepoConfig{
		Version:  1,
		Commands: prgates.CommandSet{Build: []prgates.CommandSpec{{Name: "Internal check", Run: "true"}}},
	})
	internalStorage := prgates.StorageInternal
	if _, err := e.q.SetRepositoryGateConfig(e.ctx, store.SetRepositoryGateConfigParams{
		WorkspaceID: e.ws,
		UserID:      e.me.ID,
		RepoUrl:     "https://github.com/acme/demo.git",
		GateConfig:  internalCfgBytes,
		GateStorage: &internalStorage,
	}); err != nil {
		t.Fatal(err)
	}
	job2, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "infer", Params: inferParams})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "sleep 0.3")
	done2, err := e.q.GetPRGateJob(e.ctx, job2.ID)
	if err != nil {
		t.Fatal(err)
	}
	var inf2 prgates.InferenceResult
	if err := json.Unmarshal(done2.Result, &inf2); err != nil {
		t.Fatalf("unmarshal infer2 result: %v", err)
	}
	if inf2.AskStorageLocation || inf2.GateStorage != prgates.StorageInternal || !inf2.HasInternalConfig {
		t.Fatalf("internal repo infer should not ask storage location, got %+v", inf2)
	}

	// Queue an in-turn "run" pre-flight job and verify it executes and uses internal repo_settings!
	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  "https://github.com/acme/demo.git",
		Directory:   dir,
		Policy:      prgates.PresetPolicy(prgates.PresetFast),
		PersonaName: "Inspector",
		Title:       "Add feature",
		Body:        "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR",
		UserID:      e.me.ID.String(),
	})
	runJob, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "sleep 0.4")
	doneRun, err := e.q.GetPRGateJob(e.ctx, runJob.ID)
	if err != nil {
		t.Fatal(err)
	}
	if doneRun.Status != "completed" {
		t.Fatalf("run job status=%q err=%q", doneRun.Status, doneRun.Error)
	}
	var preflight prgates.Report
	if err := json.Unmarshal(doneRun.Result, &preflight); err != nil {
		t.Fatalf("unmarshal preflight report: %v", err)
	}
	if preflight.Status != prgates.StatusPassed || preflight.PassedCount != 3 || preflight.ConfigSource != prgates.SourceRepoSettings {
		t.Fatalf("preflight report = %+v, want passed (3/3) from repo_settings", preflight)
	}

	// Adding .vesper/gates.yaml on an internal-storage repo must fail gate_storage_policy!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -b feat/bad-gates-file && mkdir -p .vesper && printf 'version: 1\\n' > .vesper/gates.yaml && git add .vesper/gates.yaml && git commit -qm 'Add forbidden gates file'")
	runJob2, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "sleep 0.4")
	doneRun2, err := e.q.GetPRGateJob(e.ctx, runJob2.ID)
	if err != nil {
		t.Fatal(err)
	}
	var badPreflight prgates.Report
	if err := json.Unmarshal(doneRun2.Result, &badPreflight); err != nil {
		t.Fatalf("unmarshal badPreflight: %v", err)
	}
	if badPreflight.Status != prgates.StatusFailed {
		t.Fatalf("expected failed preflight when adding .vesper/gates.yaml on internal repo, got %+v", badPreflight)
	}
	foundStorageFail := false
	for _, ch := range badPreflight.Checks {
		if ch.ID == prgates.GateStoragePolicy && ch.Status == prgates.StatusFailed {
			foundStorageFail = true
		}
	}
	if !foundStorageFail {
		t.Fatalf("expected gate_storage_policy failure in checks, got %+v", badPreflight.Checks)
	}
}

type gateSvcBackend struct {
	*svcBackend
	gateEnvs []map[string]string
	gateNets [][]string
}

func (b *gateSvcBackend) Start(ctx context.Context, runID string, spec runner.ExecSpec) (runner.Process, error) {
	if strings.HasPrefix(spec.Name, "lazyagents-pr-gate-") {
		b.mu.Lock()
		envCopy := make(map[string]string, len(spec.Env))
		for k, v := range spec.Env {
			envCopy[k] = v
		}
		b.gateEnvs = append(b.gateEnvs, envCopy)
		b.gateNets = append(b.gateNets, append([]string(nil), spec.Networks...))
		b.mu.Unlock()
	}
	return b.svcBackend.Start(ctx, runID, spec)
}

func TestRunnerPRGatesReceivesTurnServiceEnvAndNetworks(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	t.Setenv("FAKE_HARNESS_MODE", "chat")
	b := &gateSvcBackend{svcBackend: &svcBackend{Fake: e.runner.Backend.(*runner.Fake)}}
	e.runner.Backend = b

	const wantDB = "postgres://postgres@postgres:5432/pr_gate_service_db"
	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	if err := os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755); err != nil {
		t.Fatal(err)
	}
	gatesYAML := `version: 1
commands:
  tests:
    - name: Verify service DB env
      run: test "$TEST_DATABASE_URL" = "` + wantDB + `" && test -z "${GH_TOKEN:-}"
`
	if err := os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "app_test.go"), []byte("package app\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go", "app_test.go")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/gatedb.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	if _, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"}); err != nil {
		t.Fatal(err)
	}
	gh := &fakeGitHub{t: t, bare: bare}
	srv := httptest.NewServer(gh)
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	repoURL := "https://github.com/acme/gatedb.git"
	recipe, _ := json.Marshal(testenv.Recipe{Services: []agentdef.Service{{
		Name:   "postgres",
		Image:  "postgres:17-alpine",
		Expose: map[string]string{"TEST_DATABASE_URL": wantDB},
	}}})
	if err := e.q.CreateInferredTestEnvironment(e.ctx, store.CreateInferredTestEnvironmentParams{
		WorkspaceID: e.ws, Repo: testenv.RepoKey(repoURL), Recipe: recipe, InferredFrom: []string{".github/workflows/ci.yml"},
	}); err != nil {
		t.Fatal(err)
	}

	p := e.persona("JudyDB", true, false)
	pol := prgates.Policy{Preset: prgates.PresetCustom, Tests: true}
	polBytes, err := pol.MarshalJSONBytes()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	}); err != nil {
		t.Fatal(err)
	}

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/gatedb", nil); err != nil {
		t.Fatal(err)
	}
	dir := ".lazyagents/repos/acme/gatedb"

	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/db-gate && printf '// change\\n' >> app.go && printf '// test\\n' >> app_test.go && git add -A && git commit -qm 'Change with DB gate'")
	run := e.chatRun(chat.ID)
	req, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/db-gate",
		Title: "Verify DB gate env", Body: "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR",
	})
	if err != nil {
		t.Fatal(err)
	}
	e.postSh(chat.ID, "cd "+dir+" && true")

	staged, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	if err != nil {
		t.Fatal(err)
	}
	var rep prgates.Report
	if err := json.Unmarshal(staged.GateReport, &rep); err != nil {
		t.Fatalf("unmarshal gate_report: %v (raw=%s)", err, staged.GateReport)
	}
	if rep.Status != prgates.StatusPassed {
		t.Fatalf("expected DB-dependent PR gate to pass, got %+v", rep)
	}

	b.mu.Lock()
	defer b.mu.Unlock()
	if len(b.gateEnvs) == 0 {
		t.Fatal("expected at least one lazyagents-pr-gate exec")
	}
	lastEnv := b.gateEnvs[len(b.gateEnvs)-1]
	lastNets := b.gateNets[len(b.gateNets)-1]
	if lastEnv["TEST_DATABASE_URL"] != wantDB {
		t.Fatalf("gate TEST_DATABASE_URL = %q, want %q", lastEnv["TEST_DATABASE_URL"], wantDB)
	}
	if lastEnv["GH_TOKEN"] != "" {
		t.Fatalf("gate received unexpected GH_TOKEN")
	}
	if len(lastNets) == 0 || !strings.HasPrefix(lastNets[0], "net-") {
		t.Fatalf("gate networks = %v, want service network net-*", lastNets)
	}
}

func TestRunnerPRGatesBaseTreeInferenceAndOffPresetInternalGuard(t *testing.T) {
	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	t.Setenv("FAKE_HARNESS_MODE", "chat")

	bare, seedDir := bareRepo(t), t.TempDir()
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, "backend"), 0o755))
	must(os.WriteFile(filepath.Join(seedDir, "backend", "go.mod"), []byte("module example.com/backend\n\ngo 1.24\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "backend", "app.go"), []byte("package backend\n\nfunc Ping() string { return \"pong\" }\n"), 0o644))
	gitIn(t, seedDir, "add", "backend")
	gitIn(t, seedDir, "commit", "-qm", "Add backend module")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	repoURL := "https://github.com/acme/mono.git"
	config := filepath.Join(t.TempDir(), "gitconfig")
	_, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", repoURL).CombinedOutput()
	must(err)
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	_, err = e.runner.Secrets.(*secrets.Service).Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)
	srv := httptest.NewServer(&fakeGitHub{t: t, bare: bare})
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	p := e.persona("MonoBot", true, false)
	polBytes, _ := prgates.Policy{Preset: prgates.PresetCustom, Build: true}.MarshalJSONBytes()
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes})
	must(err)
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/mono", nil)
	must(err)
	dir := ".lazyagents/repos/acme/mono"

	// 1. Staging auto-infers backend/go.mod from baseSHA via git ls-tree (not hardcoded paths).
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/backend && printf '// edit\\n' >> backend/app.go && git add -A && git commit -qm 'Edit backend'")
	run := e.chatRun(chat.ID)
	req1, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/backend", Title: "Edit backend", Body: "ok",
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && true")
	staged1, _ := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req1.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	var rep1 prgates.Report
	if err := json.Unmarshal(staged1.GateReport, &rep1); err != nil || !strings.Contains(rep1.ConfigSource, "backend/go.mod") || len(rep1.Checks) != 1 || rep1.Checks[0].Command != "go build ./..." {
		t.Fatalf("expected staging inference from backend/go.mod running go build ./..., got %+v (err=%v)", rep1, err)
	}

	// 2. With persona gates OFF + gate_storage=internal + auto_push=true, adding
	// .vesper/gates.yaml must STILL fail gate_storage_policy and block auto-ship.
	offBytes, _ := prgates.PresetPolicy(prgates.PresetOff).MarshalJSONBytes()
	internal := prgates.StorageInternal
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: offBytes})
	must(err)
	_, err = e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true, GateStorage: &internal})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/clutter && mkdir -p .vesper && printf 'version: 1\\n' > .vesper/gates.yaml && git add -A && git commit -qm 'Add forbidden gates file'")
	req2, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/clutter", Title: "Add gates file", Body: "ok",
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && true")
	staged2, _ := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req2.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	var rep2 prgates.Report
	if err := json.Unmarshal(staged2.GateReport, &rep2); err != nil || staged2.State != "pending" || rep2.Status != prgates.StatusFailed || !rep2.ConfigModified || len(rep2.Checks) != 1 || rep2.Checks[0].ID != prgates.GateStoragePolicy {
		t.Fatalf("expected pending gate_storage_policy failure when preset=off, state=%q rep=%+v err=%v", staged2.State, rep2, err)
	}
}
