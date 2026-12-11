//! Port of `server/internal/runner`, the turn execution engine: the
//! Postgres-free plumbing (backends, outbox, turn gates, code-change parsing,
//! git batching, host-folder hardening, spare VMs, dependency setup). The files
//! that touch Postgres (`Runner`, `chatTurn`, store rows) are ported separately.
//! Named `engine` because `vesper_runner::runner` would read as a stutter.

pub mod backend;
pub mod bwrap;
pub mod codechanges;
pub mod dependencies;
pub mod desktop_vm;
pub mod disk;
pub mod git_batch;
pub mod microvm_hostfolders;
pub mod microvm_spare;
pub mod microvm_trust;
pub mod microvm_turngate;
pub mod opening;
pub mod outbox;
pub mod root;
pub mod stream_progress;
pub mod subagent_worktree;
#[cfg(test)]
mod test_guest;
pub mod turngate;

// Runner core (Phase 1c).
pub mod audio;
pub mod auth_sync;
pub mod autorag;
pub mod chat;
pub mod chat_images;
pub mod chat_references;
pub mod chat_repositories;
pub mod chat_suggestions;
pub mod checkpoint;
pub mod code_review;
pub mod codechanges_run;
pub mod codegraph_worker;
pub mod design_context;
pub mod dev_workspace;
pub mod execution;
pub mod fallback;
pub mod handoff;
pub mod hold;
pub mod local_turn;
pub mod mail_triage;
pub mod model_listings;
pub mod playgrounds;
pub mod pr_gates;
pub mod prepare;
pub mod presynth;
pub mod process;
pub mod push_staging;
pub mod repomap;
pub mod rollover;
pub mod runner;
pub mod runner_lifecycle;
pub mod runner_session;
pub mod runner_start;
pub mod runner_sweep;
pub mod services;
pub mod signin;
pub mod skill_mining;
pub mod skill_telemetry;
pub mod step_into_run;
pub mod storage;
pub mod stream;
pub mod subagents;
#[cfg(test)]
pub(crate) mod test_support;
pub mod testenv;
pub mod turn_checkpoint;
pub mod usage_checks;
pub mod videos;
pub mod vm_deps;
pub mod vm_runtime;
pub mod war_room;
pub mod warm_session;
pub mod workflow_images;
pub mod worktree_sync;
// MicroVM backend (Phase 1c).
pub mod mac_backend;
pub mod mac_sandbox;
pub mod microvm_backend;
pub mod microvm_customapp;
pub mod microvm_dev_workspace;
pub mod microvm_docker;
pub mod microvm_git;
pub mod microvm_macos;
pub mod microvm_playground;
pub mod microvm_step_into_run;
pub mod microvm_utility;
pub mod microvm_vmdeps;
pub mod sandbox_shared;
pub mod videofiles;
