package semantic

import (
	"context"
	"math"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestFloat16RoundTripAndDotProduct(t *testing.T) {
	a := []float32{0.5, -0.25, 0.75, 0.125, -0.6, 0.33, 0.0, 0.91}
	b := []float32{0.4, -0.30, 0.80, 0.100, -0.5, 0.25, 0.1, 0.88}
	normA := Normalize(a)
	normB := Normalize(b)

	var expected float64
	for i := range normA {
		expected += float64(normA[i]) * float64(normB[i])
	}
	encodedB := EncodeVector(b)
	got := float64(DotF16(normA, encodedB))
	if math.Abs(got-expected) > 0.003 {
		t.Fatalf("DotF16 drift too high: got %.6f, expected %.6f", got, expected)
	}
	if self := float64(DotF16(normA, EncodeVector(a))); math.Abs(self-1.0) > 0.003 {
		t.Fatalf("expected unit self-dot ~1.0, got %.6f", self)
	}
}

func TestFuseRRFRanksDualMatchesFirstAndKeepsSemanticOnlyHits(t *testing.T) {
	both := uuid.New()
	lexOnly := uuid.New()
	semOnly := uuid.New()

	fused := FuseRRF(
		[]RankedID{{ID: lexOnly, Score: 1.0}, {ID: both, Score: 0.8}},
		[]RankedID{{ID: semOnly, Score: 0.9}, {ID: both, Score: 0.7}},
		DefaultRRFK,
	)
	if len(fused) != 3 {
		t.Fatalf("expected 3 fused items, got %d", len(fused))
	}
	if fused[0].ID != both {
		t.Fatalf("expected dual-match item first, got %s", fused[0].ID)
	}
	if fused[0].LexicalRank != 2 || fused[0].SemanticRank != 2 {
		t.Fatalf("unexpected ranks on dual match: %+v", fused[0])
	}
	seenSemOnly := false
	for _, f := range fused {
		if f.ID == semOnly && f.LexicalRank == 0 && f.SemanticRank == 1 {
			seenSemOnly = true
		}
	}
	if !seenSemOnly {
		t.Fatalf("expected semantic-only hit to survive RRF fusion: %+v", fused)
	}
}

func TestChunkMarkdownSplitsByHeadings(t *testing.T) {
	body := "# Overview\nShort intro.\n\n## Authentication\n" + strings.Repeat("OAuth token rotation details. ", 50) + "\n\n## Rollout\nShip gradually."
	chunks := ChunkMarkdown("Security Spec", body, 400, 60)
	if len(chunks) < 3 {
		t.Fatalf("expected >= 3 chunks, got %d", len(chunks))
	}
	if !strings.Contains(chunks[0].Text, "Security Spec") {
		t.Fatalf("expected title prefix in first chunk, got %q", chunks[0].Text)
	}
}

func TestLocalSemanticIndexSearchPrivacyAndRelated(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	otherUser, err := q.CreateUser(ctx, store.CreateUserParams{
		WorkspaceID: ws,
		Email:       "other@example.com",
		Name:        "Other Person",
		Initials:    "OP",
		RoleTitle:   "Member",
	})
	if err != nil {
		t.Fatal(err)
	}

	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	tr := &tracker.Service{Pool: pool}
	rs := &runs.Service{Pool: pool, Tracker: tr, Artifacts: arts}
	memSvc := memory.New(q)

	// 1. Knowledge pages: one shared OAuth page, one private page owned by otherUser.
	authTitle := "OAuth Passkeys and Session Cookies"
	authPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &authTitle,
		Path:     "Security/OAuth Passkeys",
		Body:     "Passkey rotation, browser cookies, and JWT refresh flow for single sign-on.",
		Audience: "shared",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	privTitle := "Secret Login Runbook"
	privPage, err := wk.SaveAsUser(ctx, ws, otherUser.ID, wiki.Save{
		Title:    &privTitle,
		Path:     "Private/Secret Login",
		Body:     "Private credentials and password recovery steps for another person.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	// 2. Memories: one work memory about deployments, one life memory about workouts.
	deployMem, err := memSvc.Save(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID}, memory.Input{
		Title:   "Production rollout checklist",
		Summary: "Always verify staging cutover and release rollback steps before shipping.",
		Type:    "work",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}
	lifeMem, err := memSvc.Save(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID}, memory.Input{
		Title:   "Morning exercise routine",
		Summary: "Lift weights and prioritize protein intake for nutrition and muscle.",
		Type:    "life",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}

	// 3. Chats: one normal chat about passkeys, one temporary chat that MUST NEVER be indexed.
	p, err := (&personas.Service{Pool: pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: me.ID}, personas.NewInput{Name: "Tester"})
	if err != nil {
		t.Fatal(err)
	}
	normalChat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		PersonaID: &p.ID,
		Message:   &runs.ChatMessageInput{Body: "Let's review our signin token and OAuth session architecture."},
	})
	if err != nil {
		t.Fatal(err)
	}
	tempChat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		PersonaID: &p.ID,
		Temporary: true,
		Message:   &runs.ChatMessageInput{Body: "Temporary private login credentials discussion."},
	})
	if err != nil {
		t.Fatal(err)
	}

	svc := New(q, NewLocalConceptEmbedder(), nil)
	stats, err := svc.IndexWorkspace(ctx, ws, 0)
	if err != nil {
		t.Fatal(err)
	}
	if stats.Embedded < 4 {
		t.Fatalf("expected >= 4 embedded items, got %+v", stats)
	}

	// Second pass must skip unchanged items via content_hash.
	stats2, err := svc.IndexWorkspace(ctx, ws, 0)
	if err != nil {
		t.Fatal(err)
	}
	if stats2.Embedded != 0 || stats2.Skipped < 4 {
		t.Fatalf("expected incremental pass to skip unchanged rows, got %+v", stats2)
	}

	// Zero-lexical-overlap semantic query ("login credentials") should hit OAuth Passkeys page
	// and MUST NOT leak otherUser's private page.
	pageHits, err := svc.SearchPages(ctx, ws, &me.ID, false, nil, "login credentials", 10)
	if err != nil {
		t.Fatal(err)
	}
	foundAuth := false
	for _, h := range pageHits {
		if h.ID == privPage.Note.ID {
			t.Fatalf("leaked other user's private page in semantic search: %+v", h)
		}
		if h.ID == authPage.Note.ID {
			foundAuth = true
		}
	}
	if !foundAuth {
		t.Fatalf("expected semantic query 'login credentials' to find OAuth Passkeys page, got %+v", pageHits)
	}

	// ScopeRun must find work/project memory ("deploy pipeline") and NEVER return life memory ("fitness").
	runOwner := memory.Owner{WorkspaceID: ws, UserID: me.ID, PersonaID: &p.ID, Scope: memory.ScopeRun}
	memHits, err := svc.SearchMemories(ctx, runOwner, "", nil, "deploy pipeline release", 10)
	if err != nil {
		t.Fatal(err)
	}
	if len(memHits) == 0 || memHits[0].ID != deployMem.Memory.ID {
		t.Fatalf("expected deploy memory hit, got %+v", memHits)
	}
	lifeHitsInRun, err := svc.SearchMemories(ctx, runOwner, "", nil, "fitness workout nutrition", 10)
	if err != nil {
		t.Fatal(err)
	}
	for _, h := range lifeHitsInRun {
		if h.ID == lifeMem.Memory.ID {
			t.Fatalf("ScopeRun leaked private life memory: %+v", h)
		}
	}

	// Temporary chat must NEVER be indexed or returned by chat semantic search.
	chatHits, err := svc.SearchChats(ctx, ws, me.ID, nil, "login credentials token", 10)
	if err != nil {
		t.Fatal(err)
	}
	foundNormal := false
	for _, h := range chatHits {
		if h.ID == tempChat.ID {
			t.Fatalf("temporary chat was indexed or returned: %+v", h)
		}
		if h.ID == normalChat.ID {
			foundNormal = true
		}
	}
	if !foundNormal {
		t.Fatalf("expected normal chat in semantic search hits, got %+v", chatHits)
	}

	// Related(chat -> page) should surface OAuth Passkeys page and exclude the source chat itself.
	related, err := svc.Related(ctx, RelatedQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Kind:        KindChat,
		SourceID:    normalChat.ID,
		Limit:       10,
	})
	if err != nil {
		t.Fatal(err)
	}
	foundRelatedPage := false
	for _, r := range related {
		if r.Kind == KindChat && r.ID == normalChat.ID {
			t.Fatalf("Related returned source chat itself")
		}
		if r.Kind == KindPage && r.ID == privPage.Note.ID {
			t.Fatalf("Related leaked other user's private page")
		}
		if r.Kind == KindPage && r.ID == authPage.Note.ID {
			foundRelatedPage = true
		}
	}
	if !foundRelatedPage {
		t.Fatalf("expected Related(chat) to surface OAuth Passkeys page, got %+v", related)
	}
}

func TestCorpusIDFAndStrictCorroboration(t *testing.T) {
	// Build a 10-doc workspace where "system" appears in 9 docs (ubiquitous)
	// while "webauthn" and "passkey" appear in only 1 doc (high-IDF domain terms).
	var entries []store.SemanticEmbedding
	for i := 0; i < 9; i++ {
		entries = append(entries, store.SemanticEmbedding{
			SourceKind: KindPage,
			SourceID:   uuid.New(),
			ChunkIndex: 0,
			Title:      "Generic Engineering Doc",
			Snippet:    "This system describes general architecture patterns.",
		})
	}
	entries = append(entries, store.SemanticEmbedding{
		SourceKind: KindPage,
		SourceID:   uuid.New(),
		ChunkIndex: 0,
		Title:      "OAuth Passkey Runbook",
		Snippet:    "Use WebAuthn passkeys and HttpOnly cookies for SSO authentication.",
	})

	idf := buildCorpusIDF(entries)
	if wRare, wCommon := idf.weight("webauthn"), idf.weight("system"); wRare <= wCommon*2 {
		t.Fatalf("expected rare stem weight (%.3f) >> common stem weight (%.3f)", wRare, wCommon)
	}

	// Single ubiquitous word overlap across a multi-term query must NOT corroborate.
	qStems, qConcepts := queryFeatures("How does the distributed consensus raft system elect leaders?")
	if lex, ok := corroborationScore(qStems, qConcepts, "Unrelated Essay", "A complex system of weather patterns.", idf); ok {
		t.Fatalf("expected ubiquitous single-word overlap not to corroborate (lex=%.3f)", lex)
	}

	// Multi-term rare domain overlap DOES corroborate.
	qStems2, qConcepts2 := queryFeatures("Configure WebAuthn passkeys for browser SSO")
	if lex, ok := corroborationScore(qStems2, qConcepts2, "OAuth Passkey Runbook", "Use WebAuthn passkeys and HttpOnly cookies for SSO authentication.", idf); !ok || lex < 0.5 {
		t.Fatalf("expected multi-term rare domain overlap to corroborate with high lex, got ok=%v lex=%.3f", ok, lex)
	}

	// Zero-substance conversational prompt yields empty queryFeatures.
	if stems, concepts := queryFeatures("Go ahead and fix everything in a single PR please"); len(stems) != 0 || len(concepts) != 0 {
		t.Fatalf("expected zero substantive features for meta-conversational prompt, got stems=%v concepts=%v", stems, concepts)
	}
}
