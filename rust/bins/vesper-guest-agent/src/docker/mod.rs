//! dockerd inside the guest and the per-turn Docker guard (docker_linux.go,
//! docker_guard.go, docker_bind_linux.go). The agent's RPC handlers call
//! only the three functions below.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::exec_tracker::ExecTracker;

/// An error the agent reports to the host as the RPC's error message, so its
/// text is Go's `err.Error()`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DockerError(pub String);

/// `ensureDockerd`: starts dockerd once (tracked, so the reaper leaves it
/// alone) and waits until its socket answers.
pub async fn ensure_dockerd(
    _cancel: &CancellationToken,
    _execs: &Arc<ExecTracker>,
    _registry_mirror: &str,
) -> Result<(), DockerError> {
    Err(DockerError("docker: port in progress".into()))
}

/// `openDockerGuard`: the guard socket path for this turn's key.
pub async fn open_docker_guard(_key: &str) -> Result<String, DockerError> {
    Err(DockerError("docker: port in progress".into()))
}

/// `closeDockerGuard`: stops the turn's guard and removes what it labelled.
pub async fn close_docker_guard(
    _cancel: &CancellationToken,
    _key: &str,
) -> Result<(), DockerError> {
    Err(DockerError("docker: port in progress".into()))
}
