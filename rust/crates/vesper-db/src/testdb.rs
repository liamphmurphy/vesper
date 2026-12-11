//! Throwaway databases for integration tests (feature `testdb`), ported from
//! `server/internal/testdb`.
//!
//! [`new`] clones a template database migrated once per migration set and
//! shared by every test process on the server, which is far faster than
//! migrating each test's database; [`new_unmigrated`]
//! gives an empty one. Both read `TEST_DATABASE_URL` (a Postgres server the
//! tests may create databases on).
//!
//! Without `TEST_DATABASE_URL` they return [`TestDbError::Unset`]; inside a
//! Vesper run or on CI they return [`TestDbError::Required`] instead, as
//! Go's `requiredBy` fails rather than skips there. A test may treat
//! `Unset` as a skip (see [`TestDbError::is_skip`]) and `.expect()` the rest.
//!
//! # Lifetimes
//!
//! - The template is built on a dedicated thread with its own runtime, so it
//!   works across `#[tokio::test]` runtimes. That thread keeps a "keeper"
//!   connection open whose `application_name` is the template's name for the
//!   life of the process: sweeps leave the template alone while any process
//!   using it lives and drop it once they have all exited (even if killed).
//!   Unlike Go's per-binary template, it is named by a hash of the embedded
//!   migrations and built once under an advisory lock, because cargo-nextest
//!   runs every test in its own process; binaries built from different
//!   migrations still get different templates on one server.
//! - Each clone is dropped by [`TestDb::close`]. Prefer awaiting it; if a
//!   `TestDb` is dropped without it (a failed assertion), `Drop` drops the
//!   database `WITH (FORCE)` on a short-lived helper thread.

use std::time::Duration;

use rand::Rng as _;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPool};
use sqlx::{ConnectOptions as _, Connection as _};
use tokio::sync::OnceCell;

const TEMPLATE_PREFIX: &str = "testdb_tmpl_";

/// Why a test database couldn't be made.
#[derive(Debug, thiserror::Error)]
pub enum TestDbError {
    /// `TEST_DATABASE_URL` is unset and nothing requires database tests.
    #[error("TEST_DATABASE_URL not set")]
    Unset,
    /// `TEST_DATABASE_URL` is unset in a Vesper run or on CI.
    #[error(
        "testdb: TEST_DATABASE_URL is not set, and {0} requires database tests to run. \
         Start Postgres 17 (e.g. `docker run -d --name pg -e POSTGRES_PASSWORD=pg -p 5432 postgres:17-alpine`) \
         and point TEST_DATABASE_URL at it"
    )]
    Required(&'static str),
    #[error("testdb: template: {0}")]
    Template(String),
    #[error("testdb: {0}")]
    Db(String),
}

impl TestDbError {
    /// True when the test may skip rather than fail.
    pub fn is_skip(&self) -> bool {
        matches!(self, Self::Unset)
    }
}

/// What requires database tests to run rather than skip (Go's `requiredBy`).
fn required_by() -> Option<&'static str> {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("VESPER_RUN_ID") || set("LAZYAGENTS_RUN_ID") {
        Some("a Vesper run")
    } else if set("CI") {
        Some("CI")
    } else {
        None
    }
}

fn base_url() -> Result<String, TestDbError> {
    match std::env::var("TEST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => Ok(url),
        _ => Err(required_by().map_or(TestDbError::Unset, TestDbError::Required)),
    }
}

/// A database a test owns. Close it with [`TestDb::close`].
pub struct TestDb {
    pub pool: PgPool,
    /// The URL `pool` was opened with.
    pub url: String,
    name: String,
    base: String,
    closed: bool,
}

impl std::fmt::Debug for TestDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestDb")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl TestDb {
    /// The database's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Closes the pool and drops the database.
    pub async fn close(mut self) {
        self.closed = true;
        self.pool.close().await;
        let _ = drop_database(&self.base, &self.name).await;
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        // No runtime to await on here (it may be a current-thread one that
        // is shutting down), so drop the database from a helper thread with
        // its own runtime. FORCE ends the pool's connections server-side.
        let (base, name) = (self.base.clone(), self.name.clone());
        let handle = std::thread::spawn(move || {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let _ = rt.block_on(drop_database(&base, &name));
            }
        });
        let _ = handle.join();
    }
}

async fn drop_database(base: &str, name: &str) -> Result<(), sqlx::Error> {
    let fut = async {
        let mut conn = PgConnection::connect(base).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            ident(name)
        )))
        .execute(&mut conn)
        .await?;
        conn.close().await
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
}

/// A migrated database cloned from this process's template.
pub async fn new() -> Result<TestDb, TestDbError> {
    create(true).await
}

/// An empty database, as a fresh machine has it, for tests of code that
/// migrates itself.
pub async fn new_unmigrated() -> Result<TestDb, TestDbError> {
    create(false).await
}

async fn create(migrate: bool) -> Result<TestDb, TestDbError> {
    let base = base_url()?;
    let name = random_name("test_");
    let mut create_sql = format!("CREATE DATABASE {}", ident(&name));
    if migrate {
        // Await the template (its own 2m budget) before the 30s clone budget.
        let template = migrated_template(&base).await?;
        create_sql.push_str(&format!(" TEMPLATE {}", ident(&template)));
    }
    let db_err = |e: sqlx::Error| TestDbError::Db(e.to_string());
    let setup = async {
        let mut admin = PgConnection::connect(&base).await.map_err(db_err)?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(create_sql))
            .execute(&mut admin)
            .await
            .map_err(db_err)?;
        // The database is thrown away, so commits needn't wait for WAL
        // flushes. Clones don't inherit the template's settings.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE {} SET synchronous_commit = off",
            ident(&name)
        )))
        .execute(&mut admin)
        .await
        .map_err(db_err)?;
        let _ = admin.close().await;
        let url = db_url(&base, &name)?;
        let pool = crate::open(&url, Duration::from_secs(30))
            .await
            .map_err(|e| TestDbError::Db(e.to_string()))?;
        Ok::<_, TestDbError>((pool, url))
    };
    match tokio::time::timeout(Duration::from_secs(30), setup).await {
        Ok(Ok((pool, url))) => Ok(TestDb {
            pool,
            url,
            name,
            base,
            closed: false,
        }),
        Ok(Err(e)) => {
            let _ = drop_database(&base, &name).await;
            Err(e)
        }
        Err(_) => {
            let _ = drop_database(&base, &name).await;
            Err(TestDbError::Db(
                "timed out creating the database".to_owned(),
            ))
        }
    }
}

static TEMPLATE: OnceCell<Result<String, String>> = OnceCell::const_new();

async fn migrated_template(base: &str) -> Result<String, TestDbError> {
    TEMPLATE
        .get_or_init(|| build_template_on_keeper_thread(base.to_owned()))
        .await
        .clone()
        .map_err(TestDbError::Template)
}

/// Builds the template on a thread that then holds its keeper connection
/// until the process exits.
async fn build_template_on_keeper_thread(base: String) -> Result<String, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("testdb-keeper".to_owned())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    return;
                }
            };
            rt.block_on(async move {
                match tokio::time::timeout(Duration::from_secs(120), build_template(&base)).await {
                    Ok(Ok((name, keeper))) => {
                        let _ = tx.send(Ok(name));
                        // Hold the keeper for the life of the process.
                        let _keeper = keeper;
                        std::future::pending::<()>().await;
                    }
                    Ok(Err(e)) => {
                        let _ = tx.send(Err(e));
                    }
                    Err(_) => {
                        let _ = tx.send(Err("timed out building the template".to_owned()));
                    }
                }
            });
        });
    if let Err(e) = spawned {
        return Err(e.to_string());
    }
    rx.await.map_err(|_| "keeper thread exited".to_owned())?
}

/// Serializes template builds across processes on one server.
const TEMPLATE_LOCK_ID: i64 = 0x7465_7374_6462; // "testdb"

/// Marks a template whose migrations all applied; a database with the
/// template's name but without it is a build a killed process left behind.
const TEMPLATE_COMPLETE: &str = "testdb: migrated";

/// The template's name: one per migration set, so every test process on a
/// server shares it. cargo-nextest runs each test in its own process, and
/// migrating a template per process would cost every test a full migration.
fn template_name() -> String {
    use sha2::{Digest as _, Sha256};
    let mut h = Sha256::new();
    for m in crate::migrate::MIGRATIONS {
        h.update(m.name.as_bytes());
        h.update([0]);
        h.update(m.sql.as_bytes());
        h.update([0]);
    }
    format!("{TEMPLATE_PREFIX}{}", &hex::encode(h.finalize())[..16])
}

async fn build_template(base: &str) -> Result<(String, PgConnection), String> {
    let name = template_name();
    let options: PgConnectOptions = base.parse().map_err(|e: sqlx::Error| e.to_string())?;
    // The keeper connects before the template is used, so no sweep can see
    // the template without a keeper while this process relies on it.
    let mut keeper = options
        .application_name(&name)
        .connect()
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(TEMPLATE_LOCK_ID)
        .execute(&mut keeper)
        .await
        .map_err(|e| e.to_string())?;
    let built = ensure_template(base, &name, &mut keeper).await;
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(TEMPLATE_LOCK_ID)
        .execute(&mut keeper)
        .await
        .map_err(|e| e.to_string());
    built?;
    unlocked?;
    Ok((name, keeper))
}

/// Reuses the template another process completed, or builds it. Runs under
/// [`TEMPLATE_LOCK_ID`], so no other process builds or sweeps meanwhile.
async fn ensure_template(base: &str, name: &str, keeper: &mut PgConnection) -> Result<(), String> {
    sweep_templates(keeper).await;
    let state: Option<Option<String>> = sqlx::query_scalar(
        "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = $1",
    )
    .bind(name)
    .fetch_optional(&mut *keeper)
    .await
    .map_err(|e| e.to_string())?;
    match state {
        Some(Some(comment)) if comment == TEMPLATE_COMPLETE => return Ok(()),
        // Left half-built by a killed process. Nothing clones an incomplete
        // template, so dropping it can't pull one out from under a test.
        Some(_) => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                ident(name)
            )))
            .execute(&mut *keeper)
            .await
            .map_err(|e| e.to_string())?;
        }
        None => {}
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE {}",
        ident(name)
    )))
    .execute(&mut *keeper)
    .await
    .map_err(|e| e.to_string())?;
    let migrated = async {
        let url = db_url(base, name).map_err(|e| e.to_string())?;
        let pool = crate::open(&url, Duration::from_secs(30))
            .await
            .map_err(|e| e.to_string())?;
        let result = crate::migrate(&pool, &url).await.map_err(|e| e.to_string());
        // Cloning needs the template to have no other connections.
        pool.close().await;
        result
    }
    .await;
    if let Err(e) = migrated {
        let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            ident(name)
        )))
        .execute(&mut *keeper)
        .await;
        return Err(e);
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "COMMENT ON DATABASE {} IS '{TEMPLATE_COMPLETE}'",
        ident(name)
    )))
    .execute(&mut *keeper)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Drops templates whose process has exited (no keeper connection),
/// including ones left by a killed process.
async fn sweep_templates(conn: &mut PgConnection) {
    let stale: Vec<String> = match sqlx::query_scalar(
        "SELECT d.datname::text FROM pg_database d
         WHERE starts_with(d.datname, $1)
         AND NOT EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.application_name = d.datname)",
    )
    .bind(TEMPLATE_PREFIX)
    .fetch_all(&mut *conn)
    .await
    {
        Ok(names) => names,
        Err(_) => return,
    };
    for name in stale {
        // Without FORCE: a template something is connected to is in use.
        let _ = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {}",
            ident(&name)
        )))
        .execute(&mut *conn)
        .await;
    }
}

fn random_name(prefix: &str) -> String {
    let mut b = [0u8; 6];
    rand::rng().fill_bytes(&mut b);
    format!("{prefix}{}", hex::encode(b))
}

fn db_url(base: &str, name: &str) -> Result<String, TestDbError> {
    let mut url = url::Url::parse(base)
        .map_err(|e| TestDbError::Db(format!("parse TEST_DATABASE_URL: {e}")))?;
    url.set_path(&format!("/{name}"));
    Ok(url.into())
}

fn ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
