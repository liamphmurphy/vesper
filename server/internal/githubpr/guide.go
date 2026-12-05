package githubpr

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"path"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"
)

// A review guide orders a pull request for the person reviewing it. GitHub
// lists files alphabetically, which puts a lockfile ahead of a migration and
// spends the reviewer's attention in the wrong place. The guide walks the
// riskiest hunks first, says why each one ranks where it does, shows what
// backs it (a test changed alongside, a pre-review finding, an open thread),
// sets aside changes that need no reading, and remembers which files were
// already viewed so a new push only asks for what changed.
//
// It is computed from the diff alone, with fixed rules, so it is the same on
// every harness and costs no model call.

// Guide risk levels.
const (
	GuideRiskHigh   = "high"
	GuideRiskMedium = "medium"
	GuideRiskLow    = "low"
)

// Guide file categories.
const (
	GuideCategoryCode       = "code"
	GuideCategoryTest       = "test"
	GuideCategoryDocs       = "docs"
	GuideCategoryConfig     = "config"
	GuideCategoryMechanical = "mechanical"
)

// Guide view states of a file for one reviewer.
const (
	GuideViewUnviewed = "unviewed"
	GuideViewViewed   = "viewed"
	// GuideViewChanged is a file marked viewed whose diff has changed since.
	GuideViewChanged = "changed"
)

// ReviewGuide is the reading order and review progress for one pull request.
type ReviewGuide struct {
	HeadSHA string       `json:"head_sha"`
	Stops   []GuideStop  `json:"stops"`
	Files   []GuideFile  `json:"files"`
	Summary GuideSummary `json:"summary"`
}

// GuideStop is one hunk worth reading, with the reasons for its rank.
type GuideStop struct {
	ID   string `json:"id"`
	Path string `json:"path"`
	// Hunk is the hunk's index in the file's patch, from 0.
	Hunk int `json:"hunk"`
	// Line and EndLine are the first and last changed lines on the new side
	// (the hunk's first line when it only removes).
	Line      int             `json:"line"`
	EndLine   int             `json:"end_line"`
	Additions int             `json:"additions"`
	Deletions int             `json:"deletions"`
	Risk      int             `json:"risk"`
	Level     string          `json:"level"`
	Reasons   []string        `json:"reasons"`
	Evidence  []GuideEvidence `json:"evidence"`
}

// GuideEvidence is something that backs, or is missing behind, a stop.
type GuideEvidence struct {
	// Kind is "test", "no_test", "finding" or "thread".
	Kind  string `json:"kind"`
	Label string `json:"label"`
	// Path is the file to open for a "test".
	Path string `json:"path,omitempty"`
}

// GuideFile is one changed file's category, risk and view state.
type GuideFile struct {
	Path     string `json:"path"`
	Category string `json:"category"`
	// MechanicalReason says why a mechanical file needs no reading.
	MechanicalReason string `json:"mechanical_reason,omitempty"`
	Risk             int    `json:"risk"`
	Level            string `json:"level"`
	Stops            int    `json:"stops"`
	// PatchHash identifies the file's diff; marking a file viewed records it.
	PatchHash string     `json:"patch_hash"`
	View      string     `json:"view"`
	ViewedAt  *time.Time `json:"viewed_at,omitempty"`
}

// GuideSummary counts the guide for a progress line.
type GuideSummary struct {
	Files              int      `json:"files"`
	Viewed             int      `json:"viewed"`
	ChangedSinceViewed int      `json:"changed_since_viewed"`
	Mechanical         int      `json:"mechanical"`
	Stops              int      `json:"stops"`
	HighRiskStops      int      `json:"high_risk_stops"`
	FailingChecks      []string `json:"failing_checks"`
	PassingChecks      int      `json:"passing_checks"`
	PendingChecks      int      `json:"pending_checks"`
}

// FileView is a reviewer's "viewed" mark on one file of a pull request.
type FileView struct {
	Path      string    `json:"path"`
	PatchHash string    `json:"patch_hash"`
	ViewedAt  time.Time `json:"viewed_at"`
}

// BuildReviewGuide builds the guide for detail. comments are the reviewer's
// local review comments (pre-review suggestions and drafts) and views their
// viewed marks, keyed by file path.
func BuildReviewGuide(detail PRDetail, comments []PRReviewCommentRecord, views map[string]FileView) ReviewGuide {
	guide := ReviewGuide{
		HeadSHA: detail.HeadSHA,
		Stops:   []GuideStop{},
		Files:   []GuideFile{},
		Summary: GuideSummary{FailingChecks: []string{}},
	}
	for _, f := range detail.Files {
		file := GuideFile{
			Path:      f.Filename,
			PatchHash: PatchHash(f),
			View:      GuideViewUnviewed,
			Level:     GuideRiskLow,
		}
		if v, ok := views[f.Filename]; ok {
			at := v.ViewedAt
			file.ViewedAt = &at
			file.View = GuideViewChanged
			if v.PatchHash == file.PatchHash {
				file.View = GuideViewViewed
			}
		}
		file.Category, file.MechanicalReason = categorize(f)
		if file.Category != GuideCategoryMechanical {
			stops := fileStops(f, file.Category, detail.Files, comments, detail.Threads)
			for _, s := range stops {
				if s.Risk > file.Risk {
					file.Risk = s.Risk
				}
			}
			file.Level = riskLevel(file.Risk)
			file.Stops = len(stops)
			guide.Stops = append(guide.Stops, stops...)
		}
		guide.Files = append(guide.Files, file)
	}
	sort.SliceStable(guide.Stops, func(i, j int) bool {
		a, b := guide.Stops[i], guide.Stops[j]
		if a.Risk != b.Risk {
			return a.Risk > b.Risk
		}
		if a.Path != b.Path {
			return a.Path < b.Path
		}
		return a.Hunk < b.Hunk
	})

	guide.Summary.Files = len(guide.Files)
	guide.Summary.Stops = len(guide.Stops)
	for _, f := range guide.Files {
		switch f.View {
		case GuideViewViewed:
			guide.Summary.Viewed++
		case GuideViewChanged:
			guide.Summary.ChangedSinceViewed++
		}
		if f.Category == GuideCategoryMechanical {
			guide.Summary.Mechanical++
		}
	}
	for _, s := range guide.Stops {
		if s.Level == GuideRiskHigh {
			guide.Summary.HighRiskStops++
		}
	}
	for _, c := range detail.CheckRuns {
		switch {
		case !strings.EqualFold(c.Status, "completed"):
			guide.Summary.PendingChecks++
		case isFailedConclusion(c.Conclusion):
			guide.Summary.FailingChecks = append(guide.Summary.FailingChecks, c.Name)
		case strings.EqualFold(c.Conclusion, "success"):
			guide.Summary.PassingChecks++
		}
	}
	return guide
}

func isFailedConclusion(conclusion string) bool {
	switch strings.ToLower(strings.TrimSpace(conclusion)) {
	case "failure", "timed_out", "action_required", "startup_failure":
		return true
	}
	return false
}

// PatchHash identifies a file's diff, so a viewed mark stops holding when the
// diff changes. A file GitHub sends no patch for (binary, or too large) is
// keyed by its blob URL, which names the head commit: it reads as changed
// after every push, the safe side for a diff nobody can compare.
func PatchHash(f PRFile) string {
	h := sha256.New()
	body := f.Patch
	if strings.TrimSpace(body) == "" {
		body = fmt.Sprintf("no-patch:%s:%d:%d", f.BlobURL, f.Additions, f.Deletions)
	}
	fmt.Fprintf(h, "%s\x00%s\x00%s", f.Status, f.PreviousFilename, body)
	return hex.EncodeToString(h.Sum(nil))[:32]
}

func riskLevel(risk int) string {
	switch {
	case risk >= 50:
		return GuideRiskHigh
	case risk >= 25:
		return GuideRiskMedium
	}
	return GuideRiskLow
}

var lockfiles = map[string]bool{
	"go.sum": true, "package-lock.json": true, "yarn.lock": true, "pnpm-lock.yaml": true,
	"package.resolved": true, "cargo.lock": true, "flake.lock": true, "gemfile.lock": true, "poetry.lock": true,
}

var binaryExts = map[string]bool{
	".png": true, ".jpg": true, ".jpeg": true, ".gif": true, ".webp": true, ".ico": true, ".pdf": true,
	".zip": true, ".gz": true, ".woff": true, ".woff2": true, ".ttf": true, ".otf": true, ".mp4": true, ".mov": true,
}

// categorize sorts a file into what kind of reading it needs. Mechanical
// files (the reason says which kind) are set aside without stops.
func categorize(f PRFile) (category, mechanicalReason string) {
	lower := strings.ToLower(f.Filename)
	base := path.Base(lower)
	ext := path.Ext(lower)
	switch {
	case lockfiles[base]:
		return GuideCategoryMechanical, "Lockfile"
	case strings.EqualFold(f.Status, "renamed") && f.Additions+f.Deletions == 0:
		return GuideCategoryMechanical, "Renamed without changes"
	case isGeneratedFile(f):
		return GuideCategoryMechanical, "Generated code"
	case strings.HasPrefix(lower, "vendor/") || strings.Contains(lower, "/vendor/") || strings.Contains(lower, "node_modules/"):
		return GuideCategoryMechanical, "Vendored dependency"
	case binaryExts[ext]:
		return GuideCategoryMechanical, "Binary file"
	case isFormattingOnly(f.Patch):
		return GuideCategoryMechanical, "Formatting only"
	}
	switch {
	case isTestFile(f.Filename) || strings.Contains(lower, "/testdata/") || strings.Contains(lower, "/fixtures/"):
		return GuideCategoryTest, ""
	case ext == ".md" || ext == ".mdx" || ext == ".txt" || ext == ".rst":
		return GuideCategoryDocs, ""
	case isProdCodeFile(f.Filename) || ext == ".sql" || ext == ".sh" || ext == ".py" || ext == ".js" || ext == ".jsx" || ext == ".rs" || ext == ".kt" || ext == ".java" || ext == ".c" || ext == ".h" || ext == ".m":
		return GuideCategoryCode, ""
	}
	return GuideCategoryConfig, ""
}

func isGeneratedFile(f PRFile) bool {
	lower := strings.ToLower(f.Filename)
	if strings.Contains(lower, "/generated/") || strings.HasSuffix(lower, ".gen.go") || strings.HasSuffix(lower, ".pb.go") ||
		strings.HasSuffix(lower, ".sql.go") || strings.HasSuffix(lower, ".min.js") {
		return true
	}
	// The conventional marker (https://go.dev/s/generatedcode), when the file
	// is new enough for its header to be in the patch.
	head := f.Patch
	if len(head) > 600 {
		head = head[:600]
	}
	return strings.Contains(head, "Code generated") && strings.Contains(head, "DO NOT EDIT")
}

// isFormattingOnly reports whether a patch only moves whitespace: every line
// it removes comes back, in order, differing in whitespace alone.
func isFormattingOnly(patch string) bool {
	var removed, added []string
	for _, h := range parseHunks(patch) {
		for _, l := range h.Removed {
			if s := squeezeSpace(l); s != "" {
				removed = append(removed, s)
			}
		}
		for _, l := range h.Added {
			if s := squeezeSpace(l.Content); s != "" {
				added = append(added, s)
			}
		}
	}
	if len(removed) == 0 || len(removed) != len(added) {
		return false
	}
	for i := range removed {
		if removed[i] != added[i] {
			return false
		}
	}
	return true
}

func squeezeSpace(s string) string { return strings.Join(strings.Fields(s), "") }

// guideHunk is one hunk of a unified patch.
type guideHunk struct {
	Index    int
	NewStart int
	Added    []diffAddedLine
	Removed  []string
}

func parseHunks(patch string) []guideHunk {
	if strings.TrimSpace(patch) == "" {
		return nil
	}
	var hunks []guideHunk
	right := 0
	for _, raw := range strings.Split(patch, "\n") {
		if m := hunkHeaderRe.FindStringSubmatch(raw); m != nil {
			n, err := strconv.Atoi(m[1])
			if err != nil {
				continue
			}
			right = n
			hunks = append(hunks, guideHunk{Index: len(hunks), NewStart: n})
			continue
		}
		if len(hunks) == 0 {
			continue
		}
		h := &hunks[len(hunks)-1]
		switch {
		case strings.HasPrefix(raw, "+") && !strings.HasPrefix(raw, "+++"):
			h.Added = append(h.Added, diffAddedLine{Line: right, Content: raw[1:]})
			right++
		case strings.HasPrefix(raw, "-") && !strings.HasPrefix(raw, "---"):
			h.Removed = append(h.Removed, raw[1:])
		case strings.HasPrefix(raw, `\`):
			// "\ No newline at end of file"
		default:
			right++
		}
	}
	return hunks
}

// A pathSignal raises the risk of every hunk in a file whose path matches.
type pathSignal struct {
	re     *regexp.Regexp
	points int
	reason string
}

// A contentSignal raises the risk of a hunk whose changed lines match.
type contentSignal struct {
	re     *regexp.Regexp
	points int
	reason string
}

var pathSignals = []pathSignal{
	{regexp.MustCompile(`(?i)(^|/)migrations?/|\.sql$`), 35, "Database migration or SQL"},
	{regexp.MustCompile(`(^|[/_.-])(auth|authn|authz|oauth|secrets?|token|crypto|passwords?|permissions?|sessions?|credentials?|capprofile|ingestguard|sandbox)([/_.-]|$)|\.entitlements$`), 30, "Touches auth, secrets or sandboxing"},
	{regexp.MustCompile(`(?i)(^|/)\.github/workflows/|(^|/)\.vesper/gates\.yaml$|(^|/)dockerfile$|\.dockerfile$|(^|/)makefile$`), 20, "Changes build, CI or gate configuration"},
	{regexp.MustCompile(`(?i)openapi\.ya?ml$|\.proto$|(^|/)guestproto/`), 20, "Changes an API contract"},
}

var contentSignals = []contentSignal{
	{regexp.MustCompile(`(?i)\b(drop\s+(table|column|index)|delete\s+from|truncate\s+|alter\s+table)\b`), 25, "Destructive or schema-changing SQL"},
	{regexp.MustCompile(`\bgo func\b|\bsync\.|\bchan\b|\batomic\.|\bselect \{|\bTask(\.detached)? \{|DispatchQueue|\bactor \w|\bPromise\.all\b`), 20, "Concurrency"},
	{regexp.MustCompile(`exec\.Command|os\.RemoveAll|os\.Remove\(|\bProcess\(\)|rm -rf|\bsudo\b|child_process`), 15, "Runs commands or deletes files"},
	{regexp.MustCompile(`\bunsafe\.|\btry!|\bas!|fatalError\(|//\s*nolint|@ts-ignore|eslint-disable`), 10, "Bypasses a safety check"},
}

var camelBoundaryRe = regexp.MustCompile(`([a-z0-9])([A-Z])`)

// pathWords lower-cases a path with its camelCase words split apart, so one
// pattern finds "auth" in internal/auth/, auth_tokens.sql and AuthService.swift
// without finding it in "author".
func pathWords(p string) string {
	return strings.ToLower(camelBoundaryRe.ReplaceAllString(p, "$1-$2"))
}

var errorHandlingRe = regexp.MustCompile(`if err != nil|return .*\berr\b|\bcatch\b|\bthrow\b|\brecover\(\)`)

// fileStops turns a file's hunks into stops with their risk and evidence.
func fileStops(f PRFile, category string, all []PRFile, comments []PRReviewCommentRecord, threads []PRReviewThreadItem) []GuideStop {
	base, baseReasons := 10, []string(nil)
	switch category {
	case GuideCategoryTest:
		base = 5
	case GuideCategoryDocs:
		base = 0
	case GuideCategoryConfig:
		base = 5
	}
	words := pathWords(f.Filename)
	for _, sig := range pathSignals {
		if sig.re.MatchString(words) {
			base += sig.points
			baseReasons = append(baseReasons, sig.reason)
		}
	}
	var tests []string
	if category == GuideCategoryCode && isProdCodeFile(f.Filename) {
		tests = coveringTests(f.Filename, all)
		if len(tests) == 0 {
			base += 15
			baseReasons = append(baseReasons, "No test changed alongside it")
		}
	}

	var stops []GuideStop
	for _, h := range parseHunks(f.Patch) {
		stop := GuideStop{
			ID:        fmt.Sprintf("%s#%d", f.Filename, h.Index),
			Path:      f.Filename,
			Hunk:      h.Index,
			Line:      h.NewStart,
			EndLine:   h.NewStart,
			Additions: len(h.Added),
			Deletions: len(h.Removed),
			Risk:      base,
			Reasons:   append([]string{}, baseReasons...),
			Evidence:  []GuideEvidence{},
		}
		if len(h.Added) > 0 {
			stop.Line = h.Added[0].Line
			stop.EndLine = h.Added[len(h.Added)-1].Line
		}
		add := func(points int, reason string) {
			stop.Risk += points
			stop.Reasons = append(stop.Reasons, reason)
		}

		var changed strings.Builder
		for _, l := range h.Added {
			changed.WriteString(l.Content)
			changed.WriteByte('\n')
		}
		addedText := changed.String()
		removedText := strings.Join(h.Removed, "\n")
		for _, sig := range contentSignals {
			if sig.re.MatchString(addedText) || sig.re.MatchString(removedText) {
				add(sig.points, sig.reason)
			}
		}
		if removed, added := len(errorHandlingRe.FindAllString(removedText, -1)), len(errorHandlingRe.FindAllString(addedText, -1)); removed > added {
			add(15, "Removes error handling")
		}
		switch size := len(h.Added) + len(h.Removed); {
		case size >= 80:
			add(15, fmt.Sprintf("Large hunk (%d changed lines)", size))
		case size >= 30:
			add(8, fmt.Sprintf("Sizeable hunk (%d changed lines)", size))
		}

		for _, t := range tests {
			stop.Evidence = append(stop.Evidence, GuideEvidence{Kind: "test", Label: path.Base(t), Path: t})
		}
		if category == GuideCategoryCode && isProdCodeFile(f.Filename) && len(tests) == 0 {
			stop.Evidence = append(stop.Evidence, GuideEvidence{Kind: "no_test", Label: "No test changed alongside it"})
		}
		if n, worst, points := findingsIn(comments, f.Filename, stop.Line, stop.EndLine); n > 0 {
			label := plural(n, "review finding")
			if worst != "" {
				label += " (worst: " + worst + ")"
			}
			add(points, "Flagged in review: "+label)
			stop.Evidence = append(stop.Evidence, GuideEvidence{Kind: "finding", Label: label})
		}
		if n := openThreadsIn(threads, f.Filename, stop.Line, stop.EndLine); n > 0 {
			add(10, "Open review thread")
			stop.Evidence = append(stop.Evidence, GuideEvidence{Kind: "thread", Label: plural(n, "open thread")})
		}

		if stop.Risk > 100 {
			stop.Risk = 100
		}
		stop.Level = riskLevel(stop.Risk)
		stops = append(stops, stop)
	}
	return stops
}

func plural(n int, noun string) string {
	if n == 1 {
		return "1 " + noun
	}
	return fmt.Sprintf("%d %ss", n, noun)
}

// findingsIn counts the reviewer's own comments and pre-review suggestions on
// lines of a hunk, with the worst severity among them and the risk they add.
func findingsIn(comments []PRReviewCommentRecord, file string, from, to int) (n int, worst string, points int) {
	rank := map[string]int{"blocker": 3, "warning": 2, "suggestion": 1, "nit": 0}
	weight := map[string]int{"blocker": 30, "warning": 15, "suggestion": 5}
	best := -1
	for _, c := range comments {
		if c.Path != file || c.Line < from || c.Line > to {
			continue
		}
		switch strings.ToLower(c.Status) {
		case "dismissed", "submitted":
			continue
		}
		n++
		sev := strings.ToLower(c.Severity)
		points += weight[sev]
		if r, ok := rank[sev]; ok && r > best {
			best, worst = r, sev
		}
	}
	if points > 30 {
		points = 30
	}
	return n, worst, points
}

func openThreadsIn(threads []PRReviewThreadItem, file string, from, to int) int {
	n := 0
	for _, t := range threads {
		if t.Path == file && !t.Resolved && !t.Outdated && t.Line >= from && t.Line <= to {
			n++
		}
	}
	return n
}

// coveringTests returns the test files changed in the same pull request that
// look like they exercise source: the same name with a test suffix first,
// then any test in the same directory.
func coveringTests(source string, all []PRFile) []string {
	dir, file := path.Split(source)
	stem := strings.TrimSuffix(file, path.Ext(file))
	var named, sameDir []string
	for _, f := range all {
		if f.Filename == source || !isTestFile(f.Filename) || strings.EqualFold(f.Status, "removed") {
			continue
		}
		tdir, tfile := path.Split(f.Filename)
		tstem := strings.TrimSuffix(tfile, path.Ext(tfile))
		for _, suffix := range []string{"_test", "Tests", "Test", ".test", ".spec"} {
			tstem = strings.TrimSuffix(tstem, suffix)
		}
		switch {
		case strings.EqualFold(tstem, stem):
			named = append(named, f.Filename)
		case tdir == dir:
			sameDir = append(sameDir, f.Filename)
		}
	}
	out := append(named, sameDir...)
	if len(out) > 3 {
		out = out[:3]
	}
	return out
}
