//! vesper-db: the Rust server's Postgres layer, ported from
//! `server/internal/db`, `server/internal/testdb` and the identity sqlc
//! queries in `server/internal/store`.
//!
//! - [`pool`]: [`open`] mirrors Go's `db.Open` (pgxpool defaults, retry until
//!   reachable).
//! - [`migrate`](mod@migrate): a goose-v3-compatible runner over the same
//!   `server/migrations/*.sql` files the Go binary embeds, so either server
//!   can open a database the other migrated.
//! - [`identity`]: users, browser sign-in codes and sessions.
//! - [`seed`]: the first workspace on a fresh install.
//! - `testdb` (feature `testdb`): template-cloned throwaway databases.

pub mod identity;
pub mod migrate;
pub mod pool;
mod readonly;
pub mod seed;
#[cfg(feature = "testdb")]
pub mod testdb;

pub use migrate::{latest_version, migrate, migrate_to, version};
pub use pool::open;
pub use readonly::READ_ONLY_ROLE;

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
