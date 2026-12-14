//! Contained host sandbox (spike): a host turn that runs with the machine's
//! own toolchains but under a kernel-enforced policy, built on `nono`
//! (Landlock + seccomp on Linux, Seatbelt on macOS).
//!
//! - Files: the host toolchain roots are read-only; only this run's
//!   workspace, cache and private tmp/home are writable; the node data dir,
//!   other runs and the rest of `$HOME` are not reachable at all.
//! - Network: direct egress is refused by the kernel. The only TCP the agent
//!   may open is to loopback ports it is granted: the per-turn
//!   [`EgressProxy`] (domain allowlist, session token) and Vesper's MCP port.
//! - Failure is closed: a kernel that can't enforce the policy (no Landlock,
//!   or Landlock without TCP rules, i.e. older than 6.7) refuses the turn.
//!
//! The node process itself stays unsandboxed (it hosts the proxy). The policy
//! is applied by [`sandbox_exec_main`] in a helper process that then execs
//! the harness, because applying a nono sandbox is irreversible.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::NodeError;

/// Env var naming the `vesper-sandbox-exec` helper binary.
pub const SANDBOX_EXEC_BIN_ENV: &str = "VESPER_SANDBOX_EXEC_BIN";
/// Default helper binary name, looked up next to the running executable.
pub const SANDBOX_EXEC_BIN_NAME: &str = "vesper-sandbox-exec";
/// Tests only: lets the executor's plumbing run with a fake helper on a
/// kernel that can't enforce the policy (the helper itself still checks).
#[cfg(test)]
pub(crate) static TEST_SKIP_SUPPORT_CHECK: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Exit code the helper uses when it refused to run the command.
pub const EXIT_SANDBOX_REFUSED: i32 = 126;

/// Hosts a contained turn may reach through the proxy unless configured
/// otherwise: model APIs, git hosting and the common package registries.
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

/// What one contained process may touch. Serialized into the helper's argv
/// (paths and ports only, never secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainedPolicy {
    /// Read-write directories (workspace, cache, private tmp/home).
    pub rw: Vec<PathBuf>,
    /// Read-only directories and files (toolchains, credential scratch).
    pub ro: Vec<PathBuf>,
    /// Loopback port of the egress proxy; `None` blocks the network.
    pub proxy_port: Option<u16>,
    /// Other loopback ports the process may connect to (Vesper's MCP).
    pub localhost_ports: Vec<u16>,
}

/// Whether this machine can enforce a contained policy, and why not.
pub fn support() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let abi = nono::Sandbox::detect_abi().map_err(|e| e.to_string())?;
        if !abi.has_network() {
            return Err(format!(
                "Landlock {:?} has no TCP rules; contained turns need Linux 6.7+",
                abi.abi
            ));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        if nono::Sandbox::is_supported() {
            Ok(())
        } else {
            Err(nono::Sandbox::support_info().details)
        }
    }
}

/// Read-only roots every contained process gets: the OS and the toolchain
/// locations it is likely to run from, plus each existing `PATH` entry.
pub fn host_read_roots(path_env: Option<&str>, home: Option<&Path>) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    let fixed: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/System",
        "/Library/Developer",
        "/Library/Apple",
        "/Applications/Xcode.app",
        "/opt/homebrew",
        "/private/etc",
        "/private/var/db/timezone",
        "/nix",
    ];
    #[cfg(not(target_os = "macos"))]
    let fixed: &[&str] = &[
        "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/nix", "/opt",
    ];
    let mut roots: Vec<PathBuf> = fixed.iter().map(PathBuf::from).collect();
    // Per-user toolchains (rustup, cargo, nvm, ...) live under $HOME; grant
    // those directories only, never $HOME itself.
    if let Some(home) = home {
        for rel in [
            ".cargo",
            ".rustup",
            ".nvm",
            ".local/bin",
            ".local/share/mise",
            ".bun",
            ".deno",
            ".pyenv",
            ".nix-profile",
        ] {
            roots.push(home.join(rel));
        }
    }
    if let Some(path) = path_env {
        roots.extend(std::env::split_paths(path).filter(|p| p.is_absolute()));
    }
    let mut out = Vec::new();
    for root in roots {
        let Ok(canon) = std::fs::canonicalize(&root) else {
            continue;
        };
        // A PATH entry under $HOME must not widen the grant to all of $HOME,
        // nor may a PATH entry of `/` grant the whole disk.
        if canon == Path::new("/") || home.is_some_and(|h| canon == h) {
            continue;
        }
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    out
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

/// Builds the nono capability set for `policy`.
pub fn capabilities(policy: &ContainedPolicy) -> Result<nono::CapabilitySet, String> {
    let mut caps = nono::CapabilitySet::new();
    for p in &policy.ro {
        caps = grant(caps, p, nono::AccessMode::Read)?;
    }
    for p in &policy.rw {
        caps = grant(caps, p, nono::AccessMode::ReadWrite)?;
    }
    // Devices nearly every program opens.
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
    // Linux: runtimes read /proc/self (exe, maps, fds) and /proc/cpuinfo.
    // Other processes' /proc entries stay protected by ptrace rules (the
    // node is undumpable).
    #[cfg(target_os = "linux")]
    {
        caps = grant(caps, Path::new("/proc"), nono::AccessMode::Read)?;
    }
    caps = match policy.proxy_port {
        Some(port) => caps.proxy_only(port),
        None => caps.block_network(),
    };
    for port in &policy.localhost_ports {
        caps = caps.allow_localhost_port(*port);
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

/// `vesper-sandbox-exec <policy-json> -- COMMAND [ARG...]`: applies the
/// policy, then execs COMMAND. Returns only on failure (the exit code).
pub fn sandbox_exec_main(args: Vec<OsString>) -> i32 {
    let refuse = |msg: String| {
        eprintln!("vesper-sandbox-exec: refusing to run unsandboxed: {msg}");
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
    if let Err(e) = apply(&policy) {
        return refuse(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let err = std::process::Command::new(&argv[0]).args(&argv[1..]).exec();
        eprintln!("vesper-sandbox-exec: exec {:?}: {err}", argv[0]);
        127
    }
    #[cfg(not(unix))]
    {
        refuse("unsupported platform".into())
    }
}

/// Locates the helper: `VESPER_SANDBOX_EXEC_BIN`, else next to this binary.
pub fn sandbox_exec_bin() -> Result<PathBuf, NodeError> {
    if let Ok(raw) = std::env::var(SANDBOX_EXEC_BIN_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let exe = std::env::current_exe()?;
    let sibling = exe
        .parent()
        .map(|d| d.join(SANDBOX_EXEC_BIN_NAME))
        .filter(|p| p.is_file());
    sibling.ok_or_else(|| {
        NodeError::InvalidInput(format!(
            "{SANDBOX_EXEC_BIN_NAME} not found next to {} (set {SANDBOX_EXEC_BIN_ENV})",
            exe.display()
        ))
    })
}

/// `argv` wrapped in the helper with `policy`.
pub fn wrap_argv(policy: &ContainedPolicy, argv: Vec<String>) -> Result<Vec<String>, NodeError> {
    let helper = sandbox_exec_bin()?;
    let policy_json =
        serde_json::to_string(policy).map_err(|e| NodeError::Protocol(e.to_string()))?;
    let mut out = vec![
        helper.to_string_lossy().into_owned(),
        policy_json,
        "--".into(),
    ];
    out.extend(argv);
    Ok(out)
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
    fn loopback_port_only_for_loopback_hosts() {
        assert_eq!(loopback_port("http://127.0.0.1:8000/mcp"), Some(8000));
        assert_eq!(loopback_port("http://localhost:9/mcp"), Some(9));
        assert_eq!(loopback_port("http://[::1]:7/x"), Some(7));
        assert_eq!(loopback_port("https://vesper.example.com/mcp"), None);
        assert_eq!(loopback_port("not a url"), None);
    }

    #[test]
    fn read_roots_never_grant_home_or_root() {
        let home = std::env::temp_dir().join(format!("contained-home-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        let home = std::fs::canonicalize(&home).unwrap();
        let path = std::env::join_paths([
            home.join(".cargo/bin"),
            home.clone(),
            PathBuf::from("/"),
            PathBuf::from("relative/bin"),
        ])
        .unwrap();
        let roots = host_read_roots(path.to_str(), Some(&home));
        assert!(roots.contains(&home.join(".cargo")));
        assert!(!roots.contains(&home));
        assert!(!roots.contains(&PathBuf::from("/")));
        assert!(roots.iter().all(|p| p.is_absolute()));
        std::fs::remove_dir_all(&home).ok();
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
        if support().is_ok() {
            eprintln!("kernel supports contained turns; fail-closed path not exercised");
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
}
