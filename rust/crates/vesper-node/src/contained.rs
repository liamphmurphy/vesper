//! The `contained` backend: a host turn that runs with the machine's own
//! toolchains, inside a kernel sandbox. See Knowledge: Architecture/Contained
//! host backend: kernel-sandboxed host turns.
//!
//! | | macOS | Linux |
//! |---|---|---|
//! | Files | Seatbelt (`nono`) | bubblewrap binding only the grants, then Landlock (`nono`) inside |
//! | Network | Seatbelt: `localhost:<proxy>` / `localhost:<mcp>` only | private network namespace; a loopback forwarder bridges to the node over Unix sockets |
//! | Unix sockets | Seatbelt denies paths it wasn't given | not mounted at all |
//! | Processes | Seatbelt `same-sandbox` only | private PID namespace and `/proc` |
//!
//! Egress goes through a per-turn [`EgressProxy`] in the node (domain
//! allowlist, session token). The policy is applied by `vesper sandbox-exec`
//! ([`sandbox_exec_main`]), which applies it to itself (irreversibly) and
//! then execs the harness. Everything fails closed: a machine that can't
//! enforce the policy ([`preflight`]) refuses the turn.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::NodeError;

/// Env var naming a sandbox helper binary to use instead of
/// `<current vesper binary> sandbox-exec` (tests, standalone nodes).
pub const SANDBOX_EXEC_BIN_ENV: &str = "VESPER_SANDBOX_EXEC_BIN";
/// The `vesper` subcommand that applies a policy and execs a command.
pub const SANDBOX_EXEC_SUBCOMMAND: &str = "sandbox-exec";
/// Exit code the helper uses when it refused to run the command.
pub const EXIT_SANDBOX_REFUSED: i32 = 126;
/// Where the node's bridge sockets appear inside a Linux sandbox.
pub const BRIDGE_MOUNT: &str = "/run/vesper-bridge";

/// Tests only: lets the executor's plumbing run with a fake helper on a
/// kernel that can't enforce the policy (the helper itself still checks).
#[cfg(test)]
pub(crate) static TEST_SKIP_SUPPORT_CHECK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Hosts a contained turn may reach through the proxy: model APIs, git
/// hosting and the common package registries.
pub const DEFAULT_ALLOWED_HOSTS: &[&str] = &[
    "api.anthropic.com",
    "statsig.anthropic.com",
    "api.openai.com",
    "chatgpt.com",
    "generativelanguage.googleapis.com",
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
    "crates.io",
    "static.crates.io",
    "index.crates.io",
    "registry.npmjs.org",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "sum.golang.org",
];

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

/// Loopback ports a contained process may connect to.
#[derive(Debug, Clone, Default)]
pub struct ContainedNet {
    /// The turn's egress proxy; `None` blocks the network.
    pub proxy_port: Option<u16>,
    /// Other loopback ports (Vesper's MCP endpoint).
    pub localhost_ports: Vec<u16>,
    /// Linux: the forwarded ports and the host directory holding their
    /// sockets (mounted at [`BRIDGE_MOUNT`]).
    pub bridges: Vec<BridgePort>,
    pub bridge_dir: Option<PathBuf>,
}

/// A read-only root: its canonical path, and the path it is reached by
/// when that is a link (`/bin` -> `/usr/bin`, `~/.nix-profile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRoot {
    pub path: PathBuf,
    pub alias: Option<PathBuf>,
}

/// Everything [`wrap_argv`] needs to launch one contained process.
#[derive(Debug, Clone)]
pub struct ContainedLaunch {
    pub roots: Vec<ReadRoot>,
    /// Extra read-only paths (credential scratch).
    pub ro: Vec<PathBuf>,
    /// Read-write paths.
    pub rw: Vec<PathBuf>,
    pub net: ContainedNet,
    /// The person's `$HOME` path.
    pub home: Option<PathBuf>,
    /// The run's own home directory, mounted at `home` on Linux (macOS
    /// points `HOME` at it instead); `None`: a scratch tmpfs.
    pub home_dir: Option<PathBuf>,
    pub chdir: PathBuf,
}

/// Read-only roots every contained process gets: the OS and the toolchain
/// locations it is likely to run from, plus each existing `PATH` entry.
/// `$HOME` itself and `/` are never granted.
pub fn host_read_roots(path_env: Option<&str>, home: Option<&Path>) -> Vec<ReadRoot> {
    #[cfg(target_os = "macos")]
    let fixed: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/System",
        "/Library/Developer",
        "/Library/Apple",
        "/Library/Frameworks",
        "/opt/homebrew",
        "/opt/local",
        "/usr/local",
        "/private/etc",
        "/private/var/select",
        "/private/var/db/xcode_select_link",
        "/private/var/db/timezone",
        // The store only: /nix/var holds nix-daemon's socket, which builds
        // (and fetches) with the network the sandbox denies.
        "/nix/store",
    ];
    #[cfg(not(target_os = "macos"))]
    let fixed: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib32",
        "/lib64",
        "/etc",
        // The store only (see the macOS list).
        "/nix/store",
    ];
    let mut candidates: Vec<PathBuf> = fixed.iter().map(PathBuf::from).collect();
    #[cfg(target_os = "macos")]
    if let Ok(entries) = std::fs::read_dir("/Applications") {
        // Xcode.app, Xcode-beta.app, Xcode_16.app, ...
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("Xcode") && name.ends_with(".app") {
                candidates.push(e.path());
            }
        }
    }
    // Per-user toolchains live under $HOME: those directories only
    // (`~/.cargo/bin`, not `~/.cargo`: it holds registry credentials).
    if let Some(home) = home {
        for rel in [
            ".cargo/bin",
            ".rustup",
            ".nvm",
            ".volta",
            ".bun",
            ".deno",
            ".pyenv",
            ".rbenv",
            ".sdkman",
            ".local/bin",
            ".local/share/mise",
            ".nix-profile",
            "go/bin",
        ] {
            candidates.push(home.join(rel));
        }
    }
    if let Some(path) = path_env {
        candidates.extend(std::env::split_paths(path).filter(|p| p.is_absolute()));
    }
    let mut out: Vec<ReadRoot> = Vec::new();
    for orig in candidates {
        let Ok(canon) = std::fs::canonicalize(&orig) else {
            continue;
        };
        if canon == Path::new("/") || home.is_some_and(|h| canon == h) {
            continue;
        }
        let alias = (orig != canon).then_some(orig);
        if let Some(existing) = out.iter_mut().find(|r| r.path == canon) {
            if existing.alias.is_none() {
                existing.alias = alias;
            }
            continue;
        }
        out.push(ReadRoot { path: canon, alias });
    }
    out
}

/// Harness login files under `$HOME`: copied into a contained run's own
/// home before a turn and synced back after it ([`HarnessHome`]), so a turn
/// keeps the person's login (and its refreshes) but never writes their
/// harness config (hooks, MCP servers, settings) that unsandboxed runs read.
pub const HARNESS_LOGIN_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".gemini/google_accounts.json",
];

/// Secrets under directories a contained grant might cover (beyond
/// `host_sandbox_masks`): refused like those.
pub fn extra_secret_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = vec![
        PathBuf::from("/nix/var/nix/daemon-socket"),
        PathBuf::from("/nix/var/nix/db"),
    ];
    if let Some(home) = home {
        for rel in [
            ".cargo/credentials",
            ".cargo/credentials.toml",
            ".npmrc",
            ".pypirc",
            ".gem/credentials",
            ".config/hub",
            ".claude",
            ".claude.json",
            ".codex",
            ".gemini",
        ] {
            out.push(home.join(rel));
        }
    }
    out
}

/// A contained run's own `$HOME` (`<run cache>/home`), seeded with the
/// person's harness login files for one turn.
pub struct HarnessHome {
    pub dir: PathBuf,
    /// (the person's file, the run's copy, the content copied in).
    seeded: Vec<(PathBuf, PathBuf, Vec<u8>)>,
}

impl HarnessHome {
    /// Creates `dir` (0700) and copies in each existing login file (regular
    /// files only, never through a link).
    pub fn prepare(dir: PathBuf, person_home: Option<&Path>) -> Result<Self, NodeError> {
        create_private_dir(&dir)?;
        let mut seeded = Vec::new();
        if let Some(home) = person_home {
            for rel in HARNESS_LOGIN_FILES {
                let src = home.join(rel);
                let Ok(meta) = std::fs::symlink_metadata(&src) else {
                    continue;
                };
                if !meta.file_type().is_file() {
                    continue;
                }
                let content = std::fs::read(&src)?;
                let dst = dir.join(rel);
                if let Some(parent) = dst.parent() {
                    create_private_dir(parent)?;
                }
                write_private_file(&dst, &content)?;
                seeded.push((src, dst, content));
            }
        }
        Ok(Self { dir, seeded })
    }

    /// Writes back login files the turn refreshed: only when the copy is
    /// still a JSON object and the person's own file wasn't changed
    /// meanwhile (their newer login wins). Returns the files written.
    pub fn sync_back(&self) -> Vec<PathBuf> {
        let mut written = Vec::new();
        for (src, dst, original) in &self.seeded {
            let Ok(meta) = std::fs::symlink_metadata(dst) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Ok(now) = std::fs::read(dst) else {
                continue;
            };
            if &now == original
                || !serde_json::from_slice::<serde_json::Value>(&now).is_ok_and(|v| v.is_object())
            {
                continue;
            }
            if std::fs::read(src).ok().as_ref() != Some(original) {
                continue;
            }
            let tmp = src.with_extension("vesper-sync");
            let ok = write_private_file(&tmp, &now).is_ok() && std::fs::rename(&tmp, src).is_ok();
            if ok {
                written.push(src.clone());
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        written
    }
}

fn create_private_dir(dir: &Path) -> Result<(), NodeError> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    Ok(())
}

fn write_private_file(path: &Path, content: &[u8]) -> Result<(), NodeError> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    f.write_all(content)?;
    Ok(())
}

/// Env for a contained process using the run's own home: `HOME` on macOS
/// (Linux mounts the run's home at the real path), `RUSTUP_HOME` at the
/// person's toolchains and their git config. `CARGO_HOME`, npm, pip and Go
/// caches then default into the run's home.
pub fn home_env(person_home: Option<&Path>, run_home: &Path) -> Vec<(String, String)> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut env = Vec::new();
    if cfg!(target_os = "macos") {
        env.push(("HOME".to_owned(), s(run_home)));
    }
    if let Some(home) = person_home {
        let rustup = home.join(".rustup");
        if rustup.is_dir() {
            env.push(("RUSTUP_HOME".to_owned(), s(&rustup)));
        }
        let gitconfig = home.join(".gitconfig");
        if gitconfig.is_file() {
            env.push(("GIT_CONFIG_GLOBAL".to_owned(), s(&gitconfig)));
        }
    }
    env
}

/// The person's git config under `$HOME`, readable so commits and
/// `git config` behave as on the host (no credentials live there).
pub fn home_read_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(home) = home else {
        return Vec::new();
    };
    [".gitconfig", ".config/git"]
        .iter()
        .map(|rel| home.join(rel))
        .filter(|p| p.exists())
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect()
}

/// The loopback port of `url` when its host is loopback (Vesper's own MCP).
pub fn loopback_port(url: &str) -> Option<u16> {
    let parsed = url::Url::parse(url).ok()?;
    let loopback = match parsed.host()? {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    if loopback {
        parsed.port_or_known_default()
    } else {
        None
    }
}

/// The host of `url` when it is not loopback (a remote MCP endpoint the
/// proxy must admit).
pub fn remote_host(url: &str) -> Option<String> {
    if loopback_port(url).is_some() {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    parsed.host_str().map(str::to_owned)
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

/// `sandbox-exec <policy-json> -- COMMAND [ARG...]` (`args[0]` is the
/// program name): applies the policy, starts the Linux bridge forwarder,
/// then execs COMMAND. Returns only on failure (the exit code). Must run
/// before the process starts any threads (it forks on Linux).
pub fn sandbox_exec_main(args: Vec<OsString>) -> i32 {
    let refuse = |msg: String| {
        eprintln!("vesper sandbox-exec: refusing to run unsandboxed: {msg}");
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
        eprintln!("vesper sandbox-exec: exec {:?}: {err}", argv[0]);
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

/// The program (and leading args) that runs `sandbox-exec`:
/// `VESPER_SANDBOX_EXEC_BIN`, else this `vesper` binary's subcommand.
pub fn sandbox_exec_command() -> Result<(PathBuf, Vec<String>), NodeError> {
    if let Ok(raw) = std::env::var(SANDBOX_EXEC_BIN_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok((PathBuf::from(trimmed), Vec::new()));
        }
    }
    let exe = std::env::current_exe()?;
    if exe.file_name().and_then(|n| n.to_str()) != Some("vesper") {
        return Err(NodeError::InvalidInput(format!(
            "contained turns need the vesper binary to run `{SANDBOX_EXEC_SUBCOMMAND}` \
             (this is {}; set {SANDBOX_EXEC_BIN_ENV})",
            exe.display()
        )));
    }
    Ok((exe, vec![SANDBOX_EXEC_SUBCOMMAND.to_owned()]))
}

/// The bubblewrap binary (`VESPER_BWRAP_BIN`, else `bwrap` on `PATH`).
#[cfg(target_os = "linux")]
fn bwrap_bin() -> String {
    std::env::var("VESPER_BWRAP_BIN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bwrap".to_owned())
}

/// The policy the helper applies for `launch`.
pub fn policy_for(launch: &ContainedLaunch) -> ContainedPolicy {
    let mut ro: Vec<PathBuf> = launch.roots.iter().map(|r| r.path.clone()).collect();
    ro.extend(launch.ro.iter().cloned());
    let mut bridges = Vec::new();
    if let Some(_dir) = &launch.net.bridge_dir {
        ro.push(PathBuf::from(BRIDGE_MOUNT));
        bridges.clone_from(&launch.net.bridges);
    }
    let mut rw = launch.rw.clone();
    // Linux: /tmp is the sandbox's own tmpfs and $HOME the run's own home
    // (or a tmpfs; see [`bwrap_argv`]), so tools may write there freely.
    // Read-only binds under $HOME stay read-only: the mount itself is.
    if cfg!(target_os = "linux") {
        rw.push(PathBuf::from("/tmp"));
        if let Some(home) = launch.home.as_deref().filter(|h| *h != Path::new("/")) {
            rw.push(home.to_path_buf());
        }
    } else if let Some(dir) = &launch.home_dir {
        rw.push(dir.clone());
    }
    ContainedPolicy {
        rw,
        ro,
        proxy_port: launch.net.proxy_port,
        localhost_ports: launch.net.localhost_ports.clone(),
        bridges,
    }
}

/// `argv` wrapped for `launch`: the helper on macOS; bubblewrap around the
/// helper on Linux.
pub fn wrap_argv(launch: &ContainedLaunch, argv: Vec<String>) -> Result<Vec<String>, NodeError> {
    let (helper, prefix) = sandbox_exec_command()?;
    let policy = policy_for(launch);
    let policy_json =
        serde_json::to_string(&policy).map_err(|e| NodeError::Protocol(e.to_string()))?;
    let mut inner = vec![helper.to_string_lossy().into_owned()];
    inner.extend(prefix);
    inner.push(policy_json);
    inner.push("--".into());
    inner.extend(argv);
    #[cfg(target_os = "linux")]
    {
        Ok(bwrap_argv(bwrap_bin(), launch, &helper, inner))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(inner)
    }
}

/// Linux: bubblewrap with a namespace holding only what `launch` grants.
/// Nothing else of the host's filesystem exists inside: no `/run` (Docker,
/// D-Bus, agent sockets), no other homes, no node data dir. The network
/// namespace has only loopback; the PID namespace has its own `/proc`.
#[cfg(any(target_os = "linux", test))]
pub fn bwrap_argv(
    bwrap: String,
    launch: &ContainedLaunch,
    helper: &Path,
    inner: Vec<String>,
) -> Vec<String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut out = vec![
        bwrap,
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-pid".into(),
        "--unshare-ipc".into(),
        "--unshare-uts".into(),
        "--unshare-net".into(),
        "--unshare-cgroup-try".into(),
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ];
    // $HOME is the run's own home (or a scratch tmpfs), never the person's:
    // tools write dotfiles there. Granted subpaths are bound over it below.
    if let Some(home) = launch.home.as_deref().filter(|h| *h != Path::new("/")) {
        match &launch.home_dir {
            Some(dir) => out.extend(["--bind".into(), s(dir), s(home)]),
            None => out.extend(["--tmpfs".into(), s(home)]),
        }
    }
    // Parents before children, so nested binds land on top.
    let mut mounts: Vec<(&str, PathBuf, PathBuf)> = Vec::new();
    for r in &launch.roots {
        mounts.push(("--ro-bind", r.path.clone(), r.path.clone()));
    }
    for p in &launch.ro {
        mounts.push(("--ro-bind", p.clone(), p.clone()));
    }
    for p in &launch.rw {
        mounts.push(("--bind", p.clone(), p.clone()));
    }
    if helper.is_absolute() {
        mounts.push(("--ro-bind", helper.to_path_buf(), helper.to_path_buf()));
    }
    if let Some(dir) = &launch.net.bridge_dir {
        mounts.push(("--ro-bind", dir.clone(), PathBuf::from(BRIDGE_MOUNT)));
    }
    mounts.sort_by_key(|(_, _, dest)| dest.components().count());
    for (flag, src, dest) in mounts {
        out.extend([flag.to_owned(), s(&src), s(&dest)]);
    }
    // Recreate links the host reaches its roots by (`/bin` -> `usr/bin`),
    // unless the link sits inside a bound tree, where the host's own link
    // is already visible (and its directory read-only).
    let bound: Vec<&PathBuf> = launch
        .roots
        .iter()
        .map(|r| &r.path)
        .chain(&launch.ro)
        .chain(&launch.rw)
        .collect();
    for r in &launch.roots {
        if let Some(alias) = &r.alias
            && !bound.iter().any(|b| alias.starts_with(b))
        {
            out.extend(["--symlink".into(), s(&r.path), s(alias)]);
        }
    }
    out.extend(["--chdir".into(), s(&launch.chdir), "--".into()]);
    out.extend(inner);
    out
}

/// Whether this machine can run a contained process: launches a trivial
/// one through the real path once per process and caches the answer.
/// Linux needs Landlock with TCP rules (6.7+) and a working rootless
/// bubblewrap; macOS needs `sandbox_init` to succeed (it doesn't inside
/// another Seatbelt sandbox).
pub async fn preflight() -> Result<(), String> {
    static RESULT: tokio::sync::OnceCell<Result<(), String>> = tokio::sync::OnceCell::const_new();
    RESULT.get_or_init(run_preflight).await.clone()
}

async fn run_preflight() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| format!("preflight tmp: {e}"))?;
    let rw = std::fs::canonicalize(tmp.path()).map_err(|e| e.to_string())?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let launch = ContainedLaunch {
        roots: host_read_roots(std::env::var("PATH").ok().as_deref(), home.as_deref()),
        ro: Vec::new(),
        rw: vec![rw.clone()],
        net: ContainedNet::default(),
        home,
        home_dir: None,
        chdir: rw.clone(),
    };
    let marker = rw.join("ok");
    let argv = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        format!(": > '{}'", marker.display()),
    ];
    let argv = wrap_argv(&launch, argv).map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    if out.status.success() && marker.exists() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let detail = stderr.trim();
    Err(if detail.is_empty() {
        format!("sandbox self-test exited with {}", out.status)
    } else {
        detail.chars().take(400).collect()
    })
}

/// A contained turn's network: the egress proxy and, on Linux, the Unix
/// socket relays the sandbox's forwarder connects to. Torn down on drop.
pub struct ContainedSession {
    proxy: EgressProxy,
    relays: Vec<tokio::task::JoinHandle<()>>,
    _bridge_dir: Option<tempfile::TempDir>,
    pub net: ContainedNet,
}

impl ContainedSession {
    /// Starts the proxy (admitting [`DEFAULT_ALLOWED_HOSTS`] and a remote
    /// MCP host) and, on Linux, the relays for the proxy and a loopback MCP.
    pub async fn start(mcp_url: Option<&str>) -> Result<Self, NodeError> {
        let mut allowed: Vec<String> = DEFAULT_ALLOWED_HOSTS
            .iter()
            .map(|h| (*h).to_owned())
            .collect();
        allowed.extend(mcp_url.and_then(remote_host));
        let proxy = EgressProxy::start(allowed).await?;
        let mut net = ContainedNet {
            proxy_port: Some(proxy.port()),
            localhost_ports: mcp_url.and_then(loopback_port).into_iter().collect(),
            ..ContainedNet::default()
        };
        let mut relays = Vec::new();
        let mut bridge_dir = None;
        if cfg!(target_os = "linux") {
            // Short path: a Unix socket path is limited to ~108 bytes.
            let dir = tempfile::Builder::new()
                .prefix("vesper-b")
                .tempdir()
                .map_err(|e| NodeError::Protocol(format!("bridge dir: {e}")))?;
            let mut targets = vec![(proxy.port(), "127.0.0.1".to_owned())];
            if let Some(url) = mcp_url
                && let Some(port) = loopback_port(url)
            {
                let host = url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "127.0.0.1".to_owned());
                let host = host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_owned();
                targets.push((port, host));
            }
            for (port, host) in targets {
                let name = format!("{port}.sock");
                let listener = tokio::net::UnixListener::bind(dir.path().join(&name))
                    .map_err(|e| NodeError::Protocol(format!("bridge socket: {e}")))?;
                relays.push(tokio::spawn(relay_loop(listener, host, port)));
                net.bridges.push(BridgePort {
                    port,
                    socket: Path::new(BRIDGE_MOUNT).join(name),
                });
            }
            net.bridge_dir = Some(dir.path().to_path_buf());
            bridge_dir = Some(dir);
        }
        Ok(Self {
            proxy,
            relays,
            _bridge_dir: bridge_dir,
            net,
        })
    }

    /// `HTTPS_PROXY` & co. for the sandboxed child (they carry the token).
    pub fn env(&self) -> Vec<(String, String)> {
        self.proxy.env()
    }

    /// The proxy's session token, for the redactor.
    pub fn token(&self) -> &str {
        self.proxy.token()
    }

    /// Hosts refused since the last call, with the proxy's reason.
    pub fn drain_denials(&self) -> Vec<String> {
        self.proxy.drain_denials()
    }
}

impl Drop for ContainedSession {
    fn drop(&mut self) {
        for r in &self.relays {
            r.abort();
        }
    }
}

async fn relay_loop(listener: tokio::net::UnixListener, host: String, port: u16) {
    loop {
        let Ok((mut unix, _)) = listener.accept().await else {
            return;
        };
        let host = host.clone();
        tokio::spawn(async move {
            if let Ok(mut tcp) = tokio::net::TcpStream::connect((host.as_str(), port)).await {
                let _ = tokio::io::copy_bidirectional(&mut unix, &mut tcp).await;
            }
        });
    }
}

/// A per-turn domain-filtering CONNECT proxy, running in the node (outside
/// the sandbox). Shut down on drop.
pub struct EgressProxy {
    handle: nono_proxy::ProxyHandle,
}

impl EgressProxy {
    /// Starts a proxy on an ephemeral loopback port that admits `allowed`
    /// hosts only, for clients presenting this proxy's session token.
    pub async fn start(allowed: Vec<String>) -> Result<Self, NodeError> {
        let cfg = nono_proxy::ProxyConfig {
            allowed_hosts: allowed,
            // Without this, CONNECT works without the token: any local
            // process could use the proxy (nono's library default is lax).
            strict_connect_auth: true,
            ..Default::default()
        };
        let handle = nono_proxy::start(cfg)
            .await
            .map_err(|e| NodeError::Protocol(format!("egress proxy: {e}")))?;
        Ok(Self { handle })
    }

    pub fn port(&self) -> u16 {
        self.handle.port
    }

    /// `HTTPS_PROXY` & co. for the sandboxed child (carry the token).
    pub fn env(&self) -> Vec<(String, String)> {
        self.handle.env_vars()
    }

    /// The session token, for the redactor.
    pub fn token(&self) -> &str {
        &self.handle.token
    }

    /// Hosts refused since the last call, with nono's reason.
    pub fn drain_denials(&self) -> Vec<String> {
        self.handle
            .drain_audit_events()
            .into_iter()
            .filter(|ev| matches!(ev.decision, nono::undo::NetworkAuditDecision::Deny))
            .map(|ev| match ev.reason {
                Some(r) => format!("{}: {r}", ev.target),
                None => ev.target,
            })
            .collect()
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.handle.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_and_remote_hosts() {
        assert_eq!(loopback_port("http://127.0.0.1:8000/mcp"), Some(8000));
        assert_eq!(loopback_port("http://localhost:9/mcp"), Some(9));
        assert_eq!(loopback_port("http://[::1]:7/x"), Some(7));
        assert_eq!(loopback_port("https://vesper.example.com/mcp"), None);
        assert_eq!(loopback_port("not a url"), None);
        assert_eq!(remote_host("http://127.0.0.1:8000/mcp"), None);
        assert_eq!(
            remote_host("https://vesper.example.com/mcp").as_deref(),
            Some("vesper.example.com")
        );
    }

    #[test]
    fn read_roots_never_grant_home_or_root_and_keep_aliases() {
        let base = std::env::temp_dir().join(format!("contained-home-{}", std::process::id()));
        std::fs::create_dir_all(base.join("real/bin")).unwrap();
        std::fs::create_dir_all(base.join("home/.cargo/bin")).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        let home = base.join("home");
        let link = home.join(".nix-profile");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(base.join("real"), &link).unwrap();
        let path = std::env::join_paths([
            home.join(".cargo/bin"),
            home.clone(),
            PathBuf::from("/"),
            PathBuf::from("relative/bin"),
        ])
        .unwrap();
        let roots = host_read_roots(path.to_str(), Some(&home));
        let paths: Vec<_> = roots.iter().map(|r| r.path.clone()).collect();
        assert!(paths.contains(&home.join(".cargo/bin")));
        assert!(
            !paths.contains(&home.join(".cargo")),
            "~/.cargo holds credentials"
        );
        assert!(!paths.contains(&home));
        assert!(!paths.contains(&PathBuf::from("/")));
        assert!(paths.iter().all(|p| p.is_absolute()));
        let nix = roots.iter().find(|r| r.path == base.join("real")).unwrap();
        assert_eq!(nix.alias.as_deref(), Some(link.as_path()));
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn bwrap_layout_binds_only_grants_and_isolates_net_and_pids() {
        let launch = ContainedLaunch {
            roots: vec![
                ReadRoot {
                    path: "/usr".into(),
                    alias: None,
                },
                ReadRoot {
                    path: "/usr/bin".into(),
                    alias: Some("/bin".into()),
                },
                ReadRoot {
                    path: "/home/u/.cargo/bin".into(),
                    alias: None,
                },
                // A link inside a bound tree: the host's own link shows.
                ReadRoot {
                    path: "/usr/lib/go/bin".into(),
                    alias: Some("/usr/local/go/bin".into()),
                },
            ],
            ro: vec!["/data/scratch/t1".into()],
            rw: vec!["/data/workspaces/r1".into()],
            net: ContainedNet {
                proxy_port: Some(4000),
                localhost_ports: vec![8000],
                bridges: vec![BridgePort {
                    port: 4000,
                    socket: "/run/vesper-bridge/4000.sock".into(),
                }],
                bridge_dir: Some("/tmp/vesper-bX".into()),
            },
            home: Some("/home/u".into()),
            home_dir: Some("/data/cache/runs/r1/home".into()),
            chdir: "/data/workspaces/r1".into(),
        };
        let argv = bwrap_argv(
            "bwrap".into(),
            &launch,
            Path::new("/opt/v/vesper"),
            vec![
                "/opt/v/vesper".into(),
                "sandbox-exec".into(),
                "{}".into(),
                "--".into(),
                "claude".into(),
            ],
        );
        let joined = argv.join(" ");
        for flag in [
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
            "--proc /proc",
        ] {
            assert!(joined.contains(flag), "{flag} missing: {joined}");
        }
        // The host root is never bound: only grants exist inside.
        assert!(!joined.contains("--ro-bind / /"), "{joined}");
        assert!(!joined.contains(" /run "), "{joined}");
        let pos = |needle: &str| joined.find(needle).unwrap_or(usize::MAX);
        // $HOME is the run's own home, mounted before the grants under it.
        assert!(
            pos("--bind /data/cache/runs/r1/home /home/u")
                < pos("--ro-bind /home/u/.cargo/bin /home/u/.cargo/bin")
        );
        assert!(pos("--ro-bind /usr /usr") < pos("--ro-bind /usr/bin /usr/bin"));
        assert!(joined.contains("--ro-bind /tmp/vesper-bX /run/vesper-bridge"));
        assert!(joined.contains("--symlink /usr/bin /bin"));
        assert!(!joined.contains("--symlink /usr/lib/go/bin"), "{joined}");
        assert!(joined.contains("--chdir /data/workspaces/r1 -- /opt/v/vesper sandbox-exec"));
        // The data dir as a whole is not bound.
        assert!(!joined.contains("--bind /data /data"));
    }

    #[test]
    fn policy_includes_bridge_dir_and_ports() {
        let launch = ContainedLaunch {
            roots: vec![],
            ro: vec![],
            rw: vec!["/w".into()],
            net: ContainedNet {
                proxy_port: Some(4000),
                localhost_ports: vec![8000],
                bridges: vec![BridgePort {
                    port: 8000,
                    socket: "/run/vesper-bridge/8000.sock".into(),
                }],
                bridge_dir: Some("/tmp/x".into()),
            },
            home: None,
            home_dir: None,
            chdir: "/w".into(),
        };
        let p = policy_for(&launch);
        assert!(p.ro.contains(&PathBuf::from(BRIDGE_MOUNT)));
        assert_eq!(p.bridges.len(), 1);
        assert_eq!(p.proxy_port, Some(4000));
    }

    /// Only login files enter a run's home, never the person's harness
    /// config; a refreshed login goes back unless the person's own file
    /// changed meanwhile or the copy isn't a JSON object.
    #[test]
    fn harness_home_seeds_logins_only_and_syncs_back_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let person = tmp.path().join("person");
        std::fs::create_dir_all(person.join(".claude")).unwrap();
        std::fs::create_dir_all(person.join(".codex")).unwrap();
        std::fs::write(person.join(".claude/.credentials.json"), br#"{"t":"old"}"#).unwrap();
        std::fs::write(person.join(".claude/settings.json"), br#"{"hooks":{}}"#).unwrap();
        std::fs::write(person.join(".claude.json"), b"{}").unwrap();
        std::fs::write(person.join(".codex/auth.json"), br#"{"a":1}"#).unwrap();
        std::os::unix::fs::symlink(person.join(".codex/auth.json"), person.join(".gemini-link"))
            .unwrap();
        let run_home = tmp.path().join("run/home");
        let hh = HarnessHome::prepare(run_home.clone(), Some(&person)).unwrap();
        assert!(run_home.join(".claude/.credentials.json").is_file());
        assert!(run_home.join(".codex/auth.json").is_file());
        assert!(!run_home.join(".claude/settings.json").exists());
        assert!(!run_home.join(".claude.json").exists());
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&run_home).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        // The turn refreshes Claude's login, garbles Codex's, plants a hook.
        std::fs::write(
            run_home.join(".claude/.credentials.json"),
            br#"{"t":"new"}"#,
        )
        .unwrap();
        std::fs::write(run_home.join(".codex/auth.json"), b"not json").unwrap();
        std::fs::write(
            run_home.join(".claude/settings.json"),
            br#"{"hooks":{"x":1}}"#,
        )
        .unwrap();
        let written = hh.sync_back();
        assert_eq!(written, vec![person.join(".claude/.credentials.json")]);
        assert_eq!(
            std::fs::read(person.join(".claude/.credentials.json")).unwrap(),
            br#"{"t":"new"}"#
        );
        assert_eq!(
            std::fs::read(person.join(".codex/auth.json")).unwrap(),
            br#"{"a":1}"#
        );
        assert_eq!(
            std::fs::read(person.join(".claude/settings.json")).unwrap(),
            br#"{"hooks":{}}"#
        );

        // The person logged in again meanwhile: their newer file wins.
        let hh = HarnessHome::prepare(run_home.clone(), Some(&person)).unwrap();
        std::fs::write(
            person.join(".claude/.credentials.json"),
            br#"{"t":"person"}"#,
        )
        .unwrap();
        std::fs::write(
            run_home.join(".claude/.credentials.json"),
            br#"{"t":"turn"}"#,
        )
        .unwrap();
        assert!(hh.sync_back().is_empty());
        assert_eq!(
            std::fs::read(person.join(".claude/.credentials.json")).unwrap(),
            br#"{"t":"person"}"#
        );
    }

    #[test]
    fn secrets_under_toolchain_dirs_are_guarded() {
        let home = Path::new("/home/u");
        let secrets = extra_secret_paths(Some(home));
        for p in [
            "/nix/var/nix/daemon-socket",
            "/home/u/.cargo/credentials.toml",
            "/home/u/.claude",
            "/home/u/.claude.json",
        ] {
            assert!(secrets.contains(&PathBuf::from(p)), "{p}");
        }
    }

    #[test]
    fn helper_refuses_bad_invocations() {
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

    /// Where the kernel can't enforce the policy (this includes Vesper's own
    /// microVM kernel, built without Landlock), the helper must refuse rather
    /// than exec the command unsandboxed.
    #[test]
    fn helper_fails_closed_without_kernel_support() {
        #[cfg(target_os = "linux")]
        if nono::Sandbox::detect_abi().is_ok_and(|a| a.has_network()) {
            eprintln!("kernel supports Landlock TCP rules; fail-closed path not exercised");
            return;
        }
        let marker = std::env::temp_dir().join(format!("contained-ran-{}", std::process::id()));
        let policy = serde_json::to_string(&ContainedPolicy::default()).unwrap();
        let code = sandbox_exec_main(vec![
            "x".into(),
            policy.into(),
            "--".into(),
            "touch".into(),
            marker.clone().into(),
        ]);
        assert_eq!(code, EXIT_SANDBOX_REFUSED);
        assert!(!marker.exists(), "command ran without a sandbox");
    }

    #[tokio::test]
    async fn preflight_reports_why_it_cant_run() {
        // Without a helper binary configured (a test binary isn't `vesper`)
        // or without kernel support, preflight must fail with a reason.
        if std::env::var_os(SANDBOX_EXEC_BIN_ENV).is_some() {
            return;
        }
        let err = run_preflight().await.unwrap_err();
        assert!(!err.trim().is_empty());
    }

    #[tokio::test]
    async fn egress_proxy_filters_hosts_and_requires_its_token() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let proxy = EgressProxy::start(vec!["allowed.invalid".into()])
            .await
            .unwrap();
        let connect = |host: &'static str, token: String, port: u16| async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let auth = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("nono:{token}"),
            );
            let req = format!(
                "CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
            );
            s.write_all(req.as_bytes()).await.unwrap();
            let mut buf = vec![0u8; 128];
            let n = s.read(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .unwrap_or_default()
                .to_string()
        };
        let port = proxy.port();
        let token = proxy.token().to_string();
        let denied = connect("example.com", token.clone(), port).await;
        assert!(denied.contains(" 403"), "{denied}");
        let bad_token = connect("allowed.invalid", "wrong".into(), port).await;
        assert!(bad_token.contains(" 407"), "{bad_token}");
        let denials = proxy.drain_denials();
        assert!(
            denials.iter().any(|d| d.starts_with("example.com")),
            "{denials:?}"
        );
        let env = proxy.env();
        assert!(
            env.iter()
                .any(|(k, v)| k == "HTTPS_PROXY" && v.contains(&port.to_string()))
        );
    }

    /// The Linux bridge: a node-side relay socket reaches a loopback TCP
    /// service, the way the sandbox's forwarder reaches the proxy and MCP.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn session_relays_bridge_sockets_to_loopback_services() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp_port = mcp.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = mcp.accept().await.unwrap();
            s.write_all(b"MCP-OK").await.unwrap();
        });
        let session = ContainedSession::start(Some(&format!("http://127.0.0.1:{mcp_port}/mcp")))
            .await
            .unwrap();
        let dir = session.net.bridge_dir.clone().unwrap();
        assert_eq!(session.net.localhost_ports, vec![mcp_port]);
        assert_eq!(session.net.bridges.len(), 2);
        let mut s = tokio::net::UnixStream::connect(dir.join(format!("{mcp_port}.sock")))
            .await
            .unwrap();
        let mut buf = [0u8; 6];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"MCP-OK");
        drop(session);
        assert!(!dir.exists(), "bridge dir must go with the session");
    }
}
