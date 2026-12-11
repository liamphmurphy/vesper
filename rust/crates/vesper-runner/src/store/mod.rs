//! The sqlc queries `server/internal/runs` and `server/internal/runner` call
//! (`server/internal/store/queries/*.sql`), one module per query file, as
//! runtime `sqlx` queries over any Postgres executor.
//!
//! Row structs shared across query files live in [`models`], generated from
//! the migrated schema; a query with its own column list (sqlc's `…Row`
//! types) declares its row next to it. sqlc's `:one` "no rows" is `Ok(None)`.

pub mod artifacts;
pub mod attention;
pub mod auth_profiles;
pub mod automations;
pub mod chat;
pub mod chat_audio;
pub mod chat_canvases;
pub mod chat_dev_sessions;
pub mod chat_image_jobs;
pub mod chat_spaces;
pub mod chat_suggestions;
pub mod chat_videos;
pub mod checkpoints;
pub mod code_review;
pub mod codegraph_queries;
pub mod connectors;
pub mod coordinator;
pub mod custom_apps;
pub mod learning;
pub mod library;
pub mod mail;
pub mod models;
pub mod personas;
pub mod playgrounds;
pub mod pr_feedback;
pub mod pr_gate_results;
pub mod pr_gates;
pub mod repositories;
pub mod research;
pub mod runner;
pub mod runs;
pub mod scheduled_tasks;
pub mod semantic;
pub mod skill_mining;
pub mod subagent_jobs;
pub mod test_environments;
pub mod user_secrets;
pub mod vm_deps;
pub mod wiki;
pub mod workflows;

#[cfg(test)]
mod tests;

/// A `tsvector` column (Go's untyped `interface{}`): selected with the rest
/// of a row by sqlc's expanded column lists, but never read, so its value is
/// discarded on decode.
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
