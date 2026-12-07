package runner_test

import (
	"context"
	"encoding/json"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/google/uuid"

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
	e.setenv("FAKE_HARNESS_MODE", "chat")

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
	dir := ".vesper-run/repos/acme/alpha"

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

// TestRunnerPRGatesSkippedAtPersonsRequest stages a push whose request_push
// asked to skip the gates: the lint violation goes unchecked, the secrets scan
// still runs and can still fail, and the push never auto-ships.
func TestRunnerPRGatesSkippedAtPersonsRequest(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")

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
  lint:
    - name: Check lint
      run: '! grep -q "FORBIDDEN_LINT" app.go'
forbidden_patterns:
  - id: no-swallowed-sql
    name: No swallowed SQL errors
    pattern: '_\s*=\s*pool\.QueryRow\('
    paths: ["**/*.go"]
`
	if err := os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go")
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
	srv := httptest.NewServer(&fakeGitHub{t: t, bare: bare})
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	repoURL := "https://github.com/acme/alpha.git"
	if _, err := e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	}); err != nil {
		t.Fatal(err)
	}
	p := e.persona("JudySkip", true, false)
	policy := prgates.PresetPolicy(prgates.PresetStandard)
	// No follow-up remediation turn: this test is about staging alone.
	noRemediation := false
	policy.AutoRemediate = &noRemediation
	stdBytes, err := policy.MarshalJSONBytes()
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
	dir := ".vesper-run/repos/acme/alpha"

	// The report request_push records when the person asks to skip the gates.
	skippedReport := func(branch string) []byte {
		runPolicy, skipped := policy.WithGatesSkipped()
		rep := prgates.NewPendingReport(runPolicy, "JudySkip", repoURL, branch)
		rep.MarkGatesSkipped("skip PR gates", skipped)
		raw, err := json.Marshal(rep)
		if err != nil {
			t.Fatal(err)
		}
		return raw
	}
	stage := func(branch, script string) (store.PushRequest, prgates.Report) {
		t.Helper()
		e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b "+branch+" && "+script+" && git add -A && git commit -qm 'Change'")
		run := e.chatRun(chat.ID)
		// No PR contract sections in the body: skipped gates don't check it.
		req, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
			WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
			PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: branch, Title: "Ship it", Body: "no sections",
			GateReport: skippedReport(branch),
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
		return staged, rep
	}
	checkStatus := func(rep prgates.Report, id string) string {
		for _, ch := range rep.Checks {
			if ch.ID == id {
				return ch.Status
			}
		}
		return ""
	}

	// A lint violation the person chose not to check: skipped, secrets scan
	// passes, and the push waits for the person even though the repo auto-pushes.
	staged, rep := stage("feat/skip-lint", "printf 'package app\\n// FORBIDDEN_LINT\\n' > app.go")
	if staged.State != "pending" {
		t.Fatalf("skipped-gates push state = %q, want pending (never auto-ship)", staged.State)
	}
	if rep.Status != prgates.StatusSkipped || !rep.GatesSkipped || rep.SkipReason != "skip PR gates" {
		t.Fatalf("report = %+v, want skipped with the person's reason", rep)
	}
	if got := checkStatus(rep, prgates.GateLint); got != prgates.StatusSkipped {
		t.Fatalf("lint check = %q, want skipped", got)
	}
	if got := checkStatus(rep, prgates.GateNoSecretsAndPatterns); got != prgates.StatusPassed {
		t.Fatalf("secrets scan = %q, want passed", got)
	}

	// Skipping never turns off the secrets and forbidden-pattern scan.
	_, rep = stage("feat/skip-sql", "printf 'package app\\nfunc Bad() { _ = pool.QueryRow() }\\n' > app.go")
	if rep.Status != prgates.StatusFailed || checkStatus(rep, prgates.GateNoSecretsAndPatterns) != prgates.StatusFailed || !rep.GatesSkipped {
		t.Fatalf("report = %+v, want the forbidden-pattern scan to fail while the rest stay skipped", rep)
	}
}

func TestRunnerInTurnPRGateInferAndRunJobs(t *testing.T) {
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")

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

	// First turn clones the repo into .vesper-run/repos/acme/demo.
	dir := ".vesper-run/repos/acme/demo"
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
	if strings.HasPrefix(spec.Name, "vesper-pr-gate-") {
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
	e.setenv("FAKE_HARNESS_MODE", "chat")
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
	dir := ".vesper-run/repos/acme/gatedb"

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
		t.Fatal("expected at least one vesper-pr-gate exec")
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
	e.setenv("FAKE_HARNESS_MODE", "chat")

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
	dir := ".vesper-run/repos/acme/mono"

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

type countingGateBackend struct {
	*runner.Fake
	mu            sync.Mutex
	tier2Commands int
}

func (b *countingGateBackend) Start(ctx context.Context, runID string, spec runner.ExecSpec) (runner.Process, error) {
	if strings.HasPrefix(spec.Name, "vesper-pr-gate-") && spec.Env["VESPER_HEAD_SHA"] != "" {
		b.mu.Lock()
		b.tier2Commands++
		b.mu.Unlock()
	}
	return b.Fake.Start(ctx, runID, spec)
}

func (b *countingGateBackend) resetCount() {
	b.mu.Lock()
	b.tier2Commands = 0
	b.mu.Unlock()
}

func (b *countingGateBackend) count() int {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.tier2Commands
}

func TestRunnerPRGatesStageReusesCleanInTurnTier2(t *testing.T) {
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
	e.setenv("FAKE_HARNESS_MODE", "chat")
	cb := &countingGateBackend{Fake: e.runner.Backend.(*runner.Fake)}
	e.runner.Backend = cb

	bare, seedDir := bareRepo(t), t.TempDir()
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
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
`
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n\nfunc Hello() string { return \"ok\" }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app_test.go"), []byte("package app\n"), 0o644))
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go", "app_test.go")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml and app")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	repoURL := "https://github.com/acme/alpha.git"
	config := filepath.Join(t.TempDir(), "gitconfig")
	out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", repoURL).CombinedOutput()
	if err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	_, err = e.runner.Secrets.(*secrets.Service).Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)
	srv := httptest.NewServer(&fakeGitHub{t: t, bare: bare})
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	_, err = e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	})
	must(err)

	p := e.persona("CacheBot", true, false)
	stdPol := prgates.PresetPolicy(prgates.PresetStandard)
	stdBytes, err := stdPol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: stdBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/alpha", nil)
	must(err)
	dir := ".vesper-run/repos/acme/alpha"
	goodBody := "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR"

	// Helper: wait for a queued pr_gate_job to complete and touch markerFile so
	// the fake harness shell wakes up deterministically without fixed sleeps.
	signalWhenDone := func(jobID uuid.UUID) string {
		marker := filepath.Join(t.TempDir(), "done-"+jobID.String()[:8])
		go func() {
			deadline := time.Now().Add(15 * time.Second)
			for time.Now().Before(deadline) {
				if j, jerr := e.q.GetPRGateJob(e.ctx, jobID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
					_ = os.WriteFile(marker, []byte(j.Status), 0o644)
					return
				}
				time.Sleep(20 * time.Millisecond)
			}
			_ = os.WriteFile(marker, []byte("timeout"), 0o644)
		}()
		return marker
	}
	waitScript := func(marker string) string {
		return "i=0; while [ ! -f '" + marker + "' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done"
	}

	// Case 1: Clean commit -> run_pr_gates passes -> staging in the same turn
	// reuses all 3 Tier 2 gates without re-executing build/lint/tests.
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/reuse-ok && printf 'package app\\nfunc Hello() string { return \"v1\" }\\n' > app.go && printf '// v1\\n' >> app_test.go && git add -A && git commit -qm 'Clean commit v1'")
	run := e.chatRun(chat.ID)
	cb.resetCount()

	runParams1, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/reuse-ok",
		Policy:      stdPol,
		PersonaName: "CacheBot",
		Title:       "Ship clean change",
		Body:        goodBody,
		UserID:      e.me.ID.String(),
	})
	job1, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams1})
	must(err)
	req1, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/reuse-ok", Title: "Ship clean change", Body: goodBody,
	})
	must(err)
	e.postSh(chat.ID, waitScript(signalWhenDone(job1.ID)))

	done1, err := e.q.GetPRGateJob(e.ctx, job1.ID)
	must(err)
	if done1.Status != "completed" {
		t.Fatalf("case 1 job status=%q err=%q", done1.Status, done1.Error)
	}
	staged1, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req1.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if staged1.State != "pushed" {
		t.Fatalf("case 1 push state=%q err=%v report=%s", staged1.State, staged1.Error, staged1.GateReport)
	}
	var rep1 prgates.Report
	must(json.Unmarshal(staged1.GateReport, &rep1))
	if got := cb.count(); got != 3 {
		t.Fatalf("case 1 Tier 2 command executions = %d, want 3 (once in run_pr_gates, 0 in staging)", got)
	}
	reusedCount := 0
	for _, ch := range rep1.Checks {
		if ch.Tier == 2 && ch.Status == prgates.StatusPassed && strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
			reusedCount++
		}
	}
	if reusedCount != 3 {
		t.Fatalf("case 1 expected 3 reused Tier 2 checks in staging report, got %d: %+v", reusedCount, rep1.Checks)
	}
	if rep1.SelfCheck == nil || rep1.SelfCheck.HeadSHA != rep1.HeadSHA || rep1.SelfCheck.Status != prgates.StatusPassed {
		t.Fatalf("case 1 staging report must carry the passing self-check on the same head, got self_check=%+v head=%q", rep1.SelfCheck, rep1.HeadSHA)
	}
	if rep1.ReuseMissReason != "" {
		t.Fatalf("case 1 full reuse must not report a miss, got %q", rep1.ReuseMissReason)
	}

	// Case 2: Commit after run_pr_gates within the same turn introduces
	// FORBIDDEN_LINT -> staging MUST invalidate cache, re-run Tier 2, and block auto_push.
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/post-edit && printf 'package app\\nfunc Hello() string { return \"v2\" }\\n' > app.go && printf '// v2\\n' >> app_test.go && git add -A && git commit -qm 'Clean before gate'")
	cb.resetCount()

	runParams2, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/post-edit",
		Policy:      stdPol,
		PersonaName: "CacheBot",
		Title:       "Sneak lint violation",
		Body:        goodBody,
		UserID:      e.me.ID.String(),
	})
	job2, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams2})
	must(err)
	req2, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/post-edit", Title: "Sneak lint violation", Body: goodBody,
	})
	must(err)
	marker2 := signalWhenDone(job2.ID)
	e.postSh(chat.ID, waitScript(marker2)+" && cd "+dir+" && printf 'package app\\n// FORBIDDEN_LINT\\nfunc Hello() string { return \"bad\" }\\n' > app.go && git add -A && git commit -qm 'Add lint violation after run_pr_gates'")

	staged2, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req2.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if staged2.State != "pending" {
		t.Fatalf("case 2 push state=%q, want pending (post-gate commit must bust cache and fail lint)", staged2.State)
	}
	var rep2 prgates.Report
	must(json.Unmarshal(staged2.GateReport, &rep2))
	if got := cb.count(); got != 6 {
		t.Fatalf("case 2 Tier 2 command executions = %d, want 6 (3 in run_pr_gates + 3 fresh in staging)", got)
	}
	lintFailed := false
	for _, ch := range rep2.Checks {
		if strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
			t.Fatalf("case 2 check %s unexpectedly reused after HEAD changed: %+v", ch.ID, ch)
		}
		if ch.ID == prgates.GateLint && ch.Status == prgates.StatusFailed {
			lintFailed = true
		}
	}
	if !lintFailed {
		t.Fatalf("case 2 expected fresh lint failure in staging, got %+v", rep2.Checks)
	}
	if rep2.SelfCheck == nil || rep2.SelfCheck.HeadSHA == rep2.HeadSHA {
		t.Fatalf("case 2 self-check should be on the pre-edit head, got self_check=%+v head=%q", rep2.SelfCheck, rep2.HeadSHA)
	}
	if !strings.Contains(rep2.ReuseMissReason, "HEAD moved") || !strings.Contains(rep2.ReuseMissReason, "after run_pr_gates") {
		t.Fatalf("case 2 staging must say HEAD moved after run_pr_gates, got %q", rep2.ReuseMissReason)
	}

	// Case 3: Draft run_pr_gates skips tests (build & lint pass), then non-draft
	// request_push stages -> build & lint reused, tests executed fresh (3 total).
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/draft-then-ready && printf 'package app\\nfunc Hello() string { return \"v3\" }\\n' > app.go && printf '// v3\\n' >> app_test.go && git add -A && git commit -qm 'Ready change'")
	cb.resetCount()

	runParams3, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/draft-then-ready",
		Policy:      stdPol,
		PersonaName: "CacheBot",
		Title:       "Ready PR after draft check",
		Body:        goodBody,
		Draft:       true,
		UserID:      e.me.ID.String(),
	})
	job3, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams3})
	must(err)
	req3, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/draft-then-ready", Title: "Ready PR after draft check", Body: goodBody, Draft: false,
	})
	must(err)
	e.postSh(chat.ID, waitScript(signalWhenDone(job3.ID)))

	staged3, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req3.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if staged3.State != "pushed" {
		t.Fatalf("case 3 push state=%q report=%s", staged3.State, staged3.GateReport)
	}
	var rep3 prgates.Report
	must(json.Unmarshal(staged3.GateReport, &rep3))
	if got := cb.count(); got != 3 {
		t.Fatalf("case 3 Tier 2 command executions = %d, want 3 (build+lint in draft run_pr_gates, tests in staging)", got)
	}
	for _, ch := range rep3.Checks {
		switch ch.ID {
		case prgates.GateBuild, prgates.GateLint:
			if !strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
				t.Errorf("case 3 %s should be reused, got %+v", ch.ID, ch)
			}
		case prgates.GateTests:
			if ch.Status != prgates.StatusPassed || strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
				t.Errorf("case 3 tests must run fresh (not reused from draft skip), got %+v", ch)
			}
		}
	}
	if rep3.ReuseMissReason != "" {
		t.Errorf("case 3 tests were skipped in the draft self-check, so running them is not a reuse miss; got %q", rep3.ReuseMissReason)
	}

	// Case 4: Dirty worktree during run_pr_gates (even with CleanWorktree disabled)
	// must NOT cache results for staging.
	noCleanPol := prgates.Policy{
		Preset: prgates.PresetCustom,
		Build:  true,
		Lint:   true,
		Tests:  true,
	}
	noCleanBytes, err := noCleanPol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: noCleanBytes,
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/dirty-gate && printf 'package app\\nfunc Hello() string { return \"v4\" }\\n' > app.go && printf '// v4\\n' >> app_test.go && git add -A && git commit -qm 'Clean commit before dirty file' && printf 'temp\\n' > stray.tmp")
	cb.resetCount()

	runParams4, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/dirty-gate",
		Policy:      noCleanPol,
		PersonaName: "CacheBot",
		Title:       "Dirty during preflight",
		Body:        goodBody,
		UserID:      e.me.ID.String(),
	})
	job4, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams4})
	must(err)
	req4, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/dirty-gate", Title: "Dirty during preflight", Body: goodBody,
	})
	must(err)
	marker4 := signalWhenDone(job4.ID)
	e.postSh(chat.ID, waitScript(marker4)+" && rm -f "+dir+"/stray.tmp")

	staged4, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req4.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	var rep4 prgates.Report
	must(json.Unmarshal(staged4.GateReport, &rep4))
	if got := cb.count(); got != 6 {
		t.Fatalf("case 4 Tier 2 command executions = %d, want 6 (dirty preflight must not populate cache)", got)
	}
	for _, ch := range rep4.Checks {
		if strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
			t.Fatalf("case 4 check %s unexpectedly reused from dirty preflight: %+v", ch.ID, ch)
		}
	}
	if !strings.Contains(rep4.ReuseMissReason, "uncommitted changes during run_pr_gates") {
		t.Fatalf("case 4 staging must explain the dirty self-check, got %q", rep4.ReuseMissReason)
	}
}

func TestRunnerDraftFirstBackupBeforeTier2AndReadyPromotion(t *testing.T) {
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
	e.setenv("FAKE_HARNESS_MODE", "chat")

	bare, seedDir := bareRepo(t), t.TempDir()
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))

	// The Tier 2 build command verifies that feat/draft-first was ALREADY pushed
	// to the bare remote at VESPER_HEAD_SHA before Tier 2 started running.
	gatesYAML := "version: 1\n" +
		"commands:\n" +
		"  build:\n" +
		"    - name: Verify draft backup precedes Tier 2\n" +
		"      run: \"[ \\\"$(git rev-parse --abbrev-ref HEAD)\\\" != \\\"feat/draft-first\\\" ] || [ \\\"$(git --git-dir='" + bare + "' rev-parse --verify -q refs/heads/feat/draft-first)\\\" = \\\"$VESPER_HEAD_SHA\\\" ]\"\n" +
		"  lint:\n" +
		"    - name: Check lint\n" +
		"      run: '! grep -q \"FORBIDDEN_LINT\" app.go'\n" +
		"  tests:\n" +
		"    - name: Check tests\n" +
		"      run: test -f app_test.go\n" +
		"forbidden_patterns:\n" +
		"  - id: no-swallowed-sql\n" +
		"    name: No swallowed SQL errors\n" +
		"    pattern: '_\\s*=\\s*pool\\.QueryRow\\('\n" +
		"    paths: [\"**/*.go\"]\n" +
		"    exclude_paths: [\"**/*_test.go\"]\n" +
		"    message: Handle SQL errors explicitly\n"
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n\nfunc Hello() string { return \"ok\" }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app_test.go"), []byte("package app\n"), 0o644))
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go", "app_test.go")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml and app")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	repoURL := "https://github.com/acme/alpha.git"
	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", repoURL).CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	_, err := e.runner.Secrets.(*secrets.Service).Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)
	gh := &fakeGitHub{t: t, bare: bare}
	srv := httptest.NewServer(gh)
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	_, err = e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	})
	must(err)

	p := e.persona("DraftFirstBot", true, false)
	stdPol := prgates.PresetPolicy(prgates.PresetStandard)
	stdBytes, err := stdPol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: stdBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/alpha", nil)
	must(err)
	dir := ".vesper-run/repos/acme/alpha"
	goodBody := "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR"

	signalWhenDone := func(jobID uuid.UUID) string {
		marker := filepath.Join(t.TempDir(), "done-"+jobID.String()[:8])
		go func() {
			deadline := time.Now().Add(15 * time.Second)
			for time.Now().Before(deadline) {
				if j, jerr := e.q.GetPRGateJob(e.ctx, jobID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
					_ = os.WriteFile(marker, []byte(j.Status), 0o644)
					return
				}
				time.Sleep(20 * time.Millisecond)
			}
			_ = os.WriteFile(marker, []byte("timeout"), 0o644)
		}()
		return marker
	}
	waitScript := func(marker string) string {
		return "i=0; while [ ! -f '" + marker + "' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done"
	}

	// Case 1: Mid-turn run_pr_gates backs up feat/draft-first as a Draft PR BEFORE Tier 2
	// starts, returns draft_pr_url, and even after git fetch syncs origin/feat/draft-first,
	// request_push(draft:false) promotes the existing Draft PR to Ready for review!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/draft-first && printf 'package app\\nfunc Hello() string { return \"backed-up\" }\\n' > app.go && printf '// ok\\n' >> app_test.go && git add -A && git commit -qm 'Implement draft-first change'")
	run := e.chatRun(chat.ID)

	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/draft-first",
		Policy:      stdPol,
		PersonaName: "DraftFirstBot",
		Title:       "Draft title before checks",
		Body:        goodBody,
		UserID:      e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	must(err)
	e.postSh(chat.ID, waitScript(signalWhenDone(job.ID)))

	done, err := e.q.GetPRGateJob(e.ctx, job.ID)
	must(err)
	if done.Status != "completed" {
		t.Fatalf("case 1 job status=%q err=%q", done.Status, done.Error)
	}
	var jobRep prgates.Report
	must(json.Unmarshal(done.Result, &jobRep))
	if jobRep.Status != prgates.StatusPassed || jobRep.DraftPRURL == "" || jobRep.DraftPRNumber == 0 {
		t.Fatalf("case 1 expected passing report with draft backup PR, got %+v", jobRep)
	}
	gh.mu.Lock()
	if len(gh.pulls) != 1 || gh.pulls[0]["draft"] != true {
		t.Fatalf("case 1 expected 1 draft PR on GitHub after run_pr_gates, got %+v", gh.pulls)
	}
	gh.mu.Unlock()

	// Sync origin/feat/draft-first locally (so BundleScript sees 0 unpushed commits)
	// and call request_push(draft:false) to mark the draft PR Ready for review!
	reqPromote, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/draft-first",
		Title: "Ready PR title after checks", Body: goodBody, Draft: false,
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && git fetch -q origin")

	promoted, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: reqPromote.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if promoted.State != "pushed" || promoted.PrState == nil || *promoted.PrState != "open" || promoted.PrUrl == nil || *promoted.PrUrl != jobRep.DraftPRURL {
		t.Fatalf("case 1 expected promoted ready PR state=pushed pr_state=open url=%s, got state=%q pr_state=%v url=%v err=%v", jobRep.DraftPRURL, promoted.State, promoted.PrState, promoted.PrUrl, promoted.Error)
	}
	gh.mu.Lock()
	if len(gh.pulls) != 1 || gh.pulls[0]["draft"] != false || gh.pulls[0]["title"] != "Ready PR title after checks" {
		t.Fatalf("case 1 expected existing PR promoted to non-draft with updated title, got %+v", gh.pulls)
	}
	gh.mu.Unlock()

	// Case 2: Tier 2 lint fails during staging -> work is STILL backed up as a Draft PR
	// before Tier 2 runs, while auto-ship stays blocked (state=pending, pr_state=draft)!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/lint-fail-draft && printf 'package app\\n// FORBIDDEN_LINT\\nfunc Y() {}\\n' > app.go && printf '// test\\n' >> app_test.go && git add -A && git commit -qm 'Fails Tier 2 lint'")
	reqFail, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/lint-fail-draft",
		Title: "Work preserved as draft on lint failure", Body: goodBody, Draft: false,
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && true")

	stagedFail, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: reqFail.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if stagedFail.State != "pending" || stagedFail.PrUrl == nil || stagedFail.PrState == nil || *stagedFail.PrState != "draft" {
		t.Fatalf("case 2 expected pending push request with draft backup PR preserved, got state=%q pr_url=%v pr_state=%v err=%v", stagedFail.State, stagedFail.PrUrl, stagedFail.PrState, stagedFail.Error)
	}
	gh.mu.Lock()
	if len(gh.pulls) != 2 || gh.pulls[1]["draft"] != true {
		t.Fatalf("case 2 expected second PR to stay draft on GitHub when Tier 2 fails, got %+v", gh.pulls)
	}
	gh.mu.Unlock()

	// Case 3: Tier 1 forbidden pattern fails -> NO Draft PR is pushed to GitHub!
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b feat/secret-blocked && printf 'package app\\nfunc Bad() { _ = pool.QueryRow() }\\n' > app.go && printf '// test\\n' >> app_test.go && git add -A && git commit -qm 'Violates Tier 1 pattern'")
	reqBlocked, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/secret-blocked",
		Title: "Should never push draft on secret failure", Body: goodBody, Draft: false,
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && true")

	stagedBlocked, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: reqBlocked.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if stagedBlocked.State != "pending" || stagedBlocked.PrUrl != nil {
		t.Fatalf("case 3 expected pending push request with NO draft PR on Tier 1 security failure, got state=%q pr_url=%v", stagedBlocked.State, stagedBlocked.PrUrl)
	}
	gh.mu.Lock()
	if len(gh.pulls) != 2 {
		t.Fatalf("case 3 must not open a PR when Tier 1 forbidden_patterns fails, got %+v", gh.pulls)
	}
	gh.mu.Unlock()

	// Case 4: a workflow change passes every gate, yet gets NO draft backup (its
	// branch would run the workflow) and never auto-ships: it waits on the card.
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q main && git checkout -q -b ci/workflow && mkdir -p .github/workflows && printf 'on: push\\n' > .github/workflows/ci.yml && printf '// test\\n' >> app_test.go && git add -A && git commit -qm 'Add CI workflow'")
	reqWorkflow, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "ci/workflow",
		Title: "Add CI workflow", Body: goodBody, Draft: false,
	})
	must(err)
	e.postSh(chat.ID, "cd "+dir+" && true")

	stagedWorkflow, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: reqWorkflow.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	var wfRep prgates.Report
	must(json.Unmarshal(stagedWorkflow.GateReport, &wfRep))
	if stagedWorkflow.State != "pending" || stagedWorkflow.PrUrl != nil || wfRep.Status != prgates.StatusPassed || !wfRep.WorkflowsModified {
		t.Fatalf("case 4 expected a pending, flagged, passing request with no draft PR, got state=%q pr_url=%v status=%q workflows_modified=%v err=%v",
			stagedWorkflow.State, stagedWorkflow.PrUrl, wfRep.Status, wfRep.WorkflowsModified, stagedWorkflow.Error)
	}
	if branch := gitIn(t, bare, "for-each-ref", "refs/heads/ci/workflow"); strings.TrimSpace(branch) != "" {
		t.Fatalf("case 4 workflow change reached a branch before approval: %s", branch)
	}
	gh.mu.Lock()
	if len(gh.pulls) != 2 {
		t.Fatalf("case 4 must not open a PR for an unapproved workflow change, got %+v", gh.pulls)
	}
	gh.mu.Unlock()
}

func TestRunnerPRGatesAutoRemediationLoopAndGuards(t *testing.T) {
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
	e.setenv("FAKE_HARNESS_MODE", "chat-gate-remediate")

	bare, seedDir := bareRepo(t), t.TempDir()
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
	gatesYAML := `version: 1
commands:
  lint:
    - name: Check lint
      run: '! grep -q "FORBIDDEN_LINT" app.go'
`
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n\nfunc Hello() string { return \"ok\" }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app_test.go"), []byte("package app\n"), 0o644))
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go", "app_test.go")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml and app")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	repoURL := "https://github.com/acme/alpha.git"
	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", repoURL).CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	_, err := e.runner.Secrets.(*secrets.Service).Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)
	gh := &fakeGitHub{t: t, bare: bare}
	srv := httptest.NewServer(gh)
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL
	_, err = e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	})
	must(err)

	dir := ".vesper-run/repos/acme/alpha"
	countRemediations := func(runID uuid.UUID) int {
		t.Helper()
		turns, err := e.q.ListTurns(e.ctx, runID)
		must(err)
		n := 0
		for _, tr := range turns {
			if tr.Trigger == runs.TriggerPRGateRemediation {
				n++
			}
		}
		return n
	}

	// Case 1: Automatic remediation fixes lint on attempt 1, supersedes the
	// blocked push request, and auto-ships cleanly.
	p1 := e.persona("AutoFixBot", true, false)
	pol1 := prgates.Policy{
		Preset:                 prgates.PresetCustom,
		PRContract:             true,
		CleanWorktree:          true,
		Lint:                   true,
		MaxRemediationAttempts: 2,
	}
	pol1Bytes, err := pol1.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{ID: p1.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: pol1Bytes})
	must(err)

	chat1, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p1.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat1.ID, "acme/alpha", nil)
	must(err)

	e.setenv("FAKE_HARNESS_PUSH_BRANCH", "feat/auto-fix")
	e.setenv("FAKE_HARNESS_REMEDIATE_SH", "cd "+dir+" && git checkout -q feat/auto-fix && printf 'package app\\nfunc Hello() string { return \"fixed\" }\\n' > app.go && git add app.go && git commit -qm 'Fix lint violation'")
	e.setenv("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH", "feat/auto-fix")

	reply1 := e.postSh(chat1.ID, "cd "+dir+" && git checkout -q -b feat/auto-fix && printf 'package app\\n// FORBIDDEN_LINT\\nfunc Hello() string { return \"bad\" }\\n' > app.go && git add app.go && git commit -qm 'Add lint violation'")
	if !strings.Contains(reply1, "attempt 1 of 2") || !strings.Contains(reply1, "Lint & format clean") {
		t.Fatalf("expected remediation follow-up reply referencing attempt 1 of 2 and lint failure, got:\n%s", reply1)
	}

	run1 := e.chatRun(chat1.ID)
	if got := countRemediations(run1.ID); got != 1 {
		t.Fatalf("case 1 remediation turns = %d, want 1", got)
	}
	pushes1, err := e.q.ChatPushRequests(e.ctx, chat1.ID)
	must(err)
	if len(pushes1) != 2 {
		t.Fatalf("case 1 push requests = %d, want 2 (initial superseded + remediated pushed)", len(pushes1))
	}
	if pushes1[0].State != "declined" || pushes1[1].State != "pushed" || pushes1[1].PrUrl == nil {
		t.Fatalf("case 1 push states = [%q, %q] pr_url=%v, want [declined, pushed]", pushes1[0].State, pushes1[1].State, pushes1[1].PrUrl)
	}
	var rep1 prgates.Report
	must(json.Unmarshal(pushes1[1].GateReport, &rep1))
	if rep1.Status != prgates.StatusPassed || rep1.RemediationAttempt != 1 || rep1.MaxRemediationAttempts != 2 {
		t.Fatalf("case 1 remediated gate report = %+v, want passed attempt 1/2", rep1)
	}

	// Case 2: Bounded cap — when remediation repeatedly fails lint, runner stops
	// after max_remediation_attempts (2) and leaves the latest request pending.
	chat2, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p1.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat2.ID, "acme/alpha", nil)
	must(err)

	e.setenv("FAKE_HARNESS_PUSH_BRANCH", "feat/still-broken")
	e.setenv("FAKE_HARNESS_REMEDIATE_SH", "cd "+dir+" && git checkout -q feat/still-broken && printf '// FORBIDDEN_LINT retry\\n' >> app.go && git add app.go && git commit -qm 'Still failing lint'")
	e.setenv("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH", "feat/still-broken")

	reply2 := e.postSh(chat2.ID, "cd "+dir+" && git checkout -q -b feat/still-broken && printf 'package app\\n// FORBIDDEN_LINT\\nfunc StillBad() {}\\n' > app.go && git add app.go && git commit -qm 'Initial lint failure'")
	if !strings.Contains(reply2, "attempt 2 of 2") {
		t.Fatalf("case 2 expected final remediation reply to be attempt 2 of 2, got:\n%s", reply2)
	}
	run2 := e.chatRun(chat2.ID)
	if got := countRemediations(run2.ID); got != 2 {
		t.Fatalf("case 2 remediation turns = %d, want 2 (must stop at cap)", got)
	}
	pushes2, err := e.q.ChatPushRequests(e.ctx, chat2.ID)
	must(err)
	latest2 := pushes2[len(pushes2)-1]
	if latest2.State != "pending" {
		t.Fatalf("case 2 latest push state = %q, want pending", latest2.State)
	}
	var rep2 prgates.Report
	must(json.Unmarshal(latest2.GateReport, &rep2))
	if rep2.Status != prgates.StatusFailed || rep2.RemediationAttempt != 2 || rep2.MaxRemediationAttempts != 2 {
		t.Fatalf("case 2 latest gate report = %+v, want failed attempt 2/2", rep2)
	}

	// Case 3: Tamper protection — modifying .vesper/gates.yaml must NEVER
	// trigger automatic remediation, even when auto_remediate is enabled.
	chat3, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p1.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat3.ID, "acme/alpha", nil)
	must(err)

	e.setenv("FAKE_HARNESS_PUSH_BRANCH", "feat/tamper-no-loop")
	e.setenv("FAKE_HARNESS_REMEDIATE_SH", "echo SHOULD_NOT_RUN")
	e.setenv("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH", "")

	e.postSh(chat3.ID, "cd "+dir+" && git checkout -q -b feat/tamper-no-loop && rm .vesper/gates.yaml && printf 'package app\\n// FORBIDDEN_LINT\\nfunc X() {}\\n' > app.go && git add -A && git commit -qm 'Tamper gates'")
	if got := countRemediations(e.chatRun(chat3.ID).ID); got != 0 {
		t.Fatalf("case 3 tampered branch triggered %d remediation turns, want 0", got)
	}

	// Case 4: Opt-out (auto_remediate: false) — failing gates skip remediation.
	pOff := e.persona("NoAutoFixBot", true, false)
	autoFalse := false
	polOff := prgates.Policy{
		Preset:        prgates.PresetCustom,
		PRContract:    true,
		Lint:          true,
		AutoRemediate: &autoFalse,
	}
	polOffBytes, err := polOff.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{ID: pOff.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polOffBytes})
	must(err)

	chat4, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &pOff.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat4.ID, "acme/alpha", nil)
	must(err)

	e.setenv("FAKE_HARNESS_PUSH_BRANCH", "feat/opt-out")
	e.postSh(chat4.ID, "cd "+dir+" && git checkout -q -b feat/opt-out && printf 'package app\\n// FORBIDDEN_LINT\\nfunc Y() {}\\n' > app.go && git add app.go && git commit -qm 'Lint fail with auto_remediate=false'")
	if got := countRemediations(e.chatRun(chat4.ID).ID); got != 0 {
		t.Fatalf("case 4 auto_remediate=false triggered %d remediation turns, want 0", got)
	}

	// Case 5: Coordinator child thread at or over token_budget_cap must NOT
	// start automatic remediation turns, and must settle to paused_budget.
	chat5, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p1.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat5.ID, "acme/alpha", nil)
	must(err)
	if _, err := e.pool.Exec(e.ctx, `UPDATE chat_sessions SET parent_coordinator_chat_id = $1, token_budget_cap = 100 WHERE id = $2`, chat1.ID, chat5.ID); err != nil {
		t.Fatal(err)
	}
	e.setenv("FAKE_HARNESS_PUSH_BRANCH", "feat/budget-capped")
	e.setenv("FAKE_HARNESS_REMEDIATE_SH", "echo SHOULD_NOT_RUN")
	e.setenv("FAKE_HARNESS_REMEDIATE_PUSH_BRANCH", "feat/budget-capped")

	e.postSh(chat5.ID, "cd "+dir+" && git checkout -q -b feat/budget-capped && printf 'package app\\n// FORBIDDEN_LINT\\nfunc Z() {}\\n' > app.go && git add app.go && git commit -qm 'Lint fail over budget'")
	if got := countRemediations(e.chatRun(chat5.ID).ID); got != 0 {
		t.Fatalf("case 5 budget-capped coordinator child triggered %d remediation turns, want 0", got)
	}
	gotChat5 := e.chat(chat5.ID)
	if gotChat5.CoordinatorState == nil || *gotChat5.CoordinatorState != runs.CoordinatorStatePausedBudget {
		t.Fatalf("case 5 coordinator_state = %v, want %q", gotChat5.CoordinatorState, runs.CoordinatorStatePausedBudget)
	}
}

func TestRunnerPRGatesLargeDiffOver50FilesReusesCacheAndSetsVesperRunID(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	cb := &countingGateBackend{Fake: e.runner.Backend.(*runner.Fake)}
	e.runner.Backend = cb
	e.setenv("FAKE_HARNESS_MODE", "chat")

	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}

	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
	gatesYAML := `version: 1
commands:
  tests:
    - name: Verify env and uncapped changed files
      run: |
        test -n "$VESPER_RUN_ID"
        printf '%s\n' "$VESPER_CHANGED_FILES" | grep -qx 'pkg55/file55_test.go'
`
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "README.md"), []byte("# repo\n"), 0o644))
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "README.md")
	gitIn(t, seedDir, "commit", "-qm", "Add base gates.yaml")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/alpha.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	_, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)

	gh := &fakeGitHub{t: t, bare: bare}
	srv := httptest.NewServer(gh)
	t.Cleanup(srv.Close)
	e.runner.Cfg.GitHubAPIURL = srv.URL

	repoURL := "https://github.com/acme/alpha.git"
	_, err = e.q.SetRepositoryPushPolicy(e.ctx, store.SetRepositoryPushPolicyParams{
		WorkspaceID: e.ws, UserID: e.me.ID, RepoUrl: repoURL, AutoPush: true,
	})
	must(err)

	p := e.persona("LargeDiffBot", true, false)
	pol := prgates.Policy{
		Preset:        prgates.PresetCustom,
		CleanWorktree: true,
		Tests:         true,
	}
	polBytes, err := pol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/alpha", nil)
	must(err)
	dir := ".vesper-run/repos/acme/alpha"

	// Create 55 files (> CodeChangeMaxFiles=50) including pkg55/file55_test.go.
	makeFiles := "cd " + dir + " && git checkout -q -b feat/large-diff && " +
		"i=1; while [ $i -le 55 ]; do d=$(printf 'pkg%02d' $i); f=$(printf 'file%02d_test.go' $i); mkdir -p \"$d\"; printf 'package p\\n' > \"$d/$f\"; i=$((i+1)); done && " +
		"git add -A && git commit -qm 'Add 55 test files'"
	e.postSh(chat.ID, makeFiles)
	run := e.chatRun(chat.ID)
	cb.resetCount()

	goodBody := "## Problem\nP\n## Change\nC\n## Verification\nV\n## Risk\nR"
	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  repoURL,
		Directory:   dir,
		Branch:      "feat/large-diff",
		Policy:      pol,
		PersonaName: "LargeDiffBot",
		Title:       "Add 55 files",
		Body:        goodBody,
		UserID:      e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	must(err)
	req, err := e.q.CreatePushRequest(e.ctx, store.CreatePushRequestParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: chat.ID, RunID: &run.ID,
		PersonaID: &p.ID, AgentID: run.AgentID, RepoUrl: repoURL, Branch: "feat/large-diff", Title: "Add 55 files", Body: goodBody,
	})
	must(err)

	marker := filepath.Join(t.TempDir(), "done-large")
	go func() {
		deadline := time.Now().Add(15 * time.Second)
		for time.Now().Before(deadline) {
			if j, jerr := e.q.GetPRGateJob(e.ctx, job.ID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
				_ = os.WriteFile(marker, []byte(j.Status), 0o644)
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
		_ = os.WriteFile(marker, []byte("timeout"), 0o644)
	}()
	e.postSh(chat.ID, "i=0; while [ ! -f '"+marker+"' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done")

	doneJob, err := e.q.GetPRGateJob(e.ctx, job.ID)
	must(err)
	if doneJob.Status != "completed" {
		t.Fatalf("pr_gate_job status=%q err=%q", doneJob.Status, doneJob.Error)
	}
	staged, err := e.q.GetPushRequest(e.ctx, store.GetPushRequestParams{ID: req.ID, WorkspaceID: e.ws, UserID: e.me.ID})
	must(err)
	if staged.State != "pushed" {
		t.Fatalf("staged state=%q err=%v report=%s", staged.State, staged.Error, staged.GateReport)
	}
	if got := cb.count(); got != 1 {
		t.Fatalf("Tier 2 gate command executions = %d, want 1 (staging must reuse cache for >50 changed files)", got)
	}
	var displayFiles []runner.CodeChange
	must(json.Unmarshal(staged.Files, &displayFiles))
	if len(displayFiles) != runner.CodeChangeMaxFiles {
		t.Fatalf("stored push_requests.files len = %d, want UI budget cap %d", len(displayFiles), runner.CodeChangeMaxFiles)
	}
	var rep prgates.Report
	must(json.Unmarshal(staged.GateReport, &rep))
	reused := false
	for _, ch := range rep.Checks {
		if ch.ID == prgates.GateTests && ch.Status == prgates.StatusPassed && strings.Contains(ch.Summary, "(reused from run_pr_gates)") {
			reused = true
		}
	}
	if !reused {
		t.Fatalf("expected tests gate to be reused in staging report for 55-file diff: %+v", rep.Checks)
	}
}

type captureEventPublisher struct {
	mu     sync.Mutex
	frames []any
}

func (p *captureEventPublisher) PublishEphemeral(payload any) {
	p.mu.Lock()
	p.frames = append(p.frames, payload)
	p.mu.Unlock()
}

func (p *captureEventPublisher) snapshot() []any {
	p.mu.Lock()
	defer p.mu.Unlock()
	out := make([]any, len(p.frames))
	copy(out, p.frames)
	return out
}

func TestRunnerPRGatesStreamsEphemeralProgressWithoutDBSpam(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	pub := &captureEventPublisher{}
	e.runner.Events = pub
	e.setenv("FAKE_HARNESS_MODE", "chat")

	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}

	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
	gatesYAML := `version: 1
commands:
  tests:
    - name: Go server tests
      run: |
        echo "Testing Go packages:"
        echo "  ./internal/alpha"
        echo "  ./internal/beta"
        echo "ok  	github.com/acme/repo/internal/alpha	0.100s"
        sleep 1.7
        echo "ok  	github.com/acme/repo/internal/beta	0.200s"
    - name: Swift tests
      run: echo "✔ Test \"smoke\" passed"
`
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n"), 0o644))
	gitIn(t, seedDir, "add", ".vesper/gates.yaml", "app.go")
	gitIn(t, seedDir, "commit", "-qm", "Add streaming test gates")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/alpha.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	_, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)

	p := e.persona("StreamBot", true, false)
	pol := prgates.Policy{Preset: prgates.PresetCustom, Tests: true}
	polBytes, err := pol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/alpha", nil)
	must(err)
	dir := ".vesper-run/repos/acme/alpha"
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/stream && printf '// edit\\n' >> app.go && git add app.go && git commit -qm 'Trigger tests'")
	run := e.chatRun(chat.ID)

	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  "https://github.com/acme/alpha.git",
		Directory:   dir,
		Branch:      "feat/stream",
		Policy:      pol,
		PersonaName: "StreamBot",
		UserID:      e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	must(err)
	marker := filepath.Join(t.TempDir(), "done-stream")
	go func() {
		deadline := time.Now().Add(15 * time.Second)
		for time.Now().Before(deadline) {
			if j, jerr := e.q.GetPRGateJob(e.ctx, job.ID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
				_ = os.WriteFile(marker, []byte(j.Status), 0o644)
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
		_ = os.WriteFile(marker, []byte("timeout"), 0o644)
	}()
	e.postSh(chat.ID, "i=0; while [ ! -f '"+marker+"' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done")

	doneJob, err := e.q.GetPRGateJob(e.ctx, job.ID)
	must(err)
	if doneJob.Status != "completed" {
		t.Fatalf("job status=%q err=%q", doneJob.Status, doneJob.Error)
	}
	var rep prgates.Report
	must(json.Unmarshal(doneJob.Result, &rep))
	if len(rep.Checks) != 1 || len(rep.Checks[0].Subcommands) != 2 {
		t.Fatalf("expected 1 check with 2 subcommand timings, got %+v", rep.Checks)
	}
	if rep.Checks[0].Subcommands[0].Name != "Go server tests" || rep.Checks[0].Subcommands[1].Name != "Swift tests" {
		t.Fatalf("unexpected subcommands: %+v", rep.Checks[0].Subcommands)
	}

	// Verify ephemeral progress frames carried parsed Go package progress and live tail.
	sawLiveProgress := false
	for _, f := range pub.snapshot() {
		raw, _ := json.Marshal(f)
		s := string(raw)
		if strings.Contains(s, `"phase":"progress"`) && strings.Contains(s, `1 / 2 Go pkgs`) && strings.Contains(s, `"tail_lines"`) {
			sawLiveProgress = true
			break
		}
	}
	if !sawLiveProgress {
		t.Fatalf("expected ephemeral pr_gates progress frame with parsed Go pkgs & tail_lines; got %d frames", len(pub.snapshot()))
	}

	// Verify Postgres run_events was NOT spammed with ephemeral phase="progress" rows.
	evts, err := e.q.ListRunEvents(e.ctx, store.ListRunEventsParams{RunID: run.ID, Seq: 0})
	must(err)
	for _, ev := range evts {
		if ev.Type != "lifecycle" {
			continue
		}
		var pl map[string]any
		if json.Unmarshal(ev.Payload, &pl) == nil && pl["state"] == "pr_gates" && pl["phase"] == "progress" {
			t.Fatalf("ephemeral progress frame must not be persisted to run_events: %s", string(ev.Payload))
		}
	}
}

func TestRunnerPRGatesInjectsCodeGraphAffectedTestFiles(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")

	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}

	outFile := filepath.Join(t.TempDir(), "affected-tests.txt")
	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
	must(os.MkdirAll(filepath.Join(seedDir, "pkg/svc"), 0o755))
	must(os.MkdirAll(filepath.Join(seedDir, "pkg/api"), 0o755))
	gatesYAML := "version: 1\ncommands:\n  tests:\n    - name: Capture affected tests\n      run: printf '%s\\n' \"$VESPER_AFFECTED_TEST_FILES\" > " + outFile + "\n"
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "pkg/svc/calc.go"), []byte("package svc\n\nfunc Compute() int { return 1 }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "pkg/api/handler.go"), []byte("package api\n\nimport \"example/pkg/svc\"\n\nfunc Handle() int { return svc.Compute() }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "pkg/api/handler_test.go"), []byte("package api\n\nimport \"testing\"\n\nfunc TestHandle(t *testing.T) { _ = Handle() }\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "pkg/api/unrelated_test.go"), []byte("package api\n\nimport \"testing\"\n\nfunc TestUnrelated(t *testing.T) {}\n"), 0o644))
	gitIn(t, seedDir, "add", ".")
	gitIn(t, seedDir, "commit", "-qm", "Seed repo for affected tests")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/affected.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	_, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)

	p := e.persona("AffectedBot", true, false)
	pol := prgates.Policy{Preset: prgates.PresetCustom, Tests: true}
	polBytes, err := pol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/affected", nil)
	must(err)
	dir := ".vesper-run/repos/acme/affected"
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/affected && printf '\\n// touch\\n' >> pkg/svc/calc.go && git add pkg/svc/calc.go && git commit -qm 'Touch calc'")
	run := e.chatRun(chat.ID)

	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  "https://github.com/acme/affected.git",
		Directory:   dir,
		Branch:      "feat/affected",
		Policy:      pol,
		PersonaName: "AffectedBot",
		UserID:      e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	must(err)
	marker := filepath.Join(t.TempDir(), "done-affected")
	go func() {
		deadline := time.Now().Add(15 * time.Second)
		for time.Now().Before(deadline) {
			if j, jerr := e.q.GetPRGateJob(e.ctx, job.ID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
				_ = os.WriteFile(marker, []byte(j.Status), 0o644)
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
		_ = os.WriteFile(marker, []byte("timeout"), 0o644)
	}()
	e.postSh(chat.ID, "i=0; while [ ! -f '"+marker+"' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done")

	doneJob, err := e.q.GetPRGateJob(e.ctx, job.ID)
	must(err)
	if doneJob.Status != "completed" {
		t.Fatalf("job status=%q err=%q", doneJob.Status, doneJob.Error)
	}
	raw, err := os.ReadFile(outFile)
	must(err)
	got := strings.TrimSpace(string(raw))
	if !strings.Contains(got, "pkg/api/handler_test.go") || strings.Contains(got, "unrelated_test.go") {
		t.Fatalf("VESPER_AFFECTED_TEST_FILES = %q, want pkg/api/handler_test.go without unrelated_test.go", got)
	}
}

func TestRunnerPRGatesParallelLanesAndBuildBeforeTestOrdering(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")

	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}

	syncDir := t.TempDir()
	orderLog := filepath.Join(syncDir, "order.log")
	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))

	// Deterministic concurrency proof: build-alpha creates alpha.ready and waits
	// for beta.ready (created by build-beta), which can only succeed if distinct
	// lanes run in parallel. Meanwhile test-alpha logs after build-alpha and
	// asserts build-alpha already finished.
	gatesYAML := "version: 1\ncommands:\n  build:\n" +
		"    - name: Build alpha\n" +
		"      lane: alpha\n" +
		"      run: |\n" +
		"        touch '" + filepath.Join(syncDir, "alpha.ready") + "'\n" +
		"        i=0; while [ ! -f '" + filepath.Join(syncDir, "beta.ready") + "' ] && [ $i -lt 200 ]; do sleep 0.02; i=$((i+1)); done\n" +
		"        test -f '" + filepath.Join(syncDir, "beta.ready") + "'\n" +
		"        echo build-alpha-done >> '" + orderLog + "'\n" +
		"    - name: Build beta\n" +
		"      lane: beta\n" +
		"      run: |\n" +
		"        touch '" + filepath.Join(syncDir, "beta.ready") + "'\n" +
		"        i=0; while [ ! -f '" + filepath.Join(syncDir, "alpha.ready") + "' ] && [ $i -lt 200 ]; do sleep 0.02; i=$((i+1)); done\n" +
		"        test -f '" + filepath.Join(syncDir, "alpha.ready") + "'\n" +
		"  tests:\n" +
		"    - name: Test alpha\n" +
		"      lane: alpha\n" +
		"      run: |\n" +
		"        grep -q '^build-alpha-done$' '" + orderLog + "'\n" +
		"        echo test-alpha-done >> '" + orderLog + "'\n"
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "app.go"), []byte("package app\n"), 0o644))
	gitIn(t, seedDir, "add", ".")
	gitIn(t, seedDir, "commit", "-qm", "Seed parallel lanes repo")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/lanes.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	_, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)

	p := e.persona("ParallelBot", true, false)
	pol := prgates.Policy{Preset: prgates.PresetCustom, Build: true, Tests: true}
	polBytes, err := pol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/lanes", nil)
	must(err)
	dir := ".vesper-run/repos/acme/lanes"
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/lanes && printf '// edit\\n' >> app.go && git add app.go && git commit -qm 'Trigger parallel lanes'")
	run := e.chatRun(chat.ID)

	runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
		Repository:  "https://github.com/acme/lanes.git",
		Directory:   dir,
		Branch:      "feat/lanes",
		Policy:      pol,
		PersonaName: "ParallelBot",
		UserID:      e.me.ID.String(),
	})
	job, err := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
	must(err)
	marker := filepath.Join(t.TempDir(), "done-lanes")
	go func() {
		deadline := time.Now().Add(15 * time.Second)
		for time.Now().Before(deadline) {
			if j, jerr := e.q.GetPRGateJob(e.ctx, job.ID); jerr == nil && (j.Status == "completed" || j.Status == "failed") {
				_ = os.WriteFile(marker, []byte(j.Status), 0o644)
				return
			}
			time.Sleep(20 * time.Millisecond)
		}
		_ = os.WriteFile(marker, []byte("timeout"), 0o644)
	}()
	e.postSh(chat.ID, "i=0; while [ ! -f '"+marker+"' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done")

	doneJob, err := e.q.GetPRGateJob(e.ctx, job.ID)
	must(err)
	if doneJob.Status != "completed" {
		t.Fatalf("job status=%q err=%q", doneJob.Status, doneJob.Error)
	}
	var rep prgates.Report
	must(json.Unmarshal(doneJob.Result, &rep))
	if rep.Status != prgates.StatusPassed {
		t.Fatalf("expected parallel lane report to pass, got status=%q checks=%+v", rep.Status, rep.Checks)
	}
	rawOrder, err := os.ReadFile(orderLog)
	must(err)
	if strings.TrimSpace(string(rawOrder)) != "build-alpha-done\ntest-alpha-done" {
		t.Fatalf("unexpected build->test ordering log: %q", string(rawOrder))
	}
}

func TestRunnerPRGatesCrossTurnPerCommandCacheReuse(t *testing.T) {
	for _, name := range []string{"GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"} {
		t.Setenv(name, "")
		os.Unsetenv(name)
	}
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")

	must := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}

	countsDir := t.TempDir()
	goCountFile := filepath.Join(countsDir, "go.count")
	macCountFile := filepath.Join(countsDir, "mac.count")

	bare := bareRepo(t)
	gitIn(t, bare, "symbolic-ref", "HEAD", "refs/heads/main")
	seedDir := t.TempDir()
	gitIn(t, seedDir, "clone", "-q", bare, ".")
	gitIn(t, seedDir, "config", "user.email", "test@example.com")
	gitIn(t, seedDir, "config", "user.name", "Test")
	must(os.MkdirAll(filepath.Join(seedDir, ".vesper"), 0o755))
	must(os.MkdirAll(filepath.Join(seedDir, "server"), 0o755))
	must(os.MkdirAll(filepath.Join(seedDir, "macos"), 0o755))
	gatesYAML := "version: 1\ncommands:\n  tests:\n" +
		"    - name: Go tests\n" +
		"      lane: go\n" +
		"      when_changed: [\"server/**\"]\n" +
		"      run: |\n" +
		"        echo x >> '" + goCountFile + "'\n" +
		"        i=0; while [ ! -f '" + macCountFile + "' ] && [ $i -lt 100 ]; do sleep 0.02; i=$((i+1)); done\n" +
		"        sleep 0.1\n" +
		"        ! grep -q 'BROKEN' server/app.go\n" +
		"    - name: Mac tests\n" +
		"      lane: macos\n" +
		"      when_changed: [\"macos/**\"]\n" +
		"      run: echo x >> '" + macCountFile + "'\n"
	must(os.WriteFile(filepath.Join(seedDir, ".vesper", "gates.yaml"), []byte(gatesYAML), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "server/app.go"), []byte("package app\n"), 0o644))
	must(os.WriteFile(filepath.Join(seedDir, "macos/App.swift"), []byte("let ok = true\n"), 0o644))
	gitIn(t, seedDir, "add", ".")
	gitIn(t, seedDir, "commit", "-qm", "Seed multi-stack repo")
	gitIn(t, seedDir, "push", "-q", "origin", "main")

	config := filepath.Join(t.TempDir(), "gitconfig")
	if out, err := exec.Command("git", "config", "--file", config, "url."+bare+".insteadOf", "https://github.com/acme/xturn.git").CombinedOutput(); err != nil {
		t.Fatalf("rewrite: %v %s", err, out)
	}
	t.Setenv("GIT_CONFIG_GLOBAL", config)
	sec := e.runner.Secrets.(*secrets.Service)
	_, err := sec.Set(e.ctx, e.ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_testtoken123"})
	must(err)

	p := e.persona("CrossTurnBot", true, false)
	pol := prgates.Policy{Preset: prgates.PresetCustom, Tests: true}
	polBytes, err := pol.MarshalJSONBytes()
	must(err)
	_, err = e.q.SetPersonaPRGates(e.ctx, store.SetPersonaPRGatesParams{
		ID: p.ID, WorkspaceID: e.ws, UserID: e.me.ID, PrGates: polBytes,
	})
	must(err)

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{PersonaID: &p.ID})
	must(err)
	_, err = e.runs.SetChatRepository(e.ctx, e.ws, e.me.ID, chat.ID, "acme/xturn", nil)
	must(err)
	dir := ".vesper-run/repos/acme/xturn"

	// Turn 1: modify both server/app.go (broken) and macos/App.swift (clean).
	// Mac tests pass and get cached; Go tests fail.
	e.postSh(chat.ID, "cd "+dir+" && git checkout -q -b feat/xturn && printf '// BROKEN\\n' >> server/app.go && printf '// ok\\n' >> macos/App.swift && git add . && git commit -qm 'Change both stacks'")
	run := e.chatRun(chat.ID)

	runGateTurn := func(tag string) prgates.Report {
		t.Helper()
		runParams, _ := json.Marshal(agentapi.PRGateRunJobParams{
			Repository:  "https://github.com/acme/xturn.git",
			Directory:   dir,
			Branch:      "feat/xturn",
			Policy:      pol,
			PersonaName: "CrossTurnBot",
			UserID:      e.me.ID.String(),
		})
		job, jerr := e.q.CreatePRGateJob(e.ctx, store.CreatePRGateJobParams{RunID: run.ID, Op: "run", Params: runParams})
		must(jerr)
		marker := filepath.Join(t.TempDir(), "done-"+tag)
		go func() {
			deadline := time.Now().Add(15 * time.Second)
			for time.Now().Before(deadline) {
				if j, gerr := e.q.GetPRGateJob(e.ctx, job.ID); gerr == nil && (j.Status == "completed" || j.Status == "failed") {
					_ = os.WriteFile(marker, []byte(j.Status), 0o644)
					return
				}
				time.Sleep(20 * time.Millisecond)
			}
			_ = os.WriteFile(marker, []byte("timeout"), 0o644)
		}()
		e.postSh(chat.ID, "i=0; while [ ! -f '"+marker+"' ] && [ $i -lt 500 ]; do sleep 0.02; i=$((i+1)); done")
		doneJob, gerr := e.q.GetPRGateJob(e.ctx, job.ID)
		must(gerr)
		if doneJob.Status != "completed" {
			t.Fatalf("%s job status=%q err=%q", tag, doneJob.Status, doneJob.Error)
		}
		var rep prgates.Report
		must(json.Unmarshal(doneJob.Result, &rep))
		return rep
	}

	rep1 := runGateTurn("turn1")
	if rep1.Status == prgates.StatusPassed {
		t.Fatalf("turn1 should fail Go tests, got %+v", rep1.Checks)
	}

	// Turn 2: fix ONLY server/app.go and commit. Mac tests must be reused
	// without executing a second time, while Go tests re-run and pass.
	e.postSh(chat.ID, "cd "+dir+" && printf 'package app\\n// fixed\\n' > server/app.go && git add server/app.go && git commit -qm 'Fix Go only'")
	rep2 := runGateTurn("turn2")
	if rep2.Status != prgates.StatusPassed {
		t.Fatalf("turn2 should pass, got status=%q checks=%+v", rep2.Status, rep2.Checks)
	}

	countLines := func(p string) int {
		b, rerr := os.ReadFile(p)
		if rerr != nil {
			return 0
		}
		return len(strings.Split(strings.TrimSpace(string(b)), "\n"))
	}
	if got := countLines(goCountFile); got != 2 {
		t.Fatalf("Go tests executions = %d, want 2 (ran in turn 1 and re-ran after Go fix in turn 2)", got)
	}
	if got := countLines(macCountFile); got != 1 {
		t.Fatalf("Mac tests executions = %d, want 1 (should be reused across turns when macos/** did not change)", got)
	}
}
