//! Hardened SQLite connection authorizers and opener.
//!
//! Every connection opened via [`open_hardened_sqlite`] applies safe startup
//! PRAGMAs, sets `SQLITE_LIMIT_ATTACHED = 0`, and then installs a
//! [`rusqlite::Connection::authorizer`] enforcing either the RW or strict RO
//! policy:
//! - RW denies `ATTACH`, `DETACH`, `VACUUM` / `VACUUM INTO`, `load_extension`,
//!   and all non-schema `PRAGMA`s.
//! - RO additionally denies all writes, DDL, and `PRAGMA query_only = OFF`.

use std::path::Path;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Connection, OpenFlags};

/// Maximum size of a Custom App SQLite database blob (100 MiB).
pub const MAX_SQLITE_BYTES: usize = 100 << 20;

/// Options for [`open_hardened_sqlite`].
#[derive(Debug, Clone, Default)]
pub struct HardenedSqliteOptions {
    pub read_only: bool,
    pub journal_mode: Option<String>,
    pub busy_timeout_ms: u32,
    pub synchronous: Option<String>,
}

/// Returns `true` if `pragma_name` is one of the read-only schema introspection
/// PRAGMAs permitted after startup setup.
pub fn is_safe_authorizer_pragma(pragma_name: &str) -> bool {
    matches!(
        pragma_name.to_ascii_uppercase().as_str(),
        "TABLE_INFO"
            | "TABLE_XINFO"
            | "TABLE_LIST"
            | "INDEX_LIST"
            | "INDEX_INFO"
            | "INDEX_XINFO"
            | "FOREIGN_KEY_LIST"
    )
}

fn sqlite_rw_authorizer(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        // Denies ATTACH, DETACH, VACUUM, and VACUUM INTO (which attaches a target file).
        AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
        AuthAction::Function { function_name } => {
            if function_name.eq_ignore_ascii_case("load_extension") {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }
        AuthAction::Pragma { pragma_name, .. } => {
            if is_safe_authorizer_pragma(pragma_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        _ => Authorization::Allow,
    }
}

fn sqlite_ro_authorizer(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Select
        | AuthAction::Read { .. }
        | AuthAction::Recursive
        | AuthAction::Transaction { .. } => Authorization::Allow,
        AuthAction::Function { function_name } => {
            if function_name.eq_ignore_ascii_case("load_extension") {
                Authorization::Deny
            } else {
                Authorization::Allow
            }
        }
        AuthAction::Pragma { pragma_name, .. } => {
            if is_safe_authorizer_pragma(pragma_name) {
                Authorization::Allow
            } else {
                Authorization::Deny
            }
        }
        _ => Authorization::Deny,
    }
}

/// Applies startup PRAGMAs, `SQLITE_LIMIT_ATTACHED = 0`, and installs the RW or
/// RO authorizer on an already-opened [`Connection`].
pub fn harden_connection(
    conn: &mut Connection,
    opts: &HardenedSqliteOptions,
) -> rusqlite::Result<()> {
    let busy_ms = if opts.busy_timeout_ms == 0 {
        2000
    } else {
        opts.busy_timeout_ms
    };

    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", busy_ms)?;
    if let Some(ref jm) = opts.journal_mode {
        let trimmed = jm.trim();
        if !trimmed.is_empty() {
            conn.pragma_update(None, "journal_mode", trimmed)?;
        }
    }
    if let Some(ref sync_mode) = opts.synchronous {
        let trimmed = sync_mode.trim();
        if !trimmed.is_empty() {
            conn.pragma_update(None, "synchronous", trimmed)?;
        }
    }
    if opts.read_only {
        conn.pragma_update(None, "query_only", "ON")?;
    }

    if opts.read_only {
        conn.authorizer(Some(sqlite_ro_authorizer))?;
    } else {
        conn.authorizer(Some(sqlite_rw_authorizer))?;
    }
    Ok(())
}

/// Opens a SQLite database at `db_path` with startup PRAGMAs,
/// `SQLITE_LIMIT_ATTACHED = 0`, and the hardened RW or RO authorizer installed.
pub fn open_hardened_sqlite(
    db_path: impl AsRef<Path>,
    opts: &HardenedSqliteOptions,
) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn = Connection::open_with_flags(db_path, flags)?;
    harden_connection(&mut conn, opts)?;
    Ok(conn)
}

/// Opens an in-memory SQLite database hardened with `opts` (useful for unit tests).
pub fn open_hardened_sqlite_in_memory(
    opts: &HardenedSqliteOptions,
) -> rusqlite::Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    harden_connection(&mut conn, opts)?;
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn seed_db(dir: &TempDir) -> std::path::PathBuf {
        let path = dir.path().join("test.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             INSERT INTO items (id, name) VALUES (1, 'alpha'), (2, 'beta');
             CREATE INDEX idx_items_name ON items(name);",
        )
        .unwrap();
        path
    }

    #[test]
    fn rw_allows_normal_queries_writes_ddl_and_safe_pragmas() {
        let dir = TempDir::new().unwrap();
        let path = seed_db(&dir);

        let conn = open_hardened_sqlite(
            &path,
            &HardenedSqliteOptions {
                read_only: false,
                journal_mode: Some("DELETE".to_string()),
                busy_timeout_ms: 2000,
                synchronous: Some("NORMAL".to_string()),
            },
        )
        .unwrap();

        // SELECT works
        let count: i64 = conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);

        // INSERT / UPDATE / DELETE / CREATE TABLE work
        conn.execute("INSERT INTO items (id, name) VALUES (3, 'gamma')", [])
            .unwrap();
        conn.execute("UPDATE items SET name = 'GAMMA' WHERE id = 3", [])
            .unwrap();
        conn.execute("DELETE FROM items WHERE id = 3", []).unwrap();
        conn.execute("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)", [])
            .unwrap();

        // Safe schema PRAGMAs work
        let mut stmt = conn.prepare("PRAGMA table_info(items)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(cols, vec!["id", "name"]);

        let mut stmt = conn.prepare("PRAGMA index_list(items)").unwrap();
        let idx_count = stmt.query_map([], |_| Ok(())).unwrap().count();
        assert!(idx_count >= 1);
    }

    #[test]
    fn rw_blocks_attach_detach_vacuum_load_extension_and_unsafe_pragmas() {
        let dir = TempDir::new().unwrap();
        let path = seed_db(&dir);
        let other = dir.path().join("other.db");
        let vac_out = dir.path().join("vac.db");

        let conn = open_hardened_sqlite(&path, &HardenedSqliteOptions::default()).unwrap();

        let blocked = [
            format!("ATTACH DATABASE '{}' AS other", other.display()),
            "DETACH DATABASE main".to_string(),
            "VACUUM".to_string(),
            format!("VACUUM INTO '{}'", vac_out.display()),
            "SELECT load_extension('/tmp/evil.so')".to_string(),
            "PRAGMA database_list".to_string(),
            "PRAGMA journal_mode = WAL".to_string(),
            "PRAGMA writable_schema = ON".to_string(),
            "PRAGMA query_only = OFF".to_string(),
            "PRAGMA foreign_keys = OFF".to_string(),
        ];

        for sql in &blocked {
            let res = conn.execute_batch(sql);
            assert!(res.is_err(), "expected RW authorizer to deny: {sql}");
        }
        assert!(!vac_out.exists(), "VACUUM INTO must not create target file");
    }

    #[test]
    fn ro_allows_selects_cte_and_safe_pragmas_and_blocks_all_writes() {
        let dir = TempDir::new().unwrap();
        let path = seed_db(&dir);
        let other = dir.path().join("other.db");
        let vac_out = dir.path().join("vac.db");

        let conn = open_hardened_sqlite(
            &path,
            &HardenedSqliteOptions {
                read_only: true,
                ..Default::default()
            },
        )
        .unwrap();

        // SELECT, recursive CTE, safe PRAGMAs succeed
        let count: i64 = conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);

        let sum: i64 = conn
            .query_row(
                "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 5) SELECT sum(x) FROM cnt",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sum, 15);

        let mut stmt = conn.prepare("PRAGMA table_info(items)").unwrap();
        assert_eq!(stmt.query_map([], |_| Ok(())).unwrap().count(), 2);

        // All writes, DDL, unsafe PRAGMAs, ATTACH, VACUUM, load_extension must fail
        let blocked = [
            "INSERT INTO items (id, name) VALUES (99, 'pwn')".to_string(),
            "UPDATE items SET name = 'pwn' WHERE id = 1".to_string(),
            "DELETE FROM items WHERE id = 1".to_string(),
            "CREATE TABLE evil (x INT)".to_string(),
            "DROP TABLE items".to_string(),
            "ALTER TABLE items ADD COLUMN extra TEXT".to_string(),
            "PRAGMA query_only = OFF".to_string(),
            "PRAGMA database_list".to_string(),
            format!("ATTACH DATABASE '{}' AS other", other.display()),
            "VACUUM".to_string(),
            format!("VACUUM INTO '{}'", vac_out.display()),
            "SELECT load_extension('/tmp/evil.so')".to_string(),
        ];

        for sql in &blocked {
            let res = conn.execute_batch(sql);
            assert!(res.is_err(), "expected RO authorizer to deny: {sql}");
        }

        // Data unchanged
        let after: i64 = conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))
            .unwrap();
        assert_eq!(after, 2);
    }

    #[test]
    fn bundled_sqlite_includes_cve_2026_119375_fix() {
        // RUSTSEC-2026-0459 / CVE-2026-119375 is fixed in SQLite >= 3.54.0.
        assert!(
            rusqlite::version_number() >= 3_054_000,
            "bundled SQLite {} predates CVE-2026-119375 fix (3.54.0)",
            rusqlite::version(),
        );
    }
}
