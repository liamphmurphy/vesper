package runner

import (
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func TestPRGateTier2CacheOnlyStoresPassed(t *testing.T) {
	cache := newPRGateTier2Cache()

	cache.put("k-fail", prgates.GateResult{Status: prgates.StatusFailed, Summary: "boom"})
	cache.put("k-skip", prgates.GateResult{Status: prgates.StatusSkipped, Summary: "skipped"})
	cache.put("k-pass", prgates.GateResult{Status: prgates.StatusPassed, Summary: "1/1 passed (Go tests)"})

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
	if reused.Summary != "1/1 passed (Go tests) (reused from run_pr_gates)" {
		t.Fatalf("reused summary = %q", reused.Summary)
	}
	if again := reusedTier2Result(reused); again.Summary != reused.Summary {
		t.Fatalf("reusedTier2Result not idempotent: %q", again.Summary)
	}
}

func TestPRGateTier2CommandKeySensitivity(t *testing.T) {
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
}
