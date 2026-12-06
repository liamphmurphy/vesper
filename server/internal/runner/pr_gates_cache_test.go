package runner

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func TestPRGateTier2CacheOnlyStoresPassed(t *testing.T) {
	t.Parallel()
	cache := newPRGateTier2Cache()

	cache.put("k-fail", prgates.GateResult{Status: prgates.StatusFailed, Summary: "boom"})
	cache.put("k-skip", prgates.GateResult{Status: prgates.StatusSkipped, Summary: "skipped"})
	cache.put("k-pass", prgates.GateResult{
		Status:  prgates.StatusPassed,
		Summary: "1/1 passed (Go tests)",
		Subcommands: []prgates.SubcommandResult{
			{Name: "Go tests", Status: prgates.StatusPassed, DurationMs: 4200},
		},
		TailLines: []string{"transient"},
	})

	if _, ok := cache.get("k-fail"); ok {
		t.Fatal("failed gate result must not be cached")
	}
	if _, ok := cache.get("k-skip"); ok {
		t.Fatal("skipped gate result must not be cached")
	}
	got, ok := cache.get("k-pass")
	if !ok || got.Status != prgates.StatusPassed {
		t.Fatalf("cached pass = %+v, ok=%v; want passed", got, ok)
	}

	reused := reusedTier2Result(got)
	if !reused.Reused {
		t.Fatal("expected reused.Reused = true")
	}
	if len(reused.Subcommands) != 1 || reused.Subcommands[0].Name != "Go tests" {
		t.Fatalf("expected reused result to keep subcommand timings, got %+v", reused.Subcommands)
	}
	if len(reused.TailLines) != 0 {
		t.Fatalf("expected reused result to clear transient tail_lines, got %+v", reused.TailLines)
	}
	if reused.Summary != "1/1 passed (Go tests) (reused from run_pr_gates)" {
		t.Fatalf("reused summary = %q", reused.Summary)
	}
	if again := reusedTier2Result(reused); again.Summary != reused.Summary {
		t.Fatalf("reusedTier2Result not idempotent: %q", again.Summary)
	}
}

func TestStagingReuseMissReason(t *testing.T) {
	t.Parallel()
	const headA = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678"
	const headB = "e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3"
	passed := selfCheckRecord{summary: prgates.SelfCheck{HeadSHA: headA, Checks: []prgates.SelfCheckGate{
		{ID: prgates.GatePRContract, Tier: 1, Status: prgates.StatusPassed},
		{ID: prgates.GateTests, Tier: 2, Status: prgates.StatusPassed},
	}}}
	tier1Only := selfCheckRecord{summary: prgates.SelfCheck{HeadSHA: headA, Checks: []prgates.SelfCheckGate{
		{ID: prgates.GateTests, Tier: 2, Status: prgates.StatusSkipped},
	}}}
	dirtySelf := passed
	dirtySelf.unreusable = "worktree had uncommitted changes during run_pr_gates"

	for _, tc := range []struct {
		name     string
		rec      selfCheckRecord
		head     string
		canUse   bool
		dirty    bool
		contains string
	}{
		{"same commit reuses", passed, headA, true, false, ""},
		{"nothing passed to reuse", tier1Only, headB, false, false, ""},
		{"HEAD moved", passed, headB, false, false, "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates"},
		{"self-check not cacheable", dirtySelf, headA, true, false, "uncommitted changes during run_pr_gates"},
		{"dirty at staging", passed, headA, false, true, "uncommitted changes at staging"},
		{"separate checkout", passed, headA, false, false, "separate checkout"},
	} {
		got := stagingReuseMissReason(tc.rec, tc.head, tc.canUse, tc.dirty)
		if tc.contains == "" && got != "" {
			t.Errorf("%s: got %q, want no reason", tc.name, got)
		}
		if tc.contains != "" && !strings.Contains(got, tc.contains) {
			t.Errorf("%s: got %q, want it to mention %q", tc.name, got, tc.contains)
		}
	}

	rep := prgates.Report{Checks: []prgates.GateResult{
		{ID: prgates.GateLint, Tier: 2, Status: prgates.StatusPassed, Reused: true},
		{ID: prgates.GateTests, Tier: 2, Status: prgates.StatusPassed},
	}}
	if got := unexplainedTier2Rerun(rep, passed.summary); got == "" {
		t.Error("a self-check pass re-run at staging without reuse must be explained")
	}
	if got := unexplainedTier2Rerun(rep, tier1Only.summary); got != "" {
		t.Errorf("tests skipped in the self-check ran fresh at staging; got reason %q, want none", got)
	}
}

func TestPRGateTier2CommandKeySensitivity(t *testing.T) {
	t.Parallel()
	base := "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
	head := "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
	other := "cccccccccccccccccccccccccccccccccccccccc"
	cmds := []prgates.CommandSpec{{Name: "Tests", Run: "go test ./..."}}
	paths := []string{"app.go", "app_test.go"}

	if got := prGateTier2CommandKey(".", "not-a-sha", head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths); got != "" {
		t.Fatalf("invalid baseSHA must produce empty key, got %q", got)
	}
	if got := prGateTier2CommandKey(".", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, nil, paths); got != "" {
		t.Fatalf("empty cmds must produce empty key, got %q", got)
	}

	baseline := prGateTier2CommandKey("./repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths)
	if baseline == "" {
		t.Fatal("expected non-empty baseline key")
	}
	if same := prGateTier2CommandKey("repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths); same != baseline {
		t.Fatal("cleaned equivalent directory should produce identical key")
	}

	variants := map[string]string{
		"dir":          prGateTier2CommandKey("other-repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths),
		"baseSHA":      prGateTier2CommandKey("repo", other, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths),
		"headSHA":      prGateTier2CommandKey("repo", base, other, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, paths),
		"gateID":       prGateTier2CommandKey("repo", base, head, prgates.GateBuild, prgates.SourceCheckedInYAML, cmds, paths),
		"source":       prGateTier2CommandKey("repo", base, head, prgates.GateTests, prgates.SourceRepoSettings, cmds, paths),
		"command_run":  prGateTier2CommandKey("repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, []prgates.CommandSpec{{Name: "Tests", Run: "true"}}, paths),
		"changed_path": prGateTier2CommandKey("repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, []string{"app.go"}),
	}
	for name, key := range variants {
		if key == "" || key == baseline {
			t.Errorf("changing %s did not alter key (got %q)", name, key)
		}
	}

	unwiredBase := prGateTier2UnwiredKey("repo", base, head, []string{"**/*_test.go"}, nil, paths)
	unwiredChanged := prGateTier2UnwiredKey("repo", base, head, []string{"**/*.spec.ts"}, nil, paths)
	if unwiredBase == "" || unwiredBase == unwiredChanged {
		t.Fatalf("unwired key did not change with test_globs: %q vs %q", unwiredBase, unwiredChanged)
	}
	reordered := prGateTier2CommandKey("repo", base, head, prgates.GateTests, prgates.SourceCheckedInYAML, cmds, []string{"app_test.go", "app.go"})
	if reordered != baseline {
		t.Fatalf("reordered changedPaths produced different key: %q vs %q", reordered, baseline)
	}
}

func TestRedactAndBudgetCodeChangesPreservesAllPathsForGates(t *testing.T) {
	t.Parallel()
	const total = CodeChangeMaxFiles + 15
	in := make([]CodeChange, 0, total)
	for i := 0; i < total; i++ {
		patch := fmt.Sprintf("@@ -0,0 +1 @@\n+token=secret-val-%02d\n", i)
		in = append(in, CodeChange{
			Path:      fmt.Sprintf("pkg%02d/file%02d.go", i, i),
			Status:    "added",
			Additions: 1,
			Patch:     &patch,
		})
	}
	display, all := redactAndBudgetCodeChanges(in, map[string]string{"GH_TOKEN": "secret-val-55"})
	if len(display) != CodeChangeMaxFiles {
		t.Fatalf("display len = %d, want %d", len(display), CodeChangeMaxFiles)
	}
	if len(all) != total {
		t.Fatalf("all len = %d, want %d", len(all), total)
	}
	if all[55].Path != "pkg55/file55.go" {
		t.Fatalf("all[55].Path = %q, want pkg55/file55.go", all[55].Path)
	}
	if all[55].Patch == nil || strings.Contains(*all[55].Patch, "secret-val-55") {
		t.Fatalf("secret was not redacted in uncapped gate change #55: %v", all[55].Patch)
	}
}

func TestSkippedGatesNeverAutoShip(t *testing.T) {
	t.Parallel()
	run, skipped := prgates.PresetPolicy(prgates.PresetStandard).WithGatesSkipped()
	rep := prgates.NewPendingReport(run, "Judy", "https://github.com/acme/alpha.git", "feat/x")
	rep.MarkGatesSkipped("just push it, skip PR gates", skipped)
	rep.SetCheck(prgates.GateResult{ID: prgates.GateNoSecretsAndPatterns, Status: prgates.StatusPassed})
	rep.Recount(true)
	raw, err := json.Marshal(rep)
	if err != nil {
		t.Fatal(err)
	}
	if !gateReportBlocksAutoShip(raw) {
		t.Fatalf("skipped gates must block auto-ship: %s", raw)
	}
	if got := pushRequestSkipReason(raw); got != "just push it, skip PR gates" {
		t.Fatalf("pushRequestSkipReason = %q", got)
	}

	passing := prgates.NewPendingReport(prgates.PresetPolicy(prgates.PresetFast), "Judy", "", "feat/x")
	for _, ch := range passing.Checks {
		ch.Status = prgates.StatusPassed
		passing.SetCheck(ch)
	}
	passing.Recount(true)
	raw, _ = json.Marshal(passing)
	if gateReportBlocksAutoShip(raw) || pushRequestSkipReason(raw) != "" {
		t.Fatalf("a passing report without a skip must auto-ship: %s", raw)
	}
	if pushRequestSkipReason(nil) != "" || pushRequestSkipReason([]byte("null")) != "" {
		t.Fatal("no report means no skip")
	}
}
