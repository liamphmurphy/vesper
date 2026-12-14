//! `vesper-contained-exec <policy-json> -- COMMAND [ARG...]`: applies a
//! contained turn's sandbox to itself, irreversibly, then execs COMMAND.
//! Linux: Landlock (ABI 4+, with TCP rules) and seccomp's network baseline
//! via `nono`, run inside the bubblewrap namespace the node set up, plus a
//! loopback forwarder bridging chosen ports to node-side Unix sockets.
//! macOS: Seatbelt via `nono`. Refuses (exit 126) when the policy can't be
//! enforced: it never runs COMMAND unsandboxed.
//!
//! The policy JSON is written by vesper-node (`contained::ContainedPolicy`);
//! keep the two definitions in step.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Exit code when the command was refused.
pub const EXIT_SANDBOX_REFUSED: i32 = 126;

fn main() {
    std::process::exit(sandbox_exec_main(std::env::args_os().collect()));
}

/// A loopback port inside a Linux sandbox forwarded to a node-side Unix
/// socket (the proxy, Vesper's MCP endpoint).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgePort {
    pub port: u16,
    /// The socket's path inside the sandbox (under [`BRIDGE_MOUNT`]).
    pub socket: PathBuf,
}

/// What the helper applies to itself. Serialized into its argv (paths and
/// ports only, never secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainedPolicy {
    /// Read-write paths (workspace, cache, harness state).
    pub rw: Vec<PathBuf>,
    /// Read-only paths (toolchains, credential scratch, the bridge dir).
    pub ro: Vec<PathBuf>,
    /// Loopback port of the egress proxy; `None` blocks the network.
    pub proxy_port: Option<u16>,
    /// Other loopback ports the process may connect to (Vesper's MCP).
    pub localhost_ports: Vec<u16>,
    /// Linux: loopback ports the helper forwards to node-side sockets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridges: Vec<BridgePort>,
}

/// Builds the nono capability set for `policy`.
pub fn capabilities(policy: &ContainedPolicy) -> Result<nono::CapabilitySet, String> {
    let mut caps = nono::CapabilitySet::new();
    for p in &policy.ro {
        caps = grant(caps, p, nono::AccessMode::Read)?;
    }
    for p in &policy.rw {
        caps = grant(caps, p, nono::AccessMode::ReadWrite)?;
    }
    for dev in ["/dev/null", "/dev/zero", "/dev/tty"] {
        if Path::new(dev).exists() {
            caps = caps
                .allow_file(dev, nono::AccessMode::ReadWrite)
                .map_err(|e| format!("{dev}: {e}"))?;
        }
    }
    for dev in ["/dev/urandom", "/dev/random"] {
        if Path::new(dev).exists() {
            caps = caps
                .allow_file(dev, nono::AccessMode::Read)
                .map_err(|e| format!("{dev}: {e}"))?;
        }
    }
    #[cfg(target_os = "macos")]
    if Path::new("/dev/fd").is_dir() {
        caps = grant(caps, Path::new("/dev/fd"), nono::AccessMode::ReadWrite)?;
    }
    // Linux: inside the sandbox's own PID namespace /proc lists only the
    // sandbox's processes (bubblewrap mounts a fresh one).
    #[cfg(target_os = "linux")]
    {
        caps = grant(caps, Path::new("/proc"), nono::AccessMode::Read)?;
    }
    caps = match policy.proxy_port {
        Some(port) => caps.proxy_only(port),
        None => caps.block_network(),
    };
    let mut ports: Vec<u16> = policy.localhost_ports.clone();
    // The forwarder binds the bridged ports inside the sandbox.
    ports.extend(policy.bridges.iter().map(|b| b.port));
    ports.sort_unstable();
    ports.dedup();
    for port in ports {
        caps = caps.allow_localhost_port(port);
    }
    Ok(caps)
}

fn grant(
    caps: nono::CapabilitySet,
    path: &Path,
    mode: nono::AccessMode,
) -> Result<nono::CapabilitySet, String> {
    if path.is_dir() {
        caps.allow_path(path, mode)
    } else if path.exists() {
        caps.allow_file(path, mode)
    } else {
        return Ok(caps);
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

/// Applies `policy` to the calling process, irreversibly. Fails closed.
pub fn apply(policy: &ContainedPolicy) -> Result<(), String> {
    let caps = capabilities(policy)?;
    #[cfg(target_os = "linux")]
    {
        let abi = nono::Sandbox::detect_abi().map_err(|e| e.to_string())?;
        if !abi.has_network() {
            return Err(format!(
                "Landlock {:?} has no TCP rules (needs Linux 6.7+)",
                abi.abi
            ));
        }
        // The CLI's baseline: seccomp also refuses UDP, raw sockets and
        // io_uring, which Landlock's TCP-only rules don't cover.
        let fallback = nono::Sandbox::apply_seccomp_with_abi(
            &caps,
            &abi,
            nono::sandbox::SeccompOpts::network_baseline(),
        )
        .map_err(|e| e.to_string())?;
        // A fallback would need a seccomp-notify supervisor, which Vesper
        // doesn't run: refuse rather than run with weaker rules.
        if !matches!(fallback, nono::sandbox::SeccompNetFallback::None) {
            return Err(format!("unsupported network fallback {fallback:?}"));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        nono::Sandbox::apply_auto(&caps).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = caps;
        Err("contained turns need Linux or macOS".into())
    }
}

/// `vesper-contained-exec <policy-json> -- COMMAND [ARG...]` (`args[0]` is the
/// program name): applies the policy, starts the Linux bridge forwarder,
/// then execs COMMAND. Returns only on failure (the exit code). Must run
/// before the process starts any threads (it forks on Linux).
pub fn sandbox_exec_main(args: Vec<OsString>) -> i32 {
    let refuse = |msg: String| {
        eprintln!("vesper-contained-exec: refusing to run unsandboxed: {msg}");
        EXIT_SANDBOX_REFUSED
    };
    let mut it = args.into_iter().skip(1);
    let Some(policy_raw) = it.next() else {
        return refuse("missing policy".into());
    };
    if it.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
        return refuse("expected -- before the command".into());
    }
    let argv: Vec<OsString> = it.collect();
    if argv.is_empty() {
        return refuse("missing command".into());
    }
    let policy: ContainedPolicy = match serde_json::from_str(&policy_raw.to_string_lossy()) {
        Ok(p) => p,
        Err(e) => return refuse(format!("bad policy: {e}")),
    };
    // The forwarder's ports are bound before Landlock applies (it may
    // refuse `bind` afterwards); it starts serving only once the policy is
    // in force, so it runs sandboxed too.
    #[cfg(target_os = "linux")]
    let listeners = match forwarder::bind(&policy.bridges) {
        Ok(l) => l,
        Err(e) => return refuse(format!("bridge: {e}")),
    };
    if let Err(e) = apply(&policy) {
        return refuse(e);
    }
    #[cfg(target_os = "linux")]
    if !listeners.is_empty()
        && let Err(e) = forwarder::start(listeners)
    {
        return refuse(format!("bridge: {e}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let err = std::process::Command::new(&argv[0]).args(&argv[1..]).exec();
        eprintln!("vesper-contained-exec: exec {:?}: {err}", argv[0]);
        127
    }
    #[cfg(not(unix))]
    {
        refuse("unsupported platform".into())
    }
}

/// Linux: a process inside the sandbox's network namespace listening on
/// the bridged loopback ports and relaying each connection to its
/// node-side Unix socket.
#[cfg(target_os = "linux")]
mod forwarder {
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    use super::BridgePort;

    type Listeners = Vec<(TcpListener, PathBuf)>;

    /// Binds every bridged port on loopback (and `::1`, best effort:
    /// `localhost` may resolve to it first).
    pub(super) fn bind(bridges: &[BridgePort]) -> Result<Listeners, String> {
        let mut out = Vec::new();
        for b in bridges {
            let l = TcpListener::bind(("127.0.0.1", b.port))
                .map_err(|e| format!("127.0.0.1:{}: {e}", b.port))?;
            out.push((l, b.socket.clone()));
            if let Ok(l) = TcpListener::bind(("::1", b.port)) {
                out.push((l, b.socket.clone()));
            }
        }
        Ok(out)
    }

    /// Forks the forwarder serving `listeners` and returns once it runs.
    pub(super) fn start(listeners: Listeners) -> Result<(), String> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid two-element array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!("pipe: {}", std::io::Error::last_os_error()));
        }
        let [read_fd, write_fd] = fds;
        // SAFETY: the helper is single-threaded here (it runs before any
        // runtime starts), so the child may allocate and spawn threads.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(format!("fork: {}", std::io::Error::last_os_error()));
        }
        if pid == 0 {
            // SAFETY: closing our copy of the read end.
            unsafe { libc::close(read_fd) };
            detach_stdio();
            serve(listeners, write_fd);
            // SAFETY: leaving the forked child without running the parent's
            // exit handlers.
            unsafe { libc::_exit(0) };
        }
        // The forwarder holds the listeners now; the command doesn't.
        drop(listeners);
        // SAFETY: closing our copy of the write end.
        unsafe { libc::close(write_fd) };
        let mut status = [0u8; 1];
        let mut pfd = libc::pollfd {
            fd: read_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is valid for one entry.
        let ready = unsafe { libc::poll(&mut pfd, 1, 10_000) };
        // SAFETY: `status` is a valid one-byte buffer.
        let n = if ready == 1 {
            unsafe { libc::read(read_fd, status.as_mut_ptr().cast(), 1) }
        } else {
            0
        };
        // SAFETY: closing the read end.
        unsafe { libc::close(read_fd) };
        if n == 1 && status[0] == b'K' {
            Ok(())
        } else {
            Err("forwarder did not start".into())
        }
    }

    /// The forwarder must not hold the harness's output pipes open (the
    /// node waits for EOF on them).
    fn detach_stdio() {
        // SAFETY: plain fd juggling on the forked child's own descriptors.
        unsafe {
            let devnull = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
            if devnull >= 0 {
                for fd in 0..=2 {
                    libc::dup2(devnull, fd);
                }
                if devnull > 2 {
                    libc::close(devnull);
                }
            }
        }
    }

    fn serve(listeners: Listeners, ready_fd: libc::c_int) {
        signal(ready_fd, b'K');
        let handles: Vec<_> = listeners
            .into_iter()
            .map(|(l, sock)| std::thread::spawn(move || accept_loop(&l, &sock)))
            .collect();
        for h in handles {
            let _ = h.join();
        }
    }

    fn signal(fd: libc::c_int, byte: u8) {
        // SAFETY: writing one byte from a valid buffer, then closing.
        unsafe {
            libc::write(fd, (&raw const byte).cast(), 1);
            libc::close(fd);
        }
    }

    fn accept_loop(listener: &TcpListener, socket: &Path) {
        for conn in listener.incoming() {
            let Ok(tcp) = conn else { continue };
            let socket = socket.to_path_buf();
            std::thread::spawn(move || {
                if let Ok(unix) = UnixStream::connect(&socket) {
                    relay(tcp, unix);
                }
            });
        }
    }

    fn relay(tcp: TcpStream, unix: UnixStream) {
        let (Ok(tcp2), Ok(unix2)) = (tcp.try_clone(), unix.try_clone()) else {
            return;
        };
        let up = std::thread::spawn(move || {
            copy(tcp2, unix2, |s| {
                let _ = s.shutdown(Shutdown::Write);
            })
        });
        copy(unix, tcp, |s| {
            let _ = s.shutdown(Shutdown::Write);
        });
        let _ = up.join();
    }

    fn copy<R: std::io::Read, W: std::io::Write>(mut from: R, mut to: W, done: impl Fn(&W)) {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        done(&to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_bad_invocations() {
        let os = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(sandbox_exec_main(os(&["x"])), EXIT_SANDBOX_REFUSED);
        assert_eq!(
            sandbox_exec_main(os(&["x", "{}", "true"])),
            EXIT_SANDBOX_REFUSED
        );
        assert_eq!(
            sandbox_exec_main(os(&["x", "{}", "--"])),
            EXIT_SANDBOX_REFUSED
        );
        assert_eq!(
            sandbox_exec_main(os(&["x", "nope", "--", "true"])),
            EXIT_SANDBOX_REFUSED
        );
    }

    /// The node's policy JSON (vesper-node `contained::ContainedPolicy`).
    #[test]
    fn reads_the_nodes_policy_json() {
        let raw = r#"{"rw":["/w"],"ro":["/usr","/run/vesper-bridge"],"proxy_port":4000,"localhost_ports":[8000],"bridges":[{"port":4000,"socket":"/run/vesper-bridge/4000.sock"}]}"#;
        let p: ContainedPolicy = serde_json::from_str(raw).unwrap();
        assert_eq!(p.proxy_port, Some(4000));
        assert_eq!(
            p.bridges[0].socket,
            PathBuf::from("/run/vesper-bridge/4000.sock")
        );
        let minimal: ContainedPolicy =
            serde_json::from_str(r#"{"rw":[],"ro":[],"proxy_port":null,"localhost_ports":[]}"#)
                .unwrap();
        assert!(minimal.bridges.is_empty());
    }

    /// Where the kernel can't enforce the policy, the helper must refuse
    /// rather than exec the command unsandboxed. Applying a sandbox can't be
    /// undone, so the helper runs in a child copy of this test binary.
    #[test]
    fn fails_closed_without_kernel_support() {
        const MARKER_ENV: &str = "CONTAINED_EXEC_TEST_MARKER";
        if let Some(marker) = std::env::var_os(MARKER_ENV) {
            std::process::exit(sandbox_exec_main(vec![
                "x".into(),
                r#"{"rw":[],"ro":[],"proxy_port":null,"localhost_ports":[]}"#.into(),
                "--".into(),
                "touch".into(),
                marker,
            ]));
        }
        #[cfg(target_os = "linux")]
        if nono::Sandbox::detect_abi().is_ok_and(|a| a.has_network()) {
            eprintln!("kernel supports Landlock TCP rules; fail-closed path not exercised");
            return;
        }
        let marker = std::env::temp_dir().join(format!("contained-ran-{}", std::process::id()));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::fails_closed_without_kernel_support"])
            .env(MARKER_ENV, &marker)
            .status()
            .unwrap();
        assert!(!marker.exists(), "command ran without a sandbox");
        // Seatbelt applies wherever the helper isn't already inside one, and
        // the empty policy then denies exec'ing `touch` at all.
        #[cfg(target_os = "macos")]
        assert!(
            matches!(status.code(), Some(EXIT_SANDBOX_REFUSED | 127)),
            "{status}"
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(status.code(), Some(EXIT_SANDBOX_REFUSED));
    }
}
