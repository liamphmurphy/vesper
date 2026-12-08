//! dockerd inside the guest and the per-turn Docker guard (docker_linux.go,
//! docker_guard.go, docker_bind_linux.go). The agent's RPC handlers call
//! only the three functions below.
//!
//! The guard is a security boundary and keeps the Go guard's decisions,
//! statuses and error bodies (`testdata/docker_guard_golden.json` is the Go
//! guard's own output, replayed by `tests/docker_guard_golden.rs`). Known
//! differences, all at the HTTP parser rather than in the guard:
//!
//! - hyper drops a `#fragment` from the request target, where Go keeps `#`
//!   in the path (so `/containers/create#x` is a create here and a 403
//!   there); the guard still validates and forwards only what it sees.
//! - hyper refuses `<`, `>` and `` ` `` in the path, `"`, `<` and `>` in
//!   the query, and non-UTF-8 bytes, with a bare 400; Go routes them (and
//!   the guard then refuses or scopes them).
//! - On close, upgraded (attach/exec) streams are cut too; Go's
//!   `Server.Close` leaves hijacked connections running.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::exec_tracker::ExecTracker;

pub mod bind;
pub mod engine;
mod errno;
pub mod gojson;
pub mod gourl;
pub mod guard;
pub mod server;

#[cfg(target_os = "linux")]
mod dockerd;

/// An error the agent reports to the host as the RPC's error message, so its
/// text is Go's `err.Error()`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DockerError(pub String);

/// `guardKeyRe` (`^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`): a key names the
/// guard's socket, so it must not climb out of the socket directory.
pub fn valid_guard_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty()
        && b.len() <= 128
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// `ensureDockerd`: starts dockerd once (tracked, so the reaper leaves it
/// alone) and waits until its socket answers.
pub async fn ensure_dockerd(
    cancel: &CancellationToken,
    execs: &Arc<ExecTracker>,
    registry_mirror: &str,
) -> Result<(), DockerError> {
    #[cfg(target_os = "linux")]
    {
        dockerd::ensure_dockerd(cancel, execs, registry_mirror).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cancel, execs, registry_mirror);
        Err(DockerError(
            "dockerd is only supported inside Linux guest VM".into(),
        ))
    }
}

/// `openDockerGuard`: the guard socket path for this turn's key.
pub async fn open_docker_guard(key: &str) -> Result<String, DockerError> {
    #[cfg(target_os = "linux")]
    {
        dockerd::open_docker_guard(key).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = key;
        Err(DockerError(
            "dockerd is only supported inside Linux guest VM".into(),
        ))
    }
}

/// `closeDockerGuard`: stops the turn's guard and removes what it labelled.
pub async fn close_docker_guard(cancel: &CancellationToken, key: &str) -> Result<(), DockerError> {
    #[cfg(target_os = "linux")]
    {
        dockerd::close_docker_guard(cancel, key).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cancel, key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::valid_guard_key;

    #[test]
    fn guard_keys() {
        for ok in ["0a1b2c3d-4e5f-6789-abcd-ef0123456789-3", "turn-1"] {
            assert!(valid_guard_key(ok), "{ok} should be a valid key");
        }
        let long = "a".repeat(200);
        for bad in ["", "../raw", "a/b", ".hidden", long.as_str()] {
            assert!(!valid_guard_key(bad), "{bad} should be refused as a key");
        }
    }
}
