package semantic

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"slices"
	"strings"
	"time"
	"unicode"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	InsightContradiction = "contradiction"
	InsightStale         = "stale"
	InsightSynthesis     = "synthesis"

	// SleepConsolidatorInterval is how often the background Living Memory pass
	// runs when on AC power. Throttled (battery/Low Power Mode) defers runs.
	SleepConsolidatorInterval = 30 * time.Minute

	contradictionMinCosine = 0.36
	synthesisPageMinCosine = 0.48
	synthesisMemMinCosine  = 0.50
)

func livingMinCosines(model string) (contradiction, synthesisPage, synthesisMem float64) {
	if IsNeuralRetrievalModel(model) || model == appleNLModel {
		return 0.62, 0.64, 0.64
	}
	return contradictionMinCosine, synthesisPageMinCosine, synthesisMemMinCosine
}

// MemoryFreshness summarizes how fresh or stale one live memory is based on
// its type-aware decay curve, last edit time, and Auto-RAG recall history.
type MemoryFreshness struct {
	Score           float64 `json:"score"` // 0.0 (stale) .. 1.0 (fresh)
	Label           string  `json:"label"` // "fresh", "aging", "stale"
	Stale           bool    `json:"stale"`
	DaysSinceActive int     `json:"days_since_active"`
	ThresholdDays   int     `json:"threshold_days"`
	RecallCount     int32   `json:"recall_count"`
}

// InsightRef points to one Memory or Knowledge page referenced by an insight.
type InsightRef struct {
	Kind     string `json:"kind"` // "memory" or "page"
	ID       string `json:"id"`
	Title    string `json:"title"`
	Subtitle string `json:"subtitle,omitempty"`
	Snippet  string `json:"snippet,omitempty"`
	Href     string `json:"href"`
	Role     string `json:"role,omitempty"` // "newer", "older", "target", "source_a", "source_b"
}

// MemoryInsightView is the API representation of one reviewable Living Memory insight.
type MemoryInsightView struct {
	ID         uuid.UUID    `json:"id"`
	PersonaID  *uuid.UUID   `json:"persona_id,omitempty"`
	Kind       string       `json:"kind"`
	Status     string       `json:"status"`
	Title      string       `json:"title"`
	Summary    string       `json:"summary"`
	Detail     string       `json:"detail"`
	SourceRefs []InsightRef `json:"source_refs"`
	Confidence float64      `json:"confidence"`
	CreatedAt  time.Time    `json:"created_at"`
	UpdatedAt  time.Time    `json:"updated_at"`
	ResolvedAt *time.Time   `json:"resolved_at,omitempty"`
}

// InsightCounts breaks down open insights by kind.
type InsightCounts struct {
	Contradiction int `json:"contradiction"`
	Stale         int `json:"stale"`
	Synthesis     int `json:"synthesis"`
	Total         int `json:"total"`
}

// SleepPassStats reports what one Sleep Consolidator pass detected.
type SleepPassStats struct {
	Contradictions int `json:"contradictions"`
	Stale          int `json:"stale"`
	Synthesis      int `json:"synthesis"`
	Upserted       int `json:"upserted"`
}

// ComputeMemoryFreshness returns the explainable decay score for a live memory.
// Moments never decay; volatile types (project/work) decay faster than durable
// personal traits/preferences; recent Auto-RAG recalls keep a memory fresh.
func ComputeMemoryFreshness(memType string, updatedAt time.Time, lastRecalledAt *time.Time, recallCount int32, now time.Time) MemoryFreshness {
	if memType == memory.TypeMoment {
		return MemoryFreshness{
			Score:           1.0,
			Label:           "fresh",
			Stale:           false,
			DaysSinceActive: 0,
			ThresholdDays:   0,
			RecallCount:     recallCount,
		}
	}

	halfLifeDays, thresholdDays := freshnessCurve(memType)
	lastActive := updatedAt
	if lastRecalledAt != nil && lastRecalledAt.After(lastActive) {
		lastActive = *lastRecalledAt
	}
	days := max(0.0, now.Sub(lastActive).Hours()/24.0)
	// Repeated recalls gently extend effective half-life (up to 1.6x).
	recallFactor := 1.0 + min(0.6, float64(max(int32(0), recallCount))*0.1)
	effHalfLife := halfLifeDays * recallFactor
	score := math.Exp(-math.Ln2 * days / effHalfLife)
	score = math.Round(max(0.0, min(1.0, score))*1000) / 1000

	stale := days >= float64(thresholdDays)
	label := "fresh"
	switch {
	case stale || score < 0.35:
		label = "stale"
		stale = true
	case score < 0.65:
		label = "aging"
	}
	return MemoryFreshness{
		Score:           score,
		Label:           label,
		Stale:           stale,
		DaysSinceActive: int(math.Floor(days)),
		ThresholdDays:   thresholdDays,
		RecallCount:     recallCount,
	}
}

func freshnessCurve(memType string) (halfLifeDays float64, thresholdDays int) {
	switch memType {
	case "project":
		return 45, 60
	case "work":
		return 75, 90
	case "fact", "other":
		return 120, 150
	case "preference", "life", "person":
		return 240, 300
	default:
		return 120, 150
	}
}

// RunSleepConsolidator periodically runs the Living Memory sleep pass across
// all workspaces while on AC power, pausing automatically when throttled.
func (s *Service) RunSleepConsolidator(ctx context.Context, log *slog.Logger) {
	if s == nil {
		return
	}
	if log == nil {
		log = s.Log
	}
	// Initial warmup delay so startup indexing completes first.
	initTimer := time.NewTimer(90 * time.Second)
	defer initTimer.Stop()
	select {
	case <-ctx.Done():
		return
	case <-initTimer.C:
	}

	ticker := time.NewTicker(SleepConsolidatorInterval)
	defer ticker.Stop()

	runOnce := func() {
		if s.IsThrottled() {
			return
		}
		wsIDs, err := s.Q.ListWorkspaceIDsForSemantic(ctx)
		if err != nil {
			return
		}
		for _, ws := range wsIDs {
			if ctx.Err() != nil || s.IsThrottled() {
				return
			}
			stats, err := s.RunSleepPass(ctx, ws, time.Now())
			if err != nil && ctx.Err() == nil {
				log.Warn("living memory sleep pass", "workspace", ws, "err", err)
			} else if stats.Upserted > 0 {
				log.Info("living memory sleep pass", "workspace", ws, "contradictions", stats.Contradictions, "stale", stats.Stale, "synthesis", stats.Synthesis)
			}
		}
	}

	runOnce()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			runOnce()
		}
	}
}

// RunSleepPass executes one local, review-only Living Memory analysis pass for
// a workspace: contradiction detection, staleness review, and unlinked
// cross-note/memory synthesis. Never mutates or deletes any memory directly.
func (s *Service) RunSleepPass(ctx context.Context, ws uuid.UUID, now time.Time) (SleepPassStats, error) {
	var stats SleepPassStats
	if s == nil || s.Q == nil {
		return stats, nil
	}
	if now.IsZero() {
		now = time.Now()
	}

	// Ensure vectors are reasonably current before comparing semantic neighbors.
	_, _ = s.IndexWorkspace(ctx, ws, 64)
	entries, err := s.ensureLoaded(ctx, ws)
	if err != nil {
		return stats, err
	}
	mems, err := s.Q.ListWorkspaceLiveMemoriesForLiving(ctx, ws)
	if err != nil {
		return stats, err
	}

	model := s.Embedder.Model()
	minContraSim, minSynthPageSim, minSynthMemSim := livingMinCosines(model)
	memVec := map[uuid.UUID][]float32{}
	pageVecs := map[uuid.UUID][][]float32{}
	pageMeta := map[uuid.UUID]store.SemanticEmbedding{}
	for _, e := range entries {
		if e.Model != model || len(e.VectorF16) == 0 {
			continue
		}
		switch e.SourceKind {
		case KindMemory:
			if e.ChunkIndex == 0 {
				memVec[e.SourceID] = Normalize(DecodeVector(e.VectorF16))
			}
		case KindPage:
			if e.Audience == "agent" {
				continue
			}
			pageVecs[e.SourceID] = append(pageVecs[e.SourceID], DecodeVector(e.VectorF16))
			if _, ok := pageMeta[e.SourceID]; !ok {
				pageMeta[e.SourceID] = e
			}
		}
	}

	// Group memories per user + memory bucket (person/persona/space) for scoped analysis.
	type bucketKey struct {
		userID    uuid.UUID
		personaID uuid.UUID
		spaceID   uuid.UUID
	}
	buckets := map[bucketKey][]store.ListWorkspaceLiveMemoriesForLivingRow{}
	userIDs := map[uuid.UUID]bool{}
	for _, m := range mems {
		userIDs[m.UserID] = true
		var pid, sid uuid.UUID
		if m.PersonaID != nil {
			pid = *m.PersonaID
		}
		if m.SpaceID != nil {
			sid = *m.SpaceID
		}
		bk := bucketKey{userID: m.UserID, personaID: pid, spaceID: sid}
		buckets[bk] = append(buckets[bk], m)
	}

	// 1. Contradiction detection inside each scoped memory bucket.
	for _, group := range buckets {
		if len(group) < 2 {
			continue
		}
		// group is ordered newest first (updated_at DESC).
		foundForGroup := 0
		for i := 0; i < len(group) && foundForGroup < 12; i++ {
			a := group[i]
			if a.Type == memory.TypeMoment {
				continue
			}
			va := memVec[a.ID]
			if len(va) == 0 {
				continue
			}
			textA := strings.TrimSpace(a.Title + " " + a.Summary + " " + clipSnippet(a.Body, 240))
			for j := i + 1; j < len(group) && foundForGroup < 12; j++ {
				b := group[j]
				if b.Type == memory.TypeMoment {
					continue
				}
				vb := memVec[b.ID]
				if len(vb) != len(va) {
					continue
				}
				sim := float64(dotSlice(va, vb))
				if sim < minContraSim {
					continue
				}
				textB := strings.TrimSpace(b.Title + " " + b.Summary + " " + clipSnippet(b.Body, 240))
				reason, conf := detectContradictionSignal(textA, textB, sim)
				if reason == "" {
					continue
				}
				id1, id2 := a.ID.String(), b.ID.String()
				if id1 > id2 {
					id1, id2 = id2, id1
				}
				fp := "contradiction:" + id1 + ":" + id2
				refs := []InsightRef{
					{
						Kind: KindMemory, ID: a.ID.String(), Title: a.Title,
						Subtitle: a.Type, Snippet: clipSnippet(nonEmptyStr(a.Summary, a.Body), 180),
						Href: "/settings/memory?focus=" + a.ID.String(), Role: "newer",
					},
					{
						Kind: KindMemory, ID: b.ID.String(), Title: b.Title,
						Subtitle: b.Type, Snippet: clipSnippet(nonEmptyStr(b.Summary, b.Body), 180),
						Href: "/settings/memory?focus=" + b.ID.String(), Role: "older",
					},
				}
				refsJSON, _ := json.Marshal(refs)
				_, uerr := s.Q.UpsertMemoryInsight(ctx, store.UpsertMemoryInsightParams{
					WorkspaceID: ws,
					UserID:      a.UserID,
					PersonaID:   a.PersonaID,
					Kind:        InsightContradiction,
					Fingerprint: fp,
					Title:       fmt.Sprintf("Possible conflict: %s vs %s", clipSnippet(a.Title, 48), clipSnippet(b.Title, 48)),
					Summary:     reason,
					Detail:      fmt.Sprintf("Newer (%s): %s\nOlder (%s): %s", a.UpdatedAt.Format("2006-01-02"), nonEmptyStr(a.Summary, a.Title), b.UpdatedAt.Format("2006-01-02"), nonEmptyStr(b.Summary, b.Title)),
					SourceRefs:  refsJSON,
					Confidence:  conf,
				})
				if uerr == nil {
					stats.Contradictions++
					stats.Upserted++
					foundForGroup++
				}
			}
		}
	}

	// 2. Stale memory review (top 15 stalest per user).
	staleByUser := map[uuid.UUID][]struct {
		mem   store.ListWorkspaceLiveMemoriesForLivingRow
		fresh MemoryFreshness
	}{}
	for _, m := range mems {
		f := ComputeMemoryFreshness(m.Type, m.UpdatedAt, m.LastRecalledAt, m.RecallCount, now)
		if f.Stale {
			staleByUser[m.UserID] = append(staleByUser[m.UserID], struct {
				mem   store.ListWorkspaceLiveMemoriesForLivingRow
				fresh MemoryFreshness
			}{mem: m, fresh: f})
		}
	}
	for uid, items := range staleByUser {
		slices.SortFunc(items, func(a, b struct {
			mem   store.ListWorkspaceLiveMemoriesForLivingRow
			fresh MemoryFreshness
		}) int {
			return cmp.Compare(a.fresh.Score, b.fresh.Score)
		})
		if len(items) > 15 {
			items = items[:15]
		}
		for _, it := range items {
			m := it.mem
			fp := fmt.Sprintf("stale:%s:%d-%02d", m.ID.String(), now.Year(), int(now.Month()))
			refs := []InsightRef{{
				Kind: KindMemory, ID: m.ID.String(), Title: m.Title,
				Subtitle: m.Type, Snippet: clipSnippet(nonEmptyStr(m.Summary, m.Body), 180),
				Href: "/settings/memory?focus=" + m.ID.String(), Role: "target",
			}}
			refsJSON, _ := json.Marshal(refs)
			summary := fmt.Sprintf("Untouched for %d days (%s memory, recalled %d×).", it.fresh.DaysSinceActive, m.Type, m.RecallCount)
			_, uerr := s.Q.UpsertMemoryInsight(ctx, store.UpsertMemoryInsightParams{
				WorkspaceID: ws,
				UserID:      uid,
				PersonaID:   m.PersonaID,
				Kind:        InsightStale,
				Fingerprint: fp,
				Title:       fmt.Sprintf("Stale memory: %s", clipSnippet(m.Title, 64)),
				Summary:     summary,
				Detail:      nonEmptyStr(m.Summary, clipSnippet(m.Body, 240)),
				SourceRefs:  refsJSON,
				Confidence:  math.Round((1.0-it.fresh.Score)*1000) / 1000,
			})
			if uerr == nil {
				stats.Stale++
				stats.Upserted++
			}
		}
	}

	// 3. Cross-note & Page↔Memory synthesis detection.
	linkedPairs := map[[2]uuid.UUID]bool{}
	if links, lerr := s.Q.ListWorkspaceKnowledgeLinkPairs(ctx, ws); lerr == nil {
		for _, l := range links {
			if l.TargetID != nil {
				linkedPairs[[2]uuid.UUID{l.SourceID, *l.TargetID}] = true
				linkedPairs[[2]uuid.UUID{*l.TargetID, l.SourceID}] = true
			}
		}
	}

	// Compute averaged page vectors once.
	pageAvg := make(map[uuid.UUID][]float32, len(pageVecs))
	for pid, vecs := range pageVecs {
		if len(vecs) == 0 {
			continue
		}
		avg := make([]float32, len(vecs[0]))
		for _, v := range vecs {
			if len(v) != len(avg) {
				continue
			}
			for i := range v {
				avg[i] += v[i]
			}
		}
		pageAvg[pid] = Normalize(avg)
	}

	// Ensure private page owners also appear in userIDs even if they have 0 memories.
	for _, meta := range pageMeta {
		if meta.OwnerUserID != nil {
			userIDs[*meta.OwnerUserID] = true
		}
	}

	for uid := range userIDs {
		viewer := uid
		var visiblePages []uuid.UUID
		for pid, meta := range pageMeta {
			if pageVisible(meta, &viewer, false) && len(pageAvg[pid]) > 0 {
				visiblePages = append(visiblePages, pid)
			}
		}
		slices.SortFunc(visiblePages, func(a, b uuid.UUID) int {
			return strings.Compare(a.String(), b.String())
		})

		type synthCand struct {
			fp         string
			title      string
			summary    string
			detail     string
			refs       []InsightRef
			confidence float64
		}
		var cands []synthCand

		// 3a. Unlinked Knowledge page pairs with high semantic overlap.
		for i := 0; i < len(visiblePages); i++ {
			idA := visiblePages[i]
			vA := pageAvg[idA]
			metaA := pageMeta[idA]
			for j := i + 1; j < len(visiblePages); j++ {
				idB := visiblePages[j]
				if linkedPairs[[2]uuid.UUID{idA, idB}] {
					continue
				}
				vB := pageAvg[idB]
				if len(vB) != len(vA) {
					continue
				}
				sim := float64(dotSlice(vA, vB))
				if sim < minSynthPageSim {
					continue
				}
				metaB := pageMeta[idB]
				cands = append(cands, synthCand{
					fp:      "synthesis:page:" + idA.String() + ":page:" + idB.String(),
					title:   fmt.Sprintf("Unlinked related notes: %s ↔ %s", clipSnippet(metaA.Title, 36), clipSnippet(metaB.Title, 36)),
					summary: fmt.Sprintf("%.0f%% semantic overlap with no [[wikilink]] between them yet.", sim*100),
					detail:  fmt.Sprintf("%s: %s\n%s: %s", metaA.Title, clipSnippet(metaA.Snippet, 140), metaB.Title, clipSnippet(metaB.Snippet, 140)),
					refs: []InsightRef{
						{Kind: KindPage, ID: idA.String(), Title: metaA.Title, Subtitle: metaA.Path, Snippet: clipSnippet(metaA.Snippet, 160), Href: "/knowledge/" + idA.String(), Role: "source_a"},
						{Kind: KindPage, ID: idB.String(), Title: metaB.Title, Subtitle: metaB.Path, Snippet: clipSnippet(metaB.Snippet, 160), Href: "/knowledge/" + idB.String(), Role: "source_b"},
					},
					confidence: math.Round(sim*1000) / 1000,
				})
			}
		}

		// 3b. Strong Knowledge page ↔ Memory bridges.
		for _, m := range mems {
			if m.UserID != uid || m.PersonaID != nil || m.Type == memory.TypeMoment {
				continue
			}
			vm := memVec[m.ID]
			if len(vm) == 0 {
				continue
			}
			for _, pid := range visiblePages {
				vp := pageAvg[pid]
				if len(vp) != len(vm) {
					continue
				}
				sim := float64(dotSlice(vm, vp))
				if sim < minSynthMemSim {
					continue
				}
				metaP := pageMeta[pid]
				cands = append(cands, synthCand{
					fp:      "synthesis:memory:" + m.ID.String() + ":page:" + pid.String(),
					title:   fmt.Sprintf("Memory aligns with note: %s ↔ %s", clipSnippet(m.Title, 34), clipSnippet(metaP.Title, 34)),
					summary: fmt.Sprintf("%.0f%% semantic match between your memory and Knowledge page.", sim*100),
					detail:  fmt.Sprintf("Memory: %s\nPage (%s): %s", nonEmptyStr(m.Summary, m.Title), metaP.Path, clipSnippet(metaP.Snippet, 140)),
					refs: []InsightRef{
						{Kind: KindMemory, ID: m.ID.String(), Title: m.Title, Subtitle: m.Type, Snippet: clipSnippet(nonEmptyStr(m.Summary, m.Body), 160), Href: "/settings/memory?focus=" + m.ID.String(), Role: "source_a"},
						{Kind: KindPage, ID: pid.String(), Title: metaP.Title, Subtitle: metaP.Path, Snippet: clipSnippet(metaP.Snippet, 160), Href: "/knowledge/" + pid.String(), Role: "source_b"},
					},
					confidence: math.Round(sim*1000) / 1000,
				})
			}
		}

		slices.SortFunc(cands, func(a, b synthCand) int {
			if c := cmp.Compare(b.confidence, a.confidence); c != 0 {
				return c
			}
			return strings.Compare(a.fp, b.fp)
		})
		if len(cands) > 10 {
			cands = cands[:10]
		}
		for _, cand := range cands {
			refsJSON, _ := json.Marshal(cand.refs)
			_, uerr := s.Q.UpsertMemoryInsight(ctx, store.UpsertMemoryInsightParams{
				WorkspaceID: ws,
				UserID:      uid,
				Kind:        InsightSynthesis,
				Fingerprint: cand.fp,
				Title:       cand.title,
				Summary:     cand.summary,
				Detail:      cand.detail,
				SourceRefs:  refsJSON,
				Confidence:  cand.confidence,
			})
			if uerr == nil {
				stats.Synthesis++
				stats.Upserted++
			}
		}
	}

	return stats, nil
}

// ListInsights returns Living Memory insights, open counts, and per-memory freshness map.
func (s *Service) ListInsights(ctx context.Context, ws, userID uuid.UUID, statusFilter, kindFilter string, limit int32) ([]MemoryInsightView, InsightCounts, map[string]MemoryFreshness, error) {
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	var stPtr, kindPtr *string
	if statusFilter != "" {
		stPtr = &statusFilter
	}
	if kindFilter != "" {
		kindPtr = &kindFilter
	}
	rows, err := s.Q.ListMemoryInsights(ctx, store.ListMemoryInsightsParams{
		WorkspaceID: ws,
		UserID:      userID,
		Status:      stPtr,
		Kind:        kindPtr,
		Lim:         limit,
	})
	if err != nil {
		return nil, InsightCounts{}, nil, err
	}
	out := make([]MemoryInsightView, 0, len(rows))
	var counts InsightCounts
	for _, r := range rows {
		view := toInsightView(r)
		out = append(out, view)
		if r.Status == "open" {
			counts.Total++
			switch r.Kind {
			case InsightContradiction:
				counts.Contradiction++
			case InsightStale:
				counts.Stale++
			case InsightSynthesis:
				counts.Synthesis++
			}
		}
	}

	now := time.Now()
	freshMap := map[string]MemoryFreshness{}
	if mems, merr := s.Q.ListUserLiveMemoriesForFreshness(ctx, store.ListUserLiveMemoriesForFreshnessParams{
		WorkspaceID: ws,
		UserID:      userID,
	}); merr == nil {
		for _, m := range mems {
			freshMap[m.ID.String()] = ComputeMemoryFreshness(m.Type, m.UpdatedAt, m.LastRecalledAt, m.RecallCount, now)
		}
	}
	return out, counts, freshMap, nil
}

// ResolveInsight applies a user-confirmed resolution action to one Living Memory insight.
func (s *Service) ResolveInsight(ctx context.Context, ws, userID, insightID uuid.UUID, action string) (MemoryInsightView, error) {
	row, err := s.Q.GetMemoryInsight(ctx, store.GetMemoryInsightParams{
		ID:          insightID,
		WorkspaceID: ws,
		UserID:      userID,
	})
	if errors.Is(err, pgx.ErrNoRows) {
		return MemoryInsightView{}, apperr.ErrNotFound
	}
	if err != nil {
		return MemoryInsightView{}, err
	}

	view := toInsightView(row)
	memSvc := memory.New(s.Q)
	owner := memory.Owner{WorkspaceID: ws, UserID: userID, Scope: memory.ScopeAll}

	newStatus := "accepted"
	switch action {
	case "dismiss":
		newStatus = "dismissed"
	case "accept":
		newStatus = "accepted"
	case "keep_fresh":
		for _, ref := range view.SourceRefs {
			if ref.Kind == KindMemory {
				if id, perr := uuid.Parse(ref.ID); perr == nil {
					_, _ = s.Q.TouchMemoryFreshness(ctx, store.TouchMemoryFreshnessParams{
						ID: id, WorkspaceID: ws, UserID: userID,
					})
				}
			}
		}
	case "retire_older":
		var newerID, olderID uuid.UUID
		for _, ref := range view.SourceRefs {
			if ref.Kind != KindMemory {
				continue
			}
			id, perr := uuid.Parse(ref.ID)
			if perr != nil {
				continue
			}
			switch ref.Role {
			case "newer":
				newerID = id
			case "older":
				olderID = id
			}
		}
		if olderID == uuid.Nil || newerID == uuid.Nil {
			return MemoryInsightView{}, apperr.Invalid("action", "insight does not reference a newer/older memory pair")
		}
		if _, serr := memSvc.Supersede(ctx, owner, olderID, &newerID, "Retired via Living Memory contradiction review"); serr != nil && !errors.Is(serr, apperr.ErrNotFound) {
			return MemoryInsightView{}, serr
		}
	case "forget_target":
		var targetID uuid.UUID
		for _, ref := range view.SourceRefs {
			if ref.Kind == KindMemory {
				if id, perr := uuid.Parse(ref.ID); perr == nil {
					targetID = id
					break
				}
			}
		}
		if targetID == uuid.Nil {
			return MemoryInsightView{}, apperr.Invalid("action", "insight has no target memory")
		}
		if ferr := memSvc.Forget(ctx, owner, targetID); ferr != nil && !errors.Is(ferr, apperr.ErrNotFound) {
			return MemoryInsightView{}, ferr
		}
	default:
		return MemoryInsightView{}, apperr.Invalid("action", "must be dismiss, accept, keep_fresh, retire_older, or forget_target")
	}

	updated, err := s.Q.ResolveMemoryInsight(ctx, store.ResolveMemoryInsightParams{
		ID:          insightID,
		WorkspaceID: ws,
		UserID:      userID,
		Status:      newStatus,
	})
	if err != nil {
		return MemoryInsightView{}, err
	}
	return toInsightView(updated), nil
}

func toInsightView(r store.MemoryInsight) MemoryInsightView {
	var refs []InsightRef
	if len(r.SourceRefs) > 0 {
		_ = json.Unmarshal(r.SourceRefs, &refs)
	}
	if refs == nil {
		refs = []InsightRef{}
	}
	return MemoryInsightView{
		ID:         r.ID,
		PersonaID:  r.PersonaID,
		Kind:       r.Kind,
		Status:     r.Status,
		Title:      r.Title,
		Summary:    r.Summary,
		Detail:     r.Detail,
		SourceRefs: refs,
		Confidence: r.Confidence,
		CreatedAt:  r.CreatedAt,
		UpdatedAt:  r.UpdatedAt,
		ResolvedAt: r.ResolvedAt,
	}
}

var (
	negationMarkers = []string{
		" stopped ", " quit ", " no longer ", " don't ", " doesn't ", " do not ", " does not ",
		" never ", " avoid ", " avoids ", " broke up ", " left ", " dropped ", " discontinued ",
		" switched away ", " went off ", " got off ", " swore off ", " cut off ", " weaned off ",
		" not using ", " gave up ",
	}
	replacementMarkers = []string{
		" switched to ", " moved to ", " migrated to ", " replaced ", " instead of ",
		" now uses ", " now prefers ", " changed to ",
	}
)

// detectContradictionSignal checks whether two semantically close memories on
// the same subject show a polarity flip (e.g. stopped/avoids vs active) or an
// explicit replacement shift (e.g. switched/moved to something new).
func detectContradictionSignal(newerText, olderText string, cosine float64) (string, float64) {
	ln := normalizeMarkerText(newerText)
	lo := normalizeMarkerText(olderText)
	negN := containsAnyMarker(ln, negationMarkers)
	negO := containsAnyMarker(lo, negationMarkers)
	repN := containsAnyMarker(ln, replacementMarkers)
	repO := containsAnyMarker(lo, replacementMarkers)

	if negN != negO {
		conf := min(0.95, math.Round((cosine*0.7+0.30)*1000)/1000)
		return fmt.Sprintf("Both memories cover the same topic (%.0f%% similar) with opposite stance or negation.", cosine*100), conf
	}
	if repN && !repO {
		conf := min(0.92, math.Round((cosine*0.65+0.28)*1000)/1000)
		return fmt.Sprintf("Newer memory describes a switch or replacement on the same topic (%.0f%% similar).", cosine*100), conf
	}
	return "", 0
}

// normalizeMarkerText lowercases text, normalizes typographic apostrophes, and
// replaces non-alphanumeric punctuation with single spaces flanked by spaces so
// negation/replacement markers only match on whole word boundaries.
func normalizeMarkerText(text string) string {
	var b strings.Builder
	b.Grow(len(text) + 2)
	b.WriteByte(' ')
	prevSpace := true
	for _, r := range strings.ToLower(text) {
		if r == '\u2019' {
			r = '\''
		}
		if unicode.IsLetter(r) || unicode.IsDigit(r) || r == '\'' {
			b.WriteRune(r)
			prevSpace = false
		} else if !prevSpace {
			b.WriteByte(' ')
			prevSpace = true
		}
	}
	if !prevSpace {
		b.WriteByte(' ')
	}
	return b.String()
}

func containsAnyMarker(text string, markers []string) bool {
	for _, m := range markers {
		if strings.Contains(text, m) {
			return true
		}
	}
	return false
}

func dotSlice(a, b []float32) float32 {
	var sum float32
	for i := range a {
		sum += a[i] * b[i]
	}
	return sum
}

func nonEmptyStr(a, b string) string {
	if strings.TrimSpace(a) != "" {
		return a
	}
	return b
}
