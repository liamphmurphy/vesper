package prgates_test

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func repoRootFromPRGates(t *testing.T) string {
	t.Helper()
	root, err := filepath.Abs(filepath.Join("..", "..", ".."))
	if err != nil {
		t.Fatal(err)
	}
	return root
}

func TestVesperGatesYAMLValidAndInferredLanes(t *testing.T) {
	root := repoRootFromPRGates(t)
	raw, err := os.ReadFile(filepath.Join(root, ".vesper", "gates.yaml"))
	if err != nil {
		t.Fatal(err)
	}
	cfg, err := prgates.ParseYAML(raw)
	if err != nil {
		t.Fatalf("ParseYAML(.vesper/gates.yaml): %v", err)
	}

	wantBuildLanes := map[string]string{
		"Go server build":         "go",
		"Design worker typecheck": "worker",
		"macOS Swift build":       "macos",
		"iOS Simulator build":     "ios",
	}
	for _, cmd := range cfg.Commands.Build {
		if want, ok := wantBuildLanes[cmd.Name]; ok {
			if got := prgates.EffectiveLane(cmd); got != want {
				t.Errorf("build %q lane = %q, want %q", cmd.Name, got, want)
			}
		}
	}

	wantTestLanes := map[string]string{
		"Changed Go server tests":   "go",
		"Design worker tests":       "worker",
		"Changed macOS Swift tests": "macos",
	}
	for _, cmd := range cfg.Commands.Tests {
		if want, ok := wantTestLanes[cmd.Name]; ok {
			if got := prgates.EffectiveLane(cmd); got != want {
				t.Errorf("tests %q lane = %q, want %q", cmd.Name, got, want)
			}
		}
	}
}

func runChangedScriptPlan(t *testing.T, scriptRel string, changed, affected []string, extraEnv ...string) string {
	t.Helper()
	root := repoRootFromPRGates(t)
	cmd := exec.Command(filepath.Join(root, scriptRel), "--plan")
	cmd.Dir = root
	env := append(os.Environ(),
		"VESPER_CHANGED_FILES="+strings.Join(changed, "\n"),
		"VESPER_AFFECTED_TEST_FILES="+strings.Join(affected, "\n"),
	)
	env = append(env, extraEnv...)
	cmd.Env = env
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("%s --plan failed: %v\n%s", scriptRel, err, string(out))
	}
	return strings.TrimSpace(string(out))
}

func TestServerChangedScriptScopesMonolithPackages(t *testing.T) {
	// Focused runner edit scopes ./internal/runner to pr_gates_test.go tests.
	plan := runChangedScriptPlan(t, "scripts/test-server-changed.sh",
		[]string{"server/internal/runner/pr_gates.go"},
		nil,
	)
	if !strings.Contains(plan, "go test -timeout 20m ./internal/runner -run '^(") || !strings.Contains(plan, "TestRunnerPRGates") {
		t.Fatalf("expected scoped ./internal/runner -run plan, got:\n%s", plan)
	}

	// CodeGraph-provided affected test files get merged into the -run regex.
	planCG := runChangedScriptPlan(t, "scripts/test-server-changed.sh",
		[]string{"server/internal/runner/stream_progress.go"},
		[]string{"server/internal/runner/pr_gates_test.go"},
	)
	if !strings.Contains(planCG, "./internal/runner -run '^(") || !strings.Contains(planCG, "TestRunnerPRGates") {
		t.Fatalf("expected CodeGraph affected tests merged into -run plan, got:\n%s", planCG)
	}

	// Shared harness edit forces full ./internal/runner run (no -run filter).
	planFull := runChangedScriptPlan(t, "scripts/test-server-changed.sh",
		[]string{"server/internal/runner/runner_test.go"},
		[]string{"server/internal/runner/pr_gates_test.go"},
	)
	if strings.Contains(planFull, "-run") || !strings.Contains(planFull, "go test -timeout 20m ./internal/runner") {
		t.Fatalf("expected full ./internal/runner fallback when runner_test.go changes, got:\n%s", planFull)
	}

	// agentapi-only edit scopes ./internal/httpapi to MCP/tool integration tests.
	planAgentAPI := runChangedScriptPlan(t, "scripts/test-server-changed.sh",
		[]string{"server/internal/agentapi/tools.go"},
		nil,
	)
	if !strings.Contains(planAgentAPI, "./internal/httpapi -run '^(") {
		t.Fatalf("expected agentapi-only edit to scope ./internal/httpapi, got:\n%s", planAgentAPI)
	}

	// Escape hatch forces full package.
	planEscape := runChangedScriptPlan(t, "scripts/test-server-changed.sh",
		[]string{"server/internal/runner/pr_gates.go"},
		nil,
		"VESPER_FULL_PACKAGE_TESTS=1",
	)
	if strings.Contains(planEscape, "-run") {
		t.Fatalf("expected VESPER_FULL_PACKAGE_TESTS=1 to skip -run filter, got:\n%s", planEscape)
	}
}

func TestMacChangedScriptScopesSwiftTests(t *testing.T) {
	// Focused VesperCore edit with CodeGraph affected test scopes --filter.
	plan := runChangedScriptPlan(t, "scripts/test-mac-changed.sh",
		[]string{"macos/Sources/Vesper/Native/Chat/ChatPRGatesViews.swift"},
		[]string{"macos/Tests/VesperCoreTests/PRGatesLiveActivityTests.swift"},
	)
	want := "swift test --package-path macos --filter 'PRGatesLiveActivityTests'"
	if plan != want {
		t.Fatalf("focused mac plan = %q, want %q", plan, want)
	}

	// Standalone helper target isolates to that target only.
	planPDF := runChangedScriptPlan(t, "scripts/test-mac-changed.sh",
		[]string{"macos/Sources/VesperPDF/CLI.swift"},
		nil,
	)
	if planPDF != "swift test --package-path macos --filter 'VesperPDFTests'" {
		t.Fatalf("VesperPDF plan = %q", planPDF)
	}

	// App-only edit without sibling or affected tests narrows to VesperTests.
	planApp := runChangedScriptPlan(t, "scripts/test-mac-changed.sh",
		[]string{"macos/Sources/Vesper/Native/Chat/ChatPRGatesViews.swift"},
		nil,
	)
	if planApp != "swift test --package-path macos --filter 'VesperTests'" {
		t.Fatalf("app-only fallback plan = %q", planApp)
	}

	// Package.swift edit forces full swift test suite.
	planFull := runChangedScriptPlan(t, "scripts/test-mac-changed.sh",
		[]string{"macos/Package.swift"},
		[]string{"macos/Tests/VesperCoreTests/PRGatesLiveActivityTests.swift"},
	)
	if planFull != "swift test --package-path macos" {
		t.Fatalf("Package.swift fallback plan = %q", planFull)
	}
}
