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
use crate::engine::storage::{
    MacSandboxRunDirEntry, RunDirEntry, RunnerStorageBackend, RunnerStorageReport,
    StoragePruneResult,
};
use crate::engine::test_support::setup;
use crate::store::runs::{CreateRunParams, create_run};

#[derive(Default)]
struct MockStorageState {
    run_dirs: Vec<RunDirEntry>,
    mac_sandbox_dirs: Vec<MacSandboxRunDirEntry>,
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
