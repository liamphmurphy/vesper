//! The engine tests' environment.
//!
//! Each test gets its own database (seeded, with the local user), a runs
//! service, and a [`Runner`] on the fake backend whose harness CLIs are the
//! repository's fake harness (`rust/bins/fake-harness`), built once per
//! test binary. The runner's MCP URL points nowhere: the HTTP
//! API isn't part of this crate, and no ported test reaches it. The demo
//! seed and the secrets service aren't ported, so neither is set up.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use sqlx::PgPool;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_db::testdb::{self, TestDb};

use super::backend::{Fake, FakeEnv};
use super::execution::Ctx;
use super::runner_lifecycle::{Config, Runner};
use crate::agents::assistant::ensure_assistant;
use crate::agents::store::Agent;
use crate::runs;

/// The harness CLIs the fake stands in for.
const HARNESSES: [&str; 3] = ["claude", "codex", "agy"];

/// One test's runner and database.
pub struct Env {
    pub pool: PgPool,
    pub ws: Uuid,
    pub me: Uuid,
    pub runs: runs::Service,
    pub runner: Arc<Runner>,
    pub ctx: Ctx,
    /// Holds the fake harness, its PATH and the workspaces.
    pub dir: TempDir,
    /// This test's environment for the processes its fake backend starts
    /// (see [`Env::setenv`]).
    harness: Arc<Mutex<HashMap<String, String>>>,
    finished: bool,
    db: Option<TestDb>,
}

/// The fake harness binary, built once per test binary.
fn fake_harness() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        // The test binary is somewhere under <target>/<profile>/ (deps/<name>,
        // or build/<crate>/<hash>/out/<name> with newer cargo's build-dir
        // layout). <target> is the ancestor cargo marks with CACHEDIR.TAG;
        // the fake goes in <target>/<profile>.
        let exe = std::env::current_exe().expect("test binary path");
        let target = exe
            .ancestors()
            .find(|d| d.join("CACHEDIR.TAG").is_file())
            .or_else(|| exe.parent().and_then(Path::parent).and_then(Path::parent))
            .expect("target directory");
        let rel = exe.strip_prefix(target).expect("test binary under target");
        let profile_dir = target.join(rel.components().next().expect("profile directory"));
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let mut build = Command::new(env!("CARGO"));
        build
            .args([
                "build",
                "--quiet",
                "--package",
                "fake-harness",
                "--manifest-path",
            ])
            .arg(&manifest)
            .env("CARGO_TARGET_DIR", target);
        if profile_dir.file_name().is_some_and(|n| n == "release") {
            build.arg("--release");
        }
        let out = build.output().expect("run cargo build");
        assert!(
            out.status.success(),
            "build fake harness: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        profile_dir.join("fake-harness")
    })
}

/// Runs `f` on a thread with a 16 MiB stack: unoptimized poll frames of the
/// chat sweeps' deep async call chains overflow a default 2 MiB test stack.
pub(crate) fn big_stack<F>(f: impl FnOnce() -> F + Send + 'static)
where
    F: std::future::Future<Output = ()>,
{
    let t = std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(f());
        })
        .unwrap();
    if let Err(p) = t.join() {
        std::panic::resume_unwind(p);
    }
}

/// Sets up a test's environment; `None` when no test database is
/// configured outside CI (`vesper_db::testdb`).
pub async fn setup() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .expect("seed");
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .expect("local user")
        .expect("seeded user");
    let mut rs = runs::Service::new(pool.clone());
    rs.poll = Some(Duration::from_millis(20));

    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("fake-claude");
    let src = tokio::task::spawn_blocking(fake_harness)
        .await
        .expect("build fake harness");
    if std::fs::hard_link(src, &bin).is_err() {
        std::fs::copy(src, &bin).expect("copy fake harness");
    }
    // Belt and braces: only the fake can be found as claude or codex, so a
    // bug in binary substitution can't reach a real, logged-in CLI.
    for name in HARNESSES {
        std::os::unix::fs::symlink(&bin, dir.path().join(name)).expect("link fake harness");
    }
    // Only git itself is linked in; its directory may hold real CLIs too.
    let git = ["/usr/bin/git", "/bin/git"]
        .into_iter()
        .map(PathBuf::from)
        .chain(
            std::env::var_os("PATH")
                .into_iter()
                .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
                .map(|p| p.join("git")),
        )
        .find(|p| p.is_file())
        .expect("git not installed");
    std::os::unix::fs::symlink(git, dir.path().join("git")).expect("link git");
    let safe = format!("{}:/usr/bin:/bin", dir.path().display());
    for p in ["/usr/bin", "/bin"] {
        for name in HARNESSES {
            assert!(
                !Path::new(p).join(name).exists(),
                "a real {name} is on the test PATH ({p}); refusing to run"
            );
        }
    }

    let harness = Arc::new(Mutex::new(HashMap::from([("PATH".to_string(), safe)])));
    let environ: FakeEnv = {
        let harness = Arc::clone(&harness);
        Arc::new(move || {
            harness
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect()
        })
    };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let backend = Fake {
        dir: dir.path().join("work"),
        bins: HashMap::from([
            ("claude".to_string(), s(&bin)),
            ("codex".to_string(), s(&bin)),
            ("agy".to_string(), s(&dir.path().join("agy"))),
        ]),
        env: Some(environ),
    };
    let cfg = Config {
        id: "test-runner".into(),
        max_concurrent: 2,
        mcp_url: "http://127.0.0.1:9/mcp".into(),
        grace: Duration::from_secs(3),
        version: "test".into(),
        ..Config::default()
    };
    let runner = Arc::new(Runner::new(cfg, pool.clone(), Arc::new(backend)));
    Some(Env {
        pool,
        ws: me.workspace_id,
        me: me.id,
        runs: rs,
        runner,
        ctx: Ctx::new(CancellationToken::new()),
        dir,
        harness,
        finished: false,
        db: Some(db),
    })
}

impl Env {
    /// Sets a variable (such as `FAKE_HARNESS_MODE`) for the harness
    /// processes this test starts from now on. Process-wide variables can't
    /// be used: tests run in parallel.
    pub fn setenv(&self, k: &str, v: &str) {
        self.harness
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(k.into(), v.into());
    }

    /// Runs this test's processes through the host backend, as the host node's
    /// control service does: workspaces are `<dir>/host-node/workspaces/<run>`
    /// and `setenv` still reaches the processes. Call it before any run's
    /// workspace is created.
    pub fn use_host_backend(&mut self) {
        let harness = Arc::clone(&self.harness);
        let env: FakeEnv = Arc::new(move || {
            harness
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect()
        });
        let backend = super::host_backend::HostWorkspaces::new(self.dir.path().join("host-node"))
            .with_env(env);
        Arc::get_mut(&mut self.runner)
            .expect("sole runner handle")
            .backend = Arc::new(backend);
    }

    /// The workspace's assistant agent, created if need be.
    pub async fn assistant(&self) -> Agent {
        let mut conn = self.pool.acquire().await.expect("acquire");
        ensure_assistant(&mut conn, self.ws)
            .await
            .expect("assistant")
    }

    /// Lets in-flight work finish before the workspaces and database go:
    /// fails if it still runs 30s after the test ended. Every test ends
    /// with it.
    pub async fn finish(mut self) {
        self.finished = true;
        if tokio::time::timeout(Duration::from_secs(30), self.runner.wait())
            .await
            .is_err()
        {
            panic!("runner work still running 30s after the test ended");
        }
        if let Some(db) = self.db.take() {
            db.close().await;
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if !self.finished && !std::thread::panicking() {
            panic!("a test using test_support::setup must end with Env::finish");
        }
    }
}
