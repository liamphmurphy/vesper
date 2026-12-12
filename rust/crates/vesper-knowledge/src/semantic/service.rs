//! Port of `server/internal/semantic/service.go`: the local private
//! float16 vector index, its in-memory cache, the power-aware background
//! indexer, and privacy-enforced search and related-context lookups.
//!
//! Go's `*store.Queries` is the `PgPool` here, `*slog.Logger` is `tracing`,
//! and `context.Context` cancellation is dropping a future: the two
//! background loops ([`Service::run_indexer`], `run_sleep_consolidator`) run
//! until the caller drops them (for example under `tokio::select!` with the
//! shutdown signal).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::Serialize;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_db::models::SemanticEmbedding;

use super::embedder::{Embedder, LocalConceptEmbedder};
use super::f16::{decode_vector, dot_f16, encode_vector, normalize};
use super::fabric::{
    KIND_ANNOTATION, KIND_CALENDAR, KIND_MAIL, KIND_RECORDING, KIND_SHEET, KIND_SPACE,
    entry_visible_to_user,
};
use super::model_manager::{MODEL_ARCTIC_EMBED_XS, MODEL_BGE_SMALL_EN_V15};
use super::pdf_text::extract_library_text;
use super::recall::APPLE_NL_MODEL;
use super::rrf::{
    ChatTurnSlice, Chunk, chunk_chat_transcript, chunk_markdown, clip_snippet, cmp_f64,
    content_hash,
};
use super::store::{self, UpsertEmbedding};
use crate::memory::{Owner, Scope};

pub const KIND_PAGE: &str = "page";
pub const KIND_MEMORY: &str = "memory";
pub const KIND_CHAT: &str = "chat";
pub const KIND_LIBRARY: &str = "library";

/// Filters out weak background cosine noise.
pub const MIN_SEARCH_SIMILARITY: f64 = 0.14;
pub const MIN_RELATED_SIMILARITY: f64 = 0.16;

/// Keeps indexed passages focused (~100-130 tokens) so dense retrieval models
/// don't blur multiple topics or collapse long prose into generic hub vectors.
pub const DEFAULT_CHUNK_CHARS: usize = 500;
pub const DEFAULT_CHUNK_OVERLAP: i64 = 80;
pub const DEFAULT_CHAT_MAX_CHUNKS: usize = 80;
pub const DEFAULT_LIB_MAX_CHUNKS: usize = 48;

/// Library blobs larger than this are not read for indexing.
const MAX_LIBRARY_BLOB_BYTES: i64 = 4 << 20;

/// Reads Library item blobs locally for text/PDF semantic indexing (Go
/// `BlobReader`). `limit` caps how many bytes are read.
pub trait BlobReader: Send + Sync {
    fn read<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>>;
}

impl BlobReader for blob::Store {
    fn read<'a>(
        &'a self,
        bucket: &'a str,
        key: &'a str,
        limit: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
        Box::pin(async move {
            let obj = self.get(bucket, key).await.map_err(AppError::internal)?;
            let mut buf = Vec::new();
            obj.body
                .take(limit)
                .read_to_end(&mut buf)
                .await
                .map_err(AppError::internal)?;
            Ok(buf)
        })
    }
}

/// One semantic match returned by a vector scan.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Match {
    pub kind: String,
    pub id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub snippet: String,
    pub score: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub memory_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audience: String,
    #[serde(rename = "updated_at")]
    pub source_updated: DateTime<Utc>,
}

/// Selects the anchor item whose semantic neighbors are returned.
#[derive(Debug, Clone, Default)]
pub struct RelatedQuery {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// `"page"`, `"chat"`, or any other source kind (or `"space"`).
    pub kind: String,
    pub source_id: Uuid,
    pub include_agent: bool,
    pub limit: i32,
}

/// One semantically related Knowledge page, Memory, Chat, or other source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RelatedItem {
    pub kind: String,
    pub id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    pub snippet: String,
    pub href: String,
    pub score: f64,
    pub updated_at: DateTime<Utc>,
}

/// Reports what one indexing pass did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub embedded: usize,
    pub skipped: usize,
    pub removed: usize,
}

/// Summarizes the local semantic search engine for the UI/diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub model: String,
    pub dim: usize,
    pub throttled: bool,
    pub docs: HashMap<String, usize>,
    pub chunks: HashMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ChunkKey {
    pub kind: String,
    pub id: Uuid,
    pub chunk: i32,
}

pub(crate) type Entry = Arc<SemanticEmbedding>;

/// Immutable `Arc`-backed snapshot of a workspace's cached embedding entries.
/// Cloning is O(1) and safe to move into `tokio::task::spawn_blocking`.
#[derive(Debug, Clone, Default)]
pub(crate) struct EntrySnapshot(Arc<Vec<Entry>>);

impl EntrySnapshot {
    pub(crate) fn new(entries: Vec<Entry>) -> Self {
        Self(Arc::new(entries))
    }

    #[cfg(test)]
    pub(crate) fn as_arc(&self) -> &Arc<Vec<Entry>> {
        &self.0
    }
}

impl std::ops::Deref for EntrySnapshot {
    type Target = [Entry];

    fn deref(&self) -> &Self::Target {
        self.0.as_slice()
    }
}

impl<'a> IntoIterator for &'a EntrySnapshot {
    type Item = &'a Entry;
    type IntoIter = std::slice::Iter<'a, Entry>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[derive(Default)]
struct WsCache {
    loaded: bool,
    entries: HashMap<ChunkKey, Entry>,
    snapshot: Option<EntrySnapshot>,
    idf: Option<Arc<super::recall::CorpusIdf>>,
    idf_dirty_ops: usize,
}

impl WsCache {
    fn mark_idf_dirty(&mut self) {
        self.idf_dirty_ops += 1;
        let should_invalidate = match &self.idf {
            None => true,
            Some(idf) => {
                let doc_count = idf.doc_count();
                doc_count < 32 || self.idf_dirty_ops >= (doc_count / 20).max(1)
            }
        };
        if should_invalidate {
            self.idf = None;
            self.idf_dirty_ops = 0;
        }
    }
}

/// A chunk waiting for its embedding.
pub(crate) struct PendingChunk {
    pub params: UpsertEmbedding,
    pub text: String,
}

/// Local private float16 embeddings, an in-memory vector cache, hybrid search
/// queries, related-context lookups, and power-aware background indexing.
pub struct Service {
    pub(crate) pool: PgPool,
    pub(crate) embedder: Arc<dyn Embedder>,
    blobs: Option<Arc<dyn BlobReader>>,
    blob_bucket: String,
    throttled: AtomicBool,
    caches: RwLock<HashMap<Uuid, WsCache>>,
    load_locks: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    query_vectors: Mutex<QueryVectorCache>,
}

/// An embedded search query: the normalized vector and the model that made it.
type QueryVector = Option<(Vec<f32>, String)>;

/// How many recent query embeddings [`Service::embed_query`] keeps. One ⌘K
/// keystroke searches up to nine kinds with the same text, and a person
/// flipping type chips or backspacing repeats recent texts, so a small
/// window catches nearly all repeats.
const QUERY_VECTOR_CACHE_LEN: usize = 64;

/// Recent query embeddings keyed by embedder generation and text. Each slot
/// is a `OnceCell`, so concurrent searches for the same text share a single
/// embed instead of racing to compute it; a failed embed leaves the cell
/// empty for the next caller to retry.
#[derive(Default)]
struct QueryVectorCache {
    cells: HashMap<(u64, String), Arc<tokio::sync::OnceCell<QueryVector>>>,
    order: VecDeque<(u64, String)>,
}

impl QueryVectorCache {
    fn cell(&mut self, generation: u64, text: &str) -> Arc<tokio::sync::OnceCell<QueryVector>> {
        let key = (generation, text.to_owned());
        if let Some(cell) = self.cells.get(&key) {
            return cell.clone();
        }
        while self.order.len() >= QUERY_VECTOR_CACHE_LEN {
            if let Some(old) = self.order.pop_front() {
                self.cells.remove(&old);
            }
        }
        let cell = Arc::new(tokio::sync::OnceCell::new());
        self.cells.insert(key.clone(), cell.clone());
        self.order.push_back(key);
        cell
    }
}

/// Mutable state of one [`Service::index_workspace`] pass.
pub(crate) struct IndexPass {
    pub ws: Uuid,
    pub model: String,
    max_embeds: usize,
    existing_hash: HashMap<ChunkKey, String>,
    existing_max_chunk: HashMap<(String, Uuid), i32>,
    pub queue: Vec<PendingChunk>,
    pub stats: IndexStats,
}

/// The source-row facts a queued chunk carries into `semantic_embeddings`.
pub(crate) struct DocMeta<'a> {
    pub kind: &'a str,
    pub id: Uuid,
    pub owner: Option<Uuid>,
    pub audience: &'a str,
    pub space_id: Option<Uuid>,
    pub title: &'a str,
    pub path: &'a str,
    pub updated: DateTime<Utc>,
}

impl IndexPass {
    pub fn budget_hit(&self) -> bool {
        self.max_embeds > 0 && self.queue.len() >= self.max_embeds
    }

    /// Whether `chunk` of the source is already embedded with this hash.
    fn is_current(&self, kind: &str, id: Uuid, chunk: i32, hash: &str) -> bool {
        self.existing_hash
            .get(&ChunkKey {
                kind: kind.to_owned(),
                id,
                chunk,
            })
            .is_some_and(|h| h == hash)
    }

    /// Drops now-surplus trailing chunks of a source that shrank, then queues
    /// every chunk whose content hash changed (Go's per-source loops and
    /// `enqueueChunks`).
    pub async fn enqueue_chunks(&mut self, svc: &Service, meta: &DocMeta<'_>, chunks: &[Chunk]) {
        let prev = self
            .existing_max_chunk
            .get(&(meta.kind.to_owned(), meta.id))
            .copied()
            .unwrap_or(0);
        if (chunks.len() as i32) < prev {
            // Best effort: a stale tail only costs a later cleanup.
            let _ = store::delete_semantic_embeddings_from_chunk(
                &svc.pool,
                self.ws,
                meta.kind,
                meta.id,
                chunks.len() as i32,
            )
            .await;
            svc.cache_delete_from(self.ws, meta.kind, meta.id, chunks.len() as i32);
        }
        for ch in chunks {
            let hash = content_hash(&self.model, &ch.text);
            if self.is_current(meta.kind, meta.id, ch.index as i32, &hash) {
                self.stats.skipped += 1;
                continue;
            }
            if self.budget_hit() {
                break;
            }
            self.queue.push(PendingChunk {
                text: ch.text.clone(),
                params: UpsertEmbedding {
                    workspace_id: self.ws,
                    source_kind: meta.kind.to_owned(),
                    source_id: meta.id,
                    chunk_index: ch.index as i32,
                    owner_user_id: meta.owner,
                    audience: meta.audience.to_owned(),
                    persona_id: None,
                    space_id: meta.space_id,
                    memory_type: String::new(),
                    title: meta.title.to_owned(),
                    path: meta.path.to_owned(),
                    snippet: ch.snippet.clone(),
                    content_hash: hash,
                    model: self.model.clone(),
                    dim: 0,
                    vector_f16: Vec::new(),
                    source_updated: meta.updated,
                },
            });
        }
    }
}

impl Service {
    /// Builds a local semantic search service. When `embedder` is `None`,
    /// [`LocalConceptEmbedder`] is used.
    pub fn new(pool: PgPool, embedder: Option<Arc<dyn Embedder>>) -> Self {
        Self {
            pool,
            embedder: embedder.unwrap_or_else(|| Arc::new(LocalConceptEmbedder)),
            blobs: None,
            blob_bucket: String::new(),
            throttled: AtomicBool::new(false),
            caches: RwLock::new(HashMap::new()),
            load_locks: Mutex::new(HashMap::new()),
            query_vectors: Mutex::new(QueryVectorCache::default()),
        }
    }

    /// Lets the indexer read Library item blobs from `bucket`.
    #[must_use]
    pub fn with_blobs(mut self, blobs: Arc<dyn BlobReader>, bucket: impl Into<String>) -> Self {
        self.blobs = Some(blobs);
        self.blob_bucket = bucket.into();
        self
    }

    /// Releases any underlying local embedder process.
    pub async fn close(&self) -> Result<(), AppError> {
        self.embedder.close().await
    }

    /// Slows background indexing while on battery, Low Power Mode, or thermal
    /// pressure.
    pub fn set_throttled(&self, v: bool) {
        self.throttled.store(v, Ordering::SeqCst);
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled.load(Ordering::SeqCst)
    }

    /// Returns indexed counts and embedder configuration for one workspace.
    pub async fn status(&self, ws: Uuid) -> Result<Status, AppError> {
        let rows = store::count_semantic_embeddings(&self.pool, ws).await?;
        let mut st = Status {
            model: self.embedder.model(),
            dim: self.embedder.dim(),
            throttled: self.is_throttled(),
            docs: HashMap::new(),
            chunks: HashMap::new(),
        };
        for r in rows {
            st.docs
                .insert(r.source_kind.clone(), r.docs.max(0) as usize);
            st.chunks.insert(r.source_kind, r.chunks.max(0) as usize);
        }
        Ok(st)
    }

    fn caches_read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<Uuid, WsCache>> {
        match self.caches.read() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn caches_write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<Uuid, WsCache>> {
        match self.caches.write() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn ws_load_lock(&self, ws: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        let mut g = match self.load_locks.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        g.entry(ws)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Hydrates a workspace's float16 vectors from Postgres into RAM on first
    /// use and returns an O(1) `Arc`-backed snapshot of them. Concurrent
    /// cold-cache callers for the same workspace share a single DB read.
    pub(crate) async fn ensure_loaded(&self, ws: Uuid) -> Result<EntrySnapshot, AppError> {
        // Fast path: cache is loaded and has a current snapshot.
        {
            let g = self.caches_read();
            if let Some(snap) = g
                .get(&ws)
                .filter(|c| c.loaded)
                .and_then(|c| c.snapshot.clone())
            {
                return Ok(snap);
            }
        }
        // Cache may already be loaded with a stale/cleared snapshot after a
        // mutation; rebuild the snapshot in memory without touching Postgres.
        {
            let mut g = self.caches_write();
            if let Some(c) = g.get_mut(&ws).filter(|c| c.loaded) {
                if let Some(snap) = &c.snapshot {
                    return Ok(snap.clone());
                }
                let snap = EntrySnapshot::new(c.entries.values().cloned().collect());
                c.snapshot = Some(snap.clone());
                return Ok(snap);
            }
        }

        // Singleflight cold-cache hydration per workspace.
        let load_lock = self.ws_load_lock(ws);
        let _load_guard = load_lock.lock().await;

        // Re-check after acquiring the per-workspace lock.
        {
            let mut g = self.caches_write();
            if let Some(c) = g.get_mut(&ws).filter(|c| c.loaded) {
                if let Some(snap) = &c.snapshot {
                    return Ok(snap.clone());
                }
                let snap = EntrySnapshot::new(c.entries.values().cloned().collect());
                c.snapshot = Some(snap.clone());
                return Ok(snap);
            }
        }

        let rows = store::list_semantic_embeddings(&self.pool, ws).await?;
        let rows: Vec<Entry> = rows.into_iter().map(Arc::new).collect();
        let entries: HashMap<ChunkKey, Entry> = rows
            .iter()
            .map(|r| {
                (
                    ChunkKey {
                        kind: r.source_kind.clone(),
                        id: r.source_id,
                        chunk: r.chunk_index,
                    },
                    r.clone(),
                )
            })
            .collect();
        let snap = EntrySnapshot::new(rows);
        self.caches_write().insert(
            ws,
            WsCache {
                loaded: true,
                entries,
                snapshot: Some(snap.clone()),
                idf: None,
                idf_dirty_ops: 0,
            },
        );
        Ok(snap)
    }

    fn cache_set(&self, ws: Uuid, row: SemanticEmbedding) {
        let mut g = self.caches_write();
        let Some(c) = g.get_mut(&ws).filter(|c| c.loaded) else {
            return;
        };
        c.entries.insert(
            ChunkKey {
                kind: row.source_kind.clone(),
                id: row.source_id,
                chunk: row.chunk_index,
            },
            Arc::new(row),
        );
        c.snapshot = None;
        c.mark_idf_dirty();
    }

    pub(crate) fn cache_delete_from(&self, ws: Uuid, kind: &str, id: Uuid, from_chunk: i32) {
        let mut g = self.caches_write();
        let Some(c) = g.get_mut(&ws).filter(|c| c.loaded) else {
            return;
        };
        let before = c.entries.len();
        c.entries
            .retain(|k, _| !(k.kind == kind && k.id == id && k.chunk >= from_chunk));
        if c.entries.len() != before {
            c.snapshot = None;
            c.mark_idf_dirty();
        }
    }

    fn invalidate_cache(&self, ws: Uuid) {
        self.caches_write().remove(&ws);
    }

    /// The cached corpus IDF of a workspace, if one is loaded and current.
    pub(crate) fn cached_idf(&self, ws: Uuid) -> Option<Arc<super::recall::CorpusIdf>> {
        self.caches_read().get(&ws).and_then(|c| c.idf.clone())
    }

    pub(crate) fn store_idf(&self, ws: Uuid, idf: Arc<super::recall::CorpusIdf>) {
        if let Some(c) = self.caches_write().get_mut(&ws).filter(|c| c.loaded) {
            c.idf = Some(idf);
            c.idf_dirty_ops = 0;
        }
    }

    // -------------------------------------------------------------------------
    // Background Power-Aware Indexer
    // -------------------------------------------------------------------------

    /// Incrementally embeds Knowledge pages, Memories, and non-temporary Chats
    /// (and every other fabric source) across every workspace, forever.
    /// Respects power throttling (Low Power Mode / battery).
    pub async fn run_indexer(&self) {
        // Small startup delay so app boot and migrations settle first.
        tokio::time::sleep(Duration::from_secs(3)).await;
        loop {
            let mut batch_limit = 48usize;
            let mut interval = Duration::from_secs(25);
            let throttled = self.is_throttled();
            if throttled {
                batch_limit = 6;
                interval = Duration::from_secs(3 * 60);
            }
            match self.index_all_workspaces(batch_limit).await {
                Err(err) => tracing::warn!(%err, "semantic indexer pass failed"),
                Ok(embedded) if !throttled && embedded >= batch_limit => {
                    // Still catching up (initial index or a new embedder
                    // model); pace quickly on AC power without monopolizing
                    // the CPU.
                    interval = Duration::from_secs(2);
                }
                Ok(_) => {}
            }
            tokio::time::sleep(interval).await;
        }
    }

    async fn index_all_workspaces(&self, max_embeds: usize) -> Result<usize, AppError> {
        let ids = store::list_workspace_ids_for_semantic(&self.pool).await?;
        let mut remaining = max_embeds;
        let mut total = 0usize;
        for ws in ids {
            if remaining == 0 {
                break;
            }
            let stats = self.index_workspace(ws, remaining).await?;
            total += stats.embedded;
            remaining = remaining.saturating_sub(stats.embedded);
        }
        Ok(total)
    }

    /// The active embedder and its swap generation (0 when not swappable).
    pub(crate) fn active_embedder(&self) -> (Arc<dyn Embedder>, u64) {
        match self.embedder.as_swappable() {
            Some(sw) => sw.current_embedder(),
            None => (self.embedder.clone(), 0),
        }
    }

    /// Incrementally indexes changed/missing Knowledge pages, Memories,
    /// non-temporary Chats, Library items, and the other Context Fabric
    /// sources for a single workspace. `max_embeds == 0` means unlimited.
    pub async fn index_workspace(
        &self,
        ws: Uuid,
        max_embeds: usize,
    ) -> Result<IndexStats, AppError> {
        let existing_rows = self.ensure_loaded(ws).await?;
        let mut existing_hash: HashMap<ChunkKey, String> =
            HashMap::with_capacity(existing_rows.len());
        let mut existing_max_chunk: HashMap<(String, Uuid), i32> = HashMap::new();
        for r in &existing_rows {
            existing_hash.insert(
                ChunkKey {
                    kind: r.source_kind.clone(),
                    id: r.source_id,
                    chunk: r.chunk_index,
                },
                r.content_hash.clone(),
            );
            let slot = existing_max_chunk
                .entry((r.source_kind.clone(), r.source_id))
                .or_insert(0);
            if r.chunk_index + 1 > *slot {
                *slot = r.chunk_index + 1;
            }
        }

        let (emb, emb_gen) = self.active_embedder();
        let model = emb.model();
        let mut pass = IndexPass {
            ws,
            model: model.clone(),
            max_embeds,
            existing_hash,
            existing_max_chunk,
            queue: Vec::new(),
            stats: IndexStats::default(),
        };

        // 1. Published Knowledge pages (chunked by heading/section).
        for p in store::list_semantic_source_pages(&self.pool, ws).await? {
            let chunks = chunk_markdown(
                &p.title,
                &p.body_md,
                DEFAULT_CHUNK_CHARS,
                DEFAULT_CHUNK_OVERLAP,
            );
            let meta = DocMeta {
                kind: KIND_PAGE,
                id: p.id,
                owner: p.owner_user_id,
                audience: &p.audience,
                space_id: None,
                title: &p.title,
                path: &p.path,
                updated: p.updated_at,
            };
            pass.enqueue_chunks(self, &meta, &chunks).await;
        }

        // 2. Live Memories.
        if !pass.budget_hit() {
            for m in store::list_semantic_source_memories(&self.pool, ws).await? {
                let mut parts: Vec<String> = Vec::new();
                if !m.title.is_empty() {
                    parts.push(m.title.clone());
                }
                if !m.summary.is_empty() {
                    parts.push(m.summary.clone());
                }
                if !m.body.is_empty() {
                    parts.push(m.body.clone());
                }
                if !m.tags.is_empty() {
                    parts.push(format!("tags: {}", m.tags.join(" ")));
                }
                let full = parts.join("\n").trim().to_owned();
                if full.is_empty() {
                    continue;
                }
                let hash = content_hash(&model, &full);
                if pass.is_current(KIND_MEMORY, m.id, 0, &hash) {
                    pass.stats.skipped += 1;
                    continue;
                }
                if pass.budget_hit() {
                    break;
                }
                let snippet = if m.summary.is_empty() {
                    clip_snippet(&m.body, 220)
                } else {
                    m.summary.clone()
                };
                pass.queue.push(PendingChunk {
                    text: full,
                    params: UpsertEmbedding {
                        workspace_id: ws,
                        source_kind: KIND_MEMORY.to_owned(),
                        source_id: m.id,
                        chunk_index: 0,
                        owner_user_id: Some(m.user_id),
                        audience: String::new(),
                        persona_id: m.persona_id,
                        space_id: m.space_id,
                        memory_type: m.r#type.clone(),
                        title: m.title.clone(),
                        path: String::new(),
                        snippet,
                        content_hash: hash,
                        model: model.clone(),
                        dim: 0,
                        vector_f16: Vec::new(),
                        source_updated: m.updated_at,
                    },
                });
            }
        }

        // 3. Active non-temporary Chats (full multi-turn chunked transcripts).
        if !pass.budget_hit() {
            let chats = store::list_semantic_source_chats(&self.pool, ws).await?;
            let mut msgs_by_chat: HashMap<Uuid, Vec<ChatTurnSlice>> = HashMap::new();
            // A failed transcript read falls back to each chat's recent text.
            if let Ok(rows) = store::list_semantic_source_chat_messages(&self.pool, ws).await {
                for m in rows {
                    msgs_by_chat
                        .entry(m.session_id)
                        .or_default()
                        .push(ChatTurnSlice {
                            seq: m.seq,
                            role: m.role,
                            body: m.body_md,
                        });
                }
            }
            for c in &chats {
                let turns = msgs_by_chat.get(&c.id).map(Vec::as_slice).unwrap_or(&[]);
                let mut chunks = chunk_chat_transcript(
                    &c.title,
                    turns,
                    DEFAULT_CHUNK_CHARS,
                    DEFAULT_CHUNK_OVERLAP,
                    DEFAULT_CHAT_MAX_CHUNKS,
                );
                if chunks.is_empty() {
                    let full = format!("{}\n{}", c.title, c.recent_text).trim().to_owned();
                    if full.is_empty() {
                        continue;
                    }
                    let mut snippet = clip_snippet(&c.recent_text, 220);
                    if snippet.is_empty() {
                        snippet = clip_snippet(&c.title, 220);
                    }
                    chunks = vec![Chunk {
                        index: 0,
                        text: full,
                        snippet,
                    }];
                }
                let meta = DocMeta {
                    kind: KIND_CHAT,
                    id: c.id,
                    owner: Some(c.created_by),
                    audience: "",
                    space_id: c.space_id,
                    title: &c.title,
                    path: "",
                    updated: c.source_updated,
                };
                pass.enqueue_chunks(self, &meta, &chunks).await;
            }
        }

        // 4. Text-bearing Library items (PDFs, documents, files, links, diagrams).
        if !pass.budget_hit() {
            for item in store::list_semantic_source_library_items(&self.pool, ws).await? {
                let mut body = String::new();
                if let Some(blobs) = &self.blobs
                    && !self.blob_bucket.is_empty()
                    && !item.blob_key.is_empty()
                    && item.size_bytes > 0
                    && item.size_bytes <= MAX_LIBRARY_BLOB_BYTES
                    && let Ok(raw) = blobs
                        .read(
                            &self.blob_bucket,
                            &item.blob_key,
                            MAX_LIBRARY_BLOB_BYTES as u64,
                        )
                        .await
                {
                    body = extract_library_text(&item.content_type, &item.filename, &raw);
                }
                let mut title = item.title.trim().to_owned();
                if title.is_empty() {
                    title = item.filename.trim().to_owned();
                }
                let mut chunks =
                    chunk_markdown(&title, &body, DEFAULT_CHUNK_CHARS, DEFAULT_CHUNK_OVERLAP);
                chunks.truncate(DEFAULT_LIB_MAX_CHUNKS);
                if chunks.is_empty() {
                    let fallback = format!("{title} {}", item.filename).trim().to_owned();
                    if fallback.is_empty() {
                        continue;
                    }
                    chunks = vec![Chunk {
                        index: 0,
                        snippet: clip_snippet(&fallback, 220),
                        text: fallback,
                    }];
                }
                let meta = DocMeta {
                    kind: KIND_LIBRARY,
                    id: item.id,
                    owner: Some(item.user_id),
                    audience: "",
                    space_id: None,
                    title: &title,
                    path: &item.filename,
                    updated: item.created_at,
                };
                pass.enqueue_chunks(self, &meta, &chunks).await;
            }
        }

        // 5-9. Universal Context Fabric: Recordings, Mail, Calendar, Reader
        // Annotations, and Sheets.
        if !pass.budget_hit() {
            self.index_fabric_sources(&mut pass).await?;
        }

        // Embed in small batches (16 texts per call) so memory & CPU stay flat.
        const SUB_BATCH: usize = 16;
        let queue = std::mem::take(&mut pass.queue);
        let mut start = 0usize;
        while start < queue.len() {
            if self.active_embedder().1 != emb_gen {
                // The embedder was upgraded mid-pass; stop here so the next
                // catch-up pass re-indexes cleanly under the new model
                // without mixing hashes.
                break;
            }
            let end = (start + SUB_BATCH).min(queue.len());
            let texts: Vec<String> = queue[start..end].iter().map(|q| q.text.clone()).collect();
            let vecs = emb.embed(&texts).await?;
            let actual_model = emb.model();
            for (i, item) in queue[start..end].iter().enumerate() {
                let Some(vec) = vecs.get(i).filter(|v| !v.is_empty()) else {
                    continue;
                };
                let mut p = item.params.clone();
                if actual_model != p.model {
                    p.model.clone_from(&actual_model);
                    p.content_hash = content_hash(&actual_model, &item.text);
                }
                p.dim = vec.len() as i32;
                p.vector_f16 = encode_vector(vec);
                store::upsert_semantic_embedding(&self.pool, &p).await?;
                self.cache_set(
                    ws,
                    SemanticEmbedding {
                        workspace_id: p.workspace_id,
                        source_kind: p.source_kind,
                        source_id: p.source_id,
                        chunk_index: p.chunk_index,
                        owner_user_id: p.owner_user_id,
                        audience: p.audience,
                        persona_id: p.persona_id,
                        space_id: p.space_id,
                        memory_type: p.memory_type,
                        title: p.title,
                        path: p.path,
                        snippet: p.snippet,
                        content_hash: p.content_hash,
                        model: p.model,
                        dim: p.dim,
                        vector_f16: p.vector_f16,
                        source_updated: p.source_updated,
                        updated_at: Utc::now(),
                    },
                );
                pass.stats.embedded += 1;
            }
            start = end;
        }

        // Clean up embeddings whose source was deleted, archived, retired, or
        // turned temporary.
        if store::delete_orphan_semantic_embeddings(&self.pool, ws)
            .await
            .is_ok()
            && (pass.stats.embedded > 0 || !existing_rows.is_empty())
        {
            // Refresh the cache: orphan deletion may have dropped rows.
            self.invalidate_cache(ws);
            let _ = self.ensure_loaded(ws).await;
        }

        Ok(pass.stats)
    }

    // -------------------------------------------------------------------------
    // Privacy-Enforced Semantic Vector Search
    // -------------------------------------------------------------------------

    /// Embeds a search query with the active embedder (asymmetrically when it
    /// supports that). `None` for blank text or an empty vector. Recent
    /// queries are cached per embedder generation, and concurrent callers
    /// with the same text share one embed.
    pub(crate) async fn embed_query(&self, text: &str) -> Result<QueryVector, AppError> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let (emb, generation) = self.active_embedder();
        let cell = {
            let mut cache = match self.query_vectors.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            cache.cell(generation, text)
        };
        let vector = cell
            .get_or_try_init(|| Self::embed_query_uncached(emb, text))
            .await?;
        Ok(vector.clone())
    }

    async fn embed_query_uncached(
        emb: Arc<dyn Embedder>,
        text: &str,
    ) -> Result<QueryVector, AppError> {
        let vec = if let Some(fut) = emb.embed_query(text) {
            fut.await?
        } else {
            let texts = [text.to_owned()];
            let mut vecs = emb.embed(&texts).await?;
            if vecs.is_empty() {
                return Ok(None);
            }
            vecs.swap_remove(0)
        };
        if vec.is_empty() {
            return Ok(None);
        }
        Ok(Some((normalize(&vec), emb.model())))
    }

    /// Runs cosine similarity search over indexed Knowledge page chunks,
    /// deduplicating by page (keeping the highest-scoring chunk) and strictly
    /// enforcing audience / private owner visibility.
    pub async fn search_pages(
        &self,
        ws: Uuid,
        viewer: Option<Uuid>,
        include_agent: bool,
        _space: Option<Uuid>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Match>, AppError> {
        self.search_kind(ws, KIND_PAGE, query, limit, |e| {
            page_visible(e, viewer, include_agent)
        })
        .await
    }

    /// Runs cosine similarity search over indexed Memories respecting the
    /// exact same Owner / Scope / Space / Type rules as the SQL memory search.
    pub async fn search_memories(
        &self,
        owner: &Owner,
        mem_type: &str,
        only_space: Option<Uuid>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Match>, AppError> {
        self.search_kind(owner.workspace_id, KIND_MEMORY, query, limit, |e| {
            memory_visible(e, owner, mem_type, only_space)
        })
        .await
    }

    /// Runs cosine similarity search over indexed non-temporary Chats owned
    /// by `user`.
    pub async fn search_chats(
        &self,
        ws: Uuid,
        user: Uuid,
        _space: Option<Uuid>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Match>, AppError> {
        self.search_kind(ws, KIND_CHAT, query, limit, |e| {
            e.owner_user_id == Some(user)
        })
        .await
    }

    /// Runs cosine similarity search over indexed Library files & PDFs owned
    /// by `user`.
    pub async fn search_library(
        &self,
        ws: Uuid,
        user: Uuid,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Match>, AppError> {
        self.search_kind(ws, KIND_LIBRARY, query, limit, |e| {
            e.owner_user_id == Some(user)
        })
        .await
    }

    /// Shared body of the four per-kind searches (Go repeats it per kind).
    async fn search_kind(
        &self,
        ws: Uuid,
        kind: &str,
        query: &str,
        limit: usize,
        visible: impl Fn(&SemanticEmbedding) -> bool,
    ) -> Result<Vec<Match>, AppError> {
        let Some((q_vec, model)) = self.embed_query(query).await? else {
            return Ok(Vec::new());
        };
        let entries = self.ensure_loaded(ws).await?;
        let min_sim = min_search_similarity(&model);
        let mut best: HashMap<Uuid, Match> = HashMap::new();
        for e in &entries {
            if e.source_kind != kind || e.model != model || e.dim as usize != q_vec.len() {
                continue;
            }
            if !visible(e) {
                continue;
            }
            let score = f64::from(dot_f16(&q_vec, &e.vector_f16));
            if score < min_sim {
                continue;
            }
            if best.get(&e.source_id).is_none_or(|cur| score > cur.score) {
                best.insert(
                    e.source_id,
                    Match {
                        kind: kind.to_owned(),
                        id: e.source_id,
                        title: e.title.clone(),
                        path: if kind == KIND_PAGE || kind == KIND_LIBRARY {
                            e.path.clone()
                        } else {
                            String::new()
                        },
                        snippet: e.snippet.clone(),
                        score,
                        memory_type: if kind == KIND_MEMORY {
                            e.memory_type.clone()
                        } else {
                            String::new()
                        },
                        audience: if kind == KIND_PAGE {
                            e.audience.clone()
                        } else {
                            String::new()
                        },
                        source_updated: e.source_updated,
                    },
                );
            }
        }
        Ok(top_matches(best.into_values().collect(), limit))
    }

    /// A snapshot of the workspace's loaded semantic vector cache for
    /// read-only analysis (Living Memory contradiction & synthesis passes).
    pub async fn workspace_entries(&self, ws: Uuid) -> Result<Vec<SemanticEmbedding>, AppError> {
        Ok(self
            .ensure_loaded(ws)
            .await?
            .iter()
            .map(|e| (**e).clone())
            .collect())
    }

    /// Finds semantically related Knowledge pages, Memories, Chats, Library
    /// items (and the rest of the fabric) for a given anchor, excluding the
    /// source item itself and enforcing strict user/audience visibility.
    pub async fn related(&self, mut q: RelatedQuery) -> Result<Vec<RelatedItem>, AppError> {
        if q.limit <= 0 || q.limit > 30 {
            q.limit = 10;
        }
        let mut entries = self.ensure_loaded(q.workspace_id).await?;

        // Build the anchor vector by averaging the source item's indexed
        // chunks (or the Space centroid / an on-demand index).
        let model = self.embedder.model();
        let (mut anchor_vec, mut chunk_count): (Vec<f32>, usize);
        if q.kind == KIND_SPACE {
            (anchor_vec, chunk_count) = self
                .build_space_anchor_vector(q.workspace_id, q.user_id, q.source_id, &model, &entries)
                .await;
        } else {
            (anchor_vec, chunk_count) = sum_anchor(&entries, &q, &model);
            if chunk_count == 0 {
                // On-demand fallback: run a targeted incremental pass to pick
                // up fresh sources.
                if self.index_workspace(q.workspace_id, 32).await.is_ok() {
                    entries = self.ensure_loaded(q.workspace_id).await.unwrap_or_default();
                    (anchor_vec, chunk_count) = sum_anchor(&entries, &q, &model);
                }
            }
        }
        if chunk_count == 0 || anchor_vec.is_empty() {
            return Ok(Vec::new());
        }
        let anchor_vec = normalize(&anchor_vec);

        let mem_owner = Owner {
            workspace_id: q.workspace_id,
            user_id: q.user_id,
            persona_id: None,
            scope: Scope::All,
            space_id: None,
        };

        let min_rel_sim = min_related_similarity(&model);
        let mut best: HashMap<(String, Uuid), RelatedItem> = HashMap::new();
        for e in &entries {
            if e.model != model || e.dim as usize != anchor_vec.len() {
                continue;
            }
            if e.source_kind == q.kind && e.source_id == q.source_id {
                continue;
            }
            if q.kind == KIND_SPACE && e.space_id == Some(q.source_id) {
                // Skip items already directly inside the anchor Space so we
                // surface external cross-app context.
                continue;
            }
            if !entry_visible_to_user(e, q.user_id, Some(q.user_id), q.include_agent, &mem_owner) {
                continue;
            }
            let score = f64::from(dot_f16(&anchor_vec, &e.vector_f16));
            if score < min_rel_sim {
                continue;
            }
            let key = (e.source_kind.clone(), e.source_id);
            if best.get(&key).is_none_or(|cur| score > cur.score) {
                let (href, subtitle) = related_href_and_subtitle(e);
                best.insert(
                    key,
                    RelatedItem {
                        kind: e.source_kind.clone(),
                        id: e.source_id,
                        title: e.title.clone(),
                        subtitle,
                        snippet: e.snippet.clone(),
                        href,
                        score,
                        updated_at: e.source_updated,
                    },
                );
            }
        }

        let mut out: Vec<RelatedItem> = best.into_values().collect();
        out.sort_by(|a, b| {
            cmp_f64(b.score, a.score)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        out.truncate(q.limit as usize);
        Ok(out)
    }
}

/// Sums the normalized-chunk vectors of the anchor item (Go's inline loops in
/// `Related`).
fn sum_anchor(entries: &[Entry], q: &RelatedQuery, model: &str) -> (Vec<f32>, usize) {
    let mut anchor: Vec<f32> = Vec::new();
    let mut count = 0usize;
    for e in entries {
        if e.source_kind == q.kind && e.source_id == q.source_id && e.model == model {
            let v = decode_vector(&e.vector_f16);
            if anchor.is_empty() {
                anchor = vec![0.0; v.len()];
            }
            if v.len() == anchor.len() {
                for (a, x) in anchor.iter_mut().zip(&v) {
                    *a += x;
                }
                count += 1;
            }
        }
    }
    (anchor, count)
}

/// Whether a Knowledge page chunk is visible to `viewer`.
pub(crate) fn page_visible(
    e: &SemanticEmbedding,
    viewer: Option<Uuid>,
    include_agent: bool,
) -> bool {
    match e.audience.as_str() {
        "shared" => true,
        "agent" => include_agent,
        "private" => viewer.is_some() && e.owner_user_id.is_some() && e.owner_user_id == viewer,
        _ => false,
    }
}

/// Whether a Memory chunk is visible under `o`'s scope, space and type rules.
pub(crate) fn memory_visible(
    e: &SemanticEmbedding,
    o: &Owner,
    mem_type: &str,
    only_space: Option<Uuid>,
) -> bool {
    if e.owner_user_id != Some(o.user_id) {
        return false;
    }
    match o.scope {
        Scope::All => {} // All of this user's memories.
        Scope::Personas => {
            if e.persona_id.is_none() {
                return false;
            }
        }
        Scope::Run => {
            let is_person_work =
                e.persona_id.is_none() && (e.memory_type == "project" || e.memory_type == "work");
            let is_own_persona =
                o.persona_id.is_some() && e.persona_id.is_some() && e.persona_id == o.persona_id;
            if !is_person_work && !is_own_persona {
                return false;
            }
        }
        Scope::Chat => {
            if e.persona_id.is_some() && (o.persona_id.is_none() || e.persona_id != o.persona_id) {
                return false;
            }
        }
        Scope::Own => {
            if e.persona_id != o.persona_id {
                return false;
            }
        }
    }
    if o.scope != Scope::All
        && let Some(sp) = e.space_id
        && o.space_id != Some(sp)
    {
        return false;
    }
    if let Some(only) = only_space
        && e.space_id != Some(only)
    {
        return false;
    }
    mem_type.is_empty() || e.memory_type == mem_type
}

pub(crate) fn min_search_similarity(model: &str) -> f64 {
    match model {
        MODEL_BGE_SMALL_EN_V15 => 0.54,
        MODEL_ARCTIC_EMBED_XS => 0.56,
        APPLE_NL_MODEL => 0.38,
        _ => MIN_SEARCH_SIMILARITY,
    }
}

pub(crate) fn min_related_similarity(model: &str) -> f64 {
    match model {
        MODEL_BGE_SMALL_EN_V15 => 0.56,
        MODEL_ARCTIC_EMBED_XS => 0.58,
        APPLE_NL_MODEL => 0.45,
        _ => MIN_RELATED_SIMILARITY,
    }
}

/// The deep link and subtitle of a related entry.
pub(crate) fn related_href_and_subtitle(e: &SemanticEmbedding) -> (String, String) {
    let id = e.source_id;
    let or = |p: &str, fallback: &str| {
        if p.is_empty() {
            fallback.to_owned()
        } else {
            p.to_owned()
        }
    };
    match e.source_kind.as_str() {
        KIND_PAGE => (format!("/knowledge/{id}"), e.path.clone()),
        KIND_MEMORY => (
            format!("/settings/memory?focus={id}"),
            e.memory_type.clone(),
        ),
        KIND_CHAT => (format!("/chat/{id}"), "Chat".to_owned()),
        KIND_LIBRARY => (format!("/library?item={id}"), or(&e.path, "Library")),
        KIND_RECORDING => (format!("/recorder?id={id}"), or(&e.path, "Recording")),
        KIND_MAIL => (format!("/mail?log={id}"), or(&e.path, "Mail")),
        KIND_CALENDAR => (format!("/calendar?event={id}"), or(&e.path, "Calendar")),
        KIND_ANNOTATION => (
            format!("/library?annotation={id}"),
            or(&e.path, "Highlight"),
        ),
        KIND_SHEET => (format!("/sheets/{id}"), or(&e.path, "Sheet")),
        _ => (String::new(), String::new()),
    }
}

/// Sorts by score then recency and keeps `limit` (default 20).
pub(crate) fn top_matches(mut out: Vec<Match>, limit: usize) -> Vec<Match> {
    let limit = if limit == 0 { 20 } else { limit };
    out.sort_by(|a, b| {
        cmp_f64(b.score, a.score)
            .then_with(|| b.source_updated.cmp(&a.source_updated))
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::recall::build_corpus_idf;
    use crate::semantic::test_support::setup;

    fn dummy_embedding(
        ws: Uuid,
        kind: &str,
        id: Uuid,
        chunk: i32,
        title: &str,
    ) -> SemanticEmbedding {
        SemanticEmbedding {
            workspace_id: ws,
            source_kind: kind.to_owned(),
            source_id: id,
            chunk_index: chunk,
            owner_user_id: None,
            audience: "shared".to_owned(),
            persona_id: None,
            space_id: None,
            memory_type: String::new(),
            title: title.to_owned(),
            path: String::new(),
            snippet: "sample snippet".to_owned(),
            content_hash: String::new(),
            model: "local-concept-v1".to_owned(),
            dim: 0,
            vector_f16: Vec::new(),
            source_updated: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn ws_cache_idf_dirty_invalidation_thresholds() {
        let ws = Uuid::new_v4();
        // Small corpus (< 32 docs): every mutation invalidates IDF immediately.
        let small_docs: Vec<SemanticEmbedding> = (0..10)
            .map(|i| dummy_embedding(ws, KIND_PAGE, Uuid::new_v4(), 0, &format!("Doc {i}")))
            .collect();
        let small_idf = Arc::new(build_corpus_idf(&small_docs));
        let mut cache = WsCache {
            loaded: true,
            entries: HashMap::new(),
            snapshot: None,
            idf: Some(small_idf),
            idf_dirty_ops: 0,
        };
        cache.mark_idf_dirty();
        assert!(
            cache.idf.is_none(),
            "small corpus (<32 docs) must invalidate IDF on every mutation"
        );

        // Large corpus (100 docs): threshold = 100 / 20 = 5 mutations.
        let large_docs: Vec<SemanticEmbedding> = (0..100)
            .map(|i| dummy_embedding(ws, KIND_PAGE, Uuid::new_v4(), 0, &format!("Doc {i}")))
            .collect();
        let large_idf = Arc::new(build_corpus_idf(&large_docs));
        cache.idf = Some(large_idf);
        cache.idf_dirty_ops = 0;
        for _ in 0..4 {
            cache.mark_idf_dirty();
            assert!(
                cache.idf.is_some(),
                "large corpus should keep IDF cached below dirty threshold"
            );
        }
        cache.mark_idf_dirty();
        assert!(
            cache.idf.is_none(),
            "large corpus should invalidate IDF once dirty threshold is reached"
        );
        assert_eq!(cache.idf_dirty_ops, 0);
    }

    #[tokio::test]
    async fn ensure_loaded_snapshot_reuse_invalidation_and_singleflight() {
        let Some(fx) = setup().await else { return };
        let (ws, me) = (fx.ws, fx.me);

        fx.page(
            me,
            "Perf/Snapshot A",
            "Snapshot Test A",
            "Singleflight cache hydration and snapshot reuse test content.",
            "private",
        )
        .await;
        fx.page(
            me,
            "Perf/Snapshot B",
            "Snapshot Test B",
            "Second document for snapshot invalidation testing.",
            "private",
        )
        .await;

        let sem = Arc::new(Service::new(
            fx.pool().clone(),
            Some(Arc::new(LocalConceptEmbedder)),
        ));
        sem.index_workspace(ws, 0).await.expect("index");

        // Force a cold cache and fire 8 concurrent ensure_loaded calls.
        sem.invalidate_cache(ws);
        let mut handles = Vec::new();
        for _ in 0..8 {
            let s = sem.clone();
            handles.push(tokio::spawn(async move { s.ensure_loaded(ws).await }));
        }
        let mut snaps = Vec::new();
        for h in handles {
            snaps.push(h.await.expect("join").expect("ensure_loaded"));
        }
        assert!(snaps[0].len() >= 2);
        for s in &snaps[1..] {
            assert!(
                Arc::ptr_eq(snaps[0].as_arc(), s.as_arc()),
                "concurrent cold-cache ensure_loaded callers must share the exact same Arc snapshot"
            );
        }

        // Subsequent warm-cache hit reuses the exact same Arc.
        let warm = sem.ensure_loaded(ws).await.expect("warm");
        assert!(Arc::ptr_eq(snaps[0].as_arc(), warm.as_arc()));

        // cache_set invalidates the snapshot; next ensure_loaded builds a new Arc and reuses it.
        let extra_id = Uuid::new_v4();
        sem.cache_set(ws, dummy_embedding(ws, KIND_PAGE, extra_id, 0, "Extra"));
        let after_set = sem.ensure_loaded(ws).await.expect("after_set");
        assert!(!Arc::ptr_eq(warm.as_arc(), after_set.as_arc()));
        assert_eq!(after_set.len(), warm.len() + 1);
        let after_set_again = sem.ensure_loaded(ws).await.expect("after_set_again");
        assert!(Arc::ptr_eq(after_set.as_arc(), after_set_again.as_arc()));

        // No-op cache_delete_from keeps the existing snapshot intact.
        sem.cache_delete_from(ws, KIND_PAGE, extra_id, 99);
        let after_noop_del = sem.ensure_loaded(ws).await.expect("after_noop_del");
        assert!(Arc::ptr_eq(after_set.as_arc(), after_noop_del.as_arc()));

        // Real cache_delete_from invalidates the snapshot and removes the chunk.
        sem.cache_delete_from(ws, KIND_PAGE, extra_id, 0);
        let after_del = sem.ensure_loaded(ws).await.expect("after_del");
        assert!(!Arc::ptr_eq(after_set.as_arc(), after_del.as_arc()));
        assert_eq!(after_del.len(), warm.len());
    }
}
