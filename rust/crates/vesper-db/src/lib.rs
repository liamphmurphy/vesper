//! vesper-db: the Rust server's Postgres layer. It was ported from the
//! Go-era `server/internal/db`, `server/internal/testdb` and the sqlc
//! queries in `server/internal/store`; the Go server is retired.
//!
//! - [`pool`]: [`open`] sets pgxpool-style defaults and retries until the
//!   database is reachable.
//! - [`migrate`](mod@migrate): a goose-v3-compatible runner over the top-level
//!   `migrations/*.sql` files, so tooling that expects goose's version table
//!   can still open the database.
//! - [`identity`]: users, browser sign-in codes and sessions.
//! - [`seed`]: the first workspace on a fresh install.
//! - `testdb` (feature `testdb`): template-cloned throwaway databases.

pub mod identity;
mod knowledge_backfill;
pub mod migrate;
pub mod models;
pub mod pool;
mod readonly;
pub mod runner_blob_grants;
pub mod runner_nodes;
pub mod secrets;
pub mod seed;
#[cfg(feature = "testdb")]
pub mod testdb;

pub use migrate::{latest_version, migrate, migrate_to, version};
pub use pool::open;
pub use readonly::READ_ONLY_ROLE;

/// A Postgres `tsvector` column (Go's untyped `interface{}`): selected with
/// the rest of a row by sqlc's expanded column lists, but never read, so its
/// value is discarded on decode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TsVector;

impl sqlx::Type<sqlx::Postgres> for TsVector {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        sqlx::postgres::PgTypeInfo::with_name("tsvector")
    }
}

impl<'r> sqlx::Decode<'r, sqlx::Postgres> for TsVector {
    fn decode(_: sqlx::postgres::PgValueRef<'r>) -> Result<Self, sqlx::error::BoxDynError> {
        Ok(TsVector)
    }
}

/// Errors from this crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("db: parse url: {0}")]
    Url(String),
    #[error("db: not reachable: {0}")]
    NotReachable(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("{0}")]
    Migrate(String),
    #[error("{0}")]
    Seed(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod model_drift_tests {
    use super::*;

    #[tokio::test]
    async fn models_match_the_migrated_schema() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let mut tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name FROM information_schema.tables
             WHERE table_schema = 'public' AND table_type = 'BASE TABLE'
             ORDER BY table_name",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap();
        tables.retain(|t| t != "goose_db_version" && !t.starts_with("river_"));

        let generated_tables: Vec<&str> =
            models::GENERATED_SCHEMA.iter().map(|(t, _)| *t).collect();
        assert_eq!(
            tables.iter().map(String::as_str).collect::<Vec<_>>(),
            generated_tables,
            "table list drifted from migrations; rerun `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-db-models`"
        );

        for (table, expected) in models::GENERATED_SCHEMA {
            let actual: Vec<(String, String, bool)> = sqlx::query_as(
                "SELECT column_name, udt_name, (is_nullable = 'YES')
                 FROM information_schema.columns
                 WHERE table_schema = 'public' AND table_name = $1
                 ORDER BY ordinal_position",
            )
            .bind(*table)
            .fetch_all(&db.pool)
            .await
            .unwrap();
            let actual_refs: Vec<(&str, &str, bool)> = actual
                .iter()
                .map(|(c, u, n)| (c.as_str(), u.as_str(), *n))
                .collect();
            assert_eq!(
                actual_refs.as_slice(),
                *expected,
                "table {table} drifted from migrations; rerun `cargo run --manifest-path rust/Cargo.toml -p xtask -- gen-db-models`"
            );
        }
    }
}
