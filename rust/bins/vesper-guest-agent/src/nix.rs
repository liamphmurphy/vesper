//! The Nix daemon (nix_linux.go): started on demand, as root, the first time
//! a turn needs it. Off Linux there is none (init_other.go).

#[cfg(not(target_os = "linux"))]
pub async fn ensure_nix_daemon(
    _cancel: &tokio_util::sync::CancellationToken,
    _execs: &std::sync::Arc<crate::exec_tracker::ExecTracker>,
) -> Result<(), crate::fileops::goerr::OsError> {
    Err(crate::fileops::goerr::OsError::msg(
        "nix-daemon is only supported inside Linux guest VM",
    ))
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use std::process::Stdio;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::Mutex;
    use tokio_util::sync::CancellationToken;

    use crate::exec_tracker::ExecTracker;
    use crate::fileops::goerr::OsError;
    use crate::init::spawn_gate;

    const NIX_DAEMON_SOCK: &str = "/nix/var/nix/daemon-socket/socket";
    const NIX_DAEMON_BIN: &str = "/nix/var/nix/profiles/default/bin/nix-daemon";
    const NIX_DAEMON_LOG: &str = "/var/log/nix-daemon.log";

    /// One start at a time: concurrent turns asking for the daemon must not
    /// launch two. Held across the socket wait, hence an async mutex.
    static NIX_MU: Mutex<()> = Mutex::const_new(());

    /// `ensureNixDaemon`: starts nix-daemon as root unless its socket already
    /// accepts connections. It reads /etc/nix/nix.conf at start.
    pub async fn ensure_nix_daemon(
        cancel: &CancellationToken,
        execs: &Arc<ExecTracker>,
    ) -> Result<(), OsError> {
        let _guard = NIX_MU.lock().await;
        if ping_unix_socket_exists(NIX_DAEMON_SOCK).await {
            return Ok(());
        }
        let mut cmd = tokio::process::Command::new(NIX_DAEMON_BIN);
        cmd.stdin(Stdio::null());
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(NIX_DAEMON_LOG)
        {
            Ok(log) => {
                let log2 = log.try_clone().map_err(OsError::from)?;
                cmd.stdout(log).stderr(log2);
            }
            Err(_) => {
                cmd.stdout(Stdio::null()).stderr(Stdio::null());
            }
        }
        start_tracked_child(execs, cmd).map_err(|e| {
            OsError::msg(format!(
                "start nix-daemon: {}",
                OsError::path("fork/exec", NIX_DAEMON_BIN, e)
            ))
        })?;
        if let Err(e) = wait_for_socket(cancel, NIX_DAEMON_SOCK, Duration::from_secs(10)).await {
            let tail = std::fs::read(NIX_DAEMON_LOG).unwrap_or_default();
            return Err(OsError::msg(format!(
                "nix-daemon socket: {e}: {}",
                String::from_utf8_lossy(&tail)
            )));
        }
        Ok(())
    }

    /// `startTrackedChild`: starts a long-lived child the orphan reaper must
    /// leave alone, and waits on it in the background.
    fn start_tracked_child(
        execs: &Arc<ExecTracker>,
        mut cmd: tokio::process::Command,
    ) -> Result<(), OsError> {
        cmd.kill_on_drop(false);
        let mut child = {
            let _gate = spawn_gate();
            let child = cmd.spawn().map_err(OsError::from)?;
            if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
                execs.track(pid);
            }
            child
        };
        let execs = Arc::clone(execs);
        tokio::spawn(async move {
            let pid = child.id().and_then(|p| i32::try_from(p).ok());
            let _ = child.wait().await;
            if let Some(pid) = pid {
                execs.untrack(pid);
            }
        });
        Ok(())
    }

    /// `pingUnixSocketExists`: something accepts connections on `path`.
    pub async fn ping_unix_socket_exists(path: &str) -> bool {
        matches!(
            tokio::time::timeout(
                Duration::from_millis(200),
                tokio::net::UnixStream::connect(path)
            )
            .await,
            Ok(Ok(_))
        )
    }

    /// `waitForFile`: polls until the socket accepts, the deadline passes,
    /// or the agent is shutting down.
    async fn wait_for_socket(
        cancel: &CancellationToken,
        path: &str,
        within: Duration,
    ) -> Result<(), OsError> {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if ping_unix_socket_exists(path).await {
                return Ok(());
            }
            if cancel.is_cancelled() {
                return Err(OsError::msg("context canceled"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(OsError::msg(format!("timed out waiting for {path}")))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn wait_for_socket_sees_a_listener_and_times_out_without_one() {
            let tmp = tempfile::tempdir().unwrap();
            let sock = tmp.path().join("s");
            let sock = sock.to_str().unwrap();
            let cancel = CancellationToken::new();
            let err = wait_for_socket(&cancel, sock, Duration::from_millis(120))
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), format!("timed out waiting for {sock}"));
            let _ln = tokio::net::UnixListener::bind(sock).unwrap();
            wait_for_socket(&cancel, sock, Duration::from_secs(2))
                .await
                .unwrap();
        }
    }
}
