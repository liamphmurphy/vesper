package runs

import (
	"strings"
	"testing"
)

func TestParseGitNumstatAndStatus(t *testing.T) {
	numstat := "8\t2\tserver/internal/runner/microvm_pool.go\n3\t1\tserver/internal/runner/microvm_pool_test.go\n"
	porcelain := " M server/internal/runner/microvm_pool.go\n M server/internal/runner/microvm_pool_test.go\n?? notes.tmp\n?? .vesper-run/internal.json\n"
	files := ParseGitNumstatAndStatus(numstat, porcelain)
	if len(files) != 3 {
		t.Fatalf("files len = %d, want 3 (%+v)", len(files), files)
	}
	if files[0].Path != "server/internal/runner/microvm_pool.go" || files[0].Additions != 8 || files[0].Deletions != 2 || files[0].Status != "modified" {
		t.Fatalf("files[0] = %+v", files[0])
	}
	if files[2].Path != "notes.tmp" || files[2].Status != "untracked" {
		t.Fatalf("files[2] = %+v", files[2])
	}
}

func TestFormatHumanEditsHandoff(t *testing.T) {
	files := []DevSessionEditedFile{
		{Path: "server/internal/runner/microvm_pool.go", Additions: 8, Deletions: 2, Status: "modified"},
	}
	out := FormatHumanEditsHandoff("8f31c2a99999", files, "+vm.leaseOwner = \"\"", "Run -race tests next.", true)
	for _, want := range []string{
		"base 8f31c2a",
		"Manual edits synced (1 files, +8 −2)",
		"sync_workspace_edits",
		"Run -race tests next.",
		"run_pr_gates",
		"```diff",
	} {
		if !strings.Contains(out, want) {
			t.Fatalf("handoff missing %q:\n%s", want, out)
		}
	}
}
