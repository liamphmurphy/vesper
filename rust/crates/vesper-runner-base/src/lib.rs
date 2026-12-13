//! Layer 2 runner domain services that sit below the runs state machine:
//! the runner store, agents, personas, chat models, local models, policy,
//! schedules, usage, repositories, heartbeat, doctor, PR gates and codemode.
//! Split out of `vesper-runner`, which re-exports every module at the same
//! path (`vesper_runner::store`, ...).

pub mod agents;
pub mod auth_profiles;
pub mod capprofile;
pub mod chatmodels;
pub mod codemode;
pub mod doctor;
pub mod execution;
pub mod heartbeat;
pub mod ingestguard;
pub mod localmodel;
/// Hoisted to vesper-core so Layer-2 crates share the same task-local viewer.
pub use vesper_core::pageview;
pub mod personas;
pub mod policy;
pub mod prgates;
pub mod repositories;
pub mod schedule;
pub mod store;
pub mod usage;
pub mod vmdeps;
