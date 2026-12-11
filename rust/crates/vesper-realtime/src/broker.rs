//! Performs approval-gated actions on an agent's behalf (port of
//! `server/internal/broker`, docs/dev/plan.md §6.3, run_gated). The agent never
//! holds the credential: the broker reads it server-side and runs exactly the
//! action a person approved.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::Either;
use sqlx::{Connection, Executor, PgConnection};

/// Decoded approval detail (Go: `map[string]any`).
pub type Detail = Map<String, Value>;

/// Stored on the approval and returned to the agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokerResult {
    pub ok: bool,
    pub summary: String,
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rows_affected: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A detail that fails [`Action::validate`]; the message is shown to the agent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ValidationError(pub String);

/// The future [`Action::run`] returns. Dropping it cancels the action (an open
/// transaction rolls back when its connection is dropped).
pub type RunFuture<'a> = Pin<Box<dyn Future<Output = BrokerResult> + Send + 'a>>;

/// One brokered capability.
pub trait Action: Send + Sync {
    /// The credential name the action needs (e.g. `db:staging`).
    fn secret(&self) -> &'static str;
    /// Checks an approval request's detail before a person sees it.
    fn validate(&self, detail: &Detail) -> Result<(), ValidationError>;
    /// Renders the detail for the approval banner.
    fn describe(&self, detail: &Detail) -> String;
    /// Executes the approved detail with the revealed secret.
    fn run<'a>(&'a self, secret: &'a str, detail: &'a Detail) -> RunFuture<'a>;
}

/// Maps a brokered scope to its action. Scopes marked Brokered in the agent
/// catalog must resolve here to be executable.
pub fn for_scope(scope: &str) -> Option<&'static dyn Action> {
    match scope {
        "db:migrate" => Some(&SqlMigration),
        _ => None,
    }
}

/// Every registered scope (Go: the keys of `Registry`).
pub const REGISTERED_SCOPES: &[&str] = &["db:migrate"];

/// Applies SQL to the database in the `db:staging` secret, in one transaction
/// with statement and lock timeouts.
#[derive(Debug, Clone, Copy, Default)]
pub struct SqlMigration;

const MAX_SQL: usize = 200 << 10;
const RUN_TIMEOUT: Duration = Duration::from_secs(120);

fn sql_of(detail: &Detail) -> &str {
    detail
        .get("sql")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

impl Action for SqlMigration {
    fn secret(&self) -> &'static str {
        "db:staging"
    }

    fn validate(&self, detail: &Detail) -> Result<(), ValidationError> {
        let s = sql_of(detail);
        if s.is_empty() {
            return Err(ValidationError(
                "detail.sql is required: the exact SQL to apply".into(),
            ));
        }
        if s.len() > MAX_SQL {
            return Err(ValidationError(format!(
                "detail.sql is limited to {} KB",
                MAX_SQL >> 10
            )));
        }
        Ok(())
    }

    fn describe(&self, detail: &Detail) -> String {
        sql_of(detail).to_owned()
    }

    fn run<'a>(&'a self, dsn: &'a str, detail: &'a Detail) -> RunFuture<'a> {
        Box::pin(async move {
            let start = Instant::now();
            let outcome =
                match tokio::time::timeout(RUN_TIMEOUT, migrate(dsn, sql_of(detail))).await {
                    Ok(outcome) => outcome,
                    Err(_) => Err((
                        "Migration failed and was rolled back",
                        "context deadline exceeded".to_owned(),
                    )),
                };
            let duration_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
            match outcome {
                Ok(rows) => BrokerResult {
                    ok: true,
                    summary: "Migration applied".into(),
                    duration_ms,
                    rows_affected: rows,
                    error: String::new(),
                },
                Err((summary, error)) => BrokerResult {
                    ok: false,
                    summary: summary.into(),
                    duration_ms,
                    rows_affected: 0,
                    error,
                },
            }
        })
    }
}

type MigrateError = (&'static str, String);

async fn migrate(dsn: &str, sql: &str) -> Result<i64, MigrateError> {
    let mut conn = PgConnection::connect(dsn)
        .await
        .map_err(|e| ("Couldn't connect to the staging database", e.to_string()))?;
    let result = migrate_in_tx(&mut conn, sql).await;
    let _ = conn.close().await;
    result
}

async fn migrate_in_tx(conn: &mut PgConnection, sql: &str) -> Result<i64, MigrateError> {
    let mut tx = conn
        .begin()
        .await
        .map_err(|e| ("Couldn't start a transaction", e.to_string()))?;
    // Executor::execute (a BoxFuture) rather than RawSql::execute: the latter's
    // higher-ranked Executor bound breaks the `Send` proof for `Action::run`.
    tx.execute(sqlx::raw_sql(
        "SET LOCAL statement_timeout = '60s'; SET LOCAL lock_timeout = '5s'",
    ))
    .await
    .map_err(|e| ("Couldn't set timeouts", e.to_string()))?;
    let rows = last_rows_affected(&mut tx, sql)
        .await
        .map_err(|e| ("Migration failed and was rolled back", e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| ("Commit failed", e.to_string()))?;
    Ok(i64::try_from(rows).unwrap_or(i64::MAX))
}

/// Like pgx's CommandTag, the last statement's row count rather than sqlx's
/// sum across statements.
async fn last_rows_affected(conn: &mut PgConnection, sql: &str) -> Result<u64, sqlx::Error> {
    // raw_sql uses the simple protocol, so multi-statement migrations work.
    let mut results = conn.fetch_many(sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned())));
    let mut rows = 0;
    while let Some(item) = results.try_next().await? {
        if let Either::Left(done) = item {
            rows = done.rows_affected();
        }
    }
    Ok(rows)
}

/// Decodes stored jsonb detail; anything but a JSON object yields an empty map.
pub fn detail_map(raw: &[u8]) -> Detail {
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detail(v: Value) -> Detail {
        match v {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    #[test]
    fn registry_and_validation() {
        let m = for_scope("db:migrate").unwrap();
        assert_eq!(m.secret(), "db:staging");
        assert!(for_scope("db:nope").is_none());
        assert_eq!(
            m.validate(&Detail::new()).unwrap_err().to_string(),
            "detail.sql is required: the exact SQL to apply"
        );
        assert!(m.validate(&detail(json!({"sql": "   "}))).is_err());
        let big = "x".repeat(MAX_SQL + 1);
        assert_eq!(
            m.validate(&detail(json!({ "sql": big })))
                .unwrap_err()
                .to_string(),
            "detail.sql is limited to 200 KB"
        );
        assert_eq!(
            m.describe(&detail(json!({"sql": "  SELECT 1;\n"}))),
            "SELECT 1;"
        );
    }

    #[test]
    fn detail_map_decodes_objects_only() {
        assert_eq!(detail_map(br#"{"sql":"x"}"#).get("sql"), Some(&json!("x")));
        assert!(detail_map(b"null").is_empty());
        assert!(detail_map(b"[1]").is_empty());
        assert!(detail_map(b"{").is_empty());
    }

    #[test]
    fn result_json_omits_empty_fields() {
        let r = BrokerResult {
            ok: true,
            summary: "Migration applied".into(),
            duration_ms: 3,
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"ok":true,"summary":"Migration applied","duration_ms":3}"#
        );
    }

    #[tokio::test]
    async fn sql_migration() {
        let Some(db) = crate::testdb::new().await else {
            return;
        };
        let m = SqlMigration;
        let r = m
            .run(&db.url, &detail(json!({"sql": "CREATE TABLE ledger (id int); INSERT INTO ledger VALUES (1), (2);"})))
            .await;
        assert!(r.ok, "migration failed: {r:?}");
        assert_eq!(r.rows_affected, 2);
        let count = || async {
            let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM ledger")
                .fetch_one(&db.pool)
                .await
                .unwrap();
            n
        };
        assert_eq!(count().await, 2);

        // A failing statement rolls back the whole migration.
        let r = m
            .run(
                &db.url,
                &detail(json!({"sql": "INSERT INTO ledger VALUES (3); SELECT nope FROM missing;"})),
            )
            .await;
        assert!(!r.ok && !r.error.is_empty(), "expected failure: {r:?}");
        assert_eq!(r.summary, "Migration failed and was rolled back");
        assert_eq!(count().await, 2, "partial migration committed");

        let r = m
            .run(
                "postgres://nobody@127.0.0.1:1/x?connect_timeout=1",
                &detail(json!({"sql": "SELECT 1"})),
            )
            .await;
        assert!(!r.ok, "bad DSN succeeded");
        assert_eq!(r.summary, "Couldn't connect to the staging database");
        db.drop_db().await;
    }
}
