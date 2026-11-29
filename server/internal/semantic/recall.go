package semantic

import (
	"cmp"
	"context"
	"fmt"
	"math"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	// MinAutoRAGSimilarity is the corroborated similarity floor for sparse/concept
	// embedders (local-concept-v1). Pure zero-overlap hits require a stricter bar,
	// and anisotropic dense sentence models (apple-nl-en-v1) use calibrated floors
	// in autoRAGMinSimilarity so generic prompts don't pull unrelated clippings.
	MinAutoRAGSimilarity             = 0.28
	MinAutoRAGPureSemanticSimilarity = 0.38

	appleNLModel                  = "apple-nl-en-v1"
	appleNLStrongLexSimilarity    = 0.34
	appleNLCorroboratedSimilarity = 0.38
	appleNLPureSemanticSimilarity = 0.66

	DefaultAutoRAGMaxItems = 6
	DefaultAutoRAGMaxChars = 3200
)

// RecallQuery configures one automatic pre-turn semantic context recall pass.
type RecallQuery struct {
	WorkspaceID             uuid.UUID
	UserID                  uuid.UUID
	ChatID                  uuid.UUID
	PersonaID               *uuid.UUID
	SpaceID                 *uuid.UUID
	Prompt                  string
	AlreadyIndexedMemoryIDs map[uuid.UUID]bool
	MaxItems                int
	MaxChars                int
}

// RecalledItem is one locally recalled context item injected into a chat turn
// and exposed as a clickable provenance pill in the UI.
type RecalledItem struct {
	Kind     string  `json:"kind"` // "page", "memory", "chat", "library"
	ID       string  `json:"id"`
	Title    string  `json:"title"`
	Subtitle string  `json:"subtitle,omitempty"`
	Snippet  string  `json:"snippet"`
	Href     string  `json:"href"`
	Score    float64 `json:"score"`
	Pinned   bool    `json:"pinned,omitempty"`
	PinScope string  `json:"pin_scope,omitempty"` // "chat" or "global" when Pinned
	Reason   string  `json:"reason,omitempty"`    // "pinned", "semantic", "memory_tail"
}

// RecallResult is the output of RecallForTurn.
type RecallResult struct {
	Items     []RecalledItem `json:"items"`
	ElapsedMS int64          `json:"elapsed_ms"`
	Model     string         `json:"model"`
}

// ContextPrefView is one pinned or muted source enriched with display metadata.
type ContextPrefView struct {
	ID        uuid.UUID  `json:"id"`
	ChatID    *uuid.UUID `json:"chat_id,omitempty"`
	Kind      string     `json:"kind"`
	SourceID  uuid.UUID  `json:"source_id"`
	Mode      string     `json:"mode"` // "pin" or "mute"
	Title     string     `json:"title"`
	Subtitle  string     `json:"subtitle,omitempty"`
	Href      string     `json:"href"`
	UpdatedAt time.Time  `json:"updated_at"`
}

type sourceKey struct {
	kind string
	id   uuid.UUID
}

// RecallForTurn executes a sub-15ms on-device semantic recall pre-pass for a
// non-temporary chat turn, respecting privacy scopes and per-chat/global
// pin & mute preferences.
func (s *Service) RecallForTurn(ctx context.Context, q RecallQuery) (RecallResult, error) {
	started := time.Now()
	if s == nil {
		return RecallResult{}, nil
	}
	if q.MaxItems <= 0 {
		q.MaxItems = DefaultAutoRAGMaxItems
	}
	if q.MaxChars <= 0 {
		q.MaxChars = DefaultAutoRAGMaxChars
	}

	// Load user's global + chat-scoped pin/mute rules. Per-chat overrides global.
	pinned := map[sourceKey]bool{}
	pinScopeByKey := map[sourceKey]string{}
	muted := map[sourceKey]bool{}
	var pinOrder []sourceKey
	if s.Q != nil {
		var chatPtr *uuid.UUID
		if q.ChatID != uuid.Nil {
			c := q.ChatID
			chatPtr = &c
		}
		if prefs, err := s.Q.ListChatContextPreferences(ctx, store.ListChatContextPreferencesParams{
			WorkspaceID: q.WorkspaceID,
			UserID:      q.UserID,
			ChatID:      chatPtr,
		}); err == nil {
			// Rows are ordered global first, then chat-scoped, so chat-scoped wins.
			modeByKey := map[sourceKey]string{}
			scopeByKey := map[sourceKey]string{}
			var seenOrder []sourceKey
			for _, p := range prefs {
				k := sourceKey{kind: p.SourceKind, id: p.SourceID}
				if _, exists := modeByKey[k]; !exists {
					seenOrder = append(seenOrder, k)
				}
				modeByKey[k] = p.Mode
				if p.ChatID != nil {
					scopeByKey[k] = "chat"
				} else {
					scopeByKey[k] = "global"
				}
			}
			for _, k := range seenOrder {
				switch modeByKey[k] {
				case "pin":
					pinned[k] = true
					pinScopeByKey[k] = scopeByKey[k]
					pinOrder = append(pinOrder, k)
				case "mute":
					muted[k] = true
				}
			}
		}
	}

	prompt := strings.TrimSpace(q.Prompt)
	// Skip pure greetings / tiny acks unless the user pinned sources explicitly.
	skipSemantic := len(prompt) < 6 || isTrivialAck(prompt)
	if skipSemantic && len(pinOrder) == 0 {
		return RecallResult{ElapsedMS: time.Since(started).Milliseconds(), Model: s.Embedder.Model()}, nil
	}

	entries, err := s.ensureLoaded(ctx, q.WorkspaceID)
	if err != nil {
		return RecallResult{}, err
	}

	model := s.Embedder.Model()
	viewer := &q.UserID
	memOwner := memory.Owner{
		WorkspaceID: q.WorkspaceID,
		UserID:      q.UserID,
		PersonaID:   q.PersonaID,
		SpaceID:     q.SpaceID,
		Scope:       memory.ScopeChat,
	}

	isVisible := func(e store.SemanticEmbedding) bool {
		switch e.SourceKind {
		case KindPage:
			return pageVisible(e, viewer, false)
		case KindMemory:
			return memoryVisible(e, memOwner, "", nil)
		case KindChat:
			return e.OwnerUserID != nil && *e.OwnerUserID == q.UserID && e.SourceID != q.ChatID
		case KindLibrary:
			return e.OwnerUserID != nil && *e.OwnerUserID == q.UserID
		default:
			return false
		}
	}

	var selected []RecalledItem
	usedKeys := map[sourceKey]bool{}
	usedChars := 0

	// 1. Always include pinned sources first (if still visible & not muted).
	byKeyFirst := map[sourceKey]store.SemanticEmbedding{}
	for _, e := range entries {
		k := sourceKey{kind: e.SourceKind, id: e.SourceID}
		if _, ok := byKeyFirst[k]; !ok && isVisible(e) {
			byKeyFirst[k] = e
		}
	}
	for _, k := range pinOrder {
		if muted[k] || usedKeys[k] || len(selected) >= q.MaxItems {
			continue
		}
		if e, ok := byKeyFirst[k]; ok {
			href, sub := relatedHrefAndSubtitle(e)
			snippet := clipSnippet(e.Snippet, 480)
			if snippet == "" {
				snippet = e.Title
			}
			item := RecalledItem{
				Kind:     e.SourceKind,
				ID:       e.SourceID.String(),
				Title:    e.Title,
				Subtitle: sub,
				Snippet:  snippet,
				Href:     href,
				Score:    1.0,
				Pinned:   true,
				PinScope: pinScopeByKey[k],
				Reason:   "pinned",
			}
			if usedChars+len(item.Snippet)+len(item.Title) > q.MaxChars && len(selected) > 0 {
				break
			}
			usedChars += len(item.Snippet) + len(item.Title)
			usedKeys[k] = true
			selected = append(selected, item)
		}
	}

	// 2. Local semantic recall over cached float16 vectors.
	if !skipSemantic && len(selected) < q.MaxItems {
		qVec, embModel, err := s.embedQuery(ctx, prompt)
		if err == nil && len(qVec) > 0 {
			model = embModel
			promptStems, promptConcepts := queryFeatures(prompt)
			now := time.Now()

			type candidate struct {
				item      RecalledItem
				rankScore float64
				key       sourceKey
			}
			best := map[sourceKey]candidate{}

			for _, e := range entries {
				if e.Model != model || int(e.Dim) != len(qVec) {
					continue
				}
				k := sourceKey{kind: e.SourceKind, id: e.SourceID}
				if usedKeys[k] || muted[k] || !isVisible(e) {
					continue
				}
				sim := float64(DotF16(qVec, e.VectorF16))
				if sim < MinAutoRAGSimilarity {
					continue
				}

				// Stopword-filtered stem + concept-cluster corroboration prevents dense
				// anisotropic sentence models (apple-nl-en-v1) from recalling unrelated
				// clippings on generic conversational turns.
				lex, corroborated := corroborationScore(promptStems, promptConcepts, e.Title+" "+e.Snippet)
				minSim := autoRAGMinSimilarity(model, lex, corroborated)
				if sim < minSim {
					continue
				}

				ageDays := max(0.0, now.Sub(e.SourceUpdated).Hours()/24.0)
				recencyBoost := 0.04 * math.Exp(-ageDays/90.0)
				tailBoost := 0.0
				reason := "semantic"
				if e.SourceKind == KindMemory {
					if q.AlreadyIndexedMemoryIDs != nil && !q.AlreadyIndexedMemoryIDs[e.SourceID] {
						tailBoost = 0.06
						reason = "memory_tail"
					} else if q.AlreadyIndexedMemoryIDs != nil && q.AlreadyIndexedMemoryIDs[e.SourceID] {
						// Already listed in the 50-item summary index; require stronger match to inject again.
						if sim < minSim+0.10 {
							continue
						}
					}
				}
				rankScore := sim + 0.20*lex + recencyBoost + tailBoost

				if cur, ok := best[k]; !ok || rankScore > cur.rankScore {
					href, sub := relatedHrefAndSubtitle(e)
					best[k] = candidate{
						key:       k,
						rankScore: rankScore,
						item: RecalledItem{
							Kind:     e.SourceKind,
							ID:       e.SourceID.String(),
							Title:    e.Title,
							Subtitle: sub,
							Snippet:  clipSnippet(e.Snippet, 420),
							Href:     href,
							Score:    math.Round(sim*1000) / 1000,
							Reason:   reason,
						},
					}
				}
			}

			ranked := make([]candidate, 0, len(best))
			for _, c := range best {
				ranked = append(ranked, c)
			}
			slices.SortFunc(ranked, func(a, b candidate) int {
				if c := cmp.Compare(b.rankScore, a.rankScore); c != 0 {
					return c
				}
				return strings.Compare(a.item.ID, b.item.ID)
			})

			perKind := map[string]int{}
			const maxPerKind = 3
			for _, c := range ranked {
				if len(selected) >= q.MaxItems {
					break
				}
				if perKind[c.item.Kind] >= maxPerKind {
					continue
				}
				itemChars := len(c.item.Title) + len(c.item.Snippet) + 40
				if usedChars+itemChars > q.MaxChars && len(selected) > 0 {
					continue
				}
				usedChars += itemChars
				perKind[c.item.Kind]++
				usedKeys[c.key] = true
				selected = append(selected, c.item)
			}
		}
	}

	// Bump recall tracking on recalled memories asynchronously so Living Memory
	// staleness decay knows which memories are actively useful.
	var recalledMemIDs []uuid.UUID
	for _, it := range selected {
		if it.Kind == KindMemory {
			if id, err := uuid.Parse(it.ID); err == nil {
				recalledMemIDs = append(recalledMemIDs, id)
			}
		}
	}
	if len(recalledMemIDs) > 0 && s.Q != nil {
		go func(ws, uid uuid.UUID, ids []uuid.UUID) {
			bctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
			defer cancel()
			_ = s.Q.BumpMemoryRecalled(bctx, store.BumpMemoryRecalledParams{
				WorkspaceID: ws,
				UserID:      uid,
				Ids:         ids,
			})
		}(q.WorkspaceID, q.UserID, recalledMemIDs)
	}

	return RecallResult{
		Items:     selected,
		ElapsedMS: max(int64(1), time.Since(started).Milliseconds()),
		Model:     model,
	}, nil
}

// FormatAutoRAGPrompt formats recalled local context items as a compact
// per-turn XML block appended to the turn's prompt (never mutating AGENTS.md,
// keeping prompt prefix caches warm across turns).
func FormatAutoRAGPrompt(res RecallResult) string {
	if len(res.Items) == 0 {
		return ""
	}
	var b strings.Builder
	b.WriteString("\n\n<relevant_context source=\"local_semantic_recall\" note=\"Automatically recalled on-device from the person's Knowledge, Memories, past Chats, and Library. Use if helpful, cite Knowledge pages with [[Title]], and ignore anything unrelated.\">\n")
	for _, it := range res.Items {
		tag := it.Kind
		if it.Pinned {
			tag += ", pinned"
		}
		b.WriteString("- [")
		b.WriteString(tag)
		b.WriteString("] ")
		b.WriteString(it.Title)
		if it.Subtitle != "" {
			b.WriteString(" (")
			b.WriteString(it.Subtitle)
			b.WriteString(")")
		}
		if it.Snippet != "" {
			b.WriteString(": ")
			b.WriteString(it.Snippet)
		}
		b.WriteByte('\n')
	}
	b.WriteString("</relevant_context>")
	return b.String()
}

// ListContextPreferences enriches a user's pinned/muted context preferences with
// titles and hrefs from the local semantic cache.
func (s *Service) ListContextPreferences(ctx context.Context, ws, userID uuid.UUID, chatID *uuid.UUID) ([]ContextPrefView, error) {
	if s == nil || s.Q == nil {
		return []ContextPrefView{}, nil
	}
	rows, err := s.Q.ListChatContextPreferences(ctx, store.ListChatContextPreferencesParams{
		WorkspaceID: ws,
		UserID:      userID,
		ChatID:      chatID,
	})
	if err != nil {
		return nil, err
	}
	entries, _ := s.ensureLoaded(ctx, ws)
	meta := make(map[sourceKey]store.SemanticEmbedding, len(entries))
	for _, e := range entries {
		k := sourceKey{kind: e.SourceKind, id: e.SourceID}
		if _, ok := meta[k]; !ok {
			meta[k] = e
		}
	}
	out := make([]ContextPrefView, 0, len(rows))
	for _, r := range rows {
		k := sourceKey{kind: r.SourceKind, id: r.SourceID}
		title := fmt.Sprintf("%s %s", r.SourceKind, r.SourceID.String()[:8])
		href, sub := defaultHrefFor(r.SourceKind, r.SourceID)
		if e, ok := meta[k]; ok {
			if e.Title != "" {
				title = e.Title
			}
			href, sub = relatedHrefAndSubtitle(e)
		}
		out = append(out, ContextPrefView{
			ID:        r.ID,
			ChatID:    r.ChatID,
			Kind:      r.SourceKind,
			SourceID:  r.SourceID,
			Mode:      r.Mode,
			Title:     title,
			Subtitle:  sub,
			Href:      href,
			UpdatedAt: r.UpdatedAt,
		})
	}
	return out, nil
}

func defaultHrefFor(kind string, id uuid.UUID) (href, subtitle string) {
	switch kind {
	case KindPage:
		return "/knowledge/" + id.String(), "Knowledge"
	case KindMemory:
		return "/settings/memory?focus=" + id.String(), "Memory"
	case KindChat:
		return "/chat/" + id.String(), "Chat"
	case KindLibrary:
		return "/library?item=" + id.String(), "Library"
	default:
		return "", ""
	}
}

func autoRAGMinSimilarity(model string, lexRatio float64, corroborated bool) float64 {
	if model == appleNLModel {
		if lexRatio >= 0.15 {
			return appleNLStrongLexSimilarity
		}
		if corroborated {
			return appleNLCorroboratedSimilarity
		}
		return appleNLPureSemanticSimilarity
	}
	if corroborated {
		return MinAutoRAGSimilarity
	}
	return MinAutoRAGPureSemanticSimilarity
}

func isTrivialAck(s string) bool {
	norm := strings.ToLower(strings.Trim(strings.TrimSpace(s), ".!?"))
	switch norm {
	case "ok", "okay", "thanks", "thank you", "ty", "thx", "cool", "nice", "great",
		"sounds good", "got it", "yes", "no", "yep", "nope", "sure", "awesome", "lgtm", "perfect",
		"go ahead", "looks good", "it all looked good", "do it", "ship it", "yes please", "agreed":
		return true
	}
	return false
}

// autoRAGFillerWords are high-frequency conversational/meta words that should not
// count as substantive lexical corroboration between a prompt and a document.
var autoRAGFillerWords = map[string]struct{}{
	"please": {}, "thanks": {}, "thank": {}, "ahead": {}, "look": {}, "looks": {}, "looked": {},
	"good": {}, "great": {}, "sure": {}, "make": {}, "want": {}, "need": {}, "really": {},
	"maybe": {}, "think": {}, "going": {}, "single": {}, "these": {}, "those": {}, "here": {},
	"agreed": {}, "agree": {}, "fine": {}, "okay": {}, "well": {}, "actually": {}, "thing": {},
	"things": {}, "stuff": {}, "something": {}, "anything": {}, "everything": {}, "nothing": {},
}

func queryFeatures(s string) (stems map[string]struct{}, concepts map[string]struct{}) {
	stems = map[string]struct{}{}
	concepts = map[string]struct{}{}
	for _, raw := range tokenizeSemantic(s) {
		if len(raw) < 3 || isStopword(raw) {
			continue
		}
		if _, filler := autoRAGFillerWords[raw]; filler {
			continue
		}
		stem := lightStem(raw)
		if _, filler := autoRAGFillerWords[stem]; filler {
			continue
		}
		stems[stem] = struct{}{}
		if cs, ok := conceptIndex[stem]; ok {
			for _, c := range cs {
				concepts[c] = struct{}{}
			}
		} else if cs, ok := conceptIndex[raw]; ok {
			for _, c := range cs {
				concepts[c] = struct{}{}
			}
		}
	}
	return stems, concepts
}

func corroborationScore(queryStems, queryConcepts map[string]struct{}, doc string) (lexRatio float64, corroborated bool) {
	if (len(queryStems) == 0 && len(queryConcepts) == 0) || doc == "" {
		return 0, false
	}
	docStems := map[string]struct{}{}
	docConcepts := map[string]struct{}{}
	for _, raw := range tokenizeSemantic(doc) {
		if len(raw) < 3 || isStopword(raw) {
			continue
		}
		stem := lightStem(raw)
		docStems[stem] = struct{}{}
		if cs, ok := conceptIndex[stem]; ok {
			for _, c := range cs {
				docConcepts[c] = struct{}{}
			}
		} else if cs, ok := conceptIndex[raw]; ok {
			for _, c := range cs {
				docConcepts[c] = struct{}{}
			}
		}
	}
	stemHits := 0
	for s := range queryStems {
		if _, ok := docStems[s]; ok {
			stemHits++
		}
	}
	conceptHits := 0
	for c := range queryConcepts {
		if _, ok := docConcepts[c]; ok {
			conceptHits++
		}
	}
	if len(queryStems) > 0 {
		lexRatio = float64(stemHits) / float64(len(queryStems))
	}
	return lexRatio, stemHits > 0 || conceptHits > 0
}
