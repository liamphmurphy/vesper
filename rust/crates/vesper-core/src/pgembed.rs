//! A self-contained, Unix-socket-only PostgreSQL 17 cluster for
//! single-binary Vesper Desktop runs (zero TCP ports opened), ported from
//! `server/internal/pgembed/pgembed.go`.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgSslMode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

const DEFAULT_NAME: &str = "vesper";
const DEFAULT_PORT: u16 = 5432;
const READY_TIMEOUT: Duration = Duration::from_secs(25);
const READY_POLL: Duration = Duration::from_millis(50);
const READY_CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
/// Longest wait for a fast shutdown (SIGINT) before escalating.
pub const STOP_GRACE: Duration = Duration::from_secs(10);
const IMMEDIATE_STOP_GRACE: Duration = Duration::from_secs(3);
/// Stop budget when start gives up on a cluster it launched.
const FAILED_START_STOP_GRACE: Duration = Duration::from_secs(5);
const STDERR_TAIL_LIMIT: usize = 32 << 10;
/// macOS `sockaddr_un.sun_path` is 104 bytes; keep the socket path well under it.
const MAX_SOCKET_PATH: usize = 96;

#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Directory with postgres, initdb and pg_isready; PATH when `None`.
    pub bin_dir: Option<PathBuf>,
    pub data_dir: PathBuf,
    /// Unix socket directory; a fresh one under /tmp when `None` or too long.
    pub socket_dir: Option<PathBuf>,
    /// Default "vesper".
    pub database: String,
    /// Default "vesper".
    pub user: String,
    /// Unix socket filename suffix (`.s.PGSQL.<port>`), default 5432. No TCP listener.
    pub port: u16,
    /// Optional file postgres's stderr is appended to.
    pub log_path: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum PgError {
    #[error("pgembed: DataDir is required")]
    MissingDataDir,
    #[error("pgembed: missing {name} in {}", dir.display())]
    MissingBin { name: &'static str, dir: PathBuf },
    #[error("pgembed: {name} not found on PATH")]
    NotOnPath { name: &'static str },
    #[error("pgembed {what}: {source}")]
    Io {
        what: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("pgembed: postgres (pid {pid}) is already using {}", data_dir.display())]
    AlreadyRunning { pid: i32, data_dir: PathBuf },
    #[error("pgembed initdb failed: {status}\n{output}")]
    Initdb { status: ExitStatus, output: String },
    #[error("pgembed postgres exited during startup: {reason}\n{log}")]
    ExitedDuringStartup { reason: String, log: String },
    #[error("pgembed timed out waiting for postgres socket {}: context deadline exceeded\n{log}", socket_dir.display())]
    ReadyTimeout { socket_dir: PathBuf, log: String },
    #[error("pgembed {what}: {source}")]
    Db {
        what: String,
        #[source]
        source: sqlx::Error,
    },
    #[error("pgembed postgres exited uncleanly: {reason}")]
    UncleanExit { reason: String },
}

fn io_err(what: &'static str) -> impl FnOnce(io::Error) -> PgError {
    move |source| PgError::Io { what, source }
}

/// How the postmaster exited: its status, or why waiting for it failed.
type ExitOutcome = Result<ExitStatus, String>;

/// A running cluster. Call [`Cluster::stop`] to shut it down cleanly.
///
/// Dropping a cluster that wasn't stopped (including a cancelled
/// [`Cluster::start`]) sends postgres SIGINT, a fast shutdown, without waiting
/// for it: `Drop` can't await. Go has no such hook and relies on callers
/// calling Stop; here a dropped start future would otherwise leak a postmaster.
#[derive(Debug)]
pub struct Cluster {
    user: String,
    database: String,
    port: u16,
    socket_dir: PathBuf,
    own_sock_dir: bool,
    dsn: String,
    pid: libc::pid_t,
    /// Set as soon as the postmaster is reaped, so its pid is never signalled
    /// after it could have been reused.
    reaped: Arc<AtomicBool>,
    /// Published once the postmaster is reaped and its stderr drained.
    exit: watch::Receiver<Option<ExitOutcome>>,
    stderr_tail: Arc<TailBuffer>,
    stopped: AtomicBool,
}

impl Cluster {
    /// Initializes the data directory when it's new, starts postgres on a
    /// Unix socket, waits until it accepts connections and creates the
    /// database if it's missing.
    pub async fn start(mut cfg: Config) -> Result<Self, PgError> {
        if cfg.data_dir.as_os_str().is_empty() {
            return Err(PgError::MissingDataDir);
        }
        if cfg.database.is_empty() {
            cfg.database = DEFAULT_NAME.to_owned();
        }
        if cfg.user.is_empty() {
            cfg.user = DEFAULT_NAME.to_owned();
        }
        if cfg.port == 0 {
            cfg.port = DEFAULT_PORT;
        }
        let bin_dir = cfg.bin_dir.as_deref().filter(|d| !d.as_os_str().is_empty());

        let initdb_bin = find_bin(bin_dir, "initdb")?;
        let postgres_bin = find_bin(bin_dir, "postgres")?;
        let pg_ready_bin = find_bin(bin_dir, "pg_isready").ok();

        let bundle_root = match bin_dir {
            Some(dir) => parent(dir),
            None => parent(&parent(&postgres_bin)),
        };
        let share_dir = bundle_root.join("share").join("postgresql");
        let pkg_lib_dir = bundle_root.join("lib").join("postgresql");

        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&cfg.data_dir)
            .map_err(io_err("mkdir DataDir"))?;
        let _ = fs::set_permissions(&cfg.data_dir, fs::Permissions::from_mode(0o700));

        clean_stale_pid(&cfg.data_dir)?;

        let (sock_dir, own_sock_dir) = socket_dir(&cfg)?;
        let remove_own_sock = || {
            if own_sock_dir {
                let _ = fs::remove_dir_all(&sock_dir);
            }
        };

        if !cfg.data_dir.join("PG_VERSION").exists()
            && let Err(err) = initdb(&initdb_bin, &cfg, &share_dir).await
        {
            remove_own_sock();
            return Err(err);
        }

        let tail = Arc::new(TailBuffer::default());
        let log_file = cfg.log_path.as_deref().and_then(open_log);

        let mut cmd = Command::new(&postgres_bin);
        cmd.args(postgres_args(&cfg, &sock_dir, &pkg_lib_dir))
            .env_clear()
            .envs(base_pg_env())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(source) => {
                remove_own_sock();
                return Err(PgError::Io {
                    what: "start postgres",
                    source,
                });
            }
        };
        let pid = child
            .id()
            .and_then(|id| libc::pid_t::try_from(id).ok())
            .unwrap_or(0);

        let pump = child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(pump_stderr(stderr, Arc::clone(&tail), log_file)));
        let reaped = Arc::new(AtomicBool::new(false));
        let (exit_tx, exit_rx) = watch::channel(None);
        let reaped_flag = Arc::clone(&reaped);
        tokio::spawn(async move {
            let status = child.wait().await.map_err(|e| e.to_string());
            reaped_flag.store(true, Ordering::SeqCst);
            // Like Go's cmd.Wait, report the exit only once stderr is copied.
            if let Some(pump) = pump {
                let _ = pump.await;
            }
            let _ = exit_tx.send(Some(status));
        });

        let cluster = Cluster {
            dsn: build_socket_dsn(&cfg.user, &cfg.database, &sock_dir, cfg.port),
            user: cfg.user,
            database: cfg.database,
            port: cfg.port,
            socket_dir: sock_dir,
            own_sock_dir,
            pid,
            reaped,
            exit: exit_rx,
            stderr_tail: tail,
            stopped: AtomicBool::new(false),
        };

        let ready = match cluster.wait_ready(pg_ready_bin.as_deref()).await {
            Ok(()) => cluster.ensure_database().await,
            Err(err) => Err(err),
        };
        if let Err(err) = ready {
            let _ = cluster.stop(FAILED_START_STOP_GRACE).await;
            return Err(err);
        }
        Ok(cluster)
    }

    pub fn dsn(&self) -> &str {
        &self.dsn
    }

    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    /// Stops postgres: a fast shutdown (SIGINT) for up to `grace` (at most
    /// [`STOP_GRACE`]), then an immediate shutdown (SIGQUIT) for 3 s, then
    /// SIGKILL. Only the first call does anything; later ones return `Ok`.
    pub async fn stop(&self, grace: Duration) -> Result<(), PgError> {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let result = self.shutdown(grace.min(STOP_GRACE)).await;
        self.remove_own_sock_dir();
        result
    }

    async fn shutdown(&self, grace: Duration) -> Result<(), PgError> {
        self.signal(libc::SIGINT);
        if let Ok(outcome) = timeout(grace, self.wait_exit()).await {
            return clean_exit(outcome);
        }
        self.signal(libc::SIGQUIT);
        if let Ok(outcome) = timeout(IMMEDIATE_STOP_GRACE, self.wait_exit()).await {
            return clean_exit(outcome);
        }
        self.signal(libc::SIGKILL);
        // A killed postmaster isn't reported as an error, as in Go.
        let _ = self.wait_exit().await;
        Ok(())
    }

    async fn wait_exit(&self) -> ExitOutcome {
        let mut rx = self.exit.clone();
        match rx.wait_for(Option::is_some).await {
            Ok(outcome) => outcome
                .clone()
                .unwrap_or_else(|| Err(exited_unexpectedly())),
            Err(_) => Err(exited_unexpectedly()),
        }
    }

    fn signal(&self, sig: libc::c_int) {
        if self.pid <= 0 || self.reaped.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: kill(2) has no memory-safety preconditions. The pid is our
        // own child and hasn't been reaped, so it can't belong to another
        // process yet.
        unsafe {
            libc::kill(self.pid, sig);
        }
    }

    fn remove_own_sock_dir(&self) {
        if self.own_sock_dir {
            let _ = fs::remove_dir_all(&self.socket_dir);
        }
    }

    async fn wait_ready(&self, pg_ready_bin: Option<&Path>) -> Result<(), PgError> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            if let Some(outcome) = self.exit.borrow().clone() {
                let reason = match outcome {
                    Ok(status) => status.to_string(),
                    Err(err) => err,
                };
                return Err(PgError::ExitedDuringStartup {
                    reason,
                    log: self.stderr_tail.text(),
                });
            }

            let ready = match pg_ready_bin {
                Some(bin) => {
                    let mut cmd = Command::new(bin);
                    cmd.arg("-h")
                        .arg(&self.socket_dir)
                        .args(["-p", &self.port.to_string(), "-U", &self.user])
                        .env_clear()
                        .envs(base_pg_env())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .kill_on_drop(true);
                    matches!(
                        tokio::time::timeout_at(deadline, cmd.status()).await,
                        Ok(Ok(status)) if status.success()
                    )
                }
                None => {
                    let budget = deadline
                        .saturating_duration_since(Instant::now())
                        .min(READY_CONNECT_TIMEOUT);
                    match timeout(budget, self.connect("postgres")).await {
                        Ok(Ok(conn)) => {
                            let _ = conn.close().await;
                            true
                        }
                        _ => false,
                    }
                }
            };
            if ready {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(PgError::ReadyTimeout {
                    socket_dir: self.socket_dir.clone(),
                    log: self.stderr_tail.text(),
                });
            }
            sleep(READY_POLL).await;
        }
    }

    async fn connect(&self, database: &str) -> Result<PgConnection, sqlx::Error> {
        let opts = PgConnectOptions::new()
            .socket(&self.socket_dir)
            .port(self.port)
            .username(&self.user)
            .database(database)
            .ssl_mode(PgSslMode::Disable);
        PgConnection::connect_with(&opts).await
    }

    async fn ensure_database(&self) -> Result<(), PgError> {
        let db_err = |what: String| move |source| PgError::Db { what, source };
        let mut conn = self
            .connect("postgres")
            .await
            .map_err(db_err("connect maintenance db".to_owned()))?;
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(&self.database)
                .fetch_one(&mut conn)
                .await
                .map_err(db_err("check database".to_owned()))?;
        if !exists {
            let sql = format!(
                "CREATE DATABASE {} OWNER {}",
                quote_ident(&self.database),
                quote_ident(&self.user)
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .map_err(db_err(format!("create database {}", self.database)))?;
        }
        let _ = conn.close().await;
        Ok(())
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if !self.stopped.load(Ordering::SeqCst) {
            self.signal(libc::SIGINT);
        }
        self.remove_own_sock_dir();
    }
}

fn exited_unexpectedly() -> String {
    "exited unexpectedly".to_owned()
}

/// Only a zero exit is clean; a signal death or non-zero status is an error.
fn clean_exit(outcome: ExitOutcome) -> Result<(), PgError> {
    match outcome {
        Ok(status) if status.code() == Some(0) => Ok(()),
        Ok(status) => Err(PgError::UncleanExit {
            reason: status.to_string(),
        }),
        Err(reason) => Err(PgError::UncleanExit { reason }),
    }
}

fn parent(p: &Path) -> PathBuf {
    p.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The configured socket directory, or a fresh one under /tmp when none is
/// set or its socket path would be too long. The bool says whether it's ours
/// to remove.
fn socket_dir(cfg: &Config) -> Result<(PathBuf, bool), PgError> {
    if let Some(dir) = cfg
        .socket_dir
        .as_deref()
        .filter(|d| !d.as_os_str().is_empty())
    {
        let sock = dir.join(format!(".s.PGSQL.{}", cfg.port));
        if sock.as_os_str().len() < MAX_SOCKET_PATH {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(io_err("socket dir"))?;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            return Ok((dir.to_path_buf(), false));
        }
    }
    Ok((make_temp_dir(Path::new("/tmp"), "vesper-pg-")?, true))
}

/// Go's `os.MkdirTemp(parent, prefix+"*")`, mode 0700.
fn make_temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf, PgError> {
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..10_000 {
        let dir = parent.join(format!("{prefix}{}", rand::random::<u32>()));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => last = err,
            Err(err) => {
                return Err(PgError::Io {
                    what: "socket dir",
                    source: err,
                });
            }
        }
    }
    Err(PgError::Io {
        what: "socket dir",
        source: last,
    })
}

async fn initdb(bin: &Path, cfg: &Config, share_dir: &Path) -> Result<(), PgError> {
    let mut cmd = Command::new(bin);
    cmd.arg("-D")
        .arg(&cfg.data_dir)
        .arg(format!("--username={}", cfg.user))
        .args([
            "--auth=trust",
            "--encoding=UTF8",
            "--locale=C",
            "--no-instructions",
        ]);
    if share_dir.join("postgres.bki").is_file() {
        cmd.arg("-L").arg(share_dir);
    }
    cmd.env_clear()
        .envs(base_pg_env())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let out = cmd.output().await.map_err(io_err("initdb"))?;
    if !out.status.success() {
        let mut combined = out.stdout;
        combined.extend_from_slice(&out.stderr);
        return Err(PgError::Initdb {
            status: out.status,
            output: String::from_utf8_lossy(&combined).trim().to_owned(),
        });
    }
    Ok(())
}

/// Opens the stderr log for appending; a log that can't be opened is skipped,
/// as in Go.
fn open_log(path: &Path) -> Option<tokio::fs::File> {
    if let Some(dir) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(dir)
            .ok()?;
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .ok()
        .map(tokio::fs::File::from_std)
}

async fn pump_stderr(
    mut stderr: impl AsyncRead + Unpin,
    tail: Arc<TailBuffer>,
    mut log: Option<tokio::fs::File>,
) {
    let mut buf = [0u8; 8192];
    loop {
        let n = match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        tail.write(&buf[..n]);
        if let Some(file) = log.as_mut()
            && file.write_all(&buf[..n]).await.is_err()
        {
            log = None;
        }
    }
    if let Some(mut file) = log {
        let _ = file.flush().await;
    }
}

fn postgres_args(cfg: &Config, sock_dir: &Path, pkg_lib_dir: &Path) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-D".into(),
        cfg.data_dir.to_string_lossy().into_owned(),
        "-k".into(),
        sock_dir.to_string_lossy().into_owned(),
        // Disable TCP listening entirely; Unix socket only.
        "-h".into(),
        String::new(),
        "-p".into(),
        cfg.port.to_string(),
    ];
    for setting in [
        "unix_socket_permissions=0700",
        "shared_buffers=64MB",
        "max_connections=64",
        "timezone=UTC",
        "log_timezone=UTC",
        // Reduce background daemon timer wakeups (defaults are 200ms / 60s /
        // 5min) without relaxing synchronous commit durability.
        "bgwriter_delay=2000ms",
        "wal_writer_delay=2000ms",
        "autovacuum_naptime=5min",
        "checkpoint_timeout=15min",
    ] {
        args.push("-c".into());
        args.push(setting.into());
    }
    if !pkg_lib_dir.as_os_str().is_empty() && pkg_lib_dir.is_dir() {
        args.push("-c".into());
        args.push(format!(
            "dynamic_library_path={}",
            pkg_lib_dir.to_string_lossy()
        ));
    }
    args
}

/// Go's `url.URL{Scheme: "postgres", User: url.User(user), Path: "/"+db}`
/// with a sorted `host`, `port`, `sslmode` query, byte for byte.
fn build_socket_dsn(user: &str, db_name: &str, sock_dir: &Path, port: u16) -> String {
    format!(
        "postgres://{}@/{}?host={}&port={port}&sslmode=disable",
        escape(user, Escape::UserInfo),
        escape(db_name, Escape::Path),
        escape(&sock_dir.to_string_lossy(), Escape::Query),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Escape {
    UserInfo,
    Path,
    Query,
}

/// Go's `net/url` `escape` for the three modes the DSN uses.
fn escape(s: &str, mode: Escape) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => true,
            b'$' | b'&' | b'+' | b',' | b';' | b'=' => mode != Escape::Query,
            b'/' | b':' | b'@' => mode == Escape::Path,
            _ => false,
        };
        if keep {
            out.push(char::from(b));
        } else if b == b' ' && mode == Escape::Query {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// pgx's `Identifier.Sanitize` for a single name.
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('\0', "").replace('"', "\"\""))
}

fn find_bin(bin_dir: Option<&Path>, name: &'static str) -> Result<PathBuf, PgError> {
    if let Some(dir) = bin_dir {
        let p = dir.join(name);
        return match fs::metadata(&p) {
            Ok(meta) if !meta.is_dir() => Ok(p),
            _ => Err(PgError::MissingBin {
                name,
                dir: dir.to_path_buf(),
            }),
        };
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| {
            if dir.as_os_str().is_empty() {
                PathBuf::from(".").join(name)
            } else {
                dir.join(name)
            }
        })
        .find(|p| fs::metadata(p).is_ok_and(|m| !m.is_dir() && m.permissions().mode() & 0o111 != 0))
        .ok_or(PgError::NotOnPath { name })
}

fn base_pg_env() -> [(&'static str, &'static str); 4] {
    [
        ("PATH", "/usr/bin:/bin"),
        ("LC_ALL", "C"),
        ("LANG", "C"),
        ("PGCLIENTENCODING", "UTF8"),
    ]
}

/// Removes a postmaster.pid left by a postgres that's gone, and refuses to
/// start over one that's still running.
fn clean_stale_pid(data_dir: &Path) -> Result<(), PgError> {
    let pid_path = data_dir.join("postmaster.pid");
    let raw = match fs::read_to_string(&pid_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(PgError::Io {
                what: "read postmaster.pid",
                source,
            });
        }
    };
    let first_line = raw.split('\n').next().unwrap_or_default();
    let pid = match first_line.trim().parse::<libc::pid_t>() {
        Ok(pid) if pid > 0 => pid,
        _ => return fs::remove_file(&pid_path).map_err(io_err("remove postmaster.pid")),
    };
    // SAFETY: kill(2) with signal 0 only checks that the process exists.
    let alive = unsafe { libc::kill(pid, 0) } == 0
        || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    if !alive {
        return fs::remove_file(&pid_path).map_err(io_err("remove postmaster.pid"));
    }
    Err(PgError::AlreadyRunning {
        pid,
        data_dir: data_dir.to_path_buf(),
    })
}

/// The last ≤32 KiB of postgres's stderr: a write that would overflow it
/// starts it over, as Go's tailBuffer does.
#[derive(Debug, Default)]
struct TailBuffer {
    buf: Mutex<Vec<u8>>,
}

impl TailBuffer {
    fn write(&self, p: &[u8]) {
        let mut buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        if buf.len() + p.len() > STDERR_TAIL_LIMIT {
            buf.clear();
        }
        buf.extend_from_slice(p);
    }

    fn text(&self) -> String {
        let buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&buf).trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pgembed_postgres_args_include_idle_tuning() {
        let cfg = Config {
            data_dir: "/tmp/data".into(),
            port: 5432,
            ..Default::default()
        };
        let args = postgres_args(&cfg, Path::new("/tmp/sock"), Path::new(""));
        for want in [
            "bgwriter_delay=2000ms",
            "wal_writer_delay=2000ms",
            "autovacuum_naptime=5min",
            "checkpoint_timeout=15min",
        ] {
            assert!(args.iter().any(|a| a == want), "missing {want}: {args:?}");
        }
        assert_eq!(
            &args[..8],
            ["-D", "/tmp/data", "-k", "/tmp/sock", "-h", "", "-p", "5432"]
        );
    }

    #[test]
    fn pgembed_dsn_matches_go_url_encoding() {
        assert_eq!(
            build_socket_dsn("vesper", "vesper", Path::new("/tmp/vesper-pg-123"), 5432),
            "postgres://vesper@/vesper?host=%2Ftmp%2Fvesper-pg-123&port=5432&sslmode=disable"
        );
        assert_eq!(
            build_socket_dsn("a:b@c", "d b?", Path::new("/t mp~"), 1),
            "postgres://a%3Ab%40c@/d%20b%3F?host=%2Ft+mp~&port=1&sslmode=disable"
        );
    }

    #[test]
    fn pgembed_quote_ident_matches_pgx() {
        assert_eq!(quote_ident("vesper"), "\"vesper\"");
        assert_eq!(quote_ident("a\"b\0c"), "\"a\"\"bc\"");
    }

    #[test]
    fn pgembed_tail_buffer_starts_over_on_overflow() {
        let tail = TailBuffer::default();
        tail.write(b"first ");
        tail.write(&vec![b'x'; STDERR_TAIL_LIMIT]);
        tail.write(b" last");
        assert_eq!(tail.text(), "last");
    }

    #[test]
    fn pgembed_stale_pid_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("postmaster.pid");

        fs::write(&pid_path, "not-a-pid\n").unwrap();
        clean_stale_pid(dir.path()).unwrap();
        assert!(!pid_path.exists());

        fs::write(&pid_path, format!("{}\n/data\n", std::process::id())).unwrap();
        let err = clean_stale_pid(dir.path()).unwrap_err();
        assert!(matches!(err, PgError::AlreadyRunning { .. }), "{err:?}");
        assert!(pid_path.exists());
    }

    fn pg_on_path() -> bool {
        find_bin(None, "initdb").is_ok() && find_bin(None, "postgres").is_ok()
    }

    async fn pg_isready(cluster: &Cluster) -> bool {
        Command::new(find_bin(None, "pg_isready").unwrap())
            .arg("-h")
            .arg(cluster.socket_dir())
            .args(["-p", &cluster.port.to_string(), "-U", "vesper"])
            .stdout(Stdio::null())
            .status()
            .await
            .unwrap()
            .success()
    }

    #[tokio::test]
    async fn pgembed_starts_stops_and_restarts_over_unix_socket() {
        if !pg_on_path() {
            eprintln!("skipping: initdb/postgres not on PATH");
            return;
        }
        let root = tempfile::tempdir().unwrap();
        // A deep DataDir, as in Go's test; the socket still lives under /tmp.
        let data_dir = root
            .path()
            .join("very/deep/application/support/directory/name/for/vesper/postgres");
        let log_path = root.path().join("logs/postgres.log");
        let port = 55432 + u16::try_from(std::process::id() % 1000).unwrap();
        let cfg = Config {
            data_dir: data_dir.clone(),
            port,
            log_path: Some(log_path.clone()),
            ..Default::default()
        };

        let cluster = Cluster::start(cfg.clone()).await.unwrap();
        assert!(
            cluster.dsn().contains("host=%2Ftmp%2F"),
            "{}",
            cluster.dsn()
        );
        assert!(data_dir.join("PG_VERSION").exists());
        assert!(pg_isready(&cluster).await);
        // The default database was created and is reachable.
        let mut conn = cluster.connect("vesper").await.unwrap();
        let one: i32 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(one, 1);
        conn.close().await.unwrap();

        let sock_dir = cluster.socket_dir().to_path_buf();
        cluster.stop(STOP_GRACE).await.unwrap();
        // A second stop is a no-op, as with Go's sync.Once.
        cluster.stop(STOP_GRACE).await.unwrap();
        assert!(!sock_dir.exists());
        assert!(fs::metadata(&log_path).unwrap().len() > 0);
        drop(cluster);

        // Restart on the same data dir over a stale, dead postmaster.pid.
        fs::write(
            data_dir.join("postmaster.pid"),
            format!("999999\n{}\n", data_dir.display()),
        )
        .unwrap();
        let again = Cluster::start(Config {
            log_path: None,
            ..cfg
        })
        .await
        .unwrap();
        assert!(pg_isready(&again).await);
        again.stop(STOP_GRACE).await.unwrap();
    }
}
