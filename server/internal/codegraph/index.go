package codegraph

import (
	"container/list"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"unicode"
	"unicode/utf8"
)

const (
	// MaxFileSize is the maximum single source file size indexed (512 KiB).
	MaxFileSize = 512 * 1024
	// MaxFiles caps the number of files indexed from a directory walk.
	MaxFiles = 8000
	// DefaultCacheEntries is the default bounded LRU capacity for commit indexes.
	DefaultCacheEntries = 16
)

var ignoredDirs = map[string]bool{
	"vendor":       true,
	"node_modules": true,
	".git":         true,
	"dist":         true,
	"build":        true,
	".build":       true,
	".vesper-run":  true,
	".lazyagents":  true,
	"third_party":  true,
	"target":       true,
	"__pycache__":  true,
	".venv":        true,
	".gradle":      true,
}

// SupportedFile reports whether relPath is a supported source file outside
// ignored directories.
func SupportedFile(relPath string) bool {
	norm := normalizeRelPath(relPath)
	if norm == "" {
		return false
	}
	if languageForPath(norm) == "" {
		return false
	}
	parts := strings.Split(norm, "/")
	for _, seg := range parts[:len(parts)-1] {
		if ignoredDirs[seg] {
			return false
		}
	}
	return true
}

// Index holds the structural symbol and reference graph for a repository snapshot.
// Once constructed, an Index is immutable and safe for concurrent reads.
type Index struct {
	Commit     string
	DirtyFiles int

	files             map[string]*ParsedFile
	symbols           []Symbol
	byName            map[string][]int
	byContainer       map[string][]int
	byFile            map[string][]int
	implementers      map[string][]int
	implementersBySym map[int][]int
	refsBySymbol      map[string][]Reference

	searchOnce  sync.Once
	searchIndex *lexicalSearchIndex
}

// FileCount returns the number of indexed files.
func (idx *Index) FileCount() int {
	if idx == nil {
		return 0
	}
	return len(idx.files)
}

// SymbolCount returns the total number of indexed symbols.
func (idx *Index) SymbolCount() int {
	if idx == nil {
		return 0
	}
	return len(idx.symbols)
}

// ReferenceCount returns the total number of indexed references.
func (idx *Index) ReferenceCount() int {
	if idx == nil {
		return 0
	}
	total := 0
	for _, refs := range idx.refsBySymbol {
		total += len(refs)
	}
	return total
}

// BuildFromFiles parses the provided files and constructs a finalized Index.
func BuildFromFiles(commit string, files []FileEntry) *Index {
	valid := make([]FileEntry, 0, len(files))
	for _, f := range files {
		norm := normalizeRelPath(f.Path)
		if !SupportedFile(norm) || len(f.Content) > MaxFileSize {
			continue
		}
		valid = append(valid, FileEntry{Path: norm, Content: f.Content})
	}

	parsed, ok := parseFilesViaSidecar(valid)
	if !ok {
		parsed = parseFilesBatchGo(valid)
	}

	return buildIndexFromParsed(commit, 0, parsed)
}

func parseFilesBatchGo(valid []FileEntry) map[string]*ParsedFile {
	parsed := make(map[string]*ParsedFile, len(valid))
	if len(valid) < 32 {
		for _, f := range valid {
			parsed[f.Path] = parseFileGo(f.Path, languageForPath(f.Path), f.Content)
		}
		return parsed
	}
	results := make([]*ParsedFile, len(valid))
	workers := runtime.GOMAXPROCS(0)
	if workers < 2 {
		workers = 2
	}
	if workers > len(valid) {
		workers = len(valid)
	}
	jobs := make(chan int, len(valid))
	for i := range valid {
		jobs <- i
	}
	close(jobs)

	var wg sync.WaitGroup
	wg.Add(workers)
	for w := 0; w < workers; w++ {
		go func() {
			defer wg.Done()
			for i := range jobs {
				f := valid[i]
				results[i] = parseFileGo(f.Path, languageForPath(f.Path), f.Content)
			}
		}()
	}
	wg.Wait()
	for i, pf := range results {
		parsed[valid[i].Path] = pf
	}
	return parsed
}

// ReadDirFiles walks root and reads up to MaxFiles supported source files
// (each at most MaxFileSize bytes).
func ReadDirFiles(root string) ([]FileEntry, error) {
	var entries []FileEntry
	err := filepath.WalkDir(root, func(fullPath string, d fs.DirEntry, walkErr error) error {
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
		rel, err := filepath.Rel(root, fullPath)
		if err != nil {
			return nil
		}
		norm := normalizeRelPath(rel)
		if !SupportedFile(norm) {
			return nil
		}
		info, err := d.Info()
		if err != nil || info.Size() > MaxFileSize {
			return nil
		}
		if len(entries) >= MaxFiles {
			return fs.SkipAll
		}
		data, err := os.ReadFile(fullPath)
		if err != nil || len(data) > MaxFileSize {
			return nil
		}
		entries = append(entries, FileEntry{Path: norm, Content: data})
		return nil
	})
	if err != nil {
		return nil, err
	}
	return entries, nil
}

// BuildFromDir walks root, reads up to MaxFiles supported source files, and
// returns a finalized Index.
func BuildFromDir(root, commit string) (*Index, error) {
	entries, err := ReadDirFiles(root)
	if err != nil {
		return nil, err
	}
	return BuildFromFiles(commit, entries), nil
}

// Overlay returns a new Index sharing unchanged ParsedFile pointers from idx
// while replacing dirty files and removing deleted paths. It never mutates idx.
func (idx *Index) Overlay(dirty []FileEntry, deleted []string) *Index {
	nextFiles := make(map[string]*ParsedFile, len(idx.files)+len(dirty))
	for k, v := range idx.files {
		nextFiles[k] = v
	}

	touched := make(map[string]struct{}, len(dirty)+len(deleted))
	for _, del := range deleted {
		norm := normalizeRelPath(del)
		if norm == "" {
			continue
		}
		delete(nextFiles, norm)
		touched[norm] = struct{}{}
	}
	toParse := make([]FileEntry, 0, len(dirty))
	for _, f := range dirty {
		norm := normalizeRelPath(f.Path)
		if norm == "" {
			continue
		}
		touched[norm] = struct{}{}
		if !SupportedFile(norm) || len(f.Content) > MaxFileSize {
			delete(nextFiles, norm)
			continue
		}
		toParse = append(toParse, FileEntry{Path: norm, Content: f.Content})
	}
	if len(toParse) > 0 {
		parsed, ok := parseFilesViaSidecar(toParse)
		if !ok {
			parsed = parseFilesBatchGo(toParse)
		}
		for p, pf := range parsed {
			nextFiles[p] = pf
		}
	}

	return buildIndexFromParsed(idx.Commit, len(touched), nextFiles)
}

func buildIndexFromParsed(commit string, dirtyFiles int, files map[string]*ParsedFile) *Index {
	paths := make([]string, 0, len(files))
	for p := range files {
		paths = append(paths, p)
	}
	sort.Strings(paths)

	idx := &Index{
		Commit:            commit,
		DirtyFiles:        dirtyFiles,
		files:             files,
		byName:            make(map[string][]int),
		byContainer:       make(map[string][]int),
		byFile:            make(map[string][]int, len(files)),
		implementers:      make(map[string][]int),
		implementersBySym: make(map[int][]int),
		refsBySymbol:      make(map[string][]Reference),
	}

	type goPkgKey struct {
		dir string
		pkg string
	}
	type goTypeKey struct {
		pkg  goPkgKey
		name string
	}

	goTypeIdx := make(map[goTypeKey]int)
	goTypeMethods := make(map[goTypeKey]map[string]struct{})
	var goInterfaces []struct {
		symIdx int
		pkg    goPkgKey
	}

	for _, p := range paths {
		pf := files[p]
		if pf == nil {
			continue
		}
		pkgKey := goPkgKey{dir: path.Dir(p), pkg: pf.Package}
		for _, s := range pf.Symbols {
			copied := s
			if len(s.Implements) > 0 {
				copied.Implements = append([]string(nil), s.Implements...)
			}
			if len(s.Methods) > 0 {
				copied.Methods = append([]string(nil), s.Methods...)
			}
			symIdx := len(idx.symbols)
			idx.symbols = append(idx.symbols, copied)

			lowerName := strings.ToLower(copied.Name)
			idx.byName[lowerName] = append(idx.byName[lowerName], symIdx)
			idx.byFile[copied.File] = append(idx.byFile[copied.File], symIdx)
			if copied.Container != "" {
				lowerCont := strings.ToLower(copied.Container)
				idx.byContainer[lowerCont] = append(idx.byContainer[lowerCont], symIdx)
			}

			if copied.Language == LangGo {
				switch copied.Kind {
				case KindStruct, KindType:
					tk := goTypeKey{pkg: pkgKey, name: copied.Name}
					goTypeIdx[tk] = symIdx
				case KindMethod:
					if copied.Container != "" {
						tk := goTypeKey{pkg: pkgKey, name: copied.Container}
						mset := goTypeMethods[tk]
						if mset == nil {
							mset = make(map[string]struct{})
							goTypeMethods[tk] = mset
						}
						mset[copied.Name] = struct{}{}
					}
				case KindInterface:
					if len(copied.Methods) > 0 {
						goInterfaces = append(goInterfaces, struct {
							symIdx int
							pkg    goPkgKey
						}{symIdx: symIdx, pkg: pkgKey})
					}
				}
			}
		}

		for _, ref := range pf.References {
			lowerSym := strings.ToLower(ref.Symbol)
			idx.refsBySymbol[lowerSym] = append(idx.refsBySymbol[lowerSym], ref)
		}
	}

	// Compute Go structural interface implementation.
	for _, iface := range goInterfaces {
		ifaceSym := idx.symbols[iface.symIdx]
		allExported := true
		for _, m := range ifaceSym.Methods {
			if !isGoExportedName(m) {
				allExported = false
				break
			}
		}

		for tk, typeSymIdx := range goTypeIdx {
			if tk.pkg != iface.pkg && !allExported {
				continue
			}
			mset := goTypeMethods[tk]
			if len(mset) < len(ifaceSym.Methods) {
				continue
			}
			matches := true
			for _, m := range ifaceSym.Methods {
				if _, ok := mset[m]; !ok {
					matches = false
					break
				}
			}
			if !matches {
				continue
			}
			appendUniqueStr(&idx.symbols[typeSymIdx].Implements, ifaceSym.Name)
			idx.implementersBySym[iface.symIdx] = appendUniqueInt(idx.implementersBySym[iface.symIdx], typeSymIdx)
		}
	}

	// Propagate Swift extension conformances (e.g. `extension Foo: Proto`) to
	// matching base type declarations so DefinitionQuery finds Foo directly.
	for i := range idx.symbols {
		sym := idx.symbols[i]
		if sym.Kind != KindExtension || len(sym.Implements) == 0 {
			continue
		}
		matchedBase := false
		for _, candIdx := range idx.byName[strings.ToLower(sym.Name)] {
			cand := &idx.symbols[candIdx]
			if cand.Language != sym.Language || cand.Kind == KindExtension {
				continue
			}
			if cand.Kind == KindClass || cand.Kind == KindStruct || cand.Kind == KindEnum || cand.Kind == KindActor {
				for _, proto := range sym.Implements {
					appendUniqueStr(&cand.Implements, proto)
				}
				matchedBase = true
			}
		}
		if !matchedBase {
			for _, proto := range sym.Implements {
				key := strings.ToLower(proto)
				idx.implementers[key] = appendUniqueInt(idx.implementers[key], i)
			}
		}
	}

	// Populate nominal implementers lookup map from non-Go non-extension symbols.
	// Go interfaces resolve structural implementers per definition via implementersBySym
	// so same-named interfaces in different packages never collide.
	for i := range idx.symbols {
		sym := &idx.symbols[i]
		if len(sym.Implements) > 1 {
			sort.Strings(sym.Implements)
		}
		if sym.Kind == KindExtension || sym.Language == LangGo {
			continue
		}
		for _, target := range sym.Implements {
			key := strings.ToLower(target)
			idx.implementers[key] = appendUniqueInt(idx.implementers[key], i)
		}
	}

	return idx
}

func isGoExportedName(name string) bool {
	if name == "" {
		return false
	}
	r, _ := utf8.DecodeRuneInString(name)
	return unicode.IsUpper(r)
}

func appendUniqueStr(slice *[]string, val string) {
	for _, existing := range *slice {
		if existing == val {
			return
		}
	}
	*slice = append(*slice, val)
}

func appendUniqueInt(slice []int, val int) []int {
	for _, existing := range slice {
		if existing == val {
			return slice
		}
	}
	return append(slice, val)
}

// Cache is a bounded, thread-safe LRU cache of base commit indexes keyed by
// repoKey + "@" + commitSHA.
type Cache struct {
	mu         sync.Mutex
	maxEntries int
	ll         *list.List
	items      map[string]*list.Element
}

type cacheEntry struct {
	key string
	idx *Index
}

// NewCache creates a bounded LRU cache. If maxEntries <= 0, DefaultCacheEntries (16) is used.
func NewCache(maxEntries int) *Cache {
	if maxEntries <= 0 {
		maxEntries = DefaultCacheEntries
	}
	return &Cache{
		maxEntries: maxEntries,
		ll:         list.New(),
		items:      make(map[string]*list.Element, maxEntries),
	}
}

// CacheKey returns the canonical cache key for a repository and commit SHA.
func CacheKey(repoKey, commit string) string {
	return repoKey + "@" + commit
}

// Get retrieves a cached Index and marks it as most-recently used.
func (c *Cache) Get(key string) (*Index, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if elem, ok := c.items[key]; ok {
		c.ll.MoveToFront(elem)
		return elem.Value.(*cacheEntry).idx, true
	}
	return nil, false
}

// Put inserts or updates an Index in the cache, evicting the least-recently used
// entry when capacity is exceeded.
func (c *Cache) Put(key string, idx *Index) {
	if key == "" || idx == nil {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if elem, ok := c.items[key]; ok {
		c.ll.MoveToFront(elem)
		elem.Value.(*cacheEntry).idx = idx
		return
	}
	elem := c.ll.PushFront(&cacheEntry{key: key, idx: idx})
	c.items[key] = elem
	for c.ll.Len() > c.maxEntries {
		oldest := c.ll.Back()
		if oldest == nil {
			break
		}
		c.ll.Remove(oldest)
		delete(c.items, oldest.Value.(*cacheEntry).key)
	}
}

// ResolveDir resolves the effective Index for a repository directory at commit,
// applying any dirty or deleted working-tree files on top of the cached base commit index.
// It returns (effectiveIndex, cacheHit, err).
func (c *Cache) ResolveDir(repoKey, root, commit string, dirtyPaths, deletedPaths []string) (*Index, bool, error) {
	var base *Index
	cacheHit := false
	key := ""
	if commit != "" {
		key = CacheKey(repoKey, commit)
		if cached, ok := c.Get(key); ok {
			base = cached
			cacheHit = true
		}
	}

	if base == nil {
		var err error
		base, err = BuildFromDir(root, commit)
		if err != nil {
			return nil, false, err
		}
		if len(dirtyPaths) == 0 && len(deletedPaths) == 0 {
			if key != "" {
				c.Put(key, base)
			}
			return base, false, nil
		}
		// BuildFromDir read a dirty working tree, so do not cache it under
		// repoKey@commit (otherwise reverting edits later would serve stale
		// dirty symbols). Report the unique dirty/deleted path count directly.
		base.DirtyFiles = countUniqueRelPaths(dirtyPaths, deletedPaths)
		return base, false, nil
	}

	if len(dirtyPaths) == 0 && len(deletedPaths) == 0 {
		return base, cacheHit, nil
	}

	dirtyEntries := make([]FileEntry, 0, len(dirtyPaths))
	allDeleted := make([]string, 0, len(deletedPaths))
	allDeleted = append(allDeleted, deletedPaths...)

	for _, p := range dirtyPaths {
		norm := normalizeRelPath(p)
		if norm == "" {
			continue
		}
		fullPath := filepath.Join(root, filepath.FromSlash(norm))
		info, err := os.Stat(fullPath)
		if err != nil {
			if os.IsNotExist(err) {
				allDeleted = append(allDeleted, norm)
			}
			continue
		}
		if info.IsDir() || info.Size() > MaxFileSize {
			allDeleted = append(allDeleted, norm)
			continue
		}
		data, err := os.ReadFile(fullPath)
		if err != nil {
			continue
		}
		dirtyEntries = append(dirtyEntries, FileEntry{Path: norm, Content: data})
	}

	return base.Overlay(dirtyEntries, allDeleted), cacheHit, nil
}

func countUniqueRelPaths(groups ...[]string) int {
	seen := make(map[string]struct{})
	for _, group := range groups {
		for _, p := range group {
			if norm := normalizeRelPath(p); norm != "" {
				seen[norm] = struct{}{}
			}
		}
	}
	return len(seen)
}
