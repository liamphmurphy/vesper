//! `vesper sync`: OS-agnostic (macOS, Linux, Windows) live bidirectional
//! worktree sync client between a local checkout and a Vesper chat run microVM.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::{Args, ValueEnum};
use vesper_dev::worktree_sync::{
    ConflictPolicy, DEFAULT_MAX_FILE_BYTES, SyncConfig, SyncDirection, SyncState,
    WorktreeSyncClient,
};

use crate::commands::Shutdown;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliSyncDirection {
    Both,
    Pull,
    Push,
}

impl From<CliSyncDirection> for SyncDirection {
    fn from(v: CliSyncDirection) -> Self {
        match v {
            CliSyncDirection::Both => Self::Both,
            CliSyncDirection::Pull => Self::Pull,
            CliSyncDirection::Push => Self::Push,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CliConflictPolicy {
    KeepBoth,
    Local,
    Remote,
}

impl From<CliConflictPolicy> for ConflictPolicy {
    fn from(v: CliConflictPolicy) -> Self {
        match v {
            CliConflictPolicy::KeepBoth => Self::KeepBoth,
            CliConflictPolicy::Local => Self::Local,
            CliConflictPolicy::Remote => Self::Remote,
        }
    }
}

#[derive(Args, Debug, PartialEq, Eq)]
pub struct SyncArgs {
    /// Local checkout directory to mirror with the microVM worktree.
    #[arg(long)]
    pub dir: PathBuf,

    /// Direct Step Into Run terminal/sync base URL (e.g. https://vesper.ts.net:49100).
    /// Mutually exclusive with --api-url + --chat.
    #[arg(long)]
    pub url: Option<String>,

    /// Vesper API base URL (e.g. https://vesper.ts.net) used with --chat to
    /// discover the attached dev-session sync URL automatically.
    #[arg(long)]
    pub api_url: Option<String>,

    /// Chat UUID whose active microVM worktree should be synced (used with --api-url).
    #[arg(long)]
    pub chat: Option<String>,

    /// Automatically attach Step Into Run if the chat dev-session is not yet attached.
    #[arg(long)]
    pub attach: bool,

    /// Vesper session token (also read from VESPER_SESSION_TOKEN).
    #[arg(long, env = "VESPER_SESSION_TOKEN")]
    pub token: Option<String>,

    /// Sync direction: both (default), pull (microVM -> local), or push (local -> microVM).
    #[arg(long, value_enum, default_value_t = CliSyncDirection::Both)]
    pub direction: CliSyncDirection,

    /// Conflict policy when both sides edit the same file: keep-both (default), local, or remote.
    #[arg(long, value_enum, default_value_t = CliConflictPolicy::KeepBoth)]
    pub conflict: CliConflictPolicy,

    /// Polling interval in milliseconds for live continuous sync.
    #[arg(long, default_value_t = 1000)]
    pub interval_ms: u64,

    /// Skip files larger than this size in bytes (default: 16 MiB).
    #[arg(long, default_value_t = DEFAULT_MAX_FILE_BYTES)]
    pub max_file_bytes: u64,

    /// Additional ignore glob patterns (repeatable; merged with .vesperignore).
    #[arg(long = "ignore")]
    pub ignores: Vec<String>,

    /// Disable default build/cache ignores (target, node_modules, .godot/imported, etc.).
    #[arg(long)]
    pub no_default_ignores: bool,

    /// Run a single sync pass and exit.
    #[arg(long)]
    pub once: bool,
}

pub async fn run_sync(args: SyncArgs, shutdown: Shutdown) -> anyhow::Result<()> {
    let sync_url = match (args.url, args.api_url, args.chat) {
        (Some(url), _, _) => url,
        (None, Some(api_url), Some(chat_id)) => {
            WorktreeSyncClient::discover_dev_session_url(
                &api_url,
                &chat_id,
                args.token.as_deref(),
                args.attach,
            )
            .await
            .context("discover chat dev-session sync URL")?
        }
        _ => bail!("provide either --url <DEV_SESSION_URL> or both --api-url and --chat"),
    };

    let client = WorktreeSyncClient::new(sync_url.clone(), args.token)?;
    let cfg = SyncConfig {
        direction: args.direction.into(),
        conflict: args.conflict.into(),
        max_file_bytes: args.max_file_bytes,
        use_default_ignores: !args.no_default_ignores,
        extra_ignores: args.ignores,
    };

    let mut state = SyncState::load(&args.dir);
    println!(
        "vesper sync: {} <-> {} (direction={:?}, conflict={:?})",
        args.dir.display(),
        sync_url,
        cfg.direction,
        cfg.conflict
    );

    let first = client
        .sync_once(&args.dir, &mut state, &cfg)
        .await
        .context("initial worktree sync")?;
    print_stats(&first, true);
    if args.once {
        return Ok(());
    }

    let interval = Duration::from_millis(args.interval_ms.max(200));
    let shutdown_wait = shutdown.wait();
    tokio::pin!(shutdown_wait);

    loop {
        tokio::select! {
            () = &mut shutdown_wait => {
                println!("vesper sync: shutting down");
                return Ok(());
            }
            () = tokio::time::sleep(interval) => {
                match client.sync_once(&args.dir, &mut state, &cfg).await {
                    Ok(stats) => {
                        if stats.has_changes() {
                            print_stats(&stats, false);
                        }
                    }
                    Err(err) => {
                        tracing::warn!(err = %err, "worktree sync tick failed; retrying");
                    }
                }
            }
        }
    }
}

fn print_stats(stats: &vesper_dev::worktree_sync::SyncStats, initial: bool) {
    let prefix = if initial { "initial" } else { "synced" };
    println!(
        "vesper sync [{prefix}]: pulled={} pushed={} deleted_local={} deleted_remote={} conflicts={} skipped_large={}",
        stats.pulled,
        stats.pushed,
        stats.deleted_local,
        stats.deleted_remote,
        stats.conflicts,
        stats.skipped_large,
    );
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;
    use vesper_dev::worktree_sync::{ConflictPolicy, SyncConfig, SyncState, WorktreeSyncClient};
    use vesper_guest_proto::{DirEntry, FileWrite};
    use vesper_runner::engine::dev_workspace::TerminalAuth;
    use vesper_runner::engine::sandbox_shared::{DevPty, RunPtyBackend, ScriptOutcome};
    use vesper_runner::engine::worktree_sync::worktree_sync_router;

    struct StaticAuth(&'static str);
    impl TerminalAuth for StaticAuth {
        fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, bool> {
            let ok = token == self.0;
            Box::pin(async move { ok })
        }
    }

    struct MemBackend {
        files: Mutex<BTreeMap<String, (Vec<u8>, u32, i64)>>,
        clock: Mutex<i64>,
    }

    impl MemBackend {
        fn new() -> Self {
            let mut m = BTreeMap::new();
            m.insert(
                "src/player.gd".into(),
                (b"extends Node2D\n".to_vec(), 0o644, 1_000),
            );
            m.insert(
                "assets/big.bin".into(),
                (vec![0u8; 4096], 0o644, 1_000),
            );
            Self {
                files: Mutex::new(m),
                clock: Mutex::new(2_000),
            }
        }

        fn next_ts(&self) -> i64 {
            let mut c = self.clock.lock().unwrap();
            *c += 1_000;
            *c
        }

        fn set_remote(&self, rel: &str, data: &[u8]) {
            let ts = self.next_ts();
            self.files
                .lock()
                .unwrap()
                .insert(rel.to_string(), (data.to_vec(), 0o644, ts));
        }

        fn get_remote(&self, rel: &str) -> Option<Vec<u8>> {
            self.files
                .lock()
                .unwrap()
                .get(rel)
                .map(|(d, _, _)| d.clone())
        }
    }

    impl RunPtyBackend for MemBackend {
        fn open_run_pty<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _cols: i32,
            _rows: i32,
        ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
            Box::pin(async { Err(io::Error::other("unused")) })
        }

        fn exec_run_git<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _script: &'a str,
        ) -> BoxFuture<'a, ScriptOutcome> {
            Box::pin(async {
                ScriptOutcome {
                    output: String::new(),
                    code: 0,
                    error: None,
                }
            })
        }

        fn walk_run_worktree<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
        ) -> BoxFuture<'a, io::Result<Vec<DirEntry>>> {
            let entries = self
                .files
                .lock()
                .unwrap()
                .iter()
                .map(|(rel, (data, mode, mtime))| DirEntry {
                    rel: rel.clone(),
                    is_dir: false,
                    size: data.len() as i64,
                    mode: *mode,
                    mod_time_unix_ns: *mtime,
                })
                .collect();
            Box::pin(async move { Ok(entries) })
        }

        fn read_run_file<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_path: &'a str,
            _max_bytes: i64,
        ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
            let found = self
                .files
                .lock()
                .unwrap()
                .get(rel_path)
                .map(|(d, _, _)| d.clone());
            Box::pin(async move {
                found.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not found"))
            })
        }

        fn write_run_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            files: Vec<FileWrite>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let ts = self.next_ts();
            let mut map = self.files.lock().unwrap();
            for f in files {
                map.insert(f.path, (f.data, f.mode, ts));
            }
            Box::pin(async { Ok(()) })
        }

        fn unlink_run_paths<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_paths: Vec<String>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut map = self.files.lock().unwrap();
            for p in rel_paths {
                map.remove(&p);
            }
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn end_to_end_bidirectional_sync_over_http() {
        let backend = Arc::new(MemBackend::new());
        let router = worktree_sync_router(
            vec![],
            Some(Arc::new(StaticAuth("dev-token"))),
            backend.clone(),
            "run-42".into(),
            ".".into(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let client =
            WorktreeSyncClient::new(format!("http://{addr}"), Some("dev-token".into())).unwrap();
        let cfg = SyncConfig {
            conflict: ConflictPolicy::KeepBoth,
            max_file_bytes: 1024, // skips assets/big.bin (4096 bytes)
            ..SyncConfig::default()
        };
        let mut state = SyncState::default();

        // 1. Initial pull brings src/player.gd and skips big.bin.
        let s1 = client.sync_once(dir, &mut state, &cfg).await.unwrap();
        assert_eq!(s1.pulled, 1);
        assert_eq!(s1.skipped_large, 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/player.gd")).unwrap(),
            "extends Node2D\n"
        );
        assert!(!dir.join("assets/big.bin").exists());

        // 2. Local edit + new local file pushes to remote.
        std::fs::write(dir.join("src/player.gd"), "extends CharacterBody2D\n").unwrap();
        std::fs::write(dir.join("scenes.txt"), "level1\n").unwrap();
        let s2 = client.sync_once(dir, &mut state, &cfg).await.unwrap();
        assert_eq!(s2.pushed, 2);
        assert_eq!(
            backend.get_remote("src/player.gd").unwrap(),
            b"extends CharacterBody2D\n"
        );
        assert_eq!(backend.get_remote("scenes.txt").unwrap(), b"level1\n");

        // 3. Concurrent edit on both sides produces keep-both conflict sidecar.
        std::fs::write(dir.join("src/player.gd"), "local edit\n").unwrap();
        backend.set_remote("src/player.gd", b"remote edit\n");
        let s3 = client.sync_once(dir, &mut state, &cfg).await.unwrap();
        assert_eq!(s3.conflicts, 1);
        assert_eq!(
            std::fs::read_to_string(dir.join("src/player.gd")).unwrap(),
            "local edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("src/player.remote-conflict.gd")).unwrap(),
            "remote edit\n"
        );

        // 4. Deleting a tracked local file removes it on remote.
        std::fs::remove_file(dir.join("scenes.txt")).unwrap();
        let s4 = client.sync_once(dir, &mut state, &cfg).await.unwrap();
        assert_eq!(s4.deleted_remote, 1);
        assert!(backend.get_remote("scenes.txt").is_none());

        server.abort();
    }
}
