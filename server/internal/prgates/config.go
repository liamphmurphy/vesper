package prgates

import (
	"bytes"
	"encoding/json"
	"fmt"
	"path"
	"path/filepath"
	"regexp"
	"strings"

	"gopkg.in/yaml.v3"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	GatesFilePath          = ".vesper/gates.yaml"
	MaxCommandsPerCategory = 8
	MaxForbiddenPatterns   = 40
	MaxGlobsPerList        = 40
	DefaultCommandTimeoutS = 300
	MaxCommandTimeoutS     = 1200
	MaxGatesYAMLBytes      = 64 * 1024
	MaxCommandRunLen       = 2000
	MaxPatternLen          = 500
	SourceRepoSettings     = "repo_settings"
	SourceCheckedInYAML    = ".vesper/gates.yaml"
	SourceNone             = "none"

	// Per-repository PR gate storage preference values.
	StorageUnset    = "unset"
	StorageRepo     = "repo"
	StorageInternal = "internal"

	// GateStoragePolicy is an enforced check ID emitted when a PR attempts to
	// write .vesper/gates.yaml in a repository configured for internal-only storage.
	GateStoragePolicy = "gate_storage_policy"
)

// NormalizeGateStorage returns a canonical storage mode, defaulting unknown or
// empty values to StorageUnset.
func NormalizeGateStorage(raw string) string {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case StorageRepo:
		return StorageRepo
	case StorageInternal:
		return StorageInternal
	default:
		return StorageUnset
	}
}

// ParseGateStorage strictly validates a user- or agent-supplied storage mode.
func ParseGateStorage(raw string) (string, error) {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "", StorageUnset:
		return StorageUnset, nil
	case StorageRepo:
		return StorageRepo, nil
	case StorageInternal:
		return StorageInternal, nil
	default:
		return "", apperr.Invalid("gate_storage", "must be unset, repo, or internal")
	}
}

// DiffWritesGatesConfig reports whether a diff adds, modifies, or renames to
// .vesper/gates.yaml/.yml (pure deletions are allowed so repos can migrate to
// internal-only storage).
func DiffWritesGatesConfig(files []DiffFile) bool {
	for _, f := range files {
		norm := strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(f.Path)), "./")
		if norm != ".vesper/gates.yaml" && norm != ".vesper/gates.yml" {
			continue
		}
		if strings.EqualFold(strings.TrimSpace(f.Status), "deleted") {
			continue
		}
		return true
	}
	return false
}

// CheckGateStoragePolicy returns a failing blocking check when a repository is
// configured for internal-only gate storage and the branch attempts to add or
// modify .vesper/gates.yaml/.yml.
func CheckGateStoragePolicy(storage string, files []DiffFile) *GateResult {
	if NormalizeGateStorage(storage) != StorageInternal || !DiffWritesGatesConfig(files) {
		return nil
	}
	return &GateResult{
		ID:       GateStoragePolicy,
		Name:     "Internal gate storage only",
		Tier:     1,
		Category: "structure",
		Status:   StatusFailed,
		Summary:  "Repository stores PR gates internally in Vesper; remove .vesper/gates.yaml from this branch",
		Detail:   "Gate storage for this repository is set to internal-only in Vesper so the repo stays uncluttered. Remove .vesper/gates.yaml and use propose_pr_gate_settings (repo_config), or change Gate storage in Settings -> Repositories.",
		Source:   SourceRepoSettings,
		Blocking: true,
	}
}

// DefaultIgnoreGlobs exclude common generated artifacts and lockfiles from
// diff-size budgets and test-pairing checks.
var DefaultIgnoreGlobs = []string{
	"**/*.gen.go",
	"**/*.gen.swift",
	"**/*.pb.go",
	"**/*.sql.go",
	"**/package-lock.json",
	"**/yarn.lock",
	"**/pnpm-lock.yaml",
	"**/Cargo.lock",
	"**/Package.resolved",
	"**/go.sum",
	"**/poetry.lock",
	"**/uv.lock",
}

// DefaultTestGlobs recognize standard test file conventions across common stacks.
var DefaultTestGlobs = []string{
	"**/*_test.go",
	"**/*Tests.swift",
	"**/*Test.swift",
	"**/*.test.ts",
	"**/*.test.tsx",
	"**/*.test.js",
	"**/*.test.jsx",
	"**/*.spec.ts",
	"**/*.spec.tsx",
	"**/*.spec.js",
	"**/*.spec.jsx",
	"**/test_*.py",
	"**/*_test.py",
	"**/*_test.rs",
	"**/tests/**",
	"**/__tests__/**",
	"**/Tests/**",
}

// CommandSpec describes a single repository verification command.
type CommandSpec struct {
	Name           string   `json:"name" yaml:"name"`
	Dir            string   `json:"dir,omitempty" yaml:"dir,omitempty"`
	Run            string   `json:"run" yaml:"run"`
	Lane           string   `json:"lane,omitempty" yaml:"lane,omitempty"`
	WhenChanged    []string `json:"when_changed,omitempty" yaml:"when_changed,omitempty"`
	TimeoutSeconds int      `json:"timeout_seconds,omitempty" yaml:"timeout_seconds,omitempty"`
}

var laneNameRe = regexp.MustCompile(`^[a-z0-9][a-z0-9._-]{0,39}$`)

// EffectiveLane returns the resource/concurrency lane for a verification
// command. Commands in different lanes may execute concurrently, while
// commands in the same lane serialize to avoid lock contention (such as
// SwiftPM's .build/build.db lock between swift build and swift test).
func EffectiveLane(cmd CommandSpec) string {
	if l := strings.ToLower(strings.TrimSpace(cmd.Lane)); l != "" {
		return l
	}
	lower := strings.ToLower(strings.TrimSpace(cmd.Run))
	dir := strings.ToLower(strings.TrimSpace(cmd.Dir))
	switch {
	case strings.Contains(lower, "build-ios") || strings.Contains(lower, "xcodebuild"):
		return "ios"
	case strings.HasPrefix(lower, "mac ") || strings.Contains(lower, " mac ") || strings.Contains(lower, "\nmac ") ||
		strings.Contains(lower, "swift ") || strings.Contains(lower, "test-mac") ||
		dir == "macos" || strings.HasPrefix(dir, "macos/"):
		return "macos"
	case dir != "":
		return "dir:" + dir
	case strings.Contains(lower, "worker") || strings.Contains(lower, "npm ") ||
		strings.Contains(lower, "pnpm ") || strings.Contains(lower, "yarn ") || strings.Contains(lower, "bun "):
		return "worker"
	case strings.HasPrefix(lower, "go ") || strings.Contains(lower, " go ") ||
		strings.Contains(lower, "build-server") || strings.Contains(lower, "test-server") || strings.Contains(lower, "lint-server"):
		return "go"
	default:
		return "default"
	}
}

// CommandSet groups verification commands by language-agnostic gate category.
type CommandSet struct {
	Build   []CommandSpec `json:"build,omitempty" yaml:"build,omitempty"`
	Lint    []CommandSpec `json:"lint,omitempty" yaml:"lint,omitempty"`
	Tests   []CommandSpec `json:"tests,omitempty" yaml:"tests,omitempty"`
	Codegen []CommandSpec `json:"codegen,omitempty" yaml:"codegen,omitempty"`
}

// PatternRule defines a repository-specific regex rule checked against added
// diff lines.
type PatternRule struct {
	ID           string   `json:"id,omitempty" yaml:"id,omitempty"`
	Name         string   `json:"name" yaml:"name"`
	Pattern      string   `json:"pattern" yaml:"pattern"`
	Paths        []string `json:"paths,omitempty" yaml:"paths,omitempty"`
	ExcludePaths []string `json:"exclude_paths,omitempty" yaml:"exclude_paths,omitempty"`
	Message      string   `json:"message,omitempty" yaml:"message,omitempty"`
}

// RepoConfig represents either a checked-in .vesper/gates.yaml file or a
// per-repository override saved in Vesper (repository_push_policies.gate_config).
type RepoConfig struct {
	Version           int           `json:"version,omitempty" yaml:"version,omitempty"`
	Commands          CommandSet    `json:"commands,omitempty" yaml:"commands,omitempty"`
	ForbiddenPatterns []PatternRule `json:"forbidden_patterns,omitempty" yaml:"forbidden_patterns,omitempty"`
	TestGlobs         []string      `json:"test_globs,omitempty" yaml:"test_globs,omitempty"`
	IgnoreGlobs       []string      `json:"ignore_globs,omitempty" yaml:"ignore_globs,omitempty"`
}

// ResolvedConfig is the effective repository configuration after 3-tier merge:
// per-repo Vesper settings > base-branch .vesper/gates.yaml > auto-inference.
type ResolvedConfig struct {
	Config        RepoConfig        `json:"config"`
	PrimarySource string            `json:"primary_source"`
	CategorySrc   map[string]string `json:"category_sources"`
}

// Empty reports whether RepoConfig specifies no commands, patterns, or globs.
func (c RepoConfig) Empty() bool {
	return len(c.Commands.Build) == 0 &&
		len(c.Commands.Lint) == 0 &&
		len(c.Commands.Tests) == 0 &&
		len(c.Commands.Codegen) == 0 &&
		len(c.ForbiddenPatterns) == 0 &&
		len(c.TestGlobs) == 0 &&
		len(c.IgnoreGlobs) == 0
}

// ParseRepoConfigJSON decodes a stored JSON repository override.
func ParseRepoConfigJSON(raw []byte) RepoConfig {
	trimmed := strings.TrimSpace(string(raw))
	if trimmed == "" || trimmed == "{}" || trimmed == "null" {
		return RepoConfig{}
	}
	var cfg RepoConfig
	if err := json.Unmarshal(raw, &cfg); err != nil {
		return RepoConfig{}
	}
	return cfg
}

// ParseYAML parses and strictly validates a .vesper/gates.yaml document.
func ParseYAML(data []byte) (RepoConfig, error) {
	if len(data) > MaxGatesYAMLBytes {
		return RepoConfig{}, apperr.Invalid("gates_yaml", "must be at most %d bytes", MaxGatesYAMLBytes)
	}
	var cfg RepoConfig
	dec := yaml.NewDecoder(bytes.NewReader(data))
	dec.KnownFields(true)
	if err := dec.Decode(&cfg); err != nil {
		if strings.Contains(err.Error(), "EOF") {
			return RepoConfig{Version: 1}, nil
		}
		return RepoConfig{}, apperr.Invalid("gates_yaml", "invalid YAML: %s", err.Error())
	}
	if err := cfg.NormalizeAndValidate(); err != nil {
		return RepoConfig{}, err
	}
	return cfg, nil
}

// MarshalYAML serializes RepoConfig cleanly as human-readable .vesper/gates.yaml.
func (c RepoConfig) MarshalYAML() ([]byte, error) {
	copyC := c
	if copyC.Version == 0 {
		copyC.Version = 1
	}
	var buf bytes.Buffer
	enc := yaml.NewEncoder(&buf)
	enc.SetIndent(2)
	if err := enc.Encode(copyC); err != nil {
		return nil, err
	}
	if err := enc.Close(); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}

// NormalizeAndValidate trims fields, checks limits, verifies regex syntax, and
// ensures dirs stay inside the repository checkout.
func (c *RepoConfig) NormalizeAndValidate() error {
	if c.Version == 0 {
		c.Version = 1
	}
	if c.Version != 1 {
		return apperr.Invalid("gate_config.version", "only version 1 is supported")
	}
	for cat, list := range map[string]*[]CommandSpec{
		"build":   &c.Commands.Build,
		"lint":    &c.Commands.Lint,
		"tests":   &c.Commands.Tests,
		"codegen": &c.Commands.Codegen,
	} {
		if len(*list) > MaxCommandsPerCategory {
			return apperr.Invalid("gate_config.commands."+cat, "at most %d commands per category", MaxCommandsPerCategory)
		}
		for i := range *list {
			cmd := &(*list)[i]
			cmd.Name = strings.TrimSpace(cmd.Name)
			cmd.Run = strings.TrimSpace(cmd.Run)
			cmd.Dir = strings.TrimSpace(cmd.Dir)
			cmd.Lane = strings.ToLower(strings.TrimSpace(cmd.Lane))
			if cmd.Lane != "" && !laneNameRe.MatchString(cmd.Lane) {
				return apperr.Invalid("gate_config.commands."+cat, "lane %q must be 1–40 lowercase letters, digits, '.', '_' or '-'", cmd.Lane)
			}
			if cmd.Run == "" {
				return apperr.Invalid("gate_config.commands."+cat, "command #%d requires a non-empty run string", i+1)
			}
			if len(cmd.Run) > MaxCommandRunLen {
				return apperr.Invalid("gate_config.commands."+cat, "command #%d exceeds %d chars", i+1, MaxCommandRunLen)
			}
			if cmd.Name == "" {
				cmd.Name = fmt.Sprintf("%s #%d", cat, i+1)
			}
			if len(cmd.Name) > 100 {
				return apperr.Invalid("gate_config.commands."+cat, "command name at most 100 characters")
			}
			if cmd.Dir != "" {
				cleaned := filepath.ToSlash(path.Clean(cmd.Dir))
				if strings.HasPrefix(cleaned, "/") || cleaned == ".." || strings.HasPrefix(cleaned, "../") {
					return apperr.Invalid("gate_config.commands."+cat, "dir %q must be relative inside the repository", cmd.Dir)
				}
				if cleaned == "." {
					cleaned = ""
				}
				cmd.Dir = cleaned
			}
			if cmd.TimeoutSeconds < 0 || cmd.TimeoutSeconds > MaxCommandTimeoutS {
				return apperr.Invalid("gate_config.commands."+cat, "timeout_seconds must be 0..%d", MaxCommandTimeoutS)
			}
			cmd.WhenChanged = cleanStringList(cmd.WhenChanged)
			if len(cmd.WhenChanged) > MaxGlobsPerList {
				return apperr.Invalid("gate_config.commands."+cat, "at most %d when_changed globs", MaxGlobsPerList)
			}
		}
	}

	if len(c.ForbiddenPatterns) > MaxForbiddenPatterns {
		return apperr.Invalid("gate_config.forbidden_patterns", "at most %d forbidden patterns", MaxForbiddenPatterns)
	}
	for i := range c.ForbiddenPatterns {
		r := &c.ForbiddenPatterns[i]
		r.ID = strings.TrimSpace(r.ID)
		r.Name = strings.TrimSpace(r.Name)
		r.Pattern = strings.TrimSpace(r.Pattern)
		r.Message = strings.TrimSpace(r.Message)
		if r.Pattern == "" {
			return apperr.Invalid("gate_config.forbidden_patterns", "rule #%d requires a regex pattern", i+1)
		}
		if len(r.Pattern) > MaxPatternLen {
			return apperr.Invalid("gate_config.forbidden_patterns", "rule #%d pattern exceeds %d characters", i+1, MaxPatternLen)
		}
		if _, err := regexp.Compile(r.Pattern); err != nil {
			return apperr.Invalid("gate_config.forbidden_patterns", "rule #%d has invalid regex: %s", i+1, err.Error())
		}
		if r.Name == "" {
			if r.ID != "" {
				r.Name = r.ID
			} else {
				r.Name = fmt.Sprintf("pattern-%d", i+1)
			}
		}
		if r.ID == "" {
			r.ID = slugID(r.Name, i+1)
		}
		r.Paths = cleanStringList(r.Paths)
		r.ExcludePaths = cleanStringList(r.ExcludePaths)
	}

	c.TestGlobs = cleanStringList(c.TestGlobs)
	c.IgnoreGlobs = cleanStringList(c.IgnoreGlobs)
	if len(c.TestGlobs) > MaxGlobsPerList {
		return apperr.Invalid("gate_config.test_globs", "at most %d globs", MaxGlobsPerList)
	}
	if len(c.IgnoreGlobs) > MaxGlobsPerList {
		return apperr.Invalid("gate_config.ignore_globs", "at most %d globs", MaxGlobsPerList)
	}
	return nil
}

// Resolve merges the 3 config tiers:
//  1. Per-repository settings stored in Vesper (highest precedence)
//  2. Checked-in .vesper/gates.yaml read from base branch
//  3. Auto-inferred baseline commands from repo manifests
func Resolve(override RepoConfig, checkedIn RepoConfig, inferred RepoConfig, inferredLabel string) ResolvedConfig {
	if inferredLabel == "" {
		inferredLabel = "inferred"
	}
	res := ResolvedConfig{
		Config:      RepoConfig{Version: 1},
		CategorySrc: map[string]string{},
	}

	pickCommands := func(cat string, ov, ci, inf []CommandSpec) []CommandSpec {
		switch {
		case len(ov) > 0:
			res.CategorySrc[cat] = SourceRepoSettings
			return ov
		case len(ci) > 0:
			res.CategorySrc[cat] = SourceCheckedInYAML
			return ci
		case len(inf) > 0:
			res.CategorySrc[cat] = inferredLabel
			return inf
		default:
			res.CategorySrc[cat] = SourceNone
			return nil
		}
	}

	res.Config.Commands.Build = pickCommands(GateBuild, override.Commands.Build, checkedIn.Commands.Build, inferred.Commands.Build)
	res.Config.Commands.Lint = pickCommands(GateLint, override.Commands.Lint, checkedIn.Commands.Lint, inferred.Commands.Lint)
	res.Config.Commands.Tests = pickCommands(GateTests, override.Commands.Tests, checkedIn.Commands.Tests, inferred.Commands.Tests)
	res.Config.Commands.Codegen = pickCommands(GateCodegenSync, override.Commands.Codegen, checkedIn.Commands.Codegen, inferred.Commands.Codegen)

	// Forbidden patterns combine checked-in rules and per-repo overrides (deduped by ID).
	seenPattern := map[string]bool{}
	for _, r := range override.ForbiddenPatterns {
		seenPattern[r.ID] = true
		res.Config.ForbiddenPatterns = append(res.Config.ForbiddenPatterns, r)
	}
	for _, r := range checkedIn.ForbiddenPatterns {
		if r.ID != "" && seenPattern[r.ID] {
			continue
		}
		res.Config.ForbiddenPatterns = append(res.Config.ForbiddenPatterns, r)
	}

	// Globs accumulate across layers so custom patterns extend rather than wipe defaults.
	res.Config.TestGlobs = mergeUniqueStrings(override.TestGlobs, checkedIn.TestGlobs, inferred.TestGlobs)
	res.Config.IgnoreGlobs = mergeUniqueStrings(override.IgnoreGlobs, checkedIn.IgnoreGlobs, inferred.IgnoreGlobs)

	switch {
	case !override.Empty():
		res.PrimarySource = SourceRepoSettings
	case !checkedIn.Empty():
		res.PrimarySource = SourceCheckedInYAML
	case !inferred.Empty():
		res.PrimarySource = inferredLabel
	default:
		res.PrimarySource = SourceNone
	}
	return res
}

func cleanStringList(in []string) []string {
	var out []string
	seen := map[string]bool{}
	for _, raw := range in {
		s := strings.TrimSpace(raw)
		if s == "" || seen[s] {
			continue
		}
		seen[s] = true
		out = append(out, s)
	}
	return out
}

func mergeUniqueStrings(lists ...[]string) []string {
	var out []string
	seen := map[string]bool{}
	for _, l := range lists {
		for _, item := range l {
			s := strings.TrimSpace(item)
			if s == "" || seen[s] {
				continue
			}
			seen[s] = true
			out = append(out, s)
		}
	}
	return out
}

func slugID(name string, idx int) string {
	var b strings.Builder
	prevDash := false
	for _, r := range strings.ToLower(name) {
		switch {
		case (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9'):
			b.WriteRune(r)
			prevDash = false
		case !prevDash && b.Len() > 0:
			b.WriteByte('-')
			prevDash = true
		}
	}
	out := strings.Trim(b.String(), "-")
	if out == "" {
		return fmt.Sprintf("rule-%d", idx)
	}
	return out
}

// MatchGlob matches a slash-normalized relative repository path against a glob
// supporting ** (zero or more path segments), *, and ?.
func MatchGlob(pattern, relPath string) bool {
	pattern = strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(pattern)), "./")
	relPath = strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(relPath)), "./")
	if pattern == "" || relPath == "" {
		return false
	}
	pSegs := strings.Split(pattern, "/")
	rSegs := strings.Split(relPath, "/")
	return matchSegments(pSegs, rSegs)
}

func matchSegments(pSegs, rSegs []string) bool {
	if len(pSegs) == 0 {
		return len(rSegs) == 0
	}
	if pSegs[0] == "**" {
		// ** matches zero or more path segments.
		for i := 0; i <= len(rSegs); i++ {
			if matchSegments(pSegs[1:], rSegs[i:]) {
				return true
			}
		}
		return false
	}
	if len(rSegs) == 0 {
		return false
	}
	ok, err := path.Match(pSegs[0], rSegs[0])
	if err != nil || !ok {
		return false
	}
	return matchSegments(pSegs[1:], rSegs[1:])
}

// MatchAnyGlob returns true if relPath matches at least one glob in patterns.
func MatchAnyGlob(patterns []string, relPath string) bool {
	for _, p := range patterns {
		if MatchGlob(p, relPath) {
			return true
		}
	}
	return false
}
