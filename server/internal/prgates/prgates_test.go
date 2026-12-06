package prgates_test

import (
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func TestPolicyPresetsAndNormalize(t *testing.T) {
	off := prgates.PresetPolicy(prgates.PresetOff)
	if off.AnyEnabled() || off.EnabledCount() != 0 {
		t.Fatalf("off preset enabled=%d", off.EnabledCount())
	}

	fast := prgates.PresetPolicy(prgates.PresetFast)
	if fast.EnabledCount() != 3 || !fast.PRContract || !fast.CleanWorktree || !fast.NoSecretsAndPatterns || fast.Tests {
		t.Fatalf("unexpected fast preset: %+v", fast)
	}

	std := prgates.PresetPolicy(prgates.PresetStandard)
	if std.EnabledCount() != 8 || !std.Build || !std.Lint || !std.Tests || std.CodegenSync {
		t.Fatalf("unexpected standard preset: %+v", std)
	}

	strict := prgates.PresetPolicy(prgates.PresetStrict)
	if strict.EnabledCount() != prgates.TotalGates() || strict.MaxChangedLines != 400 || strict.MaxChangedFiles != 12 {
		t.Fatalf("unexpected strict preset: %+v", strict)
	}

	// Preset-only expansion: specifying preset="strict" with zero flags expands it.
	p := prgates.Policy{Preset: prgates.PresetStrict}
	if err := p.Normalize(); err != nil {
		t.Fatalf("normalize preset expansion: %v", err)
	}
	if !p.NoUnwiredExports || p.Preset != prgates.PresetStrict {
		t.Fatalf("expected expanded strict preset, got %+v", p)
	}

	// Custom checkbox combo canonicalizes to "custom".
	custom := prgates.Policy{Preset: prgates.PresetStandard, PRContract: true, Tests: true}
	if err := custom.Normalize(); err != nil {
		t.Fatalf("normalize custom: %v", err)
	}
	if custom.Preset != prgates.PresetCustom {
		t.Fatalf("preset = %q, want custom", custom.Preset)
	}

	// Invalid bounds rejected.
	bad := prgates.Policy{PRContract: true, MaxTitleLength: 5}
	if err := bad.Normalize(); err == nil {
		t.Fatal("expected error for tiny max_title_length")
	}

	// JSON unmarshal with a named preset + partial override preserves the preset's
	// other gates instead of silently zeroing them, and flags tuned limits as custom.
	for _, tc := range []struct {
		raw       string
		wantCount int
		wantLines int
		wantTitle int
	}{
		{`{"preset":"standard","codegen_sync":true}`, 9, 600, 72},
		{`{"preset":"strict","no_unwired_exports":false}`, 9, 400, 72},
		{`{"preset":"standard","max_title_length":100}`, 8, 600, 100},
	} {
		var got prgates.Policy
		if err := json.Unmarshal([]byte(tc.raw), &got); err != nil {
			t.Fatalf("unmarshal %s: %v", tc.raw, err)
		}
		if err := got.Normalize(); err != nil {
			t.Fatalf("normalize %s: %v", tc.raw, err)
		}
		if got.Preset != prgates.PresetCustom || got.EnabledCount() != tc.wantCount || got.MaxChangedLines != tc.wantLines || got.MaxTitleLength != tc.wantTitle {
			t.Fatalf("%s -> %+v", tc.raw, got)
		}
	}
}

func TestParseYAMLValidationAndResolution(t *testing.T) {
	raw := `
version: 1
commands:
  build:
    - name: Go build
      dir: server
      run: go build ./...
      when_changed: ["server/**"]
  lint:
    - name: Go vet
      dir: server
      run: go vet ./...
forbidden_patterns:
  - id: no-swallowed-sql
    name: No swallowed SQL errors
    pattern: '_\s*=\s*[A-Za-z0-9_.]+\.QueryRow\('
    paths: ["server/**/*.go"]
    exclude_paths: ["**/*_test.go"]
    message: Handle SQL errors explicitly
ignore_globs:
  - "server/internal/store/*.go"
`
	checkedIn, err := prgates.ParseYAML([]byte(raw))
	if err != nil {
		t.Fatalf("ParseYAML failed: %v", err)
	}
	if len(checkedIn.Commands.Build) != 1 || checkedIn.Commands.Build[0].Dir != "server" {
		t.Fatalf("unexpected build commands: %+v", checkedIn.Commands.Build)
	}

	// Reject path traversal in dir.
	if _, err := prgates.ParseYAML([]byte("version: 1\ncommands:\n  build:\n    - run: echo hi\n      dir: ../escape\n")); err == nil {
		t.Fatal("expected error for escaping dir")
	}
	// Reject invalid regex.
	if _, err := prgates.ParseYAML([]byte("version: 1\nforbidden_patterns:\n  - name: bad\n    pattern: '['\n")); err == nil {
		t.Fatal("expected error for bad regex")
	}

	// Three-tier resolution: repo override beats checked-in beats inferred.
	override := prgates.RepoConfig{
		Version: 1,
		Commands: prgates.CommandSet{
			Lint: []prgates.CommandSpec{{Name: "Custom lint", Run: "golangci-lint run"}},
		},
	}
	inferred := prgates.RepoConfig{
		Version: 1,
		Commands: prgates.CommandSet{
			Build: []prgates.CommandSpec{{Name: "Inferred build", Run: "make build"}},
			Tests: []prgates.CommandSpec{{Name: "Inferred test", Run: "go test ./..."}},
		},
	}
	resolved := prgates.Resolve(override, checkedIn, inferred, "inferred (go.mod)")
	if resolved.CategorySrc[prgates.GateLint] != prgates.SourceRepoSettings {
		t.Fatalf("lint source = %q", resolved.CategorySrc[prgates.GateLint])
	}
	if resolved.CategorySrc[prgates.GateBuild] != prgates.SourceCheckedInYAML {
		t.Fatalf("build source = %q", resolved.CategorySrc[prgates.GateBuild])
	}
	if resolved.CategorySrc[prgates.GateTests] != "inferred (go.mod)" {
		t.Fatalf("tests source = %q", resolved.CategorySrc[prgates.GateTests])
	}
}

func TestInferMultiStackRepo(t *testing.T) {
	files := map[string][]byte{
		"server/go.mod": []byte("module example.com/app\n\ngo 1.24\n"),
		"web/package.json": []byte(`{
			"scripts": {"typecheck": "tsc --noEmit", "lint": "eslint .", "test": "vitest run"},
			"devDependencies": {"typescript": "^5.0.0"}
		}`),
		"Makefile": []byte("gen-check:\n\t@echo ok\n"),
	}
	res := prgates.Infer(files)
	if len(res.Stacks) != 2 || res.Stacks[0] != "go" || res.Stacks[1] != "typescript" {
		t.Fatalf("stacks = %v", res.Stacks)
	}
	if res.RecommendedPreset != prgates.PresetStrict {
		t.Fatalf("recommended preset = %q, want strict", res.RecommendedPreset)
	}
	if len(res.SuggestedConfig.Commands.Codegen) != 1 || res.SuggestedConfig.Commands.Codegen[0].Run != "make gen-check" {
		t.Fatalf("codegen commands = %+v", res.SuggestedConfig.Commands.Codegen)
	}
	if _, err := prgates.ParseYAML([]byte(res.SuggestedYAML)); err != nil {
		t.Fatalf("inferred YAML did not round-trip parse: %v\n%s", err, res.SuggestedYAML)
	}
}

func TestCheckPRContract(t *testing.T) {
	p := prgates.PresetPolicy(prgates.PresetStandard)

	goodBody := "## Problem\nBug happened.\n\n## Change\nFixed it.\n\n## Verification\n`go test ./...`\n\n## Risk\nLow."
	okRes := prgates.CheckPRContract(p, "Fix nil panic in worker loop", goodBody, false)
	if okRes.Status != prgates.StatusPassed {
		t.Fatalf("expected pass, got %+v", okRes)
	}

	// Too-long title + missing Risk section fails.
	longTitle := strings.Repeat("a", 80)
	badRes := prgates.CheckPRContract(p, longTitle, "## Problem\nX\n## Change\nY\n## Verification\nZ", false)
	if badRes.Status != prgates.StatusFailed {
		t.Fatalf("expected fail, got %+v", badRes)
	}
	if !strings.Contains(badRes.Summary, "limit 72") || !strings.Contains(badRes.Summary, "Risk") {
		t.Fatalf("unexpected failure summary: %q", badRes.Summary)
	}

	// Draft PR relaxes missing body sections when DraftExempt is true, but still checks title length.
	draftRes := prgates.CheckPRContract(p, "WIP: explore worker fix", "short draft note", true)
	if draftRes.Status != prgates.StatusPassed {
		t.Fatalf("expected draft pass, got %+v", draftRes)
	}
}

func TestCheckDiffBudgetAndTestPaired(t *testing.T) {
	p := prgates.PresetPolicy(prgates.PresetStrict) // 400 lines / 12 files
	cfg := prgates.RepoConfig{IgnoreGlobs: []string{"generated/**"}}

	files := []prgates.DiffFile{
		{Path: "server/internal/foo/foo.go", Status: "modified", Additions: 120, Deletions: 30},
		{Path: "server/internal/store/foo.sql.go", Status: "modified", Additions: 900, Deletions: 400}, // auto-ignored generated
		{Path: "generated/big.swift", Status: "modified", Additions: 500, Deletions: 0},                // custom-ignored
	}
	budget := prgates.CheckDiffBudget(p, cfg, files, false)
	if budget.Status != prgates.StatusPassed {
		t.Fatalf("expected budget pass excluding generated files, got %+v", budget)
	}

	// Missing test file fails TestPaired.
	pairedFail := prgates.CheckTestPaired(cfg, files)
	if pairedFail.Status != prgates.StatusFailed {
		t.Fatalf("expected test-paired fail, got %+v", pairedFail)
	}

	// Adding a Go test file passes TestPaired.
	filesWithTest := append(files, prgates.DiffFile{Path: "server/internal/foo/foo_test.go", Status: "added", Additions: 50})
	pairedPass := prgates.CheckTestPaired(cfg, filesWithTest)
	if pairedPass.Status != prgates.StatusPassed {
		t.Fatalf("expected test-paired pass, got %+v", pairedPass)
	}

	// Docs-only change skips TestPaired.
	docsOnly := prgates.CheckTestPaired(cfg, []prgates.DiffFile{{Path: "README.md", Status: "modified", Additions: 10}})
	if docsOnly.Status != prgates.StatusSkipped {
		t.Fatalf("expected docs-only skip, got %+v", docsOnly)
	}
}

func TestCheckSecretsAndForbiddenPatterns(t *testing.T) {
	cfg := prgates.RepoConfig{
		ForbiddenPatterns: []prgates.PatternRule{
			{
				ID:           "no-swallowed-sql",
				Name:         "No swallowed SQL errors",
				Pattern:      `_\s*=\s*[A-Za-z0-9_.]+\.QueryRow\(`,
				Paths:        []string{"server/**/*.go"},
				ExcludePaths: []string{"**/*_test.go"},
				Message:      "Handle SQL errors explicitly",
			},
		},
	}

	// Violation on added line in production Go file.
	badDiff := []prgates.DiffFile{
		{
			Path:  "server/internal/heartbeat/service.go",
			Patch: "@@ -1,2 +1,4 @@\n-old\n+_ = s.pool.QueryRow(ctx, q).Scan(&n)\n+const tok = \"sk-proj-1234567890abcdefghijklmnop\"\n",
		},
	}
	res := prgates.CheckSecretsAndPatterns(cfg, badDiff)
	if res.Status != prgates.StatusFailed {
		t.Fatalf("expected fail on secret + pattern, got %+v", res)
	}
	if !strings.Contains(res.Summary, "1 secret hit") || !strings.Contains(res.Summary, "1 forbidden pattern hit") {
		t.Fatalf("unexpected summary: %q\ndetail:\n%s", res.Summary, res.Detail)
	}

	// Same pattern in a test file is excluded, and removed lines (-) are ignored.
	okDiff := []prgates.DiffFile{
		{
			Path:  "server/internal/heartbeat/service_test.go",
			Patch: "@@ -1 +1 @@\n+_ = s.pool.QueryRow(ctx, q).Scan(&n)\n",
		},
		{
			Path:  "server/internal/heartbeat/service.go",
			Patch: "@@ -1 +1 @@\n-_ = s.pool.QueryRow(ctx, q).Scan(&n)\n+if err := s.pool.QueryRow(ctx, q).Scan(&n); err != nil { return err }\n",
		},
	}
	okRes := prgates.CheckSecretsAndPatterns(cfg, okDiff)
	if okRes.Status != prgates.StatusPassed {
		t.Fatalf("expected pass, got %+v", okRes)
	}
}

func TestCheckUnwiredExports(t *testing.T) {
	idx := codegraph.BuildFromFiles("abc", []codegraph.FileEntry{
		{
			Path: "server/internal/capprofile/profiles.go",
			Content: []byte(`package capprofile

func AllowsTool(name string) bool { return true }
func WiredHelper() bool { return true }
`),
		},
		{
			Path: "server/internal/capprofile/profiles_test.go",
			Content: []byte(`package capprofile

import "testing"

func TestAllowsTool(t *testing.T) {
	_ = AllowsTool("x")
}
`),
		},
		{
			Path: "server/internal/runner/run.go",
			Content: []byte(`package runner

import "example/capprofile"

func Run() bool { return capprofile.WiredHelper() }
`),
		},
	})

	res := prgates.CheckUnwiredExports(idx, prgates.RepoConfig{}, []prgates.DiffFile{
		{Path: "server/internal/capprofile/profiles.go", Status: "added"},
	})
	if res.Status != prgates.StatusFailed {
		t.Fatalf("expected unwired export failure for AllowsTool, got %+v", res)
	}
	if !strings.Contains(res.Detail, "AllowsTool") || strings.Contains(res.Detail, "WiredHelper") {
		t.Fatalf("unexpected unwired detail:\n%s", res.Detail)
	}

	// Non-codegraph stack gracefully skips.
	skipRes := prgates.CheckUnwiredExports(idx, prgates.RepoConfig{}, []prgates.DiffFile{
		{Path: "scripts/deploy.py", Status: "modified"},
	})
	if skipRes.Status != prgates.StatusSkipped {
		t.Fatalf("expected skip for python file, got %+v", skipRes)
	}

	// Modifying an existing file without adding a new export must NOT flag legacy unused exports.
	modLegacy := prgates.CheckUnwiredExports(idx, prgates.RepoConfig{}, []prgates.DiffFile{
		{
			Path:   "server/internal/capprofile/profiles.go",
			Status: "modified",
			Patch:  "@@ -4,1 +4,1 @@\n-func WiredHelper() bool { return false }\n+func WiredHelper() bool { return true }\n",
		},
	})
	if modLegacy.Status != prgates.StatusPassed {
		t.Fatalf("expected modified file with only wired edit to pass (legacy AllowsTool untouched), got %+v", modLegacy)
	}

	// Adding an unwired export on a modified line DOES fail on that symbol only.
	modAddedUnwired := prgates.CheckUnwiredExports(idx, prgates.RepoConfig{}, []prgates.DiffFile{
		{
			Path:   "server/internal/capprofile/profiles.go",
			Status: "modified",
			Patch:  "@@ -2,2 +2,3 @@\n \n+func AllowsTool(name string) bool { return true }\n func WiredHelper() bool { return true }\n",
		},
	})
	if modAddedUnwired.Status != prgates.StatusFailed || !strings.Contains(modAddedUnwired.Detail, "AllowsTool") {
		t.Fatalf("expected newly added AllowsTool in modified file to fail, got %+v", modAddedUnwired)
	}
}

func TestInferPackageManagersAndRootSwiftNote(t *testing.T) {
	files := map[string][]byte{
		"web/package.json":   []byte(`{"scripts":{"typecheck":"tsc --noEmit","lint":"eslint .","test":"vitest"},"devDependencies":{"typescript":"^5"}}`),
		"web/pnpm-lock.yaml": []byte("lockfileVersion: '9.0'\n"),
		"Package.swift":      []byte("// swift-tools-version: 6.0\n"),
	}
	res := prgates.Infer(files)
	foundPnpm := false
	for _, c := range res.SuggestedConfig.Commands.Tests {
		if c.Run == "pnpm test" {
			foundPnpm = true
		}
	}
	if !foundPnpm {
		t.Fatalf("expected pnpm test from pnpm-lock.yaml, got %+v", res.SuggestedConfig.Commands.Tests)
	}
	for _, note := range res.Notes {
		if strings.Contains(note, "make -C  test") {
			t.Fatalf("root Package.swift produced malformed note: %q", note)
		}
	}
}

func TestValidateYAMLWithSamples(t *testing.T) {
	raw := `
version: 1
commands:
  tests:
    - name: Server tests
      dir: server
      run: go test ./...
      when_changed: ["server/**"]
forbidden_patterns:
  - id: no-panic
    name: Avoid raw panic
    pattern: '\bpanic\('
    paths: ["server/**/*.go"]
`
	res := prgates.ValidateYAMLWithSamples(raw, []string{"server/internal/foo/a.go"}, []string{`panic("boom")`})
	if !res.Valid {
		t.Fatalf("expected valid YAML, got error %q", res.Error)
	}
	if len(res.MatchedCommands[prgates.GateTests]) != 1 {
		t.Fatalf("matched commands = %+v", res.MatchedCommands)
	}
	if len(res.PatternViolations) != 1 || !strings.Contains(res.PatternViolations[0], "no-panic") {
		t.Fatalf("pattern violations = %+v", res.PatternViolations)
	}

	// Non-first sample path must also be evaluated against forbidden_patterns.
	multi := prgates.ValidateYAMLWithSamples(raw, []string{"README.md", "server/internal/foo/b.go"}, []string{`panic("boom")`})
	if len(multi.PatternViolations) != 1 || !strings.Contains(multi.PatternViolations[0], "server/internal/foo/b.go") {
		t.Fatalf("expected second sample path to match forbidden pattern, got %+v", multi.PatternViolations)
	}
}

func TestVesperRepoGatesYAMLParses(t *testing.T) {
	path := filepath.Join("..", "..", "..", ".vesper", "gates.yaml")
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	res := prgates.ValidateYAMLWithSamples(
		string(raw),
		[]string{"server/internal/httpapi/packs.go", "api/openapi.yaml"},
		[]string{
			`_ = s.pool.QueryRow(ctx, "SELECT 1").Scan(&n)`,
			`if rows, err := s.Pool.Query(r.Context(), "SELECT 1"); err == nil {`,
		},
	)
	if !res.Valid {
		t.Fatalf(".vesper/gates.yaml failed validation: %s", res.Error)
	}
	for _, cat := range []string{prgates.GateBuild, prgates.GateLint, prgates.GateTests, prgates.GateCodegenSync} {
		if len(res.MatchedCommands[cat]) == 0 {
			t.Errorf(".vesper/gates.yaml did not match any %s command for server/openapi change", cat)
		}
	}
	if len(res.PatternViolations) != 2 {
		t.Fatalf("expected both SQL forbidden patterns to fire, got %+v", res.PatternViolations)
	}

	// Verify macOS changes match build, lint, and tests, and @main in main.swift is blocked.
	macRes := prgates.ValidateYAMLWithSamples(
		string(raw),
		[]string{"macos/Sources/VesperEmbed/main.swift"},
		[]string{`@main`},
	)
	if !macRes.Valid {
		t.Fatalf(".vesper/gates.yaml macOS validation failed: %s", macRes.Error)
	}
	for _, cat := range []string{prgates.GateBuild, prgates.GateLint, prgates.GateTests} {
		if len(macRes.MatchedCommands[cat]) == 0 {
			t.Errorf(".vesper/gates.yaml did not match any %s command for macOS change", cat)
		}
	}
	if len(macRes.PatternViolations) != 1 || !strings.Contains(macRes.PatternViolations[0], "no-at-main-in-main-swift") {
		t.Fatalf("expected no-at-main-in-main-swift violation, got %+v", macRes.PatternViolations)
	}
}

func TestServerChangedScriptResolvesPackages(t *testing.T) {
	script := filepath.Join("..", "..", "..", "scripts", "test-server-changed.sh")
	cases := []struct {
		name    string
		changed string
		want    []string
	}{
		{
			name:    "sql queries maps to store/queries",
			changed: "server/internal/store/queries/chat.sql\n",
			want:    []string{"./internal/store/queries", "./internal/store"},
		},
		{
			name:    "chat_tools pulls in agentapi, runs, and httpapi",
			changed: "server/internal/runs/chat_tools.go\n",
			want:    []string{"./internal/agentapi", "./internal/runs", "./internal/httpapi"},
		},
		{
			name:    "checkpoints pulls in runner",
			changed: "server/internal/checkpoints/service.go\n",
			want:    []string{"./internal/checkpoints", "./internal/runner"},
		},
		{
			name:    "migrations pulls in migrations, transfer, and store/queries",
			changed: "server/migrations/00237_pr_quality_gates.sql\n",
			want:    []string{"./migrations", "./internal/transfer", "./internal/store/queries"},
		},
		{
			name:    "openapi pulls in httpapi",
			changed: "api/openapi.yaml\n",
			want:    []string{"./internal/httpapi"},
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			cmd := exec.Command(script, "--list")
			cmd.Env = append(os.Environ(), "VESPER_CHANGED_FILES="+tc.changed)
			out, err := cmd.CombinedOutput()
			if err != nil {
				t.Fatalf("script failed: %v\n%s", err, out)
			}
			got := strings.Fields(string(out))
			for _, w := range tc.want {
				if !slices.Contains(got, w) {
					t.Errorf("changed=%q resolved %v, missing %q", strings.TrimSpace(tc.changed), got, w)
				}
			}
		})
	}
}

func TestCheckedInGatesYAMLVendorAgnosticRules(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", "..", ".vesper", "gates.yaml"))
	if err != nil {
		t.Fatalf("read .vesper/gates.yaml: %v", err)
	}
	yamlStr := string(raw)

	for _, samplePath := range []string{
		"server/internal/agentapi/new_tool.go",
		"macos/Sources/Vesper/Native/Chat/NewFeatureView.swift",
		"ios/VesperCompanion/NewView.swift",
	} {
		res := prgates.ValidateYAMLWithSamples(yamlStr, []string{samplePath}, nil)
		if !res.Valid {
			t.Fatalf(".vesper/gates.yaml invalid: %s", res.Error)
		}
		if !slices.ContainsFunc(res.MatchedCommands[prgates.GateLint], func(s string) bool { return strings.Contains(s, "make lint-vendor-agnostic") }) {
			t.Errorf("path %q did not match vendor-agnostic lint command: %v", samplePath, res.MatchedCommands[prgates.GateLint])
		}
	}

	blocked := []struct{ path, line, want string }{
		{"server/internal/agentapi/new_tool.go", `if run.Harness == agentdef.HarnessClaudeCode {`, "no-vendor-harness-branch-in-vesper-tooling"},
		{"server/internal/runs/new_feature.go", `if harness == "codex" {`, "no-vendor-harness-branch-in-vesper-tooling"},
		{"server/internal/runner/new_feature.go", `h := harness.Antigravity{}`, "no-vendor-harness-branch-in-vesper-tooling"},
		{"server/internal/agentapi/new_tool.go", `if tool == "TodoWrite" {`, "no-vendor-native-tool-reliance"},
		{"server/internal/agents/new_playbook.md", `Always call mcp_vesper_my_tool instead of invoke_subagent.`, "no-vendor-native-tool-reliance"},
		{"server/internal/agents/new_playbook_legacy.md", `Always call mcp_lazyagents_my_tool directly.`, "no-vendor-native-tool-reliance"},
		{"server/internal/agents/new_skill.go", `path := ".claude/skills/custom/SKILL.md"`, "no-vendor-native-tool-reliance"},
		{"server/internal/runs/new_feature.go", `if agentdef.CapsOf(r.Harness).ChatInlineImageGen {`, "no-single-harness-capability-coupling"},
		{"macos/Sources/Vesper/Native/Chat/NewFeatureView.swift", `if session.harness == .antigravity {`, "no-vendor-harness-gate-in-swift"},
	}
	for _, tc := range blocked {
		res := prgates.ValidateYAMLWithSamples(yamlStr, []string{tc.path}, []string{tc.line})
		if !slices.ContainsFunc(res.PatternViolations, func(v string) bool { return strings.Contains(v, tc.want) }) {
			t.Errorf("expected %q for %s (%q), got %+v", tc.want, tc.path, tc.line, res.PatternViolations)
		}
	}

	allowed := []struct{ path, line string }{
		{"server/internal/harness/claude.go", `if name == agentdef.HarnessClaudeCode { return "TodoWrite" }`},
		{"server/internal/chatmodels/discovery.go", `if harness == agentdef.HarnessCodex {`},
		{"server/internal/usage/probe.go", `case agentdef.HarnessAntigravity:`},
		{"server/internal/agentapi/new_tool_test.go", `if run.Harness == agentdef.HarnessClaudeCode {`},
		{"server/internal/agentapi/new_tool.go", `// Works across agentdef.HarnessClaudeCode, Codex, and Antigravity.`},
		{"macos/Sources/Vesper/Rail/HarnessCharacterView.swift", `case "antigravity": .jet`},
		{"macos/Sources/VesperCore/Native/OnboardingLogic.swift", `if harness == .codex { return "Paste auth" }`},
	}
	for _, tc := range allowed {
		res := prgates.ValidateYAMLWithSamples(yamlStr, []string{tc.path}, []string{tc.line})
		if len(res.PatternViolations) != 0 {
			t.Errorf("expected 0 violations for %s (%q), got %+v", tc.path, tc.line, res.PatternViolations)
		}
	}
}

func TestLintVendorAgnosticScript(t *testing.T) {
	script := filepath.Join("..", "..", "..", "scripts", "lint-vendor-agnostic.sh")
	runDiff := func(t *testing.T, repoRoot, diffText string) (string, error) {
		t.Helper()
		p := filepath.Join(t.TempDir(), "change.diff")
		if err := os.WriteFile(p, []byte(diffText), 0o600); err != nil {
			t.Fatal(err)
		}
		args := []string{"--diff-file", p}
		if repoRoot != "" {
			args = append(args, "--repo-root", repoRoot)
		}
		out, err := exec.Command(script, args...).CombinedOutput()
		return string(out), err
	}
	mkDiff := func(path string, lineNo int, added string) string {
		return "diff --git a/" + path + " b/" + path + "\n--- a/" + path + "\n+++ b/" + path + "\n@@ -1,0 +" +
			strconv.Itoa(lineNo) + ",1 @@\n+" + added + "\n"
	}

	t.Run("line and agentdef spec rules", func(t *testing.T) {
		for _, tc := range []struct {
			path, added, want string
		}{
			{"server/internal/agentapi/foo.go", `if run.Harness == agentdef.HarnessClaudeCode {`, "no-vendor-harness-branch-in-vesper-tooling"},
			{"server/internal/agentdef/spec.go", `if spec.Harness == HarnessCodex {`, "no-single-harness-agentdef-branch"},
			{"server/internal/agentdef/spec.go", `var SpecialHarnesses = []string{HarnessClaudeCode, HarnessCodex}`, "no-partial-harness-slice"},
			{"server/internal/agentdef/spec.go", `var AllVendorHarnesses = []string{HarnessClaudeCode, HarnessCodex, HarnessAntigravity}`, ""},
			{"server/internal/agentapi/new_tool.go", `return "ok" // unlike HarnessClaudeCode`, ""},
		} {
			out, err := runDiff(t, "", mkDiff(tc.path, 5, tc.added))
			if tc.want == "" && err != nil {
				t.Errorf("%s (%q) unexpectedly failed: %v\n%s", tc.path, tc.added, err, out)
			}
			if tc.want != "" && (err == nil || !strings.Contains(out, tc.want)) {
				t.Errorf("%s (%q): want %q, err=%v out=%s", tc.path, tc.added, tc.want, err, out)
			}
		}
	})

	t.Run("agentdef Caps all-harness parity", func(t *testing.T) {
		root := t.TempDir()
		p := filepath.Join(root, "server", "internal", "agentdef", "enforce.go")
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		writeEnforce := func(codex, agy string) {
			src := "package agentdef\n\ntype Caps struct {\n\tToolGating bool\n\tNewCap bool\n}\n\n" +
				"var Capabilities = map[string]Caps{\n\tHarnessClaudeCode: {ToolGating: true, NewCap: true},\n" +
				"\tHarnessCodex: {ToolGating: true" + codex + "},\n\tHarnessAntigravity: {ToolGating: true" + agy + "},\n}\n"
			if err := os.WriteFile(p, []byte(src), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		diff := mkDiff("server/internal/agentdef/enforce.go", 5, "\tNewCap bool")
		writeEnforce("", "")
		if out, err := runDiff(t, root, diff); err == nil || !strings.Contains(out, "no-single-harness-capability") || !strings.Contains(out, "HarnessCodex") || !strings.Contains(out, "HarnessAntigravity") {
			t.Fatalf("expected capability parity failure, err=%v out=%s", err, out)
		}
		writeEnforce(", NewCap: true", ", NewCap: true")
		if out, err := runDiff(t, root, diff); err != nil {
			t.Fatalf("expected all-harness capability to pass, err=%v out=%s", err, out)
		}
	})

	t.Run("harness Turn and Result all-adapter wiring", func(t *testing.T) {
		root := t.TempDir()
		hDir := filepath.Join(root, "server", "internal", "harness")
		if err := os.MkdirAll(hDir, 0o755); err != nil {
			t.Fatal(err)
		}
		writeF := func(name, body string) {
			if err := os.WriteFile(filepath.Join(hDir, name), []byte(body), 0o600); err != nil {
				t.Fatal(err)
			}
		}
		writeF("harness.go", "package harness\n\ntype Turn struct {\n\tPrompt string\n\tCustomHook string\n}\n")
		writeF("claude.go", "package harness\nfunc f(t Turn) string { return t.CustomHook }\n")
		writeF("codex.go", "package harness\nfunc g(t Turn) string { return t.Prompt }\n")
		writeF("antigravity.go", "package harness\nfunc h(t Turn) string { return t.Prompt }\n")

		diff := mkDiff("server/internal/harness/harness.go", 5, "\tCustomHook string")
		if out, err := runDiff(t, root, diff); err == nil || !strings.Contains(out, "no-single-harness-adapter-field") || !strings.Contains(out, "codex") || !strings.Contains(out, "antigravity") {
			t.Fatalf("expected adapter wiring failure, err=%v out=%s", err, out)
		}
		writeF("codex.go", "package harness\nfunc g(t Turn) string { return t.CustomHook }\n")
		writeF("antigravity.go", "package harness\nfunc h(t Turn) string { return t.CustomHook }\n")
		if out, err := runDiff(t, root, diff); err != nil {
			t.Fatalf("expected all-adapter field to pass, err=%v out=%s", err, out)
		}
	})
}

func TestAutoRemediationPolicyAndPrompt(t *testing.T) {
	// Legacy stored policy JSON without auto_remediate fields keeps standard preset and defaults ON with cap 2.
	legacyJSON := `{"preset":"standard","pr_contract":true,"clean_worktree":true,"diff_budget":true,"test_paired":true,"no_secrets_and_patterns":true,"build":true,"lint":true,"tests":true}`
	legacy := prgates.ParsePolicy([]byte(legacyJSON))
	if legacy.Preset != prgates.PresetStandard || !legacy.AutoRemediates() || legacy.EffectiveMaxRemediationAttempts() != prgates.DefaultMaxRemediationAttempts {
		t.Fatalf("legacy standard policy = %+v", legacy)
	}

	// Disabling auto_remediate or tuning max_remediation_attempts canonicalizes to custom.
	for _, raw := range []string{
		`{"preset":"standard","auto_remediate":false}`,
		`{"preset":"standard","max_remediation_attempts":4}`,
	} {
		var p prgates.Policy
		if err := json.Unmarshal([]byte(raw), &p); err != nil {
			t.Fatalf("unmarshal %s: %v", raw, err)
		}
		if err := p.Normalize(); err != nil {
			t.Fatalf("normalize %s: %v", raw, err)
		}
		if p.Preset != prgates.PresetCustom {
			t.Fatalf("%s preset = %q, want custom", raw, p.Preset)
		}
	}

	// Out-of-bounds max_remediation_attempts is rejected.
	for _, badCap := range []int{-1, 6} {
		p := prgates.PresetPolicy(prgates.PresetStandard)
		p.MaxRemediationAttempts = badCap
		if err := p.Normalize(); err == nil {
			t.Fatalf("expected validation error for max_remediation_attempts=%d", badCap)
		}
	}

	// PromptMarkdown advertises auto-remediation when enabled and omits it when disabled.
	mdOn := legacy.PromptMarkdown("Judy", nil, prgates.StorageUnset)
	if !strings.Contains(mdOn, "fix the root cause") || !strings.Contains(mdOn, "Automatic remediation") || !strings.Contains(mdOn, "up to 2 follow-up remediation") {
		t.Fatalf("PromptMarkdown(auto=on) missing remediation guidance:\n%s", mdOn)
	}
	off := false
	disabled := legacy
	disabled.AutoRemediate = &off
	mdOff := disabled.PromptMarkdown("Judy", nil, prgates.StorageUnset)
	if strings.Contains(mdOff, "Automatic remediation") {
		t.Fatalf("PromptMarkdown(auto=off) unexpectedly mentioned Automatic remediation:\n%s", mdOff)
	}
}

func TestCanAutoRemediateAndFormatPrompt(t *testing.T) {
	passing := prgates.Report{
		Status:      prgates.StatusPassed,
		PassedCount: 1,
		Checks:      []prgates.GateResult{{ID: prgates.GateLint, Name: "Lint", Status: prgates.StatusPassed}},
	}
	if prgates.CanAutoRemediate(passing) {
		t.Fatal("passing report must not auto-remediate")
	}

	lintFail := prgates.Report{
		Status:      prgates.StatusFailed,
		PassedCount: 1,
		FailedCount: 1,
		Checks: []prgates.GateResult{
			{ID: prgates.GateBuild, Name: "Build", Status: prgates.StatusPassed},
			{
				ID:      prgates.GateLint,
				Name:    "Lint & format clean",
				Status:  prgates.StatusFailed,
				Command: "make lint-server",
				Summary: "Check lint failed (exit 1)",
				Detail:  "app.go:4: FORBIDDEN_LINT",
			},
		},
	}
	if !prgates.CanAutoRemediate(lintFail) {
		t.Fatal("normal lint failure should be eligible for auto-remediation")
	}

	tampered := lintFail
	tampered.ConfigModified = true
	if prgates.CanAutoRemediate(tampered) {
		t.Fatal("config_modified report must never auto-remediate")
	}

	storageFail := prgates.Report{
		Status:      prgates.StatusFailed,
		FailedCount: 1,
		Checks: []prgates.GateResult{
			{ID: prgates.GateStoragePolicy, Name: "Repository gate storage policy", Status: prgates.StatusFailed},
		},
	}
	if prgates.CanAutoRemediate(storageFail) {
		t.Fatal("gate_storage_policy failure must never auto-remediate")
	}

	autoPrompt, err := prgates.FormatRemediationPrompt([]prgates.RemediationTarget{{
		Repository: "https://github.com/acme/alpha.git",
		Branch:     "feat/fix-lint",
		Title:      "Fix lint issue",
		Report:     lintFail,
	}}, 1, 2, true)
	if err != nil {
		t.Fatalf("FormatRemediationPrompt(auto): %v", err)
	}
	for _, want := range []string{
		"attempt 1 of 2",
		"feat/fix-lint",
		"Lint & format clean",
		"make lint-server",
		"FORBIDDEN_LINT",
		"run_pr_gates",
		"request_push",
	} {
		if !strings.Contains(autoPrompt, want) {
			t.Fatalf("auto prompt missing %q:\n%s", want, autoPrompt)
		}
	}
	if strings.Contains(autoPrompt, "Build") {
		t.Fatalf("auto prompt should not include passing checks:\n%s", autoPrompt)
	}

	// Manual prompt allows config_modified reports but includes a tamper warning.
	manualPrompt, err := prgates.FormatRemediationPrompt([]prgates.RemediationTarget{{
		Repository: "https://github.com/acme/alpha.git",
		Branch:     "feat/fix-lint",
		Title:      "Fix lint issue",
		Report:     tampered,
	}}, 0, 0, false)
	if err != nil {
		t.Fatalf("FormatRemediationPrompt(manual): %v", err)
	}
	if strings.Contains(manualPrompt, "automatic PR gate remediation") || !strings.Contains(manualPrompt, "Do not weaken or bypass") {
		t.Fatalf("unexpected manual prompt:\n%s", manualPrompt)
	}

	if _, err := prgates.FormatRemediationPrompt([]prgates.RemediationTarget{{
		Branch: "feat/ok",
		Report: passing,
	}}, 0, 0, false); err == nil {
		t.Fatal("expected error formatting remediation prompt with no failed gates")
	}
}

func TestCommandSpecLaneValidationAndInference(t *testing.T) {
	raw := []byte(`version: 1
commands:
  build:
    - name: Go build
      run: make build-server
      lane: Go
    - name: Mac build
      run: mac make -C macos build
    - name: iOS build
      run: mac make build-ios
    - name: Worker build
      run: make lint-worker
    - name: Custom dir
      dir: tools/cli
      run: make check
`)
	cfg, err := prgates.ParseYAML(raw)
	if err != nil {
		t.Fatalf("ParseYAML: %v", err)
	}
	wantLanes := []string{"go", "macos", "ios", "worker", "dir:tools/cli"}
	for i, want := range wantLanes {
		if got := prgates.EffectiveLane(cfg.Commands.Build[i]); got != want {
			t.Errorf("cmd[%d] (%s) EffectiveLane = %q, want %q", i, cfg.Commands.Build[i].Name, got, want)
		}
	}

	if _, err := prgates.ParseYAML([]byte("version: 1\ncommands:\n  build:\n    - name: Bad\n      run: true\n      lane: 'bad lane!'\n")); err == nil {
		t.Fatal("expected invalid lane to be rejected")
	}
}
