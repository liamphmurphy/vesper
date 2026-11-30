package githubpr

import (
	"context"
	"encoding/json"
	"fmt"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
)

// DefaultPreReviewAngles are the 4 parallel review perspectives.
var DefaultPreReviewAngles = []string{"correctness", "security", "migrations_perf", "tests"}

// PreReviewFinding is one line-pinned finding produced by an angle analyzer.
type PreReviewFinding struct {
	Path     string `json:"path"`
	Line     int    `json:"line"`
	Side     string `json:"side"`
	Angle    string `json:"angle"`
	Severity string `json:"severity"` // blocker | warning | suggestion | nit
	Title    string `json:"title"`
	Body     string `json:"body"`
}

// PreReviewResult is returned by RunParallelPreReview.
type PreReviewResult struct {
	Run      PreReviewRunRecord      `json:"run"`
	Review   PRReviewRecord          `json:"review"`
	Findings []PreReviewFinding      `json:"findings"`
	Comments []PRReviewCommentRecord `json:"comments"`
}

type diffAddedLine struct {
	Line    int
	Content string
}

type parsedFileDiff struct {
	File       PRFile
	AddedLines []diffAddedLine
	FirstLine  int
}

var hunkHeaderRe = regexp.MustCompile(`^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@`)

func parseAddedLines(patch string) []diffAddedLine {
	if strings.TrimSpace(patch) == "" {
		return nil
	}
	lines := strings.Split(patch, "\n")
	var out []diffAddedLine
	rightLine := 0
	inHunk := false
	for _, raw := range lines {
		if m := hunkHeaderRe.FindStringSubmatch(raw); m != nil {
			n, err := strconv.Atoi(m[1])
			if err == nil {
				rightLine = n
				inHunk = true
			}
			continue
		}
		if !inHunk {
			continue
		}
		switch {
		case strings.HasPrefix(raw, "+") && !strings.HasPrefix(raw, "+++"):
			out = append(out, diffAddedLine{
				Line:    rightLine,
				Content: raw[1:],
			})
			rightLine++
		case strings.HasPrefix(raw, "-") && !strings.HasPrefix(raw, "---"):
			// Removed line: right-side line number does not advance.
		case strings.HasPrefix(raw, `\`):
			// "\ No newline at end of file"
		default:
			// Context line: right-side line number advances.
			rightLine++
		}
	}
	return out
}

func normalizePreReviewAngles(angles []string) []string {
	if len(angles) == 0 {
		return slices.Clone(DefaultPreReviewAngles)
	}
	allowed := map[string]bool{
		"correctness":     true,
		"security":        true,
		"migrations_perf": true,
		"tests":           true,
	}
	seen := map[string]bool{}
	var out []string
	for _, a := range angles {
		a = strings.ToLower(strings.TrimSpace(a))
		if allowed[a] && !seen[a] {
			seen[a] = true
			out = append(out, a)
		}
	}
	if len(out) == 0 {
		return slices.Clone(DefaultPreReviewAngles)
	}
	return out
}

// RunParallelPreReview runs up to 4 focused static/heuristic analyzers concurrently
// against a PR's unified diff, persists the run in pr_prereview_runs, and pins
// deduplicated findings onto the PR's active draft review as ai_prereview suggestions.
func RunParallelPreReview(
	ctx context.Context,
	st *WorkbenchStore,
	ws, user uuid.UUID,
	detail PRDetail,
	angles []string,
) (PreReviewResult, error) {
	selectedAngles := normalizePreReviewAngles(angles)

	parsed := make([]parsedFileDiff, 0, len(detail.Files))
	for _, f := range detail.Files {
		added := parseAddedLines(f.Patch)
		firstLine := 1
		if len(added) > 0 {
			firstLine = added[0].Line
		}
		parsed = append(parsed, parsedFileDiff{
			File:       f,
			AddedLines: added,
			FirstLine:  firstLine,
		})
	}

	// Run selected angles concurrently with per-angle timeout.
	type angleOut struct {
		angle    string
		findings []PreReviewFinding
	}
	results := make([]angleOut, len(selectedAngles))
	var wg sync.WaitGroup
	for i, angle := range selectedAngles {
		wg.Add(1)
		go func(idx int, a string) {
			defer wg.Done()
			actx, cancel := context.WithTimeout(ctx, 5*time.Second)
			defer cancel()
			if actx.Err() != nil {
				return
			}
			var fs []PreReviewFinding
			switch a {
			case "correctness":
				fs = analyzeCorrectness(parsed)
			case "security":
				fs = analyzeSecurity(parsed)
			case "migrations_perf":
				fs = analyzeMigrationsPerf(parsed)
			case "tests":
				fs = analyzeTests(parsed)
			}
			results[idx] = angleOut{angle: a, findings: fs}
		}(i, angle)
	}
	wg.Wait()

	// Deduplicate findings preserving deterministic angle order.
	seen := map[string]bool{}
	findings := make([]PreReviewFinding, 0)
	for _, r := range results {
		for _, f := range r.findings {
			if f.Line < 1 {
				f.Line = 1
			}
			if f.Side == "" {
				f.Side = "RIGHT"
			}
			key := fmt.Sprintf("%s:%d:%s:%s", f.Path, f.Line, f.Angle, f.Title)
			if seen[key] {
				continue
			}
			seen[key] = true
			findings = append(findings, f)
		}
	}

	summaryMD := formatPreReviewSummary(detail, selectedAngles, findings)

	// Ensure active draft review exists.
	draft, err := st.UpsertDraftReview(ctx, ws, user, DraftReviewInput{
		RepoOwner:  detail.Owner,
		RepoName:   detail.Repo,
		PRNumber:   detail.Number,
		PRURL:      detail.URL,
		Title:      detail.Title,
		HeadSHA:    detail.HeadSHA,
		BaseSHA:    detail.BaseSHA,
		DraftEvent: "COMMENT",
	})
	if err != nil {
		return PreReviewResult{}, err
	}

	// Load existing comments on the draft so re-running pre-review doesn't duplicate suggestions.
	_, existingComments, err := st.GetReview(ctx, ws, user, draft.ID)
	if err != nil {
		return PreReviewResult{}, err
	}
	existingKey := map[string]bool{}
	for _, c := range existingComments {
		existingKey[fmt.Sprintf("%s:%d:%s:%s", c.Path, c.Line, c.Angle, c.Body)] = true
	}

	pinned := make([]PRReviewCommentRecord, 0, len(findings))
	for _, f := range findings {
		body := fmt.Sprintf("**[%s · %s] %s**\n\n%s", f.Angle, f.Severity, f.Title, f.Body)
		if existingKey[fmt.Sprintf("%s:%d:%s:%s", f.Path, f.Line, f.Angle, body)] {
			continue
		}
		rec, err := st.AddComment(ctx, ws, user, draft.ID, AddCommentInput{
			Path:     f.Path,
			Line:     f.Line,
			Side:     f.Side,
			Body:     body,
			Source:   "ai_prereview",
			Angle:    f.Angle,
			Severity: f.Severity,
			Status:   "suggested",
		})
		if err != nil {
			return PreReviewResult{}, err
		}
		pinned = append(pinned, rec)
	}

	anglesJSON, _ := json.Marshal(selectedAngles)
	runRow := st.Pool.QueryRow(ctx, `
		INSERT INTO pr_prereview_runs (
			workspace_id, user_id, review_id, repo_owner, repo_name, pr_number,
			head_sha, status, angles_json, summary_md, findings_count, finished_at
		) VALUES ($1, $2, $3, $4, $5, $6, $7, 'completed', $8, $9, $10, now())
		RETURNING `+preReviewCols,
		ws, user, draft.ID, detail.Owner, detail.Repo, detail.Number,
		detail.HeadSHA, anglesJSON, summaryMD, len(findings))
	runRec, err := scanPreReviewRun(runRow)
	if err != nil {
		return PreReviewResult{}, err
	}

	return PreReviewResult{
		Run:      runRec,
		Review:   draft,
		Findings: findings,
		Comments: pinned,
	}, nil
}

// --- Angle 1: Correctness ---

var (
	goIgnoredErrRe     = regexp.MustCompile(`^\s*(?:_\s*=\s*|[^=]+,\s*_\s*=\s*).*\(`)
	goShadowErrRe      = regexp.MustCompile(`^\s+if\s+.*,\s*err\s*:=\s*`)
	goBgCtxRe          = regexp.MustCompile(`\bcontext\.(?:Background|TODO)\(\)`)
	swiftForceUnwrapRe = regexp.MustCompile(`\btry!\s|\bas!\s|[A-Za-z0-9_\)\]]!\s*(?:\.|,|\)|$|;)`)
	todoMarkerRe       = regexp.MustCompile(`(?i)\b(?:TODO|FIXME|XXX|HACK)\b`)
)

func analyzeCorrectness(files []parsedFileDiff) []PreReviewFinding {
	var out []PreReviewFinding
	for _, pf := range files {
		path := pf.File.Filename
		ext := strings.ToLower(filepath.Ext(path))
		isTest := isTestFile(path)
		hasCtxParam := false
		for _, l := range pf.AddedLines {
			if strings.Contains(l.Content, "ctx context.Context") {
				hasCtxParam = true
			}
		}

		for _, l := range pf.AddedLines {
			trimmed := strings.TrimSpace(l.Content)
			if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "*") {
				if todoMarkerRe.MatchString(trimmed) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "correctness",
						Severity: "nit",
						Title:    "Unresolved TODO/FIXME marker",
						Body:     "This added line leaves a TODO/FIXME marker. Confirm whether this should be resolved before merge or tracked in a follow-up issue.",
					})
				}
				continue
			}

			if ext == ".go" && !isTest {
				if goIgnoredErrRe.MatchString(l.Content) && !strings.Contains(trimmed, "fmt.Fprint") && !strings.Contains(trimmed, "w.Write") {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "correctness",
						Severity: "warning",
						Title:    "Unchecked error return value",
						Body:     "An error or return value is explicitly discarded with `_`. Verify whether failure here should be logged or propagated.",
					})
				}
				if goShadowErrRe.MatchString(l.Content) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "correctness",
						Severity: "suggestion",
						Title:    "Potential shadowed err variable",
						Body:     "Short variable declaration inside an `if` header may shadow an outer `err` variable. Ensure the inner error is handled and not silently lost.",
					})
				}
				if hasCtxParam && goBgCtxRe.MatchString(l.Content) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "correctness",
						Severity: "warning",
						Title:    "Request context bypassed with context.Background/TODO",
						Body:     "This file accepts a `ctx context.Context`, but this call uses `context.Background()` or `context.TODO()`, ignoring caller cancellation and deadlines.",
					})
				}
			}

			if ext == ".swift" && !isTest {
				if swiftForceUnwrapRe.MatchString(trimmed) && !strings.Contains(trimmed, "!=") {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "correctness",
						Severity: "warning",
						Title:    "Swift force unwrap / try!",
						Body:     "Force unwrapping (`!`, `as!`, or `try!`) will crash at runtime if nil or throwing. Prefer `guard let`, `if let`, or typed error handling.",
					})
				}
			}
		}
	}
	return out
}

// --- Angle 2: Security ---

var (
	sqlSprintfRe       = regexp.MustCompile(`(?i)fmt\.Sprintf\s*\([^)]*\b(?:SELECT|INSERT|UPDATE|DELETE)\b`)
	sqlConcatRe        = regexp.MustCompile(`(?i)["'` + "`" + `]\s*(?:SELECT|INSERT|UPDATE|DELETE)\b[^"'` + "`" + `]*["'` + "`" + `]\s*\+`)
	hardcodedSecretRe  = regexp.MustCompile(`(?i)(?:password|passwd|secret|api_?key|access_?token|private_?key)\s*[:=]\s*["'][^"']{8,}["']|ghp_[A-Za-z0-9]{20,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|BEGIN (?:RSA |EC )?PRIVATE KEY`)
	shellExecRe        = regexp.MustCompile(`exec\.Command(?:Context)?\s*\([^)]*["'](?:sh|bash|zsh)["']\s*,\s*["']-c["']`)
	unsafeHTMLRe       = regexp.MustCompile(`template\.HTML\s*\(|dangerouslySetInnerHTML|\.innerHTML\s*=|\beval\s*\(`)
	insecureTLSRe      = regexp.MustCompile(`InsecureSkipVerify\s*:\s*true`)
	unvalidatedHTTPGet = regexp.MustCompile(`\bhttp\.(?:Get|Post|Head)\s*\(\s*[a-zA-Z_]`)
)

func analyzeSecurity(files []parsedFileDiff) []PreReviewFinding {
	var out []PreReviewFinding
	for _, pf := range files {
		path := pf.File.Filename
		if isTestFile(path) {
			continue
		}
		for _, l := range pf.AddedLines {
			trimmed := strings.TrimSpace(l.Content)
			if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "#") {
				continue
			}
			if sqlSprintfRe.MatchString(trimmed) || sqlConcatRe.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "blocker",
					Title:    "Potential SQL injection via string formatting",
					Body:     "SQL appears to be constructed with string formatting or concatenation. Use parameterized placeholders (`$1`, `$2`, …) instead.",
				})
			}
			if hardcodedSecretRe.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "blocker",
					Title:    "Possible hardcoded credential or secret",
					Body:     "This line looks like a hardcoded secret, password, or token. Load credentials from Vesper's secret store or environment instead.",
				})
			}
			if shellExecRe.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "blocker",
					Title:    "Shell command invocation (`sh -c`)",
					Body:     "Invoking a shell with `-c` risks command injection if any interpolated input is untrusted. Pass the binary and argument slice directly to `exec.CommandContext`.",
				})
			}
			if unsafeHTMLRe.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "warning",
					Title:    "Unsafe HTML or dynamic evaluation sink",
					Body:     "Direct HTML injection or `eval` can lead to XSS. Ensure content is strictly sanitized or rendered through escaped templates.",
				})
			}
			if insecureTLSRe.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "blocker",
					Title:    "TLS certificate verification disabled",
					Body:     "`InsecureSkipVerify: true` disables TLS verification and exposes traffic to MITM attacks.",
				})
			}
			if unvalidatedHTTPGet.MatchString(trimmed) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "security",
					Severity: "warning",
					Title:    "Outbound HTTP request using default client / dynamic URL",
					Body:     "Ensure the URL is validated against SSRF (private/loopback IPs) and use an HTTP client with explicit timeouts.",
				})
			}
		}
	}
	return out
}

// --- Angle 3: Migrations & Performance ---

var (
	destructiveSQLRe = regexp.MustCompile(`(?i)\b(?:DROP\s+TABLE|TRUNCATE\s+TABLE|ALTER\s+TABLE\s+\S+\s+DROP\s+COLUMN)\b`)
	fkReferencesRe   = regexp.MustCompile(`(?i)\bREFERENCES\s+[a-zA-Z0-9_]+\s*\(`)
	createIndexRe    = regexp.MustCompile(`(?i)\bCREATE\s+(?:UNIQUE\s+)?INDEX\b`)
	selectStarRe     = regexp.MustCompile(`(?i)\bSELECT\s+\*\s+FROM\b`)
	loopHeaderRe     = regexp.MustCompile(`^\s*for\b`)
	dbCallRe         = regexp.MustCompile(`\.(?:Query|QueryRow|Exec)\s*\(`)
)

func analyzeMigrationsPerf(files []parsedFileDiff) []PreReviewFinding {
	var out []PreReviewFinding
	for _, pf := range files {
		path := pf.File.Filename
		lowerPath := strings.ToLower(path)
		isMigration := strings.Contains(lowerPath, "migration") && strings.HasSuffix(lowerPath, ".sql")
		isSQL := strings.HasSuffix(lowerPath, ".sql")

		if isMigration {
			hasIndex := false
			var fkLine int
			inDown := false
			for _, l := range pf.AddedLines {
				trimmed := strings.TrimSpace(l.Content)
				if strings.HasPrefix(strings.ToLower(trimmed), "-- +goose down") {
					inDown = true
				}
				if inDown {
					continue
				}
				if createIndexRe.MatchString(trimmed) {
					hasIndex = true
				}
				if destructiveSQLRe.MatchString(trimmed) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "migrations_perf",
						Severity: "blocker",
						Title:    "Destructive migration statement",
						Body:     "Dropping a table/column or truncating data in an up-migration can cause irreversible data loss or break rolling upgrades.",
					})
				}
				if fkLine == 0 && fkReferencesRe.MatchString(trimmed) {
					fkLine = l.Line
				}
			}
			if fkLine > 0 && !hasIndex {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     fkLine,
					Side:     "RIGHT",
					Angle:    "migrations_perf",
					Severity: "suggestion",
					Title:    "Foreign key added without a supporting index",
					Body:     "Postgres does not automatically index foreign-key columns. Consider adding an index to avoid sequential scans on joins and cascading deletes.",
				})
			}
		}

		// Check queries and loop N+1 patterns.
		lastLoopLine := -100
		for _, l := range pf.AddedLines {
			trimmed := strings.TrimSpace(l.Content)
			if trimmed == "" || strings.HasPrefix(trimmed, "//") || strings.HasPrefix(trimmed, "--") {
				continue
			}
			if selectStarRe.MatchString(trimmed) && !isTestFile(path) {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     l.Line,
					Side:     "RIGHT",
					Angle:    "migrations_perf",
					Severity: "suggestion",
					Title:    "Avoid SELECT * in application queries",
					Body:     "Selecting explicit columns avoids unnecessary I/O and prevents scan mismatches when schema columns change.",
				})
			}
			if !isSQL && !isTestFile(path) {
				if loopHeaderRe.MatchString(l.Content) {
					lastLoopLine = l.Line
				} else if l.Line-lastLoopLine > 0 && l.Line-lastLoopLine <= 8 && dbCallRe.MatchString(trimmed) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "migrations_perf",
						Severity: "warning",
						Title:    "Database query inside a loop (potential N+1)",
						Body:     "Executing a query per iteration can degrade latency linearly with input size. Consider batching with `ANY($1)` or a single joined query.",
					})
					lastLoopLine = -100
				}
			}
		}
	}
	return out
}

// --- Angle 4: Tests ---

var (
	skipTestRe = regexp.MustCompile(`\b(?:t\.Skip|t\.Skipf|XCTSkip|it\.skip|test\.skip|describe\.skip)\s*\(`)
	weakAssert = regexp.MustCompile(`assert\.True\s*\([^,]+,\s*true\s*\)|expect\s*\(\s*true\s*\)\.toBe\s*\(\s*true\s*\)`)
)

func isTestFile(path string) bool {
	lower := strings.ToLower(path)
	return strings.HasSuffix(lower, "_test.go") ||
		strings.HasSuffix(lower, "tests.swift") ||
		strings.HasSuffix(lower, "test.swift") ||
		strings.HasSuffix(lower, ".test.ts") ||
		strings.HasSuffix(lower, ".test.tsx") ||
		strings.HasSuffix(lower, ".spec.ts") ||
		strings.HasSuffix(lower, ".spec.tsx")
}

func isProdCodeFile(path string) bool {
	if isTestFile(path) {
		return false
	}
	lower := strings.ToLower(path)
	if strings.Contains(lower, "generated") || strings.HasSuffix(lower, ".gen.go") {
		return false
	}
	switch strings.ToLower(filepath.Ext(path)) {
	case ".go", ".swift", ".ts", ".tsx":
		return true
	default:
		return false
	}
}

func analyzeTests(files []parsedFileDiff) []PreReviewFinding {
	var out []PreReviewFinding
	hasAnyTestChange := false
	testDirs := map[string]bool{}
	for _, pf := range files {
		if isTestFile(pf.File.Filename) && len(pf.AddedLines) > 0 {
			hasAnyTestChange = true
			testDirs[filepath.Dir(pf.File.Filename)] = true
		}
	}

	for _, pf := range files {
		path := pf.File.Filename
		if isTestFile(path) {
			for _, l := range pf.AddedLines {
				trimmed := strings.TrimSpace(l.Content)
				if skipTestRe.MatchString(trimmed) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "tests",
						Severity: "warning",
						Title:    "Skipped test added",
						Body:     "A newly added or modified test calls Skip. Confirm this skip is intentional and conditional rather than hiding a failure.",
					})
				}
				if weakAssert.MatchString(trimmed) {
					out = append(out, PreReviewFinding{
						Path:     path,
						Line:     l.Line,
						Side:     "RIGHT",
						Angle:    "tests",
						Severity: "suggestion",
						Title:    "Trivial / tautological assertion",
						Body:     "This assertion always passes regardless of behavior. Assert on the actual return value or side effect instead.",
					})
				}
			}
			continue
		}

		if isProdCodeFile(path) && len(pf.AddedLines) >= 5 {
			dir := filepath.Dir(path)
			if !hasAnyTestChange || !testDirs[dir] {
				out = append(out, PreReviewFinding{
					Path:     path,
					Line:     pf.FirstLine,
					Side:     "RIGHT",
					Angle:    "tests",
					Severity: "suggestion",
					Title:    "Production code changed without accompanying unit tests",
					Body:     fmt.Sprintf("`%s` has %d added lines, but no test file in `%s` was updated in this PR. Consider adding targeted unit tests covering the new behavior.", path, len(pf.AddedLines), dir),
				})
			}
		}
	}
	return out
}

func formatPreReviewSummary(detail PRDetail, angles []string, findings []PreReviewFinding) string {
	var b strings.Builder
	fmt.Fprintf(&b, "### AI Pre-Review for %s#%d\n\n", detail.Repository, detail.Number)
	fmt.Fprintf(&b, "**Angles:** %s  \n", strings.Join(angles, ", "))
	fmt.Fprintf(&b, "**Findings:** %d\n\n", len(findings))
	if len(findings) == 0 {
		b.WriteString("No automated findings across the selected angles.\n")
		return b.String()
	}
	byAngle := map[string][]PreReviewFinding{}
	for _, f := range findings {
		byAngle[f.Angle] = append(byAngle[f.Angle], f)
	}
	for _, a := range angles {
		fs := byAngle[a]
		if len(fs) == 0 {
			continue
		}
		fmt.Fprintf(&b, "#### %s (%d)\n", a, len(fs))
		for _, f := range fs {
			fmt.Fprintf(&b, "- **[%s]** `%s:%d` — %s\n", f.Severity, f.Path, f.Line, f.Title)
		}
		b.WriteByte('\n')
	}
	return strings.TrimSpace(b.String())
}
