//! The sqlc queries `server/internal/runs` and `server/internal/runner` call
//! (`server/internal/store/queries/*.sql`), one module per query file, as
//! runtime `sqlx` queries over any Postgres executor.
//!
//! Row structs shared across query files live in [`models`], generated from
//! the migrated schema; a query with its own column list (sqlc's `…Row`
//! types) declares its row next to it. sqlc's `:one` "no rows" is `Ok(None)`.

pub mod chat;
pub mod chat_spaces;
pub mod coordinator;
pub mod models;
pub mod runner;
pub mod runs;
pub mod scheduled_tasks;
pub mod subagent_jobs;

#[cfg(test)]
mod tests;
