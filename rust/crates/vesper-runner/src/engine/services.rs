//! A turn's service containers, Docker API and network gate. Port of
//! `server/internal/runner/services.go`.
//!
//! Go asserts `ServiceBackend`, `ProxyBackend` and `TurnGateBackend` on
//! `Runner.Backend`; here they are [`BackendCaps`](super::runner_lifecycle::BackendCaps)'s
//! `services`, `docker_proxy` and `turn_gate`. Go's context-carried
//! service-notice hook is the `notify` argument of
//! [`ServiceBackend::start_services`].

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::execution::Ctx;
use super::mac_backend::MACOS_ENV;
use super::microvm_backend::{HOST_ALLOW_MAC_SANDBOX_ENV, HOST_REPO_KEY_ENV};
use super::microvm_docker::{ServiceNotice, ServiceNoticeFn};
use super::process::CONTROL_TIMEOUT;
use super::runner::StopFn;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::ws_id;
use super::sandbox_shared::ERR_PROXY_OFF;
use crate::runs::PURPOSE_CHAT;
use crate::store::models::RunTurn;
use crate::vmdeps::{CAP_DOCKER, CAP_MAC, CAP_UNFREE};

/// What a turn's environment produced once it was up.
#[derive(Default)]
struct Started {
    exposed: HashMap<String, String>,
    networks: Vec<String>,
    stops: Vec<StopFn>,
    failure: String,
}

/// A turn's services and Docker API, started in the background so a coding
/// chat's checkout is prepared meanwhile, and a gated chat turn's harness
/// runs meanwhile ([`Runner::gate_turn`]): on a cold VM each takes seconds
/// (dockerd and a database becoming healthy; a clone and package installs),
/// and none needs the others to begin (Go `turnEnvironment`).
pub struct TurnEnvironment {
    cancel: CancellationToken,
    /// Cancelled once the start has finished.
    done: CancellationToken,
    started: std::sync::Mutex<Started>,
    stopped: tokio::sync::Mutex<bool>,
    /// Stopped before it was up: its failure is ours, not the turn's.
    abandoned: AtomicBool,
}

impl TurnEnvironment {
    /// An environment that is already up, exposing `exposed`.
    #[cfg(test)]
    pub(crate) fn ready_for_test(exposed: HashMap<String, String>) -> Arc<Self> {
        let done = CancellationToken::new();
        done.cancel();
        Arc::new(TurnEnvironment {
            cancel: CancellationToken::new(),
            done,
            started: std::sync::Mutex::new(Started {
                exposed,
                ..Started::default()
            }),
            stopped: tokio::sync::Mutex::new(false),
            abandoned: AtomicBool::new(false),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Started> {
        self.started.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Blocks until the environment is up, then adds what it exposes to
    /// `env` and returns the networks the turn joins, or a failure for the
    /// run.
    pub async fn wait(&self, env: &mut HashMap<String, String>) -> (Vec<String>, String) {
        self.done.cancelled().await;
        let s = self.lock();
        env.extend(s.exposed.iter().map(|(k, v)| (k.clone(), v.clone())));
        (s.networks.clone(), s.failure.clone())
    }

    /// Waits for the turn's credential-free test services (such as
    /// `TEST_DATABASE_URL` and `DOCKER_HOST`) to finish starting and returns
    /// copies of their exposed env vars and Docker networks; `None` when
    /// they failed or `ctx` ended first (Go `serviceEnv`).
    pub async fn service_env(&self, ctx: &Ctx) -> Option<(HashMap<String, String>, Vec<String>)> {
        tokio::select! {
            () = self.done.cancelled() => {}
            () = ctx.cancel.cancelled() => return None,
        }
        let s = self.lock();
        if !s.failure.is_empty() {
            return None;
        }
        Some((s.exposed.clone(), s.networks.clone()))
    }

    /// Removes what started, first abandoning a start still in progress
    /// (when the turn ends before waiting, e.g. its setup failed). Safe to
    /// call more than once.
    pub async fn stop(&self) {
        let mut stopped = self.stopped.lock().await;
        if *stopped {
            return;
        }
        *stopped = true;
        if !self.done.is_cancelled() {
            self.abandoned.store(true, Ordering::SeqCst);
            self.cancel.cancel();
            self.done.cancelled().await;
        }
        let stops = std::mem::take(&mut self.lock().stops);
        for stop in stops {
            stop.stop().await;
        }
        self.cancel.cancel();
    }

    /// The deferred [`TurnEnvironment::stop`].
    pub fn stopper(self: &Arc<Self>) -> StopFn {
        let te = Arc::clone(self);
        StopFn::new(move || Box::pin(async move { te.stop().await }))
    }
}

impl Runner {
    /// Records a lifecycle event and forwards it to live clients (Go
    /// `emitLifecycle`).
    pub(crate) async fn emit_lifecycle(&self, ctx: &Ctx, c: &RunCtx, payload: Value) {
        let b = serde_json::to_vec(&payload).unwrap_or_default();
        self.event_json(ctx, c.run.id, "lifecycle", &b).await;
        self.publish_run_event(c, "lifecycle", &b);
    }

    /// Starts the services the run's spec declares for this turn and puts
    /// what they expose into `env`. Returns the networks the turn joins and a
    /// stop to call when the turn ends, or a failure for the run's outcome.
    async fn start_services(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        key: &str,
        env: &mut HashMap<String, String>,
    ) -> (Vec<String>, StopFn, String) {
        let services = self.test_env_services(ctx, c).await;
        if services.is_empty() {
            return (Vec::new(), StopFn::noop(), String::new());
        }
        let names: Vec<String> = services.iter().map(|s| s.name.clone()).collect();
        let Some(sb) = self.caps.services.clone() else {
            // The fake runner shares the host and has no services to start.
            let reason = format!("the {} runner can't start services", self.backend.name());
            self.emit_lifecycle(
                ctx,
                c,
                json!({"state": "services_skipped", "services": names, "reason": reason}),
            )
            .await;
            return (Vec::new(), StopFn::noop(), String::new());
        };
        let started = Instant::now();
        // Go emits each notice from the hook; here the hook queues them and
        // a writer records them in order, done before services_ready.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let writer = {
            let (r, ctx, c) = (Arc::clone(self), ctx.clone(), c.clone());
            tokio::spawn(async move {
                while let Some(payload) = rx.recv().await {
                    r.emit_lifecycle(&ctx, &c, payload).await;
                }
            })
        };
        let notify: ServiceNoticeFn = Arc::new(move |n: ServiceNotice| {
            if n.kind.is_empty() {
                return;
            }
            let mut payload = json!({"state": n.kind});
            if !n.service.is_empty() {
                payload["service"] = json!(n.service);
                payload["services"] = json!([n.service]);
            }
            if !n.detail.is_empty() {
                payload["reason"] = json!(n.detail);
            }
            let _ = tx.send(payload);
        });
        let result = sb
            .start_services(
                &ctx.cancel,
                &c.run.id.to_string(),
                key,
                &services,
                Some(&notify),
            )
            .await;
        drop(notify);
        let _ = writer.await;
        let (network, stop) = match result {
            Ok(r) => r,
            Err(err) => {
                return (
                    Vec::new(),
                    StopFn::noop(),
                    format!("Couldn't start the run's services: {err}"),
                );
            }
        };
        for s in &services {
            env.extend(s.expose.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        self.emit_lifecycle(
            ctx,
            c,
            json!({"state": "services_ready", "services": names, "ms": ms}),
        )
        .await;
        (vec![network], StopFn::new(move || stop()), String::new())
    }

    /// Gives the turn its own sandboxed Docker API (see `microvm_docker.rs`)
    /// and puts how to reach it into `env`. A runner without one, or one that
    /// fails to start, leaves the turn without Docker rather than failing it:
    /// most turns never need it, and tests that do say so.
    async fn start_docker_proxy(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        key: &str,
        env: &mut HashMap<String, String>,
    ) -> (Vec<String>, StopFn) {
        let vm_deps = self.resolve_chat_vm_deps(ctx, &c.run).await;
        self.ensure_chat_nix_packages(ctx, &c.run, &vm_deps).await;
        if vm_deps.has_capability(CAP_UNFREE) {
            env.insert("NIXPKGS_ALLOW_UNFREE".into(), "1".into());
        }
        if !vm_deps.has_capability(CAP_MAC) {
            env.insert(MACOS_ENV.into(), "0".into());
        } else if self.backend.isolates() {
            env.insert(MACOS_ENV.into(), "1".into());
        }
        // Propagate host-only repository scope & macOS host-sandbox trust policy
        // to isolating backends (stripped by `host_only_env` so guest VMs can
        // neither read nor spoof them). Skip on non-isolating backends (e.g.
        // Fake) that do not strip host-only keys.
        if self.backend.isolates()
            && let Some(repo_url) = c
                .repo_url
                .as_deref()
                .or(c.chat_repo_at_start.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            env.insert(HOST_REPO_KEY_ENV.into(), repo_url.to_owned());
            if let Some(user_id) = c.run.dispatched_by_user_id
                && let Ok(Some(policy)) = crate::store::code_review::get_repository_push_policy(
                    &self.pool, user_id, repo_url,
                )
                .await
            {
                env.insert(
                    HOST_ALLOW_MAC_SANDBOX_ENV.into(),
                    if policy.allow_host_mac_sandbox {
                        "1"
                    } else {
                        "0"
                    }
                    .into(),
                );
            }
        }
        if !vm_deps.has_capability(CAP_DOCKER) {
            return (Vec::new(), StopFn::noop());
        }
        let Some(pb) = &self.caps.docker_proxy else {
            return (Vec::new(), StopFn::noop());
        };
        let td = match pb
            .start_docker_proxy(&ctx.cancel, &c.run.id.to_string(), &ws_id(&c.run), key)
            .await
        {
            Ok(td) => td,
            Err(err) if err.to_string() == ERR_PROXY_OFF => {
                return (Vec::new(), StopFn::noop());
            }
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "docker proxy");
                self.emit_lifecycle(
                    ctx,
                    c,
                    json!({"state": "docker_unavailable", "reason": err.to_string()}),
                )
                .await;
                return (Vec::new(), StopFn::noop());
            }
        };
        env.extend(td.env);
        let stop = td.stop;
        (vec![td.network], StopFn::new(move || stop()))
    }

    /// Starts the turn's services and Docker API in the background (Go
    /// `startTurnEnvironment`). The caller defers its
    /// [`stop`](TurnEnvironment::stop).
    pub fn start_turn_environment(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        key: &str,
    ) -> Arc<TurnEnvironment> {
        let cctx = ctx.child();
        let te = Arc::new(TurnEnvironment {
            cancel: cctx.cancel.clone(),
            done: CancellationToken::new(),
            started: std::sync::Mutex::new(Started::default()),
            stopped: tokio::sync::Mutex::new(false),
            abandoned: AtomicBool::new(false),
        });
        let (r, c, key, env) = (
            Arc::clone(self),
            c.clone(),
            key.to_string(),
            Arc::clone(&te),
        );
        tokio::spawn(async move {
            // Go closes done with a defer: wait and stop must return even if
            // starting the environment panics.
            let _done = env.done.clone().drop_guard();
            let mut exposed = HashMap::new();
            let (networks, stop_services, failure) =
                r.start_services(&cctx, &c, &key, &mut exposed).await;
            if !failure.is_empty() {
                env.lock().failure = failure;
                env.done.cancel();
                return;
            }
            let (docker_networks, stop_docker) =
                r.start_docker_proxy(&cctx, &c, &key, &mut exposed).await;
            {
                let mut s = env.lock();
                s.exposed = exposed;
                // Stopped in order: the Docker API before the services.
                s.stops = vec![stop_docker, stop_services];
                s.networks = networks.into_iter().chain(docker_networks).collect();
            }
            env.done.cancel();
        });
        te
    }

    /// Lets a chat turn's harness start before its environment is up, when
    /// the backend can gate the turn's shell commands instead (see
    /// [`TurnGateBackend`](super::turngate::TurnGateBackend)). Returns the
    /// env that installs the gate and a close to defer, or `None` when the
    /// turn should wait for the environment.
    ///
    /// A gated turn whose services fail keeps running: its shell commands say
    /// why, which beats failing a turn that may never have needed them.
    pub async fn gate_turn(
        self: &Arc<Self>,
        ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        environment: &Arc<TurnEnvironment>,
    ) -> Option<(HashMap<String, String>, StopFn)> {
        let gb = self.caps.turn_gate.clone()?;
        if c.run.purpose != PURPOSE_CHAT {
            return None;
        }
        if self.caps.services.is_none() && self.caps.docker_proxy.is_none() {
            return None; // the environment is always empty: nothing to wait for
        }
        let (ws, key) = (ws_id(&c.run), format!("{}-{}", c.run.id, turn.seq));
        let env = match gb.open_turn_gate(&ctx.cancel, &ws, &key).await {
            Ok(env) => env,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "turn gate; waiting for the environment instead");
                return None;
            }
        };
        let released = {
            let (r, ctx, c, gb, te) = (
                Arc::clone(self),
                ctx.clone(),
                c.clone(),
                Arc::clone(&gb),
                Arc::clone(environment),
            );
            let (ws, key) = (ws.clone(), key.clone());
            tokio::spawn(async move {
                let mut exposed = HashMap::new();
                let (_, failure) = te.wait(&mut exposed).await;
                if te.abandoned.load(Ordering::SeqCst) {
                    return; // the turn ended first: nobody is waiting
                }
                if !failure.is_empty() {
                    r.emit_lifecycle(
                        &ctx,
                        &c,
                        json!({"state": "services_failed", "reason": failure}),
                    )
                    .await;
                }
                if let Err(err) = gb
                    .release_turn_gate(&ctx.cancel, &ws, &key, &exposed, &failure)
                    .await
                {
                    tracing::warn!(run = %c.run.id, %err, "release turn gate");
                }
            })
        };
        let te = Arc::clone(environment);
        let close_gate = StopFn::new(move || {
            Box::pin(async move {
                // Abandon a start still in progress, so a quick reply doesn't
                // wait for services it never used.
                te.stop().await;
                let _ = released.await;
                let cctx = CancellationToken::new();
                let _ = tokio::time::timeout(CONTROL_TIMEOUT, gb.close_turn_gate(&cctx, &ws, &key))
                    .await;
            })
        });
        Some((env, close_gate))
    }
}

#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
