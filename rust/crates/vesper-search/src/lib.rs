//! Vesper's one keyword search engine: a Tantivy index of chats, messages,
//! Knowledge, memories, recordings, mail, the Library and the rest of what a
//! person can look up, kept as a rebuildable cache of Postgres.
//!
//! - **Sync.** Triggers on every searchable table queue changed ids in
//!   `search_outbox` (`migrations/00267_search_outbox.sql`); [`run_worker`]
//!   applies them as they arrive, and every [`search`] applies whatever is
//!   still queued first, so a write is found by the very next search.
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

use sqlx::PgPool;
use tokio::sync::OnceCell;

pub use index::{Change, Hit, SearchIndex, SearchRequest, SearchResults, dir_size};
pub use schema::SCHEMA_VERSION;
pub use sources::Kind;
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

type Slot = Arc<OnceCell<Arc<SearchIndex>>>;

static REGISTRY: LazyLock<Mutex<HashMap<String, Slot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static DIRS: LazyLock<Mutex<HashMap<String, PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Which database a pool talks to: indexes are kept per database, so test
/// processes that create many databases never mix them up.
pub fn database_key(pool: &PgPool) -> String {
    let o = pool.connect_options();
    format!(
        "{}:{}/{}",
        o.get_host(),
        o.get_port(),
        o.get_database().unwrap_or_default()
    )
}

/// Keeps `pool`'s index on disk in `dir` instead of in memory. Call it once at
/// startup, before the first search.
pub fn configure(pool: &PgPool, dir: PathBuf) {
    if let Ok(mut dirs) = DIRS.lock() {
        dirs.insert(database_key(pool), dir);
    }
}

/// The index directory configured for `pool`, if any.
pub fn configured_dir(pool: &PgPool) -> Option<PathBuf> {
    DIRS.lock()
        .ok()
        .and_then(|d| d.get(&database_key(pool)).cloned())
}

fn slot(pool: &PgPool) -> Slot {
    let key = database_key(pool);
    match REGISTRY.lock() {
        Ok(mut reg) => Arc::clone(reg.entry(key).or_default()),
        // A poisoned registry only means another thread panicked mid-insert;
        // a private slot still works, it just isn't shared.
        Err(_) => Slot::default(),
    }
}

/// `pool`'s index, opened (and rebuilt if needed) on first use. Concurrent
/// callers wait for the same open, so a missing index is built once while
/// searches wait (about a second per 10 MB of text).
pub async fn index(pool: &PgPool) -> Result<Arc<SearchIndex>> {
    let slot = slot(pool);
    slot.get_or_try_init(|| async {
        let idx = match configured_dir(pool) {
            Some(dir) => SearchIndex::open_on_disk(pool, &dir).await?,
            None => SearchIndex::open_in_ram(pool).await?,
        };
        Ok::<_, Error>(Arc::new(idx))
    })
    .await
    .cloned()
}

/// Searches `pool`'s index after applying anything still queued.
pub async fn search(pool: &PgPool, req: SearchRequest) -> Result<SearchResults> {
    let idx = index(pool).await?;
    idx.catch_up(pool).await?;
    tokio::task::spawn_blocking(move || idx.search_now(&req))
        .await
        .map_err(|e| Error::Index(e.to_string()))?
}

/// Rebuilds `pool`'s on-disk index in `dir` now (`vesper search rebuild`).
/// Fails while a running server holds the index.
pub async fn rebuild(pool: &PgPool, dir: PathBuf) -> Result<u64> {
    let idx = SearchIndex::rebuild_on_disk(pool, &dir).await?;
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
