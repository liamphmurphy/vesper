//! The microVM backend's turn gate.
//!
//! Ported from `server/internal/runner/microvm_turngate.go`. The Go methods
//! belong to the unported `MicroVM` type (`acquireVM`, `runningClient`), so
//! each takes the run's guest client directly here; finding the client for a
//! run (`MicroVM.runningClient`) stays with the backend.

use std::collections::HashMap;
use std::io;

use vesper_guest_proto::{Client, Dial, FileWrite};

use super::turngate::{
    GATE_ENV_FILE, GATE_FAILED_FILE, GATE_READY_FILE, GATE_SCRIPT_FILE, turn_gate_env,
    turn_gate_failure, turn_gate_script,
};

fn guest_err(e: vesper_guest_proto::Error) -> io::Error {
    io::Error::other(e.to_string())
}

/// Holds a turn's gate in the guest: root-owned and on tmpfs, so the turn can
/// read its markers but not forge them.
pub fn guest_gate_dir(key: &str) -> String {
    format!("/run/vesper-turn/{key}")
}

fn write(path: String, data: Vec<u8>) -> FileWrite {
    FileWrite {
        path,
        data,
        mode: 0o644,
        ..FileWrite::default()
    }
}

/// Installs the gate for one turn and returns the env that applies it.
pub async fn open_turn_gate<D: Dial>(
    client: &Client<D>,
    key: &str,
) -> io::Result<HashMap<String, String>> {
    let dir = guest_gate_dir(key);
    let script = format!("{dir}/{GATE_SCRIPT_FILE}");
    client
        .write_files(vec![write(script.clone(), turn_gate_script(&dir))])
        .await
        .map_err(guest_err)?;
    Ok(HashMap::from([("BASH_ENV".to_string(), script)]))
}

/// Lets the turn's shell commands through with `env` exported, or prints
/// `failure` when the environment couldn't start.
pub async fn release_turn_gate<D: Dial>(
    client: &Client<D>,
    key: &str,
    env: &HashMap<String, String>,
    failure: &str,
) -> io::Result<()> {
    let dir = guest_gate_dir(key);
    if !failure.is_empty() {
        return client
            .write_files(vec![write(
                format!("{dir}/{GATE_FAILED_FILE}"),
                turn_gate_failure(failure),
            )])
            .await
            .map_err(guest_err);
    }
    // Two writes: the env is complete before ready appears.
    client
        .write_files(vec![write(
            format!("{dir}/{GATE_ENV_FILE}"),
            turn_gate_env(env),
        )])
        .await
        .map_err(guest_err)?;
    client
        .write_files(vec![write(format!("{dir}/{GATE_READY_FILE}"), Vec::new())])
        .await
        .map_err(guest_err)
}

/// Removes the gate's files once the turn has ended; the caller logs a failure
/// ("remove turn gate").
pub async fn close_turn_gate<D: Dial>(client: &Client<D>, key: &str) -> io::Result<()> {
    client
        .unlink_paths(vec![guest_gate_dir(key)], true)
        .await
        .map_err(guest_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_guest::{GuestFs, client};
    use std::sync::Arc;

    #[tokio::test]
    async fn gate_lifecycle_in_the_guest() {
        let fs = Arc::new(GuestFs::default());
        let c = client(fs.clone());
        let env = open_turn_gate(&c, "k1").await.expect("open");
        assert_eq!(env["BASH_ENV"], "/run/vesper-turn/k1/gate.sh");
        let script = String::from_utf8(fs.file("/run/vesper-turn/k1/gate.sh").expect("script"))
            .expect("utf8");
        assert!(script.contains("__vesper_gate='/run/vesper-turn/k1'"));

        release_turn_gate(&c, "k1", &HashMap::from([("A".into(), "1".into())]), "")
            .await
            .expect("release");
        assert_eq!(
            fs.file("/run/vesper-turn/k1/env").expect("env"),
            b"export A='1'\n"
        );
        assert_eq!(fs.file("/run/vesper-turn/k1/ready").expect("ready"), b"");
        let writes = fs.writes.lock().expect("lock").clone();
        assert_eq!(writes.len(), 3, "script, env, then ready: {writes:?}");
        assert_eq!(writes[1], vec!["/run/vesper-turn/k1/env".to_string()]);

        release_turn_gate(&c, "k1", &HashMap::new(), "boom")
            .await
            .expect("fail");
        assert_eq!(
            fs.file("/run/vesper-turn/k1/failed").expect("failed"),
            b"vesper: this turn's services didn't start: boom\n"
        );

        close_turn_gate(&c, "k1").await.expect("close");
        assert_eq!(
            *fs.unlinked.lock().expect("lock"),
            vec![(vec!["/run/vesper-turn/k1".to_string()], true)]
        );
    }
}
