//! Port of `server/internal/runner`, the turn execution engine: the
//! Postgres-free plumbing (backends, outbox, turn gates, code-change parsing,
//! git batching, host-folder hardening, spare VMs, dependency setup). The files
//! that touch Postgres (`Runner`, `chatTurn`, store rows) are ported separately.
//! Named `engine` because `vesper_runner::runner` would read as a stutter.

pub mod backend;
pub mod codechanges;
pub mod dependencies;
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
