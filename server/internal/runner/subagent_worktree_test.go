package runner_test

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func runWithHoldAfter(t *testing.T, e env, holdFile string, inspect func(wsDir string)) {
	t.Helper()
	t.Cleanup(func() {
		_ = os.WriteFile(holdFile, []byte("go"), 0o644)
	})
	e.dispatch("PAY-214")
	run := e.run("PAY-214")

	stopTick := make(chan struct{})
	tickDone := make(chan struct{})
	var stopOnce sync.Once
	stop := func() {
		stopOnce.Do(func() { close(stopTick) })
		<-tickDone
	}
	go func() {
		defer close(tickDone)
		for {
			select {
			case <-stopTick:
				return
			default:
				e.runner.Tick(e.ctx)
				time.Sleep(25 * time.Millisecond)
			}
		}
	}()
	defer func() {
		stop()
		e.runner.Wait()
	}()

	deadline := time.Now().Add(20 * time.Second)
	for {
		if _, err := os.Stat(holdFile + ".started"); err == nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for hold_after signal; events=%s", e.eventTypes(run.ID))
		}
		time.Sleep(25 * time.Millisecond)
	}

	wsDir := filepath.Join(e.dir, "work", "runs", run.ID.String(), "workspace")
	inspect(wsDir)

	if err := os.WriteFile(holdFile, []byte("go"), 0o644); err != nil {
		t.Fatal(err)
	}
	e.until("completed", e.state("PAY-214=completed"))
	stop()
	e.runner.Wait()
}

func initTestOriginRepo(t *testing.T, files map[string]string) string {
	t.Helper()
	origin := t.TempDir()
	runGit := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-C", origin}, args...)...)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, string(out))
		}
	}
	runGit("init", "-q", "-b", "main")
	runGit("config", "user.name", "Test")
	runGit("config", "user.email", "test@example.com")
	for rel, content := range files {
		full := filepath.Join(origin, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	runGit("add", "-A")
	runGit("commit", "-q", "-m", "initial commit")
	return origin
}

// assertNoLeftoverSubagentWorktrees waits for the subagents' worktrees to be
// removed. A job's worktree is removed after the job is recorded as done,
// which is what lets the parent turn go on, so it can briefly outlive it.
func assertNoLeftoverSubagentWorktrees(t *testing.T, wsDir string) {
	t.Helper()
	wtBase := filepath.Join(wsDir, ".vesper-run", "subagent-worktrees")
	deadline := time.Now().Add(10 * time.Second)
	for {
		entries, err := os.ReadDir(wtBase)
		if os.IsNotExist(err) || (err == nil && len(entries) == 0) {
			return
		}
		if err != nil {
			t.Fatalf("read subagent-worktrees dir: %v", err)
		}
		if time.Now().After(deadline) {
			var names []string
			for _, ent := range entries {
				names = append(names, ent.Name())
			}
			t.Fatalf("leftover subagent worktrees: %v", names)
		}
		time.Sleep(25 * time.Millisecond)
	}
}

func TestSubagentWorktreeParallelDisjointSynthesis(t *testing.T) {
	t.Parallel()
	e := setup(t)
	origin := initTestOriginRepo(t, map[string]string{
		"README.md": "# Test Repo\n",
	})
	if _, err := e.pool.Exec(e.ctx, "UPDATE projects SET repo_url=$1, default_branch='main' WHERE key='PAY'", origin); err != nil {
		t.Fatal(err)
	}

	calls, err := json.Marshal([]map[string]any{
		{
			"type":   agentdef.HelperAgent,
			"role":   "Alpha Writer",
			"prompt": `WRITE_FILE:pkg/alpha.go:package pkg\n\nfunc Alpha() string { return "alpha" }\n`,
		},
		{
			"type":   agentdef.HelperAgent,
			"role":   "Beta Writer",
			"prompt": `WRITE_FILE:pkg/beta.go:package pkg\n\nfunc Beta() string { return "beta" }\n`,
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	holdFile := filepath.Join(t.TempDir(), "release")
	e.setenv("FAKE_HARNESS_MODE", "subagent")
	e.setenv("FAKE_SUBAGENT_CALLS", string(calls))
	e.setenv("FAKE_SUBAGENT_BATCH", "1")
	e.setenv("FAKE_SUBAGENT_HOLD_AFTER", holdFile)

	runWithHoldAfter(t, e, holdFile, func(wsDir string) {
		alphaBytes, err := os.ReadFile(filepath.Join(wsDir, "pkg", "alpha.go"))
		if err != nil || !strings.Contains(string(alphaBytes), `func Alpha()`) {
			jobs, _ := e.q.ListSubagentJobsForRun(e.ctx, e.run("PAY-214").ID)
			t.Fatalf("alpha.go = %q (%v); jobs=%+v", string(alphaBytes), err, jobs)
		}
		betaBytes, err := os.ReadFile(filepath.Join(wsDir, "pkg", "beta.go"))
		if err != nil || !strings.Contains(string(betaBytes), `func Beta()`) {
			t.Fatalf("beta.go = %q (%v)", string(betaBytes), err)
		}
		assertNoLeftoverSubagentWorktrees(t, wsDir)
	})
	run := e.run("PAY-214")

	jobs, err := e.q.ListSubagentJobsForRun(e.ctx, run.ID)
	if err != nil || len(jobs) != 2 {
		t.Fatalf("jobs = %d (%v)", len(jobs), err)
	}
	for _, j := range jobs {
		if j.Status != "completed" {
			t.Fatalf("job %s status=%s err=%q", j.ID, j.Status, j.Error)
		}
		if !j.Isolated {
			t.Fatalf("job %s expected isolated=true", j.ID)
		}
		if j.MergeStatus != "applied" {
			t.Fatalf("job %s merge_status=%q, want applied", j.ID, j.MergeStatus)
		}
		if j.FilesChanged != 1 || j.LinesAdded < 3 || j.LinesRemoved != 0 {
			t.Fatalf("job %s diff stats = files:%d +%d/-%d, want files:1 +3/-0", j.ID, j.FilesChanged, j.LinesAdded, j.LinesRemoved)
		}
	}

	evs, err := e.q.ListRunEvents(e.ctx, store.ListRunEventsParams{RunID: run.ID, Seq: 0})
	if err != nil {
		t.Fatal(err)
	}
	startedIsolated := 0
	finishedApplied := 0
	for _, ev := range evs {
		if ev.Type != "lifecycle" {
			continue
		}
		var pl map[string]any
		if json.Unmarshal(ev.Payload, &pl) != nil || pl["subagent"] != true {
			continue
		}
		switch pl["state"] {
		case "subagent_started":
			if pl["isolated"] == true {
				startedIsolated++
			}
		case "subagent_finished":
			if pl["isolated"] == true && pl["merge_status"] == "applied" && pl["files_changed"] == float64(1) {
				finishedApplied++
			}
		}
	}
	if startedIsolated != 2 || finishedApplied != 2 {
		t.Fatalf("lifecycle events startedIsolated=%d finishedApplied=%d, want 2 each", startedIsolated, finishedApplied)
	}
}

func TestSubagentWorktreeParallelConflictDetection(t *testing.T) {
	t.Parallel()
	e := setup(t)
	origin := initTestOriginRepo(t, map[string]string{
		"shared.txt": "line 1\nline 2 original\nline 3\n",
	})
	if _, err := e.pool.Exec(e.ctx, "UPDATE projects SET repo_url=$1, default_branch='main' WHERE key='PAY'", origin); err != nil {
		t.Fatal(err)
	}

	calls, err := json.Marshal([]map[string]any{
		{
			"type":   agentdef.HelperAgent,
			"role":   "Conflicting Helper A",
			"prompt": `WRITE_FILE:shared.txt:line 1\nline 2 from helper A\nline 3\n`,
		},
		{
			"type":   agentdef.HelperAgent,
			"role":   "Conflicting Helper B",
			"prompt": `WRITE_FILE:shared.txt:line 1\nline 2 from helper B\nline 3\n`,
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	holdFile := filepath.Join(t.TempDir(), "release")
	e.setenv("FAKE_HARNESS_MODE", "subagent")
	e.setenv("FAKE_SUBAGENT_CALLS", string(calls))
	e.setenv("FAKE_SUBAGENT_BATCH", "1")
	e.setenv("FAKE_SUBAGENT_HOLD_AFTER", holdFile)

	runWithHoldAfter(t, e, holdFile, func(wsDir string) {
		sharedBytes, err := os.ReadFile(filepath.Join(wsDir, "shared.txt"))
		if err != nil {
			t.Fatalf("read shared.txt: %v", err)
		}
		sharedStr := string(sharedBytes)
		if strings.Contains(sharedStr, "<<<<<<<") || strings.Contains(sharedStr, "=======") || strings.Contains(sharedStr, ">>>>>>>") {
			t.Fatalf("parent checkout corrupted with conflict markers:\n%s", sharedStr)
		}
		if !strings.Contains(sharedStr, "line 2 from helper A") && !strings.Contains(sharedStr, "line 2 from helper B") {
			t.Fatalf("parent checkout missing first helper's applied edit:\n%s", sharedStr)
		}
		assertNoLeftoverSubagentWorktrees(t, wsDir)
	})
	run := e.run("PAY-214")

	jobs, err := e.q.ListSubagentJobsForRun(e.ctx, run.ID)
	if err != nil || len(jobs) != 2 {
		t.Fatalf("jobs = %d (%v)", len(jobs), err)
	}
	var appliedCount, conflictCount int
	for _, j := range jobs {
		if j.Status != "completed" || !j.Isolated {
			t.Fatalf("job %s status=%s isolated=%v err=%q", j.ID, j.Status, j.Isolated, j.Error)
		}
		switch j.MergeStatus {
		case "applied":
			appliedCount++
		case "conflict":
			conflictCount++
			var conflictFiles []string
			if err := json.Unmarshal(j.ConflictFiles, &conflictFiles); err != nil {
				t.Fatalf("unmarshal conflict_files: %v", err)
			}
			if !slices.Contains(conflictFiles, "shared.txt") {
				t.Fatalf("conflict_files = %v, want shared.txt", conflictFiles)
			}
			if !strings.Contains(j.DiffPatch, "shared.txt") || !strings.Contains(j.DiffPatch, "line 2 from helper") {
				t.Fatalf("diff_patch missing unified diff:\n%s", j.DiffPatch)
			}
		default:
			t.Fatalf("unexpected merge_status %q on job %s", j.MergeStatus, j.ID)
		}
	}
	if appliedCount != 1 || conflictCount != 1 {
		t.Fatalf("merge results applied=%d conflict=%d, want 1 applied and 1 conflict", appliedCount, conflictCount)
	}
}

func TestCodeGraphMCPToolsEndToEnd(t *testing.T) {
	t.Parallel()
	e := setup(t)
	origin := initTestOriginRepo(t, map[string]string{
		"greeter/greeter.go": `package greeter

// Greeter produces greetings.
type Greeter interface {
	Greet(name string) string
}

type FriendlyGreeter struct {
	Prefix string
}

func (f *FriendlyGreeter) Greet(name string) string {
	return f.Prefix + name
}

func RunGreeting(g Greeter, who string) string {
	return g.Greet(who)
}
`,
	})
	if _, err := e.pool.Exec(e.ctx, "UPDATE projects SET repo_url=$1, default_branch='main' WHERE key='PAY'", origin); err != nil {
		t.Fatal(err)
	}

	steps, err := json.Marshal([]map[string]any{
		{
			"tool": "code_symbols",
			"args": map[string]any{"query": "Greeter"},
		},
		{
			"tool": "code_symbols",
			"args": map[string]any{"query": "Greeter"},
		},
		{
			"tool":    "write_file",
			"path":    "greeter/extra.go",
			"content": "package greeter\n\nfunc UncommittedHelper() string {\n\treturn \"dirty\"\n}\n",
		},
		{
			"tool": "code_symbols",
			"args": map[string]any{"query": "UncommittedHelper"},
		},
		{
			"tool": "code_definition",
			"args": map[string]any{"symbol": "Greeter"},
		},
		{
			"tool": "code_callers",
			"args": map[string]any{"symbol": "Greet"},
		},
		{
			"tool": "code_grep",
			"args": map[string]any{"pattern": "dirty", "literal": true},
		},
		{
			"tool": "code_search",
			"args": map[string]any{"query": "friendly greeting helper"},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	e.setenv("FAKE_HARNESS_MODE", "codegraph")
	e.setenv("FAKE_CODEGRAPH_STEPS", string(steps))

	e.dispatch("PAY-214")
	e.until("completed", e.state("PAY-214=completed"))
	e.runner.Wait()

	run := e.run("PAY-214")
	if run.Outcome == nil {
		t.Fatal("missing run outcome")
	}

	var rawSteps []json.RawMessage
	if err := json.Unmarshal([]byte(*run.Outcome), &rawSteps); err != nil {
		t.Fatalf("unmarshal outcome (%s): %v", *run.Outcome, err)
	}
	if len(rawSteps) != 8 {
		t.Fatalf("got %d steps, want 8: %s", len(rawSteps), *run.Outcome)
	}

	var sym1, sym2, symDirty codegraph.SymbolsResult
	if err := json.Unmarshal(rawSteps[0], &sym1); err != nil {
		t.Fatalf("unmarshal step 0: %v", err)
	}
	if sym1.CacheHit {
		t.Fatalf("step 0 expected cache_hit=false on cold commit index")
	}
	if sym1.Commit == "" || sym1.Total < 2 {
		t.Fatalf("step 0 unexpected result: %+v", sym1)
	}

	if err := json.Unmarshal(rawSteps[1], &sym2); err != nil {
		t.Fatalf("unmarshal step 1: %v", err)
	}
	if !sym2.CacheHit || sym2.Commit != sym1.Commit {
		t.Fatalf("step 1 expected cache_hit=true on same commit, got %+v", sym2)
	}

	if err := json.Unmarshal(rawSteps[3], &symDirty); err != nil {
		t.Fatalf("unmarshal step 3: %v", err)
	}
	if !symDirty.CacheHit || symDirty.DirtyFiles < 1 {
		t.Fatalf("step 3 expected cache_hit=true and dirty_files>=1, got %+v", symDirty)
	}
	foundDirty := false
	for _, s := range symDirty.Symbols {
		if s.Name == "UncommittedHelper" && s.File == "greeter/extra.go" {
			foundDirty = true
			break
		}
	}
	if !foundDirty {
		t.Fatalf("step 3 did not find UncommittedHelper in dirty overlay: %+v", symDirty.Symbols)
	}

	var defRes codegraph.DefinitionResult
	if err := json.Unmarshal(rawSteps[4], &defRes); err != nil {
		t.Fatalf("unmarshal step 4: %v", err)
	}
	if len(defRes.Definitions) == 0 || defRes.Definitions[0].Name != "Greeter" {
		t.Fatalf("step 4 unexpected definitions: %+v", defRes)
	}
	foundImpl := false
	for _, impl := range defRes.Definitions[0].Implementers {
		if impl.Name == "FriendlyGreeter" {
			foundImpl = true
			break
		}
	}
	if !foundImpl {
		t.Fatalf("step 4 missing FriendlyGreeter implementer: %+v", defRes.Definitions[0])
	}

	var callersRes codegraph.CallersResult
	if err := json.Unmarshal(rawSteps[5], &callersRes); err != nil {
		t.Fatalf("unmarshal step 5: %v", err)
	}
	foundCaller := false
	for _, ref := range callersRes.References {
		if ref.Caller == "RunGreeting" && ref.Symbol == "Greet" {
			foundCaller = true
			break
		}
	}
	if !foundCaller {
		t.Fatalf("step 5 missing RunGreeting caller of Greet: %+v", callersRes.References)
	}

	var grepRes codegraph.GrepResult
	if err := json.Unmarshal(rawSteps[6], &grepRes); err != nil {
		t.Fatalf("unmarshal step 6 (code_grep): %v", err)
	}
	if grepRes.Total < 1 || len(grepRes.Groups) == 0 {
		t.Fatalf("step 6 expected grep match in dirty extra.go, got %+v", grepRes)
	}
	if grepRes.Groups[0].File != "greeter/extra.go" || grepRes.Groups[0].Enclosing == nil || grepRes.Groups[0].Enclosing.Name != "UncommittedHelper" {
		t.Fatalf("step 6 group[0] = %+v, want greeter/extra.go enclosed in UncommittedHelper", grepRes.Groups[0])
	}

	var searchRes codegraph.SearchResult
	if err := json.Unmarshal(rawSteps[7], &searchRes); err != nil {
		t.Fatalf("unmarshal step 7 (code_search): %v", err)
	}
	if !searchRes.CacheHit || searchRes.Total < 1 || len(searchRes.Results) == 0 {
		t.Fatalf("step 7 unexpected code_search result: %+v", searchRes)
	}
}
