//! Behaviour tests for `vm_deps.rs`.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use vesper_core::error::AppError;

use super::*;
use crate::engine::microvm_vmdeps::{
    BatchPrewarmBackend, CacheLruBackend, ProgressError, RunDependencyBackend,
};
use crate::engine::sandbox_shared::{ProxyBackend, StopFn as BackendStop, TurnDocker};
use crate::engine::test_support::setup;
use crate::microvm::cache::{
    CacheBucketStats, CacheStats, DEFAULT_NIX_CACHE_MAX_AGE, DEFAULT_NIX_CACHE_MAX_BYTES,
};
use crate::microvm::driver::BoxFuture as DriverFuture;
use crate::personas::store::{CreatePersonaParams, create_persona};
use crate::store::chat::{CreateChatSessionParams, create_chat_session};
use crate::store::chat_spaces::{CreateChatSpaceParams, create_chat_space};
use crate::store::runs::{CreateRunParams, create_run};
use crate::store::vm_deps::{
    CreateVmDependencyRequestParams, create_runner_cache_job, create_vm_dependency_request,
    get_vm_dependency_request, get_workspace_vm_deps_config, list_chat_vm_grants,
    list_recent_runner_cache_jobs, set_workspace_vm_deps_config,
};
use crate::vmdeps::{
    CAP_DOCKER, CAP_MAC, CAP_MODE_ALLOW, CAP_MODE_ASK, CAP_MODE_OFF, CAP_UNFREE, ChannelResolver,
    DEFAULT_NIXPKGS_REV, KIND_CAPABILITY, KIND_NIX_PACKAGES, LEGACY_INVALID_NIXPKGS_REV,
    NIX_POLICY_ASK, PackageProgress, PersonaConfig, RequestProgress, SCOPE_CHAT, SCOPE_ONCE,
    STATE_APPROVED, STATE_INSTALLED, SpaceConfig, parse_workspace_config,
};

#[derive(Clone, Debug)]
struct StubInstallCall {
    packages: Vec<String>,
    allow_unfree: bool,
}

#[derive(Default)]
struct StubDepState {
    installed_calls: Vec<StubInstallCall>,
    live_packages: Vec<String>,
    prewarmed: Vec<String>,
    batched_prewarms: Vec<Vec<String>>,
    pruned: Vec<String>,
    lru_prune_calls: usize,
    lru_prune_kinds: Vec<String>,
    lru_max_age: Duration,
    lru_max_bytes: u64,
    docker_proxies: Vec<String>,
    nixpkgs_rev: String,
    stats: CacheStats,
}

#[derive(Default)]
struct StubDepBackend {
    state: Mutex<StubDepState>,
    active_cache_jobs: AtomicI32,
    max_cache_jobs: AtomicI32,
}

impl StubDepBackend {
    fn with_stats(stats: CacheStats) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StubDepState {
                stats,
                ..Default::default()
            }),
            ..Default::default()
        })
    }

    fn record_concurrency(&self) -> impl Drop + '_ {
        let cur = self.active_cache_jobs.fetch_add(1, Ordering::SeqCst) + 1;
        loop {
            let prev = self.max_cache_jobs.load(Ordering::SeqCst);
            if cur <= prev
                || self
                    .max_cache_jobs
                    .compare_exchange(prev, cur, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                break;
            }
        }
        struct Guard<'a>(&'a AtomicI32);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        Guard(&self.active_cache_jobs)
    }
}

impl RunDependencyBackend for StubDepBackend {
    fn install_nix_packages<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
        _flake_ref: &'a str,
        pkgs: &'a [String],
        allow_unfree: bool,
    ) -> DriverFuture<'a, Result<RequestProgress, ProgressError<RequestProgress>>> {
        Box::pin(async move {
            self.state
                .lock()
                .unwrap()
                .installed_calls
                .push(StubInstallCall {
                    packages: pkgs.to_vec(),
                    allow_unfree,
                });
            let packages = pkgs
                .iter()
                .map(|p| PackageProgress {
                    name: p.clone(),
                    status: "installed".into(),
                    cache_state: "hit".into(),
                    ..Default::default()
                })
                .collect();
            Ok(RequestProgress {
                packages,
                duration_ms: 42,
                message: "Installed from stub cache".into(),
                ..Default::default()
            })
        })
    }

    fn list_run_nix_packages<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _run_id: &'a str,
    ) -> DriverFuture<'a, io::Result<Vec<String>>> {
        let pkgs = self.state.lock().unwrap().live_packages.clone();
        Box::pin(async move { Ok(pkgs) })
    }

    fn prewarm_nix_package<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _flake_ref: &'a str,
        pkg: &'a str,
    ) -> DriverFuture<'a, Result<PackageProgress, ProgressError<PackageProgress>>> {
        Box::pin(async move {
            let _g = self.record_concurrency();
            {
                let mut s = self.state.lock().unwrap();
                s.prewarmed.push(pkg.to_owned());
                s.stats.nix_closures += 1;
            }
            Ok(PackageProgress {
                name: pkg.to_owned(),
                status: "installed".into(),
                cache_state: "miss".into(),
                ..Default::default()
            })
        })
    }

    fn cache_stats(&self) -> CacheStats {
        self.state.lock().unwrap().stats.clone()
    }

    fn prune_cache(&self, kind: &str) -> io::Result<(i64, usize)> {
        self.state.lock().unwrap().pruned.push(kind.to_owned());
        Ok((4096, 3))
    }

    fn set_nixpkgs_rev(&self, rev: &str) {
        self.state.lock().unwrap().nixpkgs_rev = rev.to_owned();
    }
}

impl BatchPrewarmBackend for StubDepBackend {
    fn prewarm_nix_packages<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _flake_ref: &'a str,
        pkgs: &'a [String],
    ) -> DriverFuture<'a, Result<RequestProgress, ProgressError<RequestProgress>>> {
        Box::pin(async move {
            let _g = self.record_concurrency();
            {
                let mut s = self.state.lock().unwrap();
                s.batched_prewarms.push(pkgs.to_vec());
                s.stats.nix_closures += pkgs.len();
            }
            let packages = pkgs
                .iter()
                .map(|p| PackageProgress {
                    name: p.clone(),
                    status: "installed".into(),
                    cache_state: "miss".into(),
                    ..Default::default()
                })
                .collect();
            Ok(RequestProgress {
                packages,
                message: "batched prewarm".into(),
                ..Default::default()
            })
        })
    }
}

impl CacheLruBackend for StubDepBackend {
    fn prune_cache_lru(
        &self,
        kind: &str,
        max_age: Duration,
        max_bytes: u64,
    ) -> io::Result<(i64, usize)> {
        let mut s = self.state.lock().unwrap();
        s.lru_prune_kinds.push(kind.to_owned());
        if kind == CACHE_KIND_NIX {
            s.lru_prune_calls += 1;
            s.lru_max_age = max_age;
            s.lru_max_bytes = max_bytes;
        }
        Ok((1024, 2))
    }
}

impl ProxyBackend for StubDepBackend {
    fn start_docker_proxy<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        run_id: &'a str,
        _ws_id: &'a str,
        _key: &'a str,
    ) -> DriverFuture<'a, io::Result<TurnDocker>> {
        Box::pin(async move {
            self.state
                .lock()
                .unwrap()
                .docker_proxies
                .push(run_id.to_owned());
            let stop: BackendStop = Arc::new(|| Box::pin(async {}));
            let mut env = HashMap::new();
            env.insert("DOCKER_HOST".into(), "tcp://127.0.0.1:2375".into());
            Ok(TurnDocker {
                env,
                network: String::new(),
                stop,
            })
        })
    }
}

struct StubResolverState {
    calls: usize,
    channel: String,
    rev: String,
    err: Option<String>,
}

struct StubChannelResolver(Mutex<StubResolverState>);

impl StubChannelResolver {
    fn failing(msg: &str) -> Arc<Self> {
        Arc::new(Self(Mutex::new(StubResolverState {
            calls: 0,
            channel: String::new(),
            rev: String::new(),
            err: Some(msg.to_owned()),
        })))
    }
}

impl ChannelResolver for StubChannelResolver {
    fn resolve_channel<'a>(
        &'a self,
        channel: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<String, AppError>> + Send + 'a>> {
        Box::pin(async move {
            let mut s = self.0.lock().unwrap();
            s.calls += 1;
            s.channel = channel.to_owned();
            if let Some(err) = &s.err {
                return Err(AppError::Internal(io::Error::other(err.clone()).into()));
            }
            Ok(s.rev.clone())
        })
    }
}

#[tokio::test]
async fn vm_deps_tick_installs_approved_packages_and_capability() {
    let Some(mut e) = setup().await else { return };
    let assistant = e.assistant().await;
    let persona_cfg = serde_json::to_value(PersonaConfig {
        nix_policy: NIX_POLICY_ASK.into(),
        docker: CAP_MODE_ASK.into(),
        unfree: CAP_MODE_ALLOW.into(),
        mac: CAP_MODE_OFF.into(),
        ..Default::default()
    })
    .unwrap();
    let persona = create_persona(
        &e.pool,
        &CreatePersonaParams {
            workspace_id: e.ws,
            user_id: e.me,
            name: "Rusty".into(),
            tone: "concise".into(),
            color: "#5b8def".into(),
            custom_instructions: String::new(),
            is_default: false,
            can_code: true,
            can_generate_images: false,
            repos: Vec::new(),
            can_create_personas: false,
            can_create_svgs: false,
            can_create_workflows: false,
            can_create_connectors: false,
            default_harness: String::new(),
            default_model: String::new(),
            default_effort: String::new(),
            suggest_followups: None,
            pr_gates: None,
            code_mode: None,
            vm_deps: Some(persona_cfg),
        },
    )
    .await
    .unwrap();
    let chat = create_chat_session(
        &e.pool,
        &CreateChatSessionParams {
            workspace_id: e.ws,
            title: "VM Deps Runner Test".into(),
            created_by: e.me,
            agent_id: assistant.id,
            harness: "claude-code".into(),
            model: "test".into(),
            effort: String::new(),
            auto_model: false,
            persona_id: Some(persona.id),
            hidden: false,
            space_id: None,
            temporary: false,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_row = create_run(
        &e.pool,
        &CreateRunParams {
            workspace_id: e.ws,
            agent_id: assistant.id,
            mode: "managed".into(),
            state: "running".into(),
            resolved_spec: json!({}),
            definition_version_id: None,
            harness: "claude-code".into(),
            model: "test".into(),
            purpose: PURPOSE_CHAT.into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_id = run_row.id;

    let stub = StubDepBackend::with_stats(CacheStats {
        total_bytes: 1024,
        nix_closures: 2,
        buckets: vec![CacheBucketStats {
            kind: "nix".into(),
            bytes: 1024,
            hits: 4,
            misses: 1,
            ..Default::default()
        }],
        ..Default::default()
    });
    {
        let r = Arc::get_mut(&mut e.runner).unwrap();
        r.caps.run_deps = Some(stub.clone());
        r.caps.docker_proxy = Some(stub.clone());
    }
    e.runner.heartbeat(&e.ctx).await;

    let pkg_req = create_vm_dependency_request(
        &e.pool,
        &CreateVmDependencyRequestParams {
            workspace_id: e.ws,
            user_id: e.me,
            chat_id: chat.id,
            run_id: Some(run_id),
            persona_id: Some(persona.id),
            kind: KIND_NIX_PACKAGES.into(),
            packages: vec!["rustc".into(), "cargo".into()],
            flake_ref: format!("github:NixOS/nixpkgs/{DEFAULT_NIXPKGS_REV}"),
            reason: "Run cargo test".into(),
            state: STATE_APPROVED.into(),
            decision_scope: SCOPE_ONCE.into(),
            progress: Some(json!({})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let cap_req = create_vm_dependency_request(
        &e.pool,
        &CreateVmDependencyRequestParams {
            workspace_id: e.ws,
            user_id: e.me,
            chat_id: chat.id,
            run_id: Some(run_id),
            persona_id: Some(persona.id),
            kind: KIND_CAPABILITY.into(),
            capability: CAP_DOCKER.into(),
            reason: "Run Testcontainers".into(),
            state: STATE_APPROVED.into(),
            decision_scope: SCOPE_CHAT.into(),
            progress: Some(json!({})),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    e.runner.tick_vm_dependencies(&e.ctx).await;
    e.runner.wg.wait().await;

    let got_pkg = get_vm_dependency_request(&e.pool, pkg_req.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got_pkg.state, STATE_INSTALLED);
    {
        let s = stub.state.lock().unwrap();
        assert_eq!(s.installed_calls.len(), 1);
        assert_eq!(s.installed_calls[0].packages, vec!["rustc", "cargo"]);
        assert!(s.installed_calls[0].allow_unfree);
        assert_eq!(s.docker_proxies, vec![run_id.to_string()]);
    }

    let got_cap = get_vm_dependency_request(&e.pool, cap_req.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got_cap.state, STATE_INSTALLED);

    let grants = list_chat_vm_grants(&e.pool, chat.id).await.unwrap();
    let seen: HashSet<String> = grants
        .iter()
        .map(|g| format!("{}:{}", g.kind, g.value))
        .collect();
    for want in [
        "nix_package:rustc",
        "nix_package:cargo",
        "capability:vm:docker",
    ] {
        assert!(seen.contains(want), "missing grant {want} in {grants:?}");
    }

    sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
        .bind(run_id)
        .bind(chat.id)
        .execute(&e.pool)
        .await
        .unwrap();

    let resolved = e.runner.resolve_chat_vm_deps(&e.ctx, &run_row).await;
    assert!(resolved.has_capability(CAP_DOCKER));
    assert!(resolved.has_capability(CAP_UNFREE));
    assert!(!resolved.has_capability(CAP_MAC));

    e.finish().await;
}

#[tokio::test]
async fn vm_deps_tick_runs_cache_jobs_and_updates_heartbeat() {
    let Some(mut e) = setup().await else { return };
    let stub = StubDepBackend::with_stats(CacheStats {
        total_bytes: 2048,
        nix_closures: 1,
        buckets: vec![CacheBucketStats {
            kind: "nix".into(),
            bytes: 2048,
            hits: 2,
            misses: 1,
            ..Default::default()
        }],
        ..Default::default()
    });
    {
        let r = Arc::get_mut(&mut e.runner).unwrap();
        r.caps.run_deps = Some(stub.clone());
    }
    e.runner.heartbeat(&e.ctx).await;

    let prewarm_job = create_runner_cache_job(
        &e.pool,
        e.ws,
        "prewarm_package",
        "ffmpeg",
        &format!("github:NixOS/nixpkgs/{DEFAULT_NIXPKGS_REV}"),
    )
    .await
    .unwrap();
    let prune_job = create_runner_cache_job(&e.pool, e.ws, "prune_cache", "nix", "")
        .await
        .unwrap();

    e.runner.tick_runner_cache_jobs(&e.ctx).await;
    e.runner.wg.wait().await;

    {
        let s = stub.state.lock().unwrap();
        assert_eq!(s.prewarmed, vec!["ffmpeg"]);
        assert_eq!(s.pruned, vec!["nix"]);
    }

    let jobs = list_recent_runner_cache_jobs(&e.pool, e.ws).await.unwrap();
    let statuses: HashMap<Uuid, String> = jobs.into_iter().map(|j| (j.id, j.status)).collect();
    assert_eq!(
        statuses.get(&prewarm_job.id).map(String::as_str),
        Some("completed")
    );
    assert_eq!(
        statuses.get(&prune_job.id).map(String::as_str),
        Some("completed")
    );

    let raw_stats: serde_json::Value =
        sqlx::query_scalar("SELECT cache_stats FROM runners WHERE id = $1")
            .bind(&e.runner.cfg.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    let got: CacheStats = serde_json::from_value(raw_stats).unwrap();
    assert_eq!(got.nix_closures, 2);
    assert_eq!(got.total_bytes, 2048);
    assert!(stub.max_cache_jobs.load(Ordering::SeqCst) <= 1);

    e.finish().await;
}

#[tokio::test]
async fn nixpkgs_auto_refresh_bootstrap_cadence_and_batched_toolbox_prewarm() {
    let Some(mut e) = setup().await else { return };

    let legacy_cfg = json!({
        "nixpkgs_channel": "nixos-25.05",
        "nixpkgs_rev": LEGACY_INVALID_NIXPKGS_REV,
        "approved_toolbox": ["jq", "rustc"]
    });
    set_workspace_vm_deps_config(&e.pool, e.ws, &legacy_cfg)
        .await
        .unwrap();

    const REV1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const REV2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let clock = Arc::new(Mutex::new(
        Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap(),
    ));
    let stub = Arc::new(StubDepBackend::default());
    let resolver = StubChannelResolver::failing("offline");

    {
        let r = Arc::get_mut(&mut e.runner).unwrap();
        r.caps.run_deps = Some(stub.clone());
        r.caps.batch_prewarm = Some(stub.clone());
        r.nixpkgs_resolver = Some(resolver.clone());
        let c = Arc::clone(&clock);
        r.nixpkgs_now = Some(Arc::new(move || *c.lock().unwrap()));
    }

    // 1. Startup hydration self-heals to the compiled-in real fallback before network.
    e.runner.sync_nixpkgs_rev_from_db(&e.ctx).await;
    assert_eq!(stub.state.lock().unwrap().nixpkgs_rev, DEFAULT_NIXPKGS_REV);

    // 2. Offline bootstrap keeps fallback and leaves pinned_at None for retry.
    e.runner.refresh_nixpkgs_pins(&e.ctx).await;
    {
        let rs = resolver.0.lock().unwrap();
        assert_eq!(rs.calls, 1);
        assert_eq!(rs.channel, "nixos-unstable");
    }
    assert_eq!(stub.state.lock().unwrap().nixpkgs_rev, DEFAULT_NIXPKGS_REV);

    // 3. Online bootstrap resolves rev1, persists previous rev, updates backend, queues batched prewarm.
    {
        let mut rs = resolver.0.lock().unwrap();
        rs.err = None;
        rs.rev = REV1.into();
    }
    e.runner.refresh_nixpkgs_pins(&e.ctx).await;
    assert_eq!(stub.state.lock().unwrap().nixpkgs_rev, REV1);
    let raw_cfg = get_workspace_vm_deps_config(&e.pool, e.ws)
        .await
        .unwrap()
        .unwrap();
    let parsed = parse_workspace_config(&serde_json::to_vec(&raw_cfg).unwrap());
    assert_eq!(parsed.nixpkgs_rev, REV1);
    assert_eq!(parsed.previous_nixpkgs_rev, DEFAULT_NIXPKGS_REV);
    assert!(parsed.pinned_at.is_some());

    e.runner.tick_runner_cache_jobs(&e.ctx).await;
    e.runner.wg.wait().await;
    assert_eq!(
        stub.state.lock().unwrap().batched_prewarms,
        vec![vec!["jq".to_string(), "rustc".to_string()]]
    );

    // 4. Before 14 days elapse, sweep must not hit Hydra again.
    *clock.lock().unwrap() += chrono::Duration::days(10);
    resolver.0.lock().unwrap().rev = REV2.into();
    e.runner.refresh_nixpkgs_pins(&e.ctx).await;
    assert_eq!(resolver.0.lock().unwrap().calls, 2);

    // 5. After 14 days elapse, sweep advances to rev2 and saves rev1 for rollback.
    *clock.lock().unwrap() += chrono::Duration::days(4);
    e.runner.refresh_nixpkgs_pins(&e.ctx).await;
    assert_eq!(resolver.0.lock().unwrap().calls, 3);
    assert_eq!(stub.state.lock().unwrap().nixpkgs_rev, REV2);
    let raw_cfg = get_workspace_vm_deps_config(&e.pool, e.ws)
        .await
        .unwrap()
        .unwrap();
    let mut parsed = parse_workspace_config(&serde_json::to_vec(&raw_cfg).unwrap());
    assert_eq!(parsed.nixpkgs_rev, REV2);
    assert_eq!(parsed.previous_nixpkgs_rev, REV1);

    // 6. Disabling auto_update stops future sweeps even after 30 days.
    parsed.auto_update = false;
    set_workspace_vm_deps_config(&e.pool, e.ws, &serde_json::to_value(&parsed).unwrap())
        .await
        .unwrap();
    *clock.lock().unwrap() += chrono::Duration::days(30);
    e.runner.refresh_nixpkgs_pins(&e.ctx).await;
    assert_eq!(resolver.0.lock().unwrap().calls, 3);

    e.finish().await;
}

#[tokio::test]
async fn nix_cache_lru_sweep_throttled_hourly() {
    let Some(mut e) = setup().await else { return };
    let clock: Arc<Mutex<DateTime<Utc>>> = Arc::new(Mutex::new(
        Utc.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap(),
    ));
    let stub = Arc::new(StubDepBackend::default());
    {
        let r = Arc::get_mut(&mut e.runner).unwrap();
        r.caps.cache_lru = Some(stub.clone());
        let c = Arc::clone(&clock);
        r.nixpkgs_now = Some(Arc::new(move || *c.lock().unwrap()));
    }

    e.runner.prune_nix_cache_lru(&e.ctx).await;
    {
        let s = stub.state.lock().unwrap();
        assert_eq!(s.lru_prune_calls, 1);
        assert_eq!(s.lru_prune_kinds, vec!["nix", "crates", "build", "git"]);
        assert_eq!(s.lru_max_age, DEFAULT_NIX_CACHE_MAX_AGE);
        assert_eq!(s.lru_max_bytes, DEFAULT_NIX_CACHE_MAX_BYTES);
    }

    // Calling again 20 minutes later is throttled.
    *clock.lock().unwrap() += chrono::Duration::minutes(20);
    e.runner.prune_nix_cache_lru(&e.ctx).await;
    assert_eq!(stub.state.lock().unwrap().lru_prune_calls, 1);
    assert_eq!(stub.state.lock().unwrap().lru_prune_kinds.len(), 4);

    // Calling after 1 hour runs again.
    *clock.lock().unwrap() += chrono::Duration::minutes(45);
    e.runner.prune_nix_cache_lru(&e.ctx).await;
    assert_eq!(stub.state.lock().unwrap().lru_prune_calls, 2);
    assert_eq!(stub.state.lock().unwrap().lru_prune_kinds.len(), 8);

    e.finish().await;
}

#[tokio::test]
async fn chat_test_environment_script_includes_space_packages_without_repo() {
    let Some(e) = setup().await else { return };
    let ag = e.assistant().await;
    let space_cfg = serde_json::to_value(SpaceConfig {
        nix_packages: vec!["cargo".into(), "rustc".into()],
    })
    .unwrap();
    let space = create_chat_space(
        &e.pool,
        &CreateChatSpaceParams {
            workspace_id: e.ws,
            user_id: e.me,
            name: "Rust Space".into(),
            description: String::new(),
            color: "blue".into(),
            instructions: String::new(),
            persona_id: None,
            connector_ids: Vec::new(),
            space_memory: true,
            vm_deps: Some(space_cfg),
            pr_gates: None,
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_row = create_run(
        &e.pool,
        &CreateRunParams {
            workspace_id: e.ws,
            agent_id: ag.id,
            mode: "managed".into(),
            state: "running".into(),
            resolved_spec: json!({}),
            definition_version_id: None,
            harness: "local".into(),
            model: "test".into(),
            purpose: PURPOSE_CHAT.into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let chat = create_chat_session(
        &e.pool,
        &CreateChatSessionParams {
            workspace_id: e.ws,
            title: "No Repo Space Chat".into(),
            created_by: e.me,
            agent_id: ag.id,
            harness: "local".into(),
            model: "test".into(),
            effort: String::new(),
            auto_model: false,
            persona_id: None,
            hidden: false,
            space_id: Some(space.id),
            temporary: false,
        },
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
        .bind(run_row.id)
        .bind(chat.id)
        .execute(&e.pool)
        .await
        .unwrap();

    let c = e.runner.load(run_row.id).await.unwrap();
    let script = e
        .runner
        .chat_test_environment_script(&e.ctx, &c)
        .await
        .unwrap();
    assert!(
        script.contains("nixpkgs#cargo") && script.contains("nixpkgs#rustc"),
        "expected space packages in script, got:\n{script}"
    );

    e.finish().await;
}

#[tokio::test]
async fn ensure_chat_nix_packages_reconciles_missing_live_profile_packages() {
    let Some(mut e) = setup().await else { return };
    let stub = Arc::new(StubDepBackend::default());
    Arc::get_mut(&mut e.runner).unwrap().caps.run_deps = Some(stub.clone());

    let ag = e.assistant().await;
    let space = create_chat_space(
        &e.pool,
        &CreateChatSpaceParams {
            workspace_id: e.ws,
            user_id: e.me,
            name: "Reconcile Space".into(),
            description: String::new(),
            color: "blue".into(),
            instructions: String::new(),
            persona_id: None,
            connector_ids: vec![],
            space_memory: true,
            vm_deps: Some(json!({ "nix_packages": ["cargo", "rustc"] })),
            pr_gates: None,
            default_backend: None,
            host_node_id: None,
            host_locked: None,
            host_approval_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_row = create_run(
        &e.pool,
        &CreateRunParams {
            workspace_id: e.ws,
            agent_id: ag.id,
            mode: "managed".into(),
            state: "running".into(),
            resolved_spec: json!({}),
            definition_version_id: None,
            harness: "local".into(),
            model: "test".into(),
            purpose: PURPOSE_CHAT.into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let chat = create_chat_session(
        &e.pool,
        &CreateChatSessionParams {
            workspace_id: e.ws,
            title: "Reconcile Chat".into(),
            created_by: e.me,
            agent_id: ag.id,
            harness: "local".into(),
            model: "test".into(),
            effort: String::new(),
            auto_model: false,
            persona_id: None,
            hidden: false,
            space_id: Some(space.id),
            temporary: false,
        },
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
        .bind(run_row.id)
        .bind(chat.id)
        .execute(&e.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO chat_vm_grants (chat_id, kind, value, scope) VALUES ($1, 'nix_package', 'fd', 'toolbox')",
    )
    .bind(chat.id)
    .execute(&e.pool)
    .await
    .unwrap();

    // Live VM profile currently has only rustc (e.g. after a rolled-back setup):
    // reconciliation installs Space package cargo first, then granted fd.
    stub.state.lock().unwrap().live_packages = vec!["nixpkgs#rustc".into()];
    let vm_deps = e.runner.resolve_chat_vm_deps(&e.ctx, &run_row).await;
    e.runner
        .ensure_chat_nix_packages(&e.ctx, &run_row, &vm_deps)
        .await;
    {
        let st = stub.state.lock().unwrap();
        assert_eq!(st.installed_calls.len(), 1);
        assert_eq!(st.installed_calls[0].packages, vec!["cargo", "fd"]);
    }

    // Once all 3 packages are present in the live manifest (under pinned or
    // unpinned flake URLs), reconciliation is a no-op.
    {
        let mut st = stub.state.lock().unwrap();
        st.installed_calls.clear();
        st.live_packages = vec![
            "github:NixOS/nixpkgs/c555305#cargo".into(),
            "nixpkgs#rustc".into(),
            "nixpkgs#fd".into(),
        ];
    }
    e.runner
        .ensure_chat_nix_packages(&e.ctx, &run_row, &vm_deps)
        .await;
    assert!(
        stub.state.lock().unwrap().installed_calls.is_empty(),
        "reconciliation must be a no-op when live manifest already contains all packages"
    );

    e.finish().await;
}
