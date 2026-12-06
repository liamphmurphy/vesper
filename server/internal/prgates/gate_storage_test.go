package prgates

import (
	"strings"
	"testing"
)

func TestGateStorageParsingAndNormalization(t *testing.T) {
	if got := NormalizeGateStorage(""); got != StorageUnset {
		t.Fatalf("NormalizeGateStorage(\"\") = %q, want %q", got, StorageUnset)
	}
	if got := NormalizeGateStorage("INTERNAL"); got != StorageInternal {
		t.Fatalf("NormalizeGateStorage(INTERNAL) = %q, want %q", got, StorageInternal)
	}
	if got := NormalizeGateStorage("repo"); got != StorageRepo {
		t.Fatalf("NormalizeGateStorage(repo) = %q, want %q", got, StorageRepo)
	}
	if got := NormalizeGateStorage("bogus"); got != StorageUnset {
		t.Fatalf("NormalizeGateStorage(bogus) = %q, want %q", got, StorageUnset)
	}
	if got, err := ParseGateStorage("internal"); err != nil || got != StorageInternal {
		t.Fatalf("ParseGateStorage(internal) = %q, %v", got, err)
	}
	if _, err := ParseGateStorage("cloud"); err == nil {
		t.Fatal("ParseGateStorage(cloud) expected error, got nil")
	}
}

func TestInferenceResultApplyStorageState(t *testing.T) {
	goFiles := map[string][]byte{
		"go.mod": []byte("module example.com/work\n\ngo 1.24\n"),
	}

	// 1. Fresh repo with no gates.yaml, no internal config, and unset storage must ask first.
	fresh := Infer(goFiles)
	if !fresh.AskStorageLocation || fresh.GateStorage != StorageUnset {
		t.Fatalf("fresh repo should ask storage location: %+v", fresh)
	}
	if !strings.Contains(fresh.StorageGuidance, "Ask the person BEFORE creating .vesper/gates.yaml") {
		t.Fatalf("unexpected fresh guidance: %q", fresh.StorageGuidance)
	}

	// 2. Repo with existing .vesper/gates.yaml must NOT ask.
	withYAML := Infer(map[string][]byte{
		"go.mod":             []byte("module example.com/vesper\n\ngo 1.24\n"),
		".vesper/gates.yaml": []byte("version: 1\ncommands:\n  tests:\n    - name: Go test\n      run: go test ./...\n"),
	})
	if withYAML.AskStorageLocation {
		t.Fatalf("repo with existing gates.yaml should not ask: %+v", withYAML)
	}

	// 3. Repo configured as internal in Vesper must NOT ask and must forbid creating gates.yaml.
	internalCfg := RepoConfig{Version: 1, Commands: CommandSet{Tests: []CommandSpec{{Name: "Go", Run: "go test ./..."}}}}
	internalInf := Infer(goFiles)
	internalInf.ApplyStorageState(StorageInternal, internalCfg)
	if internalInf.AskStorageLocation || internalInf.GateStorage != StorageInternal || !internalInf.HasInternalConfig {
		t.Fatalf("internal repo state mismatch: %+v", internalInf)
	}
	if !strings.Contains(internalInf.StorageGuidance, "Do NOT create or modify .vesper/gates.yaml") {
		t.Fatalf("unexpected internal guidance: %q", internalInf.StorageGuidance)
	}

	// 4. Repo explicitly marked repo must NOT ask.
	repoInf := Infer(goFiles)
	repoInf.ApplyStorageState(StorageRepo, RepoConfig{})
	if repoInf.AskStorageLocation || repoInf.GateStorage != StorageRepo {
		t.Fatalf("explicit repo state mismatch: %+v", repoInf)
	}

	// 5. Legacy repo with saved internal config (and storage still unset) must NOT spam first-time question.
	legacyInf := Infer(goFiles)
	legacyInf.ApplyStorageState(StorageUnset, internalCfg)
	if legacyInf.AskStorageLocation || !legacyInf.HasInternalConfig {
		t.Fatalf("legacy internal config should not trigger first-time ask: %+v", legacyInf)
	}
}

func TestCheckGateStoragePolicy(t *testing.T) {
	addedYAML := []DiffFile{{Path: ".vesper/gates.yaml", Status: "added", Additions: 10}}
	modifiedYML := []DiffFile{{Path: "./.vesper/gates.yml", Status: "modified", Additions: 2}}
	deletedYAML := []DiffFile{{Path: ".vesper/gates.yaml", Status: "deleted", Deletions: 10}}
	normalCode := []DiffFile{{Path: "server/main.go", Status: "modified", Additions: 5}}

	if res := CheckGateStoragePolicy(StorageInternal, addedYAML); res == nil || res.Status != StatusFailed || res.ID != GateStoragePolicy {
		t.Fatalf("expected failure when adding gates.yaml on internal repo, got %+v", res)
	}
	if res := CheckGateStoragePolicy(StorageInternal, modifiedYML); res == nil || res.Status != StatusFailed {
		t.Fatalf("expected failure when modifying gates.yml on internal repo, got %+v", res)
	}
	if res := CheckGateStoragePolicy(StorageInternal, deletedYAML); res != nil {
		t.Fatalf("pure deletion of gates.yaml on internal repo should be allowed, got %+v", res)
	}
	if res := CheckGateStoragePolicy(StorageInternal, normalCode); res != nil {
		t.Fatalf("normal code changes on internal repo should pass, got %+v", res)
	}
	if res := CheckGateStoragePolicy(StorageRepo, addedYAML); res != nil {
		t.Fatalf("adding gates.yaml on repo-storage repo should pass, got %+v", res)
	}
	if res := CheckGateStoragePolicy(StorageUnset, addedYAML); res != nil {
		t.Fatalf("adding gates.yaml on unset-storage repo should pass, got %+v", res)
	}
}

func TestPromptMarkdownGateStorage(t *testing.T) {
	p := PresetPolicy(PresetStandard)

	unsetPrompt := p.PromptMarkdown("Judy", nil, StorageUnset)
	if !strings.Contains(unsetPrompt, "First-time gate setup") {
		t.Fatalf("unset prompt missing first-time ask instruction:\n%s", unsetPrompt)
	}

	internalPrompt := p.PromptMarkdown("Judy", &RepoConfig{Version: 1, Commands: CommandSet{Tests: []CommandSpec{{Name: "T", Run: "go test"}}}}, StorageInternal)
	if !strings.Contains(internalPrompt, "Internal in Vesper — do NOT create or commit `.vesper/gates.yaml`") {
		t.Fatalf("internal prompt missing internal-only notice:\n%s", internalPrompt)
	}

	repoPrompt := p.PromptMarkdown("Judy", nil, StorageRepo)
	if !strings.Contains(repoPrompt, "In-repo (`.vesper/gates.yaml`)") {
		t.Fatalf("repo prompt missing in-repo notice:\n%s", repoPrompt)
	}
}

func TestPromptMarkdownDedupeGuidanceAndConfiguredCommands(t *testing.T) {
	// Fast preset has no Tier 2 command gates -> no duplicate-run guidance or command list.
	fastPrompt := PresetPolicy(PresetFast).PromptMarkdown("Judy", &RepoConfig{
		Version: 1,
		Commands: CommandSet{
			Tests: []CommandSpec{{Name: "Go tests", Run: "go test ./..."}},
		},
	}, StorageInternal)
	if strings.Contains(fastPrompt, "Avoid duplicate runs") {
		t.Fatalf("fast preset should not emit duplicate-run guidance:\n%s", fastPrompt)
	}
	if strings.Contains(fastPrompt, "Configured repo gate commands") {
		t.Fatalf("fast preset should not list disabled test commands:\n%s", fastPrompt)
	}

	// Standard preset enables build, lint, tests — NOT codegen.
	stdCfg := &RepoConfig{
		Version: 1,
		Commands: CommandSet{
			Build:   []CommandSpec{{Name: "Server build", Dir: "server", Run: "go build ./..."}},
			Tests:   []CommandSpec{{Name: "Changed tests", Run: "make test-server-changed\necho done"}},
			Codegen: []CommandSpec{{Name: "Codegen", Run: "make gen-check"}},
		},
	}
	stdInternal := PresetPolicy(PresetStandard).PromptMarkdown("Judy", stdCfg, StorageInternal)
	for _, want := range []string{
		"Configured repo gate commands (already run by `run_pr_gates`)",
		"- build: `go build ./...` (Server build) [dir: server]",
		"- tests: `make test-server-changed …` (Changed tests)",
		"Avoid duplicate runs",
		"staging reuses passing clean-worktree gate results for the same commit",
		"Merge first, then gate",
		"before* `run_pr_gates`, and don't move HEAD after it passes",
		"Draft-first backup & ready promotion",
		"mark the PR ready for review",
	} {
		if !strings.Contains(stdInternal, want) {
			t.Errorf("standard internal prompt missing %q:\n%s", want, stdInternal)
		}
	}
	if strings.Contains(stdInternal, "make gen-check") {
		t.Errorf("disabled codegen command should not be surfaced:\n%s", stdInternal)
	}
	if strings.Contains(stdInternal, "check `.vesper/gates.yaml` if present") {
		t.Errorf("internal storage prompt should not tell persona to check .vesper/gates.yaml:\n%s", stdInternal)
	}

	// Repo storage without DB overrides still emits duplicate-run guidance and points to .vesper/gates.yaml.
	stdRepo := PresetPolicy(PresetStandard).PromptMarkdown("Judy", nil, StorageRepo)
	if !strings.Contains(stdRepo, "Avoid duplicate runs") || !strings.Contains(stdRepo, "check `.vesper/gates.yaml` if present") {
		t.Fatalf("standard repo prompt missing dedupe guidance or gates.yaml hint:\n%s", stdRepo)
	}
}
