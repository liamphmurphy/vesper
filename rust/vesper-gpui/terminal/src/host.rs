use super::{PtySize, Session, Status};
use anyhow::{Context, Result, ensure};
use async_channel::Receiver;
use portable_pty::CommandBuilder;
use std::{
    collections::HashMap,
    env,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

/// A local user-selected destination, independent of the current page.
/// Keep the original directory for restart. Never recover it from OSC titles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostShell {
    pub shell: PathBuf,
    pub home: PathBuf,
    pub cwd: PathBuf,
}

impl HostShell {
    pub fn current() -> Result<Self> {
        let home =
            PathBuf::from(env::var_os("HOME").context("no home directory for the host shell")?);
        let shell = env::var_os("SHELL")
            .map(PathBuf::from)
            .unwrap_or_else(|| CommandBuilder::new_default_prog().get_shell().into());
        Ok(Self {
            shell,
            cwd: home.clone(),
            home,
        })
    }

    pub(super) fn command(&self) -> Result<CommandBuilder> {
        ensure!(
            self.cwd.is_absolute() && self.cwd.is_dir(),
            "host working directory is unavailable: {}",
            self.cwd.display()
        );
        ensure!(
            self.home.is_absolute() && self.home.is_dir(),
            "host home directory is unavailable: {}",
            self.home.display()
        );
        ensure!(
            self.shell.is_absolute() && self.shell.is_file(),
            "host shell is unavailable: {}",
            self.shell.display()
        );
        rustix::fs::access(&self.shell, rustix::fs::Access::EXEC_OK)
            .with_context(|| format!("cannot execute host shell {}", self.shell.display()))?;
        // portable-pty sets argv[0] to -<shell> for a login shell. The PTY
        // supplies interactive stdin. No startup command or editor overrides.
        let mut cmd = CommandBuilder::new_default_prog();
        cmd.env_clear();
        cmd.env("HOME", &self.home);
        cmd.env("SHELL", &self.shell);
        cmd.cwd(&self.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("LANG", "en_US.UTF-8");
        // Do not inherit the service environment, agent sockets or tokens.
        for key in [
            "PATH",
            "USER",
            "LOGNAME",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TMPDIR",
            "TZ",
            "EDITOR",
            "VISUAL",
            "PAGER",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "ZDOTDIR",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        Ok(cmd)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

pub enum Close {
    Confirm(SessionId),
    Closed,
}

#[derive(Default)]
pub struct Sessions {
    entries: HashMap<SessionId, (HostShell, Session)>,
    closing: Vec<Receiver<()>>,
}

impl Sessions {
    pub fn open(&mut self, host: HostShell, size: PtySize) -> Result<SessionId> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let session = Session::start(host.command()?, size)?;
        let id = SessionId(NEXT.fetch_add(1, Ordering::Relaxed));
        self.entries.insert(id, (host, session));
        Ok(id)
    }

    pub fn get(&self, id: SessionId) -> Option<&Session> {
        self.entries.get(&id).map(|(_, s)| s)
    }

    pub fn destination(&self, id: SessionId) -> Option<&HostShell> {
        self.entries.get(&id).map(|(host, _)| host)
    }

    /// Start first so a failed retry leaves the exited pane and history intact.
    pub fn restart(&mut self, id: SessionId) -> Result<SessionId> {
        let (host, old) = self.entries.get(&id).context("unknown terminal")?;
        ensure!(old.status() != Status::Running, "terminal is still running");
        let new_id = self.open(host.clone(), old.size())?;
        self.confirm_close(id);
        Ok(new_id)
    }

    pub fn request_close(&mut self, id: SessionId) -> Close {
        if self.get(id).is_some_and(|s| s.status() == Status::Running) {
            return Close::Confirm(id);
        }
        self.confirm_close(id);
        Close::Closed
    }

    /// Confirmation targets the observed launch, never the currently focused pane.
    pub fn confirm_close(&mut self, id: SessionId) {
        self.closing.retain(|rx| !rx.is_closed());
        if let Some((_, session)) = self.entries.remove(&id) {
            self.closing.push(session.close());
        }
    }

    /// Signal every worker at once, then let the app await cleanup off the UI thread.
    pub fn shutdown(&mut self) -> impl Future<Output = ()> + use<> {
        let mut pending = std::mem::take(&mut self.closing);
        pending.extend(
            self.entries
                .drain()
                .map(|(_, (_, session))| session.close()),
        );
        async move {
            for rx in pending {
                let _ = rx.recv().await;
            }
        }
    }
}
