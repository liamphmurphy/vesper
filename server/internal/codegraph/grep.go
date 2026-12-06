package codegraph

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
)

const (
	defaultGrepLimit = 50
	maxGrepLimit     = 200
	// DefaultMaxRawGrepHits caps raw line matches collected from rg/fallback scans
	// before ranking and grouping so noisy queries stay bounded in memory and latency.
	DefaultMaxRawGrepHits = 2000
)

// File categories used to rank grep and search results (production code first).
const (
	FileCategoryCode      = "code"
	FileCategoryConfig    = "config"
	FileCategoryDoc       = "doc"
	FileCategoryTest      = "test"
	FileCategoryGenerated = "generated"
)

// GrepQuery specifies a text or regex search across all repository files,
// enriched with enclosing symbol context from the code graph.
type GrepQuery struct {
	Pattern         string `json:"pattern"`
	Literal         bool   `json:"literal,omitempty"`
	CaseInsensitive bool   `json:"case_insensitive,omitempty"`
	PathPrefix      string `json:"path_prefix,omitempty"`
	Glob            string `json:"glob,omitempty"`
	IncludeTests    *bool  `json:"include_tests,omitempty"`
	Limit           int    `json:"limit,omitempty"`
}

// EnclosingSymbolRef identifies the tightest declaration surrounding a text match.
type EnclosingSymbolRef struct {
	Name      string `json:"name"`
	Kind      string `json:"kind"`
	Container string `json:"container,omitempty"`
	Line      int    `json:"line"`
	EndLine   int    `json:"end_line,omitempty"`
}

// GrepLineHit is one matching line inside a GrepGroup.
type GrepLineHit struct {
	Line    int    `json:"line"`
	Column  int    `json:"column,omitempty"`
	Snippet string `json:"snippet"`
}

// GrepGroup groups matching lines that share the same file and enclosing symbol.
type GrepGroup struct {
	File      string              `json:"file"`
	Category  string              `json:"category"`
	Enclosing *EnclosingSymbolRef `json:"enclosing,omitempty"`
	Matches   []GrepLineHit       `json:"matches"`
}

// GrepResult holds symbol-enriched, ranked, and grouped text search results.
type GrepResult struct {
	Commit     string      `json:"commit"`
	DirtyFiles int         `json:"dirty_files"`
	Engine     string      `json:"engine"`
	Total      int         `json:"total"`
	Truncated  bool        `json:"truncated,omitempty"`
	FileCount  int         `json:"file_count"`
	Groups     []GrepGroup `json:"groups"`
}

// RawGrepHit is one unenriched line match returned by ripgrep or the fallback scanner.
type RawGrepHit struct {
	File   string
	Line   int
	Column int
	Text   string
}

// EnclosingSymbol returns the tightest non-package symbol in file whose line
// span contains line (1-based), preferring functions/methods over enclosing
// type declarations on ties. Returns nil if no symbol encloses line.
func (idx *Index) EnclosingSymbol(file string, line int) *Symbol {
	if idx == nil || line <= 0 {
		return nil
	}
	norm := normalizeRelPath(file)
	if norm == "" {
		return nil
	}
	indices := idx.byFile[norm]
	if len(indices) == 0 {
		return nil
	}

	bestIdx := -1
	bestSpan := 0
	bestPrio := 0
	for _, symIdx := range indices {
		sym := idx.symbols[symIdx]
		if sym.Kind == KindPackage || sym.Line <= 0 {
			continue
		}
		end := sym.EndLine
		if end < sym.Line {
			end = sym.Line
		}
		if line < sym.Line || line > end {
			continue
		}
		span := end - sym.Line
		prio := enclosingKindPriority(sym.Kind)
		if bestIdx == -1 ||
			span < bestSpan ||
			(span == bestSpan && prio > bestPrio) ||
			(span == bestSpan && prio == bestPrio && sym.Line > idx.symbols[bestIdx].Line) {
			bestIdx = symIdx
			bestSpan = span
			bestPrio = prio
		}
	}
	if bestIdx < 0 {
		return nil
	}
	copied := idx.symbols[bestIdx]
	return &copied
}

func enclosingKindPriority(kind string) int {
	switch kind {
	case KindMethod, KindFunc:
		return 2
	case KindStruct, KindInterface, KindClass, KindEnum, KindActor, KindProtocol, KindExtension, KindType:
		return 1
	default:
		return 0
	}
}

// ClassifyFile categorizes a repository-relative path so production code ranks
// ahead of configs, docs, tests, and generated/lock files.
func ClassifyFile(relPath string) string {
	norm := normalizeRelPath(relPath)
	lower := strings.ToLower(norm)
	base := path.Base(lower)

	// Generated code and lockfiles rank last.
	if strings.HasSuffix(base, ".gen.go") ||
		strings.HasSuffix(base, ".pb.go") ||
		strings.HasSuffix(base, ".sql.go") ||
		strings.HasSuffix(base, "_generated.go") ||
		strings.HasSuffix(base, ".generated.go") ||
		strings.HasSuffix(base, ".generated.ts") ||
		strings.HasSuffix(base, ".generated.swift") ||
		base == "package-lock.json" ||
		base == "pnpm-lock.yaml" ||
		base == "yarn.lock" ||
		base == "go.sum" ||
		base == "cargo.lock" ||
		base == "package.resolved" ||
		strings.Contains(lower, "/generated/") ||
		strings.HasPrefix(lower, "generated/") {
		return FileCategoryGenerated
	}

	// Test files and fixtures.
	if strings.HasSuffix(base, "_test.go") ||
		strings.HasSuffix(base, "tests.swift") ||
		strings.HasSuffix(base, "test.swift") ||
		strings.HasSuffix(base, ".test.ts") ||
		strings.HasSuffix(base, ".test.tsx") ||
		strings.HasSuffix(base, ".test.js") ||
		strings.HasSuffix(base, ".test.jsx") ||
		strings.HasSuffix(base, ".spec.ts") ||
		strings.HasSuffix(base, ".spec.tsx") ||
		strings.HasSuffix(base, ".spec.js") ||
		strings.HasSuffix(base, ".spec.jsx") ||
		strings.HasSuffix(base, "_test.py") ||
		(strings.HasPrefix(base, "test_") && strings.HasSuffix(base, ".py")) ||
		strings.HasSuffix(base, "test.kt") ||
		strings.HasSuffix(base, "tests.kt") ||
		strings.Contains(lower, "/__tests__/") ||
		strings.Contains(lower, "/testdata/") ||
		strings.HasPrefix(lower, "testdata/") ||
		strings.Contains(lower, "/tests/") ||
		strings.HasPrefix(lower, "tests/") {
		return FileCategoryTest
	}

	ext := path.Ext(base)
	switch ext {
	case ".md", ".markdown", ".txt", ".rst", ".adoc":
		return FileCategoryDoc
	case ".sql", ".yaml", ".yml", ".json", ".toml", ".nix", ".env", ".ini", ".conf", ".xml", ".plist", ".xcconfig", ".pbxproj", ".mod", ".sum":
		return FileCategoryConfig
	}
	switch base {
	case "makefile", "gnumakefile", "dockerfile", "containerfile", ".gitignore", ".editorconfig":
		return FileCategoryConfig
	}
	return FileCategoryCode
}

func fileCategoryRank(cat string) int {
	switch cat {
	case FileCategoryCode:
		return 0
	case FileCategoryConfig:
		return 1
	case FileCategoryDoc:
		return 2
	case FileCategoryTest:
		return 3
	case FileCategoryGenerated:
		return 4
	default:
		return 5
	}
}

// MatchGlob reports whether relPath matches a glob pattern such as "*.sql",
// "server/**/*.go", or "macos/Sources/*.swift".
func MatchGlob(relPath, pattern string) bool {
	pattern = strings.TrimSpace(pattern)
	if pattern == "" {
		return true
	}
	norm := normalizeRelPath(relPath)
	pat := strings.ReplaceAll(pattern, "\\", "/")
	pat = strings.TrimPrefix(pat, "./")

	// Patterns without "/" match against the file basename (like ripgrep -g).
	if !strings.Contains(pat, "/") {
		ok, err := path.Match(pat, path.Base(norm))
		return err == nil && ok
	}

	// Support "**" recursive directory globs by converting to an anchored regexp.
	if strings.Contains(pat, "**") {
		re, err := globToRegexp(pat)
		if err != nil {
			return false
		}
		return re.MatchString(norm)
	}

	ok, err := path.Match(pat, norm)
	return err == nil && ok
}

func globToRegexp(glob string) (*regexp.Regexp, error) {
	var b strings.Builder
	b.WriteString("^")
	for i := 0; i < len(glob); {
		switch {
		case strings.HasPrefix(glob[i:], "**/"):
			b.WriteString("(?:.*/)?")
			i += 3
		case strings.HasPrefix(glob[i:], "**"):
			b.WriteString(".*")
			i += 2
		case glob[i] == '*':
			b.WriteString("[^/]*")
			i++
		case glob[i] == '?':
			b.WriteString("[^/]")
			i++
		default:
			b.WriteString(regexp.QuoteMeta(glob[i : i+1]))
			i++
		}
	}
	b.WriteString("$")
	return regexp.Compile(b.String())
}

// ParseRipgrepJSON extracts RawGrepHit records from `rg --json` output.
// It streams with bufio.Reader so long lines never trigger scanner token limits.
func ParseRipgrepJSON(raw []byte, maxRaw int) ([]RawGrepHit, bool) {
	type rgText struct {
		Text string `json:"text"`
	}
	type rgSubmatch struct {
		Start int `json:"start"`
	}
	type rgEvent struct {
		Type string `json:"type"`
		Data struct {
			Path       rgText       `json:"path"`
			Lines      rgText       `json:"lines"`
			LineNumber int          `json:"line_number"`
			Submatches []rgSubmatch `json:"submatches"`
		} `json:"data"`
	}

	br := bufio.NewReader(bytes.NewReader(raw))
	var hits []RawGrepHit
	for {
		line, err := br.ReadBytes('\n')
		if len(line) > 0 {
			trimmed := bytes.TrimSpace(line)
			if len(trimmed) > 0 && bytes.Contains(trimmed, []byte(`"match"`)) {
				var ev rgEvent
				if json.Unmarshal(trimmed, &ev) == nil && ev.Type == "match" {
					file := normalizeRelPath(ev.Data.Path.Text)
					if file != "" && ev.Data.LineNumber > 0 {
						col := 0
						if len(ev.Data.Submatches) > 0 {
							col = ev.Data.Submatches[0].Start + 1
						}
						if maxRaw > 0 && len(hits) >= maxRaw {
							return hits, true
						}
						hits = append(hits, RawGrepHit{
							File:   file,
							Line:   ev.Data.LineNumber,
							Column: col,
							Text:   strings.TrimRight(ev.Data.Lines.Text, "\r\n"),
						})
					}
				}
			}
		}
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			break
		}
	}
	return hits, false
}

// ScanDirGrep performs a pure-Go text/regex scan over root as a fallback when
// ripgrep is unavailable. It skips ignored directories, files larger than
// MaxFileSize, and binary files.
func ScanDirGrep(root string, q GrepQuery, maxRaw int) ([]RawGrepHit, bool, error) {
	pattern := q.Pattern
	if strings.TrimSpace(pattern) == "" {
		return nil, false, errors.New("pattern is required")
	}
	expr := pattern
	if q.Literal {
		expr = regexp.QuoteMeta(pattern)
	}
	if q.CaseInsensitive {
		expr = "(?i)" + expr
	}
	re, err := regexp.Compile(expr)
	if err != nil {
		return nil, false, fmt.Errorf("invalid grep pattern: %w", err)
	}

	pathPrefix := normalizePathPrefix(q.PathPrefix)
	includeTests := q.IncludeTests == nil || *q.IncludeTests
	walkRoot := root
	if pathPrefix != "" {
		cand := filepath.Join(root, filepath.FromSlash(pathPrefix))
		if info, statErr := os.Stat(cand); statErr == nil {
			if !info.IsDir() {
				// Single file target.
				return scanSingleFileGrep(root, cand, re, q.Glob, includeTests, maxRaw)
			}
			walkRoot = cand
		}
	}

	var hits []RawGrepHit
	truncated := false
	err = filepath.WalkDir(walkRoot, func(fullPath string, d fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return nil
		}
		if d.IsDir() {
			if fullPath != root && ignoredDirs[d.Name()] {
				return filepath.SkipDir
			}
			return nil
		}
		if !d.Type().IsRegular() {
			return nil
		}
		rel, rerr := filepath.Rel(root, fullPath)
		if rerr != nil {
			return nil
		}
		norm := normalizeRelPath(rel)
		if norm == "" || isInsideIgnoredDir(norm) {
			return nil
		}
		if pathPrefix != "" && !hasPathPrefix(norm, pathPrefix) {
			return nil
		}
		if q.Glob != "" && !MatchGlob(norm, q.Glob) {
			return nil
		}
		if !includeTests && ClassifyFile(norm) == FileCategoryTest {
			return nil
		}
		info, ierr := d.Info()
		if ierr != nil || info.Size() == 0 || info.Size() > MaxFileSize {
			return nil
		}
		data, rferr := os.ReadFile(fullPath)
		if rferr != nil || len(data) > MaxFileSize || isBinaryBytes(data) {
			return nil
		}
		lines := splitLines(data)
		for idx, line := range lines {
			loc := re.FindStringIndex(line)
			if loc == nil {
				continue
			}
			if maxRaw > 0 && len(hits) >= maxRaw {
				truncated = true
				return fs.SkipAll
			}
			hits = append(hits, RawGrepHit{
				File:   norm,
				Line:   idx + 1,
				Column: loc[0] + 1,
				Text:   line,
			})
		}
		return nil
	})
	if err != nil {
		return nil, false, err
	}
	return hits, truncated, nil
}

func scanSingleFileGrep(root, fullPath string, re *regexp.Regexp, glob string, includeTests bool, maxRaw int) ([]RawGrepHit, bool, error) {
	rel, err := filepath.Rel(root, fullPath)
	if err != nil {
		return nil, false, err
	}
	norm := normalizeRelPath(rel)
	if norm == "" || isInsideIgnoredDir(norm) {
		return nil, false, nil
	}
	if glob != "" && !MatchGlob(norm, glob) {
		return nil, false, nil
	}
	if !includeTests && ClassifyFile(norm) == FileCategoryTest {
		return nil, false, nil
	}
	data, err := os.ReadFile(fullPath)
	if err != nil || len(data) > MaxFileSize || isBinaryBytes(data) {
		return nil, false, nil
	}
	var hits []RawGrepHit
	for idx, line := range splitLines(data) {
		loc := re.FindStringIndex(line)
		if loc == nil {
			continue
		}
		if maxRaw > 0 && len(hits) >= maxRaw {
			return hits, true, nil
		}
		hits = append(hits, RawGrepHit{
			File:   norm,
			Line:   idx + 1,
			Column: loc[0] + 1,
			Text:   line,
		})
	}
	return hits, false, nil
}

func isInsideIgnoredDir(norm string) bool {
	parts := strings.Split(norm, "/")
	for _, seg := range parts[:len(parts)-1] {
		if ignoredDirs[seg] {
			return true
		}
	}
	return false
}

func isBinaryBytes(data []byte) bool {
	check := data
	if len(check) > 8192 {
		check = check[:8192]
	}
	return bytes.IndexByte(check, 0) >= 0
}

// EnrichGrepHits filters, deduplicates, classifies, annotates with enclosing
// symbols from idx, ranks production code first, and groups raw text matches.
func EnrichGrepHits(idx *Index, engine string, q GrepQuery, hits []RawGrepHit, rawTruncated bool) GrepResult {
	res := GrepResult{
		Engine: engine,
		Groups: []GrepGroup{},
	}
	if idx != nil {
		res.Commit = idx.Commit
		res.DirtyFiles = idx.DirtyFiles
	}

	limit := clampLimit(q.Limit, defaultGrepLimit, maxGrepLimit)
	pathPrefix := normalizePathPrefix(q.PathPrefix)
	includeTests := q.IncludeTests == nil || *q.IncludeTests

	type enrichedHit struct {
		file      string
		line      int
		column    int
		snippet   string
		category  string
		catRank   int
		enclosing *EnclosingSymbolRef
		scopeKey  string
	}
	type lineKey struct {
		file string
		line int
	}

	seen := make(map[lineKey]struct{}, len(hits))
	enriched := make([]enrichedHit, 0, len(hits))
	for _, h := range hits {
		norm := normalizeRelPath(h.File)
		if norm == "" || h.Line <= 0 || isInsideIgnoredDir(norm) {
			continue
		}
		if pathPrefix != "" && !hasPathPrefix(norm, pathPrefix) {
			continue
		}
		if q.Glob != "" && !MatchGlob(norm, q.Glob) {
			continue
		}
		cat := ClassifyFile(norm)
		if !includeTests && cat == FileCategoryTest {
			continue
		}
		lk := lineKey{file: norm, line: h.Line}
		if _, dup := seen[lk]; dup {
			continue
		}
		seen[lk] = struct{}{}

		var enc *EnclosingSymbolRef
		scopeKey := ""
		if idx != nil {
			if sym := idx.EnclosingSymbol(norm, h.Line); sym != nil {
				enc = &EnclosingSymbolRef{
					Name:      sym.Name,
					Kind:      sym.Kind,
					Container: sym.Container,
					Line:      sym.Line,
					EndLine:   sym.EndLine,
				}
				scopeKey = fmt.Sprintf("%s|%s|%s|%d", sym.Kind, sym.Container, sym.Name, sym.Line)
			}
		}

		enriched = append(enriched, enrichedHit{
			file:      norm,
			line:      h.Line,
			column:    h.Column,
			snippet:   clipRunes(strings.TrimSpace(h.Text), maxSnippetChars),
			category:  cat,
			catRank:   fileCategoryRank(cat),
			enclosing: enc,
			scopeKey:  scopeKey,
		})
	}

	sort.Slice(enriched, func(i, j int) bool {
		a, b := enriched[i], enriched[j]
		if a.catRank != b.catRank {
			return a.catRank < b.catRank
		}
		if a.file != b.file {
			return a.file < b.file
		}
		return a.line < b.line
	})

	res.Total = len(enriched)
	if len(enriched) > limit {
		enriched = enriched[:limit]
		res.Truncated = true
	} else if rawTruncated {
		res.Truncated = true
	}

	type groupKey struct {
		file     string
		scopeKey string
	}
	groupIdx := make(map[groupKey]int)
	filesSeen := make(map[string]struct{})
	for _, h := range enriched {
		filesSeen[h.file] = struct{}{}
		gk := groupKey{file: h.file, scopeKey: h.scopeKey}
		if gi, ok := groupIdx[gk]; ok {
			res.Groups[gi].Matches = append(res.Groups[gi].Matches, GrepLineHit{
				Line:    h.line,
				Column:  h.column,
				Snippet: h.snippet,
			})
			continue
		}
		groupIdx[gk] = len(res.Groups)
		res.Groups = append(res.Groups, GrepGroup{
			File:      h.file,
			Category:  h.category,
			Enclosing: h.enclosing,
			Matches: []GrepLineHit{{
				Line:    h.line,
				Column:  h.column,
				Snippet: h.snippet,
			}},
		})
	}
	res.FileCount = len(filesSeen)
	return res
}
