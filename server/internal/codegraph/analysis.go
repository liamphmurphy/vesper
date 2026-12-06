package codegraph

import (
	"path"
	"sort"
	"strings"
)

const (
	EdgeKindImport    = "import"
	EdgeKindReference = "reference"

	RoleHandler = "handler"
	RoleService = "service"
	RoleUI      = "ui"
	RoleTest    = "test"
	RoleOther   = "other"

	RiskLow      = "low"
	RiskMedium   = "medium"
	RiskHigh     = "high"
	RiskCritical = "critical"

	defaultBlastMaxDepth = 3
	maxBlastMaxDepth     = 5
	defaultDeadLimit     = 100
	maxDeadLimit         = 500
	maxSampleFiles       = 5
)

// PackageNode represents a package/module directory in the architecture graph.
type PackageNode struct {
	ID            string   `json:"id"`
	Name          string   `json:"name"`
	Dir           string   `json:"dir"`
	Language      string   `json:"language"`
	FileCount     int      `json:"file_count"`
	SymbolCount   int      `json:"symbol_count"`
	ExportedCount int      `json:"exported_count"`
	InDegree      int      `json:"in_degree"`
	OutDegree     int      `json:"out_degree"`
	InCycle       bool     `json:"in_cycle"`
	SampleFiles   []string `json:"sample_files,omitempty"`
}

// PackageEdge represents a directed dependency between two package directories.
type PackageEdge struct {
	From    string `json:"from"`
	To      string `json:"to"`
	Weight  int    `json:"weight"`
	Kind    string `json:"kind"` // "import" | "reference"
	InCycle bool   `json:"in_cycle"`
}

// PackageGraphResult holds the directed package dependency graph and Tarjan SCC cycles.
type PackageGraphResult struct {
	Commit        string        `json:"commit"`
	TotalPackages int           `json:"total_packages"`
	TotalEdges    int           `json:"total_edges"`
	CycleCount    int           `json:"cycle_count"`
	Nodes         []PackageNode `json:"nodes"`
	Edges         []PackageEdge `json:"edges"`
	Cycles        [][]string    `json:"cycles"`
}

// PackageGraph computes the directory-level dependency graph for files matching
// pathPrefix, combining direct import resolution (Go/TS/JS/Swift) with
// cross-package symbol references and Tarjan's SCC cycle detection.
func (idx *Index) PackageGraph(pathPrefix string) PackageGraphResult {
	res := PackageGraphResult{
		Nodes:  []PackageNode{},
		Edges:  []PackageEdge{},
		Cycles: [][]string{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit
	prefix := normalizePathPrefix(pathPrefix)

	type dirAcc struct {
		dir        string
		goPkg      string
		langCounts map[string]int
		files      []string
		symCount   int
		expCount   int
	}

	dirs := make(map[string]*dirAcc)
	for filePath, pf := range idx.files {
		if pf == nil {
			continue
		}
		if prefix != "" && !hasPathPrefix(filePath, prefix) {
			continue
		}
		d := packageDirOf(filePath)
		acc := dirs[d]
		if acc == nil {
			acc = &dirAcc{
				dir:        d,
				langCounts: make(map[string]int),
			}
			dirs[d] = acc
		}
		acc.files = append(acc.files, filePath)
		if pf.Language != "" {
			acc.langCounts[pf.Language]++
		}
		if pf.Language == LangGo && pf.Package != "" && acc.goPkg == "" && !strings.HasSuffix(pf.Package, "_test") {
			acc.goPkg = pf.Package
		}
		for _, s := range pf.Symbols {
			if s.Kind == KindPackage {
				continue
			}
			acc.symCount++
			if s.Exported {
				acc.expCount++
			}
		}
	}

	if len(dirs) == 0 {
		return res
	}

	// Build lookup helpers for import resolution.
	dirSet := make(map[string]bool, len(dirs))
	swiftBaseToDirs := make(map[string][]string)
	for d := range dirs {
		dirSet[d] = true
		base := path.Base(d)
		if base != "" && base != "." {
			swiftBaseToDirs[base] = append(swiftBaseToDirs[base], d)
		}
	}
	for k := range swiftBaseToDirs {
		sort.Strings(swiftBaseToDirs[k])
	}

	type edgeKey struct {
		from string
		to   string
	}
	edgesMap := make(map[edgeKey]*PackageEdge)
	addEdge := func(from, to, kind string) {
		if from == "" || to == "" || from == to {
			return
		}
		if !dirSet[from] || !dirSet[to] {
			return
		}
		k := edgeKey{from: from, to: to}
		if existing, ok := edgesMap[k]; ok {
			existing.Weight++
			if existing.Kind != EdgeKindImport && kind == EdgeKindImport {
				existing.Kind = EdgeKindImport
			}
			return
		}
		edgesMap[k] = &PackageEdge{
			From:   from,
			To:     to,
			Weight: 1,
			Kind:   kind,
		}
	}

	// 1. Direct import edges (Go, TS/JS, Swift).
	for filePath, pf := range idx.files {
		if pf == nil {
			continue
		}
		if prefix != "" && !hasPathPrefix(filePath, prefix) {
			continue
		}
		fromDir := packageDirOf(filePath)
		for _, imp := range pf.Imports {
			switch pf.Language {
			case LangGo:
				if target := resolveGoImportDir(imp, dirSet); target != "" {
					addEdge(fromDir, target, EdgeKindImport)
				}
			case LangTS, LangJS:
				if target := resolveTSImportDir(fromDir, imp, dirSet, idx.files); target != "" {
					addEdge(fromDir, target, EdgeKindImport)
				}
			case LangSwift:
				for _, target := range resolveSwiftImportDirs(imp, dirSet, swiftBaseToDirs) {
					addEdge(fromDir, target, EdgeKindImport)
				}
			}
		}
	}

	// 2. Supplement with cross-package symbol reference edges when a referenced
	// symbol resolves unambiguously to a single target package directory.
	for filePath, pf := range idx.files {
		if pf == nil {
			continue
		}
		if prefix != "" && !hasPathPrefix(filePath, prefix) {
			continue
		}
		fromDir := packageDirOf(filePath)
		for _, ref := range pf.References {
			targetDir := idx.resolveUniqueSymbolDir(ref, pf.Language, dirSet)
			if targetDir != "" && targetDir != fromDir {
				// Avoid inflating an existing import edge with reference counts;
				// add only when no import edge already connects fromDir -> targetDir.
				k := edgeKey{from: fromDir, to: targetDir}
				if existing, ok := edgesMap[k]; ok {
					if existing.Kind == EdgeKindReference {
						existing.Weight++
					}
					continue
				}
				addEdge(fromDir, targetDir, EdgeKindReference)
			}
		}
	}

	// Build sorted node list and adjacency for Tarjan's SCC.
	nodeIDs := make([]string, 0, len(dirs))
	for d := range dirs {
		nodeIDs = append(nodeIDs, d)
	}
	sort.Strings(nodeIDs)

	adj := make(map[string][]string, len(nodeIDs))
	inDeg := make(map[string]int, len(nodeIDs))
	outDeg := make(map[string]int, len(nodeIDs))
	edges := make([]PackageEdge, 0, len(edgesMap))
	for _, e := range edgesMap {
		edges = append(edges, *e)
		adj[e.From] = append(adj[e.From], e.To)
		outDeg[e.From]++
		inDeg[e.To]++
	}
	for k := range adj {
		sort.Strings(adj[k])
	}

	sccs := tarjanSCC(nodeIDs, adj)
	cycleComp := make(map[string]int)
	var cycles [][]string
	for _, comp := range sccs {
		if len(comp) < 2 {
			continue
		}
		sort.Strings(comp)
		compID := len(cycles) + 1
		for _, id := range comp {
			cycleComp[id] = compID
		}
		cycles = append(cycles, comp)
	}
	sort.Slice(cycles, func(i, j int) bool {
		return cycles[i][0] < cycles[j][0]
	})

	for i := range edges {
		cf := cycleComp[edges[i].From]
		ct := cycleComp[edges[i].To]
		if cf != 0 && cf == ct {
			edges[i].InCycle = true
		}
	}
	sort.Slice(edges, func(i, j int) bool {
		if edges[i].From != edges[j].From {
			return edges[i].From < edges[j].From
		}
		return edges[i].To < edges[j].To
	})

	nodes := make([]PackageNode, 0, len(nodeIDs))
	for _, d := range nodeIDs {
		acc := dirs[d]
		sort.Strings(acc.files)
		samples := acc.files
		if len(samples) > maxSampleFiles {
			samples = samples[:maxSampleFiles]
		}
		name := acc.goPkg
		if name == "" {
			if d == "." {
				name = "root"
			} else {
				name = path.Base(d)
			}
		}
		nodes = append(nodes, PackageNode{
			ID:            d,
			Name:          name,
			Dir:           d,
			Language:      dominantLanguage(acc.langCounts),
			FileCount:     len(acc.files),
			SymbolCount:   acc.symCount,
			ExportedCount: acc.expCount,
			InDegree:      inDeg[d],
			OutDegree:     outDeg[d],
			InCycle:       cycleComp[d] != 0,
			SampleFiles:   append([]string(nil), samples...),
		})
	}

	res.Nodes = nodes
	res.Edges = edges
	res.Cycles = cycles
	res.TotalPackages = len(nodes)
	res.TotalEdges = len(edges)
	res.CycleCount = len(cycles)
	return res
}

func packageDirOf(filePath string) string {
	d := path.Dir(filePath)
	if d == "" {
		return "."
	}
	return d
}

func dominantLanguage(counts map[string]int) string {
	bestLang := ""
	bestCount := -1
	for lang, c := range counts {
		if c > bestCount || (c == bestCount && lang < bestLang) {
			bestLang = lang
			bestCount = c
		}
	}
	return bestLang
}

func resolveGoImportDir(imp string, dirSet map[string]bool) string {
	imp = strings.TrimSpace(imp)
	if imp == "" {
		return ""
	}
	if dirSet[imp] {
		return imp
	}
	parts := strings.Split(imp, "/")
	if len(parts) < 2 {
		return ""
	}
	hasDomain := strings.Contains(parts[0], ".")
	// Try longest suffix first (e.g. "github.com/org/repo/server/internal/foo"
	// matches "server/internal/foo", and "example.com/pkg/a" matches "pkg/a" or "a").
	for i := 1; i < len(parts); i++ {
		rem := len(parts) - i
		if rem == 1 && !hasDomain {
			// Avoid false positives like stdlib "net/http" matching a local "http" dir.
			continue
		}
		suffix := strings.Join(parts[i:], "/")
		if dirSet[suffix] {
			return suffix
		}
	}
	return ""
}

func resolveTSImportDir(fromDir, imp string, dirSet map[string]bool, files map[string]*ParsedFile) string {
	imp = strings.TrimSpace(imp)
	if imp == "" {
		return ""
	}
	// Strip query/hash suffixes if any (e.g. "./foo.css?raw").
	if q := strings.IndexAny(imp, "?#"); q >= 0 {
		imp = imp[:q]
	}

	var candidate string
	switch {
	case strings.HasPrefix(imp, "./") || strings.HasPrefix(imp, "../") || imp == "." || imp == "..":
		if fromDir == "." {
			candidate = path.Clean(imp)
		} else {
			candidate = path.Clean(path.Join(fromDir, imp))
		}
	case strings.HasPrefix(imp, "@/") || strings.HasPrefix(imp, "~/"):
		trimmed := imp[2:]
		// Match against any dir ending in trimmed or path.Dir(trimmed).
		if dirSet[trimmed] {
			return trimmed
		}
		parent := path.Dir(trimmed)
		if parent != "." && dirSet[parent] {
			return parent
		}
		for d := range dirSet {
			if strings.HasSuffix(d, "/"+trimmed) {
				return d
			}
			if parent != "." && strings.HasSuffix(d, "/"+parent) {
				return d
			}
		}
		return ""
	default:
		return ""
	}

	candidate = strings.TrimPrefix(candidate, "./")
	if candidate == "" {
		candidate = "."
	}
	if dirSet[candidate] {
		return candidate
	}
	// If candidate points to a specific file (with or without extension), resolve its directory.
	for _, ext := range []string{"", ".ts", ".tsx", ".js", ".jsx", "/index.ts", "/index.tsx", "/index.js", "/index.jsx"} {
		full := candidate + ext
		if _, ok := files[full]; ok {
			d := packageDirOf(full)
			if dirSet[d] {
				return d
			}
		}
	}
	parent := packageDirOf(candidate)
	if dirSet[parent] {
		return parent
	}
	return ""
}

func resolveSwiftImportDirs(moduleName string, dirSet map[string]bool, baseToDirs map[string][]string) []string {
	moduleName = strings.TrimSpace(moduleName)
	if moduleName == "" {
		return nil
	}
	if dirSet[moduleName] {
		return []string{moduleName}
	}
	if matches := baseToDirs[moduleName]; len(matches) > 0 {
		return matches
	}
	return nil
}

func (idx *Index) resolveUniqueSymbolDir(ref Reference, lang string, dirSet map[string]bool) string {
	cands := idx.byName[strings.ToLower(ref.Symbol)]
	if len(cands) == 0 {
		return ""
	}
	var matchedDir string
	for _, symIdx := range cands {
		sym := idx.symbols[symIdx]
		if sym.Kind == KindPackage || !sym.Exported {
			continue
		}
		if sym.Language != lang {
			continue
		}
		if ref.Container != "" && sym.Container != "" && !strings.EqualFold(sym.Container, ref.Container) {
			continue
		}
		d := packageDirOf(sym.File)
		if !dirSet[d] {
			continue
		}
		if matchedDir == "" {
			matchedDir = d
		} else if matchedDir != d {
			// Ambiguous across multiple packages; skip to keep graph high-signal.
			return ""
		}
	}
	return matchedDir
}

// tarjanSCC computes all strongly connected components of a directed graph.
func tarjanSCC(nodes []string, adj map[string][]string) [][]string {
	var (
		index    = 0
		indices  = make(map[string]int, len(nodes))
		lowlink  = make(map[string]int, len(nodes))
		onStack  = make(map[string]bool, len(nodes))
		stack    []string
		result   [][]string
		strongCC func(v string)
	)

	strongCC = func(v string) {
		index++
		indices[v] = index
		lowlink[v] = index
		stack = append(stack, v)
		onStack[v] = true

		for _, w := range adj[v] {
			if indices[w] == 0 {
				strongCC(w)
				if lowlink[w] < lowlink[v] {
					lowlink[v] = lowlink[w]
				}
			} else if onStack[w] {
				if indices[w] < lowlink[v] {
					lowlink[v] = indices[w]
				}
			}
		}

		if lowlink[v] == indices[v] {
			var comp []string
			for {
				w := stack[len(stack)-1]
				stack = stack[:len(stack)-1]
				onStack[w] = false
				comp = append(comp, w)
				if w == v {
					break
				}
			}
			result = append(result, comp)
		}
	}

	for _, n := range nodes {
		if indices[n] == 0 {
			strongCC(n)
		}
	}
	return result
}

// BlastRadiusRequest configures a transitive reverse-reference impact analysis.
type BlastRadiusRequest struct {
	ChangedFiles []string `json:"changed_files,omitempty"`
	Symbol       string   `json:"symbol,omitempty"`
	Container    string   `json:"container,omitempty"`
	MaxDepth     int      `json:"max_depth,omitempty"`
}

// BlastImpactFile summarizes how a file is impacted by a change.
type BlastImpactFile struct {
	Path           string   `json:"path"`
	Language       string   `json:"language"`
	Role           string   `json:"role"` // "handler"|"service"|"ui"|"test"|"other"
	MinHop         int      `json:"min_hop"`
	TriggerSymbols []string `json:"trigger_symbols"`
	ReferenceCount int      `json:"reference_count"`
}

// BlastImpactSymbol describes a single caller or referencing symbol in the impact wave.
type BlastImpactSymbol struct {
	Symbol    string `json:"symbol"`
	Container string `json:"container,omitempty"`
	File      string `json:"file"`
	Line      int    `json:"line"`
	Hop       int    `json:"hop"`
	ViaSymbol string `json:"via_symbol"`
	Kind      string `json:"kind"`
}

// BlastRadiusResult captures direct and transitive callers, affected files, tests,
// and an aggregate risk score.
type BlastRadiusResult struct {
	Commit                string              `json:"commit"`
	SeedFiles             []string            `json:"seed_files"`
	SeedSymbols           []string            `json:"seed_symbols"`
	MaxDepth              int                 `json:"max_depth"`
	DirectCallers         []BlastImpactSymbol `json:"direct_callers"`
	TransitiveImpact      []BlastImpactSymbol `json:"transitive_impact"`
	AffectedFiles         []BlastImpactFile   `json:"affected_files"`
	AffectedTests         []string            `json:"affected_tests"`
	SuggestedTestCommands []string            `json:"suggested_test_commands,omitempty"`
	ImpactScore           int                 `json:"impact_score"`
	RiskLevel             string              `json:"risk_level"` // "low"|"medium"|"high"|"critical"
}

// BlastRadius runs a multi-hop BFS over reverse references starting from symbols
// in ChangedFiles and/or Symbol(+Container).
func (idx *Index) BlastRadius(req BlastRadiusRequest) BlastRadiusResult {
	maxDepth := req.MaxDepth
	if maxDepth <= 0 {
		maxDepth = defaultBlastMaxDepth
	}
	if maxDepth > maxBlastMaxDepth {
		maxDepth = maxBlastMaxDepth
	}

	res := BlastRadiusResult{
		SeedFiles:        []string{},
		SeedSymbols:      []string{},
		MaxDepth:         maxDepth,
		DirectCallers:    []BlastImpactSymbol{},
		TransitiveImpact: []BlastImpactSymbol{},
		AffectedFiles:    []BlastImpactFile{},
		AffectedTests:    []string{},
		RiskLevel:        RiskLow,
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit

	type queueItem struct {
		symbol    string
		container string
		file      string
		line      int
		hop       int
	}

	visited := make(map[string]bool)
	seedKeys := make(map[string]bool)
	var queue []queueItem

	seedFileSet := make(map[string]bool)
	seedSymSet := make(map[string]bool)

	enqueueSeed := func(sym, container, file string, line int) {
		sym = strings.TrimSpace(sym)
		if sym == "" {
			return
		}
		key := symbolVisitKey(sym, container)
		if visited[key] {
			return
		}
		visited[key] = true
		seedKeys[key] = true
		label := qualifiedSymbolName(container, sym)
		if !seedSymSet[label] {
			seedSymSet[label] = true
			res.SeedSymbols = append(res.SeedSymbols, label)
		}
		queue = append(queue, queueItem{
			symbol:    sym,
			container: container,
			file:      file,
			line:      line,
			hop:       0,
		})
	}

	for _, f := range req.ChangedFiles {
		norm := normalizeRelPath(f)
		if norm == "" {
			continue
		}
		if !seedFileSet[norm] {
			seedFileSet[norm] = true
			res.SeedFiles = append(res.SeedFiles, norm)
		}
		for _, symIdx := range idx.byFile[norm] {
			s := idx.symbols[symIdx]
			if s.Kind == KindPackage {
				continue
			}
			enqueueSeed(s.Name, s.Container, s.File, s.Line)
		}
	}

	if target := strings.TrimSpace(req.Symbol); target != "" {
		cont := strings.TrimSpace(req.Container)
		matched := false
		for _, symIdx := range idx.byName[strings.ToLower(target)] {
			s := idx.symbols[symIdx]
			if s.Kind == KindPackage {
				continue
			}
			if cont != "" && !strings.EqualFold(s.Container, cont) {
				continue
			}
			matched = true
			if s.File != "" && !seedFileSet[s.File] {
				seedFileSet[s.File] = true
				res.SeedFiles = append(res.SeedFiles, s.File)
			}
			enqueueSeed(s.Name, s.Container, s.File, s.Line)
		}
		if !matched {
			enqueueSeed(target, cont, "", 0)
		}
	}

	sort.Strings(res.SeedFiles)
	sort.Strings(res.SeedSymbols)

	type impactFileAcc struct {
		path     string
		lang     string
		role     string
		minHop   int
		triggers map[string]bool
		refCount int
	}
	affectedFiles := make(map[string]*impactFileAcc)
	seenImpact := make(map[string]bool)

	for len(queue) > 0 {
		cur := queue[0]
		queue = queue[1:]
		if cur.hop >= maxDepth {
			continue
		}
		nextHop := cur.hop + 1
		refs := idx.refsBySymbol[strings.ToLower(cur.symbol)]
		viaLabel := qualifiedSymbolName(cur.container, cur.symbol)

		for _, ref := range refs {
			// Skip self-reference on the exact definition line.
			if cur.file != "" && ref.File == cur.file && cur.line > 0 && ref.Line == cur.line {
				continue
			}

			callerCont, callerName, callerLine := idx.resolveEnclosingCaller(ref)
			if callerName == "" {
				callerName = ref.Caller
			}
			// Skip direct self-recursion or references from another seed symbol (hop 0).
			if cur.file != "" && ref.File == cur.file && strings.EqualFold(callerName, cur.symbol) &&
				(cur.container == "" || strings.EqualFold(callerCont, cur.container)) {
				continue
			}
			if callerName != "" && seedKeys[symbolVisitKey(callerName, callerCont)] {
				continue
			}

			impactSym := BlastImpactSymbol{
				Symbol:    callerName,
				Container: callerCont,
				File:      ref.File,
				Line:      ref.Line,
				Hop:       nextHop,
				ViaSymbol: viaLabel,
				Kind:      ref.Kind,
			}
			if impactSym.Symbol == "" {
				impactSym.Symbol = path.Base(ref.File)
			}

			dedupKey := strings.ToLower(impactSym.File) + ":" +
				strings.ToLower(impactSym.Container) + "." + strings.ToLower(impactSym.Symbol) +
				"@" + strings.ToLower(viaLabel)
			if !seenImpact[dedupKey] {
				seenImpact[dedupKey] = true
				if nextHop == 1 {
					res.DirectCallers = append(res.DirectCallers, impactSym)
				} else {
					res.TransitiveImpact = append(res.TransitiveImpact, impactSym)
				}
			}

			// Track affected file stats.
			acc := affectedFiles[ref.File]
			if acc == nil {
				lang := ""
				if pf := idx.files[ref.File]; pf != nil {
					lang = pf.Language
				}
				acc = &impactFileAcc{
					path:     ref.File,
					lang:     lang,
					role:     classifyFileRole(ref.File),
					minHop:   nextHop,
					triggers: make(map[string]bool),
				}
				affectedFiles[ref.File] = acc
			}
			if nextHop < acc.minHop {
				acc.minHop = nextHop
			}
			acc.triggers[viaLabel] = true
			acc.refCount++

			// Enqueue enclosing caller for transitive hops.
			if callerName != "" && nextHop < maxDepth {
				visitKey := symbolVisitKey(callerName, callerCont)
				if !visited[visitKey] {
					visited[visitKey] = true
					queue = append(queue, queueItem{
						symbol:    callerName,
						container: callerCont,
						file:      ref.File,
						line:      callerLine,
						hop:       nextHop,
					})
				}
			}
		}
	}

	sortImpactSymbols := func(list []BlastImpactSymbol) {
		sort.Slice(list, func(i, j int) bool {
			if list[i].Hop != list[j].Hop {
				return list[i].Hop < list[j].Hop
			}
			if list[i].File != list[j].File {
				return list[i].File < list[j].File
			}
			if list[i].Line != list[j].Line {
				return list[i].Line < list[j].Line
			}
			return list[i].Symbol < list[j].Symbol
		})
	}
	sortImpactSymbols(res.DirectCallers)
	sortImpactSymbols(res.TransitiveImpact)

	hasHandlerOrUI := false
	affectedTestSet := make(map[string]bool)
	for _, acc := range affectedFiles {
		triggers := make([]string, 0, len(acc.triggers))
		for t := range acc.triggers {
			triggers = append(triggers, t)
		}
		sort.Strings(triggers)
		res.AffectedFiles = append(res.AffectedFiles, BlastImpactFile{
			Path:           acc.path,
			Language:       acc.lang,
			Role:           acc.role,
			MinHop:         acc.minHop,
			TriggerSymbols: triggers,
			ReferenceCount: acc.refCount,
		})
		if acc.role == RoleTest {
			affectedTestSet[acc.path] = true
		}
		if acc.role == RoleHandler || acc.role == RoleUI {
			hasHandlerOrUI = true
		}
	}

	// Include directly modified test files and sibling test files of changed
	// source files so callers (PR gates and personas) never miss tests that
	// exercise a file without directly referencing a changed helper symbol.
	for _, sf := range res.SeedFiles {
		if isTestFile(sf) {
			affectedTestSet[sf] = true
			continue
		}
		for _, sib := range idx.siblingTestFiles(sf) {
			affectedTestSet[sib] = true
		}
	}
	for tf := range affectedTestSet {
		res.AffectedTests = append(res.AffectedTests, tf)
	}

	sort.Slice(res.AffectedFiles, func(i, j int) bool {
		if res.AffectedFiles[i].MinHop != res.AffectedFiles[j].MinHop {
			return res.AffectedFiles[i].MinHop < res.AffectedFiles[j].MinHop
		}
		return res.AffectedFiles[i].Path < res.AffectedFiles[j].Path
	})
	sort.Strings(res.AffectedTests)
	res.SuggestedTestCommands = idx.suggestTestCommands(res.AffectedTests)

	score := len(res.DirectCallers)*3 + len(res.TransitiveImpact)*2 + len(res.AffectedFiles)*5
	if hasHandlerOrUI && score > 0 {
		score += 10
	}
	res.ImpactScore = score
	switch {
	case score >= 60:
		res.RiskLevel = RiskCritical
	case score >= 30:
		res.RiskLevel = RiskHigh
	case score >= 10:
		res.RiskLevel = RiskMedium
	default:
		res.RiskLevel = RiskLow
	}

	return res
}

func (idx *Index) resolveEnclosingCaller(ref Reference) (container, name string, line int) {
	if ref.Caller != "" {
		if dot := strings.LastIndexByte(ref.Caller, '.'); dot >= 0 {
			container = ref.Caller[:dot]
			name = ref.Caller[dot+1:]
		} else {
			name = ref.Caller
		}
		// Try to match definition line in ref.File for self-ref filtering.
		for _, symIdx := range idx.byFile[ref.File] {
			s := idx.symbols[symIdx]
			if strings.EqualFold(s.Name, name) && (container == "" || strings.EqualFold(s.Container, container)) {
				return s.Container, s.Name, s.Line
			}
		}
		return container, name, ref.Line
	}

	// Fallback: find tightest enclosing non-package symbol in ref.File.
	bestSpan := int(^uint(0) >> 1)
	for _, symIdx := range idx.byFile[ref.File] {
		s := idx.symbols[symIdx]
		if s.Kind == KindPackage {
			continue
		}
		if s.Line <= ref.Line && (s.EndLine == 0 || ref.Line <= s.EndLine) {
			span := s.EndLine - s.Line
			if s.EndLine == 0 {
				span = ref.Line - s.Line + 10000
			}
			if span < bestSpan {
				bestSpan = span
				container = s.Container
				name = s.Name
				line = s.Line
			}
		}
	}
	return container, name, line
}

func symbolVisitKey(sym, container string) string {
	if container != "" {
		return strings.ToLower(container) + "." + strings.ToLower(sym)
	}
	return strings.ToLower(sym)
}

func qualifiedSymbolName(container, sym string) string {
	if container != "" {
		return container + "." + sym
	}
	return sym
}

func isTestFile(p string) bool {
	lower := strings.ToLower(p)
	base := path.Base(lower)
	if strings.HasSuffix(base, "_test.go") ||
		strings.HasSuffix(base, "tests.swift") ||
		strings.HasSuffix(base, "test.swift") ||
		strings.Contains(base, ".test.") ||
		strings.Contains(base, ".spec.") {
		return true
	}
	if strings.Contains(lower, "/__tests__/") || strings.HasPrefix(lower, "tests/") || strings.Contains(lower, "/tests/") {
		return true
	}
	return false
}

// siblingTestFiles finds indexed test files that correspond directly by name
// to a changed source file (e.g. foo.go -> foo_test.go, Foo.swift -> FooTests.swift).
func (idx *Index) siblingTestFiles(srcPath string) []string {
	if idx == nil || srcPath == "" {
		return nil
	}
	ext := path.Ext(srcPath)
	lowerExt := strings.ToLower(ext)
	dir := path.Dir(srcPath)
	base := path.Base(srcPath)
	stem := strings.TrimSuffix(base, ext)
	if stem == "" {
		return nil
	}

	var out []string
	switch lowerExt {
	case ".go":
		cand := path.Join(dir, stem+"_test.go")
		if idx.files[cand] != nil {
			out = append(out, cand)
		}
	case ".swift":
		wantA := strings.ToLower(stem + "tests.swift")
		wantB := strings.ToLower(stem + "test.swift")
		for p := range idx.files {
			if !isTestFile(p) {
				continue
			}
			b := strings.ToLower(path.Base(p))
			if b == wantA || b == wantB {
				out = append(out, p)
			}
		}
		sort.Strings(out)
	case ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs":
		for _, suffix := range []string{".test" + ext, ".spec" + ext} {
			cand := path.Join(dir, stem+suffix)
			if idx.files[cand] != nil {
				out = append(out, cand)
			}
		}
	}
	return out
}

// suggestTestCommands formats ready-to-run targeted test commands from the
// indexed symbols of affected test files (Go -run, Swift --filter, Node --test).
func (idx *Index) suggestTestCommands(affectedTests []string) []string {
	if idx == nil || len(affectedTests) == 0 {
		return nil
	}

	type goPkgKey struct {
		mod string
		pkg string
	}
	goFuncs := make(map[goPkgKey]map[string]bool)
	goPkgsSeen := make(map[goPkgKey]bool)
	swiftSuites := make(map[string]map[string]bool)
	swiftRootsSeen := make(map[string]bool)
	var nodeTests []string

	for _, tf := range affectedTests {
		lower := strings.ToLower(tf)
		switch {
		case strings.HasSuffix(lower, "_test.go"):
			mod := ""
			rel := tf
			if strings.HasPrefix(tf, "server/") {
				mod = "server"
				rel = strings.TrimPrefix(tf, "server/")
			}
			dir := path.Dir(rel)
			pkg := "."
			if dir != "." && dir != "" {
				pkg = "./" + dir
			}
			k := goPkgKey{mod: mod, pkg: pkg}
			goPkgsSeen[k] = true
			if goFuncs[k] == nil {
				goFuncs[k] = make(map[string]bool)
			}
			for _, symIdx := range idx.byFile[tf] {
				s := idx.symbols[symIdx]
				if s.Kind == KindFunc && s.Container == "" && strings.HasPrefix(s.Name, "Test") && len(s.Name) > 4 {
					goFuncs[k][s.Name] = true
				}
			}
		case strings.HasSuffix(lower, "tests.swift") || strings.HasSuffix(lower, "test.swift"):
			pkgRoot := ""
			if before, _, ok := strings.Cut(tf, "/Tests/"); ok {
				pkgRoot = before
			}
			swiftRootsSeen[pkgRoot] = true
			if swiftSuites[pkgRoot] == nil {
				swiftSuites[pkgRoot] = make(map[string]bool)
			}
			found := false
			for _, symIdx := range idx.byFile[tf] {
				s := idx.symbols[symIdx]
				if (s.Kind == KindClass || s.Kind == KindStruct) && s.Container == "" &&
					(strings.HasSuffix(s.Name, "Tests") || strings.HasSuffix(s.Name, "Test")) {
					swiftSuites[pkgRoot][s.Name] = true
					found = true
				}
			}
			if !found {
				stem := strings.TrimSuffix(path.Base(tf), path.Ext(tf))
				if stem != "" {
					swiftSuites[pkgRoot][stem] = true
				}
			}
		case strings.HasSuffix(lower, ".test.mjs"):
			nodeTests = append(nodeTests, tf)
		}
	}

	var cmds []string

	goKeys := make([]goPkgKey, 0, len(goPkgsSeen))
	for k := range goPkgsSeen {
		goKeys = append(goKeys, k)
	}
	sort.Slice(goKeys, func(i, j int) bool {
		if goKeys[i].mod != goKeys[j].mod {
			return goKeys[i].mod < goKeys[j].mod
		}
		return goKeys[i].pkg < goKeys[j].pkg
	})
	for _, k := range goKeys {
		funcs := make([]string, 0, len(goFuncs[k]))
		for fn := range goFuncs[k] {
			funcs = append(funcs, fn)
		}
		sort.Strings(funcs)
		prefix := "go test"
		if k.mod != "" {
			prefix = "go -C " + k.mod + " test"
		}
		if len(funcs) > 0 && len(funcs) <= 40 {
			cmds = append(cmds, prefix+" "+k.pkg+" -run '^("+strings.Join(funcs, "|")+")$'")
		} else {
			cmds = append(cmds, prefix+" "+k.pkg)
		}
	}

	swiftRoots := make([]string, 0, len(swiftRootsSeen))
	for r := range swiftRootsSeen {
		swiftRoots = append(swiftRoots, r)
	}
	sort.Strings(swiftRoots)
	for _, r := range swiftRoots {
		suites := make([]string, 0, len(swiftSuites[r]))
		for s := range swiftSuites[r] {
			suites = append(suites, s)
		}
		sort.Strings(suites)
		cmd := "swift test"
		if r != "" {
			cmd += " --package-path " + r
		}
		if len(suites) > 0 && len(suites) <= 30 {
			cmd += " --filter '" + strings.Join(suites, "|") + "'"
		}
		cmds = append(cmds, cmd)
	}

	if len(nodeTests) > 0 {
		sort.Strings(nodeTests)
		cmds = append(cmds, "node --test "+strings.Join(nodeTests, " "))
	}

	return cmds
}

func classifyFileRole(p string) string {
	if isTestFile(p) {
		return RoleTest
	}
	lower := strings.ToLower(p)
	if strings.Contains(lower, "httpapi") ||
		strings.Contains(lower, "agentapi") ||
		strings.Contains(lower, "/routes") ||
		strings.HasPrefix(lower, "routes/") ||
		strings.Contains(lower, "/handlers") ||
		strings.HasPrefix(lower, "handlers/") {
		return RoleHandler
	}
	if strings.Contains(p, "macos/Sources/Vesper/Native") ||
		strings.HasPrefix(lower, "web/") ||
		strings.Contains(lower, "/web/") ||
		strings.Contains(lower, "/components/") ||
		strings.Contains(lower, "/views/") ||
		strings.HasSuffix(lower, ".tsx") ||
		strings.HasSuffix(lower, ".jsx") {
		return RoleUI
	}
	if strings.Contains(lower, "internal/") ||
		strings.Contains(lower, "/services/") ||
		strings.HasPrefix(lower, "services/") {
		return RoleService
	}
	return RoleOther
}

// DeadSymbolsRequest configures dead-code detection.
type DeadSymbolsRequest struct {
	PathPrefix   string `json:"path_prefix,omitempty"`
	Language     string `json:"language,omitempty"`
	IncludeTests bool   `json:"include_tests,omitempty"`
	Limit        int    `json:"limit,omitempty"`
}

// DeadSymbol describes an exported symbol with zero external references.
type DeadSymbol struct {
	Symbol    string `json:"symbol"`
	Kind      string `json:"kind"`
	Container string `json:"container,omitempty"`
	File      string `json:"file"`
	Line      int    `json:"line"`
	Language  string `json:"language"`
	Signature string `json:"signature,omitempty"`
}

// DeadSymbolsResult holds the dead-code scan results.
type DeadSymbolsResult struct {
	Commit  string       `json:"commit"`
	Total   int          `json:"total"`
	Symbols []DeadSymbol `json:"symbols"`
}

// DeadSymbols finds exported non-package symbols with zero references outside
// their own file+line, excluding entrypoints, interface/protocol methods, and
// (by default) test files.
func (idx *Index) DeadSymbols(req DeadSymbolsRequest) DeadSymbolsResult {
	res := DeadSymbolsResult{
		Symbols: []DeadSymbol{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit

	prefix := normalizePathPrefix(req.PathPrefix)
	langFilter := strings.ToLower(strings.TrimSpace(req.Language))
	limit := clampLimit(req.Limit, defaultDeadLimit, maxDeadLimit)

	// Collect all interface/protocol method names and containers that implement any interface/protocol.
	ifaceMethodNames := make(map[string]bool)
	conformingContainers := make(map[string]bool)
	for _, s := range idx.symbols {
		if (s.Kind == KindInterface || s.Kind == KindProtocol) && len(s.Methods) > 0 {
			for _, m := range s.Methods {
				ifaceMethodNames[m] = true
			}
		}
		if len(s.Implements) > 0 && s.Name != "" {
			conformingContainers[strings.ToLower(s.Name)] = true
		}
	}

	var dead []DeadSymbol
	for _, sym := range idx.symbols {
		if !sym.Exported || sym.Kind == KindPackage {
			continue
		}
		if prefix != "" && !hasPathPrefix(sym.File, prefix) {
			continue
		}
		if langFilter != "" && strings.ToLower(sym.Language) != langFilter {
			continue
		}
		if !req.IncludeTests && isTestFile(sym.File) {
			continue
		}
		if isEntrypointSymbol(sym) {
			continue
		}
		if sym.Kind == KindMethod {
			if ifaceMethodNames[sym.Name] {
				continue
			}
			if sym.Container != "" && conformingContainers[strings.ToLower(sym.Container)] {
				continue
			}
		}

		if idx.hasExternalRef(sym) {
			continue
		}

		dead = append(dead, DeadSymbol{
			Symbol:    sym.Name,
			Kind:      sym.Kind,
			Container: sym.Container,
			File:      sym.File,
			Line:      sym.Line,
			Language:  sym.Language,
			Signature: sym.Signature,
		})
	}

	sort.Slice(dead, func(i, j int) bool {
		if dead[i].File != dead[j].File {
			return dead[i].File < dead[j].File
		}
		if dead[i].Line != dead[j].Line {
			return dead[i].Line < dead[j].Line
		}
		return dead[i].Symbol < dead[j].Symbol
	})

	res.Total = len(dead)
	if len(dead) > limit {
		dead = dead[:limit]
	}
	res.Symbols = dead
	return res
}

func isEntrypointSymbol(sym Symbol) bool {
	switch sym.Name {
	case "main", "init", "constructor":
		return true
	}
	for _, p := range []string{"Test", "Benchmark", "Example", "Fuzz"} {
		if strings.HasPrefix(sym.Name, p) {
			return true
		}
	}
	return false
}

func (idx *Index) hasExternalRef(sym Symbol) bool {
	refs := idx.refsBySymbol[strings.ToLower(sym.Name)]
	for _, r := range refs {
		if r.File == sym.File && r.Line == sym.Line {
			continue
		}
		return true
	}
	return false
}

// SymbolCallerGroup groups references to a symbol by referencing file.
type SymbolCallerGroup struct {
	File       string      `json:"file"`
	Role       string      `json:"role"`
	References []Reference `json:"references"`
}

// SymbolTreeResult combines resolved symbol definitions (including members and
// implementers) with callers grouped by file.
type SymbolTreeResult struct {
	Commit       string              `json:"commit"`
	Symbol       string              `json:"symbol"`
	Container    string              `json:"container,omitempty"`
	Definitions  []DefinitionDetail  `json:"definitions"`
	TotalCallers int                 `json:"total_callers"`
	CallerGroups []SymbolCallerGroup `json:"caller_groups"`
}

// SymbolTree resolves definitions, members, implementers, and file-grouped
// callers for a symbol.
func (idx *Index) SymbolTree(symbol, container, pathHint string) SymbolTreeResult {
	res := SymbolTreeResult{
		Symbol:       strings.TrimSpace(symbol),
		Container:    strings.TrimSpace(container),
		Definitions:  []DefinitionDetail{},
		CallerGroups: []SymbolCallerGroup{},
	}
	if idx == nil || res.Symbol == "" {
		return res
	}
	res.Commit = idx.Commit

	defs := idx.QueryDefinition(DefinitionQuery{
		Symbol:    res.Symbol,
		Container: res.Container,
		PathHint:  pathHint,
	})
	res.Definitions = defs.Definitions

	callers := idx.QueryCallers(CallersQuery{
		Symbol:    res.Symbol,
		Container: res.Container,
		Limit:     maxCallersLimit,
	})
	res.TotalCallers = callers.Total

	byFile := make(map[string][]Reference)
	var files []string
	for _, ref := range callers.References {
		if _, exists := byFile[ref.File]; !exists {
			files = append(files, ref.File)
		}
		byFile[ref.File] = append(byFile[ref.File], ref)
	}
	sort.Strings(files)

	groups := make([]SymbolCallerGroup, 0, len(files))
	for _, f := range files {
		refs := byFile[f]
		sort.Slice(refs, func(i, j int) bool {
			return refs[i].Line < refs[j].Line
		})
		groups = append(groups, SymbolCallerGroup{
			File:       f,
			Role:       classifyFileRole(f),
			References: refs,
		})
	}
	res.CallerGroups = groups
	return res
}
