//! [`SearchIndex`]: opening, rebuilding, applying the outbox, and querying.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use tantivy::collector::{Count, TopDocs};
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{IndexRecordOption, Value};
use tantivy::{
    DocAddress, Index, IndexReader, IndexWriter, ReloadPolicy, Searcher, TantivyDocument, Term,
};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::query::{self, Parsed, any_of};
use crate::schema::{self, Fields, SCHEMA_VERSION};
use crate::snippet;
use crate::sources::{self, Doc, Kind, SHARED_OWNER};
use crate::{Error, Result};

/// Rows taken from the outbox per batch.
const OUTBOX_BATCH: i64 = 1000;
/// Rows loaded per page during a rebuild.
const REBUILD_PAGE: i64 = 2000;
/// The writer's indexing buffer: 50 MB on disk, Tantivy's minimum in memory.
const DISK_HEAP: usize = 50_000_000;
const RAM_HEAP: usize = 15_000_000;
const META_FILE: &str = "vesper-search.json";

/// What one applied outbox batch changed, for listeners such as the semantic
/// indexer (Phase 4: one change feeds both indexes).
///
/// Every outbox row becomes a change, including kinds the keyword index
/// doesn't hold ([`sources::SEMANTIC_ONLY_KINDS`], or a kind newer than this
/// build), so a listener sees each table it cares about through one feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The outbox kind as queued by the trigger: a [`Kind`] name, one of
    /// [`sources::SEMANTIC_ONLY_KINDS`], or anything else a newer migration
    /// queues.
    pub kind: String,
    pub id: Uuid,
    /// The row's workspace, or `None` when the row is gone (or, for a
    /// keyword kind, no longer indexed, e.g. a temporary chat's message;
    /// for an unknown kind, always).
    pub workspace_id: Option<Uuid>,
}

impl Change {
    /// The keyword index kind, or `None` for a kind only other listeners use.
    pub fn index_kind(&self) -> Option<Kind> {
        Kind::parse(&self.kind)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Meta {
    generation: Uuid,
    schema_version: i32,
}

/// One search. Build it with [`SearchRequest::new`] and the setters.
#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub workspace_id: Uuid,
    pub text: String,
    /// Kinds to search; empty means every kind.
    pub kinds: Vec<Kind>,
    /// Only docs this user may see (their own and shared ones). `None` skips
    /// the owner filter, for callers whose SQL re-check decides visibility.
    pub viewer: Option<Uuid>,
    /// Only docs under one of these parents (a chat, a mail thread).
    pub parents: Vec<String>,
    /// Only docs with at least one of these tags (`type:note`, …).
    pub any_tags: Vec<String>,
    /// No docs with any of these tags.
    pub exclude_tags: Vec<String>,
    /// How many hits to return (per kind when `per_kind` is set).
    pub limit: usize,
    /// Rank and cap each kind separately, so a common kind can't push the
    /// rest out; `counts` then holds how many of each matched.
    pub per_kind: bool,
    /// Let the last word match as a prefix (someone is still typing it).
    pub prefix: bool,
    /// Retry with one typo allowed per word when exact matching finds fewer
    /// than `limit` hits.
    pub fuzzy: bool,
    /// Build highlighted snippets.
    pub snippets: bool,
}

impl SearchRequest {
    pub fn new(workspace_id: Uuid, text: impl Into<String>) -> Self {
        Self {
            workspace_id,
            text: text.into(),
            kinds: Vec::new(),
            viewer: None,
            parents: Vec::new(),
            any_tags: Vec::new(),
            exclude_tags: Vec::new(),
            limit: 20,
            per_kind: false,
            prefix: false,
            fuzzy: false,
            snippets: true,
        }
    }

    pub fn kinds(mut self, kinds: impl IntoIterator<Item = Kind>) -> Self {
        self.kinds = kinds.into_iter().collect();
        self
    }

    pub fn viewer(mut self, user: Uuid) -> Self {
        self.viewer = Some(user);
        self
    }

    pub fn parents(mut self, parents: impl IntoIterator<Item = String>) -> Self {
        self.parents = parents.into_iter().collect();
        self
    }

    pub fn any_tags(mut self, tags: impl IntoIterator<Item = String>) -> Self {
        self.any_tags = tags.into_iter().collect();
        self
    }

    pub fn exclude_tags(mut self, tags: impl IntoIterator<Item = String>) -> Self {
        self.exclude_tags = tags.into_iter().collect();
        self
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn per_kind(mut self, on: bool) -> Self {
        self.per_kind = on;
        self
    }

    /// Search-as-you-type: prefix on the last word plus the typo fallback.
    pub fn typing(mut self) -> Self {
        self.prefix = true;
        self.fuzzy = true;
        self
    }

    pub fn fuzzy(mut self, on: bool) -> Self {
        self.fuzzy = on;
        self
    }

    pub fn snippets(mut self, on: bool) -> Self {
        self.snippets = on;
        self
    }
}

/// One ranked match.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hit {
    pub kind: Kind,
    pub id: Uuid,
    pub parent_id: Option<String>,
    /// BM25 with title ×3 and a small recency boost; comparable across kinds.
    pub score: f32,
    /// The doc's title as indexed.
    pub title: String,
    /// Whether a query word appears in the title (or path).
    pub title_match: bool,
    /// The body around the match with `«…»` marks; empty when not asked for.
    pub snippet: String,
    pub tags: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

impl Serialize for Kind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SearchResults {
    pub hits: Vec<Hit>,
    /// Matches per kind before any cap (only filled with `per_kind`).
    pub counts: BTreeMap<String, u64>,
}

/// The index of one database. Get it with [`crate::index`].
pub struct SearchIndex {
    index: Index,
    reader: IndexReader,
    writer: Arc<Mutex<IndexWriter>>,
    fields: Fields,
    /// One outbox drain at a time per process.
    drain: tokio::sync::Mutex<()>,
    changes: broadcast::Sender<Arc<Vec<Change>>>,
}

impl std::fmt::Debug for SearchIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchIndex").finish_non_exhaustive()
    }
}

fn tantivy_err(e: impl std::fmt::Display) -> Error {
    Error::Index(e.to_string())
}

fn new_index_in(dir: Option<&Path>) -> Result<Index> {
    let (schema, _) = schema::build();
    let index = match dir {
        Some(d) => {
            std::fs::create_dir_all(d)?;
            Index::create_in_dir(d, schema).map_err(tantivy_err)?
        }
        None => Index::create_in_ram(schema),
    };
    schema::register(&index);
    Ok(index)
}

fn reader_for(index: &Index) -> Result<IndexReader> {
    index
        .reader_builder()
        .reload_policy(ReloadPolicy::Manual)
        .try_into()
        .map_err(tantivy_err)
}

fn doc_key(kind: Kind, id: Uuid) -> String {
    format!("{kind}:{id}")
}

fn to_tantivy(f: &Fields, d: &Doc) -> Option<TantivyDocument> {
    let kind = d.kind?;
    let mut doc = TantivyDocument::default();
    doc.add_text(f.doc_key, doc_key(kind, d.id));
    doc.add_text(f.kind, kind.as_str());
    doc.add_text(f.id, d.id.to_string());
    if let Some(p) = d.parent_id.as_deref().filter(|p| !p.is_empty()) {
        doc.add_text(f.parent_id, p);
    }
    doc.add_text(f.workspace_id, d.workspace_id.to_string());
    doc.add_text(f.owner_id, &d.owner_id);
    for t in &d.tags {
        doc.add_text(f.tags, t);
    }
    doc.add_text(f.title, &d.title);
    doc.add_text(f.title_plain, &d.title);
    let body: String = d.body.chars().take(sources::MAX_BODY_CHARS).collect();
    doc.add_text(f.body, body);
    if !d.path.is_empty() {
        doc.add_text(f.path, &d.path);
    }
    doc.add_i64(f.updated_at, d.updated_at.timestamp());
    Some(doc)
}

/// Builds every doc into `index` with a fresh writer and commits.
async fn fill(conn: &mut PgConnection, index: &Index, heap: usize) -> Result<usize> {
    let (_, f) = schema::build();
    let mut writer: IndexWriter = index
        .writer_with_num_threads(1, heap)
        .map_err(tantivy_err)?;
    let mut n = 0;
    for kind in Kind::ALL {
        let mut after = Uuid::nil();
        loop {
            let docs = sources::load_page(&mut *conn, kind, after, REBUILD_PAGE).await?;
            let Some(last) = docs.last() else { break };
            after = last.id;
            let full = docs.len() as i64 == REBUILD_PAGE;
            for d in &docs {
                if let Some(doc) = to_tantivy(&f, d) {
                    writer.add_document(doc).map_err(tantivy_err)?;
                    n += 1;
                }
            }
            if !full {
                break;
            }
        }
    }
    let writer = tokio::task::spawn_blocking(move || -> Result<IndexWriter> {
        writer.commit().map_err(tantivy_err)?;
        Ok(writer)
    })
    .await
    .map_err(|e| Error::Index(e.to_string()))??;
    tokio::task::spawn_blocking(move || writer.wait_merging_threads())
        .await
        .map_err(|e| Error::Index(e.to_string()))?
        .map_err(tantivy_err)?;
    Ok(n)
}

async fn db_generation(conn: &mut PgConnection) -> Result<Option<Meta>> {
    let row: Option<(Uuid, i32)> =
        sqlx::query_as("SELECT generation, schema_version FROM search_index_state")
            .fetch_optional(conn)
            .await?;
    Ok(row.map(|(generation, schema_version)| Meta {
        generation,
        schema_version,
    }))
}

fn read_meta(dir: &Path) -> Option<Meta> {
    let bytes = std::fs::read(dir.join(META_FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "search-index".to_owned());
    dir.with_file_name(format!("{name}.{suffix}"))
}

impl SearchIndex {
    fn from_index(index: Index, heap: usize) -> Result<Self> {
        schema::register(&index);
        let (_, fields) = schema::build();
        let reader = reader_for(&index)?;
        let writer = index
            .writer_with_num_threads(1, heap)
            .map_err(tantivy_err)?;
        let (changes, _) = broadcast::channel(64);
        Ok(Self {
            index,
            reader,
            writer: Arc::new(Mutex::new(writer)),
            fields,
            drain: tokio::sync::Mutex::new(()),
            changes,
        })
    }

    /// An in-memory index built from `pool` (tests, and servers without an
    /// index directory).
    pub async fn open_in_ram(conn: &mut PgConnection) -> Result<Self> {
        let index = new_index_in(None)?;
        let started = Instant::now();
        let n = fill(&mut *conn, &index, RAM_HEAP).await?;
        tracing::debug!(
            docs = n,
            ms = started.elapsed().as_millis() as u64,
            "search index built in memory"
        );
        let me = Self::from_index(index, RAM_HEAP)?;
        me.reader.reload().map_err(tantivy_err)?;
        me.catch_up(&mut *conn).await?;
        Ok(me)
    }

    /// The on-disk index in `dir`, rebuilt from `pool` first when it is
    /// missing, unreadable, from an older schema, or built from another
    /// database (its generation doesn't match `search_index_state`).
    pub async fn open_on_disk(conn: &mut PgConnection, dir: &Path) -> Result<Self> {
        let want = db_generation(&mut *conn).await?;
        let have = read_meta(dir);
        let current = matches!((&want, &have), (Some(w), Some(h))
            if w == h && w.schema_version == SCHEMA_VERSION);
        if current {
            match Index::open_in_dir(dir) {
                Ok(index) => match Self::from_index(index, DISK_HEAP) {
                    Ok(me) => {
                        me.reader.reload().map_err(tantivy_err)?;
                        me.catch_up(&mut *conn).await?;
                        return Ok(me);
                    }
                    Err(e) => tracing::warn!(err = %e, "search index unusable; rebuilding"),
                },
                Err(e) => tracing::warn!(err = %e, "search index failed to open; rebuilding"),
            }
        } else {
            tracing::info!(
                dir = %dir.display(),
                "search index missing or stale; rebuilding from Postgres"
            );
        }
        Self::rebuild_on_disk(conn, dir).await
    }

    /// Builds a new index into a temporary sibling of `dir`, swaps it in, and
    /// records its generation in `search_index_state`. The writer lock means
    /// this fails while another process has the index open.
    pub async fn rebuild_on_disk(conn: &mut PgConnection, dir: &Path) -> Result<Self> {
        let started = Instant::now();
        let tmp = sibling(dir, &format!("building-{}", Uuid::new_v4().simple()));
        let index = new_index_in(Some(&tmp))?;
        let n = match fill(&mut *conn, &index, DISK_HEAP).await {
            Ok(n) => n,
            Err(e) => {
                drop(index);
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(e);
            }
        };
        drop(index);
        let generation = Uuid::new_v4();
        let meta = Meta {
            generation,
            schema_version: SCHEMA_VERSION,
        };
        std::fs::write(
            tmp.join(META_FILE),
            serde_json::to_vec(&meta).map_err(|e| Error::Index(e.to_string()))?,
        )?;
        // Swap: the old index moves aside, the new one takes its name, and
        // only then is the old one removed.
        let old = sibling(dir, "old");
        let _ = std::fs::remove_dir_all(&old);
        if dir.exists() {
            std::fs::rename(dir, &old)?;
        }
        std::fs::rename(&tmp, dir)?;
        let _ = std::fs::remove_dir_all(&old);
        sqlx::query(
            "INSERT INTO search_index_state (singleton, generation, schema_version, built_at)
             VALUES (true, $1, $2, now())
             ON CONFLICT (singleton) DO UPDATE SET generation = $1, schema_version = $2, built_at = now()",
        )
        .bind(generation)
        .bind(SCHEMA_VERSION)
        .execute(&mut *conn)
        .await?;
        let size = dir_size(dir);
        tracing::info!(
            docs = n,
            bytes = size,
            ms = started.elapsed().as_millis() as u64,
            "search index rebuilt"
        );
        let index = Index::open_in_dir(dir).map_err(tantivy_err)?;
        let me = Self::from_index(index, DISK_HEAP)?;
        me.reader.reload().map_err(tantivy_err)?;
        me.catch_up(&mut *conn).await?;
        Ok(me)
    }

    /// Listens for applied changes.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Vec<Change>>> {
        self.changes.subscribe()
    }

    /// How many docs are searchable now.
    pub fn num_docs(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    /// Applies everything waiting in the outbox. Cheap when it's empty (one
    /// indexed `EXISTS`); searches call it first, so a write is always found
    /// by the next search, not a second later.
    pub async fn catch_up(&self, conn: &mut PgConnection) -> Result<usize> {
        let pending: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM search_outbox)")
            .fetch_one(&mut *conn)
            .await?;
        if !pending {
            return Ok(0);
        }
        self.drain(conn).await
    }

    /// Applies the outbox in batches until it is empty, broadcasting each
    /// batch's [`Change`]s. Kinds the index doesn't hold are deleted from the
    /// outbox too, but still broadcast.
    pub async fn drain(&self, conn: &mut PgConnection) -> Result<usize> {
        let _guard = self.drain.lock().await;
        let mut applied = 0;
        loop {
            let rows: Vec<(i64, String, Uuid)> = sqlx::query_as(
                "SELECT id, kind, source_id FROM search_outbox ORDER BY id LIMIT $1",
            )
            .bind(OUTBOX_BATCH)
            .fetch_all(&mut *conn)
            .await?;
            if rows.is_empty() {
                return Ok(applied);
            }
            let row_ids: Vec<i64> = rows.iter().map(|r| r.0).collect();
            let mut by_kind: BTreeMap<Kind, BTreeSet<Uuid>> = BTreeMap::new();
            // Kinds the index doesn't hold are only broadcast.
            let mut others: BTreeMap<&str, BTreeSet<Uuid>> = BTreeMap::new();
            for (_, kind, id) in &rows {
                match Kind::parse(kind) {
                    Some(k) => {
                        by_kind.entry(k).or_default().insert(*id);
                    }
                    None => {
                        others.entry(kind.as_str()).or_default().insert(*id);
                    }
                }
            }
            let mut docs = Vec::new();
            let mut touched: Vec<(Kind, Uuid)> = Vec::new();
            for (kind, ids) in &by_kind {
                let ids: Vec<Uuid> = ids.iter().copied().collect();
                touched.extend(ids.iter().map(|id| (*kind, *id)));
                docs.extend(sources::load(&mut *conn, *kind, &ids).await?);
            }
            let mut changes: Vec<Change> = {
                let ws: HashMap<(Kind, Uuid), Uuid> = docs
                    .iter()
                    .filter_map(|d| d.kind.map(|k| ((k, d.id), d.workspace_id)))
                    .collect();
                touched
                    .iter()
                    .map(|&(kind, id)| Change {
                        kind: kind.as_str().to_owned(),
                        id,
                        workspace_id: ws.get(&(kind, id)).copied(),
                    })
                    .collect()
            };
            for (kind, ids) in &others {
                let ids: Vec<Uuid> = ids.iter().copied().collect();
                let found = sources::semantic_only_workspaces(&mut *conn, kind, &ids).await?;
                let ws: HashMap<Uuid, Uuid> = found.into_iter().collect();
                changes.extend(ids.iter().map(|id| Change {
                    kind: (*kind).to_owned(),
                    id: *id,
                    workspace_id: ws.get(id).copied(),
                }));
            }
            self.apply(touched, docs).await?;
            sqlx::query("DELETE FROM search_outbox WHERE id = ANY($1)")
                .bind(&row_ids)
                .execute(&mut *conn)
                .await?;
            applied += changes.len();
            let _ = self.changes.send(Arc::new(changes));
        }
    }

    /// Replaces the docs for `touched` with `docs` (a touched key without a
    /// doc is deleted), commits and reloads.
    async fn apply(&self, touched: Vec<(Kind, Uuid)>, docs: Vec<Doc>) -> Result<()> {
        let f = self.fields;
        let mut prepared = Vec::with_capacity(docs.len());
        for d in &docs {
            if let Some(doc) = to_tantivy(&f, d) {
                prepared.push(doc);
            }
        }
        // Commit fsyncs, so it runs off the async threads. The writer is a
        // std mutex held only inside this blocking closure.
        let writer = Arc::clone(&self.writer);
        let reader = self.reader.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut w = writer
                .lock()
                .map_err(|_| Error::Index("search index writer poisoned".into()))?;
            for (kind, id) in &touched {
                w.delete_term(Term::from_field_text(f.doc_key, &doc_key(*kind, *id)));
            }
            for doc in prepared {
                w.add_document(doc).map_err(tantivy_err)?;
            }
            w.commit().map_err(tantivy_err)?;
            drop(w);
            reader.reload().map_err(tantivy_err)
        })
        .await
        .map_err(|e| Error::Index(e.to_string()))?
    }

    /// Runs `req` against the index as it is now (callers wanting fresh
    /// results go through [`crate::search`], which catches up first).
    pub fn search_now(&self, req: &SearchRequest) -> Result<SearchResults> {
        let parsed = query::parse(&req.text, req.prefix);
        let Some(filter) = self.filter(req) else {
            return Ok(SearchResults::default());
        };
        if parsed.is_empty() {
            return Ok(SearchResults::default());
        }
        let searcher = self.reader.searcher();
        let mut out = self.run(&searcher, req, &parsed, &filter, false)?;
        let short = |o: &SearchResults| o.hits.len() < req.limit.max(1);
        if req.fuzzy && short(&out) {
            out = self.run(&searcher, req, &parsed, &filter, true)?;
        }
        Ok(out)
    }

    /// The non-text clauses: workspace, kinds, owner, parents, tags.
    fn filter(&self, req: &SearchRequest) -> Option<Vec<(Occur, Box<dyn Query>)>> {
        let f = &self.fields;
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = vec![(
            Occur::Must,
            Box::new(TermQuery::new(
                Term::from_field_text(f.workspace_id, &req.workspace_id.to_string()),
                IndexRecordOption::Basic,
            )),
        )];
        if let Some(v) = req.viewer {
            clauses.push((
                Occur::Must,
                any_of(f.owner_id, &[v.to_string(), SHARED_OWNER.to_owned()]),
            ));
        }
        if !req.parents.is_empty() {
            clauses.push((Occur::Must, any_of(f.parent_id, &req.parents)));
        }
        if !req.any_tags.is_empty() {
            clauses.push((Occur::Must, any_of(f.tags, &req.any_tags)));
        }
        for t in &req.exclude_tags {
            clauses.push((Occur::MustNot, any_of(f.tags, std::slice::from_ref(t))));
        }
        if req.limit == 0 {
            return None;
        }
        Some(clauses)
    }

    fn run(
        &self,
        searcher: &Searcher,
        req: &SearchRequest,
        parsed: &Parsed,
        filter: &[(Occur, Box<dyn Query>)],
        fuzzy: bool,
    ) -> Result<SearchResults> {
        let f = self.fields;
        let Some(text) = query::text_query(&f, parsed, fuzzy) else {
            return Ok(SearchResults::default());
        };
        let base = |kinds: &[Kind]| -> Box<dyn Query> {
            let mut clauses: Vec<(Occur, Box<dyn Query>)> =
                filter.iter().map(|(o, q)| (*o, q.box_clone())).collect();
            clauses.push((Occur::Must, text.box_clone()));
            if !kinds.is_empty() {
                let names: Vec<String> = kinds.iter().map(|k| k.as_str().to_owned()).collect();
                clauses.push((Occur::Must, any_of(f.kind, &names)));
            }
            Box::new(BooleanQuery::new(clauses))
        };
        let now = Utc::now().timestamp();
        let top = |limit: usize| {
            TopDocs::with_limit(limit.max(1)).tweak_score(move |seg: &tantivy::SegmentReader| {
                let updated = seg
                    .fast_fields()
                    .i64("updated_at")
                    .ok()
                    .map(|c| c.first_or_default_col(0));
                move |doc: tantivy::DocId, score: tantivy::Score| {
                    let age_days = updated
                        .as_ref()
                        .map(|c| ((now - c.get_val(doc)).max(0) as f32) / 86_400.0)
                        .unwrap_or(365.0);
                    // Up to +10% for something touched today, fading over months.
                    score * (1.0 + 0.1 * (-age_days / 90.0).exp())
                }
            })
        };
        let mut results = SearchResults::default();
        let mut found: Vec<(f32, DocAddress)> = Vec::new();
        if req.per_kind {
            let kinds: Vec<Kind> = if req.kinds.is_empty() {
                Kind::ALL.to_vec()
            } else {
                req.kinds.clone()
            };
            for k in kinds {
                let q = base(&[k]);
                let (docs, count) = searcher
                    .search(&*q, &(top(req.limit), Count))
                    .map_err(tantivy_err)?;
                if count > 0 {
                    results.counts.insert(k.as_str().to_owned(), count as u64);
                }
                found.extend(docs);
            }
            found.sort_by(|a, b| b.0.total_cmp(&a.0));
        } else {
            let q = base(&req.kinds);
            found = searcher.search(&*q, &top(req.limit)).map_err(tantivy_err)?;
        }
        let words = parsed.highlight_words();
        for (score, addr) in found {
            let doc: TantivyDocument = searcher.doc(addr).map_err(tantivy_err)?;
            if let Some(hit) = self.hit(&doc, score, &words, req.snippets) {
                results.hits.push(hit);
            }
        }
        Ok(results)
    }

    fn hit(
        &self,
        doc: &TantivyDocument,
        score: f32,
        words: &[(query::Word, bool)],
        snippets: bool,
    ) -> Option<Hit> {
        let f = &self.fields;
        let text = |field| {
            doc.get_first(field)
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        let kind = Kind::parse(&text(f.kind))?;
        let id = Uuid::parse_str(&text(f.id)).ok()?;
        let parent = text(f.parent_id);
        let title = text(f.title);
        let path = text(f.path);
        let body = if snippets {
            text(f.body)
        } else {
            String::new()
        };
        let updated = doc
            .get_first(f.updated_at)
            .and_then(|v| v.as_i64())
            .and_then(|s| DateTime::from_timestamp(s, 0))
            .unwrap_or_default();
        let tags = doc
            .get_all(f.tags)
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        Some(Hit {
            kind,
            id,
            parent_id: (!parent.is_empty()).then_some(parent),
            score,
            title_match: snippet::has_match(&title, words) || snippet::has_match(&path, words),
            snippet: if snippets {
                snippet::snippet(&body, words)
            } else {
                String::new()
            },
            title,
            tags,
            updated_at: updated,
        })
    }

    /// The underlying Tantivy index, for diagnostics and benchmarks.
    pub fn tantivy(&self) -> &Index {
        &self.index
    }
}

/// Bytes on disk under `dir`.
pub fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| {
                    let p = e.path();
                    if p.is_dir() {
                        dir_size(&p)
                    } else {
                        e.metadata().map(|m| m.len()).unwrap_or(0)
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}
