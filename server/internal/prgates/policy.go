// Package prgates defines persona-level PR quality gate checklists,
// repository-level stack-agnostic gate configurations (.vesper/gates.yaml or
// per-repo overrides), automatic stack inference, and deterministic evaluators.
package prgates

import (
	"bytes"
	"encoding/json"
	"fmt"
	"slices"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	PresetOff      = "off"
	PresetFast     = "fast"
	PresetStandard = "standard"
	PresetStrict   = "strict"
	PresetCustom   = "custom"

	DefaultMaxTitleLength         = 72
	DefaultMaxChangedLines        = 600
	DefaultMaxChangedFiles        = 15
	DefaultMaxRemediationAttempts = 2

	MinTitleLength              = 20
	MaxTitleLength              = 200
	MinChangedLines             = 20
	MaxChangedLines             = 20000
	MinChangedFiles             = 1
	MaxChangedFiles             = 500
	MinRemediationAttempts      = 1
	MaxRemediationAttemptsLimit = 5
)

// DefaultRequiredSections are checked in PR bodies when PRContract is enabled
// and RequiredSections is omitted.
var DefaultRequiredSections = []string{"Problem", "Change", "Verification", "Risk"}

// Run modes decide whether a persona runs its PR quality gates without asking
// the person first. The empty string means RunModeAlways.
const (
	RunModeAlways = "always"
	RunModeAsk    = "ask"
)

// ValidPresets are the accepted persona PR gate preset names.
var ValidPresets = []string{PresetOff, PresetFast, PresetStandard, PresetStrict, PresetCustom}

// Gate IDs match both API payloads and live progress events.
const (
	GatePRContract           = "pr_contract"
	GateCleanWorktree        = "clean_worktree"
	GateDiffBudget           = "diff_budget"
	GateTestPaired           = "test_paired"
	GateNoSecretsAndPatterns = "no_secrets_and_patterns"
	GateBuild                = "build"
	GateLint                 = "lint"
	GateTests                = "tests"
	GateCodegenSync          = "codegen_sync"
	GateNoUnwiredExports     = "no_unwired_exports"
)

// Policy is a persona's check-listable PR quality gate configuration.
// Every gate is language-agnostic; stack-specific commands and regex rules come
// from per-repo overrides, .vesper/gates.yaml (read from base branch), or
// automatic inference.
type Policy struct {
	Preset string `json:"preset,omitempty"`

	// Tier 1: structural & scope gates.
	PRContract           bool     `json:"pr_contract,omitempty"`
	RequiredSections     []string `json:"required_sections,omitempty"`
	MaxTitleLength       int      `json:"max_title_length,omitempty"`
	CleanWorktree        bool     `json:"clean_worktree,omitempty"`
	DiffBudget           bool     `json:"diff_budget,omitempty"`
	MaxChangedLines      int      `json:"max_changed_lines,omitempty"`
	MaxChangedFiles      int      `json:"max_changed_files,omitempty"`
	DraftExempt          *bool    `json:"draft_exempt,omitempty"`
	TestPaired           bool     `json:"test_paired,omitempty"`
	NoSecretsAndPatterns bool     `json:"no_secrets_and_patterns,omitempty"`

	// Tier 2: independent runner verification gates.
	Build            bool `json:"build,omitempty"`
	Lint             bool `json:"lint,omitempty"`
	Tests            bool `json:"tests,omitempty"`
	CodegenSync      bool `json:"codegen_sync,omitempty"`
	NoUnwiredExports bool `json:"no_unwired_exports,omitempty"`

	// Enforcement & automatic remediation behavior on gate failure.
	BlockAutoPush          *bool `json:"block_auto_push,omitempty"`
	RequireOverride        *bool `json:"require_override,omitempty"`
	AutoRemediate          *bool `json:"auto_remediate,omitempty"`
	MaxRemediationAttempts int   `json:"max_remediation_attempts,omitempty"`

	// RunMode is RunModeAsk when the persona should ask the person before
	// running run_pr_gates; empty or RunModeAlways runs them unless the person
	// says to skip them.
	RunMode string `json:"run_mode,omitempty" jsonschema:"always (default: run the gates unless the person says to skip them) or ask (ask the person before running them)"`
}

// GateDescriptor documents one check-listable gate for settings UI and MCP tools.
type GateDescriptor struct {
	ID          string `json:"id"`
	Name        string `json:"name"`
	Tier        int    `json:"tier"`
	Category    string `json:"category"`
	Description string `json:"description"`
}

// PresetInfo summarizes a built-in strictness preset.
type PresetInfo struct {
	ID          string `json:"id"`
	Name        string `json:"name"`
	Description string `json:"description"`
	Policy      Policy `json:"policy"`
}

// CatalogData holds the full set of available gates and presets.
type CatalogData struct {
	Gates   []GateDescriptor `json:"gates"`
	Presets []PresetInfo     `json:"presets"`
}

func boolPtr(v bool) *bool { return &v }

// PresetPolicy returns the canonical policy for a named preset.
func PresetPolicy(preset string) Policy {
	switch strings.ToLower(strings.TrimSpace(preset)) {
	case PresetFast:
		return Policy{
			Preset:                 PresetFast,
			PRContract:             true,
			RequiredSections:       slices.Clone(DefaultRequiredSections),
			MaxTitleLength:         DefaultMaxTitleLength,
			CleanWorktree:          true,
			MaxChangedLines:        DefaultMaxChangedLines,
			MaxChangedFiles:        DefaultMaxChangedFiles,
			DraftExempt:            boolPtr(true),
			NoSecretsAndPatterns:   true,
			BlockAutoPush:          boolPtr(true),
			RequireOverride:        boolPtr(true),
			AutoRemediate:          boolPtr(true),
			MaxRemediationAttempts: DefaultMaxRemediationAttempts,
		}
	case PresetStandard:
		return Policy{
			Preset:                 PresetStandard,
			PRContract:             true,
			RequiredSections:       slices.Clone(DefaultRequiredSections),
			MaxTitleLength:         DefaultMaxTitleLength,
			CleanWorktree:          true,
			DiffBudget:             true,
			MaxChangedLines:        DefaultMaxChangedLines,
			MaxChangedFiles:        DefaultMaxChangedFiles,
			DraftExempt:            boolPtr(true),
			TestPaired:             true,
			NoSecretsAndPatterns:   true,
			Build:                  true,
			Lint:                   true,
			Tests:                  true,
			BlockAutoPush:          boolPtr(true),
			RequireOverride:        boolPtr(true),
			AutoRemediate:          boolPtr(true),
			MaxRemediationAttempts: DefaultMaxRemediationAttempts,
		}
	case PresetStrict:
		return Policy{
			Preset:                 PresetStrict,
			PRContract:             true,
			RequiredSections:       slices.Clone(DefaultRequiredSections),
			MaxTitleLength:         DefaultMaxTitleLength,
			CleanWorktree:          true,
			DiffBudget:             true,
			MaxChangedLines:        400,
			MaxChangedFiles:        12,
			DraftExempt:            boolPtr(true),
			TestPaired:             true,
			NoSecretsAndPatterns:   true,
			Build:                  true,
			Lint:                   true,
			Tests:                  true,
			CodegenSync:            true,
			NoUnwiredExports:       true,
			BlockAutoPush:          boolPtr(true),
			RequireOverride:        boolPtr(true),
			AutoRemediate:          boolPtr(true),
			MaxRemediationAttempts: DefaultMaxRemediationAttempts,
		}
	default:
		return Policy{
			Preset:                 PresetOff,
			RequiredSections:       slices.Clone(DefaultRequiredSections),
			MaxTitleLength:         DefaultMaxTitleLength,
			MaxChangedLines:        DefaultMaxChangedLines,
			MaxChangedFiles:        DefaultMaxChangedFiles,
			DraftExempt:            boolPtr(true),
			BlockAutoPush:          boolPtr(true),
			RequireOverride:        boolPtr(true),
			AutoRemediate:          boolPtr(true),
			MaxRemediationAttempts: DefaultMaxRemediationAttempts,
		}
	}
}

// Catalog returns all supported check-listable gates and built-in presets.
func Catalog() CatalogData {
	return CatalogData{
		Gates: []GateDescriptor{
			{
				ID:          GatePRContract,
				Name:        "PR contract enforced",
				Tier:        1,
				Category:    "structure",
				Description: "Requires an imperative title within the character limit and structured PR body sections (Problem, Change, Verification, Risk).",
			},
			{
				ID:          GateCleanWorktree,
				Name:        "Clean worktree",
				Tier:        1,
				Category:    "structure",
				Description: "Fails if uncommitted edits or stray untracked files are left behind outside .vesper-run/.",
			},
			{
				ID:          GateDiffBudget,
				Name:        "Diff size budget",
				Tier:        1,
				Category:    "structure",
				Description: "Caps changed lines and files (excluding generated/lock files) to prevent mega-PR sweeps.",
			},
			{
				ID:          GateTestPaired,
				Name:        "Test-paired code changes",
				Tier:        1,
				Category:    "structure",
				Description: "When production source files change, requires at least one test file addition or update.",
			},
			{
				ID:          GateNoSecretsAndPatterns,
				Name:        "No secrets or forbidden patterns",
				Tier:        1,
				Category:    "security",
				Description: "Scans added diff lines for embedded secrets, prompt-injection markers, and repo-defined forbidden regex rules.",
			},
			{
				ID:          GateBuild,
				Name:        "Build / typecheck passes",
				Tier:        2,
				Category:    "verification",
				Description: "Independently runs the repository's configured or inferred build/typecheck commands in a credential-free workspace.",
			},
			{
				ID:          GateLint,
				Name:        "Lint & format clean",
				Tier:        2,
				Category:    "verification",
				Description: "Independently runs the repository's configured or inferred lint and formatting checks.",
			},
			{
				ID:          GateTests,
				Name:        "Tests pass",
				Tier:        2,
				Category:    "verification",
				Description: "Independently runs the repository's configured or inferred test commands with VESPER_CHANGED_FILES.",
			},
			{
				ID:          GateCodegenSync,
				Name:        "Codegen & lockfiles in sync",
				Tier:        2,
				Category:    "verification",
				Description: "Runs the repository's generated-code sync check when relevant source files changed.",
			},
			{
				ID:          GateNoUnwiredExports,
				Name:        "No dead / unwired exports",
				Tier:        2,
				Category:    "verification",
				Description: "Uses Vesper's code-graph index (Go, Swift, TS, JS) to flag newly added exported symbols with zero non-test callers.",
			},
		},
		Presets: []PresetInfo{
			{
				ID:          PresetOff,
				Name:        "Off",
				Description: "No PR quality gates enforced; standard branch validation only.",
				Policy:      PresetPolicy(PresetOff),
			},
			{
				ID:          PresetFast,
				Name:        "Fast",
				Description: "Instant structural guardrails: PR contract, clean worktree, and secret/pattern scanning.",
				Policy:      PresetPolicy(PresetFast),
			},
			{
				ID:          PresetStandard,
				Name:        "Standard",
				Description: "Balanced default for daily engineering: structural gates, diff budget, test pairing, plus runner build, lint, and tests.",
				Policy:      PresetPolicy(PresetStandard),
			},
			{
				ID:          PresetStrict,
				Name:        "Strict",
				Description: "Maximum rigor: tighter 400-line / 12-file diff budget, all Tier 1 & Tier 2 checks including codegen sync and unwired export detection.",
				Policy:      PresetPolicy(PresetStrict),
			},
		},
	}
}

// UnmarshalJSON decodes a Policy JSON object. When a built-in preset (fast,
// standard, strict) is named alongside a partial subset of fields (for example
// `{"preset":"standard","codegen_sync":true}` or
// `{"preset":"strict","no_unwired_exports":false}`), it expands the preset
// first and overlays only the keys explicitly present in the JSON payload.
func (p *Policy) UnmarshalJSON(data []byte) error {
	trimmed := bytes.TrimSpace(data)
	if len(trimmed) == 0 || string(trimmed) == "null" {
		*p = Policy{}
		return nil
	}
	var probe struct {
		Preset string `json:"preset"`
	}
	if err := json.Unmarshal(trimmed, &probe); err != nil {
		return err
	}
	type rawPolicy Policy
	var base Policy
	switch strings.ToLower(strings.TrimSpace(probe.Preset)) {
	case PresetFast, PresetStandard, PresetStrict:
		base = PresetPolicy(probe.Preset)
	}
	rp := rawPolicy(base)
	if err := json.Unmarshal(trimmed, &rp); err != nil {
		return err
	}
	*p = Policy(rp)
	return nil
}

// ParsePolicy decodes a stored JSON policy, returning the default Off policy
// for empty or "{}" inputs.
func ParsePolicy(raw []byte) Policy {
	trimmed := strings.TrimSpace(string(raw))
	if trimmed == "" || trimmed == "{}" || trimmed == "null" {
		return PresetPolicy(PresetOff)
	}
	var p Policy
	if err := json.Unmarshal(raw, &p); err != nil {
		return PresetPolicy(PresetOff)
	}
	_ = p.Normalize()
	return p
}

// MarshalJSONBytes normalizes and marshals the policy cleanly for Postgres JSONB.
func (p Policy) MarshalJSONBytes() ([]byte, error) {
	copyP := p
	if err := copyP.Normalize(); err != nil {
		return nil, err
	}
	return json.Marshal(copyP)
}

// Normalize fills defaults, validates bounds, and reconciles Preset with the
// enabled checkboxes.
func (p *Policy) Normalize() error {
	p.RunMode = strings.ToLower(strings.TrimSpace(p.RunMode))
	if p.RunMode != "" && p.RunMode != RunModeAlways && p.RunMode != RunModeAsk {
		return apperr.Invalid("pr_gates.run_mode", "must be %s or %s", RunModeAlways, RunModeAsk)
	}
	preset := strings.ToLower(strings.TrimSpace(p.Preset))
	if preset == "" {
		if p.AnyEnabled() {
			preset = PresetCustom
		} else {
			preset = PresetOff
		}
	}
	if !slices.Contains(ValidPresets, preset) {
		return apperr.Invalid("pr_gates.preset", "must be one of %s", strings.Join(ValidPresets, ", "))
	}

	// If caller specified only a built-in preset name with no explicit toggles
	// enabled, expand the preset defaults cleanly.
	if preset != PresetOff && preset != PresetCustom && !p.AnyEnabled() {
		expanded := PresetPolicy(preset)
		if p.MaxTitleLength > 0 {
			expanded.MaxTitleLength = p.MaxTitleLength
		}
		if p.MaxChangedLines > 0 {
			expanded.MaxChangedLines = p.MaxChangedLines
		}
		if p.MaxChangedFiles > 0 {
			expanded.MaxChangedFiles = p.MaxChangedFiles
		}
		if len(p.RequiredSections) > 0 {
			expanded.RequiredSections = p.RequiredSections
		}
		if p.DraftExempt != nil {
			expanded.DraftExempt = p.DraftExempt
		}
		if p.BlockAutoPush != nil {
			expanded.BlockAutoPush = p.BlockAutoPush
		}
		if p.RequireOverride != nil {
			expanded.RequireOverride = p.RequireOverride
		}
		if p.AutoRemediate != nil {
			expanded.AutoRemediate = p.AutoRemediate
		}
		if p.MaxRemediationAttempts > 0 {
			expanded.MaxRemediationAttempts = p.MaxRemediationAttempts
		}
		expanded.RunMode = p.RunMode
		*p = expanded
	}
	if preset == PresetOff && !p.AnyEnabled() {
		*p = PresetPolicy(PresetOff)
		return nil
	}

	if p.MaxTitleLength == 0 {
		p.MaxTitleLength = DefaultMaxTitleLength
	}
	if p.MaxTitleLength < MinTitleLength || p.MaxTitleLength > MaxTitleLength {
		return apperr.Invalid("pr_gates.max_title_length", "must be between %d and %d", MinTitleLength, MaxTitleLength)
	}

	if p.MaxChangedLines == 0 {
		p.MaxChangedLines = DefaultMaxChangedLines
	}
	if p.MaxChangedLines < MinChangedLines || p.MaxChangedLines > MaxChangedLines {
		return apperr.Invalid("pr_gates.max_changed_lines", "must be between %d and %d", MinChangedLines, MaxChangedLines)
	}

	if p.MaxChangedFiles == 0 {
		p.MaxChangedFiles = DefaultMaxChangedFiles
	}
	if p.MaxChangedFiles < MinChangedFiles || p.MaxChangedFiles > MaxChangedFiles {
		return apperr.Invalid("pr_gates.max_changed_files", "must be between %d and %d", MinChangedFiles, MaxChangedFiles)
	}

	if p.MaxRemediationAttempts == 0 {
		p.MaxRemediationAttempts = DefaultMaxRemediationAttempts
	}
	if p.MaxRemediationAttempts < MinRemediationAttempts || p.MaxRemediationAttempts > MaxRemediationAttemptsLimit {
		return apperr.Invalid("pr_gates.max_remediation_attempts", "must be between %d and %d", MinRemediationAttempts, MaxRemediationAttemptsLimit)
	}

	if len(p.RequiredSections) == 0 {
		p.RequiredSections = slices.Clone(DefaultRequiredSections)
	} else {
		clean := make([]string, 0, len(p.RequiredSections))
		for _, sec := range p.RequiredSections {
			s := strings.TrimSpace(sec)
			if s == "" {
				continue
			}
			if len(s) > 60 {
				return apperr.Invalid("pr_gates.required_sections", "each section name must be at most 60 characters")
			}
			if !slices.ContainsFunc(clean, func(e string) bool { return strings.EqualFold(e, s) }) {
				clean = append(clean, s)
			}
		}
		if len(clean) > 12 {
			return apperr.Invalid("pr_gates.required_sections", "at most 12 required sections")
		}
		if len(clean) == 0 {
			clean = slices.Clone(DefaultRequiredSections)
		}
		p.RequiredSections = clean
	}

	if p.DraftExempt == nil {
		p.DraftExempt = boolPtr(true)
	}
	if p.BlockAutoPush == nil {
		p.BlockAutoPush = boolPtr(true)
	}
	if p.RequireOverride == nil {
		p.RequireOverride = boolPtr(true)
	}
	if p.AutoRemediate == nil {
		p.AutoRemediate = boolPtr(true)
	}

	// Recompute canonical preset so UI badges always reflect the actual checkboxes.
	p.Preset = p.detectedPreset()
	return nil
}

func (p Policy) detectedPreset() string {
	if !p.AnyEnabled() {
		return PresetOff
	}
	for _, name := range []string{PresetFast, PresetStandard, PresetStrict} {
		if p.sameCheckboxes(PresetPolicy(name)) {
			return name
		}
	}
	return PresetCustom
}

func (p Policy) sameCheckboxes(other Policy) bool {
	return p.PRContract == other.PRContract &&
		p.CleanWorktree == other.CleanWorktree &&
		p.DiffBudget == other.DiffBudget &&
		p.TestPaired == other.TestPaired &&
		p.NoSecretsAndPatterns == other.NoSecretsAndPatterns &&
		p.Build == other.Build &&
		p.Lint == other.Lint &&
		p.Tests == other.Tests &&
		p.CodegenSync == other.CodegenSync &&
		p.NoUnwiredExports == other.NoUnwiredExports &&
		(!p.PRContract || (p.MaxTitleLength == other.MaxTitleLength && slices.EqualFunc(p.RequiredSections, other.RequiredSections, func(a, b string) bool {
			return strings.EqualFold(strings.TrimSpace(a), strings.TrimSpace(b))
		}))) &&
		(!p.DiffBudget || (p.MaxChangedLines == other.MaxChangedLines && p.MaxChangedFiles == other.MaxChangedFiles)) &&
		(!(p.PRContract || p.DiffBudget || p.Tests) || p.IsDraftExempt() == other.IsDraftExempt()) &&
		p.BlocksAutoPush() == other.BlocksAutoPush() &&
		p.RequiresOverride() == other.RequiresOverride() &&
		p.AutoRemediates() == other.AutoRemediates() &&
		(!p.AutoRemediates() || p.EffectiveMaxRemediationAttempts() == other.EffectiveMaxRemediationAttempts())
}

// AnyEnabled reports whether at least one PR quality gate is turned on.
func (p Policy) AnyEnabled() bool {
	return p.EnabledCount() > 0
}

// EnabledCount returns how many of the 10 check-listable gates are enabled.
func (p Policy) EnabledCount() int {
	n := 0
	for _, on := range []bool{
		p.PRContract,
		p.CleanWorktree,
		p.DiffBudget,
		p.TestPaired,
		p.NoSecretsAndPatterns,
		p.Build,
		p.Lint,
		p.Tests,
		p.CodegenSync,
		p.NoUnwiredExports,
	} {
		if on {
			n++
		}
	}
	return n
}

// TotalGates is the total number of check-listable gates in the catalog.
func TotalGates() int { return 10 }

// IsDraftExempt reports whether draft PRs relax size/test gates.
func (p Policy) IsDraftExempt() bool {
	return p.DraftExempt == nil || *p.DraftExempt
}

// BlocksAutoPush reports whether failed gates block repository auto-push.
func (p Policy) BlocksAutoPush() bool {
	return p.BlockAutoPush == nil || *p.BlockAutoPush
}

// RequiresOverride reports whether approving a push with failed gates needs an explicit override.
func (p Policy) RequiresOverride() bool {
	return p.RequireOverride == nil || *p.RequireOverride
}

// AutoRemediates reports whether Vesper automatically queues a bounded
// follow-up turn for the persona to fix failed PR quality gates.
func (p Policy) AutoRemediates() bool {
	return p.AutoRemediate == nil || *p.AutoRemediate
}

// AsksBeforeRunning reports whether the persona asks the person before running
// its PR quality gates.
func (p Policy) AsksBeforeRunning() bool {
	return p.RunMode == RunModeAsk
}

// EffectiveMaxRemediationAttempts returns the configured bounded remediation
// attempt limit, defaulting to DefaultMaxRemediationAttempts.
func (p Policy) EffectiveMaxRemediationAttempts() int {
	if p.MaxRemediationAttempts <= 0 {
		return DefaultMaxRemediationAttempts
	}
	return p.MaxRemediationAttempts
}

// EnabledGateIDs returns enabled gate IDs in canonical execution order.
func (p Policy) EnabledGateIDs() []string {
	var ids []string
	add := func(on bool, id string) {
		if on {
			ids = append(ids, id)
		}
	}
	add(p.PRContract, GatePRContract)
	add(p.CleanWorktree, GateCleanWorktree)
	add(p.DiffBudget, GateDiffBudget)
	add(p.TestPaired, GateTestPaired)
	add(p.NoSecretsAndPatterns, GateNoSecretsAndPatterns)
	add(p.Build, GateBuild)
	add(p.Lint, GateLint)
	add(p.Tests, GateTests)
	add(p.CodegenSync, GateCodegenSync)
	add(p.NoUnwiredExports, GateNoUnwiredExports)
	return ids
}

// PromptMarkdown renders the active PR quality gates for injection into a
// coding turn's Repositories section.
func (p Policy) PromptMarkdown(personaName string, repoOverride *RepoConfig, gateStorage string) string {
	if !p.AnyEnabled() {
		return ""
	}
	var b strings.Builder
	who := strings.TrimSpace(personaName)
	if who == "" {
		who = "this persona"
	}
	fmt.Fprintf(&b, "\n### PR Quality Gates (%s — %s, %d/%d active)\n", who, p.Preset, p.EnabledCount(), TotalGates())
	b.WriteString("Vesper enforces these checked gates automatically on request_push and independently in a credential-free workspace when staging your branch. ")
	runVerb := "Run"
	if p.AsksBeforeRunning() {
		b.WriteString("**Ask first:** before running `run_pr_gates`, ask the person whether to run the gates or skip them for this push (a choices block), unless they already said which in this chat. If they choose to run them, ")
		runVerb = "run"
	}
	b.WriteString(runVerb + " `run_pr_gates` before `request_push`; if any gate fails, fix the root cause, commit, and re-run `run_pr_gates` until all checks pass before calling `request_push`. ")
	b.WriteString("**When the person tells you to skip the gates**, don't run `run_pr_gates`: call `request_push` with `skip_gates: true` and `skip_gates_reason` quoting what they said. Vesper then skips every gate except the secrets scan and the push always waits for their approval on the card. Never skip the gates unless the person asked:\n")
	if p.PRContract {
		secs := p.RequiredSections
		if len(secs) == 0 {
			secs = DefaultRequiredSections
		}
		maxTitle := p.MaxTitleLength
		if maxTitle <= 0 {
			maxTitle = DefaultMaxTitleLength
		}
		fmt.Fprintf(&b, "- **PR contract (synchronous on request_push):** Imperative title ≤ %d chars and body containing sections: %s.\n", maxTitle, strings.Join(secs, ", "))
	}
	if p.CleanWorktree {
		b.WriteString("- **Clean worktree:** Commit or remove all changes before calling request_push (no uncommitted edits or stray untracked files).\n")
	}
	if p.DiffBudget {
		maxL, maxF := p.MaxChangedLines, p.MaxChangedFiles
		if maxL <= 0 {
			maxL = DefaultMaxChangedLines
		}
		if maxF <= 0 {
			maxF = DefaultMaxChangedFiles
		}
		extra := ""
		if p.IsDraftExempt() {
			extra = " (draft PRs are exempt)"
		}
		fmt.Fprintf(&b, "- **Diff size budget:** Keep changes ≤ %d lines and ≤ %d files excluding generated/lock files%s.\n", maxL, maxF, extra)
	}
	if p.TestPaired {
		b.WriteString("- **Test-paired changes:** Production source changes must include matching test updates.\n")
	}
	if p.NoSecretsAndPatterns {
		b.WriteString("- **No secrets or forbidden diff patterns:** Added lines are scanned for credentials, injection tokens, and repo-specific deny rules.\n")
	}
	var t2 []string
	if p.Build {
		t2 = append(t2, "build/typecheck")
	}
	if p.Lint {
		t2 = append(t2, "lint/format")
	}
	if p.Tests {
		t2 = append(t2, "tests")
	}
	if p.CodegenSync {
		t2 = append(t2, "codegen sync")
	}
	if p.NoUnwiredExports {
		t2 = append(t2, "no dead/unwired exports")
	}
	if len(t2) > 0 {
		fmt.Fprintf(&b, "- **Independent runner checks:** %s (commands resolved from repo overrides → `.vesper/gates.yaml` on the base branch → auto-inference).\n", strings.Join(t2, ", "))
	}
	hasCommandGates := p.Build || p.Lint || p.Tests || p.CodegenSync
	var configuredCmdLines []string
	if repoOverride != nil {
		addCmdLine := func(enabled bool, label string, cmds []CommandSpec) {
			if !enabled || len(cmds) == 0 {
				return
			}
			formatted := make([]string, 0, len(cmds))
			for _, cmd := range cmds {
				if s := formatPromptCommandSpec(cmd); s != "" {
					formatted = append(formatted, s)
				}
			}
			if len(formatted) > 0 {
				configuredCmdLines = append(configuredCmdLines, fmt.Sprintf("  - %s: %s\n", label, strings.Join(formatted, "; ")))
			}
		}
		addCmdLine(p.Build, "build", repoOverride.Commands.Build)
		addCmdLine(p.Lint, "lint", repoOverride.Commands.Lint)
		addCmdLine(p.Tests, "tests", repoOverride.Commands.Tests)
		addCmdLine(p.CodegenSync, "codegen", repoOverride.Commands.Codegen)
	}
	if len(configuredCmdLines) > 0 {
		b.WriteString("- **Configured repo gate commands (already run by `run_pr_gates`):**\n")
		for _, line := range configuredCmdLines {
			b.WriteString(line)
		}
	}
	storage := NormalizeGateStorage(gateStorage)
	if hasCommandGates {
		hint := ""
		if storage != StorageInternal && len(configuredCmdLines) == 0 {
			hint = " (check `.vesper/gates.yaml` if present)"
		}
		fmt.Fprintf(&b, "- **Avoid duplicate runs:** While iterating, use `codegraph_blast_radius` (`suggested_test_commands`) and run only the narrowest affected tests for the exact code you changed. **Never** manually run full build, lint, test, or codegen suites (such as `go test ./...`, `make test-server`, `swift test` without `--filter`, or full `npm test`) when already covered by your active gates%s — commit cleanly and run `run_pr_gates` once before `request_push` (Tier 2 gates run in parallel across lanes, staging reuses passing clean-worktree gate results for the same commit, and remediation turns reuse passing commands whose `when_changed` inputs did not change).\n", hint)
		b.WriteString("- **Merge first, then gate:** Merge the target branch (`git merge origin/HEAD`) and make every other commit *before* `run_pr_gates`, and don't move HEAD after it passes. Staging reuses slow gate results only on the exact commit `run_pr_gates` verified, so a later merge or commit re-runs every gate (the push card shows why).\n")
		b.WriteString("- **Draft-first backup & ready promotion:** Pass `branch`, `title`, and `body` to `run_pr_gates` once committed. On auto-push repositories, Vesper backs up the committed branch as a draft PR before slow build/lint/test gates start (once fast secret/pattern checks pass) so no work is lost if checks fail or stall; once `run_pr_gates` passes, call `request_push` (`draft: false` unless the person asked for a draft) to mark the PR ready for review.\n")
	}
	switch storage {
	case StorageInternal:
		b.WriteString("- **Gate storage:** Internal in Vesper — do NOT create or commit `.vesper/gates.yaml` in this repository; propose updates via `propose_pr_gate_settings` (`repo_config`).\n")
	case StorageRepo:
		b.WriteString("- **Gate storage:** In-repo (`.vesper/gates.yaml`).\n")
	default:
		if repoOverride == nil || repoOverride.Empty() {
			b.WriteString("- **First-time gate setup:** Before creating `.vesper/gates.yaml` in a repo that doesn't already have one, ask the person whether to commit `.vesper/gates.yaml` in the repo or save it internally in Vesper (`propose_pr_gate_settings` with `gate_storage: \"internal\"` and `repo_config`, keeping the repo uncluttered).\n")
		}
	}
	if repoOverride != nil && !repoOverride.Empty() && (len(configuredCmdLines) == 0 || len(repoOverride.ForbiddenPatterns) > 0 || len(repoOverride.TestGlobs) > 0 || len(repoOverride.IgnoreGlobs) > 0) {
		b.WriteString("- This repository has custom Vesper gate command/pattern overrides configured.\n")
	}
	if p.BlocksAutoPush() {
		b.WriteString("- Failing any gate (or modifying `.vesper/gates.yaml`) blocks auto-push and requires explicit human approval.\n")
	}
	if p.AutoRemediates() {
		fmt.Fprintf(&b, "- **Automatic remediation:** If staging still catches a failed gate after `request_push`, Vesper automatically starts up to %d follow-up remediation turn(s) so you can fix the failure and re-submit (skipped if `.vesper/gates.yaml` was modified or gate storage policy was violated).\n", p.EffectiveMaxRemediationAttempts())
	}
	return b.String()
}

func formatPromptCommandSpec(cmd CommandSpec) string {
	run := compactPromptCommand(cmd.Run)
	if run == "" {
		return ""
	}
	var b strings.Builder
	b.WriteByte('`')
	b.WriteString(run)
	b.WriteByte('`')
	name := strings.TrimSpace(cmd.Name)
	if name != "" && name != run {
		fmt.Fprintf(&b, " (%s)", name)
	}
	if dir := strings.TrimSpace(cmd.Dir); dir != "" && dir != "." {
		fmt.Fprintf(&b, " [dir: %s]", dir)
	}
	return b.String()
}

func compactPromptCommand(raw string) string {
	const maxRunes = 100
	var first string
	multi := false
	for _, line := range strings.Split(raw, "\n") {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			continue
		}
		if first == "" {
			first = trimmed
		} else {
			multi = true
			break
		}
	}
	if first == "" {
		return ""
	}
	first = strings.ReplaceAll(first, "`", "'")
	if multi {
		first += " …"
	}
	runes := []rune(first)
	if len(runes) > maxRunes {
		first = strings.TrimSpace(string(runes[:maxRunes-1])) + "…"
	}
	return first
}
