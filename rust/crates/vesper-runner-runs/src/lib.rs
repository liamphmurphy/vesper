//! Layer 2 runs/turns state machine and chat orchestration for Vesper's
//! runner. Split out of `vesper-runner`, which re-exports it as
//! `vesper_runner::runs`.
//!
//! The lower-layer modules are re-exported at the crate root so `runs` keeps
//! addressing them as `crate::store`, `crate::personas`, ...

pub mod runs;

/// Hoisted to vesper-core so Layer-2 crates share the same task-local viewer.
pub use vesper_core::pageview;
pub use vesper_runner_base::{
    agents, auth_profiles, capprofile, chatmodels, codemode, doctor, execution, heartbeat,
    ingestguard, localmodel, personas, policy, prgates, repositories, schedule, store, usage,
    vmdeps,
};
