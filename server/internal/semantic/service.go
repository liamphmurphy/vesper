package semantic

import (
	"cmp"
	"context"
	"io"
	"log/slog"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	KindPage    = "page"
	KindMemory  = "memory"
	KindChat    = "chat"
	KindLibrary = "library"

	// MinSearchSimilarity filters out weak background cosine noise.
	MinSearchSimilarity  = 0.14
	MinRelatedSimilarity = 0.16

	// DefaultChunkChars keeps indexed passages focused (~100-130 tokens) so
	// dense retrieval models don't blur multiple topics or collapse long prose
	// into generic hub vectors.
	DefaultChunkChars    = 500
	DefaultChunkOverlap  = 80
	DefaultChatMaxChunks = 80
	DefaultLibMaxChunks  = 48
)

// BlobReader reads Library item blobs locally for text/PDF semantic indexing.
type BlobReader interface {
	Get(ctx context.Context, bucket, key string) (blob.Object, error)
}

// Match is one semantic match returned by a vector scan.
type Match struct {
	Kind          string    `json:"kind"`
	ID            uuid.UUID `json:"id"`
	Title         string    `json:"title"`
	Path          string    `json:"path,omitempty"`
	Snippet       string    `json:"snippet"`
	Score         float64   `json:"score"`
	MemoryType    string    `json:"memory_type,omitempty"`
	Audience      string    `json:"audience,omitempty"`
	SourceUpdated time.Time `json:"updated_at"`
}

// RelatedQuery selects the anchor item whose semantic neighbors are returned.
type RelatedQuery struct {
	WorkspaceID  uuid.UUID
	UserID       uuid.UUID
	Kind         string // "page" or "chat"
	SourceID     uuid.UUID
	IncludeAgent bool
	Limit        int
}

// RelatedItem is one semantically related Knowledge page, Memory, or Chat.
type RelatedItem struct {
	Kind      string    `json:"kind"` // "page", "memory", "chat"
	ID        uuid.UUID `json:"id"`
	Title     string    `json:"title"`
	Subtitle  string    `json:"subtitle,omitempty"`
	Snippet   string    `json:"snippet"`
	Href      string    `json:"href"`
	Score     float64   `json:"score"`
	UpdatedAt time.Time `json:"updated_at"`
}

// IndexStats reports what one indexing pass did.
type IndexStats struct {
	Embedded int
	Skipped  int
	Removed  int
}

// Status summarizes the local semantic search engine for the UI/diagnostics.
type Status struct {
	Model     string         `json:"model"`
	Dim       int            `json:"dim"`
	Throttled bool           `json:"throttled"`
	Docs      map[string]int `json:"docs"`
	Chunks    map[string]int `json:"chunks"`
}

type chunkKey struct {
	kind  string
	id    uuid.UUID
	chunk int32
}

type wsCache struct {
	loaded  bool
	entries map[chunkKey]store.SemanticEmbedding
	idf     *corpusIDF
}

// Service manages local private float16 embeddings, an in-memory vector cache,
// hybrid search queries, related-context lookups, and power-aware background indexing.
type Service struct {
	Q          *store.Queries
	Embedder   Embedder
	Log        *slog.Logger
	Blobs      BlobReader
	BlobBucket string

	throttled atomic.Bool

	mu     sync.RWMutex
	caches map[uuid.UUID]*wsCache
}

// New constructs a local semantic search service. When embedder is nil,
// LocalConceptEmbedder is used.
func New(q *store.Queries, embedder Embedder, log *slog.Logger) *Service {
	if embedder == nil {
		embedder = NewLocalConceptEmbedder()
	}
	if log == nil {
		log = slog.Default()
	}
	return &Service{
		Q:        q,
		Embedder: embedder,
		Log:      log,
		caches:   make(map[uuid.UUID]*wsCache),
	}
}

// Close releases any underlying local embedder process.
func (s *Service) Close() error {
	if s == nil {
		return nil
	}
	if c, ok := s.Embedder.(io.Closer); ok {
		return c.Close()
	}
	return nil
}

// SetThrottled slows background indexing while on battery, Low Power Mode, or thermal pressure.
func (s *Service) SetThrottled(v bool) {
	if s == nil {
		return
	}
	s.throttled.Store(v)
}

func (s *Service) IsThrottled() bool {
	if s == nil {
		return false
	}
	return s.throttled.Load()
}

// Status returns indexed counts and embedder configuration for one workspace.
func (s *Service) Status(ctx context.Context, ws uuid.UUID) (Status, error) {
	rows, err := s.Q.CountSemanticEmbeddings(ctx, ws)
	if err != nil {
		return Status{}, err
	}
	st := Status{
		Model:     s.Embedder.Model(),
		Dim:       s.Embedder.Dim(),
		Throttled: s.IsThrottled(),
		Docs:      map[string]int{},
		Chunks:    map[string]int{},
	}
	for _, r := range rows {
		st.Docs[r.SourceKind] = int(r.Docs)
		st.Chunks[r.SourceKind] = int(r.Chunks)
	}
	return st, nil
}

// ensureLoaded hydrates a workspace's float16 vectors from Postgres into RAM on first use.
func (s *Service) ensureLoaded(ctx context.Context, ws uuid.UUID) ([]store.SemanticEmbedding, error) {
	s.mu.RLock()
	c := s.caches[ws]
	if c != nil && c.loaded {
		snapshot := make([]store.SemanticEmbedding, 0, len(c.entries))
		for _, e := range c.entries {
			snapshot = append(snapshot, e)
		}
		s.mu.RUnlock()
		return snapshot, nil
	}
	s.mu.RUnlock()

	rows, err := s.Q.ListSemanticEmbeddings(ctx, ws)
	if err != nil {
		return nil, err
	}
	entries := make(map[chunkKey]store.SemanticEmbedding, len(rows))
	for _, r := range rows {
		entries[chunkKey{kind: r.SourceKind, id: r.SourceID, chunk: r.ChunkIndex}] = r
	}
	s.mu.Lock()
	s.caches[ws] = &wsCache{loaded: true, entries: entries}
	s.mu.Unlock()
	return rows, nil
}

func (s *Service) cacheSet(ws uuid.UUID, row store.SemanticEmbedding) {
	s.mu.Lock()
	defer s.mu.Unlock()
	c := s.caches[ws]
	if c == nil || !c.loaded {
		return
	}
	c.entries[chunkKey{kind: row.SourceKind, id: row.SourceID, chunk: row.ChunkIndex}] = row
	c.idf = nil
}

func (s *Service) cacheDeleteFrom(ws uuid.UUID, kind string, id uuid.UUID, fromChunk int32) {
	s.mu.Lock()
	defer s.mu.Unlock()
	c := s.caches[ws]
	if c == nil || !c.loaded {
		return
	}
	for k := range c.entries {
		if k.kind == kind && k.id == id && k.chunk >= fromChunk {
			delete(c.entries, k)
		}
	}
	c.idf = nil
}

func (s *Service) invalidateCache(ws uuid.UUID) {
	s.mu.Lock()
	delete(s.caches, ws)
	s.mu.Unlock()
}

// -----------------------------------------------------------------------------
// Background Power-Aware Indexer
// -----------------------------------------------------------------------------

// RunIndexer incrementally embeds Knowledge pages, Memories, and non-temporary Chats
// across every workspace. Respects power throttling (Low Power Mode / battery).
func (s *Service) RunIndexer(ctx context.Context, log *slog.Logger) {
	if s == nil {
		return
	}
	if log == nil {
		log = s.Log
	}
	// Small startup delay so app boot and migrations settle before background work.
	select {
	case <-ctx.Done():
		return
	case <-time.After(3 * time.Second):
	}

	for {
		batchLimit := 48
		interval := 25 * time.Second
		throttled := s.IsThrottled()
		if throttled {
			batchLimit = 6
			interval = 3 * time.Minute
		}
		embedded, err := s.indexAllWorkspaces(ctx, batchLimit)
		if err != nil && ctx.Err() == nil {
			log.Warn("semantic indexer pass failed", "err", err)
		} else if !throttled && embedded >= batchLimit {
			// Still catching up (e.g. initial index or after upgrading embedder model);
			// pace quickly on AC power without monopolizing CPU.
			interval = 2 * time.Second
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(interval):
		}
	}
}

func (s *Service) indexAllWorkspaces(ctx context.Context, maxEmbeds int) (int, error) {
	ids, err := s.Q.ListWorkspaceIDsForSemantic(ctx)
	if err != nil {
		return 0, err
	}
	remaining := maxEmbeds
	totalEmbedded := 0
	for _, ws := range ids {
		if ctx.Err() != nil {
			return totalEmbedded, ctx.Err()
		}
		if remaining <= 0 {
			break
		}
		stats, err := s.IndexWorkspace(ctx, ws, remaining)
		if err != nil {
			return totalEmbedded, err
		}
		totalEmbedded += stats.Embedded
		remaining -= stats.Embedded
	}
	return totalEmbedded, nil
}

// IndexWorkspace incrementally indexes changed/missing Knowledge pages, Memories,
// and non-temporary Chats for a single workspace. Pass maxEmbeds <= 0 for unlimited.
func (s *Service) IndexWorkspace(ctx context.Context, ws uuid.UUID, maxEmbeds int) (IndexStats, error) {
	var stats IndexStats
	if s == nil {
		return stats, nil
	}
	existingRows, err := s.ensureLoaded(ctx, ws)
	if err != nil {
		return stats, err
	}
	existingHash := make(map[chunkKey]string, len(existingRows))
	existingMaxChunk := make(map[sourceDocKey]int32)
	for _, r := range existingRows {
		existingHash[chunkKey{kind: r.SourceKind, id: r.SourceID, chunk: r.ChunkIndex}] = r.ContentHash
		sk := sourceDocKey{kind: r.SourceKind, id: r.SourceID}
		if r.ChunkIndex+1 > existingMaxChunk[sk] {
			existingMaxChunk[sk] = r.ChunkIndex + 1
		}
	}

	emb, embGen := s.activeEmbedder()
	model := emb.Model()
	var queue []pendingChunk
	budgetHit := func() bool {
		return maxEmbeds > 0 && len(queue) >= maxEmbeds
	}

	// 1. Published Knowledge pages (chunked by heading/section).
	pages, err := s.Q.ListSemanticSourcePages(ctx, ws)
	if err != nil {
		return stats, err
	}
	for _, p := range pages {
		chunks := ChunkMarkdown(p.Title, p.BodyMd, DefaultChunkChars, DefaultChunkOverlap)
		sk := sourceDocKey{kind: KindPage, id: p.ID}
		if prevCount := existingMaxChunk[sk]; int32(len(chunks)) < prevCount {
			_ = s.Q.DeleteSemanticEmbeddingsFromChunk(ctx, store.DeleteSemanticEmbeddingsFromChunkParams{
				WorkspaceID: ws, SourceKind: KindPage, SourceID: p.ID, ChunkIndex: int32(len(chunks)),
			})
			s.cacheDeleteFrom(ws, KindPage, p.ID, int32(len(chunks)))
		}
		for _, ch := range chunks {
			hash := ContentHash(model, ch.Text)
			ck := chunkKey{kind: KindPage, id: p.ID, chunk: int32(ch.Index)}
			if existingHash[ck] == hash {
				stats.Skipped++
				continue
			}
			if budgetHit() {
				break
			}
			queue = append(queue, pendingChunk{
				text: ch.Text,
				params: store.UpsertSemanticEmbeddingParams{
					WorkspaceID:   ws,
					SourceKind:    KindPage,
					SourceID:      p.ID,
					ChunkIndex:    int32(ch.Index),
					OwnerUserID:   p.OwnerUserID,
					Audience:      p.Audience,
					ProjectID:     p.ProjectID,
					Title:         p.Title,
					Path:          p.Path,
					Snippet:       ch.Snippet,
					ContentHash:   hash,
					Model:         model,
					SourceUpdated: p.UpdatedAt,
				},
			})
		}
	}

	// 2. Live Memories.
	if !budgetHit() {
		mems, err := s.Q.ListSemanticSourceMemories(ctx, ws)
		if err != nil {
			return stats, err
		}
		for _, m := range mems {
			var parts []string
			if m.Title != "" {
				parts = append(parts, m.Title)
			}
			if m.Summary != "" {
				parts = append(parts, m.Summary)
			}
			if m.Body != "" {
				parts = append(parts, m.Body)
			}
			if len(m.Tags) > 0 {
				parts = append(parts, "tags: "+strings.Join(m.Tags, " "))
			}
			full := strings.TrimSpace(strings.Join(parts, "\n"))
			if full == "" {
				continue
			}
			hash := ContentHash(model, full)
			ck := chunkKey{kind: KindMemory, id: m.ID, chunk: 0}
			if existingHash[ck] == hash {
				stats.Skipped++
				continue
			}
			if budgetHit() {
				break
			}
			snippet := m.Summary
			if snippet == "" {
				snippet = clipSnippet(m.Body, 220)
			}
			owner := m.UserID
			queue = append(queue, pendingChunk{
				text: full,
				params: store.UpsertSemanticEmbeddingParams{
					WorkspaceID:   ws,
					SourceKind:    KindMemory,
					SourceID:      m.ID,
					ChunkIndex:    0,
					OwnerUserID:   &owner,
					PersonaID:     m.PersonaID,
					SpaceID:       m.SpaceID,
					MemoryType:    m.Type,
					Title:         m.Title,
					Snippet:       snippet,
					ContentHash:   hash,
					Model:         model,
					SourceUpdated: m.UpdatedAt,
				},
			})
		}
	}

	// 3. Active non-temporary Chats (full multi-turn chunked transcripts).
	if !budgetHit() {
		chats, err := s.Q.ListSemanticSourceChats(ctx, ws)
		if err != nil {
			return stats, err
		}
		msgsByChat := map[uuid.UUID][]ChatTurnSlice{}
		if rows, merr := s.Q.ListSemanticSourceChatMessages(ctx, ws); merr == nil {
			for _, m := range rows {
				msgsByChat[m.SessionID] = append(msgsByChat[m.SessionID], ChatTurnSlice{
					Seq:  m.Seq,
					Role: m.Role,
					Body: m.BodyMd,
				})
			}
		}
		for _, c := range chats {
			chunks := ChunkChatTranscript(c.Title, msgsByChat[c.ID], DefaultChunkChars, DefaultChunkOverlap, DefaultChatMaxChunks)
			if len(chunks) == 0 {
				full := strings.TrimSpace(c.Title + "\n" + c.RecentText)
				if full == "" {
					continue
				}
				snippet := clipSnippet(c.RecentText, 220)
				if snippet == "" {
					snippet = clipSnippet(c.Title, 220)
				}
				chunks = []Chunk{{Index: 0, Text: full, Snippet: snippet}}
			}
			sk := sourceDocKey{kind: KindChat, id: c.ID}
			if prevCount := existingMaxChunk[sk]; int32(len(chunks)) < prevCount {
				_ = s.Q.DeleteSemanticEmbeddingsFromChunk(ctx, store.DeleteSemanticEmbeddingsFromChunkParams{
					WorkspaceID: ws, SourceKind: KindChat, SourceID: c.ID, ChunkIndex: int32(len(chunks)),
				})
				s.cacheDeleteFrom(ws, KindChat, c.ID, int32(len(chunks)))
			}
			owner := c.CreatedBy
			for _, ch := range chunks {
				hash := ContentHash(model, ch.Text)
				ck := chunkKey{kind: KindChat, id: c.ID, chunk: int32(ch.Index)}
				if existingHash[ck] == hash {
					stats.Skipped++
					continue
				}
				if budgetHit() {
					break
				}
				queue = append(queue, pendingChunk{
					text: ch.Text,
					params: store.UpsertSemanticEmbeddingParams{
						WorkspaceID:   ws,
						SourceKind:    KindChat,
						SourceID:      c.ID,
						ChunkIndex:    int32(ch.Index),
						OwnerUserID:   &owner,
						SpaceID:       c.SpaceID,
						ProjectID:     c.ProjectID,
						Title:         c.Title,
						Snippet:       ch.Snippet,
						ContentHash:   hash,
						Model:         model,
						SourceUpdated: c.SourceUpdated,
					},
				})
			}
		}
	}

	// 4. Text-bearing Library items (PDFs, documents, files, links, diagrams).
	if !budgetHit() {
		items, err := s.Q.ListSemanticSourceLibraryItems(ctx, ws)
		if err != nil {
			return stats, err
		}
		for _, item := range items {
			body := ""
			if s.Blobs != nil && s.BlobBucket != "" && item.BlobKey != "" && item.SizeBytes > 0 && item.SizeBytes <= 4<<20 {
				if obj, berr := s.Blobs.Get(ctx, s.BlobBucket, item.BlobKey); berr == nil && obj.Body != nil {
					raw, _ := io.ReadAll(io.LimitReader(obj.Body, 4<<20))
					_ = obj.Body.Close()
					body = ExtractLibraryText(item.ContentType, item.Filename, raw)
				}
			}
			title := strings.TrimSpace(item.Title)
			if title == "" {
				title = strings.TrimSpace(item.Filename)
			}
			chunks := ChunkMarkdown(title, body, DefaultChunkChars, DefaultChunkOverlap)
			if len(chunks) > DefaultLibMaxChunks {
				chunks = chunks[:DefaultLibMaxChunks]
			}
			if len(chunks) == 0 {
				fallback := strings.TrimSpace(title + " " + item.Filename)
				if fallback == "" {
					continue
				}
				chunks = []Chunk{{Index: 0, Text: fallback, Snippet: clipSnippet(fallback, 220)}}
			}
			sk := sourceDocKey{kind: KindLibrary, id: item.ID}
			if prevCount := existingMaxChunk[sk]; int32(len(chunks)) < prevCount {
				_ = s.Q.DeleteSemanticEmbeddingsFromChunk(ctx, store.DeleteSemanticEmbeddingsFromChunkParams{
					WorkspaceID: ws, SourceKind: KindLibrary, SourceID: item.ID, ChunkIndex: int32(len(chunks)),
				})
				s.cacheDeleteFrom(ws, KindLibrary, item.ID, int32(len(chunks)))
			}
			owner := item.UserID
			for _, ch := range chunks {
				hash := ContentHash(model, ch.Text)
				ck := chunkKey{kind: KindLibrary, id: item.ID, chunk: int32(ch.Index)}
				if existingHash[ck] == hash {
					stats.Skipped++
					continue
				}
				if budgetHit() {
					break
				}
				queue = append(queue, pendingChunk{
					text: ch.Text,
					params: store.UpsertSemanticEmbeddingParams{
						WorkspaceID:   ws,
						SourceKind:    KindLibrary,
						SourceID:      item.ID,
						ChunkIndex:    int32(ch.Index),
						OwnerUserID:   &owner,
						Title:         title,
						Path:          item.Filename,
						Snippet:       ch.Snippet,
						ContentHash:   hash,
						Model:         model,
						SourceUpdated: item.CreatedAt,
					},
				})
			}
		}
	}

	// 5-9. Universal Context Fabric: Recordings, Mail, Calendar, Reader Annotations, and Sheets.
	if !budgetHit() {
		if err := s.indexFabricSources(ctx, ws, model, existingHash, existingMaxChunk, &queue, &stats, budgetHit); err != nil {
			return stats, err
		}
	}

	// Embed in small batches (16 texts per call) so memory & CPU stay flat.
	const subBatch = 16
	for start := 0; start < len(queue); start += subBatch {
		if ctx.Err() != nil {
			return stats, ctx.Err()
		}
		if _, curGen := s.activeEmbedder(); curGen != embGen {
			// Embedder was upgraded mid-pass; stop here so the next catch-up pass
			// re-indexes cleanly under the new model without mixing hashes.
			break
		}
		end := min(start+subBatch, len(queue))
		texts := make([]string, end-start)
		for i := start; i < end; i++ {
			texts[i-start] = queue[i].text
		}
		vecs, err := emb.Embed(ctx, texts)
		if err != nil {
			return stats, err
		}
		actualModel := emb.Model()
		for i := start; i < end; i++ {
			vec := vecs[i-start]
			if len(vec) == 0 {
				continue
			}
			p := queue[i].params
			if actualModel != p.Model {
				p.Model = actualModel
				p.ContentHash = ContentHash(actualModel, queue[i].text)
			}
			p.Dim = int32(len(vec))
			p.VectorF16 = EncodeVector(vec)
			if err := s.Q.UpsertSemanticEmbedding(ctx, p); err != nil {
				return stats, err
			}
			s.cacheSet(ws, store.SemanticEmbedding{
				WorkspaceID:   p.WorkspaceID,
				SourceKind:    p.SourceKind,
				SourceID:      p.SourceID,
				ChunkIndex:    p.ChunkIndex,
				OwnerUserID:   p.OwnerUserID,
				Audience:      p.Audience,
				PersonaID:     p.PersonaID,
				SpaceID:       p.SpaceID,
				ProjectID:     p.ProjectID,
				MemoryType:    p.MemoryType,
				Title:         p.Title,
				Path:          p.Path,
				Snippet:       p.Snippet,
				ContentHash:   p.ContentHash,
				Model:         p.Model,
				Dim:           p.Dim,
				VectorF16:     p.VectorF16,
				SourceUpdated: p.SourceUpdated,
				UpdatedAt:     time.Now().UTC(),
			})
			stats.Embedded++
		}
	}

	// Clean up embeddings whose source was deleted, archived, retired, or turned temporary.
	if err := s.Q.DeleteOrphanSemanticEmbeddings(ctx, ws); err == nil {
		if stats.Embedded > 0 || len(existingRows) > 0 {
			// Refresh cache only if orphan deletion may have dropped rows.
			s.invalidateCache(ws)
			_, _ = s.ensureLoaded(ctx, ws)
		}
	}

	return stats, nil
}

// -----------------------------------------------------------------------------
// Privacy-Enforced Semantic Vector Search
// -----------------------------------------------------------------------------

func (s *Service) activeEmbedder() (Embedder, uint64) {
	if sw, ok := s.Embedder.(*SwappableEmbedder); ok {
		return sw.Current()
	}
	return s.Embedder, 0
}

func (s *Service) embedQuery(ctx context.Context, text string) ([]float32, string, error) {
	text = strings.TrimSpace(text)
	if text == "" {
		return nil, "", nil
	}
	emb, _ := s.activeEmbedder()
	if qe, ok := emb.(QueryEmbedder); ok {
		vec, err := qe.EmbedQuery(ctx, text)
		if err != nil || len(vec) == 0 {
			return nil, "", err
		}
		return Normalize(vec), emb.Model(), nil
	}
	vecs, err := emb.Embed(ctx, []string{text})
	if err != nil || len(vecs) == 0 {
		return nil, "", err
	}
	return Normalize(vecs[0]), emb.Model(), nil
}

func pageVisible(e store.SemanticEmbedding, viewer *uuid.UUID, includeAgent bool) bool {
	switch e.Audience {
	case "shared":
		return true
	case "agent":
		return includeAgent
	case "private":
		return viewer != nil && e.OwnerUserID != nil && *e.OwnerUserID == *viewer
	default:
		return false
	}
}

func memoryVisible(e store.SemanticEmbedding, o memory.Owner, memType string, onlySpace *uuid.UUID) bool {
	if e.OwnerUserID == nil || *e.OwnerUserID != o.UserID {
		return false
	}
	switch o.Scope {
	case memory.ScopeAll:
		// All of this user's memories.
	case memory.ScopePersonas:
		if e.PersonaID == nil {
			return false
		}
	case memory.ScopeRun:
		isPersonWork := e.PersonaID == nil && (e.MemoryType == "project" || e.MemoryType == "work")
		isOwnPersona := o.PersonaID != nil && e.PersonaID != nil && *e.PersonaID == *o.PersonaID
		if !isPersonWork && !isOwnPersona {
			return false
		}
	case memory.ScopeChat:
		if e.PersonaID != nil && (o.PersonaID == nil || *e.PersonaID != *o.PersonaID) {
			return false
		}
	default: // ScopeOwn
		if !uuidPtrEqual(e.PersonaID, o.PersonaID) {
			return false
		}
	}
	if o.Scope != memory.ScopeAll && e.SpaceID != nil {
		if o.SpaceID == nil || *e.SpaceID != *o.SpaceID {
			return false
		}
	}
	if onlySpace != nil && (e.SpaceID == nil || *e.SpaceID != *onlySpace) {
		return false
	}
	if memType != "" && e.MemoryType != memType {
		return false
	}
	return true
}

func uuidPtrEqual(a, b *uuid.UUID) bool {
	if a == nil && b == nil {
		return true
	}
	if a == nil || b == nil {
		return false
	}
	return *a == *b
}

func minSearchSimilarity(model string) float64 {
	switch model {
	case ModelBGESmallEnV15:
		return 0.54
	case ModelArcticEmbedXS:
		return 0.56
	case appleNLModel:
		return 0.38
	default:
		return MinSearchSimilarity
	}
}

func minRelatedSimilarity(model string) float64 {
	switch model {
	case ModelBGESmallEnV15:
		return 0.56
	case ModelArcticEmbedXS:
		return 0.58
	case appleNLModel:
		return 0.45
	default:
		return MinRelatedSimilarity
	}
}

// SearchPages runs cosine similarity search over indexed Knowledge page chunks,
// deduplicating by page (keeping the highest-scoring chunk) and strictly enforcing
// audience / private owner visibility.
func (s *Service) SearchPages(
	ctx context.Context,
	ws uuid.UUID,
	viewer *uuid.UUID,
	includeAgent bool,
	projectID *uuid.UUID,
	query string,
	limit int,
) ([]Match, error) {
	if s == nil {
		return nil, nil
	}
	qVec, model, err := s.embedQuery(ctx, query)
	if err != nil || len(qVec) == 0 {
		return nil, err
	}
	entries, err := s.ensureLoaded(ctx, ws)
	if err != nil {
		return nil, err
	}
	minSim := minSearchSimilarity(model)
	best := make(map[uuid.UUID]Match)
	for _, e := range entries {
		if e.SourceKind != KindPage || e.Model != model || int(e.Dim) != len(qVec) {
			continue
		}
		if !pageVisible(e, viewer, includeAgent) {
			continue
		}
		if projectID != nil && (e.ProjectID == nil || *e.ProjectID != *projectID) {
			continue
		}
		score := float64(DotF16(qVec, e.VectorF16))
		if score < minSim {
			continue
		}
		if cur, ok := best[e.SourceID]; !ok || score > cur.Score {
			best[e.SourceID] = Match{
				Kind:          KindPage,
				ID:            e.SourceID,
				Title:         e.Title,
				Path:          e.Path,
				Snippet:       e.Snippet,
				Score:         score,
				Audience:      e.Audience,
				SourceUpdated: e.SourceUpdated,
			}
		}
	}
	return topMatches(best, limit), nil
}

// SearchMemories runs cosine similarity search over indexed Memories respecting
// the exact same Owner / Scope / Space / Type rules as SQL SearchMemories.
func (s *Service) SearchMemories(
	ctx context.Context,
	o memory.Owner,
	memType string,
	onlySpace *uuid.UUID,
	query string,
	limit int,
) ([]Match, error) {
	if s == nil {
		return nil, nil
	}
	qVec, model, err := s.embedQuery(ctx, query)
	if err != nil || len(qVec) == 0 {
		return nil, err
	}
	entries, err := s.ensureLoaded(ctx, o.WorkspaceID)
	if err != nil {
		return nil, err
	}
	minSim := minSearchSimilarity(model)
	best := make(map[uuid.UUID]Match)
	for _, e := range entries {
		if e.SourceKind != KindMemory || e.Model != model || int(e.Dim) != len(qVec) {
			continue
		}
		if !memoryVisible(e, o, memType, onlySpace) {
			continue
		}
		score := float64(DotF16(qVec, e.VectorF16))
		if score < minSim {
			continue
		}
		if cur, ok := best[e.SourceID]; !ok || score > cur.Score {
			best[e.SourceID] = Match{
				Kind:          KindMemory,
				ID:            e.SourceID,
				Title:         e.Title,
				Snippet:       e.Snippet,
				Score:         score,
				MemoryType:    e.MemoryType,
				SourceUpdated: e.SourceUpdated,
			}
		}
	}
	return topMatches(best, limit), nil
}

// SearchChats runs cosine similarity search over indexed non-temporary Chats owned by userID.
func (s *Service) SearchChats(
	ctx context.Context,
	ws, userID uuid.UUID,
	projectID *uuid.UUID,
	query string,
	limit int,
) ([]Match, error) {
	if s == nil {
		return nil, nil
	}
	qVec, model, err := s.embedQuery(ctx, query)
	if err != nil || len(qVec) == 0 {
		return nil, err
	}
	entries, err := s.ensureLoaded(ctx, ws)
	if err != nil {
		return nil, err
	}
	minSim := minSearchSimilarity(model)
	best := make(map[uuid.UUID]Match)
	for _, e := range entries {
		if e.SourceKind != KindChat || e.Model != model || int(e.Dim) != len(qVec) {
			continue
		}
		if e.OwnerUserID == nil || *e.OwnerUserID != userID {
			continue
		}
		if projectID != nil && (e.ProjectID == nil || *e.ProjectID != *projectID) {
			continue
		}
		score := float64(DotF16(qVec, e.VectorF16))
		if score < minSim {
			continue
		}
		if cur, ok := best[e.SourceID]; !ok || score > cur.Score {
			best[e.SourceID] = Match{
				Kind:          KindChat,
				ID:            e.SourceID,
				Title:         e.Title,
				Snippet:       e.Snippet,
				Score:         score,
				SourceUpdated: e.SourceUpdated,
			}
		}
	}
	return topMatches(best, limit), nil
}

// SearchLibrary runs cosine similarity search over indexed Library files & PDFs owned by userID.
func (s *Service) SearchLibrary(
	ctx context.Context,
	ws, userID uuid.UUID,
	query string,
	limit int,
) ([]Match, error) {
	if s == nil {
		return nil, nil
	}
	qVec, model, err := s.embedQuery(ctx, query)
	if err != nil || len(qVec) == 0 {
		return nil, err
	}
	entries, err := s.ensureLoaded(ctx, ws)
	if err != nil {
		return nil, err
	}
	minSim := minSearchSimilarity(model)
	best := make(map[uuid.UUID]Match)
	for _, e := range entries {
		if e.SourceKind != KindLibrary || e.Model != model || int(e.Dim) != len(qVec) {
			continue
		}
		if e.OwnerUserID == nil || *e.OwnerUserID != userID {
			continue
		}
		score := float64(DotF16(qVec, e.VectorF16))
		if score < minSim {
			continue
		}
		if cur, ok := best[e.SourceID]; !ok || score > cur.Score {
			best[e.SourceID] = Match{
				Kind:          KindLibrary,
				ID:            e.SourceID,
				Title:         e.Title,
				Path:          e.Path,
				Snippet:       e.Snippet,
				Score:         score,
				SourceUpdated: e.SourceUpdated,
			}
		}
	}
	return topMatches(best, limit), nil
}

// WorkspaceEntries returns a snapshot of the workspace's loaded semantic vector
// cache for read-only analysis (used by Living Memory contradiction & synthesis passes).
func (s *Service) WorkspaceEntries(ctx context.Context, ws uuid.UUID) ([]store.SemanticEmbedding, error) {
	if s == nil {
		return nil, nil
	}
	return s.ensureLoaded(ctx, ws)
}

// Related finds semantically related Knowledge pages, Memories, Chats, and Library items
// for a given Knowledge page or Chat, excluding the source item itself and enforcing
// strict user/audience visibility.
func (s *Service) Related(ctx context.Context, q RelatedQuery) ([]RelatedItem, error) {
	if s == nil {
		return []RelatedItem{}, nil
	}
	if q.Limit <= 0 || q.Limit > 30 {
		q.Limit = 10
	}
	entries, err := s.ensureLoaded(ctx, q.WorkspaceID)
	if err != nil {
		return nil, err
	}

	// Build anchor vector by averaging the source item's indexed chunks (or Space centroid / on-demand index).
	model := s.Embedder.Model()
	var anchorVec []float32
	var chunkCount int
	if q.Kind == KindSpace {
		anchorVec, chunkCount = s.buildSpaceAnchorVector(ctx, q.WorkspaceID, q.UserID, q.SourceID, model, entries)
	} else {
		for _, e := range entries {
			if e.SourceKind == q.Kind && e.SourceID == q.SourceID && e.Model == model {
				v := DecodeVector(e.VectorF16)
				if len(anchorVec) == 0 {
					anchorVec = make([]float32, len(v))
				}
				if len(v) == len(anchorVec) {
					for i := range v {
						anchorVec[i] += v[i]
					}
					chunkCount++
				}
			}
		}
		if chunkCount == 0 {
			// On-demand fallback: run a targeted incremental pass to pick up fresh sources.
			if _, err := s.IndexWorkspace(ctx, q.WorkspaceID, 32); err == nil {
				entries, _ = s.ensureLoaded(ctx, q.WorkspaceID)
				for _, e := range entries {
					if e.SourceKind == q.Kind && e.SourceID == q.SourceID && e.Model == model {
						v := DecodeVector(e.VectorF16)
						if len(anchorVec) == 0 {
							anchorVec = make([]float32, len(v))
						}
						if len(v) == len(anchorVec) {
							for i := range v {
								anchorVec[i] += v[i]
							}
							chunkCount++
						}
					}
				}
			}
		}
	}
	if chunkCount == 0 || len(anchorVec) == 0 {
		return []RelatedItem{}, nil
	}
	anchorVec = Normalize(anchorVec)

	viewer := &q.UserID
	memOwner := memory.Owner{WorkspaceID: q.WorkspaceID, UserID: q.UserID, Scope: memory.ScopeAll}

	type itemKey struct {
		kind string
		id   uuid.UUID
	}
	minRelSim := minRelatedSimilarity(model)
	best := make(map[itemKey]RelatedItem)
	for _, e := range entries {
		if e.Model != model || int(e.Dim) != len(anchorVec) {
			continue
		}
		if e.SourceKind == q.Kind && e.SourceID == q.SourceID {
			continue
		}
		if q.Kind == KindSpace && e.SpaceID != nil && *e.SpaceID == q.SourceID {
			// Skip items already directly inside the anchor Space so we surface external cross-app context.
			continue
		}
		if !entryVisibleToUser(e, q.UserID, viewer, q.IncludeAgent, memOwner) {
			continue
		}
		score := float64(DotF16(anchorVec, e.VectorF16))
		if score < minRelSim {
			continue
		}
		key := itemKey{kind: e.SourceKind, id: e.SourceID}
		if cur, ok := best[key]; !ok || score > cur.Score {
			href, subtitle := relatedHrefAndSubtitle(e)
			best[key] = RelatedItem{
				Kind:      e.SourceKind,
				ID:        e.SourceID,
				Title:     e.Title,
				Subtitle:  subtitle,
				Snippet:   e.Snippet,
				Href:      href,
				Score:     score,
				UpdatedAt: e.SourceUpdated,
			}
		}
	}

	out := make([]RelatedItem, 0, len(best))
	for _, item := range best {
		out = append(out, item)
	}
	slices.SortFunc(out, func(a, b RelatedItem) int {
		if c := cmp.Compare(b.Score, a.Score); c != 0 {
			return c
		}
		return b.UpdatedAt.Compare(a.UpdatedAt)
	})
	if len(out) > q.Limit {
		out = out[:q.Limit]
	}
	return out, nil
}

func relatedHrefAndSubtitle(e store.SemanticEmbedding) (href, subtitle string) {
	switch e.SourceKind {
	case KindPage:
		return "/knowledge/" + e.SourceID.String(), e.Path
	case KindMemory:
		return "/settings/memory?focus=" + e.SourceID.String(), e.MemoryType
	case KindChat:
		return "/chat/" + e.SourceID.String(), "Chat"
	case KindLibrary:
		sub := e.Path
		if sub == "" {
			sub = "Library"
		}
		return "/library?item=" + e.SourceID.String(), sub
	case KindRecording:
		sub := e.Path
		if sub == "" {
			sub = "Recording"
		}
		return "/recorder?id=" + e.SourceID.String(), sub
	case KindMail:
		sub := e.Path
		if sub == "" {
			sub = "Mail"
		}
		return "/mail?log=" + e.SourceID.String(), sub
	case KindCalendar:
		sub := e.Path
		if sub == "" {
			sub = "Calendar"
		}
		return "/calendar?event=" + e.SourceID.String(), sub
	case KindAnnotation:
		sub := e.Path
		if sub == "" {
			sub = "Highlight"
		}
		return "/library?annotation=" + e.SourceID.String(), sub
	case KindSheet:
		sub := e.Path
		if sub == "" {
			sub = "Sheet"
		}
		return "/sheets/" + e.SourceID.String(), sub
	default:
		return "", ""
	}
}

func topMatches(best map[uuid.UUID]Match, limit int) []Match {
	if limit <= 0 {
		limit = 20
	}
	out := make([]Match, 0, len(best))
	for _, m := range best {
		out = append(out, m)
	}
	slices.SortFunc(out, func(a, b Match) int {
		if c := cmp.Compare(b.Score, a.Score); c != 0 {
			return c
		}
		return b.SourceUpdated.Compare(a.SourceUpdated)
	})
	if len(out) > limit {
		out = out[:limit]
	}
	return out
}
