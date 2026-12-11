//! Native Database Studio service, ported from `server/internal/dbstudio/service.go`.
//!
//! Supports Vesper's built-in read-only Postgres (`vesper:local`, always
//! authenticated as `vesper_ro`), auto-discovered Custom App SQLite databases
//! (`custom-app:<slug>`), and user-saved Postgres (AES-256-GCM encrypted DSN)
//! and SQLite connections.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use futures_util::TryStreamExt;
use rusqlite::types::ValueRef;
use rusqlite::{Connection as SqliteConnection, Statement};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow};
use sqlx::{Column, Connection as SqlxConnection, Executor, PgPool, Row, TypeInfo, ValueRef as _};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::{SecretBox, SecretsError};
use vesper_db::READ_ONLY_ROLE;

use crate::customapps::sqlite_guard::{
    HardenedSqliteOptions, MAX_SQLITE_BYTES, open_hardened_sqlite,
};
use crate::dbstudio::types::{
    BUILTIN_VESPER_LOCAL_ID, CUSTOM_APP_PREFIX, ColumnSchema, Connection, ConnectionTestResult,
    CreateConnectionInput, DEFAULT_BROWSE_LIMIT, DEFAULT_MAX_ROWS, DEFAULT_TIMEOUT_MS,
    DRIVER_POSTGRES, DRIVER_SQLITE, ExplainNode, ExplainPlan, ForeignKeyEdge, IndexSchema,
    MAX_BROWSE_LIMIT, MAX_ROWS_CAP, MAX_TIMEOUT_MS, QueryRequest, QueryResult, SOURCE_BUILTIN,
    SOURCE_CUSTOM_APP, SOURCE_SAVED, SaveQueryInput, SavedQuery, SchemaGraph, TableSchema,
};

/// Native Database Studio service (Go `dbstudio.Service`).
#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub secrets: Option<Arc<SecretBox>>,
    /// Base database URL used to derive the `vesper_ro` password for `vesper:local`.
    pub database_url: Option<String>,
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("has_secrets", &self.secrets.is_some())
            .field("has_database_url", &self.database_url.is_some())
            .finish_non_exhaustive()
    }
}

struct ResolvedConn {
    id: String,
    saved_id: Option<Uuid>,
    source: String,
    driver: String,
    read_only_forced: bool,
    use_vesper_pool: bool,
    pg_dsn: String,
    sqlite_path: String,
    custom_app_id: Option<Uuid>,
}

impl Service {
    pub fn new(pool: PgPool, secrets: Option<Arc<SecretBox>>) -> Self {
        Self {
            pool,
            secrets,
            database_url: None,
        }
    }

    pub fn with_database_url(mut self, url: impl Into<String>) -> Self {
        self.database_url = Some(url.into());
        self
    }

    /// Lists the built-in Vesper read-only Postgres connection, auto-discovered
    /// Custom App SQLite databases, and user-saved connections.
    /// Raw DSNs and ciphertexts are never returned.
    pub async fn list_connections(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<Connection>, AppError> {
        let mut conns = vec![Connection {
            id: BUILTIN_VESPER_LOCAL_ID.to_string(),
            source: SOURCE_BUILTIN.to_string(),
            name: "Vesper Local Postgres".to_string(),
            driver: DRIVER_POSTGRES.to_string(),
            host_label: "embedded/local".to_string(),
            database_name: "vesper".to_string(),
            read_only_default: true,
            read_only_forced: true,
            color: "#6366f1".to_string(),
            size_bytes: 0,
            last_connected_at: None,
            last_error: String::new(),
            created_at: None,
            updated_at: None,
        }];

        // Auto-discover Custom Apps SQLite databases for this workspace & user.
        let app_rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT a.slug, a.name, COALESCE(d.size_bytes, COALESCE(octet_length(d.sqlite_bytes), 0))::bigint
             FROM custom_apps a
             LEFT JOIN custom_app_databases d ON d.app_id = a.id
             WHERE a.workspace_id = $1 AND a.user_id = $2
             ORDER BY a.name ASC",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: list custom apps: {e}")))?;

        for (slug, name, size_bytes) in app_rows {
            conns.push(Connection {
                id: format!("{CUSTOM_APP_PREFIX}{slug}"),
                source: SOURCE_CUSTOM_APP.to_string(),
                name: format!("{name} (App SQLite)"),
                driver: DRIVER_SQLITE.to_string(),
                host_label: format!("custom-app/{slug}"),
                database_name: format!("{slug}.db"),
                read_only_default: true,
                read_only_forced: false,
                color: "#10b981".to_string(),
                size_bytes,
                last_connected_at: None,
                last_error: String::new(),
                created_at: None,
                updated_at: None,
            });
        }

        // Saved user connections (never returning dsn_nonce or dsn_ciphertext).
        #[derive(sqlx::FromRow)]
        struct SavedRow {
            id: Uuid,
            name: String,
            driver: String,
            host_label: String,
            database_name: String,
            read_only_default: bool,
            color: String,
            last_connected_at: Option<DateTime<Utc>>,
            last_error: String,
            created_at: DateTime<Utc>,
            updated_at: DateTime<Utc>,
        }

        let saved_rows: Vec<SavedRow> = sqlx::query_as(
            "SELECT id, name, driver, host_label, database_name, read_only_default,
                    color, last_connected_at, last_error, created_at, updated_at
             FROM db_studio_connections
             WHERE workspace_id = $1 AND user_id = $2
             ORDER BY name ASC",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: list saved connections: {e}")))?;

        for row in saved_rows {
            conns.push(Connection {
                id: row.id.to_string(),
                source: SOURCE_SAVED.to_string(),
                name: row.name,
                driver: row.driver,
                host_label: row.host_label,
                database_name: row.database_name,
                read_only_default: row.read_only_default,
                read_only_forced: false,
                color: row.color,
                size_bytes: 0,
                last_connected_at: row.last_connected_at,
                last_error: row.last_error,
                created_at: Some(row.created_at),
                updated_at: Some(row.updated_at),
            });
        }

        Ok(conns)
    }

    /// Validates and persists a new Postgres (encrypted via Secrets) or SQLite connection.
    pub async fn create_connection(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: CreateConnectionInput,
    ) -> Result<Connection, AppError> {
        let name = input.name.trim().to_string();
        if name.is_empty() || name.len() > 120 {
            return Err(AppError::invalid("name", "must be 1–120 characters"));
        }
        let driver = input.driver.trim().to_ascii_lowercase();
        if driver != DRIVER_POSTGRES && driver != DRIVER_SQLITE {
            return Err(AppError::invalid(
                "driver",
                "must be 'postgres' or 'sqlite'",
            ));
        }

        let read_only_default = input.read_only_default.unwrap_or(true);
        let color_trimmed = input.color.trim();
        let color = if color_trimmed.is_empty() {
            "#0ea5e9".to_string()
        } else {
            color_trimmed.to_string()
        };

        let id = Uuid::now_v7();
        let host_label: String;
        let db_name: String;
        let mut dsn_nonce: Option<Vec<u8>> = None;
        let mut dsn_ciphertext: Option<Vec<u8>> = None;
        let mut sqlite_path = String::new();

        match driver.as_str() {
            DRIVER_POSTGRES => {
                let dsn = input.dsn.trim();
                if dsn.is_empty() {
                    return Err(AppError::invalid("dsn", "Postgres DSN is required"));
                }
                let sbox = self
                    .secrets
                    .as_deref()
                    .ok_or(AppError::NoSecretsKey(SecretsError::NoKey))?;
                let (h, d) = parse_postgres_dsn(dsn)
                    .map_err(|e| AppError::invalid("dsn", format!("invalid Postgres DSN: {e}")))?;
                host_label = h;
                db_name = d;
                let sealed = sbox
                    .seal(ws, &conn_secret_scope(id), dsn.as_bytes())
                    .map_err(|e| AppError::internal(format!("dbstudio: seal dsn: {e}")))?;
                dsn_nonce = Some(sealed.nonce);
                dsn_ciphertext = Some(sealed.ciphertext);
            }
            DRIVER_SQLITE => {
                let raw_path = input.sqlite_path.trim();
                let clean = validate_sqlite_path(raw_path)?;
                let p = Path::new(&clean);
                host_label = p
                    .parent()
                    .map(|par| par.to_string_lossy().into_owned())
                    .unwrap_or_default();
                db_name = p
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                sqlite_path = clean;
            }
            _ => unreachable!(),
        }

        let (created_at, updated_at): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
            "INSERT INTO db_studio_connections (
                id, workspace_id, user_id, name, driver, host_label, database_name,
                read_only_default, dsn_nonce, dsn_ciphertext, sqlite_path, color
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
             RETURNING created_at, updated_at",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .bind(&name)
        .bind(&driver)
        .bind(&host_label)
        .bind(&db_name)
        .bind(read_only_default)
        .bind(&dsn_nonce)
        .bind(&dsn_ciphertext)
        .bind(&sqlite_path)
        .bind(&color)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: create connection: {e}")))?;

        Ok(Connection {
            id: id.to_string(),
            source: SOURCE_SAVED.to_string(),
            name,
            driver,
            host_label,
            database_name: db_name,
            read_only_default,
            read_only_forced: false,
            color,
            size_bytes: 0,
            last_connected_at: None,
            last_error: String::new(),
            created_at: Some(created_at),
            updated_at: Some(updated_at),
        })
    }

    /// Removes a saved user connection.
    pub async fn delete_connection(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM db_studio_connections
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: delete connection: {e}")))?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Verifies connectivity to `conn_key`, records `last_connected_at` or
    /// `last_error` on saved connections, and returns latency + server version.
    pub async fn test_connection(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
    ) -> Result<ConnectionTestResult, AppError> {
        let rc = self.resolve_connection(ws, user_id, conn_key).await?;

        let start = Instant::now();
        let test_res = tokio::time::timeout(Duration::from_secs(10), async {
            match rc.driver.as_str() {
                DRIVER_POSTGRES => self.test_postgres(&rc).await,
                DRIVER_SQLITE => self.test_sqlite(&rc).await,
                other => Err(format!("unsupported driver {other:?}")),
            }
        })
        .await;

        let latency_ms = start.elapsed().as_millis() as i64;
        let conn_res: Result<String, String> = match test_res {
            Ok(inner) => inner,
            Err(_) => Err("connection test timed out".to_string()),
        };

        if let Some(saved_id) = rc.saved_id {
            match &conn_res {
                Ok(_) => {
                    let _ = sqlx::query(
                        "UPDATE db_studio_connections
                         SET last_connected_at = now(), last_error = '', updated_at = now()
                         WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
                    )
                    .bind(saved_id)
                    .bind(ws)
                    .bind(user_id)
                    .execute(&self.pool)
                    .await;
                }
                Err(err_msg) => {
                    let _ = sqlx::query(
                        "UPDATE db_studio_connections
                         SET last_error = $1, updated_at = now()
                         WHERE id = $2 AND workspace_id = $3 AND user_id = $4",
                    )
                    .bind(err_msg)
                    .bind(saved_id)
                    .bind(ws)
                    .bind(user_id)
                    .execute(&self.pool)
                    .await;
                }
            }
        }

        match conn_res {
            Ok(version) => Ok(ConnectionTestResult {
                ok: true,
                latency_ms,
                server_version: version,
                error: String::new(),
            }),
            Err(err_msg) => Ok(ConnectionTestResult {
                ok: false,
                latency_ms,
                server_version: String::new(),
                error: err_msg,
            }),
        }
    }

    async fn connect_postgres(&self, rc: &ResolvedConn) -> Result<PgConnection, String> {
        if rc.use_vesper_pool {
            // Always authenticate as the dedicated non-superuser read-only role
            // (vesper_ro) rather than using the pool's privileged role.
            let mut opts: PgConnectOptions = (*self.pool.connect_options()).clone();
            opts = opts.username(READ_ONLY_ROLE);
            let admin_pw = admin_password(self.database_url.as_deref());
            let ro_pw = read_only_role_password(&admin_pw);
            if !ro_pw.is_empty() {
                opts = opts.password(&ro_pw);
            }
            return PgConnection::connect_with(&opts)
                .await
                .map_err(|e| format!("connect {READ_ONLY_ROLE}: {e}"));
        }
        PgConnection::connect(&rc.pg_dsn)
            .await
            .map_err(|e| e.to_string())
    }

    async fn test_postgres(&self, rc: &ResolvedConn) -> Result<String, String> {
        let mut conn = self.connect_postgres(rc).await?;
        let version: String = sqlx::query_scalar("SELECT version()")
            .fetch_one(&mut conn)
            .await
            .map_err(|e| e.to_string())?;
        let _ = conn.close().await;
        Ok(version)
    }

    async fn test_sqlite(&self, rc: &ResolvedConn) -> Result<String, String> {
        let (path, tmp_dir) = self
            .materialize_sqlite_for_read(rc)
            .await
            .map_err(|e| e.to_string())?;
        let res = tokio::task::spawn_blocking(move || {
            let conn = open_hardened_sqlite(
                &path,
                &HardenedSqliteOptions {
                    read_only: true,
                    busy_timeout_ms: 2000,
                    ..Default::default()
                },
            )
            .map_err(|e| format!("dbstudio: sqlite init: {e}"))?;
            let version: String = conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(format!("SQLite {version}"))
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Some(dir) = tmp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        res
    }

    /// Introspects tables, columns, primary/foreign keys, indexes, and generates
    /// a compact `summary_ddl` suitable for LLM persona context.
    pub async fn inspect_schema(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
    ) -> Result<SchemaGraph, AppError> {
        let rc = self.resolve_connection(ws, user_id, conn_key).await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            match rc.driver.as_str() {
                DRIVER_POSTGRES => self.inspect_postgres_schema(&rc).await,
                DRIVER_SQLITE => self.inspect_sqlite_schema(&rc).await,
                other => Err(AppError::invalid(
                    "driver",
                    format!("unsupported driver {other:?}"),
                )),
            }
        })
        .await
        .map_err(|_| AppError::internal("dbstudio: inspect schema timed out"))?
    }

    async fn inspect_postgres_schema(&self, rc: &ResolvedConn) -> Result<SchemaGraph, AppError> {
        let mut sg = SchemaGraph {
            connection_id: rc.id.clone(),
            driver: DRIVER_POSTGRES.to_string(),
            tables: Vec::new(),
            foreign_keys: Vec::new(),
            summary_ddl: String::new(),
        };

        let mut conn = self
            .connect_postgres(rc)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: connect postgres: {e}")))?;
        let mut tx = conn
            .begin_with("BEGIN TRANSACTION READ ONLY")
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: begin inspect tx: {e}")))?;

        let mut table_idx: HashMap<(String, String), usize> = HashMap::new();

        // 1. Tables and views with pg_class row estimates.
        let t_rows: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT t.table_schema::text,
                    t.table_name::text,
                    CASE WHEN t.table_type = 'VIEW' THEN 'view' ELSE 'table' END AS kind,
                    GREATEST(COALESCE(c.reltuples, 0), 0)::bigint AS row_estimate
             FROM information_schema.tables t
             LEFT JOIN pg_namespace n ON n.nspname = t.table_schema
             LEFT JOIN pg_class c ON c.relnamespace = n.oid AND c.relname = t.table_name
             WHERE t.table_schema NOT IN ('pg_catalog', 'information_schema')
               AND t.table_schema NOT LIKE 'pg_toast%'
               AND t.table_schema NOT LIKE 'pg_temp%'
             ORDER BY t.table_schema, t.table_name",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: query tables: {e}")))?;

        for (schema, name, kind, row_estimate) in t_rows {
            table_idx.insert((schema.clone(), name.clone()), sg.tables.len());
            sg.tables.push(TableSchema {
                schema,
                name,
                kind,
                row_estimate,
                columns: Vec::new(),
                indexes: Vec::new(),
                ddl: String::new(),
            });
        }

        // 2. Primary keys.
        let pk_rows: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT n.nspname::text, c.relname::text, a.attname::text
             FROM pg_constraint con
             JOIN pg_class c ON c.oid = con.conrelid
             JOIN pg_namespace n ON n.oid = c.relnamespace
             JOIN unnest(con.conkey) WITH ORDINALITY AS k(attnum, ord) ON true
             JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum
             WHERE con.contype = 'p'
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: query primary keys: {e}")))?;

        let pk_set: HashSet<(String, String, String)> = pk_rows.into_iter().collect();

        // 3. Foreign keys.
        let fk_rows: Vec<(String, String, String, String, String, String, String)> =
            sqlx::query_as(
                "SELECT con.conname::text,
                        src_ns.nspname::text, src_cls.relname::text, src_att.attname::text,
                        dst_ns.nspname::text, dst_cls.relname::text, dst_att.attname::text
                 FROM pg_constraint con
                 JOIN pg_class src_cls ON src_cls.oid = con.conrelid
                 JOIN pg_namespace src_ns ON src_ns.oid = src_cls.relnamespace
                 JOIN pg_class dst_cls ON dst_cls.oid = con.confrelid
                 JOIN pg_namespace dst_ns ON dst_ns.oid = dst_cls.relnamespace
                 JOIN unnest(con.conkey) WITH ORDINALITY AS sk(attnum, ord) ON true
                 JOIN unnest(con.confkey) WITH ORDINALITY AS dk(attnum, ord) ON dk.ord = sk.ord
                 JOIN pg_attribute src_att ON src_att.attrelid = src_cls.oid AND src_att.attnum = sk.attnum
                 JOIN pg_attribute dst_att ON dst_att.attrelid = dst_cls.oid AND dst_att.attnum = dk.attnum
                 WHERE con.contype = 'f'
                   AND src_ns.nspname NOT IN ('pg_catalog', 'information_schema')
                 ORDER BY src_ns.nspname, src_cls.relname, con.conname, sk.ord",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: query foreign keys: {e}")))?;

        let mut fk_by_col: HashMap<(String, String, String), ForeignKeyEdge> = HashMap::new();
        for (
            constraint_name,
            from_schema,
            from_table,
            from_column,
            to_schema,
            to_table,
            to_column,
        ) in fk_rows
        {
            if !table_idx.contains_key(&(from_schema.clone(), from_table.clone())) {
                continue;
            }
            if !table_idx.contains_key(&(to_schema.clone(), to_table.clone())) {
                continue;
            }
            let fk = ForeignKeyEdge {
                constraint_name,
                from_schema: from_schema.clone(),
                from_table: from_table.clone(),
                from_column: from_column.clone(),
                to_schema,
                to_table,
                to_column,
            };
            sg.foreign_keys.push(fk.clone());
            fk_by_col.insert((from_schema, from_table, from_column), fk);
        }

        // 4. Columns.
        let c_rows: Vec<(String, String, String, String, bool, String)> = sqlx::query_as(
            "SELECT table_schema::text, table_name::text, column_name::text,
                    CASE
                      WHEN data_type = 'USER-DEFINED' THEN udt_name::text
                      WHEN data_type = 'ARRAY' THEN udt_name::text
                      ELSE data_type::text
                    END AS data_type,
                    (is_nullable = 'YES') AS nullable,
                    COALESCE(column_default, '')::text AS column_default
             FROM information_schema.columns
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema')
               AND table_schema NOT LIKE 'pg_toast%'
               AND table_schema NOT LIKE 'pg_temp%'
             ORDER BY table_schema, table_name, ordinal_position",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: query columns: {e}")))?;

        for (schema_name, table_name, col_name, data_type, nullable, default_value) in c_rows {
            let Some(&idx) = table_idx.get(&(schema_name.clone(), table_name.clone())) else {
                continue;
            };
            let ck = (schema_name.clone(), table_name, col_name.clone());
            let is_primary_key = pk_set.contains(&ck);
            let mut is_foreign_key = false;
            let mut references_table = String::new();
            let mut references_column = String::new();
            if let Some(fk) = fk_by_col.get(&ck) {
                is_foreign_key = true;
                if !fk.to_schema.is_empty() && fk.to_schema != schema_name {
                    references_table = format!("{}.{}", fk.to_schema, fk.to_table);
                } else {
                    references_table = fk.to_table.clone();
                }
                references_column = fk.to_column.clone();
            }
            if let Some(tbl) = sg.tables.get_mut(idx) {
                tbl.columns.push(ColumnSchema {
                    name: col_name,
                    data_type,
                    nullable,
                    default_value,
                    is_primary_key,
                    is_foreign_key,
                    references_table,
                    references_column,
                });
            }
        }

        // 5. Indexes.
        type PgIndexRow = (String, String, String, bool, bool, String, Vec<String>);
        let i_rows: Vec<PgIndexRow> = sqlx::query_as(
            "SELECT n.nspname::text, t.relname::text, i.relname::text,
                        ix.indisunique, ix.indisprimary,
                        pg_get_indexdef(ix.indexrelid)::text,
                        COALESCE(
                          (SELECT array_agg(a.attname::text ORDER BY ord)
                           FROM unnest(ix.indkey) WITH ORDINALITY AS k(attnum, ord)
                           JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = k.attnum),
                          ARRAY[]::text[]
                        ) AS cols
                 FROM pg_index ix
                 JOIN pg_class t ON t.oid = ix.indrelid
                 JOIN pg_class i ON i.oid = ix.indexrelid
                 JOIN pg_namespace n ON n.oid = t.relnamespace
                 WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
                   AND n.nspname NOT LIKE 'pg_toast%'
                   AND n.nspname NOT LIKE 'pg_temp%'
                 ORDER BY n.nspname, t.relname, i.relname",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: query indexes: {e}")))?;

        for (schema_name, table_name, name, unique, primary, definition, columns) in i_rows {
            if let Some(&t_idx) = table_idx.get(&(schema_name, table_name))
                && let Some(tbl) = sg.tables.get_mut(t_idx)
            {
                tbl.indexes.push(IndexSchema {
                    name,
                    columns,
                    unique,
                    primary,
                    definition,
                });
            }
        }

        let _ = tx.rollback().await;
        let _ = conn.close().await;

        let mut summary = String::new();
        for (i, tbl) in sg.tables.iter_mut().enumerate() {
            let ddl = format_table_ddl(tbl);
            tbl.ddl = ddl.clone();
            if i > 0 {
                summary.push_str("\n\n");
            }
            summary.push_str(&ddl);
        }
        sg.summary_ddl = summary;
        Ok(sg)
    }

    async fn inspect_sqlite_schema(&self, rc: &ResolvedConn) -> Result<SchemaGraph, AppError> {
        let (path, tmp_dir) = self.materialize_sqlite_for_read(rc).await?;
        let conn_id = rc.id.clone();
        let res = tokio::task::spawn_blocking(move || inspect_sqlite_file(&path, conn_id))
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: sqlite inspect task: {e}")))?;
        if let Some(dir) = tmp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        res
    }

    /// Executes SQL against `conn_key` with strict read-only and timeout/row-cap guards.
    pub async fn run_query(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
        req: QueryRequest,
    ) -> Result<QueryResult, AppError> {
        let sql_text = req.sql.trim().to_string();
        if sql_text.is_empty() {
            return Err(AppError::invalid("sql", "SQL query is empty"));
        }

        let rc = self.resolve_connection(ws, user_id, conn_key).await?;
        let effective_read_only = req.force_read_only || req.read_only || rc.read_only_forced;

        let max_rows = if req.max_rows == 0 {
            DEFAULT_MAX_ROWS
        } else {
            req.max_rows.min(MAX_ROWS_CAP)
        };
        let timeout_ms = if req.timeout_ms <= 0 {
            DEFAULT_TIMEOUT_MS
        } else {
            req.timeout_ms.min(MAX_TIMEOUT_MS)
        };

        let fut = async {
            match rc.driver.as_str() {
                DRIVER_POSTGRES => {
                    self.run_postgres_query(
                        &rc,
                        &sql_text,
                        effective_read_only,
                        max_rows,
                        timeout_ms,
                    )
                    .await
                }
                DRIVER_SQLITE => {
                    self.run_sqlite_query(&rc, &sql_text, effective_read_only, max_rows)
                        .await
                }
                other => Err(AppError::invalid(
                    "driver",
                    format!("unsupported driver {other:?}"),
                )),
            }
        };

        tokio::time::timeout(Duration::from_millis(timeout_ms as u64), fut)
            .await
            .map_err(|_| AppError::internal("dbstudio: query timed out"))?
    }

    async fn run_postgres_query(
        &self,
        rc: &ResolvedConn,
        sql_text: &str,
        read_only: bool,
        max_rows: usize,
        timeout_ms: i32,
    ) -> Result<QueryResult, AppError> {
        let mut out = QueryResult {
            columns: Vec::new(),
            column_types: Vec::new(),
            rows: Vec::new(),
            row_count: 0,
            total_estimate: 0,
            truncated: false,
            duration_ms: 0,
            read_only,
            rows_affected: 0,
        };

        let mut conn = self
            .connect_postgres(rc)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: connect postgres: {e}")))?;

        let begin_sql = if read_only {
            "BEGIN TRANSACTION READ ONLY"
        } else {
            "BEGIN TRANSACTION READ WRITE"
        };
        let mut tx = conn
            .begin_with(begin_sql)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: begin tx: {e}")))?;

        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET LOCAL statement_timeout = '{timeout_ms}ms'"
        )))
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: set statement_timeout: {e}")))?;

        let start = Instant::now();
        {
            let mut stream = tx.fetch_many(sqlx::raw_sql(sqlx::AssertSqlSafe(sql_text.to_owned())));
            let mut got_cols = false;
            while let Some(item) = stream.try_next().await.map_err(AppError::internal)? {
                match item {
                    sqlx::Either::Left(done) => {
                        out.rows_affected += done.rows_affected() as i64;
                    }
                    sqlx::Either::Right(row) => {
                        if !got_cols {
                            out.columns =
                                row.columns().iter().map(|c| c.name().to_string()).collect();
                            out.column_types = row
                                .columns()
                                .iter()
                                .map(|c| normalize_pg_type_name(c.type_info().name()))
                                .collect();
                            got_cols = true;
                        }
                        if out.rows.len() >= max_rows {
                            out.truncated = true;
                            break;
                        }
                        let mut vals = Vec::with_capacity(row.len());
                        for i in 0..row.len() {
                            vals.push(decode_pg_value(&row, i));
                        }
                        out.rows.push(vals);
                    }
                }
            }
        }

        out.row_count = out.rows.len();
        out.duration_ms = start.elapsed().as_millis() as i64;

        if read_only {
            let _ = tx.rollback().await;
        } else {
            tx.commit()
                .await
                .map_err(|e| AppError::internal(format!("dbstudio: commit tx: {e}")))?;
        }
        let _ = conn.close().await;
        Ok(out)
    }

    async fn run_sqlite_query(
        &self,
        rc: &ResolvedConn,
        sql_text: &str,
        read_only: bool,
        max_rows: usize,
    ) -> Result<QueryResult, AppError> {
        check_sqlite_blocked_tokens(sql_text)?;

        if rc.source == SOURCE_CUSTOM_APP && !read_only {
            return self
                .run_custom_app_sqlite_write(rc, sql_text, max_rows)
                .await;
        }

        let (path, tmp_dir) = self.materialize_sqlite_for_read(rc).await?;
        let sql_owned = sql_text.to_string();
        let res = tokio::task::spawn_blocking(move || {
            let conn = open_hardened_sqlite(
                &path,
                &HardenedSqliteOptions {
                    read_only,
                    busy_timeout_ms: 2000,
                    ..Default::default()
                },
            )
            .map_err(|e| AppError::internal(format!("dbstudio: sqlite init: {e}")))?;
            exec_sqlite_query_on_conn(&conn, &sql_owned, read_only, max_rows)
        })
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: sqlite query task: {e}")))?;

        if let Some(dir) = tmp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        res
    }

    async fn run_custom_app_sqlite_write(
        &self,
        rc: &ResolvedConn,
        sql_text: &str,
        max_rows: usize,
    ) -> Result<QueryResult, AppError> {
        let app_id = rc
            .custom_app_id
            .ok_or_else(|| AppError::internal("dbstudio: missing custom_app_id"))?;
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;

        sqlx::query(
            "INSERT INTO custom_app_databases (app_id)
             VALUES ($1)
             ON CONFLICT (app_id) DO NOTHING",
        )
        .bind(app_id)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        let db_bytes: Vec<u8> = sqlx::query_scalar(
            "SELECT sqlite_bytes FROM custom_app_databases WHERE app_id = $1 FOR UPDATE",
        )
        .bind(app_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        let sql_owned = sql_text.to_string();
        let (res, updated) = tokio::task::spawn_blocking(move || {
            let tmp = std::env::temp_dir().join(format!("vesper-dbstudio-sql-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&tmp).map_err(AppError::internal)?;
            let db_path = tmp.join("app.db");
            if !db_bytes.is_empty() {
                std::fs::write(&db_path, &db_bytes).map_err(AppError::internal)?;
            }

            let exec_res = (|| {
                let conn = open_hardened_sqlite(
                    &db_path,
                    &HardenedSqliteOptions {
                        read_only: false,
                        busy_timeout_ms: 2000,
                        ..Default::default()
                    },
                )
                .map_err(|e| AppError::internal(format!("dbstudio: sqlite init: {e}")))?;
                let res = exec_sqlite_query_on_conn(&conn, &sql_owned, false, max_rows)?;
                conn.close()
                    .map_err(|(_, e)| AppError::internal(format!("dbstudio: sqlite close: {e}")))?;
                let updated = match std::fs::read(&db_path) {
                    Ok(b) => b,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                    Err(e) => return Err(AppError::internal(e)),
                };
                Ok((res, updated))
            })();

            let _ = std::fs::remove_dir_all(&tmp);
            exec_res
        })
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: sqlite write task: {e}")))??;

        if updated.len() > MAX_SQLITE_BYTES {
            return Err(AppError::invalid(
                "sql",
                format!("app database exceeds {} MB limit", MAX_SQLITE_BYTES >> 20),
            ));
        }

        sqlx::query(
            "UPDATE custom_app_databases
             SET sqlite_bytes = $2, size_bytes = $3, updated_at = now()
             WHERE app_id = $1",
        )
        .bind(app_id)
        .bind(&updated)
        .bind(updated.len() as i32)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        tx.commit().await.map_err(AppError::internal)?;
        Ok(res)
    }

    /// Safely paginates a table or view after validating schema, table, and sort
    /// column against the live introspected schema (preventing SQL injection).
    #[allow(clippy::too_many_arguments)]
    pub async fn browse_table(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
        schema: &str,
        table: &str,
        limit: usize,
        offset: usize,
        sort_col: &str,
        sort_dir: &str,
    ) -> Result<QueryResult, AppError> {
        let table = table.trim();
        let schema = schema.trim();
        let sort_col = sort_col.trim();
        let sort_dir = sort_dir.trim().to_ascii_uppercase();

        if table.is_empty() {
            return Err(AppError::invalid("table", "table name is required"));
        }
        let sort_dir = if sort_dir.is_empty() {
            "ASC".to_string()
        } else {
            sort_dir
        };
        if sort_dir != "ASC" && sort_dir != "DESC" {
            return Err(AppError::invalid("sort_dir", "must be ASC or DESC"));
        }
        let limit = if limit == 0 {
            DEFAULT_BROWSE_LIMIT
        } else {
            limit.min(MAX_BROWSE_LIMIT)
        };

        let sg = self.inspect_schema(ws, user_id, conn_key).await?;

        let mut matched: Option<&TableSchema> = None;
        for t in &sg.tables {
            if t.name != table {
                continue;
            }
            if !schema.is_empty() {
                if t.schema == schema {
                    matched = Some(t);
                    break;
                }
                continue;
            }
            if matched.is_none() || t.schema == "public" || t.schema == "main" {
                matched = Some(t);
            }
        }
        let matched = matched
            .ok_or_else(|| AppError::invalid("table", format!("unknown table {table:?}")))?;

        if !sort_col.is_empty() && !matched.columns.iter().any(|c| c.name == sort_col) {
            return Err(AppError::invalid(
                "sort_col",
                format!("unknown column {sort_col:?} on table {:?}", matched.name),
            ));
        }

        let target_ref = if sg.driver == DRIVER_POSTGRES && !matched.schema.is_empty() {
            format!(
                "{}.{}",
                quote_ident(&matched.schema),
                quote_ident(&matched.name)
            )
        } else {
            quote_ident(&matched.name)
        };

        let mut q = String::from("SELECT ");
        if matched.columns.is_empty() {
            q.push('*');
        } else {
            for (i, c) in matched.columns.iter().enumerate() {
                if i > 0 {
                    q.push_str(", ");
                }
                q.push_str(&quote_ident(&c.name));
            }
        }
        q.push_str(" FROM ");
        q.push_str(&target_ref);
        if !sort_col.is_empty() {
            q.push_str(" ORDER BY ");
            q.push_str(&quote_ident(sort_col));
            q.push(' ');
            q.push_str(&sort_dir);
        }
        q.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));

        let mut res = self
            .run_query(
                ws,
                user_id,
                conn_key,
                QueryRequest {
                    sql: q,
                    read_only: true,
                    force_read_only: true,
                    max_rows: limit,
                    timeout_ms: 0,
                },
            )
            .await?;
        res.total_estimate = matched.row_estimate;
        Ok(res)
    }

    /// Produces a parsed execution plan tree and optimization hints for Postgres
    /// (`EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` in a rolled-back read-only tx)
    /// or SQLite (`EXPLAIN QUERY PLAN`).
    pub async fn explain_query(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
        sql_text: &str,
        analyze: bool,
    ) -> Result<ExplainPlan, AppError> {
        let cleaned = sql_text.trim().trim_end_matches(';').trim().to_string();
        if cleaned.is_empty() {
            return Err(AppError::invalid("sql", "SQL query is empty"));
        }

        let rc = self.resolve_connection(ws, user_id, conn_key).await?;

        tokio::time::timeout(Duration::from_secs(15), async {
            match rc.driver.as_str() {
                DRIVER_POSTGRES => self.explain_postgres(&rc, &cleaned, analyze).await,
                DRIVER_SQLITE => self.explain_sqlite(&rc, &cleaned).await,
                other => Err(AppError::invalid(
                    "driver",
                    format!("unsupported driver {other:?}"),
                )),
            }
        })
        .await
        .map_err(|_| AppError::internal("dbstudio: explain timed out"))?
    }

    async fn explain_postgres(
        &self,
        rc: &ResolvedConn,
        sql_text: &str,
        analyze: bool,
    ) -> Result<ExplainPlan, AppError> {
        let mut plan = ExplainPlan {
            driver: DRIVER_POSTGRES.to_string(),
            analyze,
            total_time_ms: 0.0,
            total_cost: 0.0,
            root: None,
            hints: Vec::new(),
            raw_text: String::new(),
        };

        let mut conn = self
            .connect_postgres(rc)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: connect postgres: {e}")))?;
        let mut tx = conn
            .begin_with("BEGIN TRANSACTION READ ONLY")
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: begin explain tx: {e}")))?;

        sqlx::raw_sql("SET LOCAL statement_timeout = '15000ms'")
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;

        let prefix = if analyze {
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) "
        } else {
            "EXPLAIN (FORMAT JSON) "
        };
        let full_sql = format!("{prefix}{sql_text}");

        let raw_val: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(full_sql.as_str()))
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?;

        let _ = tx.rollback().await;
        let _ = conn.close().await;

        let raw_str = serde_json::to_string(&raw_val).unwrap_or_default();
        plan.raw_text = raw_str;

        let parsed: Vec<PgExplainTop> = serde_json::from_value(raw_val)
            .map_err(|e| AppError::internal(format!("dbstudio: parse explain json: {e}")))?;
        let Some(top) = parsed.into_iter().next() else {
            return Err(AppError::internal("dbstudio: empty explain plan"));
        };

        let mut root = convert_pg_explain_node(top.plan);
        plan.total_cost = root.total_cost;
        if analyze {
            plan.total_time_ms = if top.execution_time > 0.0 {
                top.execution_time
            } else {
                root.actual_total_time_ms
            };
        }

        let mut hint_set = HashSet::new();
        annotate_pg_explain_node(
            &mut root,
            plan.total_time_ms,
            plan.total_cost,
            analyze,
            &mut plan.hints,
            &mut hint_set,
        );
        plan.root = Some(root);
        Ok(plan)
    }

    async fn explain_sqlite(
        &self,
        rc: &ResolvedConn,
        sql_text: &str,
    ) -> Result<ExplainPlan, AppError> {
        check_sqlite_blocked_tokens(sql_text)?;
        let (path, tmp_dir) = self.materialize_sqlite_for_read(rc).await?;
        let sql_owned = sql_text.to_string();

        let res = tokio::task::spawn_blocking(move || explain_sqlite_file(&path, &sql_owned))
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: sqlite explain task: {e}")))?;

        if let Some(dir) = tmp_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        res
    }

    /// Returns saved SQL queries for a workspace & user, optionally filtered by `connection_key`.
    pub async fn list_saved_queries(
        &self,
        ws: Uuid,
        user_id: Uuid,
        connection_key: &str,
    ) -> Result<Vec<SavedQuery>, AppError> {
        let connection_key = connection_key.trim();
        let rows = if !connection_key.is_empty() {
            sqlx::query_as::<_, SavedQuery>(
                "SELECT id, connection_key, title, description, sql_text,
                        last_run_ms, last_row_count, created_at, updated_at
                 FROM db_studio_saved_queries
                 WHERE workspace_id = $1 AND user_id = $2 AND connection_key = $3
                 ORDER BY updated_at DESC",
            )
            .bind(ws)
            .bind(user_id)
            .bind(connection_key)
            .fetch_all(&self.pool)
            .await
        } else {
            sqlx::query_as::<_, SavedQuery>(
                "SELECT id, connection_key, title, description, sql_text,
                        last_run_ms, last_row_count, created_at, updated_at
                 FROM db_studio_saved_queries
                 WHERE workspace_id = $1 AND user_id = $2
                 ORDER BY updated_at DESC",
            )
            .bind(ws)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
        };
        rows.map_err(|e| AppError::internal(format!("dbstudio: list saved queries: {e}")))
    }

    /// Creates a new saved query or updates an existing one when `input.id` is set.
    pub async fn save_query(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: SaveQueryInput,
    ) -> Result<SavedQuery, AppError> {
        let conn_key = input.connection_key.trim();
        let title = input.title.trim();
        let sql_text = input.sql_text.trim();
        if conn_key.is_empty() {
            return Err(AppError::invalid(
                "connection_key",
                "connection_key is required",
            ));
        }
        if title.is_empty() || title.len() > 160 {
            return Err(AppError::invalid("title", "must be 1–160 characters"));
        }
        if sql_text.is_empty() {
            return Err(AppError::invalid("sql_text", "sql_text is required"));
        }

        if let Some(id) = input.id.filter(|u| !u.is_nil()) {
            let updated = sqlx::query_as::<_, SavedQuery>(
                "UPDATE db_studio_saved_queries
                 SET connection_key = $4, title = $5, description = $6, sql_text = $7,
                     last_run_ms = $8, last_row_count = $9, updated_at = now()
                 WHERE id = $1 AND workspace_id = $2 AND user_id = $3
                 RETURNING id, connection_key, title, description, sql_text,
                           last_run_ms, last_row_count, created_at, updated_at",
            )
            .bind(id)
            .bind(ws)
            .bind(user_id)
            .bind(conn_key)
            .bind(title)
            .bind(input.description.trim())
            .bind(sql_text)
            .bind(input.last_run_ms)
            .bind(input.last_row_count)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: update saved query: {e}")))?;

            return updated.ok_or(AppError::NotFound);
        }

        let id = Uuid::now_v7();
        sqlx::query_as::<_, SavedQuery>(
            "INSERT INTO db_studio_saved_queries (
                id, workspace_id, user_id, connection_key, title, description,
                sql_text, last_run_ms, last_row_count
             ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, connection_key, title, description, sql_text,
                       last_run_ms, last_row_count, created_at, updated_at",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .bind(conn_key)
        .bind(title)
        .bind(input.description.trim())
        .bind(sql_text)
        .bind(input.last_run_ms)
        .bind(input.last_row_count)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: save query: {e}")))
    }

    /// Deletes a saved query by ID.
    pub async fn delete_saved_query(
        &self,
        ws: Uuid,
        user_id: Uuid,
        id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM db_studio_saved_queries
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: delete saved query: {e}")))?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    async fn resolve_connection(
        &self,
        ws: Uuid,
        user_id: Uuid,
        conn_key: &str,
    ) -> Result<ResolvedConn, AppError> {
        let conn_key = conn_key.trim();
        if conn_key.is_empty() {
            return Err(AppError::invalid(
                "connection_key",
                "connection key is required",
            ));
        }

        if conn_key == BUILTIN_VESPER_LOCAL_ID {
            return Ok(ResolvedConn {
                id: BUILTIN_VESPER_LOCAL_ID.to_string(),
                saved_id: None,
                source: SOURCE_BUILTIN.to_string(),
                driver: DRIVER_POSTGRES.to_string(),
                read_only_forced: true,
                use_vesper_pool: true,
                pg_dsn: String::new(),
                sqlite_path: String::new(),
                custom_app_id: None,
            });
        }

        if let Some(slug) = conn_key.strip_prefix(CUSTOM_APP_PREFIX) {
            if slug.is_empty() {
                return Err(AppError::NotFound);
            }
            let app_id: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM custom_apps
                 WHERE workspace_id = $1 AND user_id = $2 AND slug = $3",
            )
            .bind(ws)
            .bind(user_id)
            .bind(slug)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: lookup custom app: {e}")))?;

            let app_id = app_id.ok_or(AppError::NotFound)?;
            return Ok(ResolvedConn {
                id: conn_key.to_string(),
                saved_id: None,
                source: SOURCE_CUSTOM_APP.to_string(),
                driver: DRIVER_SQLITE.to_string(),
                read_only_forced: false,
                use_vesper_pool: false,
                pg_dsn: String::new(),
                sqlite_path: String::new(),
                custom_app_id: Some(app_id),
            });
        }

        let id = Uuid::parse_str(conn_key).map_err(|_| AppError::NotFound)?;
        type SavedConnSecretRow = (String, Option<Vec<u8>>, Option<Vec<u8>>, String);
        let row: Option<SavedConnSecretRow> = sqlx::query_as(
            "SELECT driver, dsn_nonce, dsn_ciphertext, sqlite_path
             FROM db_studio_connections
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| AppError::internal(format!("dbstudio: lookup saved connection: {e}")))?;

        let (driver, dsn_nonce, dsn_ciphertext, sqlite_path) = row.ok_or(AppError::NotFound)?;
        let mut rc = ResolvedConn {
            id: id.to_string(),
            saved_id: Some(id),
            source: SOURCE_SAVED.to_string(),
            driver: driver.clone(),
            read_only_forced: false,
            use_vesper_pool: false,
            pg_dsn: String::new(),
            sqlite_path: String::new(),
            custom_app_id: None,
        };

        match driver.as_str() {
            DRIVER_POSTGRES => {
                let sbox = self
                    .secrets
                    .as_deref()
                    .ok_or(AppError::NoSecretsKey(SecretsError::NoKey))?;
                let nonce = dsn_nonce.unwrap_or_default();
                let ct = dsn_ciphertext.unwrap_or_default();
                let pt = sbox
                    .open(ws, &conn_secret_scope(id), &nonce, &ct)
                    .map_err(AppError::from)?;
                rc.pg_dsn = String::from_utf8(pt).map_err(AppError::internal)?;
            }
            DRIVER_SQLITE => {
                rc.sqlite_path = sqlite_path;
            }
            _ => {}
        }
        Ok(rc)
    }

    async fn materialize_sqlite_for_read(
        &self,
        rc: &ResolvedConn,
    ) -> Result<(std::path::PathBuf, Option<std::path::PathBuf>), AppError> {
        if rc.source == SOURCE_CUSTOM_APP {
            let app_id = rc
                .custom_app_id
                .ok_or_else(|| AppError::internal("dbstudio: missing custom_app_id"))?;
            let db_bytes: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT sqlite_bytes FROM custom_app_databases WHERE app_id = $1",
            )
            .bind(app_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| AppError::internal(format!("dbstudio: read custom app db: {e}")))?;

            let tmp = std::env::temp_dir().join(format!("vesper-dbstudio-ro-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&tmp).map_err(AppError::internal)?;
            let db_path = tmp.join("app.db");
            if let Some(bytes) = db_bytes
                && !bytes.is_empty()
            {
                std::fs::write(&db_path, &bytes).map_err(AppError::internal)?;
            }
            return Ok((db_path, Some(tmp)));
        }

        Ok((std::path::PathBuf::from(&rc.sqlite_path), None))
    }
}

// --- SQLite inspection, execution, and explain helpers ---

fn inspect_sqlite_file(db_path: &Path, conn_id: String) -> Result<SchemaGraph, AppError> {
    let mut sg = SchemaGraph {
        connection_id: conn_id,
        driver: DRIVER_SQLITE.to_string(),
        tables: Vec::new(),
        foreign_keys: Vec::new(),
        summary_ddl: String::new(),
    };

    let conn = open_hardened_sqlite(
        db_path,
        &HardenedSqliteOptions {
            read_only: true,
            busy_timeout_ms: 2000,
            ..Default::default()
        },
    )
    .map_err(|e| AppError::internal(format!("dbstudio: sqlite init: {e}")))?;

    {
        let mut stmt = conn
            .prepare(
                "SELECT type, name, COALESCE(sql, '')
                 FROM sqlite_master
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
                 ORDER BY name ASC",
            )
            .map_err(|e| AppError::internal(format!("dbstudio: sqlite_master: {e}")))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| AppError::internal(format!("dbstudio: sqlite_master: {e}")))?;
        for row in rows {
            let (kind, name, ddl) = row.map_err(AppError::internal)?;
            sg.tables.push(TableSchema {
                schema: "main".to_string(),
                name,
                kind,
                row_estimate: 0,
                columns: Vec::new(),
                indexes: Vec::new(),
                ddl,
            });
        }
    }

    let mut summary = String::new();
    for (i, tbl) in sg.tables.iter_mut().enumerate() {
        let q_table = quote_ident(&tbl.name);

        let mut fk_by_col: HashMap<String, ForeignKeyEdge> = HashMap::new();
        if tbl.kind == "table"
            && let Ok(mut stmt) = conn.prepare(&format!("PRAGMA foreign_key_list({q_table})"))
            && let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
        {
            for row in rows.flatten() {
                let (id, seq, ref_table, from_col, to_col) = row;
                let fk = ForeignKeyEdge {
                    constraint_name: format!("fk_{}_{}_{}", tbl.name, id, seq),
                    from_schema: "main".to_string(),
                    from_table: tbl.name.clone(),
                    from_column: from_col.clone(),
                    to_schema: "main".to_string(),
                    to_table: ref_table,
                    to_column: to_col,
                };
                sg.foreign_keys.push(fk.clone());
                fk_by_col.insert(from_col, fk);
            }
        }

        // Columns.
        {
            let mut stmt = conn
                .prepare(&format!("PRAGMA table_info({q_table})"))
                .map_err(|e| {
                    AppError::internal(format!("dbstudio: pragma table_info({}): {e}", tbl.name))
                })?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .map_err(AppError::internal)?;
            for row in rows {
                let (name, data_type, not_null, dflt, pk) = row.map_err(AppError::internal)?;
                let mut col = ColumnSchema {
                    name: name.clone(),
                    data_type,
                    nullable: not_null == 0,
                    default_value: dflt.unwrap_or_default(),
                    is_primary_key: pk > 0,
                    is_foreign_key: false,
                    references_table: String::new(),
                    references_column: String::new(),
                };
                if let Some(fk) = fk_by_col.get(&name) {
                    col.is_foreign_key = true;
                    col.references_table = fk.to_table.clone();
                    col.references_column = fk.to_column.clone();
                }
                tbl.columns.push(col);
            }
        }

        // Indexes + row count.
        if tbl.kind == "table" {
            let mut raw_indexes: Vec<(String, bool, bool)> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA index_list({q_table})"))
                && let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, String>(3)? == "pk",
                    ))
                })
            {
                for row in rows.flatten() {
                    raw_indexes.push(row);
                }
            }
            for (idx_name, unique, primary) in raw_indexes {
                let mut cols = Vec::new();
                if let Ok(mut stmt) =
                    conn.prepare(&format!("PRAGMA index_info({})", quote_ident(&idx_name)))
                    && let Ok(rows) = stmt.query_map([], |r| r.get::<_, Option<String>>(2))
                {
                    for col_name in rows.flatten().flatten() {
                        cols.push(col_name);
                    }
                }
                tbl.indexes.push(IndexSchema {
                    name: idx_name,
                    columns: cols,
                    unique,
                    primary,
                    definition: String::new(),
                });
            }

            if let Ok(cnt) = conn.query_row(&format!("SELECT COUNT(*) FROM {q_table}"), [], |r| {
                r.get::<_, i64>(0)
            }) {
                tbl.row_estimate = cnt;
            }
        }

        if tbl.ddl.is_empty() {
            tbl.ddl = format_table_ddl(tbl);
        }
        if i > 0 {
            summary.push_str("\n\n");
        }
        summary.push_str(&tbl.ddl);
    }
    sg.summary_ddl = summary;
    Ok(sg)
}

fn exec_sqlite_query_on_conn(
    conn: &SqliteConnection,
    sql_text: &str,
    read_only: bool,
    max_rows: usize,
) -> Result<QueryResult, AppError> {
    let mut out = QueryResult {
        columns: Vec::new(),
        column_types: Vec::new(),
        rows: Vec::new(),
        row_count: 0,
        total_estimate: 0,
        truncated: false,
        duration_ms: 0,
        read_only,
        rows_affected: 0,
    };

    let statements = split_sqlite_statements(sql_text);
    if statements.is_empty() {
        return Err(AppError::invalid("sql", "SQL query is empty"));
    }

    let start = Instant::now();
    if read_only {
        for (idx, stmt_sql) in statements.iter().enumerate() {
            let mut stmt = conn.prepare(stmt_sql).map_err(AppError::internal)?;
            if idx + 1 == statements.len() {
                scan_sqlite_stmt(&mut stmt, max_rows, &mut out)?;
            } else {
                // Execute every earlier statement so authorizer checks all of them.
                let mut rows = stmt.query([]).map_err(AppError::internal)?;
                while rows.next().map_err(AppError::internal)?.is_some() {}
            }
        }
        out.row_count = out.rows.len();
        out.duration_ms = start.elapsed().as_millis() as i64;
        return Ok(out);
    }

    // Writable mode: execute inside an explicit transaction.
    conn.execute_batch("BEGIN").map_err(AppError::internal)?;
    let exec_res = (|| {
        let mut total_changes: i64 = 0;
        for (idx, stmt_sql) in statements.iter().enumerate() {
            let is_last = idx + 1 == statements.len();
            let returns_rows = sqlite_query_returns_rows(stmt_sql);
            let mut stmt = conn.prepare(stmt_sql).map_err(AppError::internal)?;
            if returns_rows || stmt.column_count() > 0 {
                if is_last {
                    scan_sqlite_stmt(&mut stmt, max_rows, &mut out)?;
                } else {
                    let mut rows = stmt.query([]).map_err(AppError::internal)?;
                    while rows.next().map_err(AppError::internal)?.is_some() {}
                }
            } else {
                let n = stmt.execute([]).map_err(AppError::internal)?;
                total_changes += n as i64;
            }
        }
        out.row_count = out.rows.len();
        out.rows_affected = total_changes;
        Ok(())
    })();

    match exec_res {
        Ok(()) => {
            conn.execute_batch("COMMIT").map_err(AppError::internal)?;
            out.duration_ms = start.elapsed().as_millis() as i64;
            Ok(out)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn scan_sqlite_stmt(
    stmt: &mut Statement<'_>,
    max_rows: usize,
    out: &mut QueryResult,
) -> Result<(), AppError> {
    let col_count = stmt.column_count();
    out.columns = (0..col_count)
        .map(|i| stmt.column_name(i).unwrap_or("").to_string())
        .collect();
    out.column_types = vec![String::new(); col_count];

    let mut rows = stmt.query([]).map_err(AppError::internal)?;
    while let Some(row) = rows.next().map_err(AppError::internal)? {
        if out.rows.len() >= max_rows {
            out.truncated = true;
            break;
        }
        let mut vals = Vec::with_capacity(col_count);
        for i in 0..col_count {
            let v = match row.get_ref(i).map_err(AppError::internal)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(n) => Value::from(n),
                ValueRef::Real(f) => serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or(Value::Null),
                ValueRef::Text(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
                ValueRef::Blob(b) => match std::str::from_utf8(b) {
                    Ok(s) => Value::String(s.to_string()),
                    Err(_) => Value::String(format!("0x{}", hex::encode(b))),
                },
            };
            vals.push(v);
        }
        out.rows.push(vals);
    }
    Ok(())
}

fn explain_sqlite_file(db_path: &Path, sql_text: &str) -> Result<ExplainPlan, AppError> {
    let mut plan = ExplainPlan {
        driver: DRIVER_SQLITE.to_string(),
        analyze: false,
        total_time_ms: 0.0,
        total_cost: 0.0,
        root: None,
        hints: Vec::new(),
        raw_text: String::new(),
    };

    let conn = open_hardened_sqlite(
        db_path,
        &HardenedSqliteOptions {
            read_only: true,
            busy_timeout_ms: 2000,
            ..Default::default()
        },
    )
    .map_err(|e| AppError::internal(format!("dbstudio: sqlite init: {e}")))?;

    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql_text}"))
        .map_err(AppError::internal)?;

    struct RawEqp {
        id: i64,
        parent: i64,
        detail: String,
    }
    let mut raw_rows = Vec::new();
    let mut raw_lines = Vec::new();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(AppError::internal)?;
    for row in rows {
        let (id, parent, detail) = row.map_err(AppError::internal)?;
        raw_lines.push(detail.clone());
        raw_rows.push(RawEqp { id, parent, detail });
    }
    plan.raw_text = raw_lines.join("\n");

    let mut node_map: HashMap<i64, ExplainNode> = HashMap::new();
    node_map.insert(
        0,
        ExplainNode {
            node_type: "QUERY PLAN".to_string(),
            relation_name: String::new(),
            alias: String::new(),
            index_name: String::new(),
            startup_cost: 0.0,
            total_cost: 0.0,
            plan_rows: 0.0,
            actual_rows: 0.0,
            actual_total_time_ms: 0.0,
            actual_loops: 0.0,
            shared_hit_blocks: 0,
            shared_read_blocks: 0,
            filter: String::new(),
            detail: String::new(),
            share_pct: 100.0,
            warnings: Vec::new(),
            children: Vec::new(),
        },
    );

    let mut order = Vec::with_capacity(raw_rows.len());
    let mut parents = HashMap::with_capacity(raw_rows.len());
    let mut hint_set = HashSet::new();

    for r in raw_rows {
        let (node_type, rel) = parse_sqlite_explain_detail(&r.detail);
        let mut warnings = Vec::new();
        if r.detail.trim().to_ascii_uppercase().starts_with("SCAN ") {
            let msg = format!("Full table scan ({}) — consider adding an index", r.detail);
            warnings.push(msg.clone());
            if hint_set.insert(msg.clone()) {
                plan.hints.push(msg);
            }
        }
        node_map.insert(
            r.id,
            ExplainNode {
                node_type,
                relation_name: rel,
                alias: String::new(),
                index_name: String::new(),
                startup_cost: 0.0,
                total_cost: 0.0,
                plan_rows: 0.0,
                actual_rows: 0.0,
                actual_total_time_ms: 0.0,
                actual_loops: 0.0,
                shared_hit_blocks: 0,
                shared_read_blocks: 0,
                filter: String::new(),
                detail: r.detail,
                share_pct: 0.0,
                warnings,
                children: Vec::new(),
            },
        );
        parents.insert(r.id, r.parent);
        order.push(r.id);
    }

    let mut children_by_parent: HashMap<i64, Vec<i64>> = HashMap::new();
    for &id in &order {
        let mut p = parents.get(&id).copied().unwrap_or(0);
        if !node_map.contains_key(&p) {
            p = 0;
        }
        children_by_parent.entry(p).or_default().push(id);
    }

    fn build_tree(
        id: i64,
        node_map: &HashMap<i64, ExplainNode>,
        children_by_parent: &HashMap<i64, Vec<i64>>,
    ) -> ExplainNode {
        let mut n = node_map.get(&id).cloned().unwrap_or(ExplainNode {
            node_type: "STEP".to_string(),
            relation_name: String::new(),
            alias: String::new(),
            index_name: String::new(),
            startup_cost: 0.0,
            total_cost: 0.0,
            plan_rows: 0.0,
            actual_rows: 0.0,
            actual_total_time_ms: 0.0,
            actual_loops: 0.0,
            shared_hit_blocks: 0,
            shared_read_blocks: 0,
            filter: String::new(),
            detail: String::new(),
            share_pct: 0.0,
            warnings: Vec::new(),
            children: Vec::new(),
        });
        if let Some(kids) = children_by_parent.get(&id) {
            n.children = kids
                .iter()
                .map(|&kid| build_tree(kid, node_map, children_by_parent))
                .collect();
        }
        n
    }

    plan.root = Some(build_tree(0, &node_map, &children_by_parent));
    Ok(plan)
}

#[derive(Debug, Deserialize)]
struct PgExplainTop {
    #[serde(rename = "Plan")]
    plan: PgExplainPlanNode,
    #[serde(rename = "Execution Time", default)]
    execution_time: f64,
}

#[derive(Debug, Deserialize)]
struct PgExplainPlanNode {
    #[serde(rename = "Node Type", default)]
    node_type: String,
    #[serde(rename = "Relation Name", default)]
    relation_name: String,
    #[serde(rename = "Alias", default)]
    alias: String,
    #[serde(rename = "Index Name", default)]
    index_name: String,
    #[serde(rename = "Startup Cost", default)]
    startup_cost: f64,
    #[serde(rename = "Total Cost", default)]
    total_cost: f64,
    #[serde(rename = "Plan Rows", default)]
    plan_rows: f64,
    #[serde(rename = "Actual Rows", default)]
    actual_rows: f64,
    #[serde(rename = "Actual Total Time", default)]
    actual_total_time: f64,
    #[serde(rename = "Actual Loops", default)]
    actual_loops: f64,
    #[serde(rename = "Shared Hit Blocks", default)]
    shared_hit_blocks: i64,
    #[serde(rename = "Shared Read Blocks", default)]
    shared_read_blocks: i64,
    #[serde(rename = "Filter", default)]
    filter: String,
    #[serde(rename = "Plans", default)]
    plans: Vec<PgExplainPlanNode>,
}

fn convert_pg_explain_node(n: PgExplainPlanNode) -> ExplainNode {
    ExplainNode {
        node_type: n.node_type,
        relation_name: n.relation_name,
        alias: n.alias,
        index_name: n.index_name,
        startup_cost: n.startup_cost,
        total_cost: n.total_cost,
        plan_rows: n.plan_rows,
        actual_rows: n.actual_rows,
        actual_total_time_ms: n.actual_total_time,
        actual_loops: n.actual_loops,
        shared_hit_blocks: n.shared_hit_blocks,
        shared_read_blocks: n.shared_read_blocks,
        filter: n.filter,
        detail: String::new(),
        share_pct: 0.0,
        warnings: Vec::new(),
        children: n.plans.into_iter().map(convert_pg_explain_node).collect(),
    }
}

fn annotate_pg_explain_node(
    n: &mut ExplainNode,
    total_time: f64,
    total_cost: f64,
    analyze: bool,
    hints: &mut Vec<String>,
    hint_set: &mut HashSet<String>,
) {
    if analyze && total_time > 0.0 {
        n.share_pct = ((n.actual_total_time_ms / total_time) * 1000.0).round() / 10.0;
    } else if total_cost > 0.0 {
        n.share_pct = ((n.total_cost / total_cost) * 1000.0).round() / 10.0;
    }

    let mut add_hint = |msg: String| {
        n.warnings.push(msg.clone());
        if hint_set.insert(msg.clone()) {
            hints.push(msg);
        }
    };

    let target = if !n.relation_name.is_empty() {
        n.relation_name.as_str()
    } else {
        n.alias.as_str()
    };
    if n.node_type == "Seq Scan"
        && (n.actual_rows >= 1000.0 || n.plan_rows >= 1000.0 || !n.filter.is_empty())
    {
        if !target.is_empty() {
            add_hint(format!(
                "Seq Scan on {target} — consider adding an index matching the filter"
            ));
        } else {
            add_hint("Seq Scan detected — consider adding an index".to_string());
        }
    }
    if analyze && n.plan_rows > 0.0 && n.actual_rows > 0.0 {
        let ratio = n.actual_rows / n.plan_rows;
        if !(0.1..10.0).contains(&ratio) {
            if !target.is_empty() {
                add_hint(format!(
                    "Row estimate skew on {target} (planned {:.0} vs actual {:.0}) — run ANALYZE",
                    n.plan_rows, n.actual_rows
                ));
            } else {
                add_hint(format!(
                    "Row estimate skew in {} (planned {:.0} vs actual {:.0})",
                    n.node_type, n.plan_rows, n.actual_rows
                ));
            }
        }
    }
    if n.shared_read_blocks > 100 {
        add_hint(format!(
            "High disk reads ({} blocks) in {}",
            n.shared_read_blocks, n.node_type
        ));
    }

    for child in &mut n.children {
        annotate_pg_explain_node(child, total_time, total_cost, analyze, hints, hint_set);
    }
}

fn parse_sqlite_explain_detail(detail: &str) -> (String, String) {
    let fields: Vec<&str> = detail.split_whitespace().collect();
    let Some(&first) = fields.first() else {
        return ("STEP".to_string(), String::new());
    };
    let upper0 = first.to_ascii_uppercase();
    match upper0.as_str() {
        "SCAN" | "SEARCH" => {
            let mut rel = fields.get(1).copied().unwrap_or("");
            if rel.eq_ignore_ascii_case("TABLE")
                && let Some(&third) = fields.get(2)
            {
                rel = third;
            }
            (upper0, rel.to_string())
        }
        _ => {
            if let Some(&second) = fields.get(1) {
                (format!("{first} {second}"), String::new())
            } else {
                (first.to_string(), String::new())
            }
        }
    }
}

fn conn_secret_scope(id: Uuid) -> String {
    format!("db-conn:{id}")
}

fn parse_postgres_dsn(dsn: &str) -> Result<(String, String), String> {
    if dsn.starts_with("postgres://") || dsn.starts_with("postgresql://") {
        let u = url::Url::parse(dsn).map_err(|e| e.to_string())?;
        let host = u.host_str().ok_or_else(|| "missing host".to_string())?;
        let host_label = match u.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        let db_name = u.path().trim_start_matches('/').to_string();
        return Ok((host_label, db_name));
    }
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    let host = opts.get_host();
    if host.is_empty() {
        return Err("missing host".to_string());
    }
    let port = opts.get_port();
    let host_label = if port > 0 {
        format!("{host}:{port}")
    } else {
        host.to_string()
    };
    let db_name = opts.get_database().unwrap_or_default().to_string();
    Ok((host_label, db_name))
}

fn validate_sqlite_path(raw: &str) -> Result<String, AppError> {
    if raw.is_empty() {
        return Err(AppError::invalid("sqlite_path", "SQLite path is required"));
    }
    if !Path::new(raw).is_absolute() {
        return Err(AppError::invalid("sqlite_path", "must be an absolute path"));
    }
    for seg in raw.split(['/', '\\']) {
        if seg == ".." {
            return Err(AppError::invalid(
                "sqlite_path",
                "path traversal ('..') is not allowed",
            ));
        }
    }
    Ok(raw.to_string())
}

fn quote_ident(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn format_table_ddl(t: &TableSchema) -> String {
    let mut b = String::new();
    let kind = if t.kind == "view" { "VIEW" } else { "TABLE" };
    let name = if !t.schema.is_empty() && t.schema != "public" && t.schema != "main" {
        format!("{}.{}", t.schema, t.name)
    } else {
        t.name.clone()
    };
    b.push_str("CREATE ");
    b.push_str(kind);
    b.push(' ');
    b.push_str(&name);
    b.push_str(" (\n");
    for (i, c) in t.columns.iter().enumerate() {
        b.push_str("  ");
        b.push_str(&c.name);
        b.push(' ');
        b.push_str(&c.data_type);
        if !c.nullable {
            b.push_str(" NOT NULL");
        }
        if c.is_primary_key {
            b.push_str(" PRIMARY KEY");
        }
        if c.is_foreign_key && !c.references_table.is_empty() {
            b.push_str(" REFERENCES ");
            b.push_str(&c.references_table);
            if !c.references_column.is_empty() {
                b.push('(');
                b.push_str(&c.references_column);
                b.push(')');
            }
        }
        if i + 1 < t.columns.len() {
            b.push(',');
        }
        b.push('\n');
    }
    b.push_str(");");
    b
}

fn normalize_pg_type_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn decode_pg_value(row: &PgRow, idx: usize) -> Value {
    let Ok(raw) = row.try_get_raw(idx) else {
        return Value::Null;
    };
    if raw.is_null() {
        return Value::Null;
    }
    let type_name = row
        .columns()
        .get(idx)
        .map(|c| c.type_info().name())
        .unwrap_or("");
    match type_name {
        "BOOL" => row
            .try_get::<bool, _>(idx)
            .map(Value::Bool)
            .unwrap_or(Value::Null),
        "INT2" => row
            .try_get::<i16, _>(idx)
            .map(Value::from)
            .unwrap_or(Value::Null),
        "INT4" => row
            .try_get::<i32, _>(idx)
            .map(Value::from)
            .unwrap_or(Value::Null),
        "INT8" => row
            .try_get::<i64, _>(idx)
            .map(Value::from)
            .unwrap_or(Value::Null),
        "FLOAT4" => row
            .try_get::<f32, _>(idx)
            .ok()
            .and_then(|f| serde_json::Number::from_f64(f64::from(f)))
            .map(Value::Number)
            .unwrap_or(Value::Null),
        "FLOAT8" => row
            .try_get::<f64, _>(idx)
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        "UUID" => row
            .try_get::<Uuid, _>(idx)
            .map(|u| Value::String(u.to_string()))
            .unwrap_or(Value::Null),
        "JSON" | "JSONB" => row.try_get::<Value, _>(idx).unwrap_or(Value::Null),
        "TIMESTAMPTZ" => row
            .try_get::<DateTime<Utc>, _>(idx)
            .map(|dt| Value::String(dt.to_rfc3339()))
            .unwrap_or(Value::Null),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(idx)
            .map(|dt| Value::String(dt.to_string()))
            .unwrap_or(Value::Null),
        "DATE" => row
            .try_get::<NaiveDate, _>(idx)
            .map(|d| Value::String(d.to_string()))
            .unwrap_or(Value::Null),
        "BYTEA" => match row.try_get::<Vec<u8>, _>(idx) {
            Ok(b) => match std::str::from_utf8(&b) {
                Ok(s) => Value::String(s.to_string()),
                Err(_) => Value::String(format!("0x{}", hex::encode(b))),
            },
            Err(_) => Value::Null,
        },
        _ => {
            if let Ok(s) = row.try_get::<String, _>(idx) {
                return Value::String(s);
            }
            if let Ok(s) = raw.as_str() {
                return Value::String(s.to_string());
            }
            if let Ok(b) = raw.as_bytes() {
                return match std::str::from_utf8(b) {
                    Ok(s) => Value::String(s.to_string()),
                    Err(_) => Value::String(format!("0x{}", hex::encode(b))),
                };
            }
            Value::Null
        }
    }
}

fn check_sqlite_blocked_tokens(sql_text: &str) -> Result<(), AppError> {
    let tokens = tokenize_sql_keywords(sql_text);
    let mut seen_vacuum = false;
    for tok in tokens {
        match tok.as_str() {
            "ATTACH" | "DETACH" | "LOAD_EXTENSION" => {
                return Err(AppError::invalid("sql", format!("{tok} is not allowed")));
            }
            "VACUUM" => seen_vacuum = true,
            "INTO" if seen_vacuum => {
                return Err(AppError::invalid("sql", "VACUUM INTO is not allowed"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn sqlite_query_returns_rows(sql_text: &str) -> bool {
    let tokens = tokenize_sql_keywords(sql_text);
    let Some(first) = tokens.first() else {
        return false;
    };
    if matches!(
        first.as_str(),
        "SELECT" | "EXPLAIN" | "PRAGMA" | "VALUES" | "WITH"
    ) {
        return true;
    }
    tokens.iter().any(|t| t == "RETURNING")
}

/// Extracts uppercase identifier/keyword tokens outside string literals and SQL comments.
pub(crate) fn tokenize_sql_keywords(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut tokens = Vec::new();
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
    tokens
}

/// Splits a SQL string on top-level `;` outside quotes, brackets, and comments.
fn split_sqlite_statements(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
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
        if c == b';' {
            let part = s[start..i].trim();
            if !part.is_empty() {
                out.push(part.to_string());
            }
            i += 1;
            start = i;
            continue;
        }
        i += 1;
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// Derives the `vesper_ro` role password identically to `vesper_db::readonly`.
fn read_only_role_password(admin_password: &str) -> String {
    if admin_password.is_empty() {
        return String::new();
    }
    let sum = Sha256::digest(format!("vesper-readonly-role-v1:{admin_password}").as_bytes());
    format!("vro_{}", hex::encode(&sum[..24]))
}

fn admin_password(database_url: Option<&str>) -> String {
    let from_url = database_url
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.password().map(percent_decode));
    from_url
        .or_else(|| std::env::var("PGPASSWORD").ok())
        .unwrap_or_default()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex_str) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(hex_str, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use tempfile::TempDir;
    use vesper_db::testdb::{self, TestDb};

    async fn seed_fixture(with_secrets: bool) -> Option<(Service, TestDb, Uuid, Uuid)> {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return None,
            Err(e) => panic!("{e}"),
        };

        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (name, slug)
             VALUES ('Studio WS', 'studio-' || gen_random_uuid()::text)
             RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash)
             VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x')
             RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        let sbox = if with_secrets {
            let key = [42u8; 32];
            let encoded = base64::engine::general_purpose::STANDARD.encode(key);
            SecretBox::new(&encoded).unwrap().map(Arc::new)
        } else {
            None
        };

        let svc = Service::new(db.pool.clone(), sbox).with_database_url(db.url.clone());
        Some((svc, db, ws_id, user_id))
    }

    fn make_sample_sqlite_bytes() -> Vec<u8> {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("sample.db");
        let conn = SqliteConnection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE projects (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE tasks (
                 id INTEGER PRIMARY KEY,
                 project_id INTEGER NOT NULL REFERENCES projects(id),
                 title TEXT NOT NULL,
                 done INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX idx_tasks_project ON tasks(project_id);
             INSERT INTO projects (id, name) VALUES (1, 'Apollo'), (2, 'Gemini');
             INSERT INTO tasks (id, project_id, title, done) VALUES
                 (10, 1, 'Launch', 1), (11, 1, 'Orbit', 0), (12, 2, 'Dock', 0);",
        )
        .unwrap();
        drop(conn);
        std::fs::read(&db_path).unwrap()
    }

    #[tokio::test]
    async fn builtin_vesper_local_read_only_enforcement() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let conns = svc.list_connections(ws, user_id).await.unwrap();
        assert!(!conns.is_empty());
        assert_eq!(conns[0].id, BUILTIN_VESPER_LOCAL_ID);
        assert!(conns[0].read_only_forced);

        let res = svc
            .run_query(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                QueryRequest {
                    sql: "SELECT id, name FROM workspaces LIMIT 5".to_string(),
                    read_only: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(res.read_only);
        assert!(res.row_count >= 1);
        assert_eq!(res.columns.len(), 2);

        for sql in [
            "CREATE TABLE should_not_exist (id int)",
            "INSERT INTO workspaces (name, slug) VALUES ('Bad', 'bad-slug')",
            "DELETE FROM workspaces",
        ] {
            let err = svc
                .run_query(
                    ws,
                    user_id,
                    BUILTIN_VESPER_LOCAL_ID,
                    QueryRequest {
                        sql: sql.to_string(),
                        read_only: false,
                        ..Default::default()
                    },
                )
                .await;
            assert!(err.is_err(), "expected mutation {sql:?} to fail");
        }

        let tr = svc
            .test_connection(ws, user_id, BUILTIN_VESPER_LOCAL_ID)
            .await
            .unwrap();
        assert!(tr.ok);
        assert!(tr.server_version.contains("PostgreSQL"));

        db.close().await;
    }

    #[tokio::test]
    async fn postgres_schema_introspection_and_explain() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let sg = svc
            .inspect_schema(ws, user_id, BUILTIN_VESPER_LOCAL_ID)
            .await
            .unwrap();
        assert_eq!(sg.driver, DRIVER_POSTGRES);
        assert!(!sg.tables.is_empty());

        let users = sg.tables.iter().find(|t| t.name == "users").unwrap();
        assert!(
            users
                .columns
                .iter()
                .any(|c| c.name == "id" && c.is_primary_key)
        );
        assert!(users.columns.iter().any(|c| c.name == "workspace_id"
            && c.is_foreign_key
            && c.references_table == "workspaces"));
        assert!(!sg.foreign_keys.is_empty());
        assert!(sg.summary_ddl.contains("CREATE TABLE users"));

        let plan = svc
            .explain_query(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "SELECT u.id, w.name
                 FROM users u
                 JOIN workspaces w ON w.id = u.workspace_id
                 WHERE u.email = 'alice@example.com'",
                true,
            )
            .await
            .unwrap();
        assert_eq!(plan.driver, DRIVER_POSTGRES);
        assert!(plan.analyze);
        let root = plan.root.as_ref().unwrap();
        assert!(!root.node_type.is_empty());
        assert!(plan.total_cost > 0.0);
        assert!(!root.children.is_empty());
        assert!(root.share_pct > 0.0);
        assert!(!plan.hints.is_empty());

        db.close().await;
    }

    #[tokio::test]
    async fn custom_app_sqlite_discovery_schema_explain_and_force_read_only() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let sqlite_bytes = make_sample_sqlite_bytes();
        let app_id: Uuid = sqlx::query_scalar(
            "INSERT INTO custom_apps (workspace_id, user_id, slug, name)
             VALUES ($1, $2, 'tracker', 'Project Tracker')
             RETURNING id",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();

        sqlx::query(
            "INSERT INTO custom_app_databases (app_id, sqlite_bytes, size_bytes)
             VALUES ($1, $2, $3)",
        )
        .bind(app_id)
        .bind(&sqlite_bytes)
        .bind(sqlite_bytes.len() as i32)
        .execute(&db.pool)
        .await
        .unwrap();

        let conns = svc.list_connections(ws, user_id).await.unwrap();
        let found = conns.iter().find(|c| c.id == "custom-app:tracker").unwrap();
        assert_eq!(found.source, SOURCE_CUSTOM_APP);
        assert_eq!(found.driver, DRIVER_SQLITE);
        assert_eq!(found.size_bytes, sqlite_bytes.len() as i64);

        let sg = svc
            .inspect_schema(ws, user_id, "custom-app:tracker")
            .await
            .unwrap();
        assert_eq!(sg.driver, DRIVER_SQLITE);
        assert_eq!(sg.tables.len(), 2);
        assert_eq!(sg.foreign_keys.len(), 1);
        assert_eq!(sg.foreign_keys[0].from_table, "tasks");
        assert_eq!(sg.foreign_keys[0].to_table, "projects");
        assert!(sg.summary_ddl.contains("CREATE TABLE tasks"));

        let plan = svc
            .explain_query(
                ws,
                user_id,
                "custom-app:tracker",
                "SELECT * FROM tasks WHERE title = 'Orbit'",
                false,
            )
            .await
            .unwrap();
        assert_eq!(plan.driver, DRIVER_SQLITE);
        assert!(!plan.root.as_ref().unwrap().children.is_empty());
        assert!(!plan.hints.is_empty());

        // ForceReadOnly blocks mutations
        assert!(
            svc.run_query(
                ws,
                user_id,
                "custom-app:tracker",
                QueryRequest {
                    sql: "INSERT INTO projects (id, name) VALUES (99, 'Blocked')".to_string(),
                    read_only: false,
                    force_read_only: true,
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );

        // ATTACH blocked
        assert!(
            svc.run_query(
                ws,
                user_id,
                "custom-app:tracker",
                QueryRequest {
                    sql: "ATTACH DATABASE '/tmp/x.db' AS x".to_string(),
                    read_only: true,
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );

        // Writable mode persists updated bytes back to custom_app_databases
        let w_res = svc
            .run_query(
                ws,
                user_id,
                "custom-app:tracker",
                QueryRequest {
                    sql: "INSERT INTO projects (id, name) VALUES (3, 'Mercury')".to_string(),
                    read_only: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!w_res.read_only);
        assert_eq!(w_res.rows_affected, 1);

        let check = svc
            .run_query(
                ws,
                user_id,
                "custom-app:tracker",
                QueryRequest {
                    sql: "SELECT name FROM projects WHERE id = 3".to_string(),
                    read_only: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(check.row_count, 1);
        assert_eq!(check.rows[0][0], Value::String("Mercury".to_string()));

        db.close().await;
    }

    #[tokio::test]
    async fn encrypted_saved_postgres_connection_lifecycle() {
        let Some((svc_no_key, db1, ws1, user1)) = seed_fixture(false).await else {
            return;
        };
        let err = svc_no_key
            .create_connection(
                ws1,
                user1,
                CreateConnectionInput {
                    name: "Prod RO".to_string(),
                    driver: DRIVER_POSTGRES.to_string(),
                    dsn: "postgres://user:supersecret@db.example.com:5432/prod".to_string(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NoSecretsKey(_)));
        db1.close().await;

        let Some((svc, db, ws, user_id)) = seed_fixture(true).await else {
            return;
        };
        let created = svc
            .create_connection(
                ws,
                user_id,
                CreateConnectionInput {
                    name: "Self Postgres".to_string(),
                    driver: DRIVER_POSTGRES.to_string(),
                    dsn: db.url.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!created.host_label.contains('@'));
        assert!(!created.database_name.is_empty());

        let tr = svc.test_connection(ws, user_id, &created.id).await.unwrap();
        assert!(tr.ok);
        assert!(tr.server_version.contains("PostgreSQL"));

        let q = svc
            .run_query(
                ws,
                user_id,
                &created.id,
                QueryRequest {
                    sql: "SELECT 42 AS answer".to_string(),
                    read_only: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(q.row_count, 1);

        let conns = svc.list_connections(ws, user_id).await.unwrap();
        let found = conns.iter().find(|c| c.id == created.id).unwrap();
        assert!(found.last_connected_at.is_some());

        // SQLite path traversal rejected
        assert!(
            svc.create_connection(
                ws,
                user_id,
                CreateConnectionInput {
                    name: "Bad SQLite".to_string(),
                    driver: DRIVER_SQLITE.to_string(),
                    sqlite_path: "/tmp/../etc/passwd".to_string(),
                    ..Default::default()
                },
            )
            .await
            .is_err()
        );

        let conn_uuid = Uuid::parse_str(&created.id).unwrap();
        svc.delete_connection(ws, user_id, conn_uuid).await.unwrap();
        let err = svc
            .delete_connection(ws, user_id, conn_uuid)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::NotFound));

        db.close().await;
    }

    #[tokio::test]
    async fn saved_queries_crud_and_browse_table_sqli_rejection() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let saved = svc
            .save_query(
                ws,
                user_id,
                SaveQueryInput {
                    id: None,
                    connection_key: BUILTIN_VESPER_LOCAL_ID.to_string(),
                    title: "List Workspaces".to_string(),
                    description: "Top workspaces".to_string(),
                    sql_text: "SELECT id, name FROM workspaces".to_string(),
                    last_run_ms: 12,
                    last_row_count: 1,
                },
            )
            .await
            .unwrap();

        let updated = svc
            .save_query(
                ws,
                user_id,
                SaveQueryInput {
                    id: Some(saved.id),
                    connection_key: BUILTIN_VESPER_LOCAL_ID.to_string(),
                    title: "List Workspaces v2".to_string(),
                    description: String::new(),
                    sql_text: "SELECT id, slug FROM workspaces".to_string(),
                    last_run_ms: 8,
                    last_row_count: 1,
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(updated.title, "List Workspaces v2");

        let list = svc
            .list_saved_queries(ws, user_id, BUILTIN_VESPER_LOCAL_ID)
            .await
            .unwrap();
        assert_eq!(list.len(), 1);

        svc.delete_saved_query(ws, user_id, saved.id).await.unwrap();
        assert!(matches!(
            svc.delete_saved_query(ws, user_id, saved.id).await,
            Err(AppError::NotFound)
        ));

        let browse = svc
            .browse_table(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "public",
                "users",
                10,
                0,
                "email",
                "ASC",
            )
            .await
            .unwrap();
        assert_eq!(browse.row_count, 1);

        assert!(matches!(
            svc.browse_table(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "public",
                "users; DROP TABLE users--",
                10,
                0,
                "",
                ""
            )
            .await,
            Err(AppError::Invalid { .. })
        ));
        assert!(matches!(
            svc.browse_table(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "public",
                "users",
                10,
                0,
                "email; DROP TABLE users--",
                "ASC"
            )
            .await,
            Err(AppError::Invalid { .. })
        ));
        assert!(matches!(
            svc.browse_table(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "public",
                "users",
                10,
                0,
                "email",
                "ASC; DROP TABLE users"
            )
            .await,
            Err(AppError::Invalid { .. })
        ));

        db.close().await;
    }

    #[tokio::test]
    async fn vesper_local_blocks_superuser_escapes_and_sensitive_tables() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let res = svc
            .run_query(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                QueryRequest {
                    sql: "SELECT current_user, current_setting('is_superuser')".to_string(),
                    read_only: true,
                    force_read_only: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(res.rows.len(), 1);
        assert_eq!(res.rows[0][0], Value::String("vesper_ro".to_string()));
        assert_eq!(res.rows[0][1], Value::String("off".to_string()));

        for sql in [
            "SELECT pg_read_file('/etc/passwd')",
            "SELECT pg_ls_dir('/')",
            "COPY (SELECT 1) TO PROGRAM 'true'",
            "RESET ROLE; SELECT pg_read_file('/etc/passwd')",
            "SET ROLE vesper",
            "SELECT * FROM secrets",
            "SELECT * FROM sign_ins",
            "SELECT * FROM agent_tokens",
            "SELECT * FROM browser_sessions",
            "SELECT * FROM db_studio_connections",
            "SELECT * FROM user_secrets",
            "SELECT * FROM connectors",
            "SELECT password_hash FROM users",
            "SELECT * FROM users",
            "SELECT execution_token FROM runs",
            "SELECT execution_token FROM run_turns",
        ] {
            let r = svc
                .run_query(
                    ws,
                    user_id,
                    BUILTIN_VESPER_LOCAL_ID,
                    QueryRequest {
                        sql: sql.to_string(),
                        read_only: true,
                        force_read_only: true,
                        ..Default::default()
                    },
                )
                .await;
            assert!(r.is_err(), "expected {sql:?} to be denied on vesper:local");
        }

        let browse = svc
            .browse_table(
                ws,
                user_id,
                BUILTIN_VESPER_LOCAL_ID,
                "public",
                "users",
                10,
                0,
                "email",
                "ASC",
            )
            .await
            .unwrap();
        assert!(!browse.columns.iter().any(|c| c == "password_hash"));

        db.close().await;
    }

    #[tokio::test]
    async fn sqlite_hardening_blocks_attach_bracket_bypass_vacuum_into_and_query_only_disable() {
        let Some((svc, db, ws, user_id)) = seed_fixture(false).await else {
            return;
        };

        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("saved.db");
        std::fs::write(&db_path, make_sample_sqlite_bytes()).unwrap();
        let other_path = dir.path().join("other.db");
        {
            let other_conn = SqliteConnection::open(&other_path).unwrap();
            other_conn
                .execute_batch(
                    "CREATE TABLE host_secrets (val TEXT); INSERT INTO host_secrets VALUES ('leaked');",
                )
                .unwrap();
        }
        let out_path = dir.path().join("vacuum-out.db");

        let conn = svc
            .create_connection(
                ws,
                user_id,
                CreateConnectionInput {
                    name: "Local SQLite".to_string(),
                    driver: DRIVER_SQLITE.to_string(),
                    sqlite_path: db_path.to_string_lossy().into_owned(),
                    read_only_default: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let ro_attacks = [
            "PRAGMA query_only = OFF; INSERT INTO projects (id, name) VALUES (99, 'pwn')"
                .to_string(),
            format!(
                "SELECT 1 AS [a'b]; ATTACH '{}' AS y; SELECT * FROM y.host_secrets; --'",
                other_path.display()
            ),
            format!("CREATE TABLE t(x); VACUUM INTO '{}'", out_path.display()),
            format!("VACUUM main INTO '{}'", out_path.display()),
            "INSERT INTO projects (id, name) VALUES (99, 'pwn')".to_string(),
        ];
        for q in &ro_attacks {
            let r = svc
                .run_query(
                    ws,
                    user_id,
                    &conn.id,
                    QueryRequest {
                        sql: q.clone(),
                        read_only: true,
                        force_read_only: true,
                        ..Default::default()
                    },
                )
                .await;
            assert!(r.is_err(), "RO SQLite allowed: {q}");
        }

        let rw_attacks = [
            format!(
                "SELECT 1 AS [a'b]; ATTACH '{}' AS y; SELECT * FROM y.host_secrets; --'",
                other_path.display()
            ),
            format!(
                "CREATE TABLE tmp_x(a); VACUUM INTO '{}'",
                out_path.display()
            ),
        ];
        for q in &rw_attacks {
            let r = svc
                .run_query(
                    ws,
                    user_id,
                    &conn.id,
                    QueryRequest {
                        sql: q.clone(),
                        read_only: false,
                        ..Default::default()
                    },
                )
                .await;
            assert!(r.is_err(), "RW SQLite allowed: {q}");
        }
        assert!(!out_path.exists());

        let count_res = svc
            .run_query(
                ws,
                user_id,
                &conn.id,
                QueryRequest {
                    sql: "SELECT count(*) FROM projects".to_string(),
                    read_only: true,
                    force_read_only: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(count_res.rows[0][0], Value::from(2));

        db.close().await;
    }
}
