package codegraph

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func TestGoParserAndStructuralInterfaces(t *testing.T) {
	files := []FileEntry{
		{
			Path: "store/store.go",
			Content: []byte(`package store

// Storage defines persistence operations.
// Implementations may be in-memory or SQL-backed.
type Storage interface {
	Get(id string) (string, error)
	Save(id, val string) error
}

// internalChecker has an unexported method so only same-package types satisfy it.
type internalChecker interface {
	check() bool
}

type Empty interface{}

const DefaultTimeout = 30

var GlobalVersion = "1.0"

// MemoryStore implements Storage and internalChecker.
type MemoryStore struct {
	data map[string]string
}

func (m *MemoryStore) Get(id string) (string, error) {
	return m.data[id], nil
}

func (m *MemoryStore) Save(id, val string) error {
	m.data[id] = val
	return nil
}

func (m *MemoryStore) check() bool {
	return len(m.data) >= 0
}

type GenericBox[T any] struct {
	val T
}

func (g *GenericBox[T]) Unwrap() T {
	return g.val
}
`),
		},
		{
			Path: "app/service.go",
			Content: []byte(`package app

import "example.com/store"

// DiskStore satisfies store.Storage from another package,
// but NOT store.internalChecker because check() is unexported.
type DiskStore struct {
	root string
}

func (d *DiskStore) Get(id string) (string, error) {
	return d.readRaw(id), nil
}

func (d *DiskStore) Save(id, val string) error {
	return nil
}

func (d *DiskStore) check() bool {
	return true
}

func (d *DiskStore) readRaw(id string) string {
	return id
}

type Service struct {
	Store store.Storage
}

// NewService wires a Service with a MemoryStore.
func NewService() *Service {
	ms := &store.MemoryStore{}
	_ = ms.Save("k", "v")
	return &Service{Store: ms}
}

func (s *Service) Load(id string) (string, error) {
	return s.Store.Get(id)
}
`),
		},
	}

	idx := BuildFromFiles("abc123", files)
	if idx.FileCount() != 2 {
		t.Fatalf("FileCount = %d, want 2", idx.FileCount())
	}

	// Verify Storage interface has Methods and both MemoryStore + DiskStore as Implementers.
	defRes := idx.QueryDefinition(DefinitionQuery{Symbol: "Storage"})
	if len(defRes.Definitions) != 1 {
		t.Fatalf("Storage definitions = %d, want 1", len(defRes.Definitions))
	}
	storageDef := defRes.Definitions[0]
	if storageDef.Kind != KindInterface {
		t.Errorf("Storage kind = %q, want %q", storageDef.Kind, KindInterface)
	}
	if !strings.Contains(storageDef.Doc, "Storage defines persistence operations.") {
		t.Errorf("Storage doc = %q", storageDef.Doc)
	}
	if len(storageDef.Methods) != 2 || storageDef.Methods[0] != "Get" || storageDef.Methods[1] != "Save" {
		t.Errorf("Storage methods = %v, want [Get Save]", storageDef.Methods)
	}
	implNames := make(map[string]bool)
	for _, impl := range storageDef.Implementers {
		implNames[impl.Name] = true
	}
	if !implNames["MemoryStore"] || !implNames["DiskStore"] {
		t.Errorf("Storage implementers = %v, want MemoryStore and DiskStore", implNames)
	}

	// Verify internalChecker is only satisfied by same-package MemoryStore, not app.DiskStore.
	chkRes := idx.QueryDefinition(DefinitionQuery{Symbol: "internalChecker"})
	if len(chkRes.Definitions) != 1 {
		t.Fatalf("internalChecker definitions = %d, want 1", len(chkRes.Definitions))
	}
	if len(chkRes.Definitions[0].Implementers) != 1 || chkRes.Definitions[0].Implementers[0].Name != "MemoryStore" {
		t.Errorf("internalChecker implementers = %+v, want only MemoryStore", chkRes.Definitions[0].Implementers)
	}

	// Verify Empty interface has no implementers.
	emptyRes := idx.QueryDefinition(DefinitionQuery{Symbol: "Empty"})
	if len(emptyRes.Definitions) != 1 || len(emptyRes.Definitions[0].Implementers) != 0 {
		t.Errorf("Empty interface should have 0 implementers, got %+v", emptyRes.Definitions)
	}

	// Verify generic receiver method stripped type params and pointer.
	boxRes := idx.QueryDefinition(DefinitionQuery{Symbol: "GenericBox"})
	if len(boxRes.Definitions) != 1 {
		t.Fatalf("GenericBox definitions = %d, want 1", len(boxRes.Definitions))
	}
	if len(boxRes.Definitions[0].Members) != 1 || boxRes.Definitions[0].Members[0].Name != "Unwrap" {
		t.Errorf("GenericBox members = %+v, want [Unwrap]", boxRes.Definitions[0].Members)
	}

	// Verify callers with enclosing Caller name.
	saveCallers := idx.QueryCallers(CallersQuery{Symbol: "Save"})
	if saveCallers.Total != 1 {
		t.Fatalf("Save callers total = %d, want 1; refs=%+v", saveCallers.Total, saveCallers.References)
	}
	if saveCallers.References[0].Caller != "NewService" || saveCallers.References[0].Container != "ms" {
		t.Errorf("Save caller ref = %+v, want Caller=NewService Container=ms", saveCallers.References[0])
	}

	getCallers := idx.QueryCallers(CallersQuery{Symbol: "Get", Container: "Store"})
	if getCallers.Total != 1 || getCallers.References[0].Caller != "Service.Load" {
		t.Errorf("Get callers = %+v, want Caller=Service.Load", getCallers.References)
	}

	readRawCallers := idx.QueryCallers(CallersQuery{Symbol: "readRaw"})
	if readRawCallers.Total != 1 || readRawCallers.References[0].Caller != "DiskStore.Get" {
		t.Errorf("readRaw callers = %+v, want Caller=DiskStore.Get", readRawCallers.References)
	}
}

func TestGoSameNamedInterfacesInDifferentPackagesDoNotCollide(t *testing.T) {
	files := []FileEntry{
		{
			Path: "playground/gateway.go",
			Content: []byte(`package playground

type Backend interface {
	ReadFile(path string) ([]byte, error)
	Logs() string
}

type fakeGatewayBackend struct{}

func (fakeGatewayBackend) ReadFile(string) ([]byte, error) { return nil, nil }
func (fakeGatewayBackend) Logs() string                    { return "" }
`),
		},
		{
			Path: "runner/backend.go",
			Content: []byte(`package runner

type Backend interface {
	Name() string
	Start() error
}

type Fake struct{}

func (*Fake) Name() string { return "fake" }
func (*Fake) Start() error { return nil }

type MicroVM struct{}

func (*MicroVM) Name() string { return "microvm" }
func (*MicroVM) Start() error { return nil }
`),
		},
	}

	idx := BuildFromFiles("collide-sha", files)
	res := idx.QueryDefinition(DefinitionQuery{Symbol: "Backend"})
	if len(res.Definitions) != 2 {
		t.Fatalf("Backend definitions = %d, want 2", len(res.Definitions))
	}

	byFile := make(map[string][]string, 2)
	for _, def := range res.Definitions {
		var names []string
		for _, impl := range def.Implementers {
			names = append(names, impl.Name)
		}
		byFile[def.File] = names
	}

	gotPlayground := strings.Join(byFile["playground/gateway.go"], ",")
	if gotPlayground != "fakeGatewayBackend" {
		t.Errorf("playground.Backend implementers = %q, want fakeGatewayBackend", gotPlayground)
	}
	gotRunner := strings.Join(byFile["runner/backend.go"], ",")
	if gotRunner != "Fake,MicroVM" {
		t.Errorf("runner.Backend implementers = %q, want Fake,MicroVM", gotRunner)
	}
}

func TestSwiftParser(t *testing.T) {
	files := []FileEntry{
		{
			Path: "macos/Sources/ChatStore.swift",
			Content: []byte(`import Foundation

/// Persists chat state to disk.
protocol Persistable: Sendable {
    func save() throws
    func load() throws
}

@MainActor
public final class ChatStore: ObservableObject {
    private let encoder = JSONEncoder()

    /* Nested /* block */ comment with fake func fakeFunc() { fakeCall() } */
    public init() {
        bootstrapDefaults()
    }

    public func sendMessage(_ text: String) {
        if text.isEmpty {
            print("ignoring func notACall()")
            return
        }
        guard validateText(text) else { return }
        apiClient.postMessage(text)
    }

    private func validateText(_ text: String) -> Bool {
        return !text.isEmpty
    }
}

extension ChatStore: Persistable {
    func save() throws {
        encoder.encode(self)
    }

    func load() throws {}
}

actor SyncWorker {
    func runSync() async {
        await refreshToken()
    }
}

typealias MessageID = UUID
`),
		},
	}

	idx := BuildFromFiles("swift-sha", files)

	// Protocol definition + methods + implementers (propagated from extension ChatStore: Persistable).
	protoRes := idx.QueryDefinition(DefinitionQuery{Symbol: "Persistable"})
	if len(protoRes.Definitions) != 1 {
		t.Fatalf("Persistable definitions = %d, want 1", len(protoRes.Definitions))
	}
	proto := protoRes.Definitions[0]
	if proto.Kind != KindProtocol {
		t.Errorf("Persistable kind = %q, want protocol", proto.Kind)
	}
	if len(proto.Methods) != 2 || proto.Methods[0] != "save" || proto.Methods[1] != "load" {
		t.Errorf("Persistable methods = %v, want [save load]", proto.Methods)
	}
	if len(proto.Implementers) != 1 || proto.Implementers[0].Name != "ChatStore" {
		t.Errorf("Persistable implementers = %+v, want [ChatStore]", proto.Implementers)
	}

	// ChatStore definition + members (including extension methods and init).
	storeRes := idx.QueryDefinition(DefinitionQuery{Symbol: "ChatStore"})
	if len(storeRes.Definitions) < 1 {
		t.Fatalf("ChatStore definitions = %d, want >= 1", len(storeRes.Definitions))
	}
	storeDef := storeRes.Definitions[0]
	if storeDef.Kind != KindClass {
		t.Errorf("ChatStore top definition kind = %q, want class", storeDef.Kind)
	}
	memberNames := make(map[string]bool)
	for _, m := range storeDef.Members {
		memberNames[m.Name] = true
	}
	for _, want := range []string{"init", "sendMessage", "validateText", "save", "load"} {
		if !memberNames[want] {
			t.Errorf("ChatStore missing member %q; got %v", want, memberNames)
		}
	}

	// Actor & typealias extracted.
	actorRes := idx.QueryDefinition(DefinitionQuery{Symbol: "SyncWorker"})
	if len(actorRes.Definitions) != 1 || actorRes.Definitions[0].Kind != KindActor {
		t.Errorf("SyncWorker = %+v, want actor", actorRes.Definitions)
	}
	aliasRes := idx.QueryDefinition(DefinitionQuery{Symbol: "MessageID"})
	if len(aliasRes.Definitions) != 1 || aliasRes.Definitions[0].Kind != KindType {
		t.Errorf("MessageID = %+v, want type", aliasRes.Definitions)
	}

	// Calls inside methods record enclosing Caller and skip keywords/comments/strings.
	postCallers := idx.QueryCallers(CallersQuery{Symbol: "postMessage"})
	if postCallers.Total != 1 || postCallers.References[0].Caller != "ChatStore.sendMessage" || postCallers.References[0].Container != "apiClient" {
		t.Errorf("postMessage callers = %+v", postCallers.References)
	}
	if fakeCallers := idx.QueryCallers(CallersQuery{Symbol: "fakeCall"}); fakeCallers.Total != 0 {
		t.Errorf("commented fakeCall should not be indexed: %+v", fakeCallers.References)
	}
	if strCallers := idx.QueryCallers(CallersQuery{Symbol: "notACall"}); strCallers.Total != 0 {
		t.Errorf("string literal notACall should not be indexed: %+v", strCallers.References)
	}
	if kwCallers := idx.QueryCallers(CallersQuery{Symbol: "print"}); kwCallers.Total != 0 {
		t.Errorf("skipped keyword print should not be indexed: %+v", kwCallers.References)
	}
}

func TestTypeScriptParser(t *testing.T) {
	files := []FileEntry{
		{
			Path: "web/src/client.ts",
			Content: []byte(`/**
 * Transport interface for API requests.
 */
export interface Transport {
  send(payload: string): Promise<void>;
  close(): void;
}

export type RequestID = string;

export enum Status {
  Idle = "idle",
  Busy = "busy",
}

export const DEFAULT_ENDPOINT = "/api/v1";

export class HttpTransport implements Transport {
  async send(payload: string): Promise<void> {
    if (payload.length === 0) {
      return;
    }
    await fetchWithRetry(DEFAULT_ENDPOINT, payload);
  }

  close(): void {
    cleanupSocket();
  }
}

export const fetchWithRetry = async (url: string, body: string) => {
  return performFetch(url, body);
};

function performFetch(url: string, body: string) {
  return url + body;
}
`),
		},
	}

	idx := BuildFromFiles("ts-sha", files)

	// Interface + Methods + Implementers.
	ifaceRes := idx.QueryDefinition(DefinitionQuery{Symbol: "Transport"})
	if len(ifaceRes.Definitions) != 1 {
		t.Fatalf("Transport definitions = %d, want 1", len(ifaceRes.Definitions))
	}
	iface := ifaceRes.Definitions[0]
	if iface.Kind != KindInterface {
		t.Errorf("Transport kind = %q, want interface", iface.Kind)
	}
	if !strings.Contains(iface.Doc, "Transport interface for API requests.") {
		t.Errorf("Transport doc = %q", iface.Doc)
	}
	if len(iface.Methods) != 2 || iface.Methods[0] != "send" || iface.Methods[1] != "close" {
		t.Errorf("Transport methods = %v, want [send close]", iface.Methods)
	}
	if len(iface.Implementers) != 1 || iface.Implementers[0].Name != "HttpTransport" {
		t.Errorf("Transport implementers = %+v, want [HttpTransport]", iface.Implementers)
	}

	// Arrow function, function, enum, type, exported const.
	for sym, wantKind := range map[string]string{
		"fetchWithRetry":   KindFunc,
		"performFetch":     KindFunc,
		"Status":           KindEnum,
		"RequestID":        KindType,
		"DEFAULT_ENDPOINT": KindConst,
	} {
		r := idx.QueryDefinition(DefinitionQuery{Symbol: sym})
		if len(r.Definitions) != 1 || r.Definitions[0].Kind != wantKind {
			t.Errorf("symbol %q = %+v, want kind %q", sym, r.Definitions, wantKind)
		}
	}

	// Callers.
	callers := idx.QueryCallers(CallersQuery{Symbol: "fetchWithRetry"})
	if callers.Total != 1 || callers.References[0].Caller != "HttpTransport.send" {
		t.Errorf("fetchWithRetry callers = %+v, want Caller=HttpTransport.send", callers.References)
	}
	pfCallers := idx.QueryCallers(CallersQuery{Symbol: "performFetch"})
	if pfCallers.Total != 1 || pfCallers.References[0].Caller != "fetchWithRetry" {
		t.Errorf("performFetch callers = %+v, want Caller=fetchWithRetry", pfCallers.References)
	}
}

func TestMalformedFilesDoNotPanic(t *testing.T) {
	malformed := []FileEntry{
		{Path: "bad.go", Content: []byte("package broken\nfunc (x * struct { {{{{{")},
		{Path: "bad.swift", Content: []byte("class Broken: {{{ /* unterminated\n\"unterminated")},
		{Path: "bad.ts", Content: []byte("export class Broken implements {{{ `unterminated\n/* unterminated")},
	}
	idx := BuildFromFiles("bad-sha", malformed)
	if idx.FileCount() != 3 {
		t.Fatalf("FileCount = %d, want 3", idx.FileCount())
	}
}

func TestSupportedFileFiltering(t *testing.T) {
	cases := []struct {
		path string
		want bool
	}{
		{"server/main.go", true},
		{"macos/App.swift", true},
		{"web/src/App.tsx", true},
		{"web/src/util.js", true},
		{"web/src/util.jsx", true},
		{"vendor/pkg/a.go", false},
		{"web/node_modules/pkg/index.ts", false},
		{".git/hooks/pre-commit.js", false},
		{"web/dist/bundle.js", false},
		{"macos/.build/checkouts/foo.swift", false},
		{".vesper-run/tmp.go", false},
		{"third_party/lib/a.go", false},
		{"README.md", false},
	}
	for _, tc := range cases {
		if got := SupportedFile(tc.path); got != tc.want {
			t.Errorf("SupportedFile(%q) = %v, want %v", tc.path, got, tc.want)
		}
	}
}

func TestQuerySymbolsRanking(t *testing.T) {
	files := []FileEntry{
		{
			Path: "pkg/search.go",
			Content: []byte(`package pkg

func QuerySymbols() {}
func QuerySymbolsFast() {}
func runQuerySymbols() {}
func quickSearch() {}
`),
		},
	}
	idx := BuildFromFiles("rank-sha", files)

	res := idx.QuerySymbols(SymbolsQuery{Query: "QuerySymbols"})
	if res.Total != 3 {
		t.Fatalf("Total = %d, want 3; symbols=%+v", res.Total, res.Symbols)
	}
	if res.Symbols[0].Name != "QuerySymbols" || res.Symbols[1].Name != "QuerySymbolsFast" || res.Symbols[2].Name != "runQuerySymbols" {
		t.Errorf("unexpected ranking order: %+v", res.Symbols)
	}

	// CamelCase matching ("qs" matches QuerySymbols and quickSearch).
	camelRes := idx.QuerySymbols(SymbolsQuery{Query: "qs"})
	if camelRes.Total < 2 {
		t.Fatalf("camel query 'qs' total = %d, want >= 2; symbols=%+v", camelRes.Total, camelRes.Symbols)
	}
}

func TestCacheOverlayAndConcurrency(t *testing.T) {
	dir := t.TempDir()
	aPath := filepath.Join(dir, "a.go")
	bPath := filepath.Join(dir, "b.go")

	if err := os.WriteFile(aPath, []byte(`package demo

func Alpha() {}
`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(bPath, []byte(`package demo

func Beta() {}
`), 0o644); err != nil {
		t.Fatal(err)
	}

	cache := NewCache(2)

	// 1. First ResolveDir is a cache miss.
	baseIdx, hit, err := cache.ResolveDir("repo1", dir, "commit-1", nil, nil)
	if err != nil {
		t.Fatalf("ResolveDir miss failed: %v", err)
	}
	if hit {
		t.Fatalf("expected cache miss on first call")
	}
	if baseIdx.DirtyFiles != 0 {
		t.Fatalf("baseIdx.DirtyFiles = %d, want 0", baseIdx.DirtyFiles)
	}

	// 2. Second ResolveDir with same commit is a cache hit.
	hitIdx, hit, err := cache.ResolveDir("repo1", dir, "commit-1", nil, nil)
	if err != nil {
		t.Fatalf("ResolveDir hit failed: %v", err)
	}
	if !hit || hitIdx != baseIdx {
		t.Fatalf("expected cache hit returning same base index pointer")
	}

	// 3. Modify a.go on disk (shifting Alpha's line and adding Gamma) and delete b.go.
	if err := os.WriteFile(aPath, []byte(`package demo

// Added comment lines to shift Alpha down.
// Second line.
func Alpha(x int) int { return x }

func Gamma() {}
`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(bPath); err != nil {
		t.Fatal(err)
	}

	overlayIdx, hit, err := cache.ResolveDir("repo1", dir, "commit-1", []string{"a.go"}, []string{"b.go"})
	if err != nil {
		t.Fatalf("ResolveDir overlay failed: %v", err)
	}
	if !hit {
		t.Fatalf("expected base commit cache hit for overlay")
	}
	if overlayIdx.DirtyFiles != 2 {
		t.Errorf("overlayIdx.DirtyFiles = %d, want 2", overlayIdx.DirtyFiles)
	}

	// Verify overlay has updated Alpha line & signature, new Gamma, and removed Beta.
	alphaOverlay := overlayIdx.QueryDefinition(DefinitionQuery{Symbol: "Alpha"})
	if len(alphaOverlay.Definitions) != 1 || alphaOverlay.Definitions[0].Line != 5 || !strings.Contains(alphaOverlay.Definitions[0].Signature, "Alpha(x int) int") {
		t.Errorf("overlay Alpha = %+v", alphaOverlay.Definitions)
	}
	gammaOverlay := overlayIdx.QueryDefinition(DefinitionQuery{Symbol: "Gamma"})
	if len(gammaOverlay.Definitions) != 1 {
		t.Errorf("overlay Gamma = %+v, want 1", gammaOverlay.Definitions)
	}
	betaOverlay := overlayIdx.QueryDefinition(DefinitionQuery{Symbol: "Beta"})
	if len(betaOverlay.Definitions) != 0 {
		t.Errorf("overlay Beta = %+v, want 0 (deleted)", betaOverlay.Definitions)
	}

	// Verify cached base index was NOT mutated!
	alphaBase := baseIdx.QueryDefinition(DefinitionQuery{Symbol: "Alpha"})
	if len(alphaBase.Definitions) != 1 || alphaBase.Definitions[0].Line != 3 {
		t.Errorf("base Alpha mutated! got %+v", alphaBase.Definitions)
	}
	gammaBase := baseIdx.QueryDefinition(DefinitionQuery{Symbol: "Gamma"})
	if len(gammaBase.Definitions) != 0 {
		t.Errorf("base Gamma mutated! got %+v", gammaBase.Definitions)
	}
	betaBase := baseIdx.QueryDefinition(DefinitionQuery{Symbol: "Beta"})
	if len(betaBase.Definitions) != 1 {
		t.Errorf("base Beta mutated! got %+v", betaBase.Definitions)
	}

	// 4. Verify LRU eviction with maxEntries=2.
	cache.Put(CacheKey("repo1", "commit-2"), BuildFromFiles("commit-2", nil))
	// Touch commit-1 so commit-2 becomes LRU.
	if _, ok := cache.Get(CacheKey("repo1", "commit-1")); !ok {
		t.Fatalf("commit-1 should still be cached")
	}
	cache.Put(CacheKey("repo1", "commit-3"), BuildFromFiles("commit-3", nil))
	if _, ok := cache.Get(CacheKey("repo1", "commit-2")); ok {
		t.Errorf("commit-2 should have been evicted as LRU")
	}
	if _, ok := cache.Get(CacheKey("repo1", "commit-1")); !ok {
		t.Errorf("commit-1 should still be in cache")
	}

	// 5. Verify concurrent access under -race.
	var wg sync.WaitGroup
	for g := 0; g < 8; g++ {
		wg.Add(1)
		go func(id int) {
			defer wg.Done()
			for i := 0; i < 20; i++ {
				key := CacheKey("repo-race", fmt.Sprintf("c-%d", i%4))
				cache.Put(key, BuildFromFiles(key, []FileEntry{
					{Path: "x.go", Content: []byte("package p\nfunc F() {}\n")},
				}))
				if idx, ok := cache.Get(key); ok {
					_ = idx.QuerySymbols(SymbolsQuery{Query: "F"})
				}
			}
		}(g)
	}
	wg.Wait()
}

func TestCacheResolveDirDirtyColdStartDoesNotPoisonCommitCache(t *testing.T) {
	dir := t.TempDir()
	aPath := filepath.Join(dir, "a.go")
	dirtyPath := filepath.Join(dir, "dirty.go")

	if err := os.WriteFile(aPath, []byte("package demo\n\nfunc CleanSym() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(dirtyPath, []byte("package demo\n\nfunc DirtyOnly() {}\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	cache := NewCache(4)

	// Cold call while working tree is already dirty must return DirtyOnly
	// without caching the dirty snapshot as the clean base for commit-1.
	coldDirty, hit, err := cache.ResolveDir("repo1", dir, "commit-1", []string{"dirty.go"}, nil)
	if err != nil {
		t.Fatalf("ResolveDir cold dirty: %v", err)
	}
	if hit {
		t.Fatalf("expected cache miss on dirty cold start")
	}
	if coldDirty.DirtyFiles != 1 {
		t.Errorf("coldDirty.DirtyFiles = %d, want 1", coldDirty.DirtyFiles)
	}
	if res := coldDirty.QueryDefinition(DefinitionQuery{Symbol: "DirtyOnly"}); len(res.Definitions) != 1 {
		t.Fatalf("expected DirtyOnly in cold dirty index, got %+v", res.Definitions)
	}

	// Revert the dirty file; next clean call must NOT observe stale DirtyOnly
	// and must now populate the clean base cache.
	if err := os.Remove(dirtyPath); err != nil {
		t.Fatal(err)
	}
	cleanIdx, hit, err := cache.ResolveDir("repo1", dir, "commit-1", nil, nil)
	if err != nil {
		t.Fatalf("ResolveDir clean after revert: %v", err)
	}
	if hit {
		t.Fatalf("expected cache miss when building clean base after dirty cold start")
	}
	if cleanIdx.DirtyFiles != 0 {
		t.Errorf("cleanIdx.DirtyFiles = %d, want 0", cleanIdx.DirtyFiles)
	}
	if res := cleanIdx.QueryDefinition(DefinitionQuery{Symbol: "DirtyOnly"}); len(res.Definitions) != 0 {
		t.Fatalf("poisoned cache leaked reverted DirtyOnly: %+v", res.Definitions)
	}
	if res := cleanIdx.QueryDefinition(DefinitionQuery{Symbol: "CleanSym"}); len(res.Definitions) != 1 {
		t.Fatalf("CleanSym missing from clean index: %+v", res.Definitions)
	}

	// Subsequent clean call should hit the clean cached base.
	hitIdx, hit, err := cache.ResolveDir("repo1", dir, "commit-1", nil, nil)
	if err != nil {
		t.Fatalf("ResolveDir warm clean: %v", err)
	}
	if !hit || hitIdx != cleanIdx {
		t.Fatalf("expected warm cache hit returning clean base")
	}
}

func TestSupportedFileIgnoresScratchDirsNotVesperConfig(t *testing.T) {
	if !SupportedFile(".vesper/helper.go") {
		t.Error("expected .vesper/ config directory files to stay indexed")
	}
	for _, excluded := range []string{".vesper-run/tmp.go", ".lazyagents/tmp.go"} {
		if SupportedFile(excluded) {
			t.Errorf("expected scratch path %q to be excluded from codegraph", excluded)
		}
	}
}
