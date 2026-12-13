//! Vesper's one keyword search engine: a Tantivy index of chats, messages,
//! Knowledge, memories, recordings, mail, the Library and the rest of what a
//! person can look up, kept as a rebuildable cache of Postgres.
//!
//! - **Sync.** Triggers on every searchable table queue changed ids in
//!   `search_outbox` (`migrations/00267_search_outbox.sql`); [`run_worker`]
//!   applies them as they arrive, and every [`search`] applies whatever is
//!   still queued first, so a write is found by the very next search.
//! - **One change feed.** Each applied batch is broadcast as [`Change`]s to
//!   [`SearchIndex::subscribe`] listeners, so the on-device semantic indexer
//!   re-embeds just the workspaces that changed. Tables only it reads
//!   ([`SEMANTIC_ONLY_KINDS`]) share the outbox; the index skips them.
//! - **Visibility.** The index filters by workspace and owner only. Callers
//!   always re-check the ranked ids against Postgres with their own SQL
//!   (archived, hidden, audience, persona rules…), so a stale entry can never
//!   return something its caller wouldn't.
//! - **Where it lives.** [`configure`] points the server's database at an
//!   index directory (`SEARCH_INDEX_DIR`); any other database (tests, tools)
//!   gets an in-memory index built on first use.
//!
//! See Knowledge: *Architecture/Unified search engine (Tantivy) implementation plan*.

mod index;
pub mod query;
pub mod schema;
pub mod snippet;
pub mod sources;
mod worker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use sqlx::{PgConnection, PgPool};
use tokio::sync::OnceCell;

pub use index::{Change, Hit, SearchIndex, SearchRequest, SearchResults, dir_size};
pub use schema::SCHEMA_VERSION;
pub use sources::{Kind, SEMANTIC_ONLY_KINDS};
pub use worker::run_worker;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("search: database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("search: io: {0}")]
    Io(#[from] std::io::Error),
    #[error("search: index: {0}")]
    Index(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// One database's index, plus how the server configured it.
#[derive(Default)]
struct Entry {
    index: OnceCell<Arc<SearchIndex>>,
    /// Where the index lives on disk; in memory when unset.
    dir: Option<PathBuf>,
    /// The server's pool: outbox catch-up goes through it, never through a
    /// caller's connection (which may be inside a transaction).
    pool: Option<PgPool>,
}

static REGISTRY: LazyLock<Mutex<HashMap<String, Arc<Entry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn entry(db: &str) -> Arc<Entry> {
    match REGISTRY.lock() {
        Ok(mut reg) => Arc::clone(reg.entry(db.to_owned()).or_default()),
        // A poisoned registry only means another thread panicked mid-insert;
        // a private entry still works, it just isn't shared.
        Err(_) => Arc::new(Entry::default()),
    }
}

async fn current_database(conn: &mut PgConnection) -> Result<String> {
    Ok(sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(conn)
        .await?)
}

/// Keeps `pool`'s index on disk in `dir` instead of in memory, and makes
/// `pool` the one searches catch up through. Call it once at startup, before
/// the first search.
pub async fn configure(pool: &PgPool, dir: PathBuf) -> Result<()> {
    let mut conn = pool.acquire().await?;
    let db = current_database(&mut conn).await?;
    if let Ok(mut reg) = REGISTRY.lock() {
        reg.insert(
            db,
            Arc::new(Entry {
                index: OnceCell::new(),
                dir: Some(dir),
                pool: Some(pool.clone()),
            }),
        );
    }
    Ok(())
}

async fn open_entry(e: &Entry, conn: &mut PgConnection) -> Result<Arc<SearchIndex>> {
    e.index
        .get_or_try_init(|| async {
            let mut own = match &e.pool {
                Some(p) => Some(p.acquire().await?),
                None => None,
            };
            let conn: &mut PgConnection = match own.as_deref_mut() {
                Some(c) => c,
                None => conn,
            };
            let idx = match &e.dir {
                Some(dir) => SearchIndex::open_on_disk(conn, dir).await?,
                None => SearchIndex::open_in_ram(conn).await?,
            };
            Ok::<_, Error>(Arc::new(idx))
        })
        .await
        .cloned()
}

/// The index of the database `conn` talks to, opened (and rebuilt if
/// needed) on first use. Concurrent callers wait for the same open, so a
/// missing index is built once while searches wait (about a second per
/// 10 MB of text).
pub async fn index_for(conn: &mut PgConnection) -> Result<Arc<SearchIndex>> {
    let db = current_database(conn).await?;
    open_entry(&entry(&db), conn).await
}

/// [`index_for`] through a pool.
pub async fn index(pool: &PgPool) -> Result<Arc<SearchIndex>> {
    let mut conn = pool.acquire().await?;
    index_for(&mut conn).await
}

/// Searches after applying anything still queued in the outbox, so writes
/// made before the call are found. Works on any connection, including one
/// inside a transaction (catch-up then uses the server's pool when one is
/// configured).
pub async fn search_conn(conn: &mut PgConnection, req: SearchRequest) -> Result<SearchResults> {
    let (db, pending): (String, bool) =
        sqlx::query_as("SELECT current_database()::text, EXISTS (SELECT 1 FROM search_outbox)")
            .fetch_one(&mut *conn)
            .await?;
    let e = entry(&db);
    let idx = open_entry(&e, conn).await?;
    if pending {
        match &e.pool {
            Some(p) => {
                let mut own = p.acquire().await?;
                idx.drain(&mut own).await?;
            }
            None => {
                idx.drain(conn).await?;
            }
        }
    }
    tokio::task::spawn_blocking(move || idx.search_now(&req))
        .await
        .map_err(|e| Error::Index(e.to_string()))?
}

/// [`search_conn`] through a pool.
pub async fn search(pool: &PgPool, req: SearchRequest) -> Result<SearchResults> {
    let mut conn = pool.acquire().await?;
    search_conn(&mut conn, req).await
}

/// Rebuilds `pool`'s on-disk index in `dir` now (`vesper search rebuild`).
/// Fails while a running server holds the index.
pub async fn rebuild(pool: &PgPool, dir: PathBuf) -> Result<u64> {
    let mut conn = pool.acquire().await?;
    let idx = SearchIndex::rebuild_on_disk(&mut conn, &dir).await?;
    Ok(idx.num_docs())
}

/// Ranks of one id in two result lists, fused with Reciprocal Rank Fusion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fused<K> {
    pub key: K,
    pub score: f64,
    /// 1-based rank in the keyword list, 0 when absent.
    pub keyword_rank: usize,
    /// 1-based rank in the semantic list, 0 when absent.
    pub semantic_rank: usize,
}

/// The usual RRF constant.
pub const RRF_K: f64 = 60.0;

/// Hybrid search's merge step: keyword hits and semantic (vector) matches
/// over the same document keys, fused by Reciprocal Rank Fusion so a
/// document both find rises and one only meaning found still appears. Both
/// lists are best first; ties keep keyword order.
pub fn fuse<K: Clone + Eq + std::hash::Hash>(keyword: &[K], semantic: &[K]) -> Vec<Fused<K>> {
    let mut by: HashMap<K, Fused<K>> = HashMap::new();
    let mut order: Vec<K> = Vec::new();
    for (i, k) in keyword.iter().enumerate() {
        let e = by.entry(k.clone()).or_insert_with(|| {
            order.push(k.clone());
            Fused {
                key: k.clone(),
                score: 0.0,
                keyword_rank: 0,
                semantic_rank: 0,
            }
        });
        if e.keyword_rank == 0 {
            e.keyword_rank = i + 1;
            e.score += 1.0 / (RRF_K + (i + 1) as f64);
        }
    }
    for (i, k) in semantic.iter().enumerate() {
        let e = by.entry(k.clone()).or_insert_with(|| {
            order.push(k.clone());
            Fused {
                key: k.clone(),
                score: 0.0,
                keyword_rank: 0,
                semantic_rank: 0,
            }
        });
        if e.semantic_rank == 0 {
            e.semantic_rank = i + 1;
            e.score += 1.0 / (RRF_K + (i + 1) as f64);
        }
    }
    let mut out: Vec<Fused<K>> = order.into_iter().filter_map(|k| by.remove(&k)).collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuse_boosts_documents_both_lists_found() {
        let f = fuse(&["a", "b", "c"], &["c", "d"]);
        assert_eq!(f[0].key, "c");
        assert_eq!((f[0].keyword_rank, f[0].semantic_rank), (3, 1));
        let keys: Vec<_> = f.iter().map(|x| x.key).collect();
        assert_eq!(keys, vec!["c", "a", "b", "d"]);
    }
}
