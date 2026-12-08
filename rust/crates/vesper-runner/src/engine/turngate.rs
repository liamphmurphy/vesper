//! Turn gate: lets a chat turn's harness start before the turn's services and
//! Docker API are up.
//!
//! Ported from `server/internal/runner/turngate.go`. The gate is a bash
//! startup file (`BASH_ENV`) that makes each shell command wait for the
//! backend's ready marker, then exports what the environment exposes. File
//! reads and MCP tools never wait; only shell commands, which are how tests
//! reach services.

use std::collections::HashMap;
use std::io;

use tokio_util::sync::CancellationToken;

use super::backend::{Fake, shell_quote};
use crate::microvm::driver::BoxFuture;

pub const GATE_SCRIPT_FILE: &str = "gate.sh";
pub const GATE_ENV_FILE: &str = "env";
pub const GATE_READY_FILE: &str = "ready";
pub const GATE_FAILED_FILE: &str = "failed";
/// Bounds the wait at 8 minutes, past the longest service start (an image pull
/// plus becoming healthy), so a runner that died mid-start can't hang a
/// command forever.
pub const GATE_WAIT_TENTHS: u32 = 4800;

/// A backend that can hold a turn's gate.
pub trait TurnGateBackend: Send + Sync {
    /// Installs the gate for one turn (`key`) and returns the env that applies
    /// it to the turn's processes.
    fn open_turn_gate<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, io::Result<HashMap<String, String>>>;
    /// Lets the turn's shell commands through with `env` exported, or prints
    /// `failure` when the environment couldn't start.
    fn release_turn_gate<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
        env: &'a HashMap<String, String>,
        failure: &'a str,
    ) -> BoxFuture<'a, io::Result<()>>;
    /// Removes the gate's files once the turn has ended.
    fn close_turn_gate<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, ()>;
}

/// The `BASH_ENV` file for a gate whose markers are in `dir`. It runs at the
/// start of every non-interactive bash (each harness shell command, and bash
/// scripts those start); sh scripts don't read it and inherit what it exported
/// instead.
pub fn turn_gate_script(dir: &str) -> Vec<u8> {
    let d = shell_quote(dir);
    let ready = GATE_READY_FILE;
    let failed = GATE_FAILED_FILE;
    let env = GATE_ENV_FILE;
    let tenths = GATE_WAIT_TENTHS;
    let mut s = String::new();
    s.push_str("# Vesper: this turn's services and Docker API start alongside it.\n");
    s.push_str(&format!("__vesper_gate={d}\n"));
    s.push_str(&format!(
        "if [ ! -e \"$__vesper_gate/{ready}\" ] && [ ! -e \"$__vesper_gate/{failed}\" ]; then\n"
    ));
    s.push_str("  echo \"vesper: waiting for this turn's services to start...\" >&2\n");
    s.push_str("  __vesper_i=0\n");
    s.push_str(&format!(
        "  while [ ! -e \"$__vesper_gate/{ready}\" ] && [ ! -e \"$__vesper_gate/{failed}\" ] && [ \"$__vesper_i\" -lt {tenths} ]; do\n"
    ));
    s.push_str("    sleep 0.1\n");
    s.push_str("    __vesper_i=$((__vesper_i + 1))\n");
    s.push_str("  done\n");
    s.push_str("  unset __vesper_i\n");
    s.push_str(&format!(
        "  if [ ! -e \"$__vesper_gate/{ready}\" ] && [ ! -e \"$__vesper_gate/{failed}\" ]; then\n"
    ));
    s.push_str("    echo \"vesper: gave up waiting for this turn's services\" >&2\n");
    s.push_str("  fi\n");
    s.push_str("fi\n");
    s.push_str(&format!("if [ -e \"$__vesper_gate/{failed}\" ]; then\n"));
    s.push_str(&format!("  cat \"$__vesper_gate/{failed}\" >&2\n"));
    s.push_str("fi\n");
    s.push_str(&format!("if [ -e \"$__vesper_gate/{env}\" ]; then\n"));
    s.push_str(&format!("  . \"$__vesper_gate/{env}\"\n"));
    s.push_str("fi\n");
    s.push_str("unset __vesper_gate\n");
    s.into_bytes()
}

/// `env` as shell exports, skipping names a shell can't hold.
pub fn turn_gate_env(env: &HashMap<String, String>) -> Vec<u8> {
    let mut keys: Vec<&String> = env.keys().filter(|k| shell_var_name(k)).collect();
    keys.sort();
    let mut b = String::new();
    for k in keys {
        b.push_str(&format!("export {k}={}\n", shell_quote(&env[k])));
    }
    b.into_bytes()
}

/// Whether `k` is a name a shell can hold (`^[A-Za-z_][A-Za-z0-9_]*$`).
fn shell_var_name(k: &str) -> bool {
    let mut chars = k.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What a failed gate prints to the turn's shell commands.
pub fn turn_gate_failure(failure: &str) -> Vec<u8> {
    format!("vesper: this turn's services didn't start: {failure}\n").into_bytes()
}

impl TurnGateBackend for Fake {
    fn open_turn_gate<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, io::Result<HashMap<String, String>>> {
        Box::pin(async move {
            let dir = self.gate_dir(run_id, key);
            std::fs::create_dir_all(&dir)?;
            let script = dir.join(GATE_SCRIPT_FILE);
            std::fs::write(&script, turn_gate_script(&dir.to_string_lossy()))?;
            Ok(HashMap::from([(
                "BASH_ENV".to_string(),
                script.to_string_lossy().into_owned(),
            )]))
        })
    }

    fn release_turn_gate<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
        env: &'a HashMap<String, String>,
        failure: &'a str,
    ) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            let dir = self.gate_dir(run_id, key);
            if !failure.is_empty() {
                return std::fs::write(dir.join(GATE_FAILED_FILE), turn_gate_failure(failure));
            }
            // The env is complete before ready appears: commands check ready first.
            std::fs::write(dir.join(GATE_ENV_FILE), turn_gate_env(env))?;
            std::fs::write(dir.join(GATE_READY_FILE), b"")
        })
    }

    fn close_turn_gate<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = std::fs::remove_dir_all(self.gate_dir(run_id, key));
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_exports_are_sorted_quoted_and_filtered() {
        let env = HashMap::from([
            ("B".to_string(), "it's".to_string()),
            ("A".to_string(), "1".to_string()),
            ("bad-name".to_string(), "x".to_string()),
        ]);
        assert_eq!(
            String::from_utf8(turn_gate_env(&env)).expect("utf8"),
            "export A='1'\nexport B='it'\\''s'\n"
        );
    }

    #[test]
    fn script_waits_on_markers_in_dir() {
        let s = String::from_utf8(turn_gate_script("/g/k")).expect("utf8");
        assert!(s.contains("__vesper_gate='/g/k'\n"));
        assert!(s.contains("-lt 4800 ]; do"));
        assert!(s.ends_with("unset __vesper_gate\n"));
    }

    #[tokio::test]
    async fn fake_gate_lifecycle() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        let env = f.open_turn_gate(&ctx, "r", "k").await.expect("open");
        let script = env["BASH_ENV"].clone();
        let dir = f.gate_dir("r", "k");
        assert!(std::path::Path::new(&script).starts_with(&dir));
        f.release_turn_gate(
            &ctx,
            "r",
            "k",
            &HashMap::from([("X".into(), "1".into())]),
            "",
        )
        .await
        .expect("release");
        assert!(dir.join(GATE_READY_FILE).exists());
        assert_eq!(
            std::fs::read_to_string(dir.join(GATE_ENV_FILE)).expect("env"),
            "export X='1'\n"
        );
        f.release_turn_gate(&ctx, "r", "k", &HashMap::new(), "boom")
            .await
            .expect("fail");
        assert_eq!(
            std::fs::read_to_string(dir.join(GATE_FAILED_FILE)).expect("failed"),
            "vesper: this turn's services didn't start: boom\n"
        );
        f.close_turn_gate(&ctx, "r", "k").await;
        assert!(!dir.exists());
    }
}
