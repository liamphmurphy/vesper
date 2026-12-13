//! `exec_start` (agent.go `handleExec`): runs a command with the caller's
//! env, cwd, uid/gid and cgroup limits, streams its output, and takes
//! stdin, resize and signal frames until it exits.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Instant;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::process::{Child, ChildStdin, Command};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use vesper_guest_proto::{
    ExecExit, ExecReq, FRAME_EXEC_EXIT, FRAME_RESIZE, FRAME_SIGNAL, FRAME_STDERR, FRAME_STDIN,
    FRAME_STDIN_EOF, FRAME_STDOUT, Frame, SyncWriter, decode_resize, decode_signal, read_frame,
    write_error_response, write_json_frame, write_response,
};

use super::{AgentServer, blocking, look_path_in, resolve_command};
use crate::fileops::goerr::OsError;
use crate::fileops::{self};
use crate::init::{self, spawn_gate};
use crate::pty::{PtyMaster, open_pty};

const SIGKILL: u32 = 9;

type Writer<C> = Arc<SyncWriter<WriteHalf<C>>>;

/// Where the host's stdin frames go.
enum StdinSink {
    Pipe(Option<ChildStdin>),
    Pty(Arc<PtyMaster>),
}

impl AgentServer {
    pub(super) async fn handle_exec<C>(self: &Arc<Self>, mut conn: C, id: u32, input: ExecReq)
    where
        C: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let Some(argv0) = input.argv.first().cloned() else {
            let _ = write_error_response(&mut conn, id, "empty argv").await;
            return;
        };
        let roots = self.writable_roots.clone();
        let files = input.files.clone();
        if let Err(e) = blocking(move || fileops::write_guest_files(&roots, &files)).await {
            let _ = write_error_response(&mut conn, id, &e.to_string()).await;
            return;
        }
        let cg_name = self.unique_cgroup_name(&input.cgroup_name);
        let cg_path =
            match init::apply_cgroup_limits(&cg_name, input.memory_limit_bytes, input.pids_limit) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(name = %cg_name, err = %e, "cgroup setup failed");
                    String::new()
                }
            };

        let started = match self.start_child(&input, &argv0, &cg_path) {
            Ok(s) => s,
            Err(e) => {
                let _ = write_error_response(&mut conn, id, &e.to_string()).await;
                init::kill_and_check_oom(&cg_path).await;
                return;
            }
        };
        let Started {
            mut child,
            pid,
            pty,
            cgroup_attached,
        } = started;

        if !cg_path.is_empty()
            && !cgroup_attached
            && let Err(e) = init::add_pid_to_cgroup(&cg_path, pid)
        {
            tracing::warn!(pid, err = %e, "attach pid to cgroup");
        }

        let start_time = Instant::now();
        if self.trace {
            tracing::info!(id, argv0 = %argv0, uid = input.uid, tty = input.tty, pid, "exec started");
        }
        if let Err(e) = write_response::<_, ()>(&mut conn, id, None).await {
            if self.trace {
                tracing::info!(id, err = %e, "exec start reply failed");
            }
            init::signal_process_group(pid, SIGKILL);
            let _ = child.wait().await;
            self.execs.untrack(pid_i32(pid));
            init::kill_and_check_oom(&cg_path).await;
            return;
        }

        let (rd, wr) = tokio::io::split(conn);
        let sw: Writer<C> = Arc::new(SyncWriter::new(wr));
        let child_exited = CancellationToken::new();

        let mut streams: Vec<JoinHandle<()>> = Vec::new();
        let sink = match &pty {
            Some(master) => {
                streams.push(self.spawn_pty_reader(
                    Arc::clone(master),
                    Arc::clone(&sw),
                    id,
                    child_exited.clone(),
                ));
                StdinSink::Pty(Arc::clone(master))
            }
            None => {
                if let Some(out) = child.stdout.take() {
                    streams.push(self.spawn_pipe_reader(out, FRAME_STDOUT, Arc::clone(&sw), id));
                }
                if let Some(err) = child.stderr.take() {
                    streams.push(self.spawn_pipe_reader(err, FRAME_STDERR, Arc::clone(&sw), id));
                }
                StdinSink::Pipe(child.stdin.take())
            }
        };

        // Host -> guest stdin/resize/signal pump. It ends when the host hangs
        // up or the exec is over; either way it then kills what is left of
        // the process group (Go's pump saw the connection close after the
        // handler returned, and did the same).
        let exec_done = CancellationToken::new();
        tokio::spawn(pump_host_frames(
            rd,
            sink,
            pid,
            exec_done.clone(),
            self.trace,
            id,
        ));

        let wait_result = child.wait().await;
        self.execs.untrack(pid_i32(pid));
        init::signal_process_group(pid, SIGKILL);
        let oom = init::kill_and_check_oom(&cg_path).await;
        if pty.is_some() {
            child_exited.cancel();
        }
        // Drain output readers after killing lingering background writers in
        // the process group and cgroup so orphaned descendants holding pipe
        // FDs cannot hang the exec, while still flushing every buffered frame
        // before FRAME_EXEC_EXIT.
        for s in streams.drain(..) {
            let _ = s.await;
        }
        let mut exit = exit_report(wait_result);
        exit.oom_killed = oom;
        if self.cancel.is_cancelled() && exit.error.is_empty() && exit.code == 0 {
            exit.code = 130;
        }
        let werr = write_json_frame(&sw, FRAME_EXEC_EXIT, id, &exit).await;
        exec_done.cancel();
        if self.trace {
            tracing::info!(
                id,
                code = exit.code,
                error = %exit.error,
                took = ?start_time.elapsed(),
                exit_frame_err = ?werr.err(),
                "exec finished"
            );
        }
    }

    /// Builds and starts the child (Go: `exec.Command`,
    /// `setupChildSysProcAttr`, then `Start` or `startPTY`), tracking its PID
    /// before the orphan reaper can see it exit.
    fn start_child(&self, input: &ExecReq, argv0: &str, cg_path: &str) -> Result<Started, OsError> {
        let mut env: BTreeMap<String, String> = std::env::vars_os()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        env.extend(input.env.iter().map(|(k, v)| (k.clone(), v.clone())));
        let resolved = look_path_in(argv0, env.get("PATH").map_or("", String::as_str));
        let program = resolve_command(&resolved)?;

        let mut cmd = Command::new(&program);
        cmd.arg0(argv0)
            .args(&input.argv[1..])
            .env_clear()
            .envs(&env)
            .kill_on_drop(false);
        if !input.dir.is_empty() {
            cmd.current_dir(&input.dir);
        }

        let (pty, slave) = if input.tty {
            let (master, slave) = open_pty(input.rows, input.cols)?;
            (Some(Arc::new(master)), Some(slave))
        } else {
            (None, None)
        };
        let cgroup_procs = configure_child(&mut cmd, input, cg_path)?;
        let cgroup_attached = cgroup_procs.is_some();
        if let Some(slave) = &slave {
            cmd.stdin(stdio_from(slave)?)
                .stdout(stdio_from(slave)?)
                .stderr(stdio_from(slave)?);
        } else {
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }

        let spawned = {
            let _gate = spawn_gate();
            let spawned = cmd.spawn();
            if let Ok(child) = &spawned
                && let Some(pid) = child.id()
            {
                self.execs.track(pid_i32(pid));
            }
            spawned
        };
        // The child has its own copies; ours must close so the PTY master
        // sees EOF once the child's are gone.
        drop(cmd);
        drop(slave);
        drop(cgroup_procs);
        let child = spawned.map_err(|e| OsError::path("fork/exec", program.clone(), e.into()))?;
        let pid = child.id().unwrap_or(0);
        Ok(Started {
            child,
            pid,
            pty,
            cgroup_attached,
        })
    }

    fn spawn_pipe_reader<C, R>(
        &self,
        mut r: R,
        frame_type: u8,
        sw: Writer<C>,
        id: u32,
    ) -> JoinHandle<()>
    where
        C: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let trace = self.trace;
        tokio::spawn(async move {
            let mut buf = vec![0u8; 32 << 10];
            loop {
                match r.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        let f = Frame::new(frame_type, id, buf[..n].to_vec());
                        if let Err(e) = sw.write_frame(&f).await {
                            if trace {
                                tracing::info!(id, frame = frame_type, err = %e, "exec output write failed");
                            }
                            return;
                        }
                    }
                }
            }
        })
    }

    /// Streams PTY output. After the child exits, it takes what the terminal
    /// still buffers and stops, even if a background process keeps the
    /// terminal open (Go closed the master at that point).
    fn spawn_pty_reader<C>(
        &self,
        master: Arc<PtyMaster>,
        sw: Writer<C>,
        id: u32,
        child_exited: CancellationToken,
    ) -> JoinHandle<()>
    where
        C: AsyncWrite + Unpin + Send + 'static,
    {
        let trace = self.trace;
        tokio::spawn(async move {
            let mut buf = vec![0u8; 32 << 10];
            loop {
                let n = tokio::select! {
                    biased;
                    r = master.read(&mut buf) => match r {
                        Ok(n) if n > 0 => n,
                        _ => return,
                    },
                    () = child_exited.cancelled() => match master.try_read_now(&mut buf) {
                        Some(n) => n,
                        None => return,
                    },
                };
                let f = Frame::new(FRAME_STDOUT, id, buf[..n].to_vec());
                if let Err(e) = sw.write_frame(&f).await {
                    if trace {
                        tracing::info!(id, frame = FRAME_STDOUT, err = %e, "exec output write failed");
                    }
                    return;
                }
            }
        })
    }
}

struct Started {
    child: Child,
    pid: u32,
    pty: Option<Arc<PtyMaster>>,
    cgroup_attached: bool,
}

fn pid_i32(pid: u32) -> i32 {
    i32::try_from(pid).unwrap_or(i32::MAX)
}

fn stdio_from(fd: &OwnedFd) -> Result<Stdio, OsError> {
    fd.try_clone().map(Stdio::from).map_err(OsError::from)
}

/// Go's `setupChildSysProcAttr` on Linux: a new process group (or session
/// with the PTY as controlling terminal), the caller's uid/gid, and the
/// exec's cgroup joined before the program runs. Returns the open
/// `cgroup.procs` the child writes itself into, if any.
#[cfg(target_os = "linux")]
fn configure_child(
    cmd: &mut Command,
    input: &ExecReq,
    cg_path: &str,
) -> Result<Option<OwnedFd>, OsError> {
    if input.uid > 0 || input.gid > 0 {
        // Go's syscall.Credential takes uint32s; std also drops
        // supplementary groups when root changes uid.
        cmd.uid(input.uid as u32).gid(input.gid as u32);
    }
    let tty = input.tty;
    if !tty {
        cmd.process_group(0);
    }
    let cgroup_procs = init::open_cgroup_procs(cg_path);
    let cg_fd = cgroup_procs.as_ref().map(AsRawFd::as_raw_fd);
    // Built here, before fork: pre_exec must not allocate.
    let seccomp = super::seccomp::seccomp_program(super::seccomp::AUDIT_ARCH_NATIVE);
    // SAFETY: the closure runs in the forked child before exec and only
    // makes async-signal-safe syscalls (write, prctl, setsid, ioctl) on
    // descriptors that stay open in the child.
    unsafe {
        cmd.pre_exec(move || {
            if let Some(fd) = cg_fd {
                // "0" is the writing process: join the cgroup.
                if libc::write(fd, b"0".as_ptr().cast(), 1) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            // Turns never need to gain privileges (setuid/file caps):
            // prctl is a plain syscall, async-signal-safe.
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Fail closed: this path only runs for guest turns, so a turn
            // that can't be confined must not start at all (like NNP above).
            super::seccomp::install(&seccomp)?;
            if tty {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Stdio is already the slave: make it the controlling tty.
                if libc::ioctl(0, libc::TIOCSCTTY, 1) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(cgroup_procs)
}

/// Go's `setupChildSysProcAttr` on macOS (`init_darwin.go`): a new process
/// group (or session when `tty` is set) and optional uid/gid, without cgroups.
#[cfg(target_os = "macos")]
fn configure_child(
    cmd: &mut Command,
    input: &ExecReq,
    _cg_path: &str,
) -> Result<Option<OwnedFd>, OsError> {
    if !input.dir.is_empty()
        && let Err(e) = std::fs::metadata(&input.dir)
    {
        return Err(OsError::path("chdir", input.dir.clone(), e.into()));
    }
    if input.uid > 0 || input.gid > 0 {
        cmd.uid(input.uid as u32).gid(input.gid as u32);
    }
    let tty = input.tty;
    if !tty {
        cmd.process_group(0);
    } else {
        // SAFETY: setsid(2) is async-signal-safe in the forked child.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    Ok(None)
}

/// init_other.go sets no process attributes; like `os.StartProcess` without
/// `SysProcAttr`, a missing working directory fails before forking.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn configure_child(
    _cmd: &mut Command,
    input: &ExecReq,
    _cg_path: &str,
) -> Result<Option<OwnedFd>, OsError> {
    if !input.dir.is_empty() {
        if let Err(e) = std::fs::metadata(&input.dir) {
            return Err(OsError::path("chdir", input.dir.clone(), e.into()));
        }
    }
    Ok(None)
}

/// The exit report for a finished wait, as Go builds it from `cmd.Wait`.
fn exit_report(wait: std::io::Result<ExitStatus>) -> ExecExit {
    use std::os::unix::process::ExitStatusExt;
    match wait {
        Ok(st) if st.success() => ExecExit::default(),
        Ok(st) => ExecExit {
            code: match (st.signal(), st.code()) {
                (Some(sig), _) => 128 + i64::from(sig),
                (None, Some(code)) => i64::from(code),
                (None, None) => -1,
            },
            ..Default::default()
        },
        Err(e) => ExecExit {
            code: 1,
            error: OsError::from(e).to_string(),
            ..Default::default()
        },
    }
}

/// Reads stdin, stdin-EOF, resize and signal frames from the host until the
/// connection ends or the exec is over, then kills the process group.
async fn pump_host_frames<C>(
    mut rd: ReadHalf<C>,
    mut sink: StdinSink,
    pid: u32,
    exec_done: CancellationToken,
    trace: bool,
    id: u32,
) where
    C: AsyncRead + Unpin,
{
    loop {
        let frame = tokio::select! {
            () = exec_done.cancelled() => break,
            f = read_frame(&mut rd) => f,
        };
        let f = match frame {
            Ok(f) => f,
            Err(e) => {
                if trace {
                    tracing::info!(id, err = %e, "exec connection read ended");
                }
                // Host closed or disconnected: terminate the child group.
                break;
            }
        };
        match f.frame_type {
            FRAME_STDIN if !f.data.is_empty() => match &mut sink {
                StdinSink::Pipe(Some(stdin)) => {
                    let _ = stdin.write_all(&f.data).await;
                }
                StdinSink::Pipe(None) => {}
                StdinSink::Pty(master) => {
                    let _ = master.write_all(&f.data).await;
                }
            },
            FRAME_STDIN_EOF => match &mut sink {
                StdinSink::Pipe(stdin) => drop(stdin.take()),
                // Ctrl-D: end of input for the terminal's reader.
                StdinSink::Pty(master) => {
                    let _ = master.write_all(&[0x04]).await;
                }
            },
            FRAME_RESIZE => {
                if let StdinSink::Pty(master) = &sink
                    && let Ok((rows, cols)) = decode_resize(&f.data)
                {
                    let _ = master.resize(rows, cols);
                }
            }
            FRAME_SIGNAL => {
                if let Ok(sig) = decode_signal(&f.data) {
                    init::signal_process_group(pid, sig);
                }
            }
            _ => {}
        }
    }
    drop(sink);
    init::signal_process_group(pid, SIGKILL);
}
