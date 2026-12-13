//! Layer 2 runner engine and supporting domain services for Vesper's Rust
//! server.
//!
//! Targets the unified [`vesper_harness`] contract across Claude Code, Codex,
//! Antigravity and local models, and separates host-side execution
//! (`vesper-guest-proto` + microVM driver/egress proxy or fake backend) from
//! Postgres run/turn orchestration.
//!
//! The microVM host lives in `vesper-microvm`, the domain services below the
//! runs state machine in `vesper-runner-base` and the state machine itself in
//! `vesper-runner-runs`; they are re-exported here at their original paths.

pub mod codegraph;
pub mod engine;
pub mod remote_blobs;
pub mod testenv;

/// Hoisted to vesper-core so Layer-2 crates share the same task-local viewer.
pub use vesper_core::pageview;
pub use vesper_microvm::microvm;
pub use vesper_runner_base::{
    agents, auth_profiles, capprofile, chatmodels, codemode, doctor, execution, heartbeat,
    ingestguard, localmodel, personas, policy, prgates, repositories, schedule, store, usage,
    vmdeps,
};
pub use vesper_runner_runs::runs;
