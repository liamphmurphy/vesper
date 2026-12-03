package prgates

import (
	"encoding/json"
	"path"
	"slices"
	"sort"
	"strings"
)

// CandidateGlobs are the repository files scanned for stack inference and
// existing .vesper/gates.yaml discovery.
var CandidateGlobs = []string{
	".vesper/gates.yaml",
	".vesper/gates.yml",
	"go.mod",
	"*/go.mod",
	"package.json",
	"*/package.json",
	"pnpm-lock.yaml",
	"*/pnpm-lock.yaml",
	"yarn.lock",
	"*/yarn.lock",
	"bun.lock",
	"bun.lockb",
	"*/bun.lock",
	"*/bun.lockb",
	"Package.swift",
	"*/Package.swift",
	"Cargo.toml",
	"*/Cargo.toml",
	"pyproject.toml",
	"*/pyproject.toml",
	"pytest.ini",
	"Makefile",
	".github/workflows/*.yml",
	".github/workflows/*.yaml",
}

// InferenceResult describes detected stacks, any existing .vesper/gates.yaml,
// saved Vesper storage preference, and recommended PR gate settings for a repository.
type InferenceResult struct {
	Stacks             []string   `json:"stacks"`
	Evidence           []string   `json:"evidence"`
	HasExistingYAML    bool       `json:"has_existing_yaml"`
	ExistingPath       string     `json:"existing_path,omitempty"`
	ExistingValid      bool       `json:"existing_valid,omitempty"`
	ExistingError      string     `json:"existing_error,omitempty"`
	ExistingConfig     RepoConfig `json:"existing_config,omitempty"`
	GateStorage        string     `json:"gate_storage,omitempty"`
	HasInternalConfig  bool       `json:"has_internal_config,omitempty"`
	InternalConfig     RepoConfig `json:"internal_config,omitempty"`
	AskStorageLocation bool       `json:"ask_storage_location"`
	StorageGuidance    string     `json:"storage_guidance,omitempty"`
	SuggestedConfig    RepoConfig `json:"suggested_config"`
	SuggestedYAML      string     `json:"suggested_yaml"`
	RecommendedPreset  string     `json:"recommended_preset"`
	Notes              []string   `json:"notes,omitempty"`
}

// ApplyStorageState enriches an InferenceResult with the user's saved per-repo
// storage preference and internal gate config, telling personas whether to ask
// before creating .vesper/gates.yaml.
func (r *InferenceResult) ApplyStorageState(storage string, internalCfg RepoConfig) {
	r.GateStorage = NormalizeGateStorage(storage)
	r.HasInternalConfig = !internalCfg.Empty()
	if r.HasInternalConfig {
		r.InternalConfig = internalCfg
	} else {
		r.InternalConfig = RepoConfig{}
	}
	r.AskStorageLocation = r.GateStorage == StorageUnset && !r.HasExistingYAML && !r.HasInternalConfig
	switch {
	case r.AskStorageLocation:
		r.StorageGuidance = "No .vesper/gates.yaml or internal Vesper gate config exists for this repository yet. Ask the person BEFORE creating .vesper/gates.yaml whether to (1) store it in the repository (.vesper/gates.yaml, shared and versioned with the repo) or (2) save it internally in Vesper (no files added to the repo — ideal for shared/work repos where teammates don't use Vesper). Wait for their choice, then either commit .vesper/gates.yaml or call propose_pr_gate_settings with gate_storage=\"internal\" and repo_config."
	case r.GateStorage == StorageInternal:
		r.StorageGuidance = "Gate storage for this repository is set to internal in Vesper. Do NOT create or modify .vesper/gates.yaml in the repository; propose updates via propose_pr_gate_settings with repo_config instead."
	case r.GateStorage == StorageRepo || r.HasExistingYAML:
		r.StorageGuidance = "Gate config for this repository is stored in the repository (.vesper/gates.yaml)."
	case r.HasInternalConfig:
		r.StorageGuidance = "This repository already has an internal Vesper gate config saved (propose_pr_gate_settings). Confirm with the person before adding .vesper/gates.yaml to the repository."
	}
}

// Infer analyzes repository manifest and CI files to detect stacks and produce
// a ready-to-use RepoConfig and .vesper/gates.yaml draft.
func Infer(files map[string][]byte) InferenceResult {
	res := InferenceResult{
		SuggestedConfig:   RepoConfig{Version: 1},
		RecommendedPreset: PresetStandard,
	}

	paths := make([]string, 0, len(files))
	for p := range files {
		paths = append(paths, p)
	}
	sort.Strings(paths)

	// 1. Check existing .vesper/gates.yaml / .yml first.
	for _, candidate := range []string{".vesper/gates.yaml", ".vesper/gates.yml"} {
		if raw, ok := files[candidate]; ok {
			res.HasExistingYAML = true
			res.ExistingPath = candidate
			if cfg, err := ParseYAML(raw); err == nil {
				res.ExistingValid = true
				res.ExistingConfig = cfg
			} else {
				res.ExistingError = err.Error()
			}
			break
		}
	}

	stacks := map[string]bool{}
	addStack := func(s string) {
		if !stacks[s] {
			stacks[s] = true
			res.Stacks = append(res.Stacks, s)
		}
	}

	// Track Makefile targets for codegen/lint hints.
	makeTargets := map[string]bool{}
	if raw, ok := files["Makefile"]; ok {
		res.Evidence = append(res.Evidence, "Makefile")
		for _, line := range strings.Split(string(raw), "\n") {
			if strings.HasPrefix(line, "#") || strings.HasPrefix(line, "\t") || strings.HasPrefix(line, " ") {
				continue
			}
			target, _, ok := strings.Cut(line, ":")
			if !ok {
				continue
			}
			target = strings.TrimSpace(target)
			if target != "" && !strings.ContainsAny(target, " $=.%") {
				makeTargets[target] = true
			}
		}
	}

	// 2. Inspect language manifests across root and direct subdirectories.
	for _, p := range paths {
		base := path.Base(p)
		dir := path.Dir(p)
		if dir == "." {
			dir = ""
		}
		whenChanged := []string(nil)
		labelSuffix := ""
		if dir != "" {
			whenChanged = []string{dir + "/**"}
			labelSuffix = " (" + dir + ")"
		}

		switch base {
		case "go.mod":
			addStack("go")
			res.Evidence = append(res.Evidence, p)
			res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
				Name:        "Go build" + labelSuffix,
				Dir:         dir,
				Run:         "go build ./...",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.Commands.Lint = append(res.SuggestedConfig.Commands.Lint, CommandSpec{
				Name:        "Go vet & gofmt" + labelSuffix,
				Dir:         dir,
				Run:         `go vet ./... && test -z "$(gofmt -l .)"`,
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
				Name:        "Go test" + labelSuffix,
				Dir:         dir,
				Run:         "go test ./...",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.TestGlobs = mergeUniqueStrings(res.SuggestedConfig.TestGlobs, []string{"**/*_test.go"})

		case "package.json":
			inferPackageJSON(p, dir, whenChanged, labelSuffix, files[p], files, &res, addStack)

		case "Package.swift":
			addStack("swift")
			res.Evidence = append(res.Evidence, p)
			// Swift Package Manager checks on macOS/Linux.
			res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
				Name:        "Swift build" + labelSuffix,
				Dir:         dir,
				Run:         "swift build",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
				Name:        "Swift test" + labelSuffix,
				Dir:         dir,
				Run:         "swift test",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.TestGlobs = mergeUniqueStrings(res.SuggestedConfig.TestGlobs, []string{"**/*Tests.swift", "**/*Test.swift"})
			swiftHint := "`mac swift test`"
			if dir != "" {
				swiftHint = "`mac make -C " + dir + " test`"
			}
			res.Notes = append(res.Notes, "SwiftUI/AppKit targets on Linux runners need the `mac` helper (e.g. "+swiftHint+").")

		case "Cargo.toml":
			addStack("rust")
			res.Evidence = append(res.Evidence, p)
			res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
				Name:        "Cargo check" + labelSuffix,
				Dir:         dir,
				Run:         "cargo check --all-targets",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.Commands.Lint = append(res.SuggestedConfig.Commands.Lint, CommandSpec{
				Name:        "Cargo clippy" + labelSuffix,
				Dir:         dir,
				Run:         "cargo clippy --all-targets -- -D warnings",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
				Name:        "Cargo test" + labelSuffix,
				Dir:         dir,
				Run:         "cargo test",
				WhenChanged: whenChanged,
			})
			res.SuggestedConfig.TestGlobs = mergeUniqueStrings(res.SuggestedConfig.TestGlobs, []string{"**/*_test.rs", "**/tests/**"})

		case "pyproject.toml", "pytest.ini":
			if !stacks["python"] || dir != "" {
				addStack("python")
				res.Evidence = append(res.Evidence, p)
				body := string(files[p])
				if strings.Contains(body, "ruff") {
					res.SuggestedConfig.Commands.Lint = append(res.SuggestedConfig.Commands.Lint, CommandSpec{
						Name:        "Ruff check" + labelSuffix,
						Dir:         dir,
						Run:         "ruff check .",
						WhenChanged: whenChanged,
					})
				}
				if strings.Contains(body, "mypy") {
					res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
						Name:        "Mypy typecheck" + labelSuffix,
						Dir:         dir,
						Run:         "mypy .",
						WhenChanged: whenChanged,
					})
				}
				res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
					Name:        "Pytest" + labelSuffix,
					Dir:         dir,
					Run:         "pytest",
					WhenChanged: whenChanged,
				})
				res.SuggestedConfig.TestGlobs = mergeUniqueStrings(res.SuggestedConfig.TestGlobs, []string{"**/test_*.py", "**/*_test.py", "**/tests/**"})
			}
		}
	}

	// 3. Makefile fallbacks & codegen target detection.
	if makeTargets["gen-check"] {
		res.SuggestedConfig.Commands.Codegen = append(res.SuggestedConfig.Commands.Codegen, CommandSpec{
			Name: "Generated code sync",
			Run:  "make gen-check",
		})
	}
	if len(res.SuggestedConfig.Commands.Build) == 0 && makeTargets["build"] {
		res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
			Name: "Make build",
			Run:  "make build",
		})
	}
	if len(res.SuggestedConfig.Commands.Lint) == 0 && makeTargets["lint"] {
		res.SuggestedConfig.Commands.Lint = append(res.SuggestedConfig.Commands.Lint, CommandSpec{
			Name: "Make lint",
			Run:  "make lint",
		})
	}
	if len(res.SuggestedConfig.Commands.Tests) == 0 && makeTargets["test"] {
		res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
			Name: "Make test",
			Run:  "make test",
		})
	}

	// 4. Note GitHub workflows as evidence so personas know what CI runs.
	for _, p := range paths {
		if strings.HasPrefix(p, ".github/workflows/") && (strings.HasSuffix(p, ".yml") || strings.HasSuffix(p, ".yaml")) {
			res.Evidence = append(res.Evidence, p)
		}
	}

	// 5. Recommend preset based on detected repo maturity.
	if len(res.SuggestedConfig.Commands.Codegen) > 0 || len(res.Stacks) >= 2 {
		res.RecommendedPreset = PresetStrict
	} else if len(res.Stacks) == 0 {
		res.RecommendedPreset = PresetFast
		res.Notes = append(res.Notes, "No standard build/test manifest detected; add custom commands in .vesper/gates.yaml or repository gate settings.")
	}

	res.Evidence = cleanStringList(res.Evidence)
	sort.Strings(res.Stacks)
	if len(res.SuggestedConfig.Commands.Build) > MaxCommandsPerCategory {
		res.SuggestedConfig.Commands.Build = res.SuggestedConfig.Commands.Build[:MaxCommandsPerCategory]
	}
	if len(res.SuggestedConfig.Commands.Lint) > MaxCommandsPerCategory {
		res.SuggestedConfig.Commands.Lint = res.SuggestedConfig.Commands.Lint[:MaxCommandsPerCategory]
	}
	if len(res.SuggestedConfig.Commands.Tests) > MaxCommandsPerCategory {
		res.SuggestedConfig.Commands.Tests = res.SuggestedConfig.Commands.Tests[:MaxCommandsPerCategory]
	}
	if len(res.SuggestedConfig.Commands.Codegen) > MaxCommandsPerCategory {
		res.SuggestedConfig.Commands.Codegen = res.SuggestedConfig.Commands.Codegen[:MaxCommandsPerCategory]
	}

	if y, err := res.SuggestedConfig.MarshalYAML(); err == nil {
		res.SuggestedYAML = string(y)
	}
	res.ApplyStorageState(StorageUnset, RepoConfig{})
	return res
}

func detectJSPackageManager(dir string, files map[string][]byte) (runPrefix, testCmd string) {
	has := func(name string) bool {
		if dir != "" {
			if _, ok := files[dir+"/"+name]; ok {
				return true
			}
		}
		_, ok := files[name]
		return ok
	}
	switch {
	case has("pnpm-lock.yaml"):
		return "pnpm run ", "pnpm test"
	case has("yarn.lock"):
		return "yarn ", "yarn test"
	case has("bun.lock") || has("bun.lockb"):
		return "bun run ", "bun test"
	default:
		return "npm run ", "npm test"
	}
}

func inferPackageJSON(p, dir string, whenChanged []string, labelSuffix string, raw []byte, files map[string][]byte, res *InferenceResult, addStack func(string)) {
	var pkg struct {
		Scripts         map[string]string `json:"scripts"`
		Dependencies    map[string]string `json:"dependencies"`
		DevDependencies map[string]string `json:"devDependencies"`
	}
	if err := json.Unmarshal(raw, &pkg); err != nil {
		return
	}
	isTS := false
	if _, ok := pkg.DevDependencies["typescript"]; ok {
		isTS = true
	}
	if _, ok := pkg.Dependencies["typescript"]; ok {
		isTS = true
	}
	if isTS {
		addStack("typescript")
	} else {
		addStack("node")
	}
	res.Evidence = append(res.Evidence, p)
	runPrefix, testCmd := detectJSPackageManager(dir, files)

	if _, ok := pkg.Scripts["typecheck"]; ok {
		res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
			Name:        "Typecheck" + labelSuffix,
			Dir:         dir,
			Run:         runPrefix + "typecheck",
			WhenChanged: whenChanged,
		})
	} else if _, ok := pkg.Scripts["build"]; ok {
		res.SuggestedConfig.Commands.Build = append(res.SuggestedConfig.Commands.Build, CommandSpec{
			Name:        "Build" + labelSuffix,
			Dir:         dir,
			Run:         runPrefix + "build",
			WhenChanged: whenChanged,
		})
	}
	if _, ok := pkg.Scripts["lint"]; ok {
		res.SuggestedConfig.Commands.Lint = append(res.SuggestedConfig.Commands.Lint, CommandSpec{
			Name:        "Lint" + labelSuffix,
			Dir:         dir,
			Run:         runPrefix + "lint",
			WhenChanged: whenChanged,
		})
	}
	if script, ok := pkg.Scripts["test"]; ok && !strings.Contains(script, "no test specified") {
		res.SuggestedConfig.Commands.Tests = append(res.SuggestedConfig.Commands.Tests, CommandSpec{
			Name:        "Test" + labelSuffix,
			Dir:         dir,
			Run:         testCmd,
			WhenChanged: whenChanged,
		})
	}
	res.SuggestedConfig.TestGlobs = mergeUniqueStrings(res.SuggestedConfig.TestGlobs, []string{
		"**/*.test.ts", "**/*.test.tsx", "**/*.test.js", "**/*.spec.ts",
	})
}

// InferredSourceLabel formats a readable label like "inferred (go.mod, package.json)".
func (r InferenceResult) InferredSourceLabel() string {
	if len(r.Evidence) == 0 {
		return "inferred"
	}
	shown := r.Evidence
	if len(shown) > 3 {
		shown = shown[:3]
	}
	clean := make([]string, 0, len(shown))
	for _, e := range shown {
		if !slices.Contains(clean, e) {
			clean = append(clean, e)
		}
	}
	return "inferred (" + strings.Join(clean, ", ") + ")"
}
