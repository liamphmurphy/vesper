//! Nix dependencies and VM capabilities of microVM workspaces, the host cache
//! jobs and the workspace nixpkgs pin. Port of
//! `server/internal/runner/vm_deps.go`.
//!
//! Go asserts `RunDependencyBackend`, `BatchPrewarmBackend`,
//! `CacheLRUBackend` and `ProxyBackend` on `Runner.Backend`; here they are
//! [`BackendCaps`](super::runner_lifecycle::BackendCaps)'s `run_deps`,
//! `batch_prewarm`, `cache_lru` and `docker_proxy`. Go's nil `Pool` checks
//! have no Rust equivalent. The methods that start background work take
//! `self: &Arc<Self>` (Go's `r.wg.Add` + `go`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::execution::{Ctx, cancellable, control, db};
use super::process::CONTROL_TIMEOUT;
use super::runner_lifecycle::{Runner, short_id};
use crate::microvm::cache::{
    CACHE_KIND_CRATES, CACHE_KIND_GIT, CACHE_KIND_NIX, DEFAULT_BUILD_CACHE_MAX_AGE,
    DEFAULT_BUILD_CACHE_MAX_BYTES, DEFAULT_BUILD_CACHE_PER_REPO_MAX_BYTES,
    DEFAULT_CRATES_CACHE_MAX_BYTES, DEFAULT_GIT_CACHE_MAX_AGE, DEFAULT_GIT_CACHE_MAX_BYTES,
    DEFAULT_NIX_CACHE_MAX_AGE, DEFAULT_NIX_CACHE_MAX_BYTES,
};
use crate::personas::store::get_persona;
use crate::runs::PURPOSE_CHAT;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::coordinator::sync_coordinator_child_state;
use crate::store::chat as qc;
use crate::store::chat_spaces::get_chat_space_by_id;
use crate::store::models::{Run, VmDependencyRequest};
use crate::store::vm_deps::{self as qv, RunnerCacheJob};
use crate::vmdeps::{
    self, PackageProgress, PersonaConfig, RequestProgress, SpaceConfig, WorkspaceConfig,
};

/// How long one Hydra channel lookup may take.
const NIXPKGS_RESOLVE_TIMEOUT: Duration = Duration::from_secs(20);
/// How often the host Nix cache is swept.
const NIX_CACHE_LRU_INTERVAL: Duration = Duration::from_secs(3600);

/// A run's VM dependency settings: the workspace's, and for a chat its
/// speaking persona's, its space's and its grants (Go `resolvedChatVMDeps`).
#[derive(Clone, Debug)]
pub struct ResolvedChatVmDeps {
    pub workspace: WorkspaceConfig,
    pub persona: PersonaConfig,
    pub space: SpaceConfig,
    pub has_chat: bool,
    pub chat_id: Uuid,
    /// `capability:<name>` or `nix_package:<attr>`.
    pub grants: HashSet<String>,
}

impl ResolvedChatVmDeps {
    /// Whether the run may use `cap_name` (`vm:docker`, `vm:unfree`,
    /// `vm:mac`).
    pub fn has_capability(&self, cap_name: &str) -> bool {
        if !self.has_chat {
            // Non-chat runs (tickets/workflows) keep full runner defaults.
            return cap_name != vmdeps::CAP_UNFREE;
        }
        if self.grants.contains(&format!("capability:{cap_name}")) {
            return true;
        }
        self.persona.capability_mode_for(cap_name) == vmdeps::CAP_MODE_ALLOW
    }

    /// Ordered, deduplicated nixpkgs attribute names expected in the chat's
    /// live `/home/node/.nix-profile`: Space packages first, then persona
    /// preinstalled packages, then chat-level `nix_package` grants (sorted for
    /// determinism). Returns empty when Nix is disabled for the persona.
    pub fn expected_nix_packages(&self) -> Vec<String> {
        if !self.has_chat || self.persona.nix_policy == vmdeps::NIX_POLICY_DISABLED {
            return Vec::new();
        }
        let mut granted: Vec<&str> = self
            .grants
            .iter()
            .filter_map(|g| g.strip_prefix("nix_package:"))
            .collect();
        granted.sort_unstable();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for pkg in self
            .space
            .nix_packages
            .iter()
            .map(String::as_str)
            .chain(
                self.persona
                    .preinstalled_packages
                    .iter()
                    .map(String::as_str),
            )
            .chain(granted)
        {
            let attr = nix_attr_name(pkg);
            if !attr.is_empty() && seen.insert(attr.to_owned()) {
                out.push(attr.to_owned());
            }
        }
        out
    }
}

/// Extracts the bare nixpkgs attribute name from either `pkg` or `flake#pkg`.
fn nix_attr_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .rsplit_once('#')
        .map_or(trimmed, |(_, attr)| attr.trim())
}

/// Returns the packages in `expected` (preserving priority order) that are not
/// yet present in `installed_manifest` (which contains flake installables such
/// as `nixpkgs#cargo` or `github:NixOS/nixpkgs/<rev>#cargo`).
pub fn missing_nix_packages(expected: &[String], installed_manifest: &[String]) -> Vec<String> {
    let installed: HashSet<&str> = installed_manifest
        .iter()
        .map(|s| nix_attr_name(s))
        .filter(|s| !s.is_empty())
        .collect();
    let mut seen = HashSet::new();
    let mut missing = Vec::new();
    for pkg in expected {
        let attr = nix_attr_name(pkg);
        if !attr.is_empty() && !installed.contains(attr) && seen.insert(attr.to_owned()) {
            missing.push(attr.to_owned());
        }
    }
    missing
}

/// Bytes of a JSONB value for `vmdeps`' parsers, which take raw JSON.
fn raw(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

/// Milliseconds since `since`.
fn ms(since: Instant) -> i64 {
    i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX)
}

/// The non-empty, trimmed parts of a comma-separated prewarm target (Go
/// `splitPrewarmTargets`).
pub fn split_prewarm_targets(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A JSON value for a stored result; `{}` when it can't be encoded.
fn to_json<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or_else(|_| json!({}))
}

/// Loads a run's VM dependency settings straight from the database: the
/// workspace's, and for a chat run its persona's, space's and grants. Query
/// failures leave the defaults in place.
pub async fn load_chat_vm_deps(pool: &sqlx::PgPool, run: &Run) -> ResolvedChatVmDeps {
    let mut out = ResolvedChatVmDeps {
        workspace: vmdeps::default_workspace_config(),
        persona: vmdeps::default_persona_config(true),
        space: vmdeps::default_space_config(),
        has_chat: false,
        chat_id: Uuid::nil(),
        grants: HashSet::new(),
    };
    if let Ok(Some(cfg)) = qv::get_workspace_vm_deps_config(pool, run.workspace_id).await {
        out.workspace = vmdeps::parse_workspace_config(&raw(&cfg));
    }
    if run.purpose != PURPOSE_CHAT {
        return out;
    }
    let Ok(Some(chat)) = qc::chat_session_for_run(pool, Some(run.id)).await else {
        return out;
    };
    out.has_chat = true;
    out.chat_id = chat.id;
    if let Some(speaker) = chat_speaker_id(&chat)
        && let Ok(Some(p)) = get_persona(pool, speaker, chat.workspace_id, chat.created_by).await
    {
        out.persona = vmdeps::parse_persona_config(&raw(&p.vm_deps), p.can_code);
    }
    if let Some(space_id) = chat.space_id
        && let Ok(Some(sp)) = get_chat_space_by_id(pool, space_id).await
    {
        out.space = vmdeps::parse_space_config(&raw(&sp.vm_deps));
    }
    if let Ok(rows) = qv::list_chat_vm_grants(pool, chat.id).await {
        out.grants = rows
            .into_iter()
            .map(|g| format!("{}:{}", g.kind, g.value))
            .collect();
    }
    out
}

impl Runner {
    /// Loads a run's VM dependency settings (Go `resolveChatVMDeps`, which
    /// takes the run context but reads only its run). Like Go's, it pushes
    /// the workspace's nixpkgs pin to the backend as a side effect.
    pub async fn resolve_chat_vm_deps(&self, ctx: &Ctx, run: &Run) -> ResolvedChatVmDeps {
        let out = tokio::select! {
            out = load_chat_vm_deps(&self.pool, run) => out,
            () = ctx.cancel.cancelled() => ResolvedChatVmDeps {
                workspace: vmdeps::default_workspace_config(),
                persona: vmdeps::default_persona_config(true),
                space: vmdeps::default_space_config(),
                has_chat: false,
                chat_id: Uuid::nil(),
                grants: HashSet::new(),
            },
        };
        if let Some(d) = &self.caps.run_deps {
            d.set_nixpkgs_rev(&out.workspace.nixpkgs_rev);
        }
        out
    }

    /// Reconciles the run VM's live `/home/node/.nix-profile` against the
    /// chat's Space packages, persona preinstalled packages, and granted Nix
    /// packages. Fast no-op when every expected package is already present in
    /// `/home/node/.nix-profile/manifest.json`; heals empty/rolled-back
    /// profiles or newly added Space packages before a turn or Tier 2 PR gate
    /// runs.
    pub async fn ensure_chat_nix_packages(
        &self,
        ctx: &Ctx,
        run: &Run,
        vm_deps: &ResolvedChatVmDeps,
    ) {
        let Some(d) = &self.caps.run_deps else {
            return;
        };
        let expected = vm_deps.expected_nix_packages();
        if expected.is_empty() {
            return;
        }
        let run_id = run.id.to_string();
        let installed = match d.list_run_nix_packages(&ctx.cancel, &run_id).await {
            Ok(pkgs) => pkgs,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::debug!(run = %run.id, %err, "list run nix packages before reconcile");
                }
                Vec::new()
            }
        };
        let missing = missing_nix_packages(&expected, &installed);
        if missing.is_empty() {
            return;
        }
        let flake_ref = vm_deps.workspace.flake_ref();
        let allow_unfree = vm_deps.has_capability(vmdeps::CAP_UNFREE);
        tracing::info!(
            run = %run.id,
            count = missing.len(),
            packages = ?missing,
            "reconciling missing Nix packages into live microVM profile"
        );
        for chunk in missing.chunks(vmdeps::MAX_REQUEST_PACKAGES) {
            if let Err(err) = d
                .install_nix_packages(&ctx.cancel, &run_id, &flake_ref, chunk, allow_unfree)
                .await
            {
                if ctx.is_cancelled() {
                    return;
                }
                tracing::warn!(
                    run = %run.id,
                    packages = ?chunk,
                    err = %err.error,
                    "reconcile missing Nix packages chunk; retrying individually"
                );
                if chunk.len() > 1 {
                    for pkg in chunk {
                        if ctx.is_cancelled() {
                            return;
                        }
                        if let Err(per_err) = d
                            .install_nix_packages(
                                &ctx.cancel,
                                &run_id,
                                &flake_ref,
                                std::slice::from_ref(pkg),
                                allow_unfree,
                            )
                            .await
                            && !ctx.is_cancelled()
                        {
                            tracing::warn!(
                                run = %run.id,
                                pkg = %pkg,
                                err = %per_err.error,
                                "reconcile missing Nix package"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Claims approved `vm_dependency_requests` and materializes Nix packages
    /// (or activates runtime capabilities) in the run's live microVM.
    pub async fn tick_vm_dependencies(self: &Arc<Self>, ctx: &Ctx) {
        loop {
            let req = match control(ctx, qv::claim_approved_vm_dependency_request(&self.pool)).await
            {
                Ok(Some(req)) => req,
                Ok(None) => return,
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(%err, "claim vm dependency request");
                    }
                    return;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.execute_vm_dependency_request(&ctx, req).await;
                r.wg.done();
            });
        }
    }

    /// Records a request's end state and refreshes its chat's coordinator
    /// state.
    async fn finish_vm_dependency_request(
        &self,
        ctx: &Ctx,
        req: &VmDependencyRequest,
        state: &str,
        prog: &RequestProgress,
    ) {
        let fctx = ctx.without_cancel();
        if let Err(err) = control(
            &fctx,
            qv::finish_vm_dependency_request(&self.pool, req.id, state, &to_json(prog)),
        )
        .await
        {
            tracing::warn!(id = %req.id, state, %err, "finish vm dependency request");
        }
        if !req.chat_id.is_nil() {
            let _ = tokio::time::timeout(CONTROL_TIMEOUT, async {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                sync_coordinator_child_state(&mut conn, req.chat_id).await
            })
            .await;
        }
    }

    async fn execute_vm_dependency_request(&self, ctx: &Ctx, req: VmDependencyRequest) {
        let started = Instant::now();
        match req.kind.as_str() {
            vmdeps::KIND_CAPABILITY => {
                if let Err(err) = cancellable(ctx, async {
                    qv::upsert_chat_vm_grant(
                        &self.pool,
                        req.chat_id,
                        "capability",
                        &req.capability,
                        &req.decision_scope,
                    )
                    .await
                    .map_err(db)
                })
                .await
                {
                    let prog = RequestProgress {
                        duration_ms: ms(started),
                        error: format!("record capability grant: {err}"),
                        ..Default::default()
                    };
                    self.finish_vm_dependency_request(ctx, &req, vmdeps::STATE_FAILED, &prog)
                        .await;
                    return;
                }
                let mut msg = format!("Enabled {} for this chat", req.capability);
                if req.capability == vmdeps::CAP_DOCKER
                    && let Some(run_id) = req.run_id
                    && let Some(pb) = &self.caps.docker_proxy
                {
                    let run_id = run_id.to_string();
                    let key = format!("cap-{}", short_id(req.id));
                    // As in Go, the proxy outlives this request: it serves the
                    // run until the run's VM goes.
                    if let Ok(td) = pb
                        .start_docker_proxy(&ctx.cancel, &run_id, &run_id, &key)
                        .await
                        && let Some(host) = td.env.get("DOCKER_HOST").filter(|h| !h.is_empty())
                    {
                        msg = format!("Enabled sandboxed Docker ({host})");
                    }
                }
                let prog = RequestProgress {
                    duration_ms: ms(started),
                    message: msg,
                    ..Default::default()
                };
                self.finish_vm_dependency_request(ctx, &req, vmdeps::STATE_INSTALLED, &prog)
                    .await;
            }
            vmdeps::KIND_NIX_PACKAGES => {
                let init = RequestProgress {
                    packages: req
                        .packages
                        .iter()
                        .map(|p| PackageProgress {
                            name: p.clone(),
                            status: "syncing".into(),
                            ..Default::default()
                        })
                        .collect(),
                    message: "Materializing via host Nix cache…".into(),
                    ..Default::default()
                };
                if let Err(err) = cancellable(ctx, async {
                    qv::update_vm_dependency_request_progress(&self.pool, req.id, &to_json(&init))
                        .await
                        .map_err(db)
                })
                .await
                {
                    tracing::warn!(id = %req.id, %err, "update vm dependency progress");
                }

                let mut allow_unfree = match cancellable(ctx, async {
                    qv::has_chat_vm_grant(&self.pool, req.chat_id, "capability", vmdeps::CAP_UNFREE)
                        .await
                        .map_err(db)
                })
                .await
                {
                    Ok(b) => b,
                    Err(err) => {
                        tracing::warn!(chat = %req.chat_id, %err, "check vm:unfree chat grant");
                        false
                    }
                };
                if !allow_unfree
                    && let Some(persona_id) = req.persona_id
                    && let Ok(Some(p)) = cancellable(ctx, async {
                        get_persona(&self.pool, persona_id, req.workspace_id, req.user_id)
                            .await
                            .map_err(db)
                    })
                    .await
                {
                    allow_unfree = vmdeps::parse_persona_config(&raw(&p.vm_deps), p.can_code)
                        .unfree
                        == vmdeps::CAP_MODE_ALLOW;
                }

                let prog = match (&self.caps.run_deps, req.run_id) {
                    (Some(d), Some(run_id)) => {
                        let run_key = run_id.to_string();
                        let installed = d
                            .list_run_nix_packages(&ctx.cancel, &run_key)
                            .await
                            .unwrap_or_default();
                        let missing = missing_nix_packages(&req.packages, &installed);
                        if missing.is_empty() {
                            Ok(RequestProgress {
                                packages: req
                                    .packages
                                    .iter()
                                    .map(|p| PackageProgress {
                                        name: p.clone(),
                                        status: "installed".into(),
                                        cache_state: "hit".into(),
                                        ..Default::default()
                                    })
                                    .collect(),
                                duration_ms: ms(started),
                                message: format!(
                                    "{} package(s) already present in /home/node/.nix-profile",
                                    req.packages.len()
                                ),
                                ..Default::default()
                            })
                        } else {
                            d.install_nix_packages(
                                &ctx.cancel,
                                &run_key,
                                &req.flake_ref,
                                &missing,
                                allow_unfree,
                            )
                            .await
                        }
                    }
                    // Non-isolating backends (e.g., the fake backend in tests)
                    // record the approved packages cleanly without booting a
                    // microVM.
                    _ => Ok(RequestProgress {
                        packages: req
                            .packages
                            .iter()
                            .map(|p| PackageProgress {
                                name: p.clone(),
                                status: "installed".into(),
                                cache_state: "hit".into(),
                                ..Default::default()
                            })
                            .collect(),
                        duration_ms: ms(started),
                        message: format!(
                            "Approved {} package(s) on {} runner",
                            req.packages.len(),
                            self.backend.name()
                        ),
                        ..Default::default()
                    }),
                };
                let prog = match prog {
                    Ok(prog) => prog,
                    Err(e) => {
                        let mut prog = *e.progress;
                        if prog.error.is_empty() {
                            prog.error = e.error.to_string();
                        }
                        self.finish_vm_dependency_request(ctx, &req, vmdeps::STATE_FAILED, &prog)
                            .await;
                        return;
                    }
                };
                for p in &req.packages {
                    if let Err(err) = cancellable(ctx, async {
                        qv::upsert_chat_vm_grant(
                            &self.pool,
                            req.chat_id,
                            "nix_package",
                            p,
                            &req.decision_scope,
                        )
                        .await
                        .map_err(db)
                    })
                    .await
                    {
                        tracing::warn!(chat = %req.chat_id, pkg = %p, %err, "record installed nix grant");
                    }
                }
                self.finish_vm_dependency_request(ctx, &req, vmdeps::STATE_INSTALLED, &prog)
                    .await;
                self.heartbeat(ctx).await;
            }
            other => {
                let prog = RequestProgress {
                    error: format!("unknown dependency request kind {other:?}"),
                    ..Default::default()
                };
                self.finish_vm_dependency_request(ctx, &req, vmdeps::STATE_FAILED, &prog)
                    .await;
            }
        }
    }

    /// Claims host pull-through cache maintenance jobs (`prewarm_package`,
    /// `prune_cache`) queued from Settings → Runners or automatic nixpkgs
    /// refreshes. Jobs are drained one at a time so batched toolbox refreshes
    /// never boot-storm concurrent microVMs.
    pub async fn tick_runner_cache_jobs(self: &Arc<Self>, ctx: &Ctx) {
        if self
            .cache_job_busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let first = match control(ctx, qv::claim_runner_cache_job(&self.pool)).await {
            Ok(Some(job)) => job,
            Ok(None) => {
                self.cache_job_busy.store(false, Ordering::SeqCst);
                return;
            }
            Err(err) => {
                self.cache_job_busy.store(false, Ordering::SeqCst);
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "claim runner cache job");
                }
                return;
            }
        };
        self.wg.add();
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let mut job = first;
            loop {
                r.execute_runner_cache_job(&ctx, job).await;
                if ctx.is_cancelled() {
                    break;
                }
                match control(&ctx, qv::claim_runner_cache_job(&r.pool)).await {
                    Ok(Some(next)) => job = next,
                    Ok(None) => break,
                    Err(err) => {
                        if !ctx.is_cancelled() {
                            tracing::warn!(%err, "claim next runner cache job");
                        }
                        break;
                    }
                }
            }
            r.cache_job_busy.store(false, Ordering::SeqCst);
            r.wg.done();
        });
    }

    async fn finish_runner_cache_job(
        &self,
        ctx: &Ctx,
        job: &RunnerCacheJob,
        status: &str,
        result: Option<Value>,
        err_msg: &str,
    ) {
        let result = result.unwrap_or_else(|| json!({}));
        if let Err(err) = control(
            &ctx.without_cancel(),
            qv::finish_runner_cache_job(&self.pool, job.id, status, &result, err_msg),
        )
        .await
        {
            tracing::warn!(id = %job.id, %err, "finish runner cache job");
        }
    }

    async fn execute_runner_cache_job(&self, ctx: &Ctx, job: RunnerCacheJob) {
        if job.op == "prune_storage" {
            let target = job.target.trim().to_ascii_lowercase();
            let mut freed_bytes: u64 = 0;
            let mut removed_items: usize = 0;

            if matches!(
                target.as_str(),
                "idle_vm_disks" | "legacy_macos" | "mac_sandbox" | "orphans" | "all"
            ) {
                // Run DB-backed orphan reconciliation first when targeting idle/orphans/all.
                if matches!(target.as_str(), "idle_vm_disks" | "orphans" | "all") {
                    self.sweep_orphan_run_dirs_with_grace(ctx, Duration::ZERO)
                        .await;
                }
                if let Some(st) = self.caps.storage.clone() {
                    let t = target.clone();
                    match tokio::task::spawn_blocking(move || st.prune_storage(&t))
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    {
                        Ok(res) => {
                            freed_bytes = freed_bytes.saturating_add(res.freed_bytes);
                            removed_items = removed_items.saturating_add(res.removed_items);
                        }
                        Err(err) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "failed",
                                None,
                                &err.to_string(),
                            )
                            .await;
                            return;
                        }
                    }
                }
            } else if let Some(cache_kind) = target.strip_prefix("cache_") {
                if let Some(d) = self.caps.run_deps.clone() {
                    let k = cache_kind.to_string();
                    match tokio::task::spawn_blocking(move || d.prune_cache(&k))
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    {
                        Ok((f, r)) => {
                            freed_bytes = freed_bytes.saturating_add(u64::try_from(f).unwrap_or(0));
                            removed_items = removed_items.saturating_add(r);
                        }
                        Err(err) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "failed",
                                None,
                                &err.to_string(),
                            )
                            .await;
                            return;
                        }
                    }
                }
            } else {
                let msg = format!("unknown prune_storage target {:?}", job.target);
                self.finish_runner_cache_job(ctx, &job, "failed", None, &msg)
                    .await;
                return;
            }

            if target == "all"
                && let Some(d) = self.caps.run_deps.clone()
                && let Ok(Ok((f, r))) =
                    tokio::task::spawn_blocking(move || d.prune_cache("all")).await
            {
                freed_bytes = freed_bytes.saturating_add(u64::try_from(f).unwrap_or(0));
                removed_items = removed_items.saturating_add(r);
            }

            let res = json!({
                "freed_bytes": freed_bytes,
                "removed_items": removed_items,
                "target": job.target,
            });
            self.finish_runner_cache_job(ctx, &job, "completed", Some(res), "")
                .await;
            self.heartbeat(ctx).await;
            return;
        }

        let Some(d) = self.caps.run_deps.clone() else {
            let res = json!({"backend": self.backend.name(), "skipped": true});
            self.finish_runner_cache_job(ctx, &job, "completed", Some(res), "")
                .await;
            return;
        };
        match job.op.as_str() {
            "prewarm_package" => {
                let pkgs = split_prewarm_targets(&job.target);
                if pkgs.is_empty() {
                    self.finish_runner_cache_job(ctx, &job, "failed", None, "empty prewarm target")
                        .await;
                    return;
                }
                if pkgs.len() == 1 {
                    match d
                        .prewarm_nix_package(&ctx.cancel, &job.flake_ref, &pkgs[0])
                        .await
                    {
                        Ok(p) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "completed",
                                Some(to_json(&p)),
                                "",
                            )
                            .await;
                            self.heartbeat(ctx).await;
                        }
                        Err(e) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "failed",
                                Some(to_json(&*e.progress)),
                                &e.error.to_string(),
                            )
                            .await;
                        }
                    }
                    return;
                }
                if let Some(bp) = &self.caps.batch_prewarm {
                    match bp
                        .prewarm_nix_packages(&ctx.cancel, &job.flake_ref, &pkgs)
                        .await
                    {
                        Ok(p) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "completed",
                                Some(to_json(&p)),
                                "",
                            )
                            .await;
                            self.heartbeat(ctx).await;
                        }
                        Err(e) => {
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "failed",
                                Some(to_json(&*e.progress)),
                                &e.error.to_string(),
                            )
                            .await;
                        }
                    }
                    return;
                }
                let mut results = Vec::with_capacity(pkgs.len());
                for pkg in &pkgs {
                    match d
                        .prewarm_nix_package(&ctx.cancel, &job.flake_ref, pkg)
                        .await
                    {
                        Ok(p) => results.push(p),
                        Err(e) => {
                            results.push(*e.progress);
                            let msg = e.error.to_string();
                            let prog = RequestProgress {
                                packages: results,
                                error: msg.clone(),
                                ..Default::default()
                            };
                            self.finish_runner_cache_job(
                                ctx,
                                &job,
                                "failed",
                                Some(to_json(&prog)),
                                &msg,
                            )
                            .await;
                            return;
                        }
                    }
                }
                let prog = RequestProgress {
                    packages: results,
                    message: format!("Pre-warmed {} package(s)", pkgs.len()),
                    ..Default::default()
                };
                self.finish_runner_cache_job(ctx, &job, "completed", Some(to_json(&prog)), "")
                    .await;
                self.heartbeat(ctx).await;
            }
            "prune_cache" => {
                let kind = job.target.clone();
                let pruned = tokio::task::spawn_blocking(move || d.prune_cache(&kind))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)));
                match pruned {
                    Ok((freed, removed)) => {
                        let res = json!({"freed_bytes": freed, "removed_files": removed, "kind": job.target});
                        self.finish_runner_cache_job(ctx, &job, "completed", Some(res), "")
                            .await;
                        self.heartbeat(ctx).await;
                    }
                    Err(err) => {
                        self.finish_runner_cache_job(ctx, &job, "failed", None, &err.to_string())
                            .await;
                    }
                }
            }
            other => {
                let msg = format!("unknown cache job op {other:?}");
                self.finish_runner_cache_job(ctx, &job, "failed", None, &msg)
                    .await;
            }
        }
    }

    /// The clock nixpkgs refreshes and cache sweeps read (Go `nixpkgsNow`).
    fn nixpkgs_now(&self) -> DateTime<Utc> {
        match &self.nixpkgs_now {
            Some(f) => f(),
            None => Utc::now(),
        }
    }

    /// Loads the persisted workspace nixpkgs config and pushes the resolved
    /// (or self-healed) commit to the backend so spares, playgrounds, dev
    /// workspaces and custom apps use it at once.
    pub async fn sync_nixpkgs_rev_from_db(&self, ctx: &Ctx) {
        let Some(d) = &self.caps.run_deps else { return };
        let rows = match control(ctx, qv::list_workspaces_vm_deps_config(&self.pool)).await {
            Ok(rows) => rows,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "load workspace nixpkgs pin");
                }
                return;
            }
        };
        if let Some(row) = rows.first() {
            let cfg = vmdeps::parse_workspace_config(&raw(&row.vm_deps_config));
            d.set_nixpkgs_rev(&cfg.nixpkgs_rev);
        }
    }

    /// Refreshes the nixpkgs pins in the background (Go
    /// `refreshNixpkgsAsync`); nothing without a resolver.
    pub fn refresh_nixpkgs_async(self: &Arc<Self>, ctx: &Ctx) {
        if self.nixpkgs_resolver.is_none() {
            return;
        }
        self.wg.add();
        let r = Arc::clone(self);
        let ctx = ctx.clone();
        tokio::spawn(async move {
            r.refresh_nixpkgs_pins(&ctx).await;
            r.wg.done();
        });
    }

    /// Keeps the backend's nixpkgs rev in step with Postgres and, for
    /// workspaces with `auto_update` whose pin is missing, legacy or older
    /// than `refresh_interval_days`, resolves the latest Hydra-built commit
    /// from channels.nixos.org. Offline and network errors log a warning and
    /// keep the current pin so the next sweep can retry.
    pub async fn refresh_nixpkgs_pins(&self, ctx: &Ctx) {
        if self
            .nixpkgs_refreshing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.refresh_nixpkgs_pins_locked(ctx).await;
        self.nixpkgs_refreshing.store(false, Ordering::SeqCst);
    }

    async fn refresh_nixpkgs_pins_locked(&self, ctx: &Ctx) {
        let dep = self.caps.run_deps.as_ref();
        let rows = match control(ctx, qv::list_workspaces_vm_deps_config(&self.pool)).await {
            Ok(rows) => rows,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "list workspace nixpkgs configs");
                }
                return;
            }
        };
        let now = self.nixpkgs_now();
        for (i, row) in rows.iter().enumerate() {
            if ctx.is_cancelled() {
                return;
            }
            // The first (oldest) workspace's pin is the one the backend runs.
            let set_rev = |rev: &str| {
                if i == 0
                    && let Some(d) = dep
                {
                    d.set_nixpkgs_rev(rev);
                }
            };
            let cfg = vmdeps::parse_workspace_config(&raw(&row.vm_deps_config));
            set_rev(&cfg.nixpkgs_rev);
            let Some(resolver) = &self.nixpkgs_resolver else {
                continue;
            };
            if !cfg.needs_refresh(now) {
                continue;
            }

            let resolved = tokio::select! {
                r = tokio::time::timeout(NIXPKGS_RESOLVE_TIMEOUT, resolver.resolve_channel(&cfg.nixpkgs_channel)) => match r {
                    Ok(r) => r.map_err(|e| e.to_string()),
                    Err(_) => Err("context deadline exceeded".to_owned()),
                },
                () = ctx.cancel.cancelled() => return,
            };
            let resolved_rev = match resolved {
                Ok(rev) => rev,
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(
                            workspace = %row.id,
                            channel = %cfg.nixpkgs_channel,
                            rev = %cfg.short_rev(),
                            %err,
                            "resolve nixpkgs channel; keeping current pin"
                        );
                    }
                    continue;
                }
            };

            // Re-read the config after the network round-trip so a manual pin
            // or auto_update=false saved meanwhile is never overwritten.
            let fresh = match control(ctx, qv::get_workspace_vm_deps_config(&self.pool, row.id))
                .await
            {
                Ok(Some(v)) => vmdeps::parse_workspace_config(&raw(&v)),
                Ok(None) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(workspace = %row.id, err = "no rows in result set", "reload workspace nixpkgs config");
                    }
                    continue;
                }
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::warn!(workspace = %row.id, %err, "reload workspace nixpkgs config");
                    }
                    continue;
                }
            };
            if !fresh.auto_update || fresh.nixpkgs_channel != cfg.nixpkgs_channel {
                set_rev(&fresh.nixpkgs_rev);
                continue;
            }

            let (next, changed) = match fresh.apply_resolved_rev(&resolved_rev, now) {
                Ok(v) => v,
                Err(err) => {
                    tracing::warn!(workspace = %row.id, %err, "apply resolved nixpkgs rev");
                    continue;
                }
            };
            let Ok(b) = serde_json::to_value(&next) else {
                continue;
            };
            if let Err(err) = control(
                ctx,
                qv::set_workspace_vm_deps_config(&self.pool, row.id, &b),
            )
            .await
            {
                if !ctx.is_cancelled() {
                    tracing::warn!(workspace = %row.id, %err, "save refreshed nixpkgs pin");
                }
                continue;
            }
            set_rev(&next.nixpkgs_rev);
            if changed {
                tracing::info!(
                    workspace = %row.id,
                    channel = %next.nixpkgs_channel,
                    rev = %next.short_rev(),
                    previous = %next.previous_short_rev(),
                    "auto-refreshed nixpkgs pin from Hydra"
                );
                if !next.approved_toolbox.is_empty()
                    && let Err(err) = control(
                        ctx,
                        qv::create_runner_cache_job(
                            &self.pool,
                            row.id,
                            "prewarm_package",
                            &next.approved_toolbox.join(","),
                            &next.flake_ref(),
                        ),
                    )
                    .await
                    && !ctx.is_cancelled()
                {
                    tracing::warn!(workspace = %row.id, %err, "queue toolbox prewarm after nixpkgs refresh");
                }
            }
        }
    }

    /// Evicts stale and over-budget entries from the host pull-through Nix
    /// cache, at most once an hour.
    pub async fn prune_nix_cache_lru(&self, ctx: &Ctx) {
        let Some(lru) = self.caps.cache_lru.clone() else {
            return;
        };
        let now = self.nixpkgs_now().timestamp_nanos_opt().unwrap_or(i64::MAX);
        let prev = self.last_nix_lru_at.load(Ordering::SeqCst);
        let interval = i64::try_from(NIX_CACHE_LRU_INTERVAL.as_nanos()).unwrap_or(i64::MAX);
        if prev != 0 && now.saturating_sub(prev) < interval {
            return;
        }
        if self
            .last_nix_lru_at
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let max_age = self.nix_cache_max_age.unwrap_or(DEFAULT_NIX_CACHE_MAX_AGE);
        let max_bytes = self
            .nix_cache_max_bytes
            .unwrap_or(DEFAULT_NIX_CACHE_MAX_BYTES);
        let crates_max_bytes = self
            .cfg
            .crates_cache_max_bytes
            .unwrap_or(DEFAULT_CRATES_CACHE_MAX_BYTES);
        let build_max_bytes = self
            .cfg
            .build_cache_max_bytes
            .unwrap_or(DEFAULT_BUILD_CACHE_MAX_BYTES);
        let build_max_age = self
            .cfg
            .build_cache_max_age
            .unwrap_or(DEFAULT_BUILD_CACHE_MAX_AGE);
        let git_max_bytes = self
            .cfg
            .git_cache_max_bytes
            .unwrap_or(DEFAULT_GIT_CACHE_MAX_BYTES);
        let git_max_age = self
            .cfg
            .git_cache_max_age
            .unwrap_or(DEFAULT_GIT_CACHE_MAX_AGE);

        let mut any_removed = false;

        if !max_age.is_zero() || max_bytes > 0 {
            let lru_nix = Arc::clone(&lru);
            let pruned = tokio::task::spawn_blocking(move || {
                lru_nix.prune_cache_lru(CACHE_KIND_NIX, max_age, max_bytes)
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match pruned {
                Ok((freed, removed)) if removed > 0 => {
                    tracing::info!(
                        removed,
                        freed_bytes = freed,
                        "pruned stale host nix cache entries"
                    );
                    any_removed = true;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "prune nix cache LRU"),
            }
        }

        if crates_max_bytes > 0 {
            let lru_crates = Arc::clone(&lru);
            let pruned = tokio::task::spawn_blocking(move || {
                lru_crates.prune_cache_lru(CACHE_KIND_CRATES, Duration::ZERO, crates_max_bytes)
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match pruned {
                Ok((freed, removed)) if removed > 0 => {
                    tracing::info!(
                        removed,
                        freed_bytes = freed,
                        "pruned host crates.io cache entries"
                    );
                    any_removed = true;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "prune crates cache LRU"),
            }
        }

        if !build_max_age.is_zero() || build_max_bytes > 0 {
            let lru_build = Arc::clone(&lru);
            let pruned = tokio::task::spawn_blocking(move || {
                lru_build.prune_build_cache_lru(
                    build_max_age,
                    build_max_bytes,
                    DEFAULT_BUILD_CACHE_PER_REPO_MAX_BYTES,
                )
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match pruned {
                Ok((freed, removed)) if removed > 0 => {
                    tracing::info!(
                        removed,
                        freed_bytes = freed,
                        "pruned stale host rust build cache entries"
                    );
                    any_removed = true;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "prune build cache LRU"),
            }
        }

        if !git_max_age.is_zero() || git_max_bytes > 0 {
            let lru_git = Arc::clone(&lru);
            let pruned = tokio::task::spawn_blocking(move || {
                lru_git.prune_cache_lru(CACHE_KIND_GIT, git_max_age, git_max_bytes)
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match pruned {
                Ok((freed, removed)) if removed > 0 => {
                    tracing::info!(
                        removed,
                        freed_bytes = freed,
                        "pruned stale host git mirror cache entries"
                    );
                    any_removed = true;
                }
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "prune git mirror cache LRU"),
            }
        }

        if any_removed {
            self.heartbeat(ctx).await;
        }
    }
}

#[cfg(test)]
#[path = "vm_deps_tests.rs"]
mod tests;
