//! Per-app isolated SQLite classification, WAL-cached execution, and batch
//! transactions, ported from `server/internal/customapps/sqlite.go`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::types::{ToSqlOutput, Value as SqliteValue, ValueRef};
use rusqlite::{Connection, ToSql};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::RwLock;
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::customapps::sqlite_guard::{
    HardenedSqliteOptions, MAX_SQLITE_BYTES, open_hardened_sqlite,
};

pub const MAX_SQL_ROWS: usize = 5000;
pub const MAX_BATCH_STATEMENTS: usize = 100;
const SQL_TIMEOUT: Duration = Duration::from_secs(10);
const SQL_BATCH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SqlStatement {
    pub query: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    pub changes: i64,
    #[serde(rename = "lastInsertRowId")]
    pub last_insert_row_id: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    #[serde(rename = "readOnly")]
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SqlBatchResult {
    pub results: Vec<SqlResult>,
    #[serde(rename = "readOnly")]
    pub read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaObject {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub sql: String,
}

fn is_write_keyword(tok: &str) -> bool {
    matches!(
        tok,
        "INSERT"
            | "UPDATE"
            | "DELETE"
            | "REPLACE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "REINDEX"
            | "VACUUM"
    )
}

fn is_blocked_keyword(tok: &str) -> bool {
    matches!(tok, "ATTACH" | "DETACH" | "LOAD_EXTENSION")
}

fn is_safe_pragma(tok: &str) -> bool {
    matches!(
        tok,
        "TABLE_INFO" | "TABLE_LIST" | "INDEX_LIST" | "INDEX_INFO" | "FOREIGN_KEY_LIST"
    )
}

/// Verifies a query is safe for an isolated per-app SQLite file and reports
/// whether it is read-only.
pub fn classify_sql(query: &str) -> Result<bool, AppError> {
    let (tokens, has_assign) = tokenize_sql(query);
    if tokens.is_empty() {
        return Err(AppError::invalid("query", "SQL query is empty"));
    }
    let mut seen_vacuum = false;
    let mut pragma_count = 0usize;
    for (i, tok) in tokens.iter().enumerate() {
        if is_blocked_keyword(tok) {
            return Err(AppError::invalid("query", format!("{tok} is not allowed")));
        }
        if tok == "VACUUM" {
            seen_vacuum = true;
        } else if seen_vacuum && tok == "INTO" {
            return Err(AppError::invalid("query", "VACUUM INTO is not allowed"));
        }
        if tok == "PRAGMA" {
            pragma_count += 1;
            let second_ok = tokens.get(1).is_some_and(|t| is_safe_pragma(t));
            if i != 0 || pragma_count > 1 || has_assign || !second_ok {
                return Err(AppError::invalid(
                    "query",
                    "only read-only schema PRAGMA statements (table_info, table_list, index_list, index_info, foreign_key_list) are allowed",
                ));
            }
        }
    }
    let first = &tokens[0];
    for tok in &tokens {
        if is_write_keyword(tok) {
            if first == "PRAGMA" {
                return Err(AppError::invalid(
                    "query",
                    "PRAGMA cannot be combined with write statements",
                ));
            }
            return Ok(false);
        }
    }
    match first.as_str() {
        "SELECT" | "EXPLAIN" | "VALUES" | "WITH" | "PRAGMA" => Ok(true),
        other => Err(AppError::invalid(
            "query",
            format!("unsupported SQL statement {other:?}"),
        )),
    }
}

/// Validates a slice of SQL statements and reports whether the whole batch is
/// read-only alongside each statement's read-only flag.
pub fn classify_sql_batch(stmts: &[SqlStatement]) -> Result<(bool, Vec<bool>), AppError> {
    if stmts.is_empty() {
        return Err(AppError::invalid(
            "statements",
            "at least one SQL statement is required",
        ));
    }
    if stmts.len() > MAX_BATCH_STATEMENTS {
        return Err(AppError::invalid(
            "statements",
            format!("at most {MAX_BATCH_STATEMENTS} SQL statements allowed per batch"),
        ));
    }
    let mut all_ro = true;
    let mut per_stmt = Vec::with_capacity(stmts.len());
    for (i, st) in stmts.iter().enumerate() {
        if st.query.trim().is_empty() {
            return Err(AppError::invalid(
                "statements",
                format!("statement {}: SQL query is required", i + 1),
            ));
        }
        let ro = classify_sql(&st.query)
            .map_err(|e| AppError::invalid("statements", format!("statement {}: {e}", i + 1)))?;
        per_stmt.push(ro);
        if !ro {
            all_ro = false;
        }
    }
    Ok((all_ro, per_stmt))
}

fn tokenize_sql(s: &str) -> (Vec<String>, bool) {
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
    let mut has_assign = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if c == b'[' {
            i += 1;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'`' {
            let quote = c;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == quote {
                    if i + 1 < bytes.len() && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'=' {
            has_assign = true;
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if let Ok(tok) = std::str::from_utf8(&bytes[start..i]) {
                tokens.push(tok.to_ascii_uppercase());
            }
            continue;
        }
        i += 1;
    }
    (tokens, has_assign)
}

fn query_returns_rows(query: &str) -> bool {
    let (tokens, _) = tokenize_sql(query);
    let Some(first) = tokens.first() else {
        return false;
    };
    if matches!(first.as_str(), "SELECT" | "EXPLAIN" | "PRAGMA" | "VALUES") {
        return true;
    }
    tokens.iter().any(|t| t == "RETURNING")
}

struct JsonParam(Value);

impl ToSql for JsonParam {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        let v = match &self.0 {
            Value::Null => SqliteValue::Null,
            Value::Bool(b) => SqliteValue::Integer(i64::from(*b)),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    SqliteValue::Integer(i)
                } else if let Some(u) = n.as_u64() {
                    SqliteValue::Integer(u as i64)
                } else if let Some(f) = n.as_f64() {
                    SqliteValue::Real(f)
                } else {
                    SqliteValue::Text(n.to_string())
                }
            }
            Value::String(s) => SqliteValue::Text(s.clone()),
            other => SqliteValue::Text(other.to_string()),
        };
        Ok(ToSqlOutput::Owned(v))
    }
}

fn run_single_sql_stmt(
    conn: &Connection,
    query: &str,
    params: &[Value],
    read_only: bool,
    allow_multi: bool,
) -> Result<SqlResult, AppError> {
    let mut out = SqlResult {
        columns: Vec::new(),
        rows: Vec::new(),
        changes: 0,
        last_insert_row_id: 0,
        truncated: false,
        read_only,
    };

    if allow_multi && !read_only && params.is_empty() {
        conn.execute_batch(query)
            .map_err(|e| AppError::invalid("query", format!("sqlite: {e}")))?;
        out.changes = conn.changes() as i64;
        out.last_insert_row_id = conn.last_insert_rowid();
        return Ok(out);
    }

    let bound: Vec<JsonParam> = params.iter().cloned().map(JsonParam).collect();
    let param_refs: Vec<&dyn ToSql> = bound.iter().map(|p| p as &dyn ToSql).collect();

    if read_only || query_returns_rows(query) {
        let mut stmt = conn
            .prepare(query)
            .map_err(|e| AppError::invalid("query", format!("sqlite: {e}")))?;
        let col_count = stmt.column_count();
        out.columns = (0..col_count)
            .map(|i| stmt.column_name(i).unwrap_or("").to_string())
            .collect();
        let mut rows = stmt
            .query(param_refs.as_slice())
            .map_err(|e| AppError::invalid("query", format!("sqlite: {e}")))?;
        while let Some(row) = rows
            .next()
            .map_err(|e| AppError::invalid("query", format!("sqlite: {e}")))?
        {
            if out.rows.len() >= MAX_SQL_ROWS {
                out.truncated = true;
                break;
            }
            let mut row_map = Map::with_capacity(col_count);
            for (i, col) in out.columns.iter().enumerate() {
                let val = match row.get_ref(i).map_err(AppError::internal)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => Value::from(n),
                    ValueRef::Real(f) => serde_json::Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null),
                    ValueRef::Text(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
                    ValueRef::Blob(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
                };
                row_map.insert(col.clone(), val);
            }
            out.rows.push(row_map);
        }
        return Ok(out);
    }

    let changes = conn
        .execute(query, param_refs.as_slice())
        .map_err(|e| AppError::invalid("query", format!("sqlite: {e}")))?;
    out.changes = changes as i64;
    out.last_insert_row_id = conn.last_insert_rowid();
    Ok(out)
}

/// Runs a single SQL statement against an in-memory/temp SQLite blob, returning
/// `(result, Some(updated_bytes))` for writes or `(result, None)` for reads.
pub fn exec_sqlite_bytes(
    db_bytes: &[u8],
    query: &str,
    params: &[Value],
    allow_multi: bool,
) -> Result<(SqlResult, Option<Vec<u8>>), AppError> {
    let read_only = classify_sql(query)?;

    let tmp_dir = std::env::temp_dir().join(format!("vesper-app-sql-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir).map_err(AppError::internal)?;
    let db_path = tmp_dir.join("app.db");
    if !db_bytes.is_empty() {
        std::fs::write(&db_path, db_bytes).map_err(AppError::internal)?;
    }

    let res = (|| {
        let conn = open_hardened_sqlite(
            &db_path,
            &HardenedSqliteOptions {
                read_only,
                journal_mode: Some("DELETE".to_string()),
                busy_timeout_ms: 2000,
                synchronous: None,
            },
        )
        .map_err(|e| AppError::invalid("query", format!("sqlite init: {e}")))?;
        let out = run_single_sql_stmt(&conn, query, params, read_only, allow_multi)?;
        conn.close().map_err(|(_, e)| AppError::internal(e))?;
        if read_only {
            return Ok((out, None));
        }
        let updated = match std::fs::read(&db_path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(AppError::internal(e)),
        };
        if updated.len() > MAX_SQLITE_BYTES {
            return Err(AppError::invalid(
                "query",
                format!("app database exceeds {} MB limit", MAX_SQLITE_BYTES >> 20),
            ));
        }
        Ok((out, Some(updated)))
    })();

    let _ = std::fs::remove_dir_all(&tmp_dir);
    res
}

/// Summarizes tables, indexes, and views in a Custom App SQLite database blob.
pub fn schema_summary_bytes(db_bytes: &[u8]) -> Result<Vec<SchemaObject>, AppError> {
    if db_bytes.is_empty() {
        return Ok(Vec::new());
    }
    let (res, _) = exec_sqlite_bytes(
        db_bytes,
        "SELECT type, name, coalesce(sql, '') AS sql FROM sqlite_master WHERE type IN ('table', 'index', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY type DESC, name",
        &[],
        false,
    )?;
    let objs = res
        .rows
        .into_iter()
        .map(|r| SchemaObject {
            kind: val_to_str(r.get("type")),
            name: val_to_str(r.get("name")),
            sql: val_to_str(r.get("sql")),
        })
        .collect();
    Ok(objs)
}

fn val_to_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// Executes a SQL statement inside an existing Postgres transaction (used during
/// `schema.sql` initialization on app creation/update).
pub async fn run_sql_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    app_id: Uuid,
    query: &str,
    params: &[Value],
    allow_multi: bool,
) -> Result<SqlResult, AppError> {
    sqlx::query(
        "INSERT INTO custom_app_databases (app_id) VALUES ($1) ON CONFLICT (app_id) DO NOTHING",
    )
    .bind(app_id)
    .execute(&mut **tx)
    .await
    .map_err(AppError::internal)?;

    let db_bytes: Vec<u8> = sqlx::query_scalar(
        "SELECT sqlite_bytes FROM custom_app_databases WHERE app_id = $1 FOR UPDATE",
    )
    .bind(app_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(AppError::internal)?;

    let query_owned = query.to_string();
    let params_owned = params.to_vec();
    let (res, updated) = tokio::task::spawn_blocking(move || {
        exec_sqlite_bytes(&db_bytes, &query_owned, &params_owned, allow_multi)
    })
    .await
    .map_err(AppError::internal)??;

    if let Some(updated_bytes) = updated {
        sqlx::query(
            "UPDATE custom_app_databases
             SET sqlite_bytes = $2, size_bytes = $3, revision = revision + 1, updated_at = now()
             WHERE app_id = $1",
        )
        .bind(app_id)
        .bind(&updated_bytes)
        .bind(updated_bytes.len() as i32)
        .execute(&mut **tx)
        .await
        .map_err(AppError::internal)?;
    }
    Ok(res)
}

/// Per-app local WAL SQLite cache keyed by `app_id` and tracked against
/// `custom_app_databases.revision`.
#[derive(Clone, Default)]
pub struct SqliteCache {
    entries: Arc<Mutex<HashMap<Uuid, Arc<RwLock<SqliteCacheEntry>>>>>,
}

impl std::fmt::Debug for SqliteCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteCache").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct SqliteCacheEntry {
    dir: Option<PathBuf>,
    db_path: Option<PathBuf>,
    revision: i64,
    loaded: bool,
    evicted: bool,
}

impl SqliteCacheEntry {
    fn close_and_remove(&mut self) {
        self.loaded = false;
        self.evicted = true;
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.db_path = None;
    }

    fn hydrate(&mut self, db_bytes: &[u8], revision: i64) -> Result<(), AppError> {
        self.loaded = false;
        if self.dir.is_none() {
            let dir = std::env::temp_dir().join(format!("vesper-app-wal-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&dir).map_err(AppError::internal)?;
            let db_path = dir.join("app.db");
            self.dir = Some(dir);
            self.db_path = Some(db_path);
        }
        let Some(ref db_path) = self.db_path else {
            return Err(AppError::internal("sqlite cache missing db_path"));
        };
        let path_str = db_path.to_string_lossy();
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path_str}{suffix}"));
        }
        if !db_bytes.is_empty() {
            std::fs::write(db_path, db_bytes).map_err(AppError::internal)?;
        }
        // Initialize WAL mode once on the hydrated file.
        let conn = open_wal_sqlite(db_path, false)?;
        let _ = conn.close();
        self.revision = revision;
        self.loaded = true;
        Ok(())
    }
}

fn open_wal_sqlite(db_path: &Path, read_only: bool) -> Result<Connection, AppError> {
    open_hardened_sqlite(
        db_path,
        &HardenedSqliteOptions {
            read_only,
            journal_mode: Some("WAL".to_string()),
            busy_timeout_ms: 3000,
            synchronous: Some("NORMAL".to_string()),
        },
    )
    .map_err(|e| AppError::invalid("query", format!("sqlite init: {e}")))
}

fn snapshot_wal_file(db_path: &Path) -> Result<Vec<u8>, AppError> {
    // Run the internal checkpoint on a short-lived unexposed handle so hardened
    // handles never permit PRAGMA wal_checkpoint from user SQL.
    if let Ok(admin) = Connection::open(db_path) {
        let _ = admin.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let _ = admin.close();
    }
    match std::fs::read(db_path) {
        Ok(b) => Ok(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(AppError::internal(e)),
    }
}

impl SqliteCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(&self, app_id: Uuid) -> Arc<RwLock<SqliteCacheEntry>> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(app_id)
            .or_insert_with(|| Arc::new(RwLock::new(SqliteCacheEntry::default())))
            .clone()
    }

    pub async fn evict(&self, app_id: Uuid) {
        if app_id.is_nil() {
            return;
        }
        let entry = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&app_id)
        };
        if let Some(entry) = entry {
            let mut guard = entry.write().await;
            guard.close_and_remove();
        }
    }

    pub async fn close_all(&self) {
        let entries: Vec<Arc<RwLock<SqliteCacheEntry>>> = {
            let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            let mut guard = entry.write().await;
            guard.close_and_remove();
        }
    }

    pub async fn run_read_batch(
        &self,
        pool: &PgPool,
        app_id: Uuid,
        stmts: Vec<SqlStatement>,
    ) -> Result<SqlBatchResult, AppError> {
        let rev: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM custom_app_databases WHERE app_id = $1")
                .bind(app_id)
                .fetch_optional(pool)
                .await
                .map_err(AppError::internal)?;

        let rev = match rev {
            Some(r) => r,
            None => {
                sqlx::query(
                    "INSERT INTO custom_app_databases (app_id) VALUES ($1) ON CONFLICT (app_id) DO NOTHING",
                )
                .bind(app_id)
                .execute(pool)
                .await
                .map_err(AppError::internal)?;
                sqlx::query_scalar("SELECT revision FROM custom_app_databases WHERE app_id = $1")
                    .bind(app_id)
                    .fetch_one(pool)
                    .await
                    .map_err(AppError::internal)?
            }
        };

        let timeout = if stmts.len() > 1 {
            SQL_BATCH_TIMEOUT
        } else {
            SQL_TIMEOUT
        };

        tokio::time::timeout(timeout, async {
            loop {
                let entry = self.entry(app_id);

                // Fast path: concurrent WAL readers without taking a Postgres row lock.
                {
                    let guard = entry.read().await;
                    if guard.evicted {
                        continue;
                    }
                    if guard.loaded
                        && guard.revision == rev
                        && let Some(ref db_path) = guard.db_path
                    {
                        let path = db_path.clone();
                        let stmts_clone = stmts.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            exec_read_stmts_on_path(&path, &stmts_clone)
                        })
                        .await
                        .map_err(AppError::internal)??;
                        return Ok(res);
                    }
                }

                // Cache miss or stale revision: hydrate under write lock.
                let mut guard = entry.write().await;
                if guard.evicted {
                    continue;
                }
                if !guard.loaded || guard.revision != rev || guard.db_path.is_none() {
                    let (bytes, row_rev): (Vec<u8>, i64) = sqlx::query_as(
                        "SELECT sqlite_bytes, revision FROM custom_app_databases WHERE app_id = $1",
                    )
                    .bind(app_id)
                    .fetch_one(pool)
                    .await
                    .map_err(AppError::internal)?;
                    guard.hydrate(&bytes, row_rev)?;
                }
                let Some(ref db_path) = guard.db_path else {
                    return Err(AppError::internal("sqlite cache missing db_path"));
                };
                let path = db_path.clone();
                let stmts_clone = stmts.clone();
                return tokio::task::spawn_blocking(move || {
                    exec_read_stmts_on_path(&path, &stmts_clone)
                })
                .await
                .map_err(AppError::internal)?;
            }
        })
        .await
        .map_err(|_| AppError::internal("sqlite read batch timed out"))?
    }

    pub async fn run_write_batch(
        &self,
        pool: &PgPool,
        app_id: Uuid,
        stmts: Vec<SqlStatement>,
        per_stmt_ro: Vec<bool>,
    ) -> Result<SqlBatchResult, AppError> {
        let timeout = if stmts.len() > 1 {
            SQL_BATCH_TIMEOUT
        } else {
            SQL_TIMEOUT
        };

        tokio::time::timeout(timeout, async {
            let entry = loop {
                let e = self.entry(app_id);
                let g = e.read().await;
                if !g.evicted {
                    drop(g);
                    break e;
                }
            };
            let mut guard = entry.write().await;
            if guard.evicted {
                return Err(AppError::internal("sqlite cache entry evicted"));
            }

            let mut tx = pool.begin().await.map_err(AppError::internal)?;
            sqlx::query(
                "INSERT INTO custom_app_databases (app_id) VALUES ($1) ON CONFLICT (app_id) DO NOTHING",
            )
            .bind(app_id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            let (db_bytes, row_rev): (Vec<u8>, i64) = sqlx::query_as(
                "SELECT sqlite_bytes, revision FROM custom_app_databases WHERE app_id = $1 FOR UPDATE",
            )
            .bind(app_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            if !guard.loaded || guard.revision != row_rev || guard.db_path.is_none() {
                guard.hydrate(&db_bytes, row_rev)?;
            }
            let Some(ref db_path) = guard.db_path else {
                return Err(AppError::internal("sqlite cache missing db_path"));
            };
            let path = db_path.clone();

            let exec_out = tokio::task::spawn_blocking(move || {
                exec_write_stmts_on_path(&path, &stmts, &per_stmt_ro)
            })
            .await
            .map_err(AppError::internal)?;

            let (batch_res, updated) = match exec_out {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e);
                }
            };

            if updated.len() > MAX_SQLITE_BYTES {
                guard.loaded = false;
                let _ = tx.rollback().await;
                return Err(AppError::invalid(
                    "query",
                    format!("app database exceeds {} MB limit", MAX_SQLITE_BYTES >> 20),
                ));
            }

            let new_rev: i64 = sqlx::query_scalar(
                "UPDATE custom_app_databases
                 SET sqlite_bytes = $2, size_bytes = $3, revision = revision + 1, updated_at = now()
                 WHERE app_id = $1
                 RETURNING revision",
            )
            .bind(app_id)
            .bind(&updated)
            .bind(updated.len() as i32)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;

            if let Err(e) = tx.commit().await {
                guard.loaded = false;
                return Err(AppError::internal(e));
            }

            guard.revision = new_rev;
            Ok(batch_res)
        })
        .await
        .map_err(|_| AppError::internal("sqlite write batch timed out"))?
    }
}

fn exec_read_stmts_on_path(
    db_path: &Path,
    stmts: &[SqlStatement],
) -> Result<SqlBatchResult, AppError> {
    let conn = open_wal_sqlite(db_path, true)?;
    let mut results = Vec::with_capacity(stmts.len());
    if stmts.len() == 1 {
        let res = run_single_sql_stmt(&conn, &stmts[0].query, &stmts[0].params, true, false)?;
        results.push(res);
        return Ok(SqlBatchResult {
            results,
            read_only: true,
        });
    }
    conn.execute_batch("BEGIN DEFERRED")
        .map_err(AppError::internal)?;
    for st in stmts {
        match run_single_sql_stmt(&conn, &st.query, &st.params, true, false) {
            Ok(r) => results.push(r),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
    }
    let _ = conn.execute_batch("ROLLBACK");
    Ok(SqlBatchResult {
        results,
        read_only: true,
    })
}

fn exec_write_stmts_on_path(
    db_path: &Path,
    stmts: &[SqlStatement],
    per_stmt_ro: &[bool],
) -> Result<(SqlBatchResult, Vec<u8>), AppError> {
    let conn = open_wal_sqlite(db_path, false)?;
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(AppError::internal)?;
    let mut results = Vec::with_capacity(stmts.len());
    for (i, st) in stmts.iter().enumerate() {
        let ro = per_stmt_ro.get(i).copied().unwrap_or(false);
        match run_single_sql_stmt(&conn, &st.query, &st.params, ro, false) {
            Ok(r) => results.push(r),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
    }
    conn.execute_batch("COMMIT")
        .map_err(|e| AppError::invalid("query", format!("sqlite commit: {e}")))?;
    let _ = conn.close();
    let updated = snapshot_wal_file(db_path)?;
    Ok((
        SqlBatchResult {
            results,
            read_only: false,
        },
        updated,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_sql_allows_and_blocks_correctly() {
        assert!(classify_sql("SELECT * FROM notes").unwrap());
        assert!(classify_sql("WITH x AS (SELECT 1) SELECT * FROM x").unwrap());
        assert!(classify_sql("PRAGMA table_info(notes)").unwrap());
        assert!(!classify_sql("INSERT INTO notes (title) VALUES (?)").unwrap());
        assert!(!classify_sql("CREATE TABLE t (id INT)").unwrap());

        assert!(classify_sql("").is_err());
        assert!(classify_sql("ATTACH DATABASE '/tmp/a.db' AS a").is_err());
        assert!(classify_sql("DETACH DATABASE a").is_err());
        assert!(classify_sql("SELECT load_extension('/tmp/x.so')").is_err());
        assert!(classify_sql("VACUUM INTO '/tmp/out.db'").is_err());
        assert!(classify_sql("PRAGMA query_only = OFF").is_err());
        assert!(classify_sql("PRAGMA database_list").is_err());
        // String literal with blocked keyword is NOT blocked
        assert!(classify_sql("SELECT 'ATTACH DATABASE' AS label").unwrap());
    }

    #[test]
    fn exec_sqlite_bytes_round_trip() {
        let (_, bytes) = exec_sqlite_bytes(
            &[],
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO items (name) VALUES ('a'), ('b');",
            &[],
            true,
        )
        .unwrap();
        let bytes = bytes.unwrap();
        let (res, updated) =
            exec_sqlite_bytes(&bytes, "SELECT id, name FROM items ORDER BY id", &[], false)
                .unwrap();
        assert!(updated.is_none());
        assert!(res.read_only);
        assert_eq!(res.rows.len(), 2);
        assert_eq!(res.rows[0]["name"], json!("a"));

        let schema = schema_summary_bytes(&bytes).unwrap();
        assert_eq!(schema.len(), 1);
        assert_eq!(schema[0].name, "items");
    }
}
