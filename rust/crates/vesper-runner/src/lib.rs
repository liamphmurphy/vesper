//! Layer 2 runner engine and supporting domain services for Vesper's Rust
//! server port (`Architecture/Go server to Rust migration plan`, Phase 1).
//!
//! Targets the unified [`vesper_harness`] contract across Claude Code, Codex,
//! Antigravity and local models, and separates host-side execution
//! (`vesper-guest-proto` + microVM driver/egress proxy or fake backend) from
//! Postgres run/turn orchestration.

pub mod agents;
pub mod auth_profiles;
pub mod capprofile;
pub mod chatmodels;
pub mod codegraph;
pub mod codemode;
pub mod doctor;
pub mod engine;
pub mod heartbeat;
pub mod ingestguard;
pub mod localmodel;
pub mod microvm;
/// Hoisted to vesper-core so Layer-2 crates share the same task-local viewer.
pub use vesper_core::pageview;
pub mod personas;
pub mod policy;
pub mod prgates;
pub mod remote_blobs;
pub mod repositories;
pub mod runs;
pub mod schedule;
pub mod store;
pub mod testenv;
pub mod usage;
pub mod vmdeps;
