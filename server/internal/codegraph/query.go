package codegraph

import (
	"path"
	"sort"
	"strings"
	"unicode"
)

const (
	defaultSymbolsLimit    = 40
	maxSymbolsLimit        = 200
	defaultDefinitionLimit = 20
	maxDefinitionLimit     = 100
	defaultCallersLimit    = 60
	maxCallersLimit        = 200
)

// SymbolsQuery searches for symbol declarations in an Index.
type SymbolsQuery struct {
	Query        string `json:"query,omitempty"`
	Kind         string `json:"kind,omitempty"`
	PathPrefix   string `json:"path_prefix,omitempty"`
	ExportedOnly bool   `json:"exported_only,omitempty"`
	Limit        int    `json:"limit,omitempty"`
}

// SymbolsResult holds ranked symbol search results.
type SymbolsResult struct {
	Commit     string   `json:"commit"`
	DirtyFiles int      `json:"dirty_files"`
	CacheHit   bool     `json:"cache_hit"`
	Total      int      `json:"total"`
	Symbols    []Symbol `json:"symbols"`
}

// DefinitionQuery resolves symbol definitions along with their members and implementers.
type DefinitionQuery struct {
	Symbol    string `json:"symbol"`
	Container string `json:"container,omitempty"`
	PathHint  string `json:"path_hint,omitempty"`
	Limit     int    `json:"limit,omitempty"`
}

// DefinitionDetail enriches a Symbol with its declared members and conforming implementers.
type DefinitionDetail struct {
	Symbol
	Members      []Symbol `json:"members,omitempty"`
	Implementers []Symbol `json:"implementers,omitempty"`
}

// DefinitionResult holds resolved definitions for a DefinitionQuery.
type DefinitionResult struct {
	Commit      string             `json:"commit"`
	Definitions []DefinitionDetail `json:"definitions"`
}

// CallersQuery finds call sites and references to a target symbol.
type CallersQuery struct {
	Symbol     string `json:"symbol"`
	Container  string `json:"container,omitempty"`
	PathPrefix string `json:"path_prefix,omitempty"`
	Limit      int    `json:"limit,omitempty"`
}

// CallersResult holds ranked references to a target symbol.
type CallersResult struct {
	Commit     string      `json:"commit"`
	Total      int         `json:"total"`
	References []Reference `json:"references"`
}

// QuerySymbols searches and ranks symbols matching q.
func (idx *Index) QuerySymbols(q SymbolsQuery) SymbolsResult {
	res := SymbolsResult{
		Symbols: []Symbol{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit
	res.DirtyFiles = idx.DirtyFiles

	limit := clampLimit(q.Limit, defaultSymbolsLimit, maxSymbolsLimit)
	query := strings.TrimSpace(q.Query)
	queryLower := strings.ToLower(query)
	kindFilter := strings.ToLower(strings.TrimSpace(q.Kind))
	pathPrefix := normalizePathPrefix(q.PathPrefix)

	type scored struct {
		sym  Symbol
		rank int
	}
	var matches []scored

	for _, sym := range idx.symbols {
		if q.ExportedOnly && !sym.Exported {
			continue
		}
		if kindFilter != "" && strings.ToLower(sym.Kind) != kindFilter {
			continue
		}
		if pathPrefix != "" && !hasPathPrefix(sym.File, pathPrefix) {
			continue
		}

		rank := 0
		if query != "" {
			var ok bool
			rank, ok = matchSymbolQuery(sym, query, queryLower)
			if !ok {
				continue
			}
		}
		matches = append(matches, scored{sym: sym, rank: rank})
	}

	sort.Slice(matches, func(i, j int) bool {
		a, b := matches[i], matches[j]
		if a.rank != b.rank {
			return a.rank < b.rank
		}
		if a.sym.Exported != b.sym.Exported {
			return a.sym.Exported
		}
		if len(a.sym.Name) != len(b.sym.Name) {
			return len(a.sym.Name) < len(b.sym.Name)
		}
		if a.sym.File != b.sym.File {
			return a.sym.File < b.sym.File
		}
		return a.sym.Line < b.sym.Line
	})

	res.Total = len(matches)
	if len(matches) > limit {
		matches = matches[:limit]
	}
	res.Symbols = make([]Symbol, len(matches))
	for i, m := range matches {
		res.Symbols[i] = m.sym
	}
	return res
}

// QueryDefinition resolves definitions of q.Symbol along with their members and implementers.
func (idx *Index) QueryDefinition(q DefinitionQuery) DefinitionResult {
	res := DefinitionResult{
		Definitions: []DefinitionDetail{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit

	target := strings.TrimSpace(q.Symbol)
	if target == "" {
		return res
	}
	containerFilter := strings.TrimSpace(q.Container)
	pathHint := normalizeRelPath(q.PathHint)
	limit := clampLimit(q.Limit, defaultDefinitionLimit, maxDefinitionLimit)

	candIndices := idx.byName[strings.ToLower(target)]
	if len(candIndices) == 0 {
		return res
	}

	type scoredDef struct {
		idx      int
		sym      Symbol
		caseRank int
		pathRank int
		extRank  int
	}
	var cands []scoredDef
	for _, symIdx := range candIndices {
		sym := idx.symbols[symIdx]
		if containerFilter != "" && !strings.EqualFold(sym.Container, containerFilter) {
			continue
		}
		caseRank := 1
		if sym.Name == target {
			caseRank = 0
		}
		pathRank := pathHintRank(sym.File, pathHint)
		extRank := 0
		if sym.Kind == KindExtension {
			extRank = 1
		}
		cands = append(cands, scoredDef{
			idx:      symIdx,
			sym:      sym,
			caseRank: caseRank,
			pathRank: pathRank,
			extRank:  extRank,
		})
	}

	sort.Slice(cands, func(i, j int) bool {
		a, b := cands[i], cands[j]
		if a.caseRank != b.caseRank {
			return a.caseRank < b.caseRank
		}
		if a.pathRank != b.pathRank {
			return a.pathRank < b.pathRank
		}
		if a.extRank != b.extRank {
			return a.extRank < b.extRank
		}
		if a.sym.Exported != b.sym.Exported {
			return a.sym.Exported
		}
		if a.sym.File != b.sym.File {
			return a.sym.File < b.sym.File
		}
		return a.sym.Line < b.sym.Line
	})

	if len(cands) > limit {
		cands = cands[:limit]
	}

	res.Definitions = make([]DefinitionDetail, 0, len(cands))
	for _, c := range cands {
		detail := DefinitionDetail{
			Symbol: c.sym,
		}

		// Collect declared members of this type/container.
		if isContainerKind(c.sym.Kind) {
			memberIndices := idx.byContainer[strings.ToLower(c.sym.Name)]
			defDir := path.Dir(c.sym.File)
			for _, mIdx := range memberIndices {
				m := idx.symbols[mIdx]
				if m.Language != c.sym.Language {
					continue
				}
				if c.sym.Language == LangGo && path.Dir(m.File) != defDir {
					continue
				}
				detail.Members = append(detail.Members, m)
			}
			sort.Slice(detail.Members, func(i, j int) bool {
				if detail.Members[i].File != detail.Members[j].File {
					return detail.Members[i].File < detail.Members[j].File
				}
				return detail.Members[i].Line < detail.Members[j].Line
			})
		}

		// Collect conforming implementers for interfaces/protocols/base classes.
		if c.sym.Kind == KindInterface || c.sym.Kind == KindProtocol || c.sym.Kind == KindClass {
			var implIndices []int
			if c.sym.Language == LangGo && c.sym.Kind == KindInterface {
				implIndices = idx.implementersBySym[c.idx]
			} else {
				implIndices = idx.implementers[strings.ToLower(c.sym.Name)]
			}
			for _, implIdx := range implIndices {
				if implIdx == c.idx {
					continue
				}
				implSym := idx.symbols[implIdx]
				if implSym.Language != c.sym.Language {
					continue
				}
				detail.Implementers = append(detail.Implementers, implSym)
			}
			sort.Slice(detail.Implementers, func(i, j int) bool {
				if detail.Implementers[i].File != detail.Implementers[j].File {
					return detail.Implementers[i].File < detail.Implementers[j].File
				}
				return detail.Implementers[i].Line < detail.Implementers[j].Line
			})
		}

		res.Definitions = append(res.Definitions, detail)
	}

	return res
}

// QueryCallers finds call sites and references to q.Symbol.
func (idx *Index) QueryCallers(q CallersQuery) CallersResult {
	res := CallersResult{
		References: []Reference{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit

	target := strings.TrimSpace(q.Symbol)
	if target == "" {
		return res
	}
	container := strings.TrimSpace(q.Container)
	pathPrefix := normalizePathPrefix(q.PathPrefix)
	limit := clampLimit(q.Limit, defaultCallersLimit, maxCallersLimit)

	rawRefs := idx.refsBySymbol[strings.ToLower(target)]
	if len(rawRefs) == 0 {
		return res
	}

	type scoredRef struct {
		ref      Reference
		contRank int
		caseRank int
		kindRank int
	}
	var matches []scoredRef
	for _, ref := range rawRefs {
		if pathPrefix != "" && !hasPathPrefix(ref.File, pathPrefix) {
			continue
		}
		contRank := 0
		if container != "" {
			if strings.EqualFold(ref.Container, container) {
				contRank = 0
			} else if ref.Container == "" {
				contRank = 1
			} else {
				contRank = 2
			}
		}
		caseRank := 1
		if ref.Symbol == target {
			caseRank = 0
		}
		kindRank := refKindRank(ref.Kind)
		matches = append(matches, scoredRef{
			ref:      ref,
			contRank: contRank,
			caseRank: caseRank,
			kindRank: kindRank,
		})
	}

	sort.Slice(matches, func(i, j int) bool {
		a, b := matches[i], matches[j]
		if a.contRank != b.contRank {
			return a.contRank < b.contRank
		}
		if a.caseRank != b.caseRank {
			return a.caseRank < b.caseRank
		}
		if a.kindRank != b.kindRank {
			return a.kindRank < b.kindRank
		}
		if a.ref.File != b.ref.File {
			return a.ref.File < b.ref.File
		}
		return a.ref.Line < b.ref.Line
	})

	res.Total = len(matches)
	if len(matches) > limit {
		matches = matches[:limit]
	}
	res.References = make([]Reference, len(matches))
	for i, m := range matches {
		res.References[i] = m.ref
	}
	return res
}

func clampLimit(val, def, max int) int {
	if val <= 0 {
		return def
	}
	if val > max {
		return max
	}
	return val
}

func normalizePathPrefix(prefix string) string {
	prefix = strings.TrimSpace(prefix)
	if prefix == "" {
		return ""
	}
	return strings.TrimPrefix(normalizeRelPath(prefix), "/")
}

func hasPathPrefix(filePath, prefix string) bool {
	if filePath == prefix {
		return true
	}
	if strings.HasSuffix(prefix, "/") {
		return strings.HasPrefix(filePath, prefix)
	}
	return strings.HasPrefix(filePath, prefix+"/") || strings.HasPrefix(filePath, prefix)
}

func pathHintRank(filePath, hint string) int {
	if hint == "" {
		return 0
	}
	if filePath == hint {
		return 0
	}
	if path.Dir(filePath) == path.Dir(hint) {
		return 1
	}
	if strings.HasPrefix(filePath, hint) || strings.HasPrefix(hint, path.Dir(filePath)+"/") {
		return 2
	}
	return 3
}

func isContainerKind(kind string) bool {
	switch kind {
	case KindStruct, KindInterface, KindClass, KindEnum, KindActor, KindProtocol, KindExtension, KindType:
		return true
	default:
		return false
	}
}

func refKindRank(kind string) int {
	switch kind {
	case RefKindCall:
		return 0
	case RefKindConformance:
		return 1
	default:
		return 2
	}
}

func matchSymbolQuery(sym Symbol, query, queryLower string) (int, bool) {
	name := sym.Name
	nameLower := strings.ToLower(name)
	qualified := name
	qualifiedLower := nameLower
	if sym.Container != "" {
		qualified = sym.Container + "." + name
		qualifiedLower = strings.ToLower(qualified)
	}

	if name == query || qualified == query {
		return 0, true
	}
	if nameLower == queryLower || qualifiedLower == queryLower {
		return 1, true
	}
	if strings.HasPrefix(name, query) || strings.HasPrefix(qualified, query) {
		return 2, true
	}
	if strings.HasPrefix(nameLower, queryLower) || strings.HasPrefix(qualifiedLower, queryLower) {
		return 3, true
	}
	if matchCamelOrBoundary(name, queryLower) {
		return 4, true
	}
	if strings.Contains(nameLower, queryLower) {
		return 5, true
	}
	if sym.Container != "" && strings.Contains(qualifiedLower, queryLower) {
		return 6, true
	}
	return 0, false
}

// matchCamelOrBoundary matches initials/camelCase humps or underscore-separated
// tokens (e.g. "qs" or "qsym" matches "QuerySymbols").
func matchCamelOrBoundary(name, queryLower string) bool {
	if len(queryLower) < 2 {
		return false
	}
	var initials []rune
	var prev rune
	for i, r := range name {
		if i == 0 || prev == '_' || (unicode.IsUpper(r) && !unicode.IsUpper(prev)) {
			initials = append(initials, unicode.ToLower(r))
		}
		prev = r
	}
	if len(initials) < len(queryLower) {
		return false
	}
	qi := 0
	qRunes := []rune(queryLower)
	for _, r := range initials {
		if r == qRunes[qi] {
			qi++
			if qi == len(qRunes) {
				return true
			}
		}
	}
	return false
}
