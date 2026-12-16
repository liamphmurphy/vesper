//! The `contained` backend: a host turn that runs with the machine's own
//! toolchains, inside a kernel sandbox. See Knowledge: Architecture/Contained
//! host backend: kernel-sandboxed host turns.
//!
//! | | macOS | Linux |
//! |---|---|---|
//! | Files | Seatbelt | bubblewrap binding only the grants, then Landlock inside |
//! | Network | Seatbelt: `localhost:<proxy>` / `localhost:<mcp>` only | private network namespace; a loopback forwarder bridges to the node over Unix sockets |
//! | Unix sockets | Seatbelt denies paths it wasn't given | not mounted at all |
//! | Processes | Seatbelt `same-sandbox` only | private PID namespace and `/proc` |
//!
//! Egress goes through a per-turn [`EgressProxy`] in the node (CONNECT
//! only, domain allowlist, session token, no private addresses). The kernel
//! policy is applied by the `vesper-contained-exec` sidecar
//! (`rust/contained-exec`, built on `nono`), which applies it to itself
//! (irreversibly) and execs the harness. Everything fails closed: a machine
//! that can't enforce the policy ([`preflight`]) refuses the turn.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use vesper_harness::agentdef::HarnessKind;

use crate::NodeError;

/// Env var naming the sandbox helper binary (tests, standalone nodes);
/// otherwise [`HELPER_BIN_NAME`] next to the running binary.
pub const SANDBOX_EXEC_BIN_ENV: &str = "VESPER_SANDBOX_EXEC_BIN";
/// The sidecar that applies a policy and execs a command.
pub const HELPER_BIN_NAME: &str = "vesper-contained-exec";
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
        // By the links tools reach them through (`/var` -> `/private/var`):
        // Seatbelt must also allow the link itself, or every lookup through
        // it fails (`xcode-select` reading `/var/select/developer_dir`, so
        // every `/usr/bin` developer tool; `/etc/localtime`).
        "/etc",
        "/var/select",
        "/var/db/xcode_select_link",
        "/var/db/timezone",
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
pub use vesper_harness::login_files::HOME_LOGIN_FILES as HARNESS_LOGIN_FILES;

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

/// A harness login the macOS Keychain holds instead of a file. The node
/// (outside the sandbox) copies it into a contained run's home as the file
/// the harness falls back to when the Keychain is out of reach, which the
/// sandbox keeps it. Antigravity isn't here: on macOS it reads its login
/// only from the Keychain, never from a file.
pub struct KeychainLogin {
    pub harness: HarnessKind,
    /// The file under the run's home.
    pub rel: &'static str,
    /// The Keychain item's service (`svce`).
    pub service: &'static str,
}

pub const KEYCHAIN_LOGINS: &[KeychainLogin] = &[KeychainLogin {
    harness: HarnessKind::ClaudeCode,
    rel: ".claude/.credentials.json",
    service: "Claude Code-credentials",
}];

/// A contained run's own `$HOME` (`<run cache>/home`), seeded with the
/// person's harness login files for one turn.
pub struct HarnessHome {
    pub dir: PathBuf,
    /// (the person's file, the run's copy, the content copied in).
    seeded: Vec<(PathBuf, PathBuf, Vec<u8>)>,
    /// Logins copied from the Keychain: (service, account, the run's copy,
    /// the content copied in).
    keychain_seeded: Vec<(&'static str, String, PathBuf, Vec<u8>)>,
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
        Ok(Self {
            dir,
            seeded,
            keychain_seeded: Vec::new(),
        })
    }

    /// Copies `harness`'s Keychain login into the run's home, unless a login
    /// file was already copied there. Only a JSON object is copied: an item
    /// in any other shape isn't the file the harness reads.
    pub async fn seed_from_keychain(
        &mut self,
        keychain: &LoginKeychain,
        harness: HarnessKind,
    ) -> Result<(), NodeError> {
        for login in KEYCHAIN_LOGINS.iter().filter(|l| l.harness == harness) {
            let dst = self.dir.join(login.rel);
            if std::fs::symlink_metadata(&dst).is_ok() {
                continue;
            }
            let Some((account, content)) = keychain.read(login.service).await else {
                continue;
            };
            if !is_json_object(&content) {
                continue;
            }
            if let Some(parent) = dst.parent() {
                create_private_dir(parent)?;
            }
            write_private_file(&dst, &content)?;
            self.keychain_seeded
                .push((login.service, account, dst, content));
        }
        Ok(())
    }

    /// The Keychain logins copied in, for the turn's redactor.
    pub fn keychain_contents(&self) -> impl Iterator<Item = String> + '_ {
        self.keychain_seeded
            .iter()
            .map(|(_, _, _, c)| String::from_utf8_lossy(c).into_owned())
    }

    /// Writes refreshed Keychain logins back, on the rules of
    /// [`Self::sync_back`]: only a JSON object, and only while the item
    /// still holds what was copied in. Returns the services written.
    pub async fn sync_back_keychain(&self, keychain: &LoginKeychain) -> Vec<&'static str> {
        let mut written = Vec::new();
        for (service, account, dst, original) in &self.keychain_seeded {
            let Ok(meta) = std::fs::symlink_metadata(dst) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Ok(now) = std::fs::read(dst) else {
                continue;
            };
            if &now == original || !is_json_object(&now) {
                continue;
            }
            match keychain.read(service).await {
                Some((a, current)) if &a == account && &current == original => {}
                _ => continue,
            }
            if keychain.write(service, account, &now).await {
                written.push(*service);
            }
        }
        written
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
            if &now == original || !is_json_object(&now) {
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

fn is_json_object(content: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(content).is_ok_and(|v| v.is_object())
}

/// How long one `security` call may take: a locked Keychain can hold it
/// on an unlock prompt.
const KEYCHAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Reads and writes [`KEYCHAIN_LOGINS`] items through `security(1)`, the
/// tool the harnesses themselves use, so the items' access lists let it in
/// without a prompt. Secrets go over pipes, never argv.
pub struct LoginKeychain {
    bin: PathBuf,
}

impl LoginKeychain {
    /// The login Keychain on macOS; `None` elsewhere.
    pub fn system() -> Option<Self> {
        cfg!(target_os = "macos").then(|| Self::with_bin("/usr/bin/security"))
    }

    /// A `security` at `bin` (tests).
    pub fn with_bin(bin: impl Into<PathBuf>) -> Self {
        Self { bin: bin.into() }
    }

    /// The generic password for `service`: (account, secret).
    pub async fn read(&self, service: &str) -> Option<(String, Vec<u8>)> {
        let attrs = self
            .output(&["find-generic-password", "-s", service], None)
            .await?;
        let account = String::from_utf8_lossy(&attrs).lines().find_map(|l| {
            let v = l.trim().strip_prefix("\"acct\"<blob>=\"")?;
            Some(v.strip_suffix('"')?.to_owned())
        })?;
        let mut secret = self
            .output(
                &["find-generic-password", "-s", service, "-a", &account, "-w"],
                None,
            )
            .await?;
        if secret.last() == Some(&b'\n') {
            secret.pop();
        }
        Some((account, secret))
    }

    /// Updates `service`'s item for `account` to `content`; true once a
    /// read-back returns it.
    pub async fn write(&self, service: &str, account: &str, content: &[u8]) -> bool {
        let quotable = |s: &str| !s.contains(['"', '\\', '\n', '\r']);
        if !quotable(service) || !quotable(account) {
            return false;
        }
        // `-i` takes the command on stdin, keeping the secret out of argv.
        let line = format!(
            "add-generic-password -U -a \"{account}\" -s \"{service}\" -X {}\n",
            hex::encode(content)
        );
        if self.output(&["-i"], Some(line.as_bytes())).await.is_none() {
            return false;
        }
        self.read(service)
            .await
            .is_some_and(|(a, now)| a == account && now == content)
    }

    async fn output(&self, args: &[&str], stdin: Option<&[u8]>) -> Option<Vec<u8>> {
        use tokio::io::AsyncWriteExt as _;
        let mut child = tokio::process::Command::new(&self.bin)
            .args(args)
            .stdin(if stdin.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let run = async {
            if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
                pipe.write_all(input).await.ok()?;
            }
            child.wait_with_output().await.ok()
        };
        let out = tokio::time::timeout(KEYCHAIN_TIMEOUT, run).await.ok()??;
        out.status.success().then_some(out.stdout)
    }
}

/// Why `harness` can't sign in inside a contained run whose home is `home`
/// and whose environment is `env`, or `None` when it has a login there (a
/// login file, or an API key or provider setting in the environment).
/// Without one the harness falls into an interactive sign-in nobody can
/// finish, and only gives up after a timeout.
pub fn missing_login(
    harness: HarnessKind,
    home: &Path,
    env: &std::collections::BTreeMap<String, String>,
    macos: bool,
) -> Option<String> {
    let (name, files, keys): (&str, &[&str], &[&str]) = match harness {
        HarnessKind::ClaudeCode => (
            "Claude Code",
            &[".claude/.credentials.json"],
            &[
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_BASE_URL",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
            ],
        ),
        HarnessKind::Codex => (
            "Codex",
            &[".codex/auth.json"],
            &["OPENAI_API_KEY", "CODEX_API_KEY", "OPENAI_BASE_URL"],
        ),
        // On macOS Antigravity reads its login from the Keychain only.
        HarnessKind::Antigravity => (
            "Antigravity",
            if macos {
                &[]
            } else {
                &[".gemini/antigravity-cli/oauth_creds.bin"]
            },
            &[
                "GEMINI_API_KEY",
                "GOOGLE_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
                "GOOGLE_GENAI_USE_VERTEXAI",
            ],
        ),
        HarnessKind::Local => return None,
    };
    let has_key = keys
        .iter()
        .any(|k| env.get(*k).is_some_and(|v| !v.trim().is_empty()));
    let has_file = files.iter().any(|rel| {
        std::fs::symlink_metadata(home.join(rel)).is_ok_and(|m| m.file_type().is_file())
    });
    if has_key || has_file {
        return None;
    }
    Some(match (harness, macos) {
        (HarnessKind::Antigravity, true) => "Antigravity keeps its login in the macOS Keychain, \
             which a contained turn can't reach. Run this chat on the microVM or the \
             unsandboxed host backend, or give Vesper a Gemini API key."
            .to_owned(),
        (HarnessKind::ClaudeCode, true) => "Claude Code has no login a contained turn can use: \
             none in ~/.claude/.credentials.json or the macOS Keychain. Sign in with `claude` \
             on this Mac, or give Vesper an Anthropic API key."
            .to_owned(),
        _ => format!(
            "{name} has no login a contained turn can use: none in ~/{}. Sign in with \
             {name} on this machine, or give Vesper an API key for it.",
            files.first().copied().unwrap_or_default()
        ),
    })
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

/// The sandbox helper: `VESPER_SANDBOX_EXEC_BIN`, else
/// [`HELPER_BIN_NAME`] beside the running binary (where the Mac app and
/// runner installs stage it).
pub fn helper_bin() -> Result<PathBuf, NodeError> {
    if let Ok(raw) = std::env::var(SANDBOX_EXEC_BIN_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    let exe = std::env::current_exe()?;
    let sibling = exe.with_file_name(HELPER_BIN_NAME);
    if sibling.is_file() {
        return Ok(sibling);
    }
    Err(NodeError::InvalidInput(format!(
        "contained turns need {HELPER_BIN_NAME} beside {} (or {SANDBOX_EXEC_BIN_ENV})",
        exe.display()
    )))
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
    // macOS: a root goes to nono by the path it's reached through, so the
    // Seatbelt profile allows the link (`/var`) as well as both paths. On
    // Linux, bubblewrap recreates the links and Landlock sees resolved paths.
    let mut ro: Vec<PathBuf> = launch
        .roots
        .iter()
        .map(|r| match &r.alias {
            Some(alias) if cfg!(target_os = "macos") => alias.clone(),
            _ => r.path.clone(),
        })
        .collect();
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
    let helper = helper_bin()?;
    let policy = policy_for(launch);
    let policy_json =
        serde_json::to_string(&policy).map_err(|e| NodeError::Protocol(e.to_string()))?;
    let mut inner = vec![helper.to_string_lossy().into_owned()];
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

/// A per-turn egress proxy in the node (outside the sandbox): `CONNECT`
/// only, to allowlisted hosts on port 443 that resolve to public addresses,
/// for clients presenting this proxy's session token. Stops on drop.
pub struct EgressProxy {
    port: u16,
    token: String,
    denials: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

struct ProxyState {
    /// Lower-case hosts; `*.example.com` admits subdomains.
    allowed: Vec<String>,
    token: String,
    denials: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

/// Longest request head the proxy reads.
const MAX_PROXY_HEAD: usize = 8 * 1024;
const PROXY_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

impl EgressProxy {
    /// Starts a proxy on an ephemeral loopback port admitting `allowed`.
    pub async fn start(allowed: Vec<String>) -> Result<Self, NodeError> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        // Two v4 UUIDs: 244 random bits from the OS generator.
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let denials = std::sync::Arc::default();
        let state = std::sync::Arc::new(ProxyState {
            allowed: allowed
                .into_iter()
                .map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase())
                .filter(|h| !h.is_empty())
                .collect(),
            token: token.clone(),
            denials: std::sync::Arc::clone(&denials),
        });
        let task = tokio::spawn(async move {
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    return;
                };
                let state = std::sync::Arc::clone(&state);
                tokio::spawn(async move {
                    let _ = proxy_conn(conn, &state).await;
                });
            }
        });
        Ok(Self {
            port,
            token,
            denials,
            task,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `HTTPS_PROXY` & co. for the sandboxed child (they carry the token).
    /// Loopback stays direct: Vesper's MCP endpoint is reached there.
    pub fn env(&self) -> Vec<(String, String)> {
        let url = format!("http://vesper:{}@127.0.0.1:{}", self.token, self.port);
        let mut env: Vec<(String, String)> = [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ]
        .iter()
        .map(|k| ((*k).to_owned(), url.clone()))
        .collect();
        for k in ["NO_PROXY", "no_proxy"] {
            env.push((k.to_owned(), "localhost,127.0.0.1,::1".to_owned()));
        }
        // Node 24+: make fetch() honor the variables above.
        env.push(("NODE_USE_ENV_PROXY".to_owned(), "1".to_owned()));
        env
    }

    /// The session token, for the redactor.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Requests refused since the last call (`host:port: reason`).
    pub fn drain_denials(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .denials
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ProxyState {
    fn allows(&self, host: &str) -> bool {
        self.allowed.iter().any(|a| match a.strip_prefix("*.") {
            Some(suffix) => {
                host.len() > suffix.len() + 1
                    && host.ends_with(suffix)
                    && host.as_bytes()[host.len() - suffix.len() - 1] == b'.'
            }
            None => a == host,
        })
    }

    fn deny(&self, target: &str, reason: &str) {
        let mut d = self
            .denials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if d.len() < 256 {
            d.push(format!("{target}: {reason}"));
        }
    }

    fn authorized(&self, head: &str) -> bool {
        use base64::Engine as _;
        head.lines().skip(1).any(|line| {
            let Some((name, value)) = line.split_once(':') else {
                return false;
            };
            if !name.trim().eq_ignore_ascii_case("proxy-authorization") {
                return false;
            }
            let value = value.trim();
            let Some(b64) = value
                .get(..6)
                .filter(|p| p.eq_ignore_ascii_case("basic "))
                .map(|_| value[6..].trim())
            else {
                return false;
            };
            let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64) else {
                return false;
            };
            let Some(pass) = decoded.splitn(2, |b| *b == b':').nth(1) else {
                return false;
            };
            constant_time_eq(pass, self.token.as_bytes())
        })
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether `ip` is a public unicast address (not loopback, private,
/// link-local, CGNAT, multicast, documentation or unspecified).
fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || seg[0] == 0x2001 && seg[1] == 0x0db8)
        }
    }
}

async fn proxy_conn(mut conn: tokio::net::TcpStream, state: &ProxyState) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut buf = Vec::with_capacity(1024);
    let head_end = tokio::time::timeout(PROXY_IO_TIMEOUT, async {
        let mut chunk = [0u8; 1024];
        loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok::<_, std::io::Error>(Some(pos + 4));
            }
            if buf.len() > MAX_PROXY_HEAD {
                return Ok(None);
            }
            let n = conn.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    let Some(head_end) = head_end else {
        return Ok(());
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let reply = |status: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    if !state.authorized(&head) {
        let msg = "HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"vesper\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        return conn.write_all(msg.as_bytes()).await;
    }
    if !method.eq_ignore_ascii_case("CONNECT") {
        state.deny(target, "only HTTPS (CONNECT) is allowed");
        let r = reply(
            "403 Forbidden",
            "contained turns reach the network over HTTPS only\n",
        );
        return conn.write_all(r.as_bytes()).await;
    }
    let (host, port) = match target.rsplit_once(':') {
        Some((h, p)) => (
            h.trim_start_matches('[')
                .trim_end_matches(']')
                .trim_end_matches('.')
                .to_ascii_lowercase(),
            p.parse::<u16>().unwrap_or(0),
        ),
        None => (String::new(), 0),
    };
    if port != 443 || !state.allows(&host) {
        let why = if port == 443 {
            "not in the allowlist"
        } else {
            "only port 443 is allowed"
        };
        state.deny(target, why);
        let r = reply(
            "403 Forbidden",
            &format!("{target} is {why} for contained turns\n"),
        );
        return conn.write_all(r.as_bytes()).await;
    }
    let addrs: Vec<std::net::SocketAddr> = match tokio::time::timeout(
        PROXY_IO_TIMEOUT,
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(a)) => a.filter(|a| is_public(a.ip())).collect(),
        _ => Vec::new(),
    };
    let mut upstream = None;
    for addr in addrs {
        if let Ok(Ok(s)) =
            tokio::time::timeout(PROXY_IO_TIMEOUT, tokio::net::TcpStream::connect(addr)).await
        {
            upstream = Some(s);
            break;
        }
    }
    let Some(mut upstream) = upstream else {
        state.deny(target, "no public address reachable");
        let r = reply("502 Bad Gateway", "");
        return conn.write_all(r.as_bytes()).await;
    };
    conn.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    // Bytes the client sent after the head (rare before the 200).
    if buf.len() > head_end {
        upstream.write_all(&buf[head_end..]).await?;
    }
    tokio::io::copy_bidirectional(&mut conn, &mut upstream).await?;
    Ok(())
}

#[cfg(test)]
#[path = "contained_tests.rs"]
mod tests;
