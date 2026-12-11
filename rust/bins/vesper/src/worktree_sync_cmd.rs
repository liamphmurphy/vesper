//! `vesper sync` CLI subcommand: bidirectional live worktree sync between a
//! local directory and an attached Step Into Run microVM checkout.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Args;
use vesper_dev::worktree_sync::{
    ConflictPolicy, DEFAULT_MAX_FILE_BYTES, WorktreeSyncClient, WorktreeSyncConfig,
};

use crate::commands::Shutdown;

#[derive(Args, Debug, PartialEq, Eq)]
pub struct SyncArgs {
    /// Direct Step Into Run dev session URL (e.g. `http://127.0.0.1:4100`).
    #[arg(long, value_name = "URL")]
    pub url: Option<String>,
    /// Vesper API base URL (used with `--chat` to resolve the dev session port).
    #[arg(long, value_name = "URL")]
    pub api_url: Option<String>,
    /// Chat UUID to sync with (used with `--api-url`).
    #[arg(long, value_name = "CHAT_ID")]
    pub chat: Option<String>,
    /// Attach the chat dev session via the API if not already attached.
    #[arg(long)]
    pub attach: bool,
    /// Local directory to mirror the worktree into.
    #[arg(long, default_value = ".", value_name = "DIR")]
    pub dir: PathBuf,
    /// Bearer session token (falls back to `VESPER_TOKEN` environment variable).
    #[arg(long, value_name = "TOKEN")]
    pub token: Option<String>,
    /// Poll interval in milliseconds when watching continuously.
    #[arg(long, default_value_t = 750, value_name = "MS")]
    pub interval_ms: u64,
    /// Run a single sync pass and exit.
    #[arg(long)]
    pub once: bool,
    /// Conflict resolution policy: `keep-both`, `local`, or `remote`.
    #[arg(long, default_value = "keep-both", value_name = "POLICY")]
    pub conflict: ConflictPolicy,
    /// Maximum single-file size in bytes to sync (default 16 MiB).
    #[arg(long, default_value_t = DEFAULT_MAX_FILE_BYTES, value_name = "BYTES")]
    pub max_file_bytes: u64,
}

pub async fn run_sync(args: SyncArgs, shutdown: Shutdown) -> Result<()> {
    let token = args
        .token
        .or_else(|| std::env::var("VESPER_TOKEN").ok())
        .filter(|t| !t.trim().is_empty());

    let base_url = match (&args.url, &args.api_url, &args.chat) {
        (Some(u), _, _) => u.clone(),
        (None, Some(api), Some(chat)) => {
            WorktreeSyncClient::resolve_chat_dev_url(api, chat, token.as_deref(), args.attach)
                .await
                .map_err(|e| anyhow::anyhow!(e))?
        }
        _ => {
            bail!("provide either --url <dev_session_url> or both --api-url <url> and --chat <id>")
        }
    };

    let client = WorktreeSyncClient::new(WorktreeSyncConfig {
        local_dir: args.dir.clone(),
        base_url: base_url.clone(),
        token,
        conflict_policy: args.conflict,
        max_file_bytes: args.max_file_bytes,
    })
    .map_err(|e| anyhow::anyhow!(e))?;

    tracing::info!(
        dir = %args.dir.display(),
        url = %base_url,
        once = args.once,
        "vesper sync starting"
    );

    let first = client
        .sync_once()
        .await
        .map_err(|e| anyhow::anyhow!(e))
        .context("initial worktree sync pass")?;
    tracing::info!(
        uploaded = first.uploaded,
        downloaded = first.downloaded,
        deleted_remote = first.deleted_remote,
        deleted_local = first.deleted_local,
        conflicts = first.conflicts,
        "sync pass complete"
    );
    if args.once {
        return Ok(());
    }

    let interval = Duration::from_millis(args.interval_ms.max(100));
    let shutdown_fut = shutdown.wait();
    tokio::pin!(shutdown_fut);
    loop {
        tokio::select! {
            _ = &mut shutdown_fut => {
                tracing::info!("vesper sync shutting down");
                return Ok(());
            }
            _ = tokio::time::sleep(interval) => {
                match client.sync_once().await {
                    Ok(rep) => {
                        if rep.uploaded + rep.downloaded + rep.deleted_remote + rep.deleted_local + rep.conflicts > 0 {
                            tracing::info!(
                                uploaded = rep.uploaded,
                                downloaded = rep.downloaded,
                                deleted_remote = rep.deleted_remote,
                                deleted_local = rep.deleted_local,
                                conflicts = rep.conflicts,
                                "sync pass complete"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, "sync pass failed; will retry");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::sync::{Arc, Mutex};

    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;
    use vesper_dev::worktree_sync::{
        ConflictPolicy, DEFAULT_MAX_FILE_BYTES, WorktreeSyncClient, WorktreeSyncConfig,
    };
    use vesper_runner::engine::sandbox_shared::{
        DevPty, RunPtyBackend, ScriptOutcome, WorktreeFileEntry, WorktreeFileWrite,
    };
    use vesper_runner::engine::terminal_shared::TerminalAuth;
    use vesper_runner::engine::worktree_sync::worktree_sync_router;
    use vesper_runner::microvm::driver::BoxFuture;

    struct StoredFile {
        data: Vec<u8>,
        mode: u32,
        mtime_ns: i64,
    }

    #[derive(Default)]
    struct LoopbackBackend {
        files: Mutex<BTreeMap<String, StoredFile>>,
        clock: Mutex<i64>,
    }

    impl LoopbackBackend {
        fn next_ts(&self) -> i64 {
            let mut c = self.clock.lock().unwrap();
            *c += 1_000_000;
            1_700_000_000_000_000_000 + *c
        }

        fn put(&self, path: &str, data: &[u8]) {
            let ts = self.next_ts();
            self.files.lock().unwrap().insert(
                path.to_string(),
                StoredFile {
                    data: data.to_vec(),
                    mode: 0o644,
                    mtime_ns: ts,
                },
            );
        }

        fn get(&self, path: &str) -> Option<Vec<u8>> {
            self.files.lock().unwrap().get(path).map(|f| f.data.clone())
        }
    }

    impl RunPtyBackend for LoopbackBackend {
        fn open_run_pty<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            _cols: i32,
            _rows: i32,
        ) -> BoxFuture<'a, io::Result<Box<dyn DevPty>>> {
            Box::pin(async { Err(io::Error::new(io::ErrorKind::Unsupported, "mock")) })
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
        ) -> BoxFuture<'a, io::Result<Vec<WorktreeFileEntry>>> {
            let out = self
                .files
                .lock()
                .unwrap()
                .iter()
                .map(|(p, f)| WorktreeFileEntry {
                    path: p.clone(),
                    size: f.data.len() as u64,
                    mode: f.mode,
                    mod_time_unix_ns: f.mtime_ns,
                })
                .collect();
            Box::pin(async move { Ok(out) })
        }

        fn read_run_worktree_file<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_path: &'a str,
            limit: usize,
        ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
            let res = self
                .files
                .lock()
                .unwrap()
                .get(rel_path)
                .map(|f| f.data.iter().copied().take(limit).collect())
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not found"));
            Box::pin(async move { res })
        }

        fn write_run_worktree_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            files: Vec<WorktreeFileWrite>,
        ) -> BoxFuture<'a, io::Result<()>> {
            for f in files {
                let ts = self.next_ts();
                self.files.lock().unwrap().insert(
                    f.path,
                    StoredFile {
                        data: f.data,
                        mode: f.mode,
                        mtime_ns: ts,
                    },
                );
            }
            Box::pin(async { Ok(()) })
        }

        fn delete_run_worktree_files<'a>(
            &'a self,
            _ctx: &'a CancellationToken,
            _run_id: &'a str,
            _work_dir: &'a str,
            rel_paths: Vec<String>,
        ) -> BoxFuture<'a, io::Result<()>> {
            let mut guard = self.files.lock().unwrap();
            for p in rel_paths {
                guard.remove(&p);
            }
            Box::pin(async { Ok(()) })
        }
    }

    struct TestAuth;
    impl TerminalAuth for TestAuth {
        fn valid_session<'a>(
            &'a self,
            token: &'a str,
        ) -> futures_util::future::BoxFuture<'a, bool> {
            let ok = token == "sync-secret";
            Box::pin(async move { ok })
        }
    }

    #[tokio::test]
    async fn end_to_end_loopback_bidirectional_sync() {
        let backend = Arc::new(LoopbackBackend::default());
        backend.put("remote.txt", b"from-vm");

        let app = worktree_sync_router(
            backend.clone(),
            "run-1".into(),
            ".".into(),
            vec!["http://127.0.0.1:8080".into()],
            Some(Arc::new(TestAuth)),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("local.txt"), b"from-host").unwrap();

        let client = WorktreeSyncClient::new(WorktreeSyncConfig {
            local_dir: tmp.path().to_path_buf(),
            base_url: format!("http://{addr}"),
            token: Some("sync-secret".into()),
            conflict_policy: ConflictPolicy::KeepBoth,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        })
        .unwrap();

        // Pass 1: pulls remote.txt and uploads local.txt.
        let rep = client.sync_once().await.unwrap();
        assert_eq!(rep.uploaded, 1);
        assert_eq!(rep.downloaded, 1);
        assert_eq!(
            std::fs::read(tmp.path().join("remote.txt")).unwrap(),
            b"from-vm"
        );
        assert_eq!(backend.get("local.txt").unwrap(), b"from-host");

        // Pass 2: delete local.txt on host -> deleted on remote; edit remote.txt on VM -> pulled to host.
        std::fs::remove_file(tmp.path().join("local.txt")).unwrap();
        backend.put("remote.txt", b"from-vm-v2");
        let rep2 = client.sync_once().await.unwrap();
        assert_eq!(rep2.deleted_remote, 1);
        assert_eq!(rep2.downloaded, 1);
        assert!(backend.get("local.txt").is_none());
        assert_eq!(
            std::fs::read(tmp.path().join("remote.txt")).unwrap(),
            b"from-vm-v2"
        );

        server.abort();
    }
}
