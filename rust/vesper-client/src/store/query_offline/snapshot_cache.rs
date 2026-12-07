//! Local-first SQLite snapshot cache (`QsSnapshotCache`) backing `QueryStore`.
//!
//! Uses `rusqlite` behind a `Mutex`, WAL mode, `0600` file permissions on Unix,
//! namespace isolation, temporary-chat purging, TTL expiry, and LRU byte-budget
//! pruning. Never invokes callbacks while holding the lock.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, params};

use super::policy::{is_cacheable_ref, percent_decode, sanitize_payload_in_place};

/// Error surfaced by `QsSnapshotCache` operations.
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum QsCacheError {
    Io(String),
    Sqlite(String),
}

impl std::fmt::Display for QsCacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "snapshot cache I/O error: {msg}"),
            Self::Sqlite(msg) => write!(f, "snapshot cache SQLite error: {msg}"),
        }
    }
}

impl std::error::Error for QsCacheError {}

impl From<std::io::Error> for QsCacheError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<rusqlite::Error> for QsCacheError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err.to_string())
    }
}

/// One cached snapshot read back from SQLite.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsCachedSnapshot {
    pub data: Vec<u8>,
    /// Timestamp in milliseconds since Unix epoch.
    pub updated_at_ms: i64,
}

struct SnapshotCacheState {
    conn: Connection,
    namespace: String,
    max_bytes: u64,
    excluded_chat_ids: HashSet<String>,
    write_count: u64,
}

/// Compact local SQLite snapshot cache with WAL mode and namespace isolation.
#[derive(uniffi::Object)]
pub struct QsSnapshotCache {
    state: Mutex<SnapshotCacheState>,
}

const SCHEMA_SQL: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
CREATE TABLE IF NOT EXISTS query_snapshots (
    namespace  TEXT NOT NULL,
    cache_key  TEXT NOT NULL,
    payload    BLOB NOT NULL,
    updated_at REAL NOT NULL,
    size_bytes INTEGER NOT NULL,
    PRIMARY KEY (namespace, cache_key)
);
CREATE INDEX IF NOT EXISTS idx_query_snapshots_lru
    ON query_snapshots(namespace, updated_at);
";

#[uniffi::export]
impl QsSnapshotCache {
    /// Opens (or creates) a SQLite snapshot cache at `path` (or `":memory:"`).
    /// Creates parent directories and sets `0600` permissions on Unix for file paths.
    #[uniffi::constructor]
    pub fn open(
        path: String,
        namespace: String,
        max_bytes: u64,
    ) -> Result<Arc<Self>, QsCacheError> {
        let conn = if path == ":memory:" {
            Connection::open_in_memory()?
        } else {
            let db_path = Path::new(&path);
            if let Some(parent) = db_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            let conn = Connection::open(db_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(db_path, std::fs::Permissions::from_mode(0o600));
            }
            conn
        };

        conn.execute_batch(SCHEMA_SQL)?;

        Ok(Arc::new(Self {
            state: Mutex::new(SnapshotCacheState {
                conn,
                namespace,
                max_bytes: max_bytes.max(1024 * 1024),
                excluded_chat_ids: HashSet::new(),
                write_count: 0,
            }),
        }))
    }

    /// Opens an in-memory SQLite snapshot cache (useful for tests and ephemeral sessions).
    #[uniffi::constructor]
    pub fn open_in_memory(namespace: String, max_bytes: u64) -> Result<Arc<Self>, QsCacheError> {
        Self::open(":memory:".to_string(), namespace, max_bytes)
    }

    /// Returns the active namespace.
    pub fn current_namespace(&self) -> String {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.namespace.clone()
    }

    /// Switches to a different namespace and resets in-memory excluded chat IDs.
    pub fn switch_namespace(&self, next: String) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.namespace != next {
            guard.namespace = next;
            guard.excluded_chat_ids.clear();
        }
    }

    /// True when at least one snapshot exists in the active namespace.
    pub fn has_any_entries(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .query_row(
                "SELECT 1 FROM query_snapshots WHERE namespace = ?1 LIMIT 1;",
                params![guard.namespace],
                |_| Ok(true),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// Reads a snapshot by exact cache key in the active namespace.
    pub fn read(&self, key: String) -> Option<QsCachedSnapshot> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        read_locked(&guard, &key)
    }

    /// Reads a snapshot by cache key, first checking whether the key targets an
    /// excluded (temporary) chat ID.
    pub fn load_for_key(&self, key: String, segments: Vec<String>) -> Option<QsCachedSnapshot> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if segments
            .first()
            .is_some_and(|s| s.eq_ignore_ascii_case("chats"))
            && segments.len() >= 2
        {
            let chat_id = percent_decode(&segments[1]);
            if guard.excluded_chat_ids.contains(&chat_id) {
                return None;
            }
        }
        read_locked(&guard, &key)
    }

    /// Writes a raw snapshot payload directly to the active namespace.
    pub fn write(
        &self,
        key: String,
        bytes: Vec<u8>,
        updated_at_ms: i64,
    ) -> Result<(), QsCacheError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        write_locked(&guard, &key, &bytes, updated_at_ms)?;
        guard.write_count += 1;
        if guard.write_count.is_multiple_of(16) || bytes.len() > 128 * 1024 {
            let max_bytes = guard.max_bytes;
            let _ = prune_to_budget_locked(&guard, max_bytes, 0.85);
        }
        Ok(())
    }

    /// Applies `QueryCachePolicy` (`is_cacheable` + `sanitize`), purges any newly
    /// discovered temporary chats, writes the sanitized payload, and enforces the
    /// LRU byte budget. Returns `true` if a row was written.
    pub fn save_with_policy(
        &self,
        key: String,
        method: String,
        segments: Vec<String>,
        bytes: Vec<u8>,
        updated_at_ms: i64,
    ) -> Result<bool, QsCacheError> {
        if !is_cacheable_ref(&method, &segments) {
            return Ok(false);
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let sanitized = sanitize_payload_in_place(&segments, bytes, &mut guard.excluded_chat_ids);
        for chat_id in &sanitized.newly_excluded_chat_ids {
            let _ = remove_chat_entries_locked(&guard, chat_id);
        }
        let Some(payload) = sanitized.payload else {
            return Ok(false);
        };
        if payload.is_empty() {
            return Ok(false);
        }
        write_locked(&guard, &key, &payload, updated_at_ms)?;
        guard.write_count += 1;
        if guard.write_count.is_multiple_of(16) || payload.len() > 128 * 1024 {
            let max_bytes = guard.max_bytes;
            let _ = prune_to_budget_locked(&guard, max_bytes, 0.85);
        }
        Ok(true)
    }

    /// Removes a single key from the active namespace. Returns `true` if a row was deleted.
    pub fn remove(&self, key: String) -> Result<bool, QsCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard.conn.execute(
            "DELETE FROM query_snapshots WHERE namespace = ?1 AND cache_key = ?2;",
            params![guard.namespace, key],
        )?;
        Ok(rows > 0)
    }

    /// Removes every entry in the active namespace whose `cache_key` starts with `prefix`.
    pub fn remove_prefix(&self, prefix: String) -> Result<u64, QsCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let pattern = format!("{}%", escape_like(&prefix));
        let rows = guard.conn.execute(
            "DELETE FROM query_snapshots WHERE namespace = ?1 AND cache_key LIKE ?2 ESCAPE '\\';",
            params![guard.namespace, pattern],
        )?;
        Ok(rows as u64)
    }

    /// Marks `chat_id` as excluded and purges `/chats/{id}`, `/chats/{id}/...`, and `/chats/{id}?...`.
    pub fn remove_chat_entries(&self, chat_id: String) -> Result<u64, QsCacheError> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.excluded_chat_ids.insert(chat_id.clone());
        remove_chat_entries_locked(&guard, &chat_id)
    }

    /// Purges entries in the active namespace older than `cutoff_ms` (exclusive).
    pub fn purge_older_than(&self, cutoff_ms: i64) -> Result<u64, QsCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cutoff_secs = cutoff_ms as f64 / 1000.0;
        let rows = guard.conn.execute(
            "DELETE FROM query_snapshots WHERE namespace = ?1 AND updated_at < ?2;",
            params![guard.namespace, cutoff_secs],
        )?;
        Ok(rows as u64)
    }

    /// Clears all entries for `target` namespace (or the active namespace if `None`).
    pub fn clear_namespace(&self, target: Option<String>) -> Result<u64, QsCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ns = target.as_deref().unwrap_or(&guard.namespace);
        let rows = guard.conn.execute(
            "DELETE FROM query_snapshots WHERE namespace = ?1;",
            params![ns],
        )?;
        Ok(rows as u64)
    }

    /// Clears all entries across every namespace and resets excluded chat IDs.
    pub fn clear(&self) -> Result<u64, QsCacheError> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.excluded_chat_ids.clear();
        let rows = guard.conn.execute("DELETE FROM query_snapshots;", [])?;
        Ok(rows as u64)
    }

    /// Number of cached snapshots in the active namespace.
    pub fn count(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .query_row(
                "SELECT COUNT(*) FROM query_snapshots WHERE namespace = ?1;",
                params![guard.namespace],
                |row| row.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as u64
    }

    /// Total payload bytes stored in the active namespace.
    pub fn total_bytes(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        total_bytes_locked(&guard)
    }

    /// Evicts oldest entries in the active namespace when total bytes exceed
    /// `max_bytes`, trimming until total bytes are at or below `max_bytes * target_ratio`.
    /// Returns the number of evicted rows.
    pub fn prune_to_budget(&self, max_bytes: u64, target_ratio: f64) -> Result<u64, QsCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_to_budget_locked(&guard, max_bytes, target_ratio)
    }
}

fn read_locked(state: &SnapshotCacheState, key: &str) -> Option<QsCachedSnapshot> {
    state
        .conn
        .query_row(
            "SELECT payload, updated_at FROM query_snapshots WHERE namespace = ?1 AND cache_key = ?2 LIMIT 1;",
            params![state.namespace, key],
            |row| {
                let data: Vec<u8> = row.get(0)?;
                let updated_at_secs: f64 = row.get(1)?;
                Ok((data, updated_at_secs))
            },
        )
        .optional()
        .ok()
        .flatten()
        .and_then(|(data, secs)| {
            if data.is_empty() {
                None
            } else {
                Some(QsCachedSnapshot {
                    data,
                    updated_at_ms: (secs * 1000.0).round() as i64,
                })
            }
        })
}

fn write_locked(
    state: &SnapshotCacheState,
    key: &str,
    payload: &[u8],
    updated_at_ms: i64,
) -> Result<(), QsCacheError> {
    let updated_at_secs = updated_at_ms as f64 / 1000.0;
    state.conn.execute(
        "INSERT INTO query_snapshots(namespace, cache_key, payload, updated_at, size_bytes)
         VALUES(?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(namespace, cache_key) DO UPDATE SET
             payload = excluded.payload,
             updated_at = excluded.updated_at,
             size_bytes = excluded.size_bytes;",
        params![
            state.namespace,
            key,
            payload,
            updated_at_secs,
            payload.len() as i64
        ],
    )?;
    Ok(())
}

fn remove_chat_entries_locked(
    state: &SnapshotCacheState,
    chat_id: &str,
) -> Result<u64, QsCacheError> {
    let exact = format!("/chats/{chat_id}");
    let escaped = escape_like(chat_id);
    let slash_like = format!("/chats/{escaped}/%");
    let query_like = format!("/chats/{escaped}?%");
    let rows = state.conn.execute(
        "DELETE FROM query_snapshots
         WHERE namespace = ?1
           AND (cache_key = ?2
                OR cache_key LIKE ?3 ESCAPE '\\'
                OR cache_key LIKE ?4 ESCAPE '\\');",
        params![state.namespace, exact, slash_like, query_like],
    )?;
    Ok(rows as u64)
}

fn total_bytes_locked(state: &SnapshotCacheState) -> u64 {
    state
        .conn
        .query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM query_snapshots WHERE namespace = ?1;",
            params![state.namespace],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64
}

fn prune_to_budget_locked(
    state: &SnapshotCacheState,
    max_bytes: u64,
    target_ratio: f64,
) -> Result<u64, QsCacheError> {
    let mut total = total_bytes_locked(state);
    if total <= max_bytes {
        return Ok(0);
    }
    let ratio = target_ratio.clamp(0.0, 1.0);
    let target = ((max_bytes as f64) * ratio) as u64;

    let mut stmt = state.conn.prepare(
        "SELECT cache_key, size_bytes FROM query_snapshots
         WHERE namespace = ?1
         ORDER BY updated_at ASC;",
    )?;
    let rows = stmt.query_map(params![state.namespace], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?.max(0) as u64,
        ))
    })?;

    let mut doomed = Vec::new();
    for row in rows {
        let (key, size) = row?;
        if total <= target {
            break;
        }
        doomed.push(key);
        total = total.saturating_sub(size);
    }
    drop(stmt);

    if doomed.is_empty() {
        return Ok(0);
    }

    let mut del_stmt = state
        .conn
        .prepare("DELETE FROM query_snapshots WHERE namespace = ?1 AND cache_key = ?2;")?;
    let mut deleted = 0u64;
    for key in &doomed {
        deleted += del_stmt.execute(params![state.namespace, key])? as u64;
    }
    Ok(deleted)
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db_path(name: &str) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        dir.push(format!(
            "vesper-qs-test-{}-{}-{name}",
            std::process::id(),
            nanos
        ));
        dir.push("snapshots.sqlite");
        dir
    }

    #[test]
    fn crud_prefix_delete_ttl_and_budget_in_memory() {
        let cache = QsSnapshotCache::open_in_memory("local".into(), 2 * 1024 * 1024).unwrap();
        assert!(!cache.has_any_entries());
        assert_eq!(cache.count(), 0);
        assert_eq!(cache.total_bytes(), 0);

        cache
            .write("/tickets/PAY-1".into(), vec![b'x'; 100], 1_000)
            .unwrap();
        cache
            .write("/tickets/PAY-2".into(), vec![b'y'; 200], 2_000)
            .unwrap();
        cache
            .write("/runs/r1".into(), vec![b'z'; 150], 3_000)
            .unwrap();

        assert!(cache.has_any_entries());
        assert_eq!(cache.count(), 3);
        assert_eq!(cache.total_bytes(), 450);

        let snap = cache.read("/tickets/PAY-1".into()).unwrap();
        assert_eq!(snap.data.len(), 100);
        assert_eq!(snap.updated_at_ms, 1_000);

        // Prune to budget evicts oldest entries first.
        let evicted = cache.prune_to_budget(300, 0.85).unwrap();
        assert_eq!(evicted, 2); // PAY-1 (100) + PAY-2 (200) -> remaining 150 <= 255
        assert!(cache.read("/tickets/PAY-1".into()).is_none());
        assert!(cache.read("/tickets/PAY-2".into()).is_none());
        assert!(cache.read("/runs/r1".into()).is_some());

        // Prefix delete & TTL purge.
        cache.write("/runs/r2".into(), vec![1; 50], 10_000).unwrap();
        cache.write("/mail/m1".into(), vec![2; 50], 1_500).unwrap();
        assert_eq!(cache.purge_older_than(2_000).unwrap(), 1);
        assert!(cache.read("/mail/m1".into()).is_none());
        assert_eq!(cache.remove_prefix("/runs/".into()).unwrap(), 2);
        assert_eq!(cache.count(), 0);
    }

    #[test]
    fn wal_persistence_namespaces_and_temp_chat_purge() {
        let path = temp_db_path("wal");
        let path_str = path.to_string_lossy().to_string();

        {
            let cache =
                QsSnapshotCache::open(path_str.clone(), "mac-a".into(), 64 * 1024 * 1024).unwrap();

            // Verify WAL mode is active on disk.
            let mode: String = cache
                .state
                .lock()
                .unwrap()
                .conn
                .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode.to_ascii_lowercase(), "wal");

            // Save normal + temporary chat test.
            assert!(
                cache
                    .save_with_policy(
                        "/chats/temp-1/messages".into(),
                        "GET".into(),
                        vec!["chats".into(), "temp-1".into(), "messages".into()],
                        br#"{"messages":[]}"#.to_vec(),
                        5_000,
                    )
                    .unwrap()
            );
            assert!(cache.read("/chats/temp-1/messages".into()).is_some());

            // Discovering temporary=true refuses write and purges existing messages.
            assert!(
                !cache
                    .save_with_policy(
                        "/chats/temp-1".into(),
                        "GET".into(),
                        vec!["chats".into(), "temp-1".into()],
                        br#"{"id":"temp-1","temporary":true}"#.to_vec(),
                        6_000,
                    )
                    .unwrap()
            );
            assert!(cache.read("/chats/temp-1/messages".into()).is_none());

            // Namespace isolation.
            assert!(
                cache
                    .save_with_policy(
                        "/bootstrap".into(),
                        "GET".into(),
                        vec!["bootstrap".into()],
                        br#"{"v":1}"#.to_vec(),
                        7_000,
                    )
                    .unwrap()
            );
            cache.switch_namespace("mac-b".into());
            assert!(!cache.has_any_entries());
        }

        // Reopen from disk and confirm persistence.
        let reopened = QsSnapshotCache::open(path_str, "mac-a".into(), 64 * 1024 * 1024).unwrap();
        assert!(reopened.has_any_entries());
        let snap = reopened.read("/bootstrap".into()).unwrap();
        assert_eq!(snap.data, br#"{"v":1}"#);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
