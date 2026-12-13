//! Native Database Studio: schema inspection and read-only queries over
//! Postgres and Custom App SQLite databases.

pub mod service;
pub mod types;

pub use service::Service;
pub use types::*;
