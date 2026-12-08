//! Agent identities, their versioned definitions, the Personal Assistant
//! and agent bearer tokens, ported from `server/internal/agents`.
//!
//! - [`service`]: definitions and versions (`service.go`), with [`store`]
//!   holding the sqlc queries the package runs.
//! - [`assistant`] and [`assistant_skills`]: the Personal Assistant's brief,
//!   per-turn prompt sections and chat skills.
//! - [`persona`]: the agent palette and a work record's persona.
//! - [`tokens`]: minting, resolving and revoking agent tokens.

pub mod assistant;
pub mod assistant_skills;
pub mod persona;
pub mod service;
pub mod store;
pub mod tokens;

pub use assistant::{KIND_ASSISTANT, assistant_instructions_for, ensure_assistant};
pub use service::{
    Identity, KIND_MAIN, Service, current_spec, decode_spec, default_spec, resolve,
    resolve_runnable, write_version,
};
pub use store::Agent;

#[cfg(test)]
mod tests;
