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

    #[cfg(test)]
    pub(super) fn command(&self) -> Result<CommandBuilder> {
        self.build(&Program::Login)
    }
    fn build(&self, program: &Program) -> Result<CommandBuilder> {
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
        let mut cmd = match program {
            Program::Login => CommandBuilder::new_default_prog(),
            Program::Startup(script) => {
                let mut cmd = CommandBuilder::new(&self.shell);
                cmd.args(["-lc", script.as_str()]);
                cmd
            }
            Program::Ssh(target) => {
                validate_ssh(target)?;
                let mut cmd = CommandBuilder::new("/usr/bin/ssh");
                cmd.args(["-a", "--", target]);
                cmd
            }
            Program::Editor { argv, .. } => {
                let mut cmd = CommandBuilder::new(argv.first().context("No editor configured")?);
                cmd.args(&argv[1..]);
                cmd
            }
        };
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
            "NVIM_APPNAME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "PAGER",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "ZDOTDIR",
            "VESPER_TUI_CONFIG",
            "VESPER_TUI_PROFILE",
        ] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        // Bundled desktop installs ship the CLI alongside the app's resources.
        // Keep any CLI the user already put on PATH ahead of that fallback.
        if let Ok(exe) = env::current_exe()
            && let Some(mac) = exe.parent().filter(|p| p.ends_with("Contents/MacOS"))
            && let Some(bin) = mac.parent().map(|p| p.join("Resources/bin"))
            && bin.join("vesper").is_file()
            && let Some(path) = env::var_os("PATH")
            && let Ok(path) = env::join_paths(env::split_paths(&path).chain([bin]))
        {
            cmd.env("PATH", path);
        }
        if matches!(program, Program::Editor { lazy: true, .. }) {
            cmd.env("NVIM_APPNAME", "vesper-lazyvim");
        }
        if matches!(program, Program::Ssh(_))
            && let Some(agent) = env::var_os("SSH_AUTH_SOCK")
        {
            cmd.env("SSH_AUTH_SOCK", agent);
        }
        Ok(cmd)
    }
}

#[derive(Clone)]
pub enum Program {
    Login,
    Startup(String),
    Ssh(String),
    Editor { argv: Vec<String>, lazy: bool },
}

pub fn validate_ssh(target: &str) -> Result<()> {
    ensure!(
        !target.is_empty()
            && target.len() <= 320
            && !target.starts_with('-')
            && target.split('@').count() <= 2
            && target
                .split('@')
                .all(|s| !s.is_empty() && !s.starts_with('-'))
            && target
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-@:%".contains(&b)),
        "Enter a host, user@host or SSH config alias without flags."
    );
    Ok(())
}

#[derive(Clone)]
pub enum Launch {
    Local(HostShell, Program),
    Remote {
        label: String,
        connect: std::sync::Arc<dyn Fn(super::RemoteIo) -> Result<()> + Send + Sync>,
    },
}
impl From<HostShell> for Launch {
    fn from(host: HostShell) -> Self {
        Self::Local(host, Program::Login)
    }
}
impl Launch {
    pub fn label(&self) -> String {
        match self {
            Self::Local(_, Program::Ssh(target)) => format!("SSH · {target}"),
            Self::Local(_, _) => "Host".into(),
            Self::Remote { label, .. } => label.clone(),
        }
    }
    pub fn local(&self) -> Option<&HostShell> {
        match self {
            Self::Local(_, Program::Ssh(_)) | Self::Remote { .. } => None,
            Self::Local(h, _) => Some(h),
        }
    }
    fn start(&self, size: PtySize) -> Result<Session> {
        match self {
            Self::Local(host, program) => Session::start(host.build(program)?, size),
            Self::Remote { connect, .. } => {
                let (session, io) = Session::remote(size)?;
                connect(io)?;
                Ok(session)
            }
        }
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
    entries: HashMap<SessionId, (Launch, Session)>,
    closing: Vec<Receiver<()>>,
}

impl Sessions {
    pub fn open(&mut self, host: impl Into<Launch>, size: PtySize) -> Result<SessionId> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let host = host.into();
        let session = host.start(size)?;
        let id = SessionId(NEXT.fetch_add(1, Ordering::Relaxed));
        self.entries.insert(id, (host, session));
        Ok(id)
    }

    pub fn get(&self, id: SessionId) -> Option<&Session> {
        self.entries.get(&id).map(|(_, s)| s)
    }

    pub fn destination(&self, id: SessionId) -> Option<&HostShell> {
        self.entries.get(&id).and_then(|(host, _)| host.local())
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

#[cfg(test)]
mod destination_tests {
    use super::*;

    #[test]
    fn ssh_is_a_single_destination_argument_without_agent_forwarding() {
        for name in [
            "-A",
            "a b",
            "ssh://host",
            "user@-p",
            "a@b@c",
            "user@host\ncommand",
        ] {
            assert!(validate_ssh(name).is_err());
        }
        let tmp = tempfile::tempdir().unwrap();
        let h = HostShell {
            home: tmp.path().into(),
            cwd: tmp.path().into(),
            shell: "/bin/sh".into(),
        };
        let cmd = h.build(&Program::Ssh("me@studio".into())).unwrap();
        let args = cmd
            .get_argv()
            .iter()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(args, ["/usr/bin/ssh", "-a", "--", "me@studio"]);
    }
}
