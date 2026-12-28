//! Regression tests for Slice 1: orphan directory reaping, failed-run TTL
//! expiry, stuck-checkpoint abandonment, and physical disk budget eviction
//! priority order.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::Utc;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::engine::backend::Backend;
use crate::engine::storage::{
    DesktopPlaygroundDirEntry, MacSandboxRunDirEntry, RunDirEntry, RunnerStorageBackend,
    RunnerStorageReport, StoragePruneResult,
};
use crate::engine::test_support::setup;
use crate::store::runs::{CreateRunParams, create_run};

#[derive(Default)]
struct MockStorageState {
    run_dirs: Vec<RunDirEntry>,
    mac_sandbox_dirs: Vec<MacSandboxRunDirEntry>,
    desktop_playground_dirs: Vec<DesktopPlaygroundDirEntry>,
    removed_orphans: Vec<String>,
    removed_legacy_macos: Vec<String>,
    removed_mac_sandbox: Vec<String>,
    stale_spares_result: (u64, usize),
    reap_spares_calls: usize,
    eviction_log: Vec<String>,
}

#[derive(Default)]
struct MockStorageBackend {
    state: Mutex<MockStorageState>,
}

impl RunnerStorageBackend for MockStorageBackend {
    fn list_run_dirs(&self) -> io::Result<Vec<RunDirEntry>> {
        Ok(self.state.lock().unwrap().run_dirs.clone())
    }

    fn remove_orphan_run_dir(&self, name: &str) -> io::Result<u64> {
        let mut st = self.state.lock().unwrap();
        let mut freed = 0;
        st.run_dirs.retain(|e| {
            if e.name == name {
                freed = e.allocated_bytes;
                false
            } else {
                true
            }
        });
        st.removed_orphans.push(name.to_string());
        st.eviction_log.push(format!("orphan:{name}"));
        Ok(freed)
    }

    fn remove_legacy_macos_dir(&self, run_id: &str) -> io::Result<u64> {
        let mut st = self.state.lock().unwrap();
        let mut freed = 0;
        for e in &mut st.run_dirs {
            if e.name == run_id && e.has_legacy_macos_dir {
                freed = e.macos_allocated_bytes;
                e.has_legacy_macos_dir = false;
                e.macos_allocated_bytes = 0;
                e.allocated_bytes = e.allocated_bytes.saturating_sub(freed);
            }
        }
        st.removed_legacy_macos.push(run_id.to_string());
        st.eviction_log.push(format!("legacy_macos:{run_id}"));
        Ok(freed)
    }

    fn list_mac_sandbox_run_dirs(&self) -> io::Result<Vec<MacSandboxRunDirEntry>> {
        Ok(self.state.lock().unwrap().mac_sandbox_dirs.clone())
    }

    fn remove_mac_sandbox_run_dir(&self, name: &str) -> io::Result<u64> {
        let mut st = self.state.lock().unwrap();
        let mut freed = 0;
        st.mac_sandbox_dirs.retain(|e| {
            if e.name == name {
                freed = e.allocated_bytes;
                false
            } else {
                true
            }
        });
        st.removed_mac_sandbox.push(name.to_string());
        st.eviction_log.push(format!("mac_sandbox:{name}"));
        Ok(freed)
    }

    fn list_desktop_playground_dirs(&self) -> io::Result<Vec<DesktopPlaygroundDirEntry>> {
        Ok(self.state.lock().unwrap().desktop_playground_dirs.clone())
    }

    fn remove_desktop_playground_dir(&self, name: &str) -> io::Result<u64> {
        let mut st = self.state.lock().unwrap();
        let mut freed = 0;
        st.desktop_playground_dirs.retain(|e| {
            if e.name == name {
                freed = e.allocated_bytes;
                false
            } else {
                true
            }
        });
        st.eviction_log.push(format!("desktop_playground:{name}"));
        Ok(freed)
    }

    fn reap_stale_spares(&self, _grace: Duration) -> io::Result<(u64, usize)> {
        let mut st = self.state.lock().unwrap();
        st.reap_spares_calls += 1;
        Ok(st.stale_spares_result)
    }

    fn storage_breakdown(&self, runs_budget_bytes: u64) -> RunnerStorageReport {
        RunnerStorageReport {
            runs_budget_bytes,
            ..Default::default()
        }
    }

    fn prune_storage(&self, target: &str) -> io::Result<StoragePruneResult> {
        Ok(StoragePruneResult {
            target: target.to_string(),
            freed_bytes: 0,
            removed_items: 0,
        })
    }
}

async fn insert_run(
    env: &crate::engine::test_support::Env,
    purpose: &str,
    state: &str,
    workspace_volume: Option<&str>,
    ended_at: Option<chrono::DateTime<Utc>>,
) -> Uuid {
    let agent = env.assistant().await;
    let run = create_run(
        &env.pool,
        &CreateRunParams {
            workspace_id: env.ws,
            agent_id: agent.id,
            mode: "managed".into(),
            state: state.into(),
            resolved_spec: json!({}),
            definition_version_id: None,
            harness: "claude-code".into(),
            model: "test".into(),
            purpose: purpose.into(),
        },
    )
    .await
    .expect("create run")
    .expect("run row");
    sqlx::query(
        "UPDATE runs SET state = $2, workspace_volume = $3, ended_at = $4, updated_at = coalesce($4, now()) WHERE id = $1",
    )
    .bind(run.id)
    .bind(state)
    .bind(workspace_volume)
    .bind(ended_at)
    .execute(&env.pool)
    .await
    .expect("update run");
    run.id
}

#[tokio::test]
async fn orphan_run_dirs_reap_missing_rows_only_respecting_grace_and_active() {
    let Some(mut env) = setup().await else { return };
    let storage = Arc::new(MockStorageBackend::default());

    let now = SystemTime::now();
    let old = now - Duration::from_secs(3600);
    let fresh = now - Duration::from_secs(30);

    let missing_old = Uuid::new_v4();
    let missing_fresh = Uuid::new_v4();
    let terminal_null_vol = insert_run(&env, "workflow", "completed", None, Some(Utc::now())).await;
    let active_run = insert_run(&env, "chat", "running", Some("ws"), None).await;
    let live_waiting = insert_run(&env, "chat", "waiting", Some("ws"), None).await;

    {
        let mut st = storage.state.lock().unwrap();
        st.stale_spares_result = (4096, 1);
        st.run_dirs = vec![
            RunDirEntry {
                name: missing_old.to_string(),
                path: PathBuf::from("/tmp/missing-old"),
                modified: old,
                allocated_bytes: 1000,
                apparent_bytes: 1000,
                active: false,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
            RunDirEntry {
                name: missing_fresh.to_string(),
                path: PathBuf::from("/tmp/missing-fresh"),
                modified: fresh,
                allocated_bytes: 1000,
                apparent_bytes: 1000,
                active: false,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
            RunDirEntry {
                name: terminal_null_vol.to_string(),
                path: PathBuf::from("/tmp/terminal-null"),
                modified: fresh,
                allocated_bytes: 2000,
                apparent_bytes: 2000,
                active: false,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
            RunDirEntry {
                name: active_run.to_string(),
                path: PathBuf::from("/tmp/active"),
                modified: old,
                allocated_bytes: 5000,
                apparent_bytes: 5000,
                active: true,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
            RunDirEntry {
                name: live_waiting.to_string(),
                path: PathBuf::from("/tmp/live-waiting"),
                modified: old,
                allocated_bytes: 3000,
                apparent_bytes: 3000,
                active: false,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
        ];
    }

    Arc::get_mut(&mut env.runner).unwrap().caps.storage = Some(Arc::clone(&storage) as _);
    env.runner
        .sweep_orphan_run_dirs_with_grace(&env.ctx, Duration::from_secs(15 * 60))
        .await;

    {
        let st = storage.state.lock().unwrap();
        assert!(st.removed_orphans.contains(&missing_old.to_string()));
        // Node Link runs never set `workspace_volume`: a run Postgres still
        // knows is left to the checkpointing sweeps, never reaped here.
        assert!(
            !st.removed_orphans.contains(&terminal_null_vol.to_string()),
            "a known run's workspace must not be reaped without a checkpoint"
        );
        assert!(
            !st.removed_orphans.contains(&missing_fresh.to_string()),
            "fresh unknown dir must respect grace window"
        );
        assert!(
            !st.removed_orphans.contains(&active_run.to_string()),
            "active run dir must never be reaped"
        );
        assert!(
            !st.removed_orphans.contains(&live_waiting.to_string()),
            "waiting run with workspace_volume must not be reaped as orphan"
        );
        assert_eq!(st.reap_spares_calls, 1);
    }
    env.finish().await;
}

#[tokio::test]
async fn failed_non_chat_runs_expire_after_ttl_and_stuck_checkpoints_abandon() {
    let Some(env) = setup().await else { return };
    let now = Utc::now();
    let recent_failed = insert_run(
        &env,
        "workflow",
        "failed",
        Some("ws-recent"),
        Some(now - chrono::Duration::hours(12)),
    )
    .await;
    let old_failed = insert_run(
        &env,
        "workflow",
        "failed",
        Some("ws-old"),
        Some(now - chrono::Duration::hours(80)),
    )
    .await;
    let stuck_ckpt = insert_run(
        &env,
        "workflow",
        "completed",
        Some("ws-stuck"),
        Some(now - chrono::Duration::hours(30)),
    )
    .await;
    sqlx::query("UPDATE runs SET checkpoint_error = $2 WHERE id = $1")
        .bind(stuck_ckpt)
        .bind("checkpoint too large: 500 MB")
        .execute(&env.pool)
        .await
        .expect("set checkpoint_error");
    sqlx::query(
        "INSERT INTO run_events (run_id, type, payload, at) VALUES ($1, 'lifecycle', $2, $3)",
    )
    .bind(stuck_ckpt)
    .bind(json!({"state": "checkpoint_failed", "reason": "checkpoint too large: 500 MB"}))
    .bind(now - chrono::Duration::hours(26))
    .execute(&env.pool)
    .await
    .expect("insert checkpoint_failed event");

    let rows = qr::ended_runs_with_workspace_policy(
        &env.pool,
        &[],
        Some(now - chrono::Duration::hours(72)),
        Some(now - chrono::Duration::hours(24)),
    )
    .await
    .expect("query ended runs with policy");

    assert!(
        !rows.iter().any(|r| r.id == recent_failed),
        "failed run within 72h TTL should stay on disk"
    );
    assert!(
        rows.iter()
            .any(|r| r.id == old_failed && !r.checkpoint_abandoned),
        "failed run past 72h TTL should become eligible for cleanup"
    );
    assert!(
        rows.iter()
            .any(|r| r.id == stuck_ckpt && r.checkpoint_abandoned),
        "stuck checkpoint past 24h retry cap should be flagged checkpoint_abandoned"
    );

    env.finish().await;
}

#[tokio::test]
async fn disk_budget_evicts_in_priority_order_without_touching_active_runs() {
    let Some(mut env) = setup().await else { return };
    let storage = Arc::new(MockStorageBackend::default());

    let now = SystemTime::now();
    let active_run = insert_run(&env, "chat", "running", Some("ws"), None).await;
    let idle_chat_old = insert_run(
        &env,
        "chat",
        "waiting",
        Some("ws"),
        Some(Utc::now() - chrono::Duration::hours(3)),
    )
    .await;
    let failed_old = insert_run(
        &env,
        "workflow",
        "failed",
        Some("ws"),
        Some(Utc::now() - chrono::Duration::hours(2)),
    )
    .await;
    // Create fake backend workspaces so `has_workspace` / `remove_workspace` work.
    for id in [idle_chat_old, failed_old] {
        env.runner
            .backend
            .ensure_workspace(&env.ctx.cancel, &id.to_string())
            .await
            .expect("ensure ws");
    }

    {
        let mut st = storage.state.lock().unwrap();
        // Total runs/ allocated = 500 (active) + 400 (idle_chat_old incl 150 macos) + 300 (failed_old) = 1200.
        // Budget = 550 -> must evict:
        //   1) legacy macos on idle_chat_old (-150 => 1050)
        //   2) idle mac-sandbox staging dir (-100 => 950)
        //   3) idle_chat_old workspace (-400 => 550, now <= budget, stops before failed_old!)
        st.run_dirs = vec![
            RunDirEntry {
                name: active_run.to_string(),
                path: PathBuf::from("/tmp/active"),
                modified: now - Duration::from_secs(7200),
                allocated_bytes: 500,
                apparent_bytes: 500,
                active: true,
                has_legacy_macos_dir: true,
                macos_allocated_bytes: 200,
            },
            RunDirEntry {
                name: idle_chat_old.to_string(),
                path: PathBuf::from("/tmp/chat-old"),
                modified: now - Duration::from_secs(3600),
                allocated_bytes: 400,
                apparent_bytes: 400,
                active: false,
                has_legacy_macos_dir: true,
                macos_allocated_bytes: 150,
            },
            RunDirEntry {
                name: failed_old.to_string(),
                path: PathBuf::from("/tmp/failed-old"),
                modified: now - Duration::from_secs(1800),
                allocated_bytes: 300,
                apparent_bytes: 300,
                active: false,
                has_legacy_macos_dir: false,
                macos_allocated_bytes: 0,
            },
        ];
        st.mac_sandbox_dirs = vec![MacSandboxRunDirEntry {
            name: "sb-idle".to_string(),
            path: PathBuf::from("/tmp/mac-sandbox/runs/sb-idle"),
            modified: now - Duration::from_secs(2000),
            allocated_bytes: 100,
            active: false,
        }];
    }

    {
        let r = Arc::get_mut(&mut env.runner).unwrap();
        r.cfg.max_runs_disk_bytes = Some(550);
        r.caps.storage = Some(Arc::clone(&storage) as _);
    }

    env.runner.enforce_runs_disk_budget(&env.ctx).await;

    {
        let st = storage.state.lock().unwrap();
        assert_eq!(
            st.eviction_log,
            vec![
                format!("legacy_macos:{idle_chat_old}"),
                "mac_sandbox:sb-idle".to_string(),
            ],
            "priority 1 (legacy macOS) must run before priority 2 (mac-sandbox)"
        );
    }

    // Priority 3: idle_chat_old workspace was removed and its segment marked completed.
    assert!(
        !env.runner
            .backend
            .has_workspace(&env.ctx.cancel, &idle_chat_old.to_string())
            .await
            .unwrap()
    );
    let chat_state: String = sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
        .bind(idle_chat_old)
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(chat_state, "completed");

    // Budget was satisfied after priority 3, so failed_old was spared!
    assert!(
        env.runner
            .backend
            .has_workspace(&env.ctx.cancel, &failed_old.to_string())
            .await
            .unwrap()
    );

    env.finish().await;
}

// Node Link microVM runs never set `runs.workspace_volume`, so the budget
// sweeper must evict by what's on disk, and older terminal rows without a
// run directory must not crowd the real candidates out.
#[tokio::test]
async fn disk_budget_evicts_node_link_chat_without_workspace_volume() {
    let Some(mut env) = setup().await else { return };
    let storage = Arc::new(MockStorageBackend::default());

    // Older idle chats whose run directories are already gone.
    for hours in [10, 9, 8] {
        insert_run(
            &env,
            "chat",
            "waiting",
            None,
            Some(Utc::now() - chrono::Duration::hours(hours)),
        )
        .await;
    }
    let idle_chat = insert_run(
        &env,
        "chat",
        "waiting",
        None,
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .await;
    env.runner
        .backend
        .ensure_workspace(&env.ctx.cancel, &idle_chat.to_string())
        .await
        .expect("ensure ws");
    storage.state.lock().unwrap().run_dirs = vec![RunDirEntry {
        name: idle_chat.to_string(),
        path: PathBuf::from("/tmp/node-link-chat"),
        modified: SystemTime::now() - Duration::from_secs(3600),
        allocated_bytes: 400,
        apparent_bytes: 400,
        active: false,
        has_legacy_macos_dir: false,
        macos_allocated_bytes: 0,
    }];
    {
        let r = Arc::get_mut(&mut env.runner).unwrap();
        r.cfg.max_runs_disk_bytes = Some(100);
        r.caps.storage = Some(Arc::clone(&storage) as _);
    }

    env.runner.enforce_runs_disk_budget(&env.ctx).await;

    assert!(
        !env.runner
            .backend
            .has_workspace(&env.ctx.cancel, &idle_chat.to_string())
            .await
            .unwrap(),
        "idle chat workspace with NULL workspace_volume must be evicted"
    );
    let state: String = sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
        .bind(idle_chat)
        .fetch_one(&env.pool)
        .await
        .unwrap();
    assert_eq!(state, "completed");

    env.finish().await;
}

#[tokio::test]
async fn disk_budget_counts_and_evicts_idle_desktop_playground_overlays() {
    let Some(mut env) = setup().await else { return };
    let storage = Arc::new(MockStorageBackend::default());
    let now = SystemTime::now();
    {
        let mut st = storage.state.lock().unwrap();
        st.desktop_playground_dirs = vec![
            DesktopPlaygroundDirEntry {
                name: "pg-active".into(),
                path: PathBuf::from("/tmp/desktop-playgrounds/pg-active"),
                modified: now - Duration::from_secs(7200),
                allocated_bytes: 300,
                active: true,
            },
            DesktopPlaygroundDirEntry {
                name: "pg-idle-old".into(),
                path: PathBuf::from("/tmp/desktop-playgrounds/pg-idle-old"),
                modified: now - Duration::from_secs(3600),
                allocated_bytes: 400,
                active: false,
            },
        ];
    }
    {
        let r = Arc::get_mut(&mut env.runner).unwrap();
        r.cfg.max_runs_disk_bytes = Some(400);
        r.caps.storage = Some(Arc::clone(&storage) as _);
    }

    env.runner.enforce_runs_disk_budget(&env.ctx).await;

    {
        let st = storage.state.lock().unwrap();
        assert_eq!(st.eviction_log, vec!["desktop_playground:pg-idle-old"]);
        assert_eq!(st.desktop_playground_dirs.len(), 1);
        assert_eq!(st.desktop_playground_dirs[0].name, "pg-active");
    }

    env.finish().await;
}

// With storage to list, the workspace sweep only considers runs whose
// directory is on this host (Node Link runs never set `workspace_volume`, so
// older ended runs would otherwise crowd the query), cleans them through the
// checkpoint, and leaves a workspace a checkpoint kept alone until the next
// turn instead of logging `workspace_kept` every minute.
#[tokio::test]
async fn workspace_sweep_cleans_what_is_on_disk_and_skips_kept_workspaces() {
    let Some(mut env) = setup().await else { return };
    let storage = Arc::new(MockStorageBackend::default());

    // Older ended chats whose run directories are already gone.
    for hours in [10, 9, 8] {
        insert_run(
            &env,
            "chat",
            "completed",
            None,
            Some(Utc::now() - chrono::Duration::hours(hours)),
        )
        .await;
    }
    let done = insert_run(
        &env,
        "chat",
        "completed",
        None,
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .await;
    let kept = insert_run(
        &env,
        "chat",
        "completed",
        None,
        Some(Utc::now() - chrono::Duration::hours(1)),
    )
    .await;
    sqlx::query("INSERT INTO run_events (run_id, type, payload) VALUES ($1, 'lifecycle', $2)")
        .bind(kept)
        .bind(json!({"state": "workspace_kept", "files": ["notes.txt"]}))
        .execute(&env.pool)
        .await
        .expect("insert workspace_kept event");
    let mut dirs = Vec::new();
    for id in [done, kept] {
        env.runner
            .backend
            .ensure_workspace(&env.ctx.cancel, &id.to_string())
            .await
            .expect("ensure ws");
        dirs.push(RunDirEntry {
            name: id.to_string(),
            path: PathBuf::from(format!("/tmp/{id}")),
            modified: SystemTime::now() - Duration::from_secs(3600),
            allocated_bytes: 400,
            apparent_bytes: 400,
            active: false,
            has_legacy_macos_dir: false,
            macos_allocated_bytes: 0,
        });
    }
    storage.state.lock().unwrap().run_dirs = dirs;
    Arc::get_mut(&mut env.runner).unwrap().caps.storage = Some(Arc::clone(&storage) as _);

    env.runner.sweep_workspaces(&env.ctx).await;

    let has = |id: Uuid| {
        let runner = Arc::clone(&env.runner);
        let cancel = env.ctx.cancel.clone();
        async move {
            runner
                .backend
                .has_workspace(&cancel, &id.to_string())
                .await
                .unwrap()
        }
    };
    assert!(
        !has(done).await,
        "an ended run's workspace on disk is cleaned"
    );
    assert!(
        has(kept).await,
        "a kept workspace stays until the next turn"
    );
    assert!(
        env.runner.other_backend.lock().unwrap().is_empty(),
        "runs without a directory here are never even considered"
    );

    env.finish().await;
}

// A control `Runner` over a host node's workspaces (no storage to list) finds
// ended runs by the directories on disk, checkpoints each and removes it, and
// leaves live runs and directories Postgres doesn't know alone.
#[tokio::test]
async fn host_workspace_sweep_removes_only_ended_runs_on_disk() {
    use crate::engine::host_backend::HostWorkspaces;

    let Some(mut env) = setup().await else { return };
    let host = tempfile::tempdir().expect("host dir");
    let backend = Arc::new(HostWorkspaces::new(host.path()));
    {
        let r = Arc::get_mut(&mut env.runner).expect("sole runner handle");
        r.backend = Arc::clone(&backend) as _;
        assert!(r.caps.storage.is_none());
    }

    let ended = Some(Utc::now() - chrono::Duration::hours(1));
    let done = insert_run(&env, "chat", "completed", None, ended).await;
    let waiting = insert_run(&env, "chat", "waiting", None, None).await;
    let running = insert_run(&env, "chat", "completed", None, ended).await;
    sqlx::query("INSERT INTO run_turns (id, run_id, seq, trigger, input_message, status) VALUES ($1, $2, 1, 'start', '', 'running')")
        .bind(Uuid::new_v4())
        .bind(running)
        .execute(&env.pool)
        .await
        .expect("insert running turn");
    // `git_done` is a real host chat: its workspace root is a checkout of a
    // local origin, all of it pushed.
    let (git_done, _, _) = host_chat_checkout(&env, &backend, true).await;
    let git_ws = PathBuf::from(backend.workspace_dir(&git_done.to_string()));
    git(&git_ws, &["fetch", "-q"]);
    let orphan = Uuid::new_v4();

    let ids = [done, waiting, running, orphan];
    for id in ids {
        backend
            .ensure_workspace(&env.ctx.cancel, &id.to_string())
            .await
            .expect("ensure ws");
    }
    // The node's per-run agent cache goes with the workspace.
    let cache = host.path().join("cache/runs").join(done.to_string());
    std::fs::create_dir_all(&cache).unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    let has = |id: Uuid| backend.workspace_dir(&id.to_string());
    assert!(
        !PathBuf::from(has(done)).exists(),
        "an ended run is removed"
    );
    assert!(!cache.exists(), "and its agent cache");
    assert!(
        !PathBuf::from(has(git_done)).exists(),
        "an ended run with a pushed checkout is checkpointed and removed"
    );
    assert!(PathBuf::from(has(waiting)).exists(), "a waiting chat stays");
    assert!(
        PathBuf::from(has(running)).exists(),
        "a run with a running turn stays"
    );
    assert!(
        PathBuf::from(has(orphan)).exists(),
        "a directory with no run row isn't this sweep's to remove"
    );

    env.finish().await;
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=T", "-c", "user.email=t@x"])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A host chat that ended an hour ago, as the app records it: one
/// `chat_repositories` row with `directory = '.'` whose origin is a new local
/// bare repository, and a workspace root that is a checkout of it with `main`
/// pushed. `repo_write` sets whether its frozen spec allows `repo:write`.
/// Returns the run, the chat and the origin.
async fn host_chat_checkout(
    env: &crate::engine::test_support::Env,
    backend: &crate::engine::host_backend::HostWorkspaces,
    repo_write: bool,
) -> (Uuid, Uuid, PathBuf) {
    use crate::runs::chat::{ChatInput, ChatMessageInput};

    let input = ChatInput {
        title: "Host".into(),
        message: Some(ChatMessageInput::with_body("hello".into())),
        ..Default::default()
    };
    let chat = env.runs.start_chat(env.ws, env.me, input).await.unwrap();
    let run_id = chat.current_run_id.unwrap();
    let mut spec =
        sqlx::query_scalar::<_, serde_json::Value>("SELECT resolved_spec FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&env.pool)
            .await
            .unwrap();
    // A new chat's spec may already grant repo:write: set it either way.
    let scopes = spec["scopes"].as_array_mut().expect("the spec's scopes");
    let mut grant = scopes[0].clone();
    scopes.retain(|g| g["scope"] != "repo:write");
    if repo_write {
        grant["scope"] = "repo:write".into();
        grant["mode"] = "allowed".into();
        scopes.push(grant);
    }
    sqlx::query(
        "UPDATE runs SET resolved_spec = $2, state = 'completed', ended_at = now() - interval '1 hour', updated_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(run_id)
    .bind(&spec)
    .execute(&env.pool)
    .await
    .unwrap();

    let origin = env.dir.path().join(format!("origin-{run_id}.git"));
    git(
        env.dir.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    backend
        .ensure_workspace(&env.ctx.cancel, &run_id.to_string())
        .await
        .expect("ensure ws");
    let ws = PathBuf::from(backend.workspace_dir(&run_id.to_string()));
    git(&ws, &["init", "-q"]);
    // Like a prepared checkout (`prepare.rs` writes the author into it): the
    // sweep's checkpoint commit must not depend on the machine's git identity.
    git(&ws, &["config", "user.name", "T"]);
    git(&ws, &["config", "user.email", "t@x"]);
    git(&ws, &["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(ws.join("base.txt"), "base\n").unwrap();
    git(&ws, &["add", "base.txt"]);
    git(&ws, &["commit", "-q", "-m", "base"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    git(&ws, &["fetch", "-q"]);
    crate::store::repositories::attach_chat_repository(
        &env.pool,
        chat.id,
        origin.to_str().unwrap(),
        ".",
    )
    .await
    .expect("attach repository");
    (run_id, chat.id, origin)
}

/// Adds a committed-but-unpushed commit and an uncommitted file to a host
/// chat's checkout.
fn leave_unsaved_work(ws: &std::path::Path) {
    std::fs::write(ws.join("unpushed.txt"), "unpushed\n").unwrap();
    git(ws, &["add", "unpushed.txt"]);
    git(ws, &["commit", "-q", "-m", "unpushed"]);
    std::fs::write(ws.join("dirty.txt"), "dirty\n").unwrap();
}

async fn host_env() -> Option<(
    crate::engine::test_support::Env,
    Arc<crate::engine::host_backend::HostWorkspaces>,
)> {
    let mut env = setup().await?;
    let backend = Arc::new(crate::engine::host_backend::HostWorkspaces::new(
        env.dir.path().join("host-node"),
    ));
    Arc::get_mut(&mut env.runner)
        .expect("sole runner handle")
        .backend = Arc::clone(&backend) as _;
    Some((env, backend))
}

// A host chat's unpushed commits and uncommitted files are saved to a
// checkpoint ref on its origin before the workspace is deleted.
#[tokio::test]
async fn host_sweep_checkpoints_unsaved_root_checkout_before_removing() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(!ws.exists(), "a saved workspace is removed");
    let branch: Option<String> =
        sqlx::query_scalar("SELECT checkpoint_branch FROM runs WHERE id = $1")
            .bind(run)
            .fetch_one(&env.pool)
            .await
            .unwrap();
    let branch = branch.expect("the run records its checkpoint");
    assert!(branch.starts_with("refs/vesper/checkpoints/"), "{branch}");
    let files = git(&origin, &["ls-tree", "-r", "--name-only", &branch]);
    let files: Vec<&str> = files.lines().collect();
    for f in ["base.txt", "unpushed.txt", "dirty.txt"] {
        assert!(
            files.contains(&f),
            "{f} missing from the checkpoint: {files:?}"
        );
    }
    env.finish().await;
}

// If the checkpoint can't be pushed, the work is only on disk: keep it.
#[tokio::test]
async fn host_sweep_keeps_workspace_when_origin_is_unreachable() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);
    std::fs::remove_dir_all(&origin).unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("unpushed.txt").exists() && ws.join("dirty.txt").exists());
    let branch: Option<String> =
        sqlx::query_scalar("SELECT checkpoint_branch FROM runs WHERE id = $1")
            .bind(run)
            .fetch_one(&env.pool)
            .await
            .unwrap();
    assert!(branch.is_none());
    env.finish().await;
}

// With no repo:write there is nowhere to push: the checkout stays and the
// timeline says which directory holds it.
#[tokio::test]
async fn host_sweep_keeps_root_checkout_without_repo_write() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, false).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("unpushed.txt").exists() && ws.join("dirty.txt").exists());
    let kept = crate::store::runs::list_run_events(&env.pool, run, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.payload["state"] == "workspace_kept")
        .collect::<Vec<_>>();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].payload["files"], json!(["."]));
    let refs = git(&origin, &["for-each-ref", "refs/vesper"]);
    assert!(refs.trim().is_empty(), "nothing is pushed: {refs}");
    env.finish().await;
}

async fn kept_events(env: &crate::engine::test_support::Env, run: Uuid) -> Vec<serde_json::Value> {
    crate::store::runs::list_run_events(&env.pool, run, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.payload["state"] == "workspace_kept")
        .map(|ev| ev.payload)
        .collect()
}

/// Files in the origin's checkpoint ref for `run`.
async fn checkpoint_files(
    env: &crate::engine::test_support::Env,
    origin: &std::path::Path,
    run: Uuid,
) -> Vec<String> {
    let branch: Option<String> =
        sqlx::query_scalar("SELECT checkpoint_branch FROM runs WHERE id = $1")
            .bind(run)
            .fetch_one(&env.pool)
            .await
            .unwrap();
    let branch = branch.expect("the run records its checkpoint");
    git(origin, &["ls-tree", "-r", "--name-only", &branch])
        .lines()
        .map(str::to_owned)
        .collect()
}

async fn mark_checkpointed(env: &crate::engine::test_support::Env, run: Uuid) {
    sqlx::query(
        "UPDATE runs SET checkpoint_at = now(), checkpoint_branch = 'refs/vesper/checkpoints/earlier' WHERE id = $1",
    )
    .bind(run)
    .execute(&env.pool)
    .await
    .unwrap();
}

// An earlier per-turn checkpoint doesn't prove the latest work is saved.
#[tokio::test]
async fn host_sweep_checkpoints_again_despite_an_earlier_checkpoint() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);
    mark_checkpointed(&env, run).await;

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(!ws.exists(), "a saved workspace is removed");
    let files = checkpoint_files(&env, &origin, run).await;
    for f in ["unpushed.txt", "dirty.txt"] {
        assert!(files.iter().any(|x| x == f), "{f} missing: {files:?}");
    }
    env.finish().await;
}

#[tokio::test]
async fn host_sweep_keeps_work_despite_an_earlier_checkpoint_without_repo_write() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, _) = host_chat_checkout(&env, &backend, false).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);
    mark_checkpointed(&env, run).await;

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("dirty.txt").exists());
    assert_eq!(kept_events(&env, run).await.len(), 1);
    env.finish().await;
}

// Even once the retry cap says to abandon a failing checkpoint, the only copy
// of the work stays, and stays untouched by later sweeps.
#[tokio::test]
async fn host_sweep_never_abandons_a_failing_checkpoint() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);
    std::fs::remove_dir_all(&origin).unwrap();
    let long_ago = Utc::now() - chrono::Duration::days(30);
    sqlx::query("UPDATE runs SET checkpoint_error = 'push failed' WHERE id = $1")
        .bind(run)
        .execute(&env.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET started_at = $2 - interval '1 day' WHERE run_id = $1")
        .bind(run)
        .bind(long_ago)
        .execute(&env.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO run_events (run_id, type, payload, at) VALUES ($1, 'lifecycle', $2, $3)",
    )
    .bind(run)
    .bind(json!({"state": "checkpoint_failed", "reason": "push failed"}))
    .bind(long_ago)
    .execute(&env.pool)
    .await
    .unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;
    assert!(ws.join("unpushed.txt").exists() && ws.join("dirty.txt").exists());
    let kept = kept_events(&env, run).await;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0]["reason"].is_string(), "{kept:?}");

    env.runner.sweep_ended_workspaces(&env.ctx).await;
    assert!(ws.join("dirty.txt").exists());
    assert_eq!(kept_events(&env, run).await.len(), 1);
    env.finish().await;
}

// Without repo:write, a checkout with nothing unsaved is removed; one with a
// commit on another local branch that no remote has is kept.
#[tokio::test]
async fn host_sweep_without_repo_write_removes_only_saved_checkouts() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (clean, _, _) = host_chat_checkout(&env, &backend, false).await;
    let clean_ws = PathBuf::from(backend.workspace_dir(&clean.to_string()));
    let (side, _, _) = host_chat_checkout(&env, &backend, false).await;
    let side_ws = PathBuf::from(backend.workspace_dir(&side.to_string()));
    git(&side_ws, &["checkout", "-q", "-b", "side"]);
    std::fs::write(side_ws.join("side.txt"), "side\n").unwrap();
    git(&side_ws, &["add", "side.txt"]);
    git(&side_ws, &["commit", "-q", "-m", "side"]);
    git(&side_ws, &["checkout", "-q", "main"]);

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(!clean_ws.exists(), "a clean read-only checkout is removed");
    assert!(side_ws.exists(), "an unpushed side branch is kept");
    assert_eq!(kept_events(&env, side).await.len(), 1);
    env.finish().await;
}

// A stash is never pushed by a checkpoint: keep the checkout after the push.
#[tokio::test]
async fn host_sweep_keeps_a_stash_after_the_checkpoint_push() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, origin) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    std::fs::write(ws.join("base.txt"), "changed\n").unwrap();
    git(&ws, &["stash", "-q"]);
    std::fs::write(ws.join("dirty.txt"), "dirty\n").unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.exists(), "the stash only lives here");
    // The push happened (the run only records it once nothing is kept).
    let refs = git(
        &origin,
        &["for-each-ref", "--format=%(refname)", "refs/vesper"],
    );
    let r = refs.lines().next().expect("a checkpoint ref was pushed");
    let files = git(&origin, &["ls-tree", "-r", "--name-only", r]);
    assert!(files.lines().any(|f| f == "dirty.txt"), "{files}");
    assert_eq!(kept_events(&env, run).await.len(), 1);
    env.finish().await;
}

// The host node only runs chats; any other run's workspace is not swept away.
#[tokio::test]
async fn host_sweep_keeps_a_non_chat_runs_workspace() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let run = insert_run(&env, "workflow", "completed", None, Some(Utc::now())).await;
    backend
        .ensure_workspace(&env.ctx.cancel, &run.to_string())
        .await
        .unwrap();
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    std::fs::write(ws.join("work.txt"), "work\n").unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("work.txt").exists());
    assert_eq!(kept_events(&env, run).await.len(), 1);
    env.finish().await;
}

// A sweep cut short (the app quitting) or a database it can't read is not
// proof the work is safe: nothing on the person's machine is removed.
#[tokio::test]
async fn host_sweep_removes_nothing_once_cancelled() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, _) = host_chat_checkout(&env, &backend, true).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);
    let cancelled = Ctx::new(tokio_util::sync::CancellationToken::new());
    cancelled.cancel.cancel();

    env.runner.sweep_ended_workspaces(&cancelled).await;
    env.runner.cleanup_with_policy(&cancelled, run, false).await;
    env.runner.cleanup_with_policy(&cancelled, run, true).await;
    assert!(ws.join("unpushed.txt").exists() && ws.join("dirty.txt").exists());
    assert!(env.runner.checkpoint(&cancelled, run).await.is_err());
    env.finish().await;
}

// A checkout at the workspace root that no repository row names (an agent's
// own `git init` with a remote) is checked for unsaved work too.
#[tokio::test]
async fn host_sweep_keeps_an_unlisted_root_checkout_with_unsaved_work() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, chat, _) = host_chat_checkout(&env, &backend, true).await;
    sqlx::query("DELETE FROM chat_repositories WHERE chat_id = $1")
        .bind(chat)
        .execute(&env.pool)
        .await
        .unwrap();
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    leave_unsaved_work(&ws);

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("unpushed.txt").exists());
    let kept = kept_events(&env, run).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["files"], json!(["."]));
    env.finish().await;
}

// The person's gitconfig can't hide an untracked file from the check.
#[tokio::test]
async fn host_sweep_sees_untracked_files_the_gitconfig_hides() {
    let Some((env, backend)) = host_env().await else {
        return;
    };
    let (run, _, _) = host_chat_checkout(&env, &backend, false).await;
    let ws = PathBuf::from(backend.workspace_dir(&run.to_string()));
    git(&ws, &["config", "status.showUntrackedFiles", "no"]);
    std::fs::write(ws.join("new.txt"), "new\n").unwrap();

    env.runner.sweep_ended_workspaces(&env.ctx).await;

    assert!(ws.join("new.txt").exists());
    assert_eq!(kept_events(&env, run).await.len(), 1);
    env.finish().await;
}
