//! Portable client state stores, SQLite offline cache/queue, SSE event framing, Server Profiles,
//! unified `CrClientRuntime`, and chat stream/transcript/turn-activity reducers.

pub mod chat_stream;
pub mod profiles;
pub mod query_offline;
pub mod runtime;
pub mod sse_monitors;
pub mod turn_activity;

uniffi::setup_scaffolding!();
