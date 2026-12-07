package prgates

import (
	"fmt"
	"path"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/ingestguard"
)

// Gate statuses shared by DB JSONB receipts, API responses, and live run events.
const (
	StatusPending = "pending"
	StatusRunning = "running"
	StatusPassed  = "passed"
	StatusFailed  = "failed"
	StatusSkipped = "skipped"
)

// SubcommandResult tracks one sub-command inside a Tier 2 gate (for example
// Go server build, macOS Swift build, and iOS Simulator build inside "build").
type SubcommandResult struct {
	Name          string `json:"name"`
	Command       string `json:"command,omitempty"`
	Status        string `json:"status"`
	DurationMs    int64  `json:"duration_ms,omitempty"`
	ProgressLabel string `json:"progress_label,omitempty"`
	ProgressDone  int    `json:"progress_done,omitempty"`
	ProgressTotal int    `json:"progress_total,omitempty"`
	ActiveDetail  string `json:"active_detail,omitempty"`
}

// GateResult records the outcome of one check-listable gate.
type GateResult struct {
	ID             string             `json:"id"`
	Name           string             `json:"name"`
	Tier           int                `json:"tier"`
	Category       string             `json:"category"`
	Status         string             `json:"status"`
	Summary        string             `json:"summary,omitempty"`
	Detail         string             `json:"detail,omitempty"`
	Command        string             `json:"command,omitempty"`
	Source         string             `json:"source,omitempty"`
	DurationMs     int64              `json:"duration_ms,omitempty"`
	Blocking       bool               `json:"blocking"`
	StartedAt      *time.Time         `json:"started_at,omitempty"`
	LastOutputAt   *time.Time         `json:"last_output_at,omitempty"`
	ProgressLabel  string             `json:"progress_label,omitempty"`
	ProgressDone   int                `json:"progress_done,omitempty"`
	ProgressTotal  int                `json:"progress_total,omitempty"`
	ActiveDetail   string             `json:"active_detail,omitempty"`
	TailLines      []string           `json:"tail_lines,omitempty"`
	TailTotalLines int                `json:"tail_total_lines,omitempty"`
	Reused         bool               `json:"reused,omitempty"`
	Subcommands    []SubcommandResult `json:"subcommands,omitempty"`
}

// Report is the full live progress snapshot and final verification receipt for
// a PR quality gate evaluation.
type Report struct {
	Status                 string       `json:"status"`
	Preset                 string       `json:"preset,omitempty"`
	PersonaName            string       `json:"persona_name,omitempty"`
	Repository             string       `json:"repository,omitempty"`
	Branch                 string       `json:"branch,omitempty"`
	ConfigSource           string       `json:"config_source,omitempty"`
	ConfigModified         bool         `json:"config_modified,omitempty"`
	DraftPRURL             string       `json:"draft_pr_url,omitempty"`
	DraftPRNumber          int          `json:"draft_pr_number,omitempty"`
	StartedAt              *time.Time   `json:"started_at,omitempty"`
	FinishedAt             *time.Time   `json:"finished_at,omitempty"`
	DurationMs             int64        `json:"duration_ms,omitempty"`
	PassedCount            int          `json:"passed_count"`
	FailedCount            int          `json:"failed_count"`
	SkippedCount           int          `json:"skipped_count"`
	RunningCount           int          `json:"running_count"`
	TotalCount             int          `json:"total_count"`
	BlockAutoPush          bool         `json:"block_auto_push"`
	RequireOverride        bool         `json:"require_override"`
	RemediationAttempt     int          `json:"remediation_attempt,omitempty"`
	MaxRemediationAttempts int          `json:"max_remediation_attempts,omitempty"`
	Checks                 []GateResult `json:"checks"`

	// GatesSkipped is set when the person asked to skip the gates for this
	// push; SkipReason quotes them. Such a report never auto-ships.
	GatesSkipped bool   `json:"gates_skipped,omitempty"`
	SkipReason   string `json:"skip_reason,omitempty"`

	// WorkflowsModified is set when the change touches .github/workflows/. A
	// branch carrying it runs those workflows on GitHub, so such a push never
	// auto-ships or backs up as a draft PR: it waits for the person's approval.
	WorkflowsModified bool `json:"workflows_modified,omitempty"`

	// HeadSHA is the commit these gates verified.
	HeadSHA string `json:"head_sha,omitempty"`
	// SelfCheck is the same turn's run_pr_gates pass on this branch, set on
	// staging reports so the push card can show both stages side by side.
	SelfCheck *SelfCheck `json:"self_check,omitempty"`
	// ReuseMissReason says why staging re-ran slow gates that SelfCheck had
	// already passed, so a full re-run is never silent.
	ReuseMissReason string `json:"reuse_miss_reason,omitempty"`
}

// SelfCheck summarizes an in-turn run_pr_gates pass for one branch.
type SelfCheck struct {
	HeadSHA     string          `json:"head_sha,omitempty"`
	Status      string          `json:"status"`
	PassedCount int             `json:"passed_count"`
	FailedCount int             `json:"failed_count"`
	TotalCount  int             `json:"total_count"`
	DurationMs  int64           `json:"duration_ms,omitempty"`
	FinishedAt  *time.Time      `json:"finished_at,omitempty"`
	Checks      []SelfCheckGate `json:"checks"`
}

// SelfCheckGate is one gate's outcome within a SelfCheck.
type SelfCheckGate struct {
	ID         string `json:"id"`
	Tier       int    `json:"tier"`
	Status     string `json:"status"`
	DurationMs int64  `json:"duration_ms,omitempty"`
}

// SummarizeSelfCheck condenses a finished run_pr_gates report.
func SummarizeSelfCheck(r Report) SelfCheck {
	out := SelfCheck{
		HeadSHA:     r.HeadSHA,
		Status:      r.Status,
		PassedCount: r.PassedCount,
		FailedCount: r.FailedCount,
		TotalCount:  r.TotalCount,
		DurationMs:  r.DurationMs,
		FinishedAt:  r.FinishedAt,
		Checks:      make([]SelfCheckGate, 0, len(r.Checks)),
	}
	for _, c := range r.Checks {
		out.Checks = append(out.Checks, SelfCheckGate{ID: c.ID, Tier: c.Tier, Status: c.Status, DurationMs: c.DurationMs})
	}
	return out
}

// PassedTier2 reports whether any slow (Tier 2) gate passed, i.e. whether
// staging had anything to reuse.
func (s *SelfCheck) PassedTier2() bool {
	if s == nil {
		return false
	}
	for _, g := range s.Checks {
		if g.Tier == 2 && g.Status == StatusPassed {
			return true
		}
	}
	return false
}

// Gate returns the self-check outcome for gate id.
func (s *SelfCheck) Gate(id string) (SelfCheckGate, bool) {
	if s == nil {
		return SelfCheckGate{}, false
	}
	for _, g := range s.Checks {
		if g.ID == id {
			return g, true
		}
	}
	return SelfCheckGate{}, false
}

// DiffFile is the minimal language-agnostic view of one changed file in a diff.
type DiffFile struct {
	Path      string
	Status    string // added, modified, deleted, renamed
	Additions int
	Deletions int
	Patch     string
}

// NewPendingReport builds an initial queued report listing all enabled gates in
// order so the UI can show the full checklist immediately while staging starts.
func NewPendingReport(p Policy, personaName, repo, branch string) Report {
	now := time.Now().UTC()
	byID := map[string]GateDescriptor{}
	for _, g := range Catalog().Gates {
		byID[g.ID] = g
	}
	ids := p.EnabledGateIDs()
	checks := make([]GateResult, 0, len(ids))
	for _, id := range ids {
		d := byID[id]
		checks = append(checks, GateResult{
			ID:       id,
			Name:     d.Name,
			Tier:     d.Tier,
			Category: d.Category,
			Status:   StatusPending,
			Blocking: true,
		})
	}
	status := StatusSkipped
	if len(checks) > 0 {
		status = StatusRunning
	}
	return Report{
		Status:          status,
		Preset:          p.Preset,
		PersonaName:     personaName,
		Repository:      repo,
		Branch:          branch,
		StartedAt:       &now,
		TotalCount:      len(checks),
		BlockAutoPush:   p.BlocksAutoPush(),
		RequireOverride: p.RequiresOverride(),
		Checks:          checks,
	}
}

// Recount refreshes summary counters and overall status from Checks.
func (r *Report) Recount(finished bool) {
	r.PassedCount, r.FailedCount, r.SkippedCount, r.RunningCount = 0, 0, 0, 0
	pending := 0
	for _, c := range r.Checks {
		switch c.Status {
		case StatusPassed:
			r.PassedCount++
		case StatusFailed:
			r.FailedCount++
		case StatusSkipped:
			r.SkippedCount++
		case StatusRunning:
			r.RunningCount++
		default:
			pending++
		}
	}
	r.TotalCount = len(r.Checks)
	if finished {
		now := time.Now().UTC()
		r.FinishedAt = &now
		if r.StartedAt != nil {
			r.DurationMs = max(0, now.Sub(*r.StartedAt).Milliseconds())
		}
		switch {
		case r.TotalCount == 0:
			r.Status = StatusSkipped
		case r.FailedCount > 0:
			r.Status = StatusFailed
		case r.GatesSkipped:
			r.Status = StatusSkipped
		default:
			r.Status = StatusPassed
		}
		return
	}
	if r.RunningCount > 0 || pending > 0 {
		r.Status = StatusRunning
	} else if r.FailedCount > 0 {
		r.Status = StatusFailed
	} else if r.TotalCount == 0 {
		r.Status = StatusSkipped
	} else {
		r.Status = StatusPassed
	}
}

// SetCheck updates the matching check entry in place (or appends it) and recounts.
func (r *Report) SetCheck(res GateResult) {
	for i := range r.Checks {
		if r.Checks[i].ID == res.ID {
			r.Checks[i] = res
			r.Recount(false)
			return
		}
	}
	r.Checks = append(r.Checks, res)
	r.Recount(false)
}

// CheckPRContract validates PR title length, non-empty imperative format, and
// presence of all required Markdown sections in the body.
func CheckPRContract(p Policy, title, body string, draft bool) GateResult {
	res := GateResult{
		ID:       GatePRContract,
		Name:     "PR contract enforced",
		Tier:     1,
		Category: "structure",
		Blocking: true,
	}
	title = strings.TrimSpace(title)
	maxTitle := p.MaxTitleLength
	if maxTitle <= 0 {
		maxTitle = DefaultMaxTitleLength
	}
	var problems []string
	titleRunes := len([]rune(title))
	if title == "" {
		problems = append(problems, "PR title is empty")
	} else if titleRunes > maxTitle {
		problems = append(problems, fmt.Sprintf("PR title is %d chars (limit %d)", titleRunes, maxTitle))
	}
	if strings.Contains(title, "\n") {
		problems = append(problems, "PR title must be a single line")
	}

	required := p.RequiredSections
	if len(required) == 0 {
		required = DefaultRequiredSections
	}
	var missing []string
	for _, sec := range required {
		if !bodyHasSection(body, sec) {
			missing = append(missing, sec)
		}
	}
	if len(missing) > 0 && !(draft && p.IsDraftExempt()) {
		problems = append(problems, "missing PR body sections: "+strings.Join(missing, ", "))
	}

	if len(problems) > 0 {
		res.Status = StatusFailed
		res.Summary = strings.Join(problems, "; ")
		res.Detail = fmt.Sprintf("Title (%d/%d chars): %q\nRequired sections: %s", titleRunes, maxTitle, title, strings.Join(required, ", "))
		return res
	}
	res.Status = StatusPassed
	if draft && p.IsDraftExempt() && len(missing) > 0 {
		res.Summary = fmt.Sprintf("Title %d/%d chars (draft exempt from body sections)", titleRunes, maxTitle)
	} else {
		res.Summary = fmt.Sprintf("Title %d/%d chars · %d/%d sections present", titleRunes, maxTitle, len(required), len(required))
	}
	return res
}

func bodyHasSection(body, section string) bool {
	target := strings.ToLower(strings.TrimSpace(section))
	if target == "" {
		return true
	}
	for _, rawLine := range strings.Split(body, "\n") {
		line := strings.TrimSpace(rawLine)
		if line == "" {
			continue
		}
		// Match Markdown headings (`## Problem`, `### Risk / rollout`), bold
		// labels (`**Problem:**`, `**Verification**`), or plain label lines (`Risk:`).
		trimmed := strings.TrimLeft(line, "#")
		trimmed = strings.TrimSpace(trimmed)
		trimmed = strings.Trim(trimmed, "*_` ")
		lower := strings.ToLower(trimmed)
		if lower == target ||
			strings.HasPrefix(lower, target+":") ||
			strings.HasPrefix(lower, target+"/") ||
			strings.HasPrefix(lower, target+" /") ||
			strings.HasPrefix(lower, target+" ") {
			// Require heading, bold prefix, or colon so a casual sentence word doesn't match.
			if strings.HasPrefix(line, "#") || strings.HasPrefix(line, "**") || strings.HasPrefix(line, "__") || strings.Contains(line, ":") {
				return true
			}
		}
	}
	return false
}

// CheckDiffBudget enforces line and file caps over non-ignored changed files.
func CheckDiffBudget(p Policy, cfg RepoConfig, files []DiffFile, draft bool) GateResult {
	res := GateResult{
		ID:       GateDiffBudget,
		Name:     "Diff size budget",
		Tier:     1,
		Category: "structure",
		Blocking: true,
	}
	ignore := mergeUniqueStrings(DefaultIgnoreGlobs, cfg.IgnoreGlobs)
	maxLines := p.MaxChangedLines
	if maxLines <= 0 {
		maxLines = DefaultMaxChangedLines
	}
	maxFiles := p.MaxChangedFiles
	if maxFiles <= 0 {
		maxFiles = DefaultMaxChangedFiles
	}

	countedFiles := 0
	countedLines := 0
	ignoredFiles := 0
	for _, f := range files {
		if MatchAnyGlob(ignore, f.Path) {
			ignoredFiles++
			continue
		}
		countedFiles++
		countedLines += f.Additions + f.Deletions
	}
	if draft && p.IsDraftExempt() {
		res.Status = StatusSkipped
		res.Summary = fmt.Sprintf("Draft PR exempt (%d lines across %d files)", countedLines, countedFiles)
		return res
	}
	var over []string
	if countedLines > maxLines {
		over = append(over, fmt.Sprintf("%d changed lines exceeds cap of %d", countedLines, maxLines))
	}
	if countedFiles > maxFiles {
		over = append(over, fmt.Sprintf("%d changed files exceeds cap of %d", countedFiles, maxFiles))
	}
	if len(over) > 0 {
		res.Status = StatusFailed
		res.Summary = strings.Join(over, "; ")
		res.Detail = fmt.Sprintf("Counted %d lines across %d files (%d generated/lock files excluded). Split into smaller PRs or open as draft.", countedLines, countedFiles, ignoredFiles)
		return res
	}
	res.Status = StatusPassed
	res.Summary = fmt.Sprintf("%d/%d lines · %d/%d files", countedLines, maxLines, countedFiles, maxFiles)
	return res
}

// CheckTestPaired requires at least one test file change whenever production
// source files change (excluding docs, configs, and generated/ignored files).
func CheckTestPaired(cfg RepoConfig, files []DiffFile) GateResult {
	res := GateResult{
		ID:       GateTestPaired,
		Name:     "Test-paired code changes",
		Tier:     1,
		Category: "structure",
		Blocking: true,
	}
	ignore := mergeUniqueStrings(DefaultIgnoreGlobs, cfg.IgnoreGlobs)
	testGlobs := mergeUniqueStrings(DefaultTestGlobs, cfg.TestGlobs)

	var prodFiles []string
	var testFiles []string
	for _, f := range files {
		if f.Status == "deleted" || MatchAnyGlob(ignore, f.Path) {
			continue
		}
		if MatchAnyGlob(testGlobs, f.Path) {
			testFiles = append(testFiles, f.Path)
			continue
		}
		if isProductionSourceFile(f.Path) {
			prodFiles = append(prodFiles, f.Path)
		}
	}
	if len(prodFiles) == 0 {
		res.Status = StatusSkipped
		res.Summary = "No production source files changed (docs/config only)"
		return res
	}
	if len(testFiles) == 0 {
		res.Status = StatusFailed
		res.Summary = fmt.Sprintf("%d production file(s) changed with 0 test files updated", len(prodFiles))
		shown := prodFiles
		if len(shown) > 8 {
			shown = shown[:8]
		}
		res.Detail = "Changed production files without tests:\n- " + strings.Join(shown, "\n- ")
		return res
	}
	res.Status = StatusPassed
	res.Summary = fmt.Sprintf("%d test file(s) paired with %d source file(s)", len(testFiles), len(prodFiles))
	return res
}

func isProductionSourceFile(relPath string) bool {
	ext := strings.ToLower(path.Ext(relPath))
	switch ext {
	case ".go", ".swift", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs",
		".py", ".rs", ".rb", ".java", ".kt", ".kts", ".cs", ".cpp", ".cc", ".c", ".h", ".hpp",
		".php", ".scala", ".ex", ".exs", ".zig", ".sql":
		return true
	default:
		return false
	}
}

// CheckSecretsAndPatterns scans added diff lines with ingestguard (secrets,
// bidi overrides, injection) and any repository-configured ForbiddenPatterns.
func CheckSecretsAndPatterns(cfg RepoConfig, files []DiffFile) GateResult {
	res := GateResult{
		ID:       GateNoSecretsAndPatterns,
		Name:     "No secrets or forbidden patterns",
		Tier:     1,
		Category: "security",
		Blocking: true,
	}

	type compiledRule struct {
		rule PatternRule
		re   *regexp.Regexp
	}
	var custom []compiledRule
	for _, r := range cfg.ForbiddenPatterns {
		re, err := regexp.Compile(r.Pattern)
		if err != nil {
			continue
		}
		custom = append(custom, compiledRule{rule: r, re: re})
	}

	var violations []string
	secretHits := 0
	patternHits := 0
	for _, f := range files {
		added := extractAddedLines(f.Patch)
		if len(added) == 0 {
			continue
		}
		// 1. Built-in secret / dangerous token scan on added lines.
		joined := strings.Join(added, "\n")
		scan := ingestguard.Scan(ingestguard.SurfacePack, joined)
		for _, finding := range scan.Findings {
			// Focus on secrets and invisible bidi tricks in code diffs so normal
			// prompt-template code doesn't trigger false prompt-injection hits.
			if finding.Category == "secret" || finding.Category == "obfuscation" {
				secretHits++
				violations = append(violations, fmt.Sprintf("%s: %s (%s)", f.Path, finding.Rule, finding.Snippet))
			}
		}

		// 2. Repo-configured forbidden regex patterns.
		for _, cr := range custom {
			if len(cr.rule.Paths) > 0 && !MatchAnyGlob(cr.rule.Paths, f.Path) {
				continue
			}
			if len(cr.rule.ExcludePaths) > 0 && MatchAnyGlob(cr.rule.ExcludePaths, f.Path) {
				continue
			}
			for _, line := range added {
				if cr.re.MatchString(line) {
					patternHits++
					msg := cr.rule.Message
					if msg == "" {
						msg = cr.rule.Name
					}
					snippet := strings.TrimSpace(line)
					if len(snippet) > 100 {
						snippet = snippet[:97] + "..."
					}
					violations = append(violations, fmt.Sprintf("%s [%s]: %s — `%s`", f.Path, cr.rule.ID, msg, snippet))
					break // one hit per rule per file keeps details readable
				}
			}
		}
	}

	if len(violations) > 0 {
		res.Status = StatusFailed
		res.Summary = fmt.Sprintf("%d secret hit(s), %d forbidden pattern hit(s)", secretHits, patternHits)
		if len(violations) > 12 {
			violations = append(violations[:12], fmt.Sprintf("... and %d more", len(violations)-12))
		}
		res.Detail = strings.Join(violations, "\n")
		return res
	}
	res.Status = StatusPassed
	if len(custom) > 0 {
		res.Summary = fmt.Sprintf("0 secrets · 0 matches across %d repo pattern rule(s)", len(custom))
	} else {
		res.Summary = "0 secrets or forbidden patterns in added lines"
	}
	return res
}

func extractAddedLines(patch string) []string {
	var out []string
	for _, line := range strings.Split(patch, "\n") {
		if strings.HasPrefix(line, "+++") || !strings.HasPrefix(line, "+") {
			continue
		}
		out = append(out, strings.TrimPrefix(line, "+"))
	}
	return out
}

// CheckUnwiredExports inspects newly added or changed supported source files in
// idx (Go, Swift, TS, JS) and flags exported functions/types/methods that have
// zero non-test references anywhere in the repository.
func CheckUnwiredExports(idx *codegraph.Index, cfg RepoConfig, files []DiffFile) GateResult {
	res := GateResult{
		ID:       GateNoUnwiredExports,
		Name:     "No dead / unwired exports",
		Tier:     2,
		Category: "verification",
		Blocking: true,
	}
	if idx == nil {
		res.Status = StatusSkipped
		res.Summary = "Code-graph index unavailable for this repository"
		return res
	}
	ignore := mergeUniqueStrings(DefaultIgnoreGlobs, cfg.IgnoreGlobs)
	testGlobs := mergeUniqueStrings(DefaultTestGlobs, cfg.TestGlobs)

	var candidatePaths []string
	addedByPath := map[string]map[int]bool{} // nil entry means brand-new file (check all exports)
	for _, f := range files {
		if f.Status == "deleted" || MatchAnyGlob(ignore, f.Path) || MatchAnyGlob(testGlobs, f.Path) {
			continue
		}
		norm := strings.TrimPrefix(filepath.ToSlash(f.Path), "./")
		if !codegraph.SupportedFile(norm) {
			continue
		}
		if f.Status == "added" {
			candidatePaths = append(candidatePaths, norm)
			addedByPath[norm] = nil
		} else if added := extractAddedLineNumbers(f.Patch); len(added) > 0 {
			candidatePaths = append(candidatePaths, norm)
			addedByPath[norm] = added
		}
	}
	if len(candidatePaths) == 0 {
		res.Status = StatusSkipped
		res.Summary = "No Go/Swift/TS/JS production files changed"
		return res
	}

	var unwired []string
	checked := 0
	for _, p := range candidatePaths {
		addedLines := addedByPath[p]
		syms := idx.QuerySymbols(codegraph.SymbolsQuery{
			PathPrefix:   p,
			ExportedOnly: true,
			Limit:        200,
		})
		for _, sym := range syms.Symbols {
			if sym.File != p || !shouldCheckExportWired(sym) || (addedLines != nil && !addedLines[sym.Line]) {
				continue
			}
			checked++
			callers := idx.QueryCallers(codegraph.CallersQuery{
				Symbol:    sym.Name,
				Container: sym.Container,
				Limit:     60,
			})
			hasProdCaller := false
			for _, ref := range callers.References {
				if ref.File == sym.File && ref.Line == sym.Line {
					continue
				}
				if MatchAnyGlob(testGlobs, ref.File) {
					continue
				}
				hasProdCaller = true
				break
			}
			if !hasProdCaller {
				qual := sym.Name
				if sym.Container != "" {
					qual = sym.Container + "." + sym.Name
				}
				unwired = append(unwired, fmt.Sprintf("%s:%d (%s %s)", sym.File, sym.Line, sym.Kind, qual))
			}
		}
	}
	if checked == 0 {
		res.Status = StatusPassed
		res.Summary = "No new exported functions/services to verify"
		return res
	}
	if len(unwired) > 0 {
		res.Status = StatusFailed
		res.Summary = fmt.Sprintf("%d exported symbol(s) have 0 production callers", len(unwired))
		if len(unwired) > 12 {
			unwired = append(unwired[:12], fmt.Sprintf("... and %d more", len(unwired)-12))
		}
		res.Detail = "Unwired exports (referenced only by tests or nowhere):\n- " + strings.Join(unwired, "\n- ")
		return res
	}
	res.Status = StatusPassed
	res.Summary = fmt.Sprintf("All %d exported symbol(s) in changed files are wired in production code", checked)
	return res
}

var hunkHeaderNewStartRe = regexp.MustCompile(`^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@`)

func extractAddedLineNumbers(patch string) map[int]bool {
	added := map[int]bool{}
	curLine := 0
	for _, line := range strings.Split(patch, "\n") {
		if m := hunkHeaderNewStartRe.FindStringSubmatch(line); len(m) == 2 {
			curLine, _ = strconv.Atoi(m[1])
			continue
		}
		if curLine <= 0 {
			continue
		}
		switch {
		case strings.HasPrefix(line, "+++") || strings.HasPrefix(line, "---"):
			curLine = 0
		case strings.HasPrefix(line, "+"):
			added[curLine] = true
			curLine++
		case strings.HasPrefix(line, " "):
			curLine++
		}
	}
	return added
}

func shouldCheckExportWired(sym codegraph.Symbol) bool {
	// Focus on exported functions and methods on services/handlers (not constants,
	// vars, data-transfer structs, interfaces, or entrypoints) to avoid noisy
	// false positives on DTOs and OpenAPI structs.
	if sym.Kind != codegraph.KindFunc && sym.Kind != codegraph.KindMethod {
		return false
	}
	name := sym.Name
	switch name {
	case "main", "init", "Error", "String", "MarshalJSON", "UnmarshalJSON", "ServeHTTP", "body":
		return false
	}
	if strings.HasPrefix(name, "Test") || strings.HasPrefix(name, "Benchmark") || strings.HasPrefix(name, "Example") || strings.HasPrefix(name, "Fuzz") {
		return false
	}
	// Methods on Server/HTTP handlers that satisfy generated OpenAPI StrictServerInterface
	// are dispatched by generated routers rather than direct call sites.
	if sym.Kind == codegraph.KindMethod && (sym.Container == "Server" || strings.HasSuffix(sym.Container, "View")) {
		return false
	}
	return true
}

// MatchChangedCommands filters a category's CommandSpecs to those whose
// WhenChanged globs match at least one changed file (or those with empty
// WhenChanged, which always run).
func MatchChangedCommands(cmds []CommandSpec, changedPaths []string) []CommandSpec {
	var out []CommandSpec
	for _, cmd := range cmds {
		if len(cmd.WhenChanged) == 0 {
			out = append(out, cmd)
			continue
		}
		matched := false
		for _, p := range changedPaths {
			if MatchAnyGlob(cmd.WhenChanged, p) {
				matched = true
				break
			}
		}
		if matched {
			out = append(out, cmd)
		}
	}
	return out
}

// DiffModifiesGatesConfig reports whether any changed path touches .vesper/gates.yaml/.yml.
func DiffModifiesGatesConfig(paths []string) bool {
	for _, p := range paths {
		norm := strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(p)), "./")
		if norm == ".vesper/gates.yaml" || norm == ".vesper/gates.yml" {
			return true
		}
	}
	return false
}

// DiffModifiesWorkflows reports whether any changed path is a GitHub Actions
// workflow (under .github/workflows/).
func DiffModifiesWorkflows(paths []string) bool {
	for _, p := range paths {
		norm := strings.TrimPrefix(filepath.ToSlash(strings.TrimSpace(p)), "./")
		if strings.HasPrefix(norm, ".github/workflows/") {
			return true
		}
	}
	return false
}

// ValidateYAMLPreviewResult is returned by validate_gates_yaml MCP tool.
type ValidateYAMLPreviewResult struct {
	Valid             bool                `json:"valid"`
	Error             string              `json:"error,omitempty"`
	NormalizedYAML    string              `json:"normalized_yaml,omitempty"`
	MatchedCommands   map[string][]string `json:"matched_commands,omitempty"`
	PatternViolations []string            `json:"pattern_violations,omitempty"`
}

// ValidateYAMLWithSamples parses and validates a candidate .vesper/gates.yaml,
// optionally dry-running its when_changed filters and forbidden_patterns against
// sample paths and diff lines.
func ValidateYAMLWithSamples(rawYAML string, samplePaths []string, sampleAddedLines []string) ValidateYAMLPreviewResult {
	cfg, err := ParseYAML([]byte(rawYAML))
	if err != nil {
		return ValidateYAMLPreviewResult{Valid: false, Error: err.Error()}
	}
	out := ValidateYAMLPreviewResult{Valid: true}
	if b, merr := cfg.MarshalYAML(); merr == nil {
		out.NormalizedYAML = string(b)
	}
	if len(samplePaths) > 0 {
		out.MatchedCommands = map[string][]string{}
		for cat, cmds := range map[string][]CommandSpec{
			GateBuild:       cfg.Commands.Build,
			GateLint:        cfg.Commands.Lint,
			GateTests:       cfg.Commands.Tests,
			GateCodegenSync: cfg.Commands.Codegen,
		} {
			matched := MatchChangedCommands(cmds, samplePaths)
			names := make([]string, 0, len(matched))
			for _, m := range matched {
				names = append(names, m.Name+": "+m.Run)
			}
			if len(names) > 0 {
				out.MatchedCommands[cat] = names
			}
		}
	}
	if len(sampleAddedLines) > 0 {
		var patchLines []string
		for _, l := range sampleAddedLines {
			patchLines = append(patchLines, "+"+l)
		}
		patch := strings.Join(patchLines, "\n")
		targetPaths := samplePaths
		if len(targetPaths) == 0 {
			targetPaths = []string{"sample.go"}
		}
		sampleFiles := make([]DiffFile, 0, len(targetPaths))
		for _, tp := range targetPaths {
			sampleFiles = append(sampleFiles, DiffFile{
				Path:  tp,
				Patch: patch,
			})
		}
		res := CheckSecretsAndPatterns(cfg, sampleFiles)
		if res.Status == StatusFailed && res.Detail != "" {
			out.PatternViolations = strings.Split(res.Detail, "\n")
		}
	}
	return out
}

// ParseUnifiedDiff converts a raw `git diff -p` + numstat output into DiffFiles
// for in-turn workspace evaluation.
func ParseUnifiedDiff(rawPatch string) []DiffFile {
	var files []DiffFile
	var cur *DiffFile
	var buf strings.Builder
	flush := func() {
		if cur == nil {
			return
		}
		cur.Patch = buf.String()
		files = append(files, *cur)
		cur = nil
		buf.Reset()
	}
	for _, line := range strings.Split(rawPatch, "\n") {
		if strings.HasPrefix(line, "diff --git ") {
			flush()
			parts := strings.Fields(line)
			p := ""
			if len(parts) >= 4 {
				p = strings.TrimPrefix(parts[3], "b/")
			}
			cur = &DiffFile{Path: p, Status: "modified"}
			continue
		}
		if cur == nil {
			continue
		}
		switch {
		case strings.HasPrefix(line, "new file mode"):
			cur.Status = "added"
		case strings.HasPrefix(line, "deleted file mode"):
			cur.Status = "deleted"
		case strings.HasPrefix(line, "rename to "):
			cur.Status = "renamed"
			cur.Path = strings.TrimSpace(strings.TrimPrefix(line, "rename to "))
		case strings.HasPrefix(line, "+++ b/"):
			cur.Path = strings.TrimSpace(strings.TrimPrefix(line, "+++ b/"))
		case strings.HasPrefix(line, "+") && !strings.HasPrefix(line, "+++"):
			cur.Additions++
		case strings.HasPrefix(line, "-") && !strings.HasPrefix(line, "---"):
			cur.Deletions++
		}
		buf.WriteString(line)
		buf.WriteByte('\n')
	}
	flush()
	return files
}

// ClipTail keeps the last maxBytes of command output for concise receipts.
func ClipTail(s string, maxBytes int) string {
	s = strings.TrimSpace(s)
	if maxBytes <= 0 || len(s) <= maxBytes {
		return s
	}
	return "…\n" + strings.TrimSpace(s[len(s)-maxBytes:])
}
