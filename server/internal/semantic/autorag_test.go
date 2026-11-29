package semantic_test

import (
	"bytes"
	"compress/zlib"
	"context"
	"fmt"
	"io"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type memBlobReader struct {
	data map[string][]byte
}

func (m memBlobReader) Get(_ context.Context, bucket, key string) (blob.Object, error) {
	b, ok := m.data[bucket+"/"+key]
	if !ok {
		return blob.Object{}, blob.ErrNotFound
	}
	return blob.Object{
		Body:          io.NopCloser(bytes.NewReader(b)),
		ContentLength: int64(len(b)),
	}, nil
}

func makeTestFlatePDF(text string) []byte {
	content := fmt.Sprintf("BT /F1 12 Tf 72 720 Td (%s) Tj ET\n", text)
	var compressed bytes.Buffer
	zw := zlib.NewWriter(&compressed)
	_, _ = zw.Write([]byte(content))
	_ = zw.Close()
	var pdf bytes.Buffer
	pdf.WriteString("%PDF-1.4\n1 0 obj\n<< /Length ")
	pdf.WriteString(fmt.Sprintf("%d", compressed.Len()))
	pdf.WriteString(" /Filter /FlateDecode >>\nstream\n")
	pdf.Write(compressed.Bytes())
	pdf.WriteString("\nendstream\nendobj\n%%EOF\n")
	return pdf.Bytes()
}

func TestExtractLibraryTextPDFAndMarkup(t *testing.T) {
	pdfBytes := makeTestFlatePDF("Quantum propulsion orbital transfer protocol")
	gotPDF := semantic.ExtractLibraryText("application/pdf", "propulsion.pdf", pdfBytes)
	if !strings.Contains(gotPDF, "Quantum propulsion orbital transfer protocol") {
		t.Fatalf("PDF extraction failed, got %q", gotPDF)
	}

	gotHTML := semantic.ExtractLibraryText("text/html", "doc.html", []byte("<html><script>bad()</script><body><h1>Umbra Campaign</h1><p>Shadowfell lore</p></body></html>"))
	if !strings.Contains(gotHTML, "Umbra Campaign") || strings.Contains(gotHTML, "bad()") {
		t.Fatalf("HTML extraction failed, got %q", gotHTML)
	}

	gotMD := semantic.ExtractLibraryText("text/markdown", "notes.md", []byte("# Checklist\nDeploy Postgres 17"))
	if !strings.Contains(gotMD, "Deploy Postgres 17") {
		t.Fatalf("Markdown extraction failed, got %q", gotMD)
	}
}

func TestChunkChatTranscriptMultiTurn(t *testing.T) {
	var turns []semantic.ChatTurnSlice
	for i := 1; i <= 20; i++ {
		turns = append(turns, semantic.ChatTurnSlice{
			Seq:  int64(i),
			Role: "user",
			Body: fmt.Sprintf("Turn %d discussing Kubernetes ingress routing and TLS certificates %s", i, strings.Repeat("detail ", 30)),
		})
	}
	chunks := semantic.ChunkChatTranscript("Infra debugging", turns, 600, 80, 40)
	if len(chunks) < 3 {
		t.Fatalf("expected multi-chunk transcript, got %d chunks", len(chunks))
	}
	if !strings.HasPrefix(chunks[0].Text, "Infra debugging\n") {
		t.Fatalf("chunk 0 missing title prefix: %q", chunks[0].Text)
	}
}

func TestRecallForTurnFullTranscriptLibraryPinMuteAndPrivacy(t *testing.T) {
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
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	memSvc := memory.New(q)

	// Create a Knowledge page, a long-tail Memory, a multi-turn Chat, and a PDF Library item.
	pageTitle := "OAuth Passkey Runbook"
	page, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &pageTitle,
		Path:     "Security/OAuth Passkey",
		Body:     "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Internal agent-audience page must NEVER be recalled into a user chat.
	agentTitle := "Internal Agent Scratch"
	agentPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &agentTitle,
		Path:     "Internal/Agent Scratch",
		Body:     "WebAuthn passkeys internal agent instructions secret",
		Audience: "agent",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	tailMem, err := memSvc.Save(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID}, memory.Input{
		Title:   "Zero-trust authentication preference",
		Summary: "Prefer passkeys and hardware security keys over SMS OTP for login.",
		Type:    "preference",
	}, memory.Source{Label: "test"})
	if err != nil {
		t.Fatal(err)
	}

	p, err := (&personas.Service{Pool: pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: me.ID}, personas.NewInput{Name: "AutoRAG Tester"})
	if err != nil {
		t.Fatal(err)
	}
	rs := &runs.Service{Pool: pool, Tracker: &tracker.Service{Pool: pool}, Artifacts: arts}
	oldChat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		Title:     "Auth migration thread",
		PersonaID: &p.ID,
		Message:   &runs.ChatMessageInput{Body: "Let us migrate WebAuthn passkeys and SSO token rotation before launch."},
	})
	if err != nil {
		t.Fatal(err)
	}
	oldChatID := oldChat.ID
	if _, err := q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: oldChatID, Role: "assistant",
		BodyMd:      "Agreed: we will roll out passkeys with HttpOnly refresh cookies.",
		ContextRefs: []byte("[]"), Citations: []byte("[]"),
	}); err != nil {
		t.Fatal(err)
	}

	// PDF Library item indexed locally via FlateDecode extraction.
	pdfBytes := makeTestFlatePDF("Passkey SSO migration checklist and WebAuthn token verification")
	libItem, err := q.CreateLibraryItem(ctx, store.CreateLibraryItemParams{
		WorkspaceID: ws,
		UserID:      me.ID,
		Kind:        "document",
		Title:       "SSO Checklist PDF",
		Filename:    "sso-checklist.pdf",
		ContentType: "application/pdf",
		SizeBytes:   int64(len(pdfBytes)),
		BlobKey:     "docs/sso-checklist.pdf",
	})
	if err != nil {
		t.Fatal(err)
	}

	// Unrelated page to test explicit pinning overrides low similarity.
	pinTitle := "Umbra D&D House Rules"
	pinPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &pinTitle,
		Path:     "DnD/House Rules",
		Body:     "Drinking a healing potion is a bonus action in combat.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	sem.Blobs = memBlobReader{data: map[string][]byte{"artifacts/docs/sso-checklist.pdf": pdfBytes}}
	sem.BlobBucket = "artifacts"

	if _, err := sem.IndexWorkspace(ctx, ws, 0); err != nil {
		t.Fatal(err)
	}

	activeChat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		Title:     "Current chat",
		PersonaID: &p.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	activeChatID := activeChat.ID

	// Pin the D&D page to this chat, and mute the OAuth page globally.
	if _, err := q.UpsertChatContextPreference(ctx, store.UpsertChatContextPreferenceParams{
		WorkspaceID: ws, UserID: me.ID, ChatID: &activeChatID,
		SourceKind: semantic.KindPage, SourceID: pinPage.Note.ID, Mode: "pin",
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := q.UpsertChatContextPreference(ctx, store.UpsertChatContextPreferenceParams{
		WorkspaceID: ws, UserID: me.ID, ChatID: nil,
		SourceKind: semantic.KindPage, SourceID: page.Note.ID, Mode: "mute",
	}); err != nil {
		t.Fatal(err)
	}

	res, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID:             ws,
		UserID:                  me.ID,
		ChatID:                  activeChatID,
		Prompt:                  "How should we handle WebAuthn passkeys and SSO login tokens?",
		AlreadyIndexedMemoryIDs: map[uuid.UUID]bool{}, // tailMem is NOT in top-50 -> gets tail boost
	})
	if err != nil {
		t.Fatal(err)
	}

	gotIDs := map[string]semantic.RecalledItem{}
	for _, it := range res.Items {
		gotIDs[it.ID] = it
	}
	if it, ok := gotIDs[pinPage.Note.ID.String()]; !ok || !it.Pinned || it.PinScope != "chat" {
		t.Fatalf("expected chat-pinned page %s with pin_scope=chat in recall results, got %+v", pinPage.Note.ID, res.Items)
	}
	if _, ok := gotIDs[page.Note.ID.String()]; ok {
		t.Fatalf("muted page %s must be excluded from recall, got %+v", page.Note.ID, res.Items)
	}
	if _, ok := gotIDs[agentPage.Note.ID.String()]; ok {
		t.Fatalf("agent-audience page %s must never be recalled into user chat", agentPage.Note.ID)
	}
	if _, ok := gotIDs[tailMem.Memory.ID.String()]; !ok {
		t.Fatalf("expected long-tail memory %s recalled, got %+v", tailMem.Memory.ID, res.Items)
	}
	if _, ok := gotIDs[oldChatID.String()]; !ok {
		t.Fatalf("expected indexed past chat %s recalled, got %+v", oldChatID, res.Items)
	}
	if _, ok := gotIDs[libItem.ID.String()]; !ok {
		t.Fatalf("expected PDF library item %s recalled, got %+v", libItem.ID, res.Items)
	}

	// Verify async BumpMemoryRecalled updates recall_count and last_recalled_at.
	deadline := time.Now().Add(3 * time.Second)
	for {
		var count int32
		if err := pool.QueryRow(ctx, `SELECT recall_count FROM memories WHERE id = $1`, tailMem.Memory.ID).Scan(&count); err == nil && count >= 1 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("expected recall_count >= 1 for recalled memory")
		}
		time.Sleep(25 * time.Millisecond)
	}

	// Verify FormatAutoRAGPrompt produces crisp XML block.
	xml := semantic.FormatAutoRAGPrompt(res)
	if !strings.Contains(xml, "<relevant_context") || !strings.Contains(xml, "SSO Checklist PDF") {
		t.Fatalf("unexpected formatted Auto-RAG block: %s", xml)
	}
}

// scriptedAppleNLEmbedder mimics apple-nl-en-v1's anisotropic dense geometry in
// deterministic unit tests without requiring macOS NaturalLanguage.
type scriptedAppleNLEmbedder struct {
	vectors map[string][]float32
}

func (s scriptedAppleNLEmbedder) Model() string { return "apple-nl-en-v1" }
func (s scriptedAppleNLEmbedder) Dim() int      { return 4 }
func (s scriptedAppleNLEmbedder) Embed(_ context.Context, texts []string) ([][]float32, error) {
	out := make([][]float32, len(texts))
	for i, text := range texts {
		for needle, vec := range s.vectors {
			if strings.Contains(text, needle) {
				out[i] = semantic.Normalize(append([]float32(nil), vec...))
				break
			}
		}
		if out[i] == nil {
			out[i] = semantic.Normalize([]float32{0, 0, 0, 1})
		}
	}
	return out, nil
}

func TestRecallForTurnSuppressesNoisyAppleNLEmbeddingHits(t *testing.T) {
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
	wk := &wiki.Service{Pool: pool, Artifacts: arts}

	clippingTitle := "Not your typical Goldman interview question"
	clippingPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &clippingTitle,
		Path:     "Clippings/Goldman Interview",
		Body:     "Source: reddit.com/r/TheFinanceCareer finance career interview question.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	unrelatedTechTitle := "Kubernetes Ingress Tuning"
	unrelatedTech, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &unrelatedTechTitle,
		Path:     "Ops/K8s Ingress",
		Body:     "Configure NGINX proxy buffer sizes and upstream keepalive connections.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	authTitle := "OAuth Passkey Runbook"
	authPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &authTitle,
		Path:     "Security/OAuth Passkey",
		Body:     "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Unrelated prose chapter with common words ("right", "corner", "attention",
	// "window") and a single non-filler overlap ("icon") — reproduces the exact
	// false-recall failure mode observed on apple-nl-en-v1.
	chapterTitle := "Chapter 1"
	chapterPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &chapterTitle,
		Path:     "projects/book/chapters/Chapter 1",
		Body:     "Luna sat near the open window sill on her right ankle. The small icon begged for her attention from the corner of his lit eye.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Vectors chosen so dot(q, doc) reproduces real apple-nl-en-v1 anisotropy:
	// - generic PR prompt vs Goldman clipping: ~0.95 on axis z (zero substantive stems -> skipped)
	// - menu-bar UI prompt vs Chapter 1 prose hub: ~0.72 with 1 stray word ("icon") -> must reject
	// - sign-in credential prompt vs OAuth Passkey doc: ~0.48 (strong "auth" concept corroboration -> must recall)
	// - sign-in credential prompt vs unrelated K8s doc: ~0.68 (zero corroboration -> must reject)
	emb := scriptedAppleNLEmbedder{
		vectors: map[string][]float32{
			"Agreed, go ahead":          {0, 0, 1, 0},
			"menu bar status icon":      {1, 0, 0, 0},
			"sign-in credentials":       {1, 0, 0, 0},
			"Goldman interview":         {0.28, 0.1469, 0.95, 0},
			"Chapter 1":                 {0.72, 0.6939, 0, 0},
			"Kubernetes Ingress Tuning": {0.68, 0.7332, 0, 0},
			"OAuth Passkey Runbook":     {0.48, 0.8772, 0, 0},
		},
	}
	sem := semantic.New(q, emb, nil)
	if _, err := sem.IndexWorkspace(ctx, ws, 0); err != nil {
		t.Fatal(err)
	}

	// 1. Conversational PR confirmation has zero substantive topic stems -> must skip
	//    semantic recall completely even if a doc has 0.95 cosine!
	noisyRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "Agreed, go ahead and fix these in a single PR please? It all looked good",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(noisyRes.Items) != 0 {
		t.Fatalf("expected zero noisy recalls for generic PR prompt, got %+v", noisyRes.Items)
	}

	// 2. Real-world UI question sharing filler words ("right", "corner", "attention")
	//    and one stray stem ("icon") against a high-cosine (0.72) prose hub must NOT
	//    trigger false corroboration.
	menuRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "Can we add a macOS menu bar status icon in the top right corner when an agent needs attention?",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(menuRes.Items) != 0 {
		t.Fatalf("expected zero recalls for unrelated prose hub (chapter %s), got %+v", chapterPage.Note.ID, menuRes.Items)
	}

	// 3. Concept-corroborated domain prompt recalls OAuth Passkey (~0.48 + multi-term auth concept),
	//    while still rejecting higher-cosine uncorroborated Chapter 1 (0.72) & K8s (0.68) docs.
	authRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "How should user sign-in credentials be verified?",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(authRes.Items) != 1 || authRes.Items[0].ID != authPage.Note.ID.String() {
		t.Fatalf("expected only authPage %s recalled (excluding clipping %s, chapter %s, k8s %s), got %+v",
			authPage.Note.ID, clippingPage.Note.ID, chapterPage.Note.ID, unrelatedTech.Note.ID, authRes.Items)
	}
}

type scriptedBGEEmbedder struct {
	docVectors   map[string][]float32
	queryVectors map[string][]float32
	queryCalls   int
}

func (s *scriptedBGEEmbedder) Model() string { return semantic.ModelBGESmallEnV15 }
func (s *scriptedBGEEmbedder) Dim() int      { return 4 }
func (s *scriptedBGEEmbedder) Embed(_ context.Context, texts []string) ([][]float32, error) {
	out := make([][]float32, len(texts))
	for i, text := range texts {
		for needle, vec := range s.docVectors {
			if strings.Contains(text, needle) {
				out[i] = semantic.Normalize(append([]float32(nil), vec...))
				break
			}
		}
		if out[i] == nil {
			out[i] = semantic.Normalize([]float32{0, 0, 0, 1})
		}
	}
	return out, nil
}
func (s *scriptedBGEEmbedder) EmbedQuery(_ context.Context, query string) ([]float32, error) {
	s.queryCalls++
	for needle, vec := range s.queryVectors {
		if strings.Contains(query, needle) {
			return semantic.Normalize(append([]float32(nil), vec...)), nil
		}
	}
	return semantic.Normalize([]float32{0, 0, 0, 1}), nil
}

func TestRecallForTurnCalibratedBGESmallThresholdsAndAsymmetricQuery(t *testing.T) {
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
	wk := &wiki.Service{Pool: pool, Artifacts: arts}

	chTitle := "Chapter 0"
	_, err = wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &chTitle,
		Path:     "projects/book/Chapter 0",
		Body:     "Lelan sighed of suffering once more as he stepped into the dusty courtyard.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	authTitle := "OAuth Passkey Runbook"
	authPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &authTitle,
		Path:     "Security/OAuth Passkey",
		Body:     "Use WebAuthn passkeys and HttpOnly cookies for zero-trust SSO authentication.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	swordTitle := "Eclipse Greatsword"
	swordPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &swordTitle,
		Path:     "DnD/Eclipse Greatsword",
		Body:     "Deals 2d6 slashing damage plus 1d6 necrotic damage with the Graze mastery property.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}

	// Mirrors measured BAAI/bge-small-en-v1.5 cosine distribution:
	// - unrelated prose distractors: 0.48–0.55 (below 0.66 pure-semantic floor -> rejected)
	// - corroborated auth query: 0.633 (>= 0.60 corroborated floor -> recalled)
	// - zero-overlap DnD blade query: 0.67 (>= 0.66 pure-semantic floor -> recalled)
	emb := &scriptedBGEEmbedder{
		queryVectors: map[string][]float32{
			"RAG sources":         {1, 0, 0, 0},
			"sign-in credentials": {1, 0, 0, 0},
			"two-handed blade":    {0, 0, 1, 0},
		},
		docVectors: map[string][]float32{
			"Chapter 0":          {0.55, 0.744, 0.38, 0},
			"OAuth Passkey":      {0.633, 0.6628, 0.40, 0},
			"Eclipse Greatsword": {0.43, 0.6051, 0.67, 0},
		},
	}
	sem := semantic.New(q, emb, nil)
	if _, err := sem.IndexWorkspace(ctx, ws, 0); err != nil {
		t.Fatal(err)
	}

	// 1. Unrelated RAG question must NOT recall Chapter 0 (0.55) or OAuth (0.633 uncorroborated < 0.66).
	ragRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "Personas are grabbing bogus RAG sources for unrelated questions",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(ragRes.Items) != 0 {
		t.Fatalf("expected 0 recalls for unrelated RAG question on bge-small-en-v1.5, got %+v", ragRes.Items)
	}

	// 2. Corroborated auth prompt recalls OAuth Passkey (0.633 >= 0.60).
	authRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "How should user sign-in credentials be verified?",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(authRes.Items) != 1 || authRes.Items[0].ID != authPage.Note.ID.String() {
		t.Fatalf("expected OAuth Passkey %s, got %+v", authPage.Note.ID, authRes.Items)
	}

	// 3. Zero-lexical-overlap query with high BGE cosine (0.67 >= 0.66) recalls Eclipse Greatsword.
	dndRes, err := sem.RecallForTurn(ctx, semantic.RecallQuery{
		WorkspaceID: ws,
		UserID:      me.ID,
		Prompt:      "Which paladin two-handed blade should I equip?",
	})
	if err != nil {
		t.Fatal(err)
	}
	if len(dndRes.Items) != 1 || dndRes.Items[0].ID != swordPage.Note.ID.String() {
		t.Fatalf("expected pure-semantic recall of Eclipse Greatsword %s, got %+v", swordPage.Note.ID, dndRes.Items)
	}
	if emb.queryCalls != 3 {
		t.Fatalf("expected RecallForTurn to use asymmetric EmbedQuery (3 calls), got %d", emb.queryCalls)
	}
}
