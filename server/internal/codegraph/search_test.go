package codegraph

import (
	"context"
	"errors"
	"sync/atomic"
	"testing"
)

func TestQuerySearchHybridConceptualAndLexical(t *testing.T) {
	idx := BuildFromFiles("commit1", []FileEntry{
		{
			Path: "server/internal/auth/cookie.go",
			Content: []byte(`package auth

// RevokeBrowserSession invalidates the user's sign-in cookie and token.
func RevokeBrowserSession(sessionID string) error {
	return nil
}
`),
		},
		{
			Path: "server/internal/auth/cookie_test.go",
			Content: []byte(`package auth

// TestRevokeBrowserSession verifies cookie invalidation.
func TestRevokeBrowserSession() {}
`),
		},
		{
			Path: "server/internal/runner/worktree.go",
			Content: []byte(`package runner

// SynthesizeWorktreeBranch merges isolated git patch changes back onto HEAD.
func SynthesizeWorktreeBranch(branch string) error {
	return nil
}
`),
		},
		{
			Path: "server/internal/retention/fsrs.go",
			Content: []byte(`package retention

// ComputeNextReviewInterval calculates spaced-repetition stability and difficulty.
func ComputeNextReviewInterval(rating int) int {
	return rating
}
`),
		},
	})

	vecCache := NewVectorCache(128)
	// Conceptual query using synonyms ("login", "credential", "logout") that don't appear verbatim
	// in RevokeBrowserSession; LocalCodeEmbedder's "auth" concept cluster should surface it!
	res := idx.QuerySearch(context.Background(), SearchQuery{
		Query: "where do we handle login credential logout",
		Limit: 5,
	}, nil, vecCache)

	if res.Commit != "commit1" || res.Model != "local-code-concept-v1" {
		t.Fatalf("unexpected header: %+v", res)
	}
	if len(res.Results) == 0 {
		t.Fatalf("expected conceptual search results, got none")
	}
	// Production code RevokeBrowserSession should outrank TestRevokeBrowserSession.
	if res.Results[0].Name != "RevokeBrowserSession" {
		t.Fatalf("top hit = %+v, want RevokeBrowserSession", res.Results[0])
	}
	if res.Results[0].SemanticScore <= 0 {
		t.Fatalf("expected positive semantic score on top hit: %+v", res.Results[0])
	}

	// Lexical + semantic hybrid query for worktree synthesis.
	resWT := idx.QuerySearch(context.Background(), SearchQuery{
		Query: "git worktree patch merge",
		Limit: 5,
	}, nil, vecCache)
	if len(resWT.Results) == 0 || resWT.Results[0].Name != "SynthesizeWorktreeBranch" {
		t.Fatalf("worktree top hit = %+v, want SynthesizeWorktreeBranch", resWT.Results)
	}
	if resWT.Results[0].MatchReason != "hybrid" {
		t.Fatalf("expected hybrid match_reason, got %q", resWT.Results[0].MatchReason)
	}

	// IncludeTests=false omits *_test.go symbols.
	noTests := false
	resNoTests := idx.QuerySearch(context.Background(), SearchQuery{
		Query:        "RevokeBrowserSession",
		IncludeTests: &noTests,
	}, nil, vecCache)
	for _, h := range resNoTests.Results {
		if h.Category == FileCategoryTest {
			t.Fatalf("unexpected test hit when include_tests=false: %+v", h)
		}
	}
}

type countingEmbedder struct {
	inner Embedder
	calls atomic.Int32
	texts atomic.Int32
	fail  bool
}

func (c *countingEmbedder) Model() string { return "counting-test-v1" }
func (c *countingEmbedder) Dim() int      { return c.inner.Dim() }
func (c *countingEmbedder) Embed(ctx context.Context, texts []string) ([][]float32, error) {
	c.calls.Add(1)
	c.texts.Add(int32(len(texts)))
	if c.fail {
		return nil, errors.New("embedder unavailable")
	}
	return c.inner.Embed(ctx, texts)
}

func TestQuerySearchVectorCacheReusesEmbeddingsAcrossOverlaysAndFallsBack(t *testing.T) {
	base := BuildFromFiles("c1", []FileEntry{
		{Path: "a.go", Content: []byte("package p\nfunc AlphaSync() {}\n")},
		{Path: "b.go", Content: []byte("package p\nfunc BetaRender() {}\n")},
	})

	emb := &countingEmbedder{inner: NewLocalCodeEmbedder()}
	vc := NewVectorCache(64)

	// First call embeds query (1) + both symbols (2) = 3 texts.
	res1 := base.QuerySearch(context.Background(), SearchQuery{Query: "alpha sync"}, emb, vc)
	if len(res1.Results) == 0 || res1.Results[0].Name != "AlphaSync" {
		t.Fatalf("res1 = %+v", res1)
	}
	if got := emb.texts.Load(); got != 3 {
		t.Fatalf("first query embedded %d texts, want 3", got)
	}

	// Dirty overlay modifies only b.go -> a.go stays cached, only query (1) + new b.go symbol (1) embedded.
	overlaid := base.Overlay([]FileEntry{
		{Path: "b.go", Content: []byte("package p\nfunc GammaStream() {}\n")},
	}, nil)
	emb.texts.Store(0)
	res2 := overlaid.QuerySearch(context.Background(), SearchQuery{Query: "gamma stream"}, emb, vc)
	if len(res2.Results) == 0 || res2.Results[0].Name != "GammaStream" {
		t.Fatalf("res2 = %+v", res2)
	}
	if got := emb.texts.Load(); got != 2 {
		t.Fatalf("overlaid query embedded %d texts, want 2 (1 query + 1 changed symbol)", got)
	}

	// Failing external embedder falls back cleanly to LocalCodeEmbedder.
	failing := &countingEmbedder{inner: NewLocalCodeEmbedder(), fail: true}
	res3 := overlaid.QuerySearch(context.Background(), SearchQuery{Query: "alpha sync"}, failing, vc)
	if res3.Model != "local-code-concept-v1" || len(res3.Results) == 0 || res3.Results[0].Name != "AlphaSync" {
		t.Fatalf("fallback search failed: %+v", res3)
	}
}

type asymmetricCountingEmbedder struct {
	inner      Embedder
	queryCalls atomic.Int32
	docCalls   atomic.Int32
}

func (a *asymmetricCountingEmbedder) Model() string { return "bge-small-en-v1.5" }
func (a *asymmetricCountingEmbedder) Dim() int      { return a.inner.Dim() }
func (a *asymmetricCountingEmbedder) Embed(ctx context.Context, texts []string) ([][]float32, error) {
	a.docCalls.Add(1)
	return a.inner.Embed(ctx, texts)
}
func (a *asymmetricCountingEmbedder) EmbedQuery(ctx context.Context, query string) ([]float32, error) {
	a.queryCalls.Add(1)
	vecs, err := a.inner.Embed(ctx, []string{query})
	if err != nil || len(vecs) == 0 {
		return nil, err
	}
	return vecs[0], nil
}

func TestQuerySearchUsesAsymmetricEmbedQueryWhenSupported(t *testing.T) {
	idx := BuildFromFiles("c2", []FileEntry{
		{Path: "a.go", Content: []byte("package p\nfunc SyncLedger() {}\n")},
	})
	emb := &asymmetricCountingEmbedder{inner: NewLocalCodeEmbedder()}
	res := idx.QuerySearch(context.Background(), SearchQuery{Query: "ledger sync"}, emb, NewVectorCache(16))
	if res.Model != "bge-small-en-v1.5" || len(res.Results) == 0 {
		t.Fatalf("unexpected asymmetric search result: %+v", res)
	}
	if emb.queryCalls.Load() != 1 || emb.docCalls.Load() != 1 {
		t.Fatalf("expected 1 EmbedQuery + 1 doc Embed call, got query=%d doc=%d", emb.queryCalls.Load(), emb.docCalls.Load())
	}
}
