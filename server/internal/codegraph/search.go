package codegraph

import (
	"cmp"
	"container/list"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"hash/fnv"
	"math"
	"slices"
	"strings"
	"sync"
	"unicode"
)

const (
	defaultSearchLimit        = 20
	maxSearchLimit            = 100
	defaultVectorCacheEntries = 32768
	searchRRFK                = 60.0
	minCodeSemanticSim        = 0.14
	embedBatchSize            = 256
	maxSemanticSymbols        = 6000
	searchCandidatePool       = 200
)

// Embedder turns texts into dense float32 vectors locally. It intentionally
// matches semantic.Embedder so callers can pass Apple's native vesper-embed
// (NativeMacEmbedder) or LocalConceptEmbedder directly without coupling
// codegraph to the database/store packages.
type Embedder interface {
	Model() string
	Dim() int
	Embed(ctx context.Context, texts []string) ([][]float32, error)
}

// SearchQuery specifies a conceptual + lexical hybrid search over indexed code symbols.
type SearchQuery struct {
	Query        string `json:"query"`
	Kind         string `json:"kind,omitempty"`
	PathPrefix   string `json:"path_prefix,omitempty"`
	IncludeTests *bool  `json:"include_tests,omitempty"`
	Limit        int    `json:"limit,omitempty"`
}

// SearchHit is one ranked symbol match returned by QuerySearch.
type SearchHit struct {
	Symbol
	Category      string  `json:"category"`
	Score         float64 `json:"score"`
	LexicalScore  float64 `json:"lexical_score,omitempty"`
	SemanticScore float64 `json:"semantic_score,omitempty"`
	MatchReason   string  `json:"match_reason"`
}

// SearchResult holds hybrid BM25 + semantic search hits over an Index.
type SearchResult struct {
	Commit     string      `json:"commit"`
	DirtyFiles int         `json:"dirty_files"`
	CacheHit   bool        `json:"cache_hit"`
	Model      string      `json:"model"`
	Total      int         `json:"total"`
	Results    []SearchHit `json:"results"`
}

// VectorCache is a bounded, thread-safe LRU cache of float16-encoded symbol
// embeddings keyed by model + content hash. Sharing one cache across commits
// and dirty overlays avoids re-embedding unchanged symbols.
type VectorCache struct {
	mu         sync.Mutex
	maxEntries int
	ll         *list.List
	items      map[string]*list.Element
}

type vecCacheEntry struct {
	key string
	vec []byte
}

// NewVectorCache creates a bounded LRU vector cache. If maxEntries <= 0,
// defaultVectorCacheEntries (32768) is used.
func NewVectorCache(maxEntries int) *VectorCache {
	if maxEntries <= 0 {
		maxEntries = defaultVectorCacheEntries
	}
	return &VectorCache{
		maxEntries: maxEntries,
		ll:         list.New(),
		items:      make(map[string]*list.Element, min(maxEntries, 1024)),
	}
}

// Get retrieves a cached float16 vector and promotes it to MRU.
func (c *VectorCache) Get(key string) ([]byte, bool) {
	if c == nil || key == "" {
		return nil, false
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if elem, ok := c.items[key]; ok {
		c.ll.MoveToFront(elem)
		return elem.Value.(*vecCacheEntry).vec, true
	}
	return nil, false
}

// Put inserts or updates a float16 vector, evicting LRU entries beyond capacity.
func (c *VectorCache) Put(key string, vec []byte) {
	if c == nil || key == "" || len(vec) == 0 {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if elem, ok := c.items[key]; ok {
		c.ll.MoveToFront(elem)
		elem.Value.(*vecCacheEntry).vec = vec
		return
	}
	elem := c.ll.PushFront(&vecCacheEntry{key: key, vec: vec})
	c.items[key] = elem
	for c.ll.Len() > c.maxEntries {
		oldest := c.ll.Back()
		if oldest == nil {
			break
		}
		c.ll.Remove(oldest)
		delete(c.items, oldest.Value.(*vecCacheEntry).key)
	}
}

type bm25Doc struct {
	symIdx   int
	category string
	docLen   float64
	tf       map[string]float64
	embedTxt string
}

type lexicalSearchIndex struct {
	docs     []bm25Doc
	df       map[string]int
	avgLen   float64
	postings map[string][]int // term -> doc indices in docs
}

func (idx *Index) getLexicalIndex() *lexicalSearchIndex {
	idx.searchOnce.Do(func() {
		idx.searchIndex = buildLexicalSearchIndex(idx.symbols)
	})
	return idx.searchIndex
}

func buildLexicalSearchIndex(symbols []Symbol) *lexicalSearchIndex {
	li := &lexicalSearchIndex{
		docs:     make([]bm25Doc, 0, len(symbols)),
		df:       make(map[string]int, len(symbols)*2),
		postings: make(map[string][]int, len(symbols)*2),
	}
	totalLen := 0.0
	for symIdx, sym := range symbols {
		if sym.Kind == KindPackage || strings.TrimSpace(sym.Name) == "" {
			continue
		}
		tf := make(map[string]float64, 16)
		addWeighted := func(text string, weight float64) {
			for _, tok := range tokenizeCodeText(text) {
				tf[tok] += weight
			}
		}
		addWeighted(sym.Name, 3.0)
		if sym.Container != "" {
			addWeighted(sym.Container, 2.5)
		}
		if sym.Doc != "" {
			addWeighted(sym.Doc, 2.0)
		}
		addWeighted(sym.File, 1.5)
		if sym.Signature != "" {
			addWeighted(sym.Signature, 1.0)
		}
		for _, impl := range sym.Implements {
			addWeighted(impl, 1.2)
		}
		for _, m := range sym.Methods {
			addWeighted(m, 1.0)
		}
		if len(tf) == 0 {
			continue
		}

		docLen := 0.0
		docIdx := len(li.docs)
		for term, w := range tf {
			docLen += w
			li.df[term]++
			li.postings[term] = append(li.postings[term], docIdx)
		}
		totalLen += docLen
		li.docs = append(li.docs, bm25Doc{
			symIdx:   symIdx,
			category: ClassifyFile(sym.File),
			docLen:   docLen,
			tf:       tf,
			embedTxt: symbolEmbedText(sym),
		})
	}
	if len(li.docs) > 0 {
		li.avgLen = totalLen / float64(len(li.docs))
	}
	if li.avgLen <= 0 {
		li.avgLen = 1.0
	}
	return li
}

// symbolEmbedText formats a symbol declaration into natural-language-friendly
// text (with camelCase/snake_case expanded) so both Apple NaturalLanguage
// sentence embeddings and the pure-Go concept embedder capture conceptual intent.
func symbolEmbedText(sym Symbol) string {
	var b strings.Builder
	qual := sym.Name
	if sym.Container != "" {
		qual = sym.Container + "." + sym.Name
	}
	b.WriteString(qual)
	words := splitIdentifierWords(qual)
	if len(words) > 0 {
		b.WriteString(" (")
		b.WriteString(strings.Join(words, " "))
		b.WriteByte(')')
	}
	b.WriteByte(' ')
	b.WriteString(sym.Kind)
	if sym.File != "" {
		b.WriteString(" in ")
		b.WriteString(sym.File)
	}
	if sym.Doc != "" {
		b.WriteByte('\n')
		b.WriteString(sym.Doc)
	}
	if sym.Signature != "" {
		b.WriteByte('\n')
		b.WriteString(sym.Signature)
	}
	if len(sym.Implements) > 0 {
		b.WriteString("\nimplements ")
		b.WriteString(strings.Join(sym.Implements, ", "))
	}
	return b.String()
}

type rankedDocScore struct {
	docIdx int
	score  float64
}

// QuerySearch runs hybrid BM25 lexical + local semantic search over indexed
// symbols, fusing both signals with Reciprocal Rank Fusion (RRF).
// When embedder is nil, NewLocalCodeEmbedder() is used.
func (idx *Index) QuerySearch(ctx context.Context, q SearchQuery, embedder Embedder, vecCache *VectorCache) SearchResult {
	res := SearchResult{
		Results: []SearchHit{},
	}
	if idx == nil {
		return res
	}
	res.Commit = idx.Commit
	res.DirtyFiles = idx.DirtyFiles

	query := strings.TrimSpace(q.Query)
	if query == "" {
		return res
	}
	if embedder == nil {
		embedder = NewLocalCodeEmbedder()
	}
	res.Model = embedder.Model()

	limit := clampLimit(q.Limit, defaultSearchLimit, maxSearchLimit)
	kindFilter := strings.ToLower(strings.TrimSpace(q.Kind))
	pathPrefix := normalizePathPrefix(q.PathPrefix)
	includeTests := q.IncludeTests == nil || *q.IncludeTests

	li := idx.getLexicalIndex()
	if len(li.docs) == 0 {
		return res
	}

	// 1. Filter eligible docs according to query filters.
	eligible := make([]bool, len(li.docs))
	eligibleIndices := make([]int, 0, len(li.docs))
	for docIdx, d := range li.docs {
		sym := idx.symbols[d.symIdx]
		if kindFilter != "" && strings.ToLower(sym.Kind) != kindFilter {
			continue
		}
		if pathPrefix != "" && !hasPathPrefix(sym.File, pathPrefix) {
			continue
		}
		if !includeTests && d.category == FileCategoryTest {
			continue
		}
		eligible[docIdx] = true
		eligibleIndices = append(eligibleIndices, docIdx)
	}
	if len(eligibleIndices) == 0 {
		return res
	}

	// 2. BM25 lexical ranking over eligible symbol docs.
	const (
		bm25K1 = 1.5
		bm25B  = 0.75
	)
	queryTerms := uniqueStrings(tokenizeCodeText(query))
	nDocs := float64(len(li.docs))
	lexScores := make(map[int]float64)
	for _, term := range queryTerms {
		postings := li.postings[term]
		if len(postings) == 0 {
			continue
		}
		df := float64(li.df[term])
		idf := math.Log(1.0 + (nDocs-df+0.5)/(df+0.5))
		for _, docIdx := range postings {
			if !eligible[docIdx] {
				continue
			}
			d := li.docs[docIdx]
			tf := d.tf[term]
			num := tf * (bm25K1 + 1.0)
			den := tf + bm25K1*(1.0-bm25B+bm25B*(d.docLen/li.avgLen))
			lexScores[docIdx] += idf * (num / den)
		}
	}

	lexRanked := make([]rankedDocScore, 0, len(lexScores))
	for docIdx, sc := range lexScores {
		if sc > 0 {
			lexRanked = append(lexRanked, rankedDocScore{docIdx: docIdx, score: sc})
		}
	}
	slices.SortFunc(lexRanked, func(a, b rankedDocScore) int {
		if c := cmp.Compare(b.score, a.score); c != 0 {
			return c
		}
		return cmp.Compare(a.docIdx, b.docIdx)
	})
	if len(lexRanked) > searchCandidatePool {
		lexRanked = lexRanked[:searchCandidatePool]
	}

	// 3. Semantic ranking over eligible symbols (capped at maxSemanticSymbols,
	// prioritizing BM25 matches and production symbols if the repo is huge).
	semRanked, usedModel := rankSemanticDocs(ctx, idx, li, eligibleIndices, lexRanked, query, embedder, vecCache)
	if usedModel != "" {
		res.Model = usedModel
	}

	// 4. Fuse lexical + semantic rankings with Reciprocal Rank Fusion (RRF).
	type fusedDoc struct {
		docIdx   int
		fused    float64
		lexScore float64
		semScore float64
		hasLex   bool
		hasSem   bool
	}
	byDoc := make(map[int]*fusedDoc, len(lexRanked)+len(semRanked))
	for i, r := range lexRanked {
		f := &fusedDoc{
			docIdx:   r.docIdx,
			fused:    1.0 / (searchRRFK + float64(i+1)),
			lexScore: r.score,
			hasLex:   true,
		}
		byDoc[r.docIdx] = f
	}
	for i, r := range semRanked {
		f := byDoc[r.docIdx]
		if f == nil {
			f = &fusedDoc{docIdx: r.docIdx}
			byDoc[r.docIdx] = f
		}
		f.fused += 1.0 / (searchRRFK + float64(i+1))
		f.semScore = r.score
		f.hasSem = true
	}

	hits := make([]SearchHit, 0, len(byDoc))
	for _, f := range byDoc {
		d := li.docs[f.docIdx]
		sym := idx.symbols[d.symIdx]
		finalScore := f.fused * searchCategoryMultiplier(d.category) * searchKindMultiplier(sym.Kind)
		reason := "lexical"
		if f.hasLex && f.hasSem {
			reason = "hybrid"
		} else if f.hasSem {
			reason = "semantic"
		}
		hits = append(hits, SearchHit{
			Symbol:        sym,
			Category:      d.category,
			Score:         math.Round(finalScore*100000) / 100000,
			LexicalScore:  math.Round(f.lexScore*1000) / 1000,
			SemanticScore: math.Round(f.semScore*1000) / 1000,
			MatchReason:   reason,
		})
	}

	slices.SortFunc(hits, func(a, b SearchHit) int {
		if c := cmp.Compare(b.Score, a.Score); c != 0 {
			return c
		}
		if c := cmp.Compare(b.SemanticScore, a.SemanticScore); c != 0 {
			return c
		}
		if c := cmp.Compare(b.LexicalScore, a.LexicalScore); c != 0 {
			return c
		}
		if c := strings.Compare(a.File, b.File); c != 0 {
			return c
		}
		return cmp.Compare(a.Line, b.Line)
	})

	res.Total = len(hits)
	if len(hits) > limit {
		hits = hits[:limit]
	}
	res.Results = hits
	return res
}

func rankSemanticDocs(
	ctx context.Context,
	idx *Index,
	li *lexicalSearchIndex,
	eligibleIndices []int,
	lexRanked []rankedDocScore,
	query string,
	embedder Embedder,
	vecCache *VectorCache,
) ([]rankedDocScore, string) {
	if ctx.Err() != nil {
		return nil, embedder.Model()
	}

	embedCandidates := eligibleIndices
	if len(embedCandidates) > maxSemanticSymbols {
		embedCandidates = selectSemanticCandidates(idx, li, eligibleIndices, lexRanked, maxSemanticSymbols)
	}

	activeEmbedder := embedder
	embedQueryVec := func(e Embedder) ([]float32, error) {
		if qe, ok := e.(interface {
			EmbedQuery(ctx context.Context, query string) ([]float32, error)
		}); ok {
			return qe.EmbedQuery(ctx, query)
		}
		vecs, err := e.Embed(ctx, []string{query})
		if err != nil || len(vecs) != 1 {
			return nil, err
		}
		return vecs[0], nil
	}
	qRaw, err := embedQueryVec(activeEmbedder)
	if err != nil || len(qRaw) == 0 {
		if ctx.Err() != nil {
			return nil, activeEmbedder.Model()
		}
		if _, isLocal := activeEmbedder.(*LocalCodeEmbedder); isLocal {
			return nil, activeEmbedder.Model()
		}
		activeEmbedder = NewLocalCodeEmbedder()
		qRaw, err = embedQueryVec(activeEmbedder)
		if err != nil || len(qRaw) == 0 {
			return nil, activeEmbedder.Model()
		}
	}
	qVec := normalizeVec(qRaw)
	model := activeEmbedder.Model()

	vecs := make([][]byte, len(embedCandidates))
	var missPos []int
	var missTexts []string
	var missKeys []string
	for i, docIdx := range embedCandidates {
		txt := li.docs[docIdx].embedTxt
		key := vecContentHash(model, txt)
		if cached, ok := vecCache.Get(key); ok {
			vecs[i] = cached
			continue
		}
		missPos = append(missPos, i)
		missTexts = append(missTexts, txt)
		missKeys = append(missKeys, key)
	}

	embedFailed := false
	for start := 0; start < len(missTexts); start += embedBatchSize {
		if ctx.Err() != nil {
			embedFailed = true
			break
		}
		end := min(start+embedBatchSize, len(missTexts))
		batchVecs, berr := activeEmbedder.Embed(ctx, missTexts[start:end])
		if berr != nil || len(batchVecs) != end-start {
			embedFailed = true
			break
		}
		for j, fv := range batchVecs {
			encoded := encodeVecF16(fv)
			pos := missPos[start+j]
			vecs[pos] = encoded
			vecCache.Put(missKeys[start+j], encoded)
		}
	}

	// If an external embedder failed mid-way and ctx wasn't cancelled, retry once
	// with pure-Go LocalCodeEmbedder so semantic search degrades cleanly.
	if embedFailed && ctx.Err() == nil {
		if _, isLocal := activeEmbedder.(*LocalCodeEmbedder); !isLocal {
			return rankSemanticDocs(ctx, idx, li, eligibleIndices, lexRanked, query, NewLocalCodeEmbedder(), vecCache)
		}
	}

	var scored []rankedDocScore
	for i, docIdx := range embedCandidates {
		if len(vecs[i]) == 0 {
			continue
		}
		sim := float64(dotVecF16(qVec, vecs[i]))
		if sim < minCodeSemanticSim {
			continue
		}
		scored = append(scored, rankedDocScore{docIdx: docIdx, score: sim})
	}
	slices.SortFunc(scored, func(a, b rankedDocScore) int {
		if c := cmp.Compare(b.score, a.score); c != 0 {
			return c
		}
		return cmp.Compare(a.docIdx, b.docIdx)
	})
	if len(scored) > searchCandidatePool {
		scored = scored[:searchCandidatePool]
	}
	return scored, model
}

func selectSemanticCandidates(
	idx *Index,
	li *lexicalSearchIndex,
	eligibleIndices []int,
	lexRanked []rankedDocScore,
	capLimit int,
) []int {
	selected := make([]int, 0, capLimit)
	seen := make(map[int]struct{}, capLimit)
	for _, r := range lexRanked {
		if _, ok := seen[r.docIdx]; !ok {
			seen[r.docIdx] = struct{}{}
			selected = append(selected, r.docIdx)
		}
	}
	remaining := make([]int, 0, len(eligibleIndices))
	for _, docIdx := range eligibleIndices {
		if _, ok := seen[docIdx]; !ok {
			remaining = append(remaining, docIdx)
		}
	}
	// Prioritize production code and primary declarations (funcs/methods/types) over tests/consts.
	slices.SortFunc(remaining, func(a, b int) int {
		da, db := li.docs[a], li.docs[b]
		if c := cmp.Compare(fileCategoryRank(da.category), fileCategoryRank(db.category)); c != 0 {
			return c
		}
		sa, sb := idx.symbols[da.symIdx], idx.symbols[db.symIdx]
		if c := cmp.Compare(enclosingKindPriority(sb.Kind), enclosingKindPriority(sa.Kind)); c != 0 {
			return c
		}
		if sa.Exported != sb.Exported {
			if sa.Exported {
				return -1
			}
			return 1
		}
		return cmp.Compare(a, b)
	})
	need := capLimit - len(selected)
	if need > 0 {
		if len(remaining) > need {
			remaining = remaining[:need]
		}
		selected = append(selected, remaining...)
	}
	return selected
}

func searchCategoryMultiplier(cat string) float64 {
	switch cat {
	case FileCategoryCode:
		return 1.0
	case FileCategoryConfig:
		return 0.95
	case FileCategoryDoc:
		return 0.92
	case FileCategoryTest:
		return 0.78
	case FileCategoryGenerated:
		return 0.60
	default:
		return 0.90
	}
}

func searchKindMultiplier(kind string) float64 {
	switch kind {
	case KindFunc, KindMethod, KindStruct, KindInterface, KindClass, KindProtocol, KindEnum, KindActor, KindExtension:
		return 1.0
	case KindType:
		return 0.95
	default:
		return 0.85
	}
}

// -----------------------------------------------------------------------------
// Pure-Go Code Concept Embedder (384-dim, zero external dependencies)
// -----------------------------------------------------------------------------

const (
	localCodeEmbedDim   = 384
	localCodeEmbedModel = "local-code-concept-v1"
)

// LocalCodeEmbedder produces 384-dim L2-normalized semantic vectors tailored to
// source code identifiers, doc comments, and engineering concepts (signed
// count-sketch with stemmed tokens, code concept clusters, bigrams, and
// subword character n-grams). Zero network egress, deterministic, <0.1ms/symbol.
type LocalCodeEmbedder struct{}

func NewLocalCodeEmbedder() *LocalCodeEmbedder { return &LocalCodeEmbedder{} }

func (e *LocalCodeEmbedder) Model() string { return localCodeEmbedModel }
func (e *LocalCodeEmbedder) Dim() int      { return localCodeEmbedDim }

func (e *LocalCodeEmbedder) Embed(_ context.Context, texts []string) ([][]float32, error) {
	out := make([][]float32, len(texts))
	for i, text := range texts {
		out[i] = e.embedOne(text)
	}
	return out, nil
}

func (e *LocalCodeEmbedder) embedOne(text string) []float32 {
	vec := make([]float32, localCodeEmbedDim)
	tokens := tokenizeCodeText(text)
	if len(tokens) == 0 {
		return vec
	}

	headEnd := 0
	if nl := strings.IndexByte(text, '\n'); nl > 0 {
		headEnd = len(tokenizeCodeText(text[:nl]))
	}

	for idx, stem := range tokens {
		weight := float32(1.0)
		if idx < headEnd {
			weight = 1.4
		}
		addSketchFeature(vec, "w:"+stem, weight)
		if concepts, ok := codeConceptIndex[stem]; ok {
			for _, c := range concepts {
				addSketchFeature(vec, "c:"+c, weight*1.2)
			}
		}
		if len(stem) >= 4 {
			padded := "^" + stem + "$"
			for i := 0; i+3 <= len(padded); i++ {
				addSketchFeature(vec, "g3:"+padded[i:i+3], weight*0.20)
			}
			for i := 0; i+4 <= len(padded); i++ {
				addSketchFeature(vec, "g4:"+padded[i:i+4], weight*0.16)
			}
		}
		if idx+1 < len(tokens) {
			addSketchFeature(vec, "bi:"+stem+"_"+tokens[idx+1], weight*0.55)
		}
	}
	return normalizeVec(vec)
}

var codeConceptGroups = map[string][]string{
	"auth":        {"auth", "authenticate", "login", "logout", "signin", "signout", "oauth", "token", "bearer", "credential", "password", "passkey", "session", "jwt", "cookie", "revoke", "keychain", "verify"},
	"security":    {"secure", "encrypt", "decrypt", "privacy", "secret", "vault", "cipher", "tls", "cert", "sandbox", "permission", "policy", "scope", "acl", "audit", "redact", "ssrf", "sanitize"},
	"database":    {"database", "db", "postgres", "postgresql", "sqlite", "sql", "schema", "migrate", "migration", "query", "index", "table", "column", "transaction", "tx", "pool", "pgx", "wal"},
	"cache":       {"cache", "lru", "ttl", "evict", "memoize", "warm", "stale", "invalidate", "overlay", "snapshot"},
	"concurrency": {"lock", "mutex", "rwmutex", "atomic", "channel", "chan", "goroutine", "worker", "queue", "sem", "semaphore", "waitgroup", "concurrent", "parallel", "race", "sync", "batch"},
	"resilience":  {"retry", "backoff", "timeout", "deadline", "cancel", "shutdown", "drain", "graceful", "ratelimit", "throttle", "circuit", "fallback", "recover", "hold"},
	"git":         {"git", "github", "branch", "commit", "diff", "patch", "pr", "pull", "merge", "rebase", "conflict", "worktree", "checkout", "clone", "push", "synthesize"},
	"http":        {"http", "https", "handler", "route", "router", "mux", "middleware", "request", "response", "header", "status", "endpoint", "rest", "api", "cors", "proxy", "client"},
	"streaming":   {"stream", "sse", "websocket", "realtime", "delta", "events", "notify", "listen", "pubsub", "broadcast", "live", "chunk", "flush"},
	"search":      {"search", "find", "lookup", "grep", "ripgrep", "regex", "match", "semantic", "vector", "embed", "embedding", "rrf", "bm25", "rank", "lexical", "symbol", "caller", "ast"},
	"ui":          {"view", "screen", "window", "pane", "split", "tab", "sidebar", "inspector", "popover", "modal", "sheet", "toolbar", "button", "theme", "color", "layout", "scroll", "render", "animation"},
	"browser":     {"browser", "webview", "wkwebview", "copilot", "dom", "shadow", "click", "type", "navigate", "captcha", "screenshot", "overlay", "tab", "safari"},
	"vm":          {"microvm", "vm", "vz", "vsock", "guest", "agent", "cgroup", "container", "docker", "sandbox", "exec", "runner", "harness"},
	"storage":     {"blob", "file", "disk", "upload", "download", "attachment", "export", "import", "archive", "backup", "gzip", "tar", "zip"},
	"retention":   {"fsrs", "flashcard", "card", "review", "retention", "spaced", "repetition", "interval", "stability", "difficulty", "highlight", "annotation", "bookmark", "reader", "transcript"},
	"knowledge":   {"wiki", "page", "note", "base", "frontmatter", "property", "backlink", "graph", "markdown", "canvas", "vault", "obsidian", "capture", "inbox"},
	"mail":        {"mail", "email", "imap", "carddav", "mailbox", "rule", "triage", "butler", "sender", "subject", "contact", "move", "undo"},
}

var codeConceptIndex = func() map[string][]string {
	idx := make(map[string][]string, 256)
	for concept, words := range codeConceptGroups {
		for _, raw := range words {
			stem := stemCodeToken(strings.ToLower(raw))
			for _, key := range []string{strings.ToLower(raw), stem} {
				if key == "" {
					continue
				}
				if !slices.Contains(idx[key], concept) {
					idx[key] = append(idx[key], concept)
				}
			}
		}
	}
	return idx
}()

func addSketchFeature(vec []float32, key string, weight float32) {
	h1 := fnv64aHash(key)
	h2 := fnv64aHash("s:" + key)
	idx1 := int(h1 % uint64(len(vec)))
	sign1 := float32(1.0)
	if (h1>>63)&1 == 1 {
		sign1 = -1.0
	}
	vec[idx1] += sign1 * weight

	idx2 := int(h2 % uint64(len(vec)))
	sign2 := float32(1.0)
	if (h2>>63)&1 == 1 {
		sign2 = -1.0
	}
	vec[idx2] += sign2 * weight * 0.5
}

func fnv64aHash(s string) uint64 {
	h := fnv.New64a()
	_, _ = h.Write([]byte(s))
	return h.Sum64()
}

func vecContentHash(model, text string) string {
	sum := sha256.Sum256([]byte(model + "\x00" + text))
	return hex.EncodeToString(sum[:])
}

// -----------------------------------------------------------------------------
// Compact float16 vector encoding & dot product (matching internal/semantic/f16.go)
// -----------------------------------------------------------------------------

var f16Lookup [65536]float32

func init() {
	for i := range f16Lookup {
		f16Lookup[i] = decodeF16(uint16(i))
	}
}

func normalizeVec(v []float32) []float32 {
	out := make([]float32, len(v))
	var sum float64
	for _, x := range v {
		sum += float64(x) * float64(x)
	}
	if sum <= 0 {
		return out
	}
	inv := float32(1.0 / math.Sqrt(sum))
	for i, x := range v {
		out[i] = x * inv
	}
	return out
}

func encodeVecF16(v []float32) []byte {
	norm := normalizeVec(v)
	buf := make([]byte, len(norm)*2)
	for i, x := range norm {
		binary.LittleEndian.PutUint16(buf[i*2:], float32ToF16(x))
	}
	return buf
}

func dotVecF16(query []float32, vecF16 []byte) float32 {
	n := len(query)
	if len(vecF16) != n*2 || n == 0 {
		return 0
	}
	var sum float32
	i := 0
	for ; i+3 < n; i += 4 {
		b := vecF16[i*2 : (i+4)*2]
		sum += query[i]*f16Lookup[uint16(b[0])|uint16(b[1])<<8] +
			query[i+1]*f16Lookup[uint16(b[2])|uint16(b[3])<<8] +
			query[i+2]*f16Lookup[uint16(b[4])|uint16(b[5])<<8] +
			query[i+3]*f16Lookup[uint16(b[6])|uint16(b[7])<<8]
	}
	for ; i < n; i++ {
		sum += query[i] * f16Lookup[uint16(vecF16[i*2])|uint16(vecF16[i*2+1])<<8]
	}
	return sum
}

func float32ToF16(f float32) uint16 {
	bits := math.Float32bits(f)
	sign := uint16((bits >> 16) & 0x8000)
	exp := int((bits >> 23) & 0xff)
	frac := bits & 0x7fffff
	if exp == 0xff {
		if frac != 0 {
			return sign | 0x7e00
		}
		return sign | 0x7c00
	}
	exp16 := exp - 127 + 15
	if exp16 >= 0x1f {
		return sign | 0x7bff
	}
	if exp16 <= 0 {
		if exp16 < -10 {
			return sign
		}
		mant := (frac | 0x800000) >> uint(1-exp16)
		if (mant&0x1000) != 0 && ((mant & 0x2fff) != 0) {
			mant += 0x2000
		}
		return sign | uint16(mant>>13)
	}
	mant := frac
	if (mant&0x1000) != 0 && ((mant & 0x2fff) != 0) {
		mant += 0x2000
		if (mant & 0x800000) != 0 {
			mant = 0
			exp16++
			if exp16 >= 0x1f {
				return sign | 0x7bff
			}
		}
	}
	return sign | uint16(exp16<<10) | uint16(mant>>13)
}

func decodeF16(h uint16) float32 {
	sign := uint32(h>>15) << 31
	exp := uint32((h >> 10) & 0x1f)
	frac := uint32(h & 0x3ff)
	switch exp {
	case 0:
		if frac == 0 {
			return math.Float32frombits(sign)
		}
		e := int32(-14)
		for (frac & 0x400) == 0 {
			frac <<= 1
			e--
		}
		frac &= 0x3ff
		return math.Float32frombits(sign | uint32(e+127)<<23 | (frac << 13))
	case 0x1f:
		if frac == 0 {
			return math.Float32frombits(sign | 0x7f800000)
		}
		return math.Float32frombits(sign | 0x7fc00000 | (frac << 13))
	default:
		return math.Float32frombits(sign | ((exp + 112) << 23) | (frac << 13))
	}
}

// -----------------------------------------------------------------------------
// Code-aware tokenization & light stemming
// -----------------------------------------------------------------------------

var codeSearchStopwords = map[string]struct{}{
	"the": {}, "and": {}, "for": {}, "that": {}, "this": {}, "with": {}, "from": {},
	"are": {}, "was": {}, "were": {}, "will": {}, "into": {}, "when": {}, "where": {},
	"what": {}, "which": {}, "how": {}, "does": {}, "not": {}, "but": {}, "can": {},
	"all": {}, "any": {}, "our": {}, "your": {}, "its": {}, "func": {}, "return": {},
	"var": {}, "const": {}, "let": {}, "err": {}, "error": {}, "ctx": {}, "context": {},
	"string": {}, "bool": {}, "int": {}, "int64": {}, "nil": {}, "true": {}, "false": {},
}

func splitIdentifierWords(text string) []string {
	var out []string
	var cur strings.Builder
	runes := []rune(text)
	flush := func() {
		if cur.Len() > 0 {
			out = append(out, strings.ToLower(cur.String()))
			cur.Reset()
		}
	}
	for i, r := range runes {
		if !unicode.IsLetter(r) && !unicode.IsDigit(r) {
			flush()
			continue
		}
		if cur.Len() > 0 {
			prev := runes[i-1]
			nextIsLower := i+1 < len(runes) && unicode.IsLower(runes[i+1])
			if (unicode.IsLower(prev) && unicode.IsUpper(r)) ||
				(unicode.IsUpper(prev) && unicode.IsUpper(r) && nextIsLower) ||
				(unicode.IsDigit(prev) != unicode.IsDigit(r)) {
				flush()
			}
		}
		cur.WriteRune(r)
	}
	flush()
	return out
}

func tokenizeCodeText(text string) []string {
	raw := splitIdentifierWords(text)
	out := make([]string, 0, len(raw))
	for _, w := range raw {
		if len(w) <= 1 {
			continue
		}
		if _, stop := codeSearchStopwords[w]; stop {
			continue
		}
		out = append(out, stemCodeToken(w))
	}
	return out
}

func stemCodeToken(w string) string {
	if len(w) <= 3 {
		return w
	}
	switch {
	case strings.HasSuffix(w, "ations") && len(w) > 8:
		return w[:len(w)-6]
	case strings.HasSuffix(w, "ation") && len(w) > 7:
		return w[:len(w)-5]
	case strings.HasSuffix(w, "ing") && len(w) > 5:
		return w[:len(w)-3]
	case strings.HasSuffix(w, "ies") && len(w) > 4:
		return w[:len(w)-3] + "y"
	case strings.HasSuffix(w, "ed") && len(w) > 4:
		return w[:len(w)-2]
	case strings.HasSuffix(w, "es") && len(w) > 4:
		return w[:len(w)-2]
	case strings.HasSuffix(w, "s") && !strings.HasSuffix(w, "ss") && len(w) > 3:
		return w[:len(w)-1]
	}
	return w
}

func uniqueStrings(in []string) []string {
	if len(in) <= 1 {
		return in
	}
	seen := make(map[string]struct{}, len(in))
	out := make([]string, 0, len(in))
	for _, s := range in {
		if _, ok := seen[s]; ok {
			continue
		}
		seen[s] = struct{}{}
		out = append(out, s)
	}
	return out
}
